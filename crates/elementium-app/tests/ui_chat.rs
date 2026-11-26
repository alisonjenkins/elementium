//! US1 in the 3D interface, headless, against the client fake: sign in, see the rooms, select
//! one, and the open-room request reaches the client. No window, no GPU, no homeserver.
#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unwrap_used
)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use bevy::prelude::*;
use bevy::text::EditableText;
use elementium_app::client_bridge::{
    AuthState, ClientHandle, OpenRoomRequested, OutgoingState, RestoreRequested, RoomOpenState,
    RoomsState, SendMessageRequested, SignInError, SignInRequested, TimelineState,
};
use elementium_app::client_port::{FakePort, Password, PasswordSignIn};
use elementium_app::runtime::RuntimePlugin;
use elementium_app::ui::ChatLogicPlugin;
use elementium_app::ui::room_list::{RoomNav, RoomSelection, moved_to, row_label};
use elementium_app::ui::sign_in::{FormError, SignInField, SignInFormError, SubmitSignIn};
use elementium_client::fake::{FakeClient, Operation};
use elementium_client::{
    Decryption, EventItem, EventRef, ItemBody, ItemContent, Membership, RoomSummary, SendState,
    Sender, TimelineItem, UnreadCounts,
};

const USER: &str = "@tester1:example.org";
const PASSWORD: &str = "correct horse battery staple";

fn room(id: &str, name: &str, unread: u64) -> RoomSummary {
    RoomSummary {
        room_id: id.to_owned(),
        display_name: name.to_owned(),
        encrypted: true,
        unread: UnreadCounts {
            notifications: unread,
            highlights: 0,
        },
        membership: Membership::Joined,
    }
}

fn fake() -> FakeClient {
    FakeClient::new()
        .with_account(USER, PASSWORD)
        .with_room(room("!a:example.org", "General", 0), vec![])
        .with_room(room("!b:example.org", "Releases", 3), vec![])
}

fn app_over(client: &FakeClient) -> App {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, RuntimePlugin, ChatLogicPlugin))
        .insert_resource(ClientHandle::new(Arc::new(FakePort::new(client.clone()))));
    app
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

fn sign_in_request(user: &str, password: &str) -> SignInRequested {
    SignInRequested(PasswordSignIn {
        homeserver: "https://example.org".to_owned(),
        username: user.to_owned(),
        password: Password::new(password.to_owned()),
    })
}

fn signed_in_app(client: &FakeClient) -> App {
    let mut app = app_over(client);
    app.world_mut()
        .write_message(sign_in_request(USER, PASSWORD));
    assert!(run_until(&mut app, |w| w.resource::<RoomsState>().loaded));
    app
}

#[test]
fn sign_in_shows_the_rooms() {
    let mut app = app_over(&fake());
    app.world_mut()
        .write_message(sign_in_request(USER, PASSWORD));

    assert!(run_until(&mut app, |w| w.resource::<RoomsState>().loaded));

    let world = app.world();
    assert!(matches!(
        world.resource::<AuthState>(),
        AuthState::SignedIn(info) if info.user_id == USER
    ));
    let rooms = &world.resource::<RoomsState>().rooms;
    let names: Vec<_> = rooms.iter().map(|r| r.display_name.as_str()).collect();
    assert_eq!(names, ["General", "Releases"]);
    assert_eq!(rooms[1].unread.notifications, 3);
}

#[test]
fn a_wrong_password_is_shown_as_text_and_no_rooms_load() {
    let mut app = app_over(&fake());
    app.world_mut()
        .write_message(sign_in_request(USER, "wrong"));

    assert!(run_until(&mut app, |w| w
        .resource::<SignInError>()
        .0
        .is_some()));

    let world = app.world();
    assert!(matches!(
        world.resource::<AuthState>(),
        AuthState::SignedOut
    ));
    let shown = world
        .resource::<SignInError>()
        .0
        .as_ref()
        .map(ToString::to_string);
    assert_eq!(shown.as_deref(), Some("The username or password is wrong."));
    assert!(world.resource::<RoomsState>().rooms.is_empty());
}

#[test]
fn a_failing_client_is_shown_as_text_without_its_internals() {
    let client = fake();
    client.fail_next(Operation::SignInPassword, "secret-internal-detail");
    let mut app = app_over(&client);
    app.world_mut()
        .write_message(sign_in_request(USER, PASSWORD));

    assert!(run_until(&mut app, |w| w
        .resource::<SignInError>()
        .0
        .is_some()));

    let shown = app
        .world()
        .resource::<SignInError>()
        .0
        .as_ref()
        .map(ToString::to_string)
        .unwrap_or_default();
    assert_eq!(shown, "Signing in failed. The log has details.");
}

#[test]
fn a_second_attempt_after_a_failure_can_succeed() {
    let mut app = app_over(&fake());
    app.world_mut()
        .write_message(sign_in_request(USER, "wrong"));
    assert!(run_until(&mut app, |w| w
        .resource::<SignInError>()
        .0
        .is_some()));

    app.world_mut()
        .write_message(sign_in_request(USER, PASSWORD));

    assert!(run_until(&mut app, |w| w.resource::<RoomsState>().loaded));
    assert!(app.world().resource::<SignInError>().0.is_none());
}

#[test]
fn a_saved_session_restores_without_a_password() {
    let client = fake();
    drop(signed_in_app(&client));
    let mut relaunched = app_over(&client);

    relaunched.world_mut().write_message(RestoreRequested);

    assert!(run_until(&mut relaunched, |w| w
        .resource::<RoomsState>()
        .loaded));
    assert!(matches!(
        relaunched.world().resource::<AuthState>(),
        AuthState::SignedIn(_)
    ));
}

#[test]
fn restoring_with_nothing_saved_says_so() {
    let mut app = app_over(&fake());

    app.world_mut().write_message(RestoreRequested);

    // Restore failing is not a sign-in failure the user caused; it still reads as text.
    assert!(run_until(&mut app, |w| w
        .resource::<SignInError>()
        .0
        .is_some()));
    let shown = app
        .world()
        .resource::<SignInError>()
        .0
        .as_ref()
        .map(ToString::to_string);
    assert_eq!(
        shown.as_deref(),
        Some("There is no saved session. Sign in with your password.")
    );
}

#[test]
fn selecting_a_room_sends_the_open_request_to_the_client() {
    let mut app = signed_in_app(&fake());

    app.world_mut().write_message(RoomNav::Down);
    app.world_mut().write_message(RoomNav::Down);
    app.update();
    assert_eq!(
        app.world().resource::<RoomSelection>().room_id.as_deref(),
        Some("!b:example.org")
    );
    app.world_mut().write_message(RoomNav::Activate);

    assert!(run_until(&mut app, |w| {
        matches!(w.resource::<RoomOpenState>(), RoomOpenState::Open(_))
    }));
    assert!(matches!(
        app.world().resource::<RoomOpenState>(),
        RoomOpenState::Open(opened) if opened.room_id == "!b:example.org"
    ));
}

#[test]
fn a_room_the_client_refuses_to_open_is_shown_as_text() {
    let client = fake();
    let mut app = signed_in_app(&client);
    client.fail_next(Operation::OpenTimeline, "boom");

    app.world_mut().write_message(OpenRoomRequested {
        room_id: "!a:example.org".to_owned(),
    });

    assert!(run_until(&mut app, |w| {
        matches!(w.resource::<RoomOpenState>(), RoomOpenState::Failed { .. })
    }));
    let RoomOpenState::Failed { room_id, error } = app.world().resource::<RoomOpenState>() else {
        panic!("expected a failure");
    };
    assert_eq!(room_id, "!a:example.org");
    assert_eq!(
        error.to_string(),
        "Opening the room failed. The log has details."
    );
}

#[test]
fn activating_with_nothing_selected_opens_nothing() {
    let mut app = signed_in_app(&fake());

    app.world_mut().write_message(RoomNav::Activate);
    for _ in 0..10 {
        app.update();
        std::thread::sleep(Duration::from_millis(2));
    }

    assert!(matches!(
        app.world().resource::<RoomOpenState>(),
        RoomOpenState::Idle
    ));
}

#[test]
fn arrow_keys_and_enter_drive_the_list() {
    let mut app = signed_in_app(&fake());
    app.init_resource::<ButtonInput<KeyCode>>();

    for key in [KeyCode::ArrowDown, KeyCode::Enter] {
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(key);
        app.update();
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .release(key);
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .clear();
    }

    assert!(run_until(&mut app, |w| {
        matches!(w.resource::<RoomOpenState>(), RoomOpenState::Open(_))
    }));
    assert!(matches!(
        app.world().resource::<RoomOpenState>(),
        RoomOpenState::Open(opened) if opened.room_id == "!a:example.org"
    ));
}

#[test]
fn navigation_stops_at_the_ends_and_follows_the_room_not_the_row() {
    let rooms = [room("!a", "A", 0), room("!b", "B", 0), room("!c", "C", 0)];
    let id = |nav, from| moved_to(&rooms, from, nav).map(|r| r.room_id.as_str());

    assert_eq!(id(RoomNav::Down, None), Some("!a"));
    assert_eq!(id(RoomNav::Up, None), Some("!c"));
    assert_eq!(id(RoomNav::Down, Some("!b")), Some("!c"));
    assert_eq!(id(RoomNav::Down, Some("!c")), Some("!c"));
    assert_eq!(id(RoomNav::Up, Some("!a")), Some("!a"));
    assert_eq!(id(RoomNav::First, Some("!c")), Some("!a"));
    assert_eq!(id(RoomNav::Last, Some("!a")), Some("!c"));
    assert_eq!(id(RoomNav::Activate, Some("!a")), None);
    assert_eq!(moved_to(&[], None, RoomNav::Down), None);
    // A selection that is no longer in the list starts over.
    assert_eq!(id(RoomNav::Down, Some("!gone")), Some("!a"));
}

#[test]
fn a_row_shows_the_name_and_the_unread_count() {
    let mut mentioned = room("!m", "Ops", 2);
    mentioned.unread.highlights = 1;

    assert_eq!(row_label(&room("!a", "General", 0)), "General");
    assert_eq!(
        row_label(&room("!b", "Releases", 3)),
        "Releases  (3 unread)"
    );
    assert_eq!(row_label(&mentioned), "Ops  (2 unread, mentioned)");
}

// ---- the sign-in form -------------------------------------------------------------------

fn form_app(client: &FakeClient, homeserver: &str, user: &str, password: &str) -> App {
    let mut app = app_over(client);
    for (field, text) in [
        (SignInField::Homeserver, homeserver),
        (SignInField::Username, user),
        (SignInField::Password, password),
    ] {
        app.world_mut().spawn((field, EditableText::new(text)));
    }
    app
}

fn password_field_text(app: &mut App) -> String {
    let mut query = app.world_mut().query::<(&SignInField, &EditableText)>();
    query
        .iter(app.world())
        .find(|(field, _)| **field == SignInField::Password)
        .map(|(_, input)| input.value().to_string())
        .expect("a password field")
}

#[test]
fn submitting_the_form_signs_in_and_clears_the_password_field() {
    let mut app = form_app(&fake(), "https://example.org", USER, PASSWORD);

    app.world_mut().write_message(SubmitSignIn);

    assert!(run_until(&mut app, |w| w.resource::<RoomsState>().loaded));
    assert_eq!(password_field_text(&mut app), "");
}

#[test]
fn a_missing_field_is_reported_and_nothing_is_sent() {
    for (homeserver, user, password, expected) in [
        ("", USER, PASSWORD, FormError::MissingHomeserver),
        (
            "https://example.org",
            "  ",
            PASSWORD,
            FormError::MissingUsername,
        ),
        ("https://example.org", USER, "", FormError::MissingPassword),
    ] {
        let mut app = form_app(&fake(), homeserver, user, password);

        app.world_mut().write_message(SubmitSignIn);
        for _ in 0..5 {
            app.update();
        }

        assert_eq!(app.world().resource::<SignInFormError>().0, Some(expected));
        assert!(matches!(
            app.world().resource::<AuthState>(),
            AuthState::SignedOut
        ));
    }
}

// ---- the open room's timeline and sending -------------------------------------------------

fn message(id: &str, from: &str, body: &str) -> TimelineItem {
    TimelineItem {
        id: id.to_owned(),
        body: ItemBody::Event(Box::new(EventItem {
            event_ref: EventRef::Remote {
                event_id: format!("${id}"),
            },
            sender: Sender {
                user_id: format!("@{from}:example.org"),
                display_name: Some(from.to_owned()),
            },
            timestamp_ms: 1_700_000_000_000,
            content: ItemContent::Text {
                body: body.to_owned(),
            },
            decryption: Decryption::Plain,
            send_state: Some(SendState::Sent),
        })),
    }
}

fn chatty() -> FakeClient {
    FakeClient::new()
        .with_account(USER, PASSWORD)
        .with_room(
            room("!a:example.org", "General", 0),
            vec![message("1", "alice", "hello"), message("2", "bob", "hi")],
        )
        .with_room(
            room("!b:example.org", "Releases", 0),
            vec![message("3", "carol", "shipped")],
        )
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

fn bodies(app: &App) -> Vec<String> {
    app.world()
        .resource::<TimelineState>()
        .items
        .iter()
        .filter_map(|item| match &item.body {
            ItemBody::Event(event) => match &event.content {
                ItemContent::Text { body } => Some(body.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

#[test]
fn opening_a_room_loads_its_timeline() {
    let mut app = signed_in_app(&chatty());

    open(&mut app, "!a:example.org");

    assert_eq!(bodies(&app), ["hello", "hi"]);
}

#[test]
fn opening_another_room_replaces_the_timeline() {
    let mut app = signed_in_app(&chatty());
    open(&mut app, "!a:example.org");

    open(&mut app, "!b:example.org");

    assert_eq!(bodies(&app), ["shipped"]);
}

#[test]
fn a_sent_message_reaches_the_client_and_joins_the_timeline() {
    let client = chatty();
    let mut app = signed_in_app(&client);
    open(&mut app, "!a:example.org");

    app.world_mut().write_message(SendMessageRequested {
        room_id: "!a:example.org".to_owned(),
        body: "on my way".to_owned(),
    });

    assert!(run_until(&mut app, |w| {
        w.resource::<OutgoingState>().sent == 1 && w.resource::<TimelineState>().items.len() == 3
    }));
    assert_eq!(bodies(&app), ["hello", "hi", "on my way"]);
}

#[test]
fn a_failed_send_is_shown_as_text_and_counts_as_not_sent() {
    let client = chatty();
    let mut app = signed_in_app(&client);
    open(&mut app, "!a:example.org");
    client.fail_next(Operation::SendMessage, "secret-internal-detail");

    app.world_mut().write_message(SendMessageRequested {
        room_id: "!a:example.org".to_owned(),
        body: "lost".to_owned(),
    });

    assert!(run_until(&mut app, |w| w
        .resource::<OutgoingState>()
        .error
        .is_some()));
    let outgoing = app.world().resource::<OutgoingState>();
    assert_eq!(outgoing.sent, 0);
    assert!(!outgoing.in_flight);
    assert_eq!(
        outgoing.error.as_ref().map(ToString::to_string).as_deref(),
        Some("Sending the message failed. The log has details.")
    );
    assert_eq!(bodies(&app), ["hello", "hi"]);
}

#[test]
fn the_password_never_appears_in_debug_output() {
    let request = sign_in_request(USER, PASSWORD);
    let text = format!("{request:?}");
    assert!(!text.contains(PASSWORD), "{text}");
    assert!(text.contains("redacted"), "{text}");
}
