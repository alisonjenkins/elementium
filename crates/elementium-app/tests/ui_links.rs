//! Links in messages, headless, against the client fake: pressing a web link opens it outside
//! Photon, pressing a link to a message brings that message up in its room, and "Copy link"
//! puts a permalink on the clipboard. No window, no GPU, no homeserver.
#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unwrap_used
)]

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bevy::prelude::*;
use elementium_app::client_bridge::{
    ClientHandle, HistoryState, OpenRoomRequested, RoomOpenState, RoomsState, SignInRequested,
    TimelineState,
};
use elementium_app::client_port::{FakePort, Password, PasswordSignIn};
use elementium_app::runtime::RuntimePlugin;
use elementium_app::ui::ChatLogicPlugin;
use elementium_app::ui::files::FileNotice;
use elementium_app::ui::links::{
    CopyLinkRequested, JumpTarget, LinkClipboard, LinkOpener, OpenLinkRequested,
};
use elementium_client::fake::FakeClient;
use elementium_client::{
    Decryption, EventItem, EventRef, ItemBody, ItemContent, Membership, RoomSummary, SendState,
    Sender, TimelineItem, UnreadCounts,
};

const USER: &str = "@tester1:example.org";
const PASSWORD: &str = "correct horse battery staple";

fn room(id: &str, name: &str, membership: Membership) -> RoomSummary {
    RoomSummary {
        call: Vec::new(),
        avatar: None,
        room_id: id.to_owned(),
        display_name: name.to_owned(),
        encrypted: true,
        unread: UnreadCounts::default(),
        membership,
        kind: elementium_client::RoomKind::Room,
    }
}

fn message(id: &str, body: &str) -> TimelineItem {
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
            content: ItemContent::Text {
                body: body.to_owned(),
            },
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

fn client() -> FakeClient {
    FakeClient::new()
        .with_account(USER, PASSWORD)
        .with_room(
            room("!a:example.org", "General", Membership::Joined),
            vec![message("1", "hello"), message("2", "hi")],
        )
        .with_room(
            room("!b:example.org", "Releases", Membership::Joined),
            vec![message("3", "shipped")],
        )
        .with_room(
            room("!c:example.org", "Invited", Membership::Invited),
            vec![],
        )
        .with_history(
            "!a:example.org",
            vec![
                message("h1", "first"),
                message("h2", "second"),
                message("h3", "third"),
            ],
        )
}

/// What the stand-ins for the browser and the clipboard were handed.
#[derive(Default, Clone)]
struct Recorded {
    opened: Arc<Mutex<Vec<String>>>,
    copied: Arc<Mutex<Vec<String>>>,
}

fn app(client: &FakeClient) -> (App, Recorded) {
    app_with(client, |_| {})
}

/// [`app`], with `extra` added before the first update.
fn app_with(client: &FakeClient, extra: impl FnOnce(&mut App)) -> (App, Recorded) {
    let recorded = Recorded::default();
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, RuntimePlugin, ChatLogicPlugin))
        .insert_resource(ClientHandle::new(Arc::new(FakePort::new(client.clone()))));
    let opened = Arc::clone(&recorded.opened);
    app.insert_resource(LinkOpener(Arc::new(move |href: &str| {
        opened.lock().unwrap().push(href.to_owned());
        Ok(())
    })));
    let copied = Arc::clone(&recorded.copied);
    app.insert_resource(LinkClipboard(Arc::new(move |_: &mut World, text: &str| {
        copied.lock().unwrap().push(text.to_owned());
        Ok(())
    })));
    extra(&mut app);
    app.world_mut()
        .write_message(SignInRequested(PasswordSignIn {
            homeserver: "https://example.org".to_owned(),
            username: USER.to_owned(),
            password: Password::new(PASSWORD.to_owned()),
        }));
    assert!(run_until(&mut app, |w| w.resource::<RoomsState>().loaded));
    (app, recorded)
}

/// Update until `done` holds, at most five seconds, so a broken test fails instead of hanging.
fn run_until(app: &mut App, done: impl Fn(&World) -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done(app.world()) {
        if Instant::now() >= deadline {
            return false;
        }
        app.update();
        std::thread::sleep(Duration::from_millis(2));
    }
    true
}

fn open(app: &mut App, room_id: &str) {
    app.world_mut().write_message(OpenRoomRequested {
        room_id: room_id.to_owned(),
    });
    let wanted = room_id.to_owned();
    assert!(run_until(app, move |w| {
        let timeline = w.resource::<TimelineState>();
        timeline.room_id.as_deref() == Some(wanted.as_str()) && !timeline.items.is_empty()
    }));
}

fn press(app: &mut App, href: &str) {
    app.world_mut().write_message(OpenLinkRequested {
        href: href.to_owned(),
    });
    app.update();
}

fn open_room(world: &World) -> Option<String> {
    match world.resource::<RoomOpenState>() {
        RoomOpenState::Open(room) => Some(room.room_id.clone()),
        _ => None,
    }
}

#[test]
fn a_web_link_opens_outside_photon() {
    let (mut app, recorded) = app(&client());

    press(&mut app, "https://example.org/page");

    assert_eq!(
        *recorded.opened.lock().unwrap(),
        ["https://example.org/page"]
    );
}

#[test]
fn an_unsafe_link_is_never_opened() {
    let (mut app, recorded) = app(&client());

    press(&mut app, "javascript:alert(1)");
    press(&mut app, "file:///etc/passwd");

    assert!(recorded.opened.lock().unwrap().is_empty());
}

#[test]
fn a_link_to_a_message_opens_its_room_and_finds_it() {
    let (mut app, recorded) = app(&client());
    open(&mut app, "!b:example.org");

    press(
        &mut app,
        "https://matrix.to/#/!a:example.org/$2?via=example.org",
    );

    // The timeline can arrive a frame before the room is recorded as open.
    assert!(run_until(&mut app, |w| {
        w.resource::<JumpTarget>().found && open_room(w).is_some()
    }));
    assert_eq!(open_room(app.world()).as_deref(), Some("!a:example.org"));
    assert_eq!(
        app.world().resource::<JumpTarget>().sought,
        Some(("!a:example.org".to_owned(), "$2".to_owned()))
    );
    assert!(recorded.opened.lock().unwrap().is_empty());
}

#[test]
fn a_matrix_uri_to_a_message_opens_in_photon_too() {
    let (mut app, recorded) = app(&client());

    press(&mut app, "matrix:roomid/a:example.org/e/1");

    // The timeline can arrive a frame before the room is recorded as open.
    assert!(run_until(&mut app, |w| {
        w.resource::<JumpTarget>().found && open_room(w).is_some()
    }));
    assert_eq!(open_room(app.world()).as_deref(), Some("!a:example.org"));
    assert!(recorded.opened.lock().unwrap().is_empty());
}

#[test]
fn a_linked_message_in_older_history_is_loaded_until_it_shows() {
    let (mut app, _) = app(&client());
    open(&mut app, "!a:example.org");

    press(&mut app, "https://matrix.to/#/!a:example.org/$h1");

    assert!(run_until(&mut app, |w| w.resource::<JumpTarget>().found));
    assert!(app.world().resource::<HistoryState>().reached_start);
}

#[test]
fn a_linked_message_that_is_not_there_is_given_up_on() {
    let (mut app, _) = app(&client());
    open(&mut app, "!a:example.org");

    press(&mut app, "https://matrix.to/#/!a:example.org/$gone");

    assert!(run_until(&mut app, |w| w
        .resource::<JumpTarget>()
        .sought
        .is_none()));
    assert!(!app.world().resource::<JumpTarget>().found);
}

#[test]
fn a_link_to_a_room_this_account_is_not_in_goes_to_the_browser() {
    let (mut app, recorded) = app(&client());
    open(&mut app, "!b:example.org");

    for href in [
        "https://matrix.to/#/!elsewhere:other.org/$1",
        "https://matrix.to/#/!c:example.org/$1",
        "https://matrix.to/#/#lounge:example.org",
    ] {
        press(&mut app, href);
    }

    assert_eq!(recorded.opened.lock().unwrap().len(), 3);
    assert_eq!(open_room(app.world()).as_deref(), Some("!b:example.org"));
}

#[test]
fn a_link_to_a_room_opens_the_room() {
    let (mut app, _) = app(&client());
    open(&mut app, "!b:example.org");

    press(
        &mut app,
        "https://matrix.to/#/!a:example.org?via=example.org",
    );

    assert!(run_until(&mut app, |w| open_room(w).as_deref()
        == Some("!a:example.org")));
    assert_eq!(app.world().resource::<JumpTarget>().sought, None);
}

#[test]
fn copy_link_puts_a_permalink_to_the_message_on_the_clipboard() {
    let (mut app, recorded) = app(&client());
    open(&mut app, "!a:example.org");

    app.world_mut().write_message(CopyLinkRequested {
        event_id: "$2".to_owned(),
    });

    let copied = Arc::clone(&recorded.copied);
    assert!(run_until(&mut app, move |_| !copied
        .lock()
        .unwrap()
        .is_empty()));
    assert_eq!(
        *recorded.copied.lock().unwrap(),
        ["https://matrix.to/#/!a:example.org/$2?via=example.org"]
    );
    app.update();
    assert_eq!(
        app.world().resource::<FileNotice>().text,
        "Link to the message copied."
    );
}

#[test]
fn a_copied_link_opens_back_to_the_same_message() {
    let (mut app, recorded) = app(&client());
    open(&mut app, "!a:example.org");
    app.world_mut().write_message(CopyLinkRequested {
        event_id: "$1".to_owned(),
    });
    let copied = Arc::clone(&recorded.copied);
    assert!(run_until(&mut app, move |_| !copied
        .lock()
        .unwrap()
        .is_empty()));
    let link = recorded.copied.lock().unwrap()[0].clone();
    open(&mut app, "!b:example.org");

    press(&mut app, &link);

    // The timeline can arrive a frame before the room is recorded as open.
    assert!(run_until(&mut app, |w| {
        w.resource::<JumpTarget>().found && open_room(w).is_some()
    }));
    assert_eq!(open_room(app.world()).as_deref(), Some("!a:example.org"));
}

// ---- the drawn timeline ------------------------------------------------------------------

mod drawn {
    use bevy::camera::{CameraPlugin, NormalizedRenderTarget};
    use bevy::input::InputPlugin;
    use bevy::input_focus::InputFocus;
    use bevy::mesh::skinning::SkinnedMeshInverseBindposes;
    use bevy::picking::backend::HitData;
    use bevy::picking::events::{Pointer, PointerClick};
    use bevy::picking::pointer::{Location, PointerButton, PointerId};
    use bevy::picking::{InteractionPlugin, PickingPlugin};
    use bevy::text::TextPlugin;
    use bevy::ui::UiPlugin;
    use elementium_app::call::CallStatus;
    use elementium_app::call::controls::ControlsStatus;
    use elementium_app::call::presence::CallPresence;
    use elementium_app::ui::fit::PlacedChat;
    use elementium_app::ui::media::MediaCache;
    use elementium_app::ui::save_diagnostics::SaveDiagnosticsStatus;
    use elementium_app::ui::timeline::{MessageLink, MessageRow, TimelineViewPlugin};

    use super::*;

    const BODY: &str = "notes at https://example.org/notes. and www.example.com";

    fn drawn_app() -> (App, Recorded) {
        let client = FakeClient::new().with_account(USER, PASSWORD).with_room(
            room("!a:example.org", "General", Membership::Joined),
            vec![message("1", BODY)],
        );
        let (mut app, recorded) = app_with(&client, |app| {
            app.add_plugins((
                AssetPlugin::default(),
                TransformPlugin,
                InputPlugin,
                CameraPlugin,
                TextPlugin,
                PickingPlugin,
                InteractionPlugin,
                UiPlugin,
            ))
            .init_asset::<Image>()
            .init_asset::<TextureAtlasLayout>()
            .init_asset::<Mesh>()
            .init_asset::<SkinnedMeshInverseBindposes>()
            .init_asset::<StandardMaterial>()
            .init_resource::<CallStatus>()
            .init_resource::<ControlsStatus>()
            .init_resource::<CallPresence>()
            .init_resource::<MediaCache>()
            .init_resource::<PlacedChat>()
            .init_resource::<SaveDiagnosticsStatus>()
            .init_resource::<InputFocus>()
            .add_message::<bevy::window::RequestRedraw>()
            .add_plugins(TimelineViewPlugin);
        });
        open(&mut app, "!a:example.org");
        assert!(run_until(&mut app, |w| {
            w.iter_entities()
                .any(|entity| entity.contains::<MessageLink>())
        }));
        (app, recorded)
    }

    fn links(app: &App) -> Vec<(Entity, String, String)> {
        app.world()
            .iter_entities()
            .filter_map(|entity| {
                let link = entity.get::<MessageLink>()?;
                let text = entity.get::<TextSpan>()?;
                Some((entity.id(), text.0.clone(), link.href.clone()))
            })
            .collect()
    }

    fn click(app: &mut App, entity: Entity, button: PointerButton) {
        let pointer = Pointer::new(
            PointerId::Mouse,
            Location {
                target: NormalizedRenderTarget::None {
                    width: 1,
                    height: 1,
                },
                position: Vec2::ZERO,
            },
        );
        app.world_mut().trigger(PointerClick {
            entity,
            pointer,
            button,
            hit: HitData::new(Entity::PLACEHOLDER, 0.0, None, None),
            duration: Duration::from_millis(50),
            count: 1,
        });
        app.update();
    }

    #[test]
    fn links_in_a_message_are_drawn_as_links_and_the_text_reads_the_same() {
        let (app, _) = drawn_app();

        let mut found = links(&app);
        found.sort_by(|a, b| a.1.cmp(&b.1));
        let found: Vec<(String, String)> = found
            .into_iter()
            .map(|(_, text, href)| (text, href))
            .collect();
        assert_eq!(
            found,
            [
                (
                    "https://example.org/notes".to_owned(),
                    "https://example.org/notes".to_owned()
                ),
                (
                    "www.example.com".to_owned(),
                    "https://www.example.com".to_owned()
                ),
            ]
        );
        // The body's runs, in order, read as the message.
        let world = app.world();
        let body = world
            .iter_entities()
            .find(|entity| {
                entity.get::<Children>().is_some_and(|children| {
                    children
                        .iter()
                        .any(|c| world.get::<MessageLink>(c).is_some())
                })
            })
            .expect("the message's text");
        let read: String = body
            .get::<Text>()
            .map(|text| text.0.clone())
            .into_iter()
            .chain(
                body.get::<Children>()
                    .expect("runs")
                    .iter()
                    .filter_map(|run| world.get::<TextSpan>(run).map(|span| span.0.clone())),
            )
            .collect();
        assert_eq!(read, BODY);
    }

    #[test]
    fn pressing_a_link_opens_it() {
        let (mut app, recorded) = drawn_app();
        let (link, _, href) = links(&app)
            .into_iter()
            .find(|(_, text, _)| text.starts_with("https"))
            .expect("the web link");

        click(&mut app, link, PointerButton::Secondary);
        assert!(
            recorded.opened.lock().unwrap().is_empty(),
            "a right click opened it"
        );
        click(&mut app, link, PointerButton::Primary);

        assert_eq!(*recorded.opened.lock().unwrap(), [href]);
    }

    #[test]
    fn each_drawn_message_is_named_by_its_event_id() {
        let (app, _) = drawn_app();

        let rows: Vec<String> = app
            .world()
            .iter_entities()
            .filter_map(|entity| entity.get::<MessageRow>().map(|row| row.0.clone()))
            .collect();

        assert_eq!(rows, ["$1"]);
    }

    #[test]
    fn the_hover_bar_offers_copy_link() {
        let (mut app, recorded) = drawn_app();
        let world = app.world();
        let pill = world
            .iter_entities()
            .find(|entity| {
                entity.get::<Children>().is_some_and(|children| {
                    children.iter().any(|c| {
                        world
                            .get::<Text>(c)
                            .is_some_and(|text| text.0 == "Copy link")
                    })
                })
            })
            .map(|entity| entity.id())
            .expect("a Copy link pill");

        click(&mut app, pill, PointerButton::Primary);

        let copied = Arc::clone(&recorded.copied);
        assert!(run_until(&mut app, move |_| !copied
            .lock()
            .unwrap()
            .is_empty()));
        assert_eq!(
            *recorded.copied.lock().unwrap(),
            ["https://matrix.to/#/!a:example.org/$1?via=example.org"]
        );
    }
}
