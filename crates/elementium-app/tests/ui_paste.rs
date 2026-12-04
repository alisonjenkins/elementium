//! Pasting a picture into the composer: Ctrl+V (or Shift+Insert) with an image on the
//! clipboard shows it above the field, Enter sends it and then any typed text, and Escape
//! drops it. Headless, against the client fake and a stand-in clipboard.
#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unwrap_used
)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bevy::prelude::*;
use bevy::text::EditableText;
use elementium_app::client_bridge::{
    ClientHandle, OpenRoomRequested, OutgoingState, RoomsState, SignInRequested, TimelineState,
};
use elementium_app::client_port::{ClientPortError, FakePort, Password, PasswordSignIn};
use elementium_app::runtime::RuntimePlugin;
use elementium_app::ui::ChatLogicPlugin;
use elementium_app::ui::composer::ComposerInput;
use elementium_app::ui::focus::{FocusStop, UiFocus};
use elementium_app::ui::paste::{
    ClipboardImages, ImagePasted, PastedImage, PendingAttachment, RemoveAttachment,
    attachment_label, from_file, from_rgba,
};
use elementium_client::fake::{FakeClient, Operation};
use elementium_client::{
    Decryption, EventItem, EventRef, ItemBody, ItemContent, Membership, RoomSummary, SendState,
    Sender, TimelineItem, UnreadCounts,
};

const USER: &str = "@tester1:example.org";
const PASSWORD: &str = "correct horse battery staple";
const LIMIT: u64 = 100 * 1024 * 1024;

fn room(id: &str, name: &str) -> RoomSummary {
    RoomSummary {
        call: Vec::new(),
        avatar: None,
        room_id: id.to_owned(),
        display_name: name.to_owned(),
        encrypted: true,
        unread: UnreadCounts {
            messages: 0,
            notifications: 0,
            highlights: 0,
        },
        membership: Membership::Joined,
        kind: elementium_client::RoomKind::Room,
    }
}

fn message(id: &str, from: &str, body: &str) -> TimelineItem {
    TimelineItem {
        id: id.to_owned(),
        body: ItemBody::Event(Box::new(EventItem {
            event_ref: EventRef::Remote {
                event_id: format!("${id}"),
            },
            sender: Sender {
                avatar: None,
                user_id: format!("@{from}:example.org"),
                display_name: Some(from.to_owned()),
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

fn chatty() -> FakeClient {
    FakeClient::new()
        .with_account(USER, PASSWORD)
        .with_room(
            room("!a:example.org", "General"),
            vec![message("1", "alice", "hello")],
        )
        .with_room(
            room("!b:example.org", "Releases"),
            vec![message("2", "carol", "shipped")],
        )
}

/// A 4 by 2 picture, red.
fn picture() -> PastedImage {
    let rgba = [255, 0, 0, 255].repeat(8);
    from_rgba(4, 2, rgba, LIMIT).expect("a small picture encodes")
}

/// A clipboard stand-in: hands out `content` and counts the reads.
fn clipboard(content: Option<PastedImage>) -> (ClipboardImages, Arc<AtomicUsize>) {
    let reads = Arc::new(AtomicUsize::new(0));
    let counted = reads.clone();
    let content = Arc::new(Mutex::new(content));
    let source = ClipboardImages::new(move || {
        counted.fetch_add(1, Ordering::SeqCst);
        let image = content.lock().unwrap().clone();
        Box::pin(async move { Ok(image) })
    });
    (source, reads)
}

fn app_over(client: &FakeClient, source: ClipboardImages) -> App {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, RuntimePlugin, ChatLogicPlugin))
        .insert_resource(ClientHandle::new(Arc::new(FakePort::new(client.clone()))))
        .insert_resource(source);
    app
}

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

/// A few frames with nothing expected to happen.
fn settle(app: &mut App) {
    for _ in 0..10 {
        app.update();
        std::thread::sleep(Duration::from_millis(2));
    }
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

fn composer_text(app: &mut App) -> String {
    let mut query = app.world_mut().query::<(&ComposerInput, &EditableText)>();
    query
        .iter(app.world())
        .next()
        .map(|(_, input)| input.value().to_string())
        .expect("a composer")
}

/// Signed in, the first room open, a composer holding `text` with the focus.
fn ready(client: &FakeClient, source: ClipboardImages, text: &str) -> App {
    let mut app = app_over(client, source);
    app.world_mut()
        .write_message(SignInRequested(PasswordSignIn {
            homeserver: "https://example.org".to_owned(),
            username: USER.to_owned(),
            password: Password::new(PASSWORD.to_owned()),
        }));
    assert!(run_until(&mut app, |w| w.resource::<RoomsState>().loaded));
    open(&mut app, "!a:example.org");
    app.world_mut()
        .spawn((ComposerInput, EditableText::new(text)));
    tap(&mut app, &[KeyCode::Tab]);
    tap(&mut app, &[KeyCode::Tab]);
    assert_eq!(app.world().resource::<UiFocus>().stop, FocusStop::Composer);
    app
}

fn pending(app: &App) -> Option<(String, String)> {
    app.world()
        .resource::<PendingAttachment>()
        .0
        .as_ref()
        .map(|attachment| {
            (
                attachment.room_id.clone(),
                attachment.image.filename.clone(),
            )
        })
}

fn has_pending(w: &World) -> bool {
    w.resource::<PendingAttachment>().0.is_some()
}

/// What the room's timeline shows after the opening "hello": pictures as "[picture name]".
fn sent(app: &App) -> Vec<String> {
    app.world()
        .resource::<TimelineState>()
        .items
        .iter()
        .skip(1)
        .filter_map(|item| match &item.body {
            ItemBody::Event(event) => match &event.content {
                ItemContent::Text { body } => Some(body.clone()),
                ItemContent::Image { body, .. } => Some(format!("[picture {body}]")),
                ItemContent::File { name, .. } => Some(format!("[file {name}]")),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

// ---- reading the clipboard -------------------------------------------------------------

#[test]
fn ctrl_v_with_a_picture_on_the_clipboard_attaches_it_without_sending() {
    let client = chatty();
    let (source, _) = clipboard(Some(picture()));
    let mut app = ready(&client, source, "look");

    tap(&mut app, &[KeyCode::ControlLeft, KeyCode::KeyV]);

    assert!(run_until(&mut app, has_pending));
    assert_eq!(
        pending(&app),
        Some(("!a:example.org".to_owned(), "image.png".to_owned()))
    );
    settle(&mut app);
    assert!(sent(&app).is_empty(), "nothing goes until Enter");
    assert_eq!(composer_text(&mut app), "look", "the typed text stays");
}

#[test]
fn shift_insert_pastes_a_picture_too() {
    let (source, _) = clipboard(Some(picture()));
    let mut app = ready(&chatty(), source, "");

    tap(&mut app, &[KeyCode::ShiftLeft, KeyCode::Insert]);

    assert!(run_until(&mut app, has_pending));
}

#[test]
fn ctrl_v_with_only_text_on_the_clipboard_attaches_nothing() {
    let (source, reads) = clipboard(None);
    let mut app = ready(&chatty(), source, "");

    tap(&mut app, &[KeyCode::ControlLeft, KeyCode::KeyV]);

    assert!(run_until(&mut app, |_| reads.load(Ordering::SeqCst) == 1));
    settle(&mut app);
    assert_eq!(pending(&app), None);
}

#[test]
fn ctrl_v_outside_the_composer_does_not_read_the_clipboard() {
    let (source, reads) = clipboard(Some(picture()));
    let mut app = ready(&chatty(), source, "");
    tap(&mut app, &[KeyCode::Escape]);
    assert_ne!(app.world().resource::<UiFocus>().stop, FocusStop::Composer);

    tap(&mut app, &[KeyCode::ControlLeft, KeyCode::KeyV]);
    settle(&mut app);

    assert_eq!(reads.load(Ordering::SeqCst), 0);
    assert_eq!(pending(&app), None);
}

#[test]
fn a_picture_pasted_in_the_browser_attaches_the_same_way() {
    let mut app = ready(&chatty(), clipboard(None).0, "");
    let pasted = from_file("shot.webp", vec![1, 2, 3], LIMIT).expect("small enough");

    app.world_mut().write_message(ImagePasted(Ok(pasted)));

    assert!(run_until(&mut app, has_pending));
    assert_eq!(
        pending(&app),
        Some(("!a:example.org".to_owned(), "shot.webp".to_owned()))
    );
}

#[test]
fn a_paste_that_fails_says_why_under_the_field() {
    let mut app = ready(&chatty(), clipboard(None).0, "");

    app.world_mut()
        .write_message(ImagePasted(Err(ClientPortError::FileTooLarge {
            filename: "image.png".to_owned(),
            limit_mib: 100,
        })));

    assert!(run_until(&mut app, |w| w
        .resource::<OutgoingState>()
        .error
        .is_some()));
    assert_eq!(pending(&app), None);
}

// ---- sending and dropping --------------------------------------------------------------

#[test]
fn enter_sends_the_picture_then_the_typed_text_and_clears_both() {
    let client = chatty();
    let (source, _) = clipboard(Some(picture()));
    let mut app = ready(&client, source, "look at this");
    tap(&mut app, &[KeyCode::ControlLeft, KeyCode::KeyV]);
    assert!(run_until(&mut app, has_pending));

    tap(&mut app, &[KeyCode::Enter]);

    assert!(run_until(&mut app, |w| w.resource::<OutgoingState>().sent == 1));
    assert_eq!(sent(&app), ["[picture image.png]", "look at this"]);
    assert_eq!(pending(&app), None);
    assert_eq!(composer_text(&mut app), "");
}

#[test]
fn enter_with_an_empty_field_sends_only_the_picture() {
    let client = chatty();
    let (source, _) = clipboard(Some(picture()));
    let mut app = ready(&client, source, "");
    tap(&mut app, &[KeyCode::ControlLeft, KeyCode::KeyV]);
    assert!(run_until(&mut app, has_pending));

    tap(&mut app, &[KeyCode::Enter]);

    assert!(run_until(&mut app, |w| !has_pending(w)));
    settle(&mut app);
    assert_eq!(sent(&app), ["[picture image.png]"]);
}

#[test]
fn a_picture_the_server_refuses_stays_attached_with_the_text() {
    let client = chatty();
    client.fail_next(Operation::SendFile, "too big for the server");
    let (source, _) = clipboard(Some(picture()));
    let mut app = ready(&client, source, "look");
    tap(&mut app, &[KeyCode::ControlLeft, KeyCode::KeyV]);
    assert!(run_until(&mut app, has_pending));

    tap(&mut app, &[KeyCode::Enter]);

    assert!(run_until(&mut app, |w| w
        .resource::<OutgoingState>()
        .error
        .is_some()));
    settle(&mut app);
    assert!(has_pending(app.world()), "kept to try again");
    assert_eq!(composer_text(&mut app), "look");
    assert!(sent(&app).is_empty());
}

#[test]
fn escape_in_the_composer_drops_the_picture_and_keeps_the_focus() {
    let client = chatty();
    let (source, _) = clipboard(Some(picture()));
    let mut app = ready(&client, source, "");
    tap(&mut app, &[KeyCode::ControlLeft, KeyCode::KeyV]);
    assert!(run_until(&mut app, has_pending));

    tap(&mut app, &[KeyCode::Escape]);

    assert_eq!(pending(&app), None);
    assert_eq!(app.world().resource::<UiFocus>().stop, FocusStop::Composer);
    settle(&mut app);
    assert!(sent(&app).is_empty());
}

#[test]
fn the_preview_close_button_drops_the_picture() {
    let (source, _) = clipboard(Some(picture()));
    let mut app = ready(&chatty(), source, "");
    tap(&mut app, &[KeyCode::ControlLeft, KeyCode::KeyV]);
    assert!(run_until(&mut app, has_pending));

    app.world_mut().write_message(RemoveAttachment);
    app.update();

    assert_eq!(pending(&app), None);
}

#[test]
fn opening_another_room_drops_the_picture() {
    let (source, _) = clipboard(Some(picture()));
    let mut app = ready(&chatty(), source, "");
    tap(&mut app, &[KeyCode::ControlLeft, KeyCode::KeyV]);
    assert!(run_until(&mut app, has_pending));

    open(&mut app, "!b:example.org");
    app.update();

    assert_eq!(pending(&app), None);
}

// ---- the picture itself ----------------------------------------------------------------

#[test]
fn clipboard_pixels_become_a_png_with_a_small_preview() {
    let rgba = [0, 128, 255, 255].repeat(1000 * 500);

    let image = from_rgba(1000, 500, rgba, LIMIT).expect("encodes");

    assert_eq!(image.filename, "image.png");
    let decoded = image::load_from_memory(&image.bytes).expect("a PNG");
    assert_eq!((decoded.width(), decoded.height()), (1000, 500));
    let preview = image.preview.expect("a preview");
    assert!(preview.width() <= 240 && preview.height() <= 240);
    assert_eq!(preview.width(), 240, "keeps its shape");
}

#[test]
fn pixels_that_do_not_fill_the_picture_are_refused() {
    assert!(from_rgba(4, 4, vec![0; 3], LIMIT).is_err());
}

#[test]
fn a_picture_over_the_limit_is_refused_by_name() {
    let rgba = [7, 7, 7, 255].repeat(64);
    assert!(matches!(
        from_rgba(8, 8, rgba, 10),
        Err(ClientPortError::FileTooLarge { filename, .. }) if filename == "image.png"
    ));
    assert!(matches!(
        from_file("big.png", vec![0; 11], 10),
        Err(ClientPortError::FileTooLarge { filename, .. }) if filename == "big.png"
    ));
}

#[test]
fn a_browser_file_with_no_name_is_called_image_png() {
    let image = from_file("", vec![1], LIMIT).expect("small");
    assert_eq!(image.filename, "image.png");
    assert!(image.preview.is_none(), "not a picture that decodes");
}

#[test]
fn the_preview_label_names_the_file_its_size_and_the_keys() {
    let image = from_file("shot.png", vec![0; 2048], LIMIT).expect("small");
    assert_eq!(
        attachment_label(&image),
        "shot.png \u{b7} 2.0 KB \u{b7} Enter to send, Esc to remove"
    );
}
