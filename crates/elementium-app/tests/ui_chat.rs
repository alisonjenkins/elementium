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

use bevy::input_focus::{FocusCause, InputFocus};
use bevy::prelude::*;
use bevy::text::EditableText;
use elementium_app::client_bridge::{
    AuthState, ClientHandle, CloseThreadRequested, HistoryState, LoadOlderRequested,
    OpenRoomRequested, OpenThreadRequested, OutgoingState, ReactionState, ReadReceiptState,
    RestoreRequested, RoomOpenState, RoomsState, SendFileRequested, SendMessageRequested,
    SignInError, SignInRequested, ThreadRef, ThreadState, TimelineState, ToggleReactionRequested,
    TypingState, latest_remote_event,
};
use elementium_app::client_port::{ClientPortError, FakePort, Password, PasswordSignIn};
use elementium_app::runtime::RuntimePlugin;
use elementium_app::ui::ChatLogicPlugin;
use elementium_app::ui::composer::{ComposerInput, compose, composer_notice, placeholder};
use elementium_app::ui::delete::{CancelDelete, Delete, DeleteRequested, PendingDelete};
use elementium_app::ui::edit::{CancelEdit, Edit, EditDraft, EditRequested};
use elementium_app::ui::emoji_picker::{
    EmojiPicker, EmojiSearchField, JumpToSection, OpenEmojiPickerRequested, PickEmoji,
    RecentEmoji, Section,
};
use elementium_app::ui::focus::{FocusStop, OpenPanels, UiFocus};
use elementium_app::ui::focus_ring::{FocusRingViewPlugin, ring};
use elementium_app::ui::reply::{CancelReply, Reply, ReplyDraft, ReplyRequested};
use elementium_app::ui::room_list::{RoomNav, RoomSelection, call_names, moved_to, row_label};
use elementium_app::ui::save_diagnostics::SaveDiagnostics;
use elementium_app::ui::sign_in::{
    FormError, SignInField, SignInFormError, SubmitSignIn, SubmitSso,
};
use elementium_app::ui::timeline::{self, TimelineView};
use elementium_app::ui::typing::typing_line;
use elementium_client::fake::{FakeClient, Operation};
use elementium_client::{
    CallMember, Decryption, EventItem, EventRef, ItemBody, ItemContent, Media, Membership,
    Reaction, RoomSummary, SendState, Sender, TimelineItem, UnreadCounts,
};

const USER: &str = "@tester1:example.org";
const PASSWORD: &str = "correct horse battery staple";

fn room(id: &str, name: &str, unread: u64) -> RoomSummary {
    RoomSummary {
        call: Vec::new(),
        avatar: None,
        room_id: id.to_owned(),
        display_name: name.to_owned(),
        encrypted: true,
        unread: UnreadCounts {
            messages: 0,
            notifications: unread,
            highlights: 0,
        },
        membership: Membership::Joined,
        kind: elementium_client::RoomKind::Room,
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
fn a_session_the_homeserver_ends_returns_to_sign_in_with_the_reason() {
    let client = fake();
    let mut app = signed_in_app(&client);

    client.end_session();

    assert!(run_until(&mut app, |w| matches!(
        w.resource::<AuthState>(),
        AuthState::SignedOut
    )));
    let world = app.world();
    assert!(matches!(
        world.resource::<SignInError>().0,
        Some(ClientPortError::SessionEnded)
    ));
    assert!(world.resource::<RoomsState>().rooms.is_empty());
    assert!(!world.resource::<RoomsState>().loaded);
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
    assert_eq!(moved_to::<RoomSummary>(&[], None, RoomNav::Down), None);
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

#[test]
fn a_room_in_a_call_lists_who_is_in_it_by_name_or_handle() {
    let mut calling = room("!c", "Hangout", 0);
    calling.call = vec![
        CallMember {
            user_id: "@ada:example.org".to_owned(),
            display_name: Some("Ada".to_owned()),
            avatar: None,
        },
        CallMember {
            user_id: "@grace:example.org".to_owned(),
            display_name: None,
            avatar: None,
        },
    ];

    assert_eq!(call_names(&calling), ["Ada", "grace"]);
    assert!(call_names(&room("!q", "Quiet", 0)).is_empty());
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
        thread_root: None,
        in_reply_to: None,
        mentions: Vec::new(),
    });

    assert!(run_until(&mut app, |w| {
        w.resource::<OutgoingState>().sent == 1 && w.resource::<TimelineState>().items.len() == 3
    }));
    assert_eq!(bodies(&app), ["hello", "hi", "on my way"]);
}

#[test]
fn a_sent_file_joins_the_timeline_without_counting_as_a_message() {
    let mut app = signed_in_app(&chatty());
    open(&mut app, "!a:example.org");

    app.world_mut().write_message(SendFileRequested {
        room_id: "!a:example.org".to_owned(),
        thread_root: None,
        filename: "plan.pdf".to_owned(),
        bytes: b"%PDF".to_vec(),
    });

    assert!(run_until(&mut app, |w| {
        w.resource::<TimelineState>().items.len() == 3
    }));
    let outgoing = app.world().resource::<OutgoingState>();
    assert!(!outgoing.in_flight && outgoing.error.is_none());
    assert_eq!(outgoing.sent, 0, "the composer keeps what was typed");
    let last = app
        .world()
        .resource::<TimelineState>()
        .items
        .last()
        .cloned();
    assert!(matches!(
        last.map(|item| item.body),
        Some(ItemBody::Event(event)) if matches!(
            &event.content,
            ItemContent::File { name, size: Some(4), .. } if name == "plan.pdf"
        )
    ));
}

#[test]
fn a_toggled_reaction_shows_on_the_message_and_goes_again() {
    let mut app = signed_in_app(&chatty());
    open(&mut app, "!a:example.org");
    let toggle = |app: &mut App| {
        app.world_mut().write_message(ToggleReactionRequested {
            room_id: "!a:example.org".to_owned(),
            event_id: "$1".to_owned(),
            key: "🎉".to_owned(),
        });
    };
    let reactions = |w: &World| match &w.resource::<TimelineState>().items[0].body {
        ItemBody::Event(event) => event.reactions.clone(),
        _ => Vec::new(),
    };

    toggle(&mut app);
    assert!(run_until(&mut app, |w| !reactions(w).is_empty()));
    assert_eq!(
        reactions(app.world()),
        [Reaction {
            key: "🎉".to_owned(),
            count: 1,
            mine: true
        }]
    );
    app.update();
    let chips: Vec<_> = app.world().resource::<TimelineView>().rows[0]
        .reactions
        .iter()
        .map(|chip| (chip.label.clone(), chip.mine))
        .collect();
    assert_eq!(chips, [("🎉 1".to_owned(), true)]);

    toggle(&mut app);
    assert!(run_until(&mut app, |w| reactions(w).is_empty()));
    assert!(app.world().resource::<ReactionState>().error.is_none());
}

#[test]
fn a_sent_reply_joins_the_timeline_quoting_the_message_it_answers() {
    let mut app = signed_in_app(&chatty());
    open(&mut app, "!a:example.org");

    app.world_mut().write_message(SendMessageRequested {
        room_id: "!a:example.org".to_owned(),
        body: "hey".to_owned(),
        thread_root: None,
        in_reply_to: Some("$1".to_owned()),
        mentions: Vec::new(),
    });

    assert!(run_until(&mut app, |w| {
        w.resource::<OutgoingState>().sent == 1 && w.resource::<TimelineState>().items.len() == 3
    }));
    assert_eq!(bodies(&app), ["hello", "hi", "hey"]);
    let quote = app
        .world()
        .resource::<TimelineState>()
        .items
        .last()
        .and_then(|item| match &item.body {
            ItemBody::Event(event) => event.in_reply_to.clone(),
            _ => None,
        })
        .expect("the reply quotes a message");
    assert_eq!(quote.event_id, "$1");
    assert_eq!(
        quote.quoted.map(|quoted| quoted.content),
        Some(ItemContent::Text {
            body: "hello".to_owned()
        })
    );

    app.update();
    let view = app.world().resource::<TimelineView>();
    let quotes: Vec<_> = view.rows.iter().map(|row| row.quote.as_deref()).collect();
    assert_eq!(quotes, [None, None, Some("alice: hello")]);
    assert_eq!(view.rows[0].event_id.as_deref(), Some("$1"));
}

#[test]
fn a_quote_shows_one_short_line_of_the_message_it_answers() {
    assert_eq!(timeline::preview("lunch?", 80), "lunch?");
    assert_eq!(timeline::preview("first line\nsecond", 80), "first line...");
    assert_eq!(timeline::preview("abcdef", 3), "abc...");
    assert_eq!(timeline::preview("ab de", 3), "ab...");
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
        thread_root: None,
        in_reply_to: None,
        mentions: Vec::new(),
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

// ---- older history ---------------------------------------------------------------------

/// General has three older messages before its two newest. The fake reveals two per page.
fn with_history() -> FakeClient {
    chatty().with_history(
        "!a:example.org",
        vec![
            message("h1", "dave", "first"),
            message("h2", "dave", "second"),
            message("h3", "dave", "third"),
        ],
    )
}

fn load_older(app: &mut App, room_id: &str) {
    app.world_mut().write_message(LoadOlderRequested {
        room_id: room_id.to_owned(),
    });
    app.update();
    assert!(run_until(app, |w| !w.resource::<HistoryState>().loading));
}

#[test]
fn loading_older_history_puts_it_before_the_timeline_until_the_start() {
    let mut app = signed_in_app(&with_history());
    open(&mut app, "!a:example.org");

    load_older(&mut app, "!a:example.org");
    assert!(run_until(&mut app, |w| w
        .resource::<TimelineState>()
        .items
        .len()
        == 4));
    assert_eq!(bodies(&app), ["second", "third", "hello", "hi"]);
    assert!(!app.world().resource::<HistoryState>().reached_start);

    load_older(&mut app, "!a:example.org");
    assert!(run_until(&mut app, |w| w
        .resource::<TimelineState>()
        .items
        .len()
        == 5));
    assert_eq!(bodies(&app), ["first", "second", "third", "hello", "hi"]);
    assert!(app.world().resource::<HistoryState>().reached_start);
}

#[test]
fn nothing_more_is_asked_for_once_the_start_is_reached() {
    let client = with_history();
    let mut app = signed_in_app(&client);
    open(&mut app, "!a:example.org");
    load_older(&mut app, "!a:example.org");
    load_older(&mut app, "!a:example.org");
    assert!(app.world().resource::<HistoryState>().reached_start);
    client.fail_always(Operation::PaginateBack, "should not be asked");

    load_older(&mut app, "!a:example.org");

    assert!(app.world().resource::<HistoryState>().error.is_none());
}

#[test]
fn a_request_for_a_room_that_is_not_open_is_ignored() {
    let client = with_history();
    let mut app = signed_in_app(&client);
    open(&mut app, "!b:example.org");
    client.fail_always(Operation::PaginateBack, "should not be asked");

    load_older(&mut app, "!a:example.org");

    assert!(app.world().resource::<HistoryState>().error.is_none());
    assert_eq!(bodies(&app), ["shipped"]);
}

#[test]
fn older_history_that_fails_to_load_is_shown_as_text_and_can_be_retried() {
    let client = with_history();
    let mut app = signed_in_app(&client);
    open(&mut app, "!a:example.org");
    client.fail_next(Operation::PaginateBack, "secret-internal-detail");

    load_older(&mut app, "!a:example.org");
    assert_eq!(
        app.world()
            .resource::<HistoryState>()
            .error
            .as_ref()
            .map(ToString::to_string)
            .as_deref(),
        Some("Loading older messages failed. The log has details.")
    );
    assert_eq!(bodies(&app), ["hello", "hi"]);

    load_older(&mut app, "!a:example.org");
    assert!(app.world().resource::<HistoryState>().error.is_none());
    assert!(run_until(&mut app, |w| w
        .resource::<TimelineState>()
        .items
        .len()
        == 4));
}

/// At startup the timeline view is empty, so "near the top", while the room is still opening.
/// A request then used to reach the client before it had a timeline, fail as an unknown room,
/// and not be asked again until the reader scrolled: the room showed only what the next sync
/// brought, many seconds later.
#[test]
fn older_history_waits_for_the_room_to_open_and_is_then_asked_for() {
    let client = with_history();
    let mut app = signed_in_app(&client);
    *app.world_mut().resource_mut::<TimelineState>() = TimelineState {
        room_id: Some("!a:example.org".to_owned()),
        ..TimelineState::default()
    };
    *app.world_mut().resource_mut::<RoomOpenState>() = RoomOpenState::Opening {
        room_id: "!a:example.org".to_owned(),
    };
    app.update();
    client.fail_always(Operation::PaginateBack, "not open yet");

    load_older(&mut app, "!a:example.org");
    let history = app.world().resource::<HistoryState>();
    assert!(history.error.is_none(), "asked before the room was open");
    assert_eq!(history.room_id, None);

    *app.world_mut().resource_mut::<RoomOpenState>() =
        RoomOpenState::Open(elementium_app::client_port::OpenedRoom {
            room_id: "!a:example.org".to_owned(),
        });
    app.update();
    assert_eq!(
        app.world().resource::<HistoryState>().room_id.as_deref(),
        Some("!a:example.org")
    );
    load_older(&mut app, "!a:example.org");
    assert!(
        app.world().resource::<HistoryState>().error.is_some(),
        "the request reaches the client once the room is open"
    );
}

#[test]
fn opening_another_room_starts_its_history_afresh() {
    let mut app = signed_in_app(&with_history());
    open(&mut app, "!a:example.org");
    load_older(&mut app, "!a:example.org");
    load_older(&mut app, "!a:example.org");
    assert!(app.world().resource::<HistoryState>().reached_start);

    open(&mut app, "!b:example.org");

    let history = app.world().resource::<HistoryState>();
    assert!(!history.reached_start);
    assert!(!history.loading);
}

// ---- threads ---------------------------------------------------------------------------

fn reply(id: &str, from: &str, body: &str, root: &str) -> TimelineItem {
    let mut item = message(id, from, body);
    if let ItemBody::Event(event) = &mut item.body {
        event.thread_root = Some(root.to_owned());
    }
    item
}

fn threaded() -> FakeClient {
    let mut root = message("1", "alice", "plans?");
    if let ItemBody::Event(event) = &mut root.body {
        event.thread_replies = 1;
    }
    FakeClient::new()
        .with_account(USER, PASSWORD)
        .with_room(
            room("!a:example.org", "General", 0),
            vec![
                root,
                message("2", "bob", "lunch"),
                reply("3", "carol", "friday", "$1"),
            ],
        )
        .with_room(
            room("!b:example.org", "Releases", 0),
            vec![message("4", "dave", "shipped")],
        )
}

fn open_thread(app: &mut App, room_id: &str, root: &str) {
    app.world_mut().write_message(OpenThreadRequested {
        room_id: room_id.to_owned(),
        root: root.to_owned(),
    });
    assert!(run_until(app, |w| !w
        .resource::<ThreadState>()
        .items
        .is_empty()));
}

fn thread_bodies(app: &App) -> Vec<String> {
    app.world()
        .resource::<ThreadState>()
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

fn root_replies(app: &App) -> u32 {
    app.world()
        .resource::<TimelineState>()
        .items
        .iter()
        .find_map(|item| match &item.body {
            ItemBody::Event(event)
                if event.event_ref
                    == (EventRef::Remote {
                        event_id: "$1".into(),
                    }) =>
            {
                Some(event.thread_replies)
            }
            _ => None,
        })
        .expect("the root is in the timeline")
}

#[test]
fn opening_a_thread_shows_its_root_then_its_replies() {
    let mut app = signed_in_app(&threaded());
    open(&mut app, "!a:example.org");

    open_thread(&mut app, "!a:example.org", "$1");

    assert_eq!(thread_bodies(&app), ["plans?", "friday"]);
    assert_eq!(
        app.world().resource::<ThreadState>().open,
        Some(ThreadRef {
            room_id: "!a:example.org".to_owned(),
            root: "$1".to_owned(),
        })
    );
}

#[test]
fn a_thread_reply_joins_the_thread_and_counts_on_the_root() {
    let mut app = signed_in_app(&threaded());
    open(&mut app, "!a:example.org");
    open_thread(&mut app, "!a:example.org", "$1");

    app.world_mut().write_message(SendMessageRequested {
        room_id: "!a:example.org".to_owned(),
        body: "works for me".to_owned(),
        thread_root: Some("$1".to_owned()),
        in_reply_to: None,
        mentions: Vec::new(),
    });

    assert!(run_until(&mut app, |w| w
        .resource::<ThreadState>()
        .items
        .len()
        == 3));
    assert_eq!(thread_bodies(&app), ["plans?", "friday", "works for me"]);
    assert!(run_until(&mut app, |w| w.resource::<OutgoingState>().sent == 1));
    assert!(run_until(&mut app, |w| {
        w.resource::<TimelineState>()
            .items
            .iter()
            .any(|item| matches!(&item.body, ItemBody::Event(event) if event.thread_replies == 2))
    }));
    assert_eq!(root_replies(&app), 2);
}

#[test]
fn closing_the_thread_returns_to_the_room() {
    let mut app = signed_in_app(&threaded());
    open(&mut app, "!a:example.org");
    open_thread(&mut app, "!a:example.org", "$1");

    app.world_mut().write_message(CloseThreadRequested);
    app.update();

    let thread = app.world().resource::<ThreadState>();
    assert_eq!(thread.open, None);
    assert!(thread.items.is_empty());
}

#[test]
fn opening_another_room_closes_the_thread() {
    let mut app = signed_in_app(&threaded());
    open(&mut app, "!a:example.org");
    open_thread(&mut app, "!a:example.org", "$1");

    open(&mut app, "!b:example.org");

    let thread = app.world().resource::<ThreadState>();
    assert_eq!(thread.open, None);
    assert!(thread.items.is_empty());
}

#[test]
fn a_thread_the_client_refuses_to_open_is_shown_as_text() {
    let client = threaded();
    let mut app = signed_in_app(&client);
    open(&mut app, "!a:example.org");
    client.fail_next(Operation::OpenTimeline, "secret-internal-detail");

    app.world_mut().write_message(OpenThreadRequested {
        room_id: "!a:example.org".to_owned(),
        root: "$1".to_owned(),
    });

    assert!(run_until(&mut app, |w| w
        .resource::<ThreadState>()
        .error
        .is_some()));
    assert_eq!(
        app.world()
            .resource::<ThreadState>()
            .error
            .as_ref()
            .map(ToString::to_string)
            .as_deref(),
        Some("Opening the thread failed. The log has details.")
    );
}

#[test]
fn a_thread_root_offers_its_replies_and_the_replies_stay_in_the_thread() {
    let mut app = signed_in_app(&threaded());
    open(&mut app, "!a:example.org");
    app.update();

    let view = app.world().resource::<TimelineView>();
    let shown: Vec<_> = view.rows.iter().map(|row| row.body.as_str()).collect();
    assert_eq!(shown, ["plans?", "lunch"]);
    assert_eq!(
        view.rows[0].thread,
        Some(timeline::ThreadLink {
            root: "$1".to_owned(),
            label: "1 reply".to_owned(),
        })
    );
    assert_eq!(view.rows[1].thread, None);
    assert!(!view.in_thread);
}

#[test]
fn reply_counts_read_as_words() {
    assert_eq!(timeline::replies_label(1), "1 reply");
    assert_eq!(timeline::replies_label(2), "2 replies");
}

#[test]
fn an_open_thread_fills_the_panel_until_it_is_closed() {
    let mut app = signed_in_app(&threaded());
    open(&mut app, "!a:example.org");
    open_thread(&mut app, "!a:example.org", "$1");
    app.update();

    let view = app.world().resource::<TimelineView>();
    assert!(view.in_thread);
    assert_eq!(timeline::heading(view), "Thread");
    assert_eq!(view.title, "General", "the room stays named for its avatar");
    let shown: Vec<_> = view.rows.iter().map(|row| row.body.as_str()).collect();
    assert_eq!(shown, ["plans?", "friday"]);
    assert!(
        view.rows.iter().all(|row| row.thread.is_none()),
        "inside the thread the root offers nothing more"
    );

    app.world_mut().write_message(CloseThreadRequested);
    app.update();
    app.update();

    let view = app.world().resource::<TimelineView>();
    assert!(!view.in_thread);
    assert_eq!(timeline::heading(view), "General");
}

#[test]
fn a_thread_that_failed_to_open_says_so_in_the_panel() {
    let client = threaded();
    let mut app = signed_in_app(&client);
    open(&mut app, "!a:example.org");
    client.fail_next(Operation::OpenTimeline, "secret-internal-detail");
    app.world_mut().write_message(OpenThreadRequested {
        room_id: "!a:example.org".to_owned(),
        root: "$1".to_owned(),
    });
    assert!(run_until(&mut app, |w| w
        .resource::<ThreadState>()
        .error
        .is_some()));
    app.update();

    let view = app.world().resource::<TimelineView>();
    assert!(view.in_thread);
    assert!(view.rows.is_empty());
    assert_eq!(
        view.notice.as_deref(),
        Some("Opening the thread failed. The log has details.")
    );
}

#[test]
fn enter_in_the_composer_replies_in_the_open_thread() {
    let client = threaded();
    let mut app = signed_in_app(&client);
    open(&mut app, "!a:example.org");
    open_thread(&mut app, "!a:example.org", "$1");
    spawn_composer(&mut app, "count me in");
    tap(&mut app, &[KeyCode::Tab]);
    tap(&mut app, &[KeyCode::Tab]);
    assert_eq!(stop(&app), FocusStop::Composer);

    tap(&mut app, &[KeyCode::Enter]);

    assert!(run_until(&mut app, |w| w.resource::<OutgoingState>().sent == 1));
    assert_eq!(thread_bodies(&app), ["plans?", "friday", "count me in"]);
    assert_eq!(
        bodies(&app),
        ["plans?", "lunch"],
        "the reply stays out of the room"
    );
}

fn has_picture(items: &[TimelineItem], name: &str) -> bool {
    items.iter().any(|item| {
        matches!(&item.body, ItemBody::Event(event)
            if matches!(&event.content, ItemContent::Image { body, .. } if body == name))
    })
}

#[test]
fn a_picture_sent_from_the_composer_in_a_thread_goes_to_the_thread() {
    let client = threaded();
    let mut app = signed_in_app(&client);
    open(&mut app, "!a:example.org");
    open_thread(&mut app, "!a:example.org", "$1");
    spawn_composer(&mut app, "");
    let image = elementium_app::ui::paste::from_file("shot.png", vec![1, 2, 3], 1024)
        .expect("small enough");
    app.insert_resource(elementium_app::ui::paste::PendingAttachment(Some(
        elementium_app::ui::paste::Attachment {
            room_id: "!a:example.org".to_owned(),
            image,
            sending: false,
        },
    )));

    app.world_mut()
        .write_message(elementium_app::ui::composer::SubmitComposer);

    assert!(run_until(&mut app, |w| w.resource::<OutgoingState>().files_sent == 1));
    assert!(run_until(&mut app, |w| has_picture(
        &w.resource::<ThreadState>().items,
        "shot.png"
    )));
    assert!(
        !has_picture(&app.world().resource::<TimelineState>().items, "shot.png"),
        "the picture stays out of the room"
    );
}

#[test]
fn the_empty_composer_in_a_thread_offers_a_reply() {
    assert_eq!(
        elementium_app::ui::composer::thread_placeholder(""),
        "Reply in thread"
    );
    assert_eq!(elementium_app::ui::composer::thread_placeholder("hi"), "");
}

// ---- the timeline panel's rows ----------------------------------------------------------

#[test]
fn rows_read_sender_time_and_body_and_skip_markers() {
    let mut items = vec![
        TimelineItem {
            id: "d".to_owned(),
            body: ItemBody::DateDivider {
                timestamp_ms: 1_700_000_000_000,
            },
        },
        message("1", "alice", "hello"),
    ];
    let mut mine = message("2", "bob", "sending this");
    if let ItemBody::Event(event) = &mut mine.body {
        event.sender.display_name = None;
        event.send_state = Some(SendState::Sending);
    }
    items.push(mine);
    items.push(TimelineItem {
        id: "r".to_owned(),
        body: ItemBody::ReadMarker,
    });

    let rows = timeline::rows(&items);

    assert_eq!(rows.len(), 2);
    assert_eq!(
        (
            rows[0].sender.as_str(),
            rows[0].time.as_str(),
            rows[0].body.as_str()
        ),
        ("alice", "22:13", "hello")
    );
    assert_eq!(rows[0].status, None);
    assert_eq!(rows[1].sender, "@bob:example.org");
    assert_eq!(rows[1].status, Some("sending"));
}

#[test]
fn rows_carry_the_senders_picture() {
    let mut pictured = message("1", "alice", "hi");
    if let ItemBody::Event(event) = &mut pictured.body {
        event.sender.avatar = Some(Media::plain("mxc://example.org/alice"));
    }
    let plain = message("2", "bob", "yo");

    let avatars: Vec<_> = timeline::rows(&[pictured, plain])
        .into_iter()
        .map(|row| row.avatar)
        .collect();

    assert_eq!(
        avatars,
        [Some(Media::plain("mxc://example.org/alice")), None]
    );
}

#[test]
fn rows_leave_out_call_membership_changes() {
    let mut joined = message("1", "alice", "x");
    let mut legacy = message("2", "bob", "x");
    if let ItemBody::Event(event) = &mut joined.body {
        event.content = ItemContent::Unsupported {
            event_type: "org.matrix.msc3401.call.member".to_owned(),
        };
    }
    if let ItemBody::Event(event) = &mut legacy.body {
        event.content = ItemContent::Unsupported {
            event_type: "m.call.member".to_owned(),
        };
    }
    let said = message("3", "alice", "hello");

    let bodies: Vec<_> = timeline::rows(&[joined, said, legacy])
        .into_iter()
        .map(|row| row.body)
        .collect();

    assert_eq!(bodies, ["hello"]);
}

#[test]
fn rows_show_placeholders_for_what_cannot_be_read() {
    let mut utd = message("1", "alice", "x");
    let mut deleted = message("2", "alice", "x");
    let mut sticker = message("3", "alice", "x");
    let mut emote = message("4", "alice", "waves");
    for (item, content, decryption) in [
        (
            &mut utd,
            ItemContent::Unsupported {
                event_type: "m.room.encrypted".to_owned(),
            },
            Some(elementium_client::UtdReason::MissingKey),
        ),
        (
            &mut deleted,
            ItemContent::Unsupported {
                event_type: "redacted".to_owned(),
            },
            None,
        ),
        (
            &mut sticker,
            ItemContent::Unsupported {
                event_type: "m.sticker".to_owned(),
            },
            None,
        ),
        (
            &mut emote,
            ItemContent::Emote {
                body: "waves".to_owned(),
            },
            None,
        ),
    ] {
        if let ItemBody::Event(event) = &mut item.body {
            event.content = content;
            if let Some(reason) = decryption {
                event.decryption = Decryption::UnableToDecrypt { reason };
            }
        }
    }

    let bodies: Vec<_> = timeline::rows(&[utd, deleted, sticker, emote])
        .into_iter()
        .map(|row| row.body)
        .collect();

    assert_eq!(
        bodies,
        [
            "Unable to decrypt this message.",
            "Message deleted.",
            "alice sent a sticker",
            "* alice waves"
        ]
    );
}

#[test]
fn times_are_hours_and_minutes_in_utc() {
    assert_eq!(timeline::format_time(0), "00:00");
    assert_eq!(timeline::format_time(1_700_000_000_000), "22:13");
    assert_eq!(timeline::format_time(86_399_999), "23:59");
    assert_eq!(timeline::format_time(86_400_000), "00:00");
}

#[test]
fn messages_in_a_row_from_one_sender_share_one_header() {
    let said = |sender: &str| timeline::TimelineRow {
        avatar: None,
        id: String::new(),
        sender: sender.to_owned(),
        time: "12:00".to_owned(),
        body: "hello".to_owned(),
        status: None,
        day: None,
        thread: None,
        event_id: None,
        quote: None,
        reactions: Vec::new(),
        edited: false,
        editable: false,
        deletable: false,
        attachment: None,
        kind: timeline::RowKind::Message,
        mentions_me: false,
        first_unread: false,
    };
    let (ada, ada_again, grace) = (said("Ada"), said("Ada"), said("Grace"));
    assert!(timeline::starts_group(None, &ada));
    assert!(!timeline::starts_group(Some(&ada), &ada_again));
    assert!(timeline::starts_group(Some(&ada_again), &grace));
    let ada_next_day = timeline::TimelineRow {
        day: Some("Wednesday 15 November 2023".to_owned()),
        ..said("Ada")
    };
    assert!(timeline::starts_group(Some(&ada), &ada_next_day));
}

#[test]
fn days_read_as_weekday_date_month_and_year_in_utc() {
    assert_eq!(timeline::format_day(0), "Thursday 1 January 1970");
    assert_eq!(
        timeline::format_day(1_700_000_000_000),
        "Tuesday 14 November 2023"
    );
    assert_eq!(
        timeline::format_day(951_782_400_000),
        "Tuesday 29 February 2000"
    );
    assert_eq!(
        timeline::format_day(951_868_799_999),
        "Tuesday 29 February 2000"
    );
    assert_eq!(
        timeline::format_day(951_868_800_000),
        "Wednesday 1 March 2000"
    );
    assert_eq!(
        timeline::format_day(1_704_067_199_999),
        "Sunday 31 December 2023"
    );
}

#[test]
fn a_date_divider_names_the_day_on_the_next_message_only() {
    let items = [
        TimelineItem {
            id: "d".to_owned(),
            body: ItemBody::DateDivider {
                timestamp_ms: 1_700_000_000_000,
            },
        },
        message("1", "alice", "hello"),
        message("2", "alice", "again"),
    ];

    let days: Vec<_> = timeline::rows(&items)
        .into_iter()
        .map(|row| row.day)
        .collect();

    assert_eq!(days, [Some("Tuesday 14 November 2023".to_owned()), None]);
}

#[test]
fn the_view_says_what_is_going_on_when_there_are_no_rows() {
    let rooms = RoomsState::default();
    let timeline_state = TimelineState::default();

    let idle = timeline::view_model(
        &RoomOpenState::Idle,
        &timeline_state,
        &rooms,
        &ThreadState::default(),
    );
    assert_eq!(idle.notice.as_deref(), Some("Choose a room to read it."));

    let opening = timeline::view_model(
        &RoomOpenState::Opening {
            room_id: "!a:example.org".to_owned(),
        },
        &timeline_state,
        &rooms,
        &ThreadState::default(),
    );
    assert_eq!(opening.notice.as_deref(), Some("Loading messages..."));
    assert_eq!(opening.title, "!a:example.org");

    let empty = timeline::view_model(
        &RoomOpenState::Open(elementium_app::client_port::OpenedRoom {
            room_id: "!a:example.org".to_owned(),
        }),
        &timeline_state,
        &rooms,
        &ThreadState::default(),
    );
    assert_eq!(empty.notice.as_deref(), Some("No messages yet."));
}

#[test]
fn the_view_follows_the_open_room_and_its_name() {
    let mut app = signed_in_app(&chatty());

    open(&mut app, "!a:example.org");
    app.update();

    let view = app.world().resource::<TimelineView>();
    assert_eq!(view.title, "General");
    assert_eq!(view.notice, None);
    let shown: Vec<_> = view.rows.iter().map(|row| row.body.as_str()).collect();
    assert_eq!(shown, ["hello", "hi"]);
}

// ---- focus --------------------------------------------------------------------------------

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

fn stop(app: &App) -> FocusStop {
    app.world().resource::<UiFocus>().stop
}

fn focused(app: &App) -> Option<Entity> {
    app.world().resource::<InputFocus>().get()
}

fn spawn_composer(app: &mut App, text: &str) -> Entity {
    app.world_mut()
        .spawn((ComposerInput, EditableText::new(text)))
        .id()
}

fn composer_text(app: &mut App) -> String {
    let mut query = app.world_mut().query::<(&ComposerInput, &EditableText)>();
    query
        .iter(app.world())
        .next()
        .map(|(_, input)| input.value().to_string())
        .expect("a composer")
}

fn set_composer_text(app: &mut App, text: &str) {
    let mut query = app
        .world_mut()
        .query_filtered::<&mut EditableText, With<ComposerInput>>();
    let mut input = query.single_mut(app.world_mut()).expect("a composer");
    input.clear();
    input.editor_mut().set_text(text);
    app.update();
}

#[test]
fn an_unsent_draft_stays_with_its_room() {
    let mut app = signed_in_app(&chatty());
    open(&mut app, "!a:example.org");
    spawn_composer(&mut app, "half a thought");
    app.update();

    open(&mut app, "!b:example.org");
    assert_eq!(
        composer_text(&mut app),
        "",
        "the draft for General must not follow into Releases"
    );
    set_composer_text(&mut app, "release notes");

    open(&mut app, "!a:example.org");
    assert_eq!(composer_text(&mut app), "half a thought");

    open(&mut app, "!b:example.org");
    assert_eq!(composer_text(&mut app), "release notes");
}

#[test]
fn enter_in_another_room_does_not_send_the_draft_written_for_the_first() {
    let mut app = signed_in_app(&chatty());
    open(&mut app, "!a:example.org");
    spawn_composer(&mut app, "meant for General");
    app.update();
    open(&mut app, "!b:example.org");

    app.world_mut()
        .write_message(elementium_app::ui::composer::SubmitComposer);
    for _ in 0..10 {
        app.update();
    }

    assert_eq!(app.world().resource::<OutgoingState>().sent, 0);
    assert_eq!(bodies(&app), ["shipped"]);
}

#[test]
fn a_thread_keeps_its_own_draft_apart_from_its_room() {
    let mut app = signed_in_app(&threaded());
    open(&mut app, "!a:example.org");
    spawn_composer(&mut app, "for the room");
    app.update();

    open_thread(&mut app, "!a:example.org", "$1");
    assert_eq!(composer_text(&mut app), "", "the room's draft must not enter the thread");
    set_composer_text(&mut app, "for the thread");

    app.world_mut().write_message(CloseThreadRequested);
    app.update();
    assert_eq!(composer_text(&mut app), "for the room");

    open_thread(&mut app, "!a:example.org", "$1");
    assert_eq!(composer_text(&mut app), "for the thread");
}

/// Sign in, open the first room, add a composer and move the focus to it.
fn app_with_composer_focused(client: &FakeClient, text: &str) -> (App, Entity) {
    let mut app = signed_in_app(client);
    open(&mut app, "!a:example.org");
    let composer = spawn_composer(&mut app, text);
    tap(&mut app, &[KeyCode::Tab]);
    tap(&mut app, &[KeyCode::Tab]);
    assert_eq!(stop(&app), FocusStop::Composer);
    (app, composer)
}

fn field_entity(app: &mut App, wanted: SignInField) -> Entity {
    let mut fields = app.world_mut().query::<(Entity, &SignInField)>();
    fields
        .iter(app.world())
        .find_map(|(entity, kind)| (*kind == wanted).then_some(entity))
        .expect("field")
}

#[test]
fn tab_walks_the_sign_in_fields_and_buttons_and_wraps_both_ways() {
    let mut app = form_app(&fake(), "https://example.org", USER, PASSWORD);
    let (server, user, password) = (
        field_entity(&mut app, SignInField::Homeserver),
        field_entity(&mut app, SignInField::Username),
        field_entity(&mut app, SignInField::Password),
    );
    assert_eq!(stop(&app), FocusStop::Homeserver);

    for (want, on) in [
        (FocusStop::Username, Some(user)),
        (FocusStop::Password, Some(password)),
        (FocusStop::SignInButton, None),
        (FocusStop::SignInSsoButton, None),
        (FocusStop::Homeserver, Some(server)),
    ] {
        tap(&mut app, &[KeyCode::Tab]);
        assert_eq!((stop(&app), focused(&app)), (want, on));
    }
    for (want, on) in [
        (FocusStop::SignInSsoButton, None),
        (FocusStop::SignInButton, None),
        (FocusStop::Password, Some(password)),
        (FocusStop::Username, Some(user)),
        (FocusStop::Homeserver, Some(server)),
    ] {
        tap(&mut app, &[KeyCode::ShiftLeft, KeyCode::Tab]);
        assert_eq!((stop(&app), focused(&app)), (want, on));
    }
}

fn app_on_button(client: &FakeClient, user: &str, password: &str, tabs: usize) -> App {
    let mut app = form_app(client, "https://example.org", user, password);
    for _ in 0..tabs {
        tap(&mut app, &[KeyCode::Tab]);
    }
    app
}

#[test]
fn enter_on_the_sign_in_button_submits_the_password_form() {
    let mut app = app_on_button(&fake(), USER, PASSWORD, 3);
    assert_eq!(stop(&app), FocusStop::SignInButton);

    tap(&mut app, &[KeyCode::Enter]);

    assert!(run_until(&mut app, |w| w.resource::<RoomsState>().loaded));
    assert_eq!(password_field_text(&mut app), "");
    assert!(matches!(
        app.world().resource::<AuthState>(),
        AuthState::SignedIn(info) if info.user_id != "@oauth:example.org"
    ));
}

#[test]
fn space_on_the_sso_button_signs_in_with_sso_and_does_not_submit_the_form() {
    let mut app = app_on_button(&fake(), "", "", 4);
    assert_eq!(stop(&app), FocusStop::SignInSsoButton);

    tap(&mut app, &[KeyCode::Space]);

    assert!(run_until(&mut app, |w| w.resource::<RoomsState>().loaded));
    assert!(matches!(
        app.world().resource::<AuthState>(),
        AuthState::SignedIn(info) if info.user_id == "@oauth:example.org"
    ));
    assert_eq!(
        app.world().resource::<SignInFormError>().0,
        None,
        "the SSO button must not also submit the password form"
    );
}

fn ring_visible(app: &App, entity: Entity) -> bool {
    app.world()
        .get::<Outline>(entity)
        .is_some_and(|outline| outline.color != Color::NONE)
}

#[test]
fn a_focused_button_shows_a_ring_that_goes_when_focus_leaves() {
    let mut app = form_app(&fake(), "https://example.org", USER, PASSWORD);
    app.add_plugins(FocusRingViewPlugin);
    let button = app.world_mut().spawn(ring(FocusStop::SignInButton)).id();
    let sso = app.world_mut().spawn(ring(FocusStop::SignInSsoButton)).id();
    tap(&mut app, &[]);
    assert!(!ring_visible(&app, button) && !ring_visible(&app, sso));

    for _ in 0..3 {
        tap(&mut app, &[KeyCode::Tab]);
    }
    assert!(ring_visible(&app, button) && !ring_visible(&app, sso));

    tap(&mut app, &[KeyCode::Tab]);
    assert!(!ring_visible(&app, button) && ring_visible(&app, sso));

    tap(&mut app, &[KeyCode::Tab]);
    assert!(!ring_visible(&app, button) && !ring_visible(&app, sso));
}

#[test]
fn a_focused_button_leaves_the_fields_and_the_keyboard_alone() {
    let mut app = app_on_button(&fake(), USER, PASSWORD, 3);

    assert_eq!(focused(&app), None, "no text field may hold Bevy's focus");
    tap(&mut app, &[KeyCode::KeyA]);
    assert_eq!(focused(&app), None);
    assert_eq!(password_field_text(&mut app), PASSWORD);
    assert!(matches!(
        app.world().resource::<AuthState>(),
        AuthState::SignedOut
    ));
}

#[test]
fn clicking_a_field_moves_the_focus_model_to_it() {
    let mut app = form_app(&fake(), "https://example.org", USER, PASSWORD);
    let password = field_entity(&mut app, SignInField::Password);

    app.world_mut()
        .resource_mut::<InputFocus>()
        .set(password, FocusCause::Navigated);
    tap(&mut app, &[]);

    assert_eq!(stop(&app), FocusStop::Password);
}

#[test]
fn tab_walks_list_timeline_and_composer_once_a_room_is_open() {
    let mut app = signed_in_app(&chatty());
    let composer = spawn_composer(&mut app, "");
    tap(&mut app, &[KeyCode::Tab]);
    // With no room open the list is the only place there is.
    assert_eq!(stop(&app), FocusStop::RoomList);
    assert_eq!(focused(&app), None);

    open(&mut app, "!a:example.org");
    tap(&mut app, &[KeyCode::Tab]);
    assert_eq!(stop(&app), FocusStop::Timeline);
    tap(&mut app, &[KeyCode::Tab]);
    assert_eq!(
        (stop(&app), focused(&app)),
        (FocusStop::Composer, Some(composer))
    );
    tap(&mut app, &[KeyCode::Tab]);
    assert_eq!((stop(&app), focused(&app)), (FocusStop::RoomList, None));
    tap(&mut app, &[KeyCode::ShiftRight, KeyCode::Tab]);
    assert_eq!(stop(&app), FocusStop::Composer);
}

#[test]
fn escape_returns_to_the_room_list() {
    let (mut app, _) = app_with_composer_focused(&chatty(), "");

    tap(&mut app, &[KeyCode::Escape]);

    assert_eq!((stop(&app), focused(&app)), (FocusStop::RoomList, None));
}

#[test]
fn the_room_list_ignores_arrow_keys_while_the_composer_has_the_focus() {
    let (mut app, _) = app_with_composer_focused(&chatty(), "");

    tap(&mut app, &[KeyCode::ArrowDown]);

    assert_eq!(app.world().resource::<RoomSelection>().room_id, None);
}

#[test]
fn signing_in_moves_the_focus_from_the_form_to_the_room_list() {
    let app = signed_in_app(&fake());
    let mut app = app;
    tap(&mut app, &[]);

    assert_eq!(stop(&app), FocusStop::RoomList);
}

#[test]
fn the_pure_focus_order_wraps_and_recovers() {
    use elementium_app::ui::focus::{settle, step, stops};
    assert_eq!(stops(false, true).len(), 5);
    assert_eq!(stops(true, false), [FocusStop::RoomList]);
    assert_eq!(
        step(FocusStop::RoomList, true, false, false),
        FocusStop::RoomList
    );
    assert_eq!(
        step(FocusStop::Composer, true, true, false),
        FocusStop::RoomList
    );
    assert_eq!(
        step(FocusStop::RoomList, true, true, true),
        FocusStop::Composer
    );
    // A stop from another screen starts the walk at the nearest end.
    assert_eq!(
        step(FocusStop::Username, true, true, false),
        FocusStop::RoomList
    );
    assert_eq!(
        settle(FocusStop::Composer, true, false),
        FocusStop::RoomList
    );
    assert_eq!(
        settle(FocusStop::Composer, false, false),
        FocusStop::Homeserver
    );
    assert_eq!(settle(FocusStop::Timeline, true, true), FocusStop::Timeline);
}

// ---- the composer -------------------------------------------------------------------------

#[test]
fn enter_in_the_composer_sends_clears_the_field_and_shows_the_message() {
    let client = chatty();
    let (mut app, _) = app_with_composer_focused(&client, "  on my way \n");

    tap(&mut app, &[KeyCode::Enter]);

    assert!(run_until(&mut app, |w| {
        w.resource::<OutgoingState>().sent == 1 && w.resource::<TimelineState>().items.len() == 3
    }));
    app.update();
    assert_eq!(bodies(&app), ["hello", "hi", "on my way"]);
    assert_eq!(composer_text(&mut app), "");
    let shown = app.world().resource::<TimelineView>();
    assert_eq!(
        shown.rows.last().map(|row| row.body.as_str()),
        Some("on my way")
    );
}

#[test]
fn a_failed_send_keeps_the_text_and_says_why() {
    let client = chatty();
    let (mut app, _) = app_with_composer_focused(&client, "keep me");
    client.fail_next(Operation::SendMessage, "boom");

    tap(&mut app, &[KeyCode::Enter]);

    assert!(run_until(&mut app, |w| w
        .resource::<OutgoingState>()
        .error
        .is_some()));
    assert_eq!(composer_text(&mut app), "keep me");
    assert_eq!(
        composer_notice(app.world().resource::<OutgoingState>()),
        "Sending the message failed. The log has details."
    );
}

#[test]
fn a_blank_composer_sends_nothing() {
    let (mut app, _) = app_with_composer_focused(&chatty(), "   ");

    tap(&mut app, &[KeyCode::Enter]);
    for _ in 0..5 {
        app.update();
    }

    let outgoing = app.world().resource::<OutgoingState>();
    assert_eq!((outgoing.sent, outgoing.in_flight), (0, false));
    assert_eq!(compose("  \n "), None);
    assert_eq!(compose(" hi \n").as_deref(), Some("hi"));
}

#[test]
fn enter_outside_the_composer_does_not_send() {
    let (mut app, _) = app_with_composer_focused(&chatty(), "not yet");
    tap(&mut app, &[KeyCode::Escape]);

    tap(&mut app, &[KeyCode::Enter]);
    for _ in 0..5 {
        app.update();
    }

    assert_eq!(app.world().resource::<OutgoingState>().sent, 0);
    assert_eq!(composer_text(&mut app), "not yet");
}

#[test]
fn shift_enter_does_not_send() {
    let (mut app, _) = app_with_composer_focused(&chatty(), "line one");

    tap(&mut app, &[KeyCode::ShiftLeft, KeyCode::Enter]);
    for _ in 0..5 {
        app.update();
    }

    let outgoing = app.world().resource::<OutgoingState>();
    assert_eq!((outgoing.sent, outgoing.in_flight), (0, false));
}

// ---- shortcuts ----------------------------------------------------------------------------

fn saves_requested(app: &mut App) -> usize {
    app.world_mut()
        .resource_mut::<Messages<SaveDiagnostics>>()
        .drain()
        .count()
}

#[test]
fn ctrl_alt_shift_d_asks_to_save_diagnostics() {
    let mut app = signed_in_app(&fake());

    tap(
        &mut app,
        &[
            KeyCode::ControlLeft,
            KeyCode::AltLeft,
            KeyCode::ShiftLeft,
            KeyCode::KeyD,
        ],
    );

    assert_eq!(saves_requested(&mut app), 1);
}

#[test]
fn d_without_all_three_modifiers_does_not_save_diagnostics() {
    let mut app = signed_in_app(&fake());

    tap(&mut app, &[KeyCode::KeyD]);
    tap(&mut app, &[KeyCode::ControlLeft, KeyCode::KeyD]);
    tap(&mut app, &[KeyCode::ShiftLeft, KeyCode::KeyD]);
    // Ctrl+Shift+D is left for deafen.
    tap(
        &mut app,
        &[KeyCode::ControlLeft, KeyCode::ShiftLeft, KeyCode::KeyD],
    );

    assert_eq!(saves_requested(&mut app), 0);
}

#[test]
fn the_diagnostics_status_reads_as_a_line_of_text() {
    use elementium_app::ui::save_diagnostics::{
        SaveDiagnosticsStatus, SaveFailure, diagnostics_text,
    };
    assert_eq!(diagnostics_text(&SaveDiagnosticsStatus::Idle), "");
    assert_eq!(
        diagnostics_text(&SaveDiagnosticsStatus::Saved("/tmp/d.txt".into())),
        "Diagnostics saved to /tmp/d.txt"
    );
    assert_eq!(
        diagnostics_text(&SaveDiagnosticsStatus::Failed(SaveFailure::NoDirectory)),
        "this device has no place to save diagnostics"
    );
}

#[test]
fn the_password_never_appears_in_debug_output() {
    let request = sign_in_request(USER, PASSWORD);
    let text = format!("{request:?}");
    assert!(!text.contains(PASSWORD), "{text}");
    assert!(text.contains("redacted"), "{text}");
}

// ---- single sign-on ---------------------------------------------------------------------

#[test]
fn single_sign_on_needs_only_the_server_and_signs_in() {
    let mut app = form_app(&fake(), "https://example.org", "", "");

    app.world_mut().write_message(SubmitSso);

    assert!(run_until(&mut app, |w| w.resource::<RoomsState>().loaded));
    assert!(matches!(
        app.world().resource::<AuthState>(),
        AuthState::SignedIn(info) if info.user_id == "@oauth:example.org"
    ));
}

#[test]
fn ctrl_enter_in_a_sign_in_field_signs_in_with_single_sign_on() {
    let mut app = form_app(&fake(), "https://example.org", "", "");

    tap(&mut app, &[KeyCode::ControlLeft, KeyCode::Enter]);

    assert!(run_until(&mut app, |w| w.resource::<RoomsState>().loaded));
    assert!(matches!(
        app.world().resource::<AuthState>(),
        AuthState::SignedIn(info) if info.user_id == "@oauth:example.org"
    ));
    assert_eq!(
        app.world().resource::<SignInFormError>().0,
        None,
        "Ctrl+Enter must not also submit the password form"
    );
}

#[test]
fn single_sign_on_without_a_server_is_reported_and_nothing_is_sent() {
    let mut app = form_app(&fake(), " ", USER, PASSWORD);

    app.world_mut().write_message(SubmitSso);
    for _ in 0..5 {
        app.update();
    }

    assert_eq!(
        app.world().resource::<SignInFormError>().0,
        Some(FormError::MissingHomeserver)
    );
    assert!(matches!(
        app.world().resource::<AuthState>(),
        AuthState::SignedOut
    ));
}

#[test]
fn a_failed_single_sign_on_is_shown_as_text() {
    let client = fake();
    client.fail_next(Operation::SignInOauth, "browser closed");
    let mut app = form_app(&client, "https://example.org", "", "");

    app.world_mut().write_message(SubmitSso);

    assert!(run_until(&mut app, |w| w
        .resource::<SignInError>()
        .0
        .is_some()));
    assert!(matches!(
        app.world().resource::<AuthState>(),
        AuthState::SignedOut
    ));
}

#[test]
fn the_empty_composer_names_the_room_until_something_is_typed() {
    assert_eq!(placeholder("General", ""), "Message General");
    assert_eq!(placeholder("General", " "), "");
    assert_eq!(placeholder("General", "hi"), "");
    assert_eq!(placeholder("", ""), "");
}

fn ask_to_reply(app: &mut App, event_id: &str) {
    app.world_mut().write_message(ReplyRequested {
        event_id: event_id.to_owned(),
    });
    app.update();
}

fn draft(app: &App) -> Option<Reply> {
    app.world().resource::<ReplyDraft>().0.clone()
}

#[test]
fn replying_names_the_message_moves_to_the_composer_and_sends_a_reply() {
    let mut app = signed_in_app(&chatty());
    open(&mut app, "!a:example.org");
    let composer = spawn_composer(&mut app, "");
    app.update();

    ask_to_reply(&mut app, "$1");

    assert_eq!(
        draft(&app),
        Some(Reply {
            room_id: "!a:example.org".to_owned(),
            event_id: "$1".to_owned(),
            label: "Replying to alice: hello".to_owned(),
        })
    );
    assert_eq!(
        (stop(&app), focused(&app)),
        (FocusStop::Composer, Some(composer))
    );

    app.world_mut()
        .entity_mut(composer)
        .insert(EditableText::new("hey"));
    tap(&mut app, &[KeyCode::Enter]);
    assert!(run_until(&mut app, |w| w.resource::<OutgoingState>().sent == 1));
    app.update();

    assert_eq!(draft(&app), None);
    assert_eq!(composer_text(&mut app), "");
    let view = app.world().resource::<TimelineView>();
    assert_eq!(
        view.rows.last().and_then(|row| row.quote.as_deref()),
        Some("alice: hello")
    );
}

#[test]
fn escape_in_the_composer_drops_the_reply_and_keeps_the_focus() {
    let (mut app, composer) = app_with_composer_focused(&chatty(), "");
    ask_to_reply(&mut app, "$2");
    assert!(draft(&app).is_some());

    tap(&mut app, &[KeyCode::Escape]);

    assert_eq!(draft(&app), None);
    assert_eq!(
        (stop(&app), focused(&app)),
        (FocusStop::Composer, Some(composer))
    );
    tap(&mut app, &[KeyCode::Escape]);
    assert_eq!(stop(&app), FocusStop::RoomList);
}

#[test]
fn the_close_button_drops_the_reply_and_a_plain_message_follows() {
    let (mut app, composer) = app_with_composer_focused(&chatty(), "");
    ask_to_reply(&mut app, "$1");
    app.world_mut().write_message(CancelReply);
    app.update();
    assert_eq!(draft(&app), None);

    app.world_mut()
        .entity_mut(composer)
        .insert(EditableText::new("plain"));
    tap(&mut app, &[KeyCode::Enter]);
    assert!(run_until(&mut app, |w| w.resource::<OutgoingState>().sent == 1));
    app.update();

    let view = app.world().resource::<TimelineView>();
    assert_eq!(view.rows.last().map(|row| row.quote.clone()), Some(None));
}

#[test]
fn moving_to_another_room_drops_the_reply() {
    let mut app = signed_in_app(&chatty());
    open(&mut app, "!a:example.org");
    ask_to_reply(&mut app, "$1");
    assert!(draft(&app).is_some());

    open(&mut app, "!b:example.org");

    assert_eq!(draft(&app), None);
}

#[test]
fn a_reply_to_a_message_not_shown_is_ignored() {
    let mut app = signed_in_app(&chatty());
    open(&mut app, "!a:example.org");

    ask_to_reply(&mut app, "$missing");

    assert_eq!(draft(&app), None);
}

fn ask_to_edit(app: &mut App, event_id: &str) {
    app.world_mut().write_message(EditRequested {
        event_id: event_id.to_owned(),
    });
    app.update();
    app.update();
}

fn editing(app: &App) -> Option<Edit> {
    app.world().resource::<EditDraft>().0.clone()
}

#[test]
fn editing_fills_the_composer_and_sends_the_new_text_as_an_edit() {
    let (mut app, composer) = app_with_composer_focused(&chatty(), "");
    ask_to_reply(&mut app, "$2");

    ask_to_edit(&mut app, "$1");

    assert_eq!(
        editing(&app),
        Some(Edit {
            room_id: "!a:example.org".to_owned(),
            event_id: "$1".to_owned(),
            label: "Editing: hello".to_owned(),
        })
    );
    assert_eq!(draft(&app), None);
    assert_eq!(composer_text(&mut app), "hello");
    assert_eq!(
        (stop(&app), focused(&app)),
        (FocusStop::Composer, Some(composer))
    );

    app.world_mut()
        .entity_mut(composer)
        .insert(EditableText::new("hello there"));
    tap(&mut app, &[KeyCode::Enter]);
    assert!(run_until(&mut app, |w| w
        .resource::<TimelineView>()
        .rows
        .first()
        .is_some_and(|row| row.edited)));

    let view = app.world().resource::<TimelineView>();
    assert_eq!(view.rows[0].body, "hello there");
    assert_eq!(timeline::note(&view.rows[0]).as_deref(), Some("(edited)"));
    assert_eq!(editing(&app), None);
    assert_eq!(composer_text(&mut app), "");
    assert_eq!(app.world().resource::<OutgoingState>().sent, 0);
}

#[test]
fn up_in_the_empty_composer_edits_the_last_own_message() {
    let (mut app, composer) = app_with_composer_focused(&chatty(), "");

    tap(&mut app, &[KeyCode::ArrowUp]);
    app.update();

    // The fake marks every message as sent from this account, so the newest is editable.
    assert_eq!(
        editing(&app).map(|edit| edit.event_id),
        Some("$2".to_owned())
    );
    assert_eq!(composer_text(&mut app), "hi");

    // Up again while editing moves in the text instead of starting over.
    app.world_mut().write_message(CancelEdit);
    app.update();
    app.world_mut()
        .entity_mut(composer)
        .insert(EditableText::new("draft"));
    tap(&mut app, &[KeyCode::ArrowUp]);
    app.update();
    assert_eq!(editing(&app), None, "only an empty composer");
    tap(&mut app, &[KeyCode::ShiftLeft, KeyCode::ArrowUp]);
    app.update();
    assert_eq!(editing(&app), None);
}

#[test]
fn escape_or_the_close_button_drops_the_edit_and_empties_the_composer() {
    let (mut app, composer) = app_with_composer_focused(&chatty(), "");
    ask_to_edit(&mut app, "$1");
    assert!(editing(&app).is_some());

    tap(&mut app, &[KeyCode::Escape]);

    assert_eq!(editing(&app), None);
    assert_eq!(composer_text(&mut app), "");
    assert_eq!(
        (stop(&app), focused(&app)),
        (FocusStop::Composer, Some(composer))
    );

    ask_to_edit(&mut app, "$1");
    app.world_mut().write_message(CancelEdit);
    app.update();
    assert_eq!(editing(&app), None);
    assert_eq!(composer_text(&mut app), "");
}

#[test]
fn only_own_sent_text_can_be_edited() {
    let mut theirs = message("9", "bob", "hi");
    if let ItemBody::Event(event) = &mut theirs.body {
        event.send_state = None;
    }
    let mut echo = message("10", "alice", "on its way");
    if let ItemBody::Event(event) = &mut echo.body {
        event.event_ref = EventRef::LocalEcho {
            transaction_id: "t1".to_owned(),
        };
    }
    let rows = timeline::rows(&[message("8", "alice", "mine"), theirs, echo]);
    assert_eq!(
        rows.iter().map(|row| row.editable).collect::<Vec<_>>(),
        vec![true, false, false]
    );
}

fn ask_to_delete(app: &mut App, event_id: &str) {
    app.world_mut().write_message(DeleteRequested {
        event_id: event_id.to_owned(),
    });
    app.update();
    app.update();
}

fn pending_delete(app: &App) -> Option<Delete> {
    app.world().resource::<PendingDelete>().0.clone()
}

fn first_body(app: &App) -> String {
    app.world().resource::<TimelineView>().rows[0].body.clone()
}

#[test]
fn deleting_asks_first_and_enter_deletes_the_message() {
    let mut app = signed_in_app(&chatty());
    open(&mut app, "!a:example.org");

    ask_to_delete(&mut app, "$1");

    assert_eq!(
        pending_delete(&app),
        Some(Delete {
            room_id: "!a:example.org".to_owned(),
            event_id: "$1".to_owned(),
            preview: "hello".to_owned(),
        })
    );
    assert!(app.world().resource::<OpenPanels>().delete_confirm);
    assert_eq!(stop(&app), FocusStop::DeleteConfirm);
    assert_eq!(first_body(&app), "hello");

    tap(&mut app, &[KeyCode::Enter]);

    assert!(run_until(&mut app, |w| w.resource::<TimelineView>().rows
        [0]
    .body
        == "Message deleted."));
    assert_eq!(pending_delete(&app), None);
    assert!(!app.world().resource::<OpenPanels>().delete_confirm);
    assert_eq!(stop(&app), FocusStop::Timeline);
    assert!(!app.world().resource::<TimelineView>().rows[0].deletable);
}

#[test]
fn escape_or_cancel_keeps_the_message() {
    let mut app = signed_in_app(&chatty());
    open(&mut app, "!a:example.org");
    ask_to_delete(&mut app, "$1");

    tap(&mut app, &[KeyCode::Escape]);

    assert_eq!(pending_delete(&app), None);
    assert!(!app.world().resource::<OpenPanels>().delete_confirm);
    assert_eq!(stop(&app), FocusStop::Timeline);

    ask_to_delete(&mut app, "$1");
    app.world_mut().write_message(CancelDelete);
    app.update();
    assert_eq!(pending_delete(&app), None);

    for _ in 0..10 {
        app.update();
    }
    assert_eq!(first_body(&app), "hello");
}

#[test]
fn moving_to_another_room_closes_the_delete_card() {
    let mut app = signed_in_app(&chatty());
    open(&mut app, "!a:example.org");
    ask_to_delete(&mut app, "$1");

    open(&mut app, "!b:example.org");

    assert_eq!(pending_delete(&app), None);
    assert!(!app.world().resource::<OpenPanels>().delete_confirm);
}

#[test]
fn someone_elses_message_opens_no_delete_card() {
    let mut theirs = message("2", "bob", "hi");
    if let ItemBody::Event(event) = &mut theirs.body {
        event.send_state = None;
    }
    let client = FakeClient::new()
        .with_account(USER, PASSWORD)
        .with_room(room("!a:example.org", "General", 0), vec![theirs]);
    let mut app = signed_in_app(&client);
    open(&mut app, "!a:example.org");

    ask_to_delete(&mut app, "$2");

    assert_eq!(pending_delete(&app), None);
    assert_ne!(stop(&app), FocusStop::DeleteConfirm);
}

#[test]
fn only_own_sent_messages_that_are_not_deleted_can_be_deleted() {
    let mut theirs = message("9", "bob", "hi");
    if let ItemBody::Event(event) = &mut theirs.body {
        event.send_state = None;
    }
    let mut echo = message("10", "alice", "on its way");
    if let ItemBody::Event(event) = &mut echo.body {
        event.event_ref = EventRef::LocalEcho {
            transaction_id: "t1".to_owned(),
        };
    }
    let mut gone = message("11", "alice", "x");
    if let ItemBody::Event(event) = &mut gone.body {
        event.content = ItemContent::Unsupported {
            event_type: "redacted".to_owned(),
        };
    }
    let mut picture = message("12", "alice", "x");
    if let ItemBody::Event(event) = &mut picture.body {
        event.content = ItemContent::File {
            name: "notes.pdf".to_owned(),
            size: None,
            media: Media::plain("mxc://example.org/file"),
        };
    }
    let rows = timeline::rows(&[message("8", "alice", "mine"), theirs, echo, gone, picture]);
    assert_eq!(
        rows.iter().map(|row| row.deletable).collect::<Vec<_>>(),
        vec![true, false, false, false, true]
    );
}

#[test]
fn rows_carry_pictures_and_files_but_not_what_cannot_be_read() {
    let mut picture = message("1", "alice", "x");
    let mut file = message("2", "alice", "x");
    let mut hidden = message("3", "alice", "x");
    for (item, content) in [
        (
            &mut picture,
            ItemContent::Image {
                body: "sunset.png".to_owned(),
                media: Media::plain("mxc://example.org/picture"),
                width: Some(800),
                height: Some(600),
            },
        ),
        (
            &mut file,
            ItemContent::File {
                name: "notes.pdf".to_owned(),
                size: Some(2_400_000),
                media: Media::plain("mxc://example.org/file"),
            },
        ),
        (
            &mut hidden,
            ItemContent::Image {
                body: "x".to_owned(),
                media: Media::plain("mxc://example.org/hidden"),
                width: None,
                height: None,
            },
        ),
    ] {
        if let ItemBody::Event(event) = &mut item.body {
            event.content = content;
        }
    }
    if let ItemBody::Event(event) = &mut hidden.body {
        event.decryption = Decryption::UnableToDecrypt {
            reason: elementium_client::UtdReason::MissingKey,
        };
    }

    let attachments: Vec<_> = timeline::rows(&[picture, file, hidden])
        .into_iter()
        .map(|row| row.attachment)
        .collect();

    assert_eq!(
        attachments,
        [
            Some(timeline::Attachment::Image {
                name: "sunset.png".to_owned(),
                media: Media::plain("mxc://example.org/picture"),
                width: Some(800),
                height: Some(600),
            }),
            Some(timeline::Attachment::File {
                name: "notes.pdf".to_owned(),
                size: Some(2_400_000),
                media: Media::plain("mxc://example.org/file"),
            }),
            None,
        ]
    );
}

#[test]
fn pictures_keep_their_shape_inside_the_box_and_never_grow() {
    assert_eq!(
        timeline::image_box(Some(960), Some(360)),
        Vec2::new(480.0, 180.0)
    );
    assert_eq!(
        timeline::image_box(Some(100), Some(720)),
        Vec2::new(50.0, 360.0)
    );
    assert_eq!(
        timeline::image_box(Some(64), Some(48)),
        Vec2::new(64.0, 48.0)
    );
    assert_eq!(timeline::image_box(None, Some(48)), timeline::IMAGE_MAX);
    assert_eq!(timeline::image_box(Some(0), Some(48)), timeline::IMAGE_MAX);
}

#[test]
fn file_sizes_read_the_way_file_managers_show_them() {
    let sizes: Vec<_> = [
        999,
        1_000,
        2_400_000,
        15_000_000,
        999_999,
        3_000_000_000_000_000,
    ]
    .into_iter()
    .map(timeline::format_size)
    .collect();
    assert_eq!(
        sizes,
        ["999 B", "1.0 KB", "2.4 MB", "15 MB", "1.0 MB", "3000 TB"]
    );
}

fn with_search_field(app: &mut App) -> Entity {
    app.world_mut()
        .spawn((EditableText::new(""), EmojiSearchField))
        .id()
}

fn ask_for_picker(app: &mut App, event_id: &str) {
    app.world_mut().write_message(OpenEmojiPickerRequested {
        event_id: event_id.to_owned(),
    });
    app.update();
    app.update();
}

fn search_for(app: &mut App, field: Entity, text: &str) {
    app.world_mut()
        .entity_mut(field)
        .insert(EditableText::new(text));
    app.update();
}

fn first_reactions(w: &World) -> Vec<Reaction> {
    match &w.resource::<TimelineState>().items[0].body {
        ItemBody::Event(event) => event.reactions.clone(),
        _ => Vec::new(),
    }
}

#[test]
fn the_picker_searches_every_emoji_and_enter_reacts_with_the_highlighted_one() {
    let mut app = signed_in_app(&chatty());
    let field = with_search_field(&mut app);
    open(&mut app, "!a:example.org");

    ask_for_picker(&mut app, "$1");

    assert!(app.world().resource::<OpenPanels>().emoji_picker);
    assert_eq!(stop(&app), FocusStop::EmojiPicker);
    assert_eq!(app.world().resource::<InputFocus>().get(), Some(field));
    assert!(app.world().resource::<EmojiPicker>().results.len() > 1500);

    search_for(&mut app, field, "rocket");
    let picker = app.world().resource::<EmojiPicker>();
    assert_eq!(picker.highlighted().map(emojis::Emoji::as_str), Some("🚀"));
    assert_eq!(picker.selected, 0);

    tap(&mut app, &[KeyCode::Enter]);

    assert!(!app.world().resource::<OpenPanels>().emoji_picker);
    assert_eq!(stop(&app), FocusStop::Timeline);
    assert!(run_until(&mut app, |w| !first_reactions(w).is_empty()));
    assert_eq!(
        first_reactions(app.world()),
        [Reaction {
            key: "🚀".to_owned(),
            count: 1,
            mine: true
        }]
    );
}

#[test]
fn the_arrows_move_the_picker_highlight_and_a_pick_reacts_with_that_one() {
    let mut app = signed_in_app(&chatty());
    with_search_field(&mut app);
    open(&mut app, "!a:example.org");
    ask_for_picker(&mut app, "$2");

    tap(&mut app, &[KeyCode::ArrowDown]);
    tap(&mut app, &[KeyCode::ArrowRight]);
    let picker = app.world().resource::<EmojiPicker>();
    let wanted = picker.results[11].as_str().to_owned();
    assert_eq!(picker.selected, 11);

    tap(&mut app, &[KeyCode::ArrowUp]);
    assert_eq!(app.world().resource::<EmojiPicker>().selected, 1);
    tap(&mut app, &[KeyCode::ArrowUp]);
    assert_eq!(app.world().resource::<EmojiPicker>().selected, 0);

    app.world_mut().write_message(PickEmoji(11));
    app.update();

    assert!(!app.world().resource::<OpenPanels>().emoji_picker);
    let reacted = |w: &World| match &w.resource::<TimelineState>().items[1].body {
        ItemBody::Event(event) => event.reactions.iter().any(|r| r.key == wanted),
        _ => false,
    };
    assert!(run_until(&mut app, reacted));
}

#[test]
fn escape_closes_the_picker_without_reacting() {
    let mut app = signed_in_app(&chatty());
    let field = with_search_field(&mut app);
    open(&mut app, "!a:example.org");
    ask_for_picker(&mut app, "$1");
    search_for(&mut app, field, "heart");

    tap(&mut app, &[KeyCode::Escape]);

    assert!(!app.world().resource::<OpenPanels>().emoji_picker);
    assert_eq!(stop(&app), FocusStop::Timeline);
    assert!(app.world().resource::<EmojiPicker>().target.is_none());
    for _ in 0..10 {
        app.update();
    }
    assert!(first_reactions(app.world()).is_empty());

    ask_for_picker(&mut app, "$1");
    assert_eq!(app.world().resource::<EmojiPicker>().query, "");
    assert!(app.world().resource::<EmojiPicker>().results.len() > 1500);
}

#[test]
fn a_category_tab_clears_the_search_and_scrolls_to_that_category() {
    let mut app = signed_in_app(&chatty());
    let field = with_search_field(&mut app);
    open(&mut app, "!a:example.org");
    ask_for_picker(&mut app, "$1");
    search_for(&mut app, field, "heart");

    let food = Section::Category(emojis::Group::FoodAndDrink);
    app.world_mut().write_message(JumpToSection(food));
    app.update();

    let picker = app.world().resource::<EmojiPicker>();
    assert_eq!(picker.query, "");
    assert_eq!(picker.current_section(), Some(food));
    assert_eq!(
        picker.highlighted().map(emojis::Emoji::group),
        Some(emojis::Group::FoodAndDrink)
    );
    app.update();
    assert_eq!(app.world().resource::<EmojiPicker>().current_section(), Some(food));

    tap(&mut app, &[KeyCode::Tab]);
    assert_eq!(
        app.world().resource::<EmojiPicker>().current_section(),
        Some(Section::Category(emojis::Group::TravelAndPlaces))
    );
}

#[test]
fn a_picked_emoji_comes_first_next_time() {
    let mut app = signed_in_app(&chatty());
    let field = with_search_field(&mut app);
    open(&mut app, "!a:example.org");
    ask_for_picker(&mut app, "$1");
    search_for(&mut app, field, "rocket");
    tap(&mut app, &[KeyCode::Enter]);
    assert_eq!(app.world().resource::<RecentEmoji>().0, ["🚀"]);

    ask_for_picker(&mut app, "$2");

    let picker = app.world().resource::<EmojiPicker>();
    assert_eq!(picker.current_section(), Some(Section::Recent));
    assert_eq!(picker.highlighted().map(emojis::Emoji::as_str), Some("🚀"));
}

#[test]
fn moving_to_another_room_closes_the_picker() {
    let mut app = signed_in_app(&chatty());
    with_search_field(&mut app);
    open(&mut app, "!a:example.org");
    ask_for_picker(&mut app, "$1");

    open(&mut app, "!b:example.org");

    assert!(!app.world().resource::<OpenPanels>().emoji_picker);
    assert!(app.world().resource::<EmojiPicker>().target.is_none());
}

#[test]
fn the_picker_does_not_open_over_the_delete_card() {
    let mut app = signed_in_app(&chatty());
    with_search_field(&mut app);
    open(&mut app, "!a:example.org");
    ask_to_delete(&mut app, "$1");

    ask_for_picker(&mut app, "$1");

    assert!(!app.world().resource::<OpenPanels>().emoji_picker);
    assert_eq!(stop(&app), FocusStop::DeleteConfirm);
}

// ---- read receipts ----------------------------------------------------------------------------

fn unread_room() -> FakeClient {
    FakeClient::new().with_account(USER, PASSWORD).with_room(
        room("!a:example.org", "General", 4),
        vec![message("1", "alice", "hello"), message("2", "bob", "hi")],
    )
}

fn unread_of(app: &App, room_id: &str) -> u64 {
    app.world()
        .resource::<RoomsState>()
        .rooms
        .iter()
        .find(|room| room.room_id == room_id)
        .map_or(u64::MAX, |room| room.unread.notifications)
}

#[test]
fn opening_a_room_marks_it_read_once_and_clears_its_count() {
    let client = unread_room();
    let mut app = signed_in_app(&client);
    assert_eq!(unread_of(&app, "!a:example.org"), 4);

    open(&mut app, "!a:example.org");

    assert!(run_until(&mut app, |w| {
        w.resource::<RoomsState>()
            .rooms
            .iter()
            .any(|room| room.room_id == "!a:example.org" && room.unread.notifications == 0)
    }));
    for _ in 0..10 {
        app.update();
    }
    assert_eq!(client.receipts_sent("!a:example.org"), 1);
    let receipts = app.world().resource::<ReadReceiptState>();
    assert_eq!(receipts.marked.as_deref(), Some("$2"));
    assert!(receipts.error.is_none());
}

#[test]
fn a_receipt_that_fails_is_kept_as_the_error_and_the_count_stays() {
    let client = unread_room();
    let mut app = signed_in_app(&client);
    client.fail_next(Operation::MarkRead, "homeserver unreachable");

    open(&mut app, "!a:example.org");

    assert!(run_until(&mut app, |w| {
        w.resource::<ReadReceiptState>().error.is_some()
    }));
    assert_eq!(unread_of(&app, "!a:example.org"), 4);
    assert_eq!(client.receipts_sent("!a:example.org"), 0);
}

#[test]
fn the_latest_event_to_mark_skips_messages_still_sending() {
    let mut sending = message("3", "tester1", "on my way");
    if let ItemBody::Event(event) = &mut sending.body {
        event.event_ref = EventRef::LocalEcho {
            transaction_id: "t1".to_owned(),
        };
    }
    let items = vec![message("1", "alice", "hello"), sending];

    assert_eq!(latest_remote_event(&items), Some("$1"));
    assert_eq!(latest_remote_event(&[]), None);
}

fn set_composer(app: &mut App, composer: Entity, text: &str) {
    let mut input = app
        .world_mut()
        .get_mut::<EditableText>(composer)
        .expect("a composer");
    input.clear();
    input.editor_mut().set_text(text);
}

#[test]
fn typing_in_the_composer_tells_the_room_and_clearing_it_stops() {
    let client = chatty();
    let mut app = signed_in_app(&client);
    open(&mut app, "!a:example.org");
    let composer = spawn_composer(&mut app, "");
    for _ in 0..5 {
        app.update();
    }
    assert_eq!(
        client.typing_sent("!a:example.org"),
        None,
        "an empty composer says nothing"
    );

    set_composer(&mut app, composer, "hel");
    assert!(run_until(&mut app, |_| client
        .typing_sent("!a:example.org")
        == Some(true)));

    set_composer(&mut app, composer, "");
    assert!(run_until(&mut app, |_| client
        .typing_sent("!a:example.org")
        == Some(false)));
}

#[test]
fn others_typing_in_the_open_room_shows_and_other_rooms_do_not() {
    let client = chatty();
    let mut app = signed_in_app(&client);
    open(&mut app, "!a:example.org");

    client.set_others_typing("!a:example.org", &["Alice"]);
    assert!(run_until(&mut app, |w| w.resource::<TypingState>().others
        == ["Alice"]));

    open(&mut app, "!b:example.org");
    assert!(run_until(&mut app, |w| w
        .resource::<TypingState>()
        .others
        .is_empty()));
    client.set_others_typing("!a:example.org", &["Bob"]);
    for _ in 0..5 {
        app.update();
    }
    assert!(
        app.world().resource::<TypingState>().others.is_empty(),
        "a room that is not open does not show"
    );
}

#[test]
fn typing_line_names_up_to_three_people() {
    let names = |list: &[&str]| list.iter().map(ToString::to_string).collect::<Vec<_>>();
    assert_eq!(typing_line(&[]), None);
    assert_eq!(
        typing_line(&names(&["Alice"])).as_deref(),
        Some("Alice is typing…")
    );
    assert_eq!(
        typing_line(&names(&["Alice", "Bob"])).as_deref(),
        Some("Alice and Bob are typing…")
    );
    assert_eq!(
        typing_line(&names(&["Alice", "Bob", "Carol"])).as_deref(),
        Some("Alice, Bob and Carol are typing…")
    );
    assert_eq!(
        typing_line(&names(&["Alice", "Bob", "Carol", "Dan", "Eve"])).as_deref(),
        Some("Alice, Bob and 3 others are typing…")
    );
}
