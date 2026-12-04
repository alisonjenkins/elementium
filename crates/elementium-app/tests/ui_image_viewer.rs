//! The image viewer, headless, against the client fake: a picture opens larger, loads its full
//! size, steps through the room's pictures, zooms, saves, and closes. No window, no GPU.
#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unwrap_used
)]

use std::io::Cursor;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use elementium_app::client_bridge::{
    ClientHandle, OpenRoomRequested, RoomsState, SignInRequested, TimelineState,
};
use elementium_app::client_port::{FakePort, Password, PasswordSignIn};
use elementium_app::runtime::RuntimePlugin;
use elementium_app::ui::ChatLogicPlugin;
use elementium_app::ui::delete::{DeleteRequested, PendingDelete};
use elementium_app::ui::files::{Downloads, FileNotice, FileOpener};
use elementium_app::ui::focus::{FocusStop, OpenPanels, UiFocus};
use elementium_app::ui::image_viewer::{
    CloseImageViewer, ImageStep, ImageViewer, OpenImageRequested, StepImage, fit_within, neighbour,
    place,
};
use elementium_app::ui::media::{MAX_SIDE, MediaState};
use elementium_app::ui::timeline::TimelineView;
use elementium_client::fake::FakeClient;
use elementium_client::{
    Decryption, EventItem, EventRef, ItemBody, ItemContent, Media, Membership, RoomKind,
    RoomSummary, SendState, Sender, TimelineItem, UnreadCounts,
};

const USER: &str = "@tester1:example.org";
const PASSWORD: &str = "correct horse battery staple";
const FIRST: &str = "mxc://example.org/first";
const SECOND: &str = "mxc://example.org/second";
const MISSING: &str = "mxc://example.org/missing";

fn room(id: &str, name: &str) -> RoomSummary {
    RoomSummary {
        call: Vec::new(),
        avatar: None,
        room_id: id.to_owned(),
        display_name: name.to_owned(),
        encrypted: true,
        unread: UnreadCounts::default(),
        membership: Membership::Joined,
        kind: RoomKind::Room,
    }
}

fn item(id: &str, content: ItemContent) -> TimelineItem {
    TimelineItem {
        id: id.to_owned(),
        body: ItemBody::Event(Box::new(EventItem {
            event_ref: EventRef::Remote {
                event_id: format!("${id}"),
            },
            sender: Sender {
                avatar: None,
                user_id: "@alice:example.org".to_owned(),
                display_name: Some("alice".to_owned()),
            },
            timestamp_ms: 1_700_000_000_000,
            content,
            decryption: Decryption::Plain,
            send_state: Some(SendState::Sent),
            thread_root: None,
            thread_replies: 0,
            in_reply_to: None,
            reactions: Vec::new(),
            edited: false,
            highlighted: false,
        })),
    }
}

fn picture(id: &str, mxc: &str, name: &str, size: Option<(u32, u32)>) -> TimelineItem {
    item(
        id,
        ItemContent::Image {
            body: name.to_owned(),
            media: Media::plain(mxc),
            width: size.map(|(w, _)| w),
            height: size.map(|(_, h)| h),
        },
    )
}

fn text(id: &str, body: &str) -> TimelineItem {
    item(
        id,
        ItemContent::Text {
            body: body.to_owned(),
        },
    )
}

fn png(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    image::RgbaImage::from_pixel(width, height, image::Rgba([40, 120, 220, 255]))
        .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
        .expect("encode test png");
    bytes
}

fn run_until(app: &mut App, done: impl Fn(&World) -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done(app.world()) {
        if Instant::now() >= deadline {
            return false;
        }
        app.update();
        std::thread::sleep(Duration::from_millis(2));
    }
    true
}

/// Signed in with "General" open: a text, two pictures, a text, and a picture whose file is
/// gone. The first picture is larger than the timeline keeps.
fn app() -> App {
    let client = FakeClient::new()
        .with_account(USER, PASSWORD)
        .with_room(
            room("!a:example.org", "General"),
            vec![
                text("1", "look at these"),
                picture("2", FIRST, "sunset.png", Some((2000, 1000))),
                picture("3", SECOND, "cat.png", None),
                text("4", "nice"),
                picture("5", MISSING, "gone.png", Some((10, 10))),
            ],
        )
        .with_room(
            room("!b:example.org", "Releases"),
            vec![text("6", "shipped")],
        );
    client.set_media(FIRST, png(2000, 1000));
    client.set_media(SECOND, png(300, 200));
    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        AssetPlugin::default(),
        RuntimePlugin,
        ChatLogicPlugin,
    ))
    .init_asset::<Image>()
    .insert_resource(ClientHandle::new(Arc::new(FakePort::new(client))))
    .insert_resource(Downloads { dir: None })
    .insert_resource(FileOpener(Arc::new(|_: &Path| Ok(()))));
    app.world_mut()
        .write_message(SignInRequested(PasswordSignIn {
            homeserver: "https://example.org".to_owned(),
            username: USER.to_owned(),
            password: Password::new(PASSWORD.to_owned()),
        }));
    assert!(run_until(&mut app, |w| w.resource::<RoomsState>().loaded));
    open_room(&mut app, "!a:example.org");
    app
}

fn open_room(app: &mut App, room_id: &str) {
    app.world_mut().write_message(OpenRoomRequested {
        room_id: room_id.to_owned(),
    });
    let wanted = room_id.to_owned();
    assert!(run_until(app, move |w| {
        w.resource::<TimelineState>().room_id.as_deref() == Some(wanted.as_str())
            && !w.resource::<TimelineView>().rows.is_empty()
    }));
}

fn view(app: &mut App, key: &str) {
    app.world_mut().write_message(OpenImageRequested {
        key: key.to_owned(),
    });
    app.update();
}

fn shown_key(app: &App) -> Option<String> {
    app.world()
        .resource::<ImageViewer>()
        .viewed()
        .map(|viewed| viewed.picture.media.key().to_owned())
}

fn full(app: &App) -> Option<MediaState> {
    app.world()
        .resource::<ImageViewer>()
        .viewed()
        .map(|viewed| viewed.full.clone())
}

fn full_size(app: &App) -> Option<UVec2> {
    let Some(MediaState::Ready(handle)) = full(app) else {
        return None;
    };
    app.world()
        .resource::<Assets<Image>>()
        .get(&handle)
        .map(Image::size)
}

fn stop(app: &App) -> FocusStop {
    app.world().resource::<UiFocus>().stop
}

fn tap(app: &mut App, keys: &[KeyCode]) {
    app.init_resource::<ButtonInput<KeyCode>>();
    {
        let mut input = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
        for key in keys {
            input.press(*key);
        }
    }
    app.update();
    let mut input = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
    for key in keys {
        input.release(*key);
    }
    input.clear();
}

#[test]
fn a_picture_opens_larger_and_loads_its_full_size() {
    let mut app = app();

    view(&mut app, FIRST);

    assert_eq!(shown_key(&app).as_deref(), Some(FIRST));
    assert!(app.world().resource::<OpenPanels>().image_viewer);
    assert_eq!(stop(&app), FocusStop::ImageViewer);
    assert!(run_until(&mut app, |w| matches!(
        w.resource::<ImageViewer>().viewed().map(|v| &v.full),
        Some(MediaState::Ready(_))
    )));
    let size = full_size(&app).expect("decoded");
    assert!(
        size.x > MAX_SIDE,
        "the viewer keeps more detail than the timeline: {size}"
    );
    assert_eq!(size, UVec2::new(2000, 1000));
}

#[test]
fn a_picture_the_timeline_does_not_show_opens_nothing() {
    let mut app = app();

    view(&mut app, "mxc://example.org/elsewhere");

    assert_eq!(shown_key(&app), None);
    assert!(!app.world().resource::<OpenPanels>().image_viewer);
}

#[test]
fn a_file_that_cannot_be_fetched_is_marked_failed_and_the_viewer_stays_open() {
    let mut app = app();

    view(&mut app, MISSING);

    assert!(run_until(&mut app, |w| matches!(
        w.resource::<ImageViewer>().viewed().map(|v| &v.full),
        Some(MediaState::Failed)
    )));
    assert_eq!(shown_key(&app).as_deref(), Some(MISSING));
}

#[test]
fn the_arrows_step_through_the_rooms_pictures_and_stop_at_the_ends() {
    let mut app = app();
    view(&mut app, FIRST);

    tap(&mut app, &[KeyCode::ArrowLeft]);
    app.update();
    assert_eq!(
        shown_key(&app).as_deref(),
        Some(FIRST),
        "nothing before the first"
    );

    tap(&mut app, &[KeyCode::ArrowRight]);
    app.update();
    assert_eq!(shown_key(&app).as_deref(), Some(SECOND));
    assert!(run_until(&mut app, |w| matches!(
        w.resource::<ImageViewer>().viewed().map(|v| &v.full),
        Some(MediaState::Ready(_))
    )));
    assert_eq!(full_size(&app), Some(UVec2::new(300, 200)));

    tap(&mut app, &[KeyCode::ArrowRight]);
    app.update();
    assert_eq!(shown_key(&app).as_deref(), Some(MISSING));
    tap(&mut app, &[KeyCode::ArrowRight]);
    app.update();
    assert_eq!(
        shown_key(&app).as_deref(),
        Some(MISSING),
        "nothing after the last"
    );

    app.world_mut()
        .write_message(StepImage(ImageStep::Previous));
    app.update();
    assert_eq!(shown_key(&app).as_deref(), Some(SECOND));
}

#[test]
fn the_keys_zoom_and_a_new_picture_starts_fitted() {
    let mut app = app();
    view(&mut app, FIRST);
    let zoom = |app: &App| app.world().resource::<ImageViewer>().viewed().unwrap().zoom;

    tap(&mut app, &[KeyCode::Equal]);
    assert!(zoom(&app).is_zoomed());
    tap(&mut app, &[KeyCode::Equal]);
    let twice = zoom(&app).scale;
    tap(&mut app, &[KeyCode::Minus]);
    assert!(zoom(&app).scale < twice);
    tap(&mut app, &[KeyCode::Digit0]);
    assert!(!zoom(&app).is_zoomed());

    tap(&mut app, &[KeyCode::Equal]);
    tap(&mut app, &[KeyCode::ArrowRight]);
    app.update();
    assert_eq!(shown_key(&app).as_deref(), Some(SECOND));
    assert!(!zoom(&app).is_zoomed());
}

#[test]
fn escape_closes_and_lets_go_of_the_full_size_picture() {
    let mut app = app();
    view(&mut app, FIRST);
    assert!(run_until(&mut app, |w| matches!(
        w.resource::<ImageViewer>().viewed().map(|v| &v.full),
        Some(MediaState::Ready(_))
    )));
    let Some(MediaState::Ready(handle)) = full(&app) else {
        panic!("decoded");
    };
    let id = handle.id();
    drop(handle);

    tap(&mut app, &[KeyCode::Escape]);
    for _ in 0..3 {
        app.update();
    }

    assert_eq!(shown_key(&app), None);
    assert!(!app.world().resource::<OpenPanels>().image_viewer);
    assert_eq!(stop(&app), FocusStop::Timeline);
    assert!(
        app.world().resource::<Assets<Image>>().get(id).is_none(),
        "the full-size texture is freed once the viewer closes"
    );
}

#[test]
fn closing_while_the_file_is_on_its_way_drops_it() {
    let mut app = app();
    view(&mut app, FIRST);
    app.world_mut().write_message(CloseImageViewer);
    app.update();
    assert_eq!(shown_key(&app), None);

    for _ in 0..50 {
        app.update();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(
        shown_key(&app),
        None,
        "a late file does not reopen the viewer"
    );
}

#[test]
fn moving_to_another_room_closes_the_viewer() {
    let mut app = app();
    view(&mut app, FIRST);

    open_room(&mut app, "!b:example.org");
    app.update();

    assert_eq!(shown_key(&app), None);
    assert!(!app.world().resource::<OpenPanels>().image_viewer);
}

#[test]
fn other_dialogs_wait_while_the_viewer_is_open() {
    let mut app = app();
    view(&mut app, FIRST);

    app.world_mut().write_message(DeleteRequested {
        event_id: "$2".to_owned(),
    });
    app.update();
    app.update();

    assert_eq!(app.world().resource::<PendingDelete>().0, None);
    assert_eq!(stop(&app), FocusStop::ImageViewer);
}

#[test]
fn ctrl_s_saves_the_picture_shown() {
    let mut app = app();
    view(&mut app, FIRST);

    tap(&mut app, &[KeyCode::ControlLeft, KeyCode::KeyS]);

    assert!(run_until(&mut app, |w| {
        !w.resource::<FileNotice>().text.is_empty()
    }));
    assert_eq!(
        shown_key(&app).as_deref(),
        Some(FIRST),
        "saving keeps it open"
    );
}

#[test]
fn the_pictures_are_counted_and_neighboured_in_timeline_order() {
    let app = app();
    let view = app.world().resource::<TimelineView>();

    assert_eq!(place(view, FIRST), Some((1, 3)));
    assert_eq!(place(view, MISSING), Some((3, 3)));
    assert_eq!(place(view, "mxc://example.org/elsewhere"), None);
    assert_eq!(
        neighbour(view, FIRST, ImageStep::Next).map(|p| p.media.key().to_owned()),
        Some(SECOND.to_owned())
    );
    assert_eq!(neighbour(view, FIRST, ImageStep::Previous), None);
    assert_eq!(neighbour(view, MISSING, ImageStep::Next), None);
    let first = neighbour(view, SECOND, ImageStep::Previous).expect("first");
    assert_eq!(first.name, "sunset.png");
    assert_eq!(first.size, Some(UVec2::new(2000, 1000)));
}

#[test]
fn a_picture_fits_the_window_keeping_its_shape_and_is_never_blown_up() {
    let area = Vec2::new(1600.0, 900.0);
    assert_eq!(
        fit_within(Vec2::new(4000.0, 1000.0), area),
        Vec2::new(1600.0, 400.0)
    );
    assert_eq!(
        fit_within(Vec2::new(1000.0, 3000.0), area),
        Vec2::new(300.0, 900.0)
    );
    assert_eq!(
        fit_within(Vec2::new(64.0, 48.0), area),
        Vec2::new(64.0, 48.0)
    );
    assert_eq!(fit_within(Vec2::ZERO, area), Vec2::ZERO);
}

#[test]
fn the_keyboard_is_given_back_to_the_timeline_with_bevys_focus_cleared() {
    let mut app = app();
    view(&mut app, FIRST);
    tap(&mut app, &[KeyCode::Escape]);
    assert_eq!(app.world().resource::<InputFocus>().get(), None);
}
