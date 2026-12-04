//! Typing into the composer through Bevy's own focus and text-input plumbing: a click asks
//! for focus the way `PointerFocusPlugin` does, keys arrive as `KeyboardInput`, and the field
//! must queue the text. Headless, against the client fake.
#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_used
)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use bevy::input::ButtonState;
use bevy::input::gamepad::GamepadButtonChangedEvent;
use bevy::input::keyboard::{Key, KeyboardInput};
use bevy::input::mouse::MouseWheel;
use bevy::input_focus::pointer_focus::PointerFocusPlugin;
use bevy::input_focus::{AcquireFocus, InputDispatchPlugin, InputFocus, InputFocusPlugin};
use bevy::prelude::*;
use bevy::text::{EditableText, TextEdit};
use bevy::window::PrimaryWindow;
use elementium_app::call::CallStatus;
use elementium_app::call::state::CallState;
use elementium_app::client_bridge::{
    ClientHandle, OpenRoomRequested, RoomsState, SignInRequested, TimelineState,
};
use elementium_app::client_port::{FakePort, Password, PasswordSignIn};
use elementium_app::runtime::RuntimePlugin;
use elementium_app::ui::ChatLogicPlugin;
use elementium_app::ui::composer::{ComposerInput, input_bundle};
use elementium_app::ui::focus::{FocusStop, OpenPanels, UiFocus};
use elementium_client::fake::FakeClient;
use elementium_client::{
    Decryption, EventItem, EventRef, ItemBody, ItemContent, Membership, RoomSummary, SendState,
    Sender, TimelineItem, UnreadCounts,
};

const USER: &str = "@tester1:example.org";
const PASSWORD: &str = "correct horse battery staple";
const ROOM: &str = "!a:example.org";

fn client() -> FakeClient {
    let room = RoomSummary {
        call: Vec::new(),
        avatar: None,
        room_id: ROOM.to_owned(),
        display_name: "General".to_owned(),
        encrypted: true,
        unread: UnreadCounts {
            messages: 0,
            notifications: 0,
            highlights: 0,
        },
        membership: Membership::Joined,
        kind: elementium_client::RoomKind::Room,
    };
    let hello = TimelineItem {
        id: "1".to_owned(),
        body: ItemBody::Event(Box::new(EventItem {
            event_ref: EventRef::Remote {
                event_id: "$1".to_owned(),
            },
            sender: Sender {
                avatar: None,
                user_id: "@alice:example.org".to_owned(),
                display_name: Some("alice".to_owned()),
            },
            timestamp_ms: 1_700_000_000_000,
            content: ItemContent::Text {
                body: "hello".to_owned(),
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
    };
    FakeClient::new()
        .with_account(USER, PASSWORD)
        .with_room(room, vec![hello])
}

fn run_until(app: &mut App, done: impl Fn(&World) -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done(app.world()) {
        if Instant::now() >= deadline {
            return false;
        }
        app.update();
    }
    true
}

/// Signed in with a room open, the real composer bundle spawned, and Bevy's focus, pointer
/// focus, key dispatch and text-input plugins installed as `DefaultPlugins` would.
fn app() -> (App, Entity, Entity) {
    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        RuntimePlugin,
        ChatLogicPlugin,
        InputFocusPlugin,
        PointerFocusPlugin,
        InputDispatchPlugin,
    ))
    .add_message::<KeyboardInput>()
    .add_message::<GamepadButtonChangedEvent>()
    .add_message::<MouseWheel>()
    .init_resource::<ButtonInput<KeyCode>>()
    .init_resource::<ButtonInput<Key>>()
    .add_observer(queue_typed_text)
    .insert_resource(ClientHandle::new(Arc::new(FakePort::new(client()))));

    app.world_mut()
        .write_message(SignInRequested(PasswordSignIn {
            homeserver: "https://example.org".to_owned(),
            username: USER.to_owned(),
            password: Password::new(PASSWORD.to_owned()),
        }));
    assert!(run_until(&mut app, |w| w.resource::<RoomsState>().loaded));
    app.world_mut().write_message(OpenRoomRequested {
        room_id: ROOM.to_owned(),
    });
    assert!(run_until(&mut app, |w| {
        !w.resource::<TimelineState>().items.is_empty()
    }));

    let window = app
        .world_mut()
        .spawn((Window::default(), PrimaryWindow))
        .id();
    app.world_mut().spawn(input_bundle(TextFont::default()));
    app.update();
    let composer = app
        .world_mut()
        .query_filtered::<Entity, With<ComposerInput>>()
        .single(app.world())
        .expect("one composer");
    (app, window, composer)
}

/// Stands in for `bevy_ui_widgets`' keyboard observer, which is private: a focused field
/// queues the text a key produced. What is under test is whether the key reaches the field.
// Bevy observers take their event by value.
#[allow(clippy::needless_pass_by_value)]
fn queue_typed_text(
    key: On<bevy::input_focus::FocusedInput<KeyboardInput>>,
    mut fields: Query<&mut EditableText>,
) {
    if key.input.state != ButtonState::Pressed {
        return;
    }
    if let (Ok(mut field), Some(text)) = (fields.get_mut(key.focused_entity), &key.input.text) {
        field.queue_edit(TextEdit::Insert(text.clone()));
    }
}

/// What `PointerFocusPlugin` does on a press: ask for focus at the pressed entity.
fn click(app: &mut App, window: Entity, on: Entity) {
    app.world_mut().trigger(AcquireFocus {
        focused_entity: on,
        window,
    });
    app.update();
}

fn tab(app: &mut App) {
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::Tab);
    app.update();
    let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
    keys.release(KeyCode::Tab);
    keys.clear();
}

fn type_text(app: &mut App, window: Entity, text: &str) {
    for character in text.chars() {
        app.world_mut().write_message(KeyboardInput {
            key_code: KeyCode::Unidentified(bevy::input::keyboard::NativeKeyCode::Unidentified),
            logical_key: Key::Character(character.to_string().into()),
            state: ButtonState::Pressed,
            text: Some(character.to_string().into()),
            repeat: false,
            window,
        });
    }
    app.update();
}

fn typed(app: &App, composer: Entity) -> String {
    app.world()
        .get::<EditableText>(composer)
        .expect("composer field")
        .pending_edits
        .iter()
        .filter_map(|edit| match edit {
            TextEdit::Insert(text) => Some(text.to_string()),
            _ => None,
        })
        .collect()
}

fn stop(app: &App) -> FocusStop {
    app.world().resource::<UiFocus>().stop
}

fn focused(app: &App) -> Option<Entity> {
    app.world().resource::<InputFocus>().get()
}

#[test]
fn clicking_the_composer_lets_typing_reach_it() {
    let (mut app, window, composer) = app();

    click(&mut app, window, composer);
    type_text(&mut app, window, "hi");

    assert_eq!(
        (stop(&app), focused(&app)),
        (FocusStop::Composer, Some(composer))
    );
    assert_eq!(typed(&app, composer), "hi");
}

#[test]
fn clicking_the_composer_during_a_call_lets_typing_reach_it() {
    let (mut app, window, composer) = app();
    *app.world_mut().resource_mut::<CallStatus>() = CallStatus {
        room_id: Some(ROOM.to_owned()),
        state: CallState::Connected,
        participants: 2,
    };
    app.update();
    assert!(app.world().resource::<OpenPanels>().room_list_hidden);

    click(&mut app, window, composer);
    type_text(&mut app, window, "hi");

    assert_eq!(
        (stop(&app), focused(&app)),
        (FocusStop::Composer, Some(composer))
    );
    assert_eq!(typed(&app, composer), "hi");
}

#[test]
fn clicking_elsewhere_while_in_the_composer_keeps_typing_in_it() {
    let (mut app, window, composer) = app();
    tab(&mut app);
    tab(&mut app);
    assert_eq!(stop(&app), FocusStop::Composer);
    let elsewhere = app.world_mut().spawn(Node::default()).id();

    click(&mut app, window, elsewhere);
    type_text(&mut app, window, "hi");

    assert_eq!(
        (stop(&app), focused(&app)),
        (FocusStop::Composer, Some(composer))
    );
    assert_eq!(typed(&app, composer), "hi");
}
