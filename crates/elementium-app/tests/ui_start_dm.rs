//! The start-chat dialog, headless, against the client fake: it opens only when signed in,
//! keeps the keyboard while open, starts and opens the chat, and keeps what was typed when
//! the server says no.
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
    ClientHandle, RoomOpenState, RoomsState, SignInRequested, StartDmFlow,
};
use elementium_app::client_port::{FakePort, Password, PasswordSignIn};
use elementium_app::runtime::RuntimePlugin;
use elementium_app::ui::ChatLogicPlugin;
use elementium_app::ui::create_room::OpenCreateRoomRequested;
use elementium_app::ui::focus::{FocusStop, OpenPanels, UiFocus};
use elementium_app::ui::start_dm::{
    OpenStartDmRequested, StartDmField, StartDmForm, StartDmFormError,
};
use elementium_client::RoomKind;
use elementium_client::fake::{FakeClient, Operation};

const USER: &str = "@tester1:example.org";
const PASSWORD: &str = "correct horse battery staple";
const FRIEND: &str = "@friend:example.org";

const OPEN: [KeyCode; 3] = [KeyCode::ControlLeft, KeyCode::ShiftLeft, KeyCode::KeyK];

fn fake() -> FakeClient {
    FakeClient::new().with_account(USER, PASSWORD)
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

/// The app with the dialog's text field spawned, as the view would.
fn app(client: &FakeClient) -> App {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, RuntimePlugin, ChatLogicPlugin))
        .insert_resource(ClientHandle::new(Arc::new(FakePort::new(client.clone()))))
        .init_resource::<ButtonInput<KeyCode>>();
    app.world_mut().spawn((EditableText::new(""), StartDmField));
    app
}

fn signed_in_app(client: &FakeClient) -> App {
    let mut app = app(client);
    app.world_mut()
        .write_message(SignInRequested(PasswordSignIn {
            homeserver: "https://example.org".to_owned(),
            username: USER.to_owned(),
            password: Password::new(PASSWORD.to_owned()),
        }));
    assert!(run_until(&mut app, |w| w.resource::<RoomsState>().loaded));
    app
}

fn tap(app: &mut App, keys: &[KeyCode]) {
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

fn is_open(app: &App) -> bool {
    app.world().resource::<OpenPanels>().start_dm
}

fn type_user_id(app: &mut App, text: &str) {
    let world = app.world_mut();
    let found: Vec<Entity> = world
        .query_filtered::<Entity, With<StartDmField>>()
        .iter(world)
        .collect();
    for entity in found {
        world.entity_mut(entity).insert(EditableText::new(text));
    }
}

fn typed(app: &mut App) -> String {
    let world = app.world_mut();
    world
        .query_filtered::<&EditableText, With<StartDmField>>()
        .iter(world)
        .next()
        .map(|input| input.value().to_string())
        .unwrap_or_default()
}

fn open_room(world: &World) -> Option<String> {
    match world.resource::<RoomOpenState>() {
        RoomOpenState::Open(room) => Some(room.room_id.clone()),
        _ => None,
    }
}

fn open(app: &mut App) {
    app.world_mut().write_message(OpenStartDmRequested);
    app.update();
    assert!(is_open(app));
}

#[test]
fn the_dialog_opens_only_when_signed_in_and_keeps_the_keyboard() {
    let client = fake();
    let mut app = app(&client);
    app.update();
    app.world_mut().write_message(OpenStartDmRequested);
    app.update();
    tap(&mut app, &OPEN);
    assert!(!is_open(&app), "signed out: no dialog");

    let mut app = signed_in_app(&client);
    tap(&mut app, &OPEN);
    assert!(is_open(&app), "Ctrl+Shift+K opens it");
    assert_eq!(stop(&app), FocusStop::StartDmUserId);

    tap(&mut app, &[KeyCode::Tab]);
    assert_eq!(stop(&app), FocusStop::StartDmSubmit);
    tap(&mut app, &[KeyCode::Tab]);
    assert_eq!(stop(&app), FocusStop::StartDmCancel);
    tap(&mut app, &[KeyCode::Tab]);
    assert_eq!(stop(&app), FocusStop::StartDmUserId, "Tab wraps");

    tap(&mut app, &[KeyCode::Escape]);
    assert!(!is_open(&app));
    assert_eq!(stop(&app), FocusStop::RoomList);
}

#[test]
fn enter_starts_the_chat_opens_it_and_closes_the_dialog() {
    let client = fake();
    let mut app = signed_in_app(&client);
    open(&mut app);
    type_user_id(&mut app, &format!(" {FRIEND} "));

    tap(&mut app, &[KeyCode::Enter]);

    assert!(run_until(&mut app, |w| open_room(w).is_some()));
    assert!(run_until(&mut app, |w| !w
        .resource::<OpenPanels>()
        .start_dm));
    let room_id = open_room(app.world()).unwrap();
    let room = app
        .world()
        .resource::<RoomsState>()
        .rooms
        .iter()
        .find(|room| room.room_id == room_id)
        .cloned()
        .unwrap();
    assert_eq!(room.kind, RoomKind::Direct);
    assert_eq!(room.display_name, FRIEND);
    assert_eq!(typed(&mut app), "", "the field is cleared for next time");
    assert!(!stop(&app).is_start_dm());
}

#[test]
fn a_blank_user_id_is_refused_before_anything_is_sent() {
    let client = fake();
    let mut app = signed_in_app(&client);
    open(&mut app);
    type_user_id(&mut app, "   ");

    tap(&mut app, &[KeyCode::Enter]);
    app.update();

    assert!(is_open(&app));
    assert_eq!(
        app.world().resource::<StartDmForm>().error,
        Some(StartDmFormError::MissingUserId)
    );
    let flow = app.world().resource::<StartDmFlow>();
    assert!(!flow.busy && flow.started.is_none() && flow.error.is_none());
}

#[test]
fn a_refused_chat_keeps_the_dialog_and_the_text() {
    let client = fake();
    client.fail_next(Operation::StartDm, "secret-internal-detail");
    let mut app = signed_in_app(&client);
    open(&mut app);
    type_user_id(&mut app, FRIEND);

    tap(&mut app, &[KeyCode::Enter]);

    assert!(run_until(&mut app, |w| w
        .resource::<StartDmFlow>()
        .error
        .is_some()));
    assert!(is_open(&app));
    assert_eq!(typed(&mut app), FRIEND);
    assert!(open_room(app.world()).is_none());
}

#[test]
fn it_does_not_open_over_the_create_room_dialog() {
    let client = fake();
    let mut app = signed_in_app(&client);
    app.world_mut().write_message(OpenCreateRoomRequested);
    app.update();
    assert!(app.world().resource::<OpenPanels>().create_room);

    app.world_mut().write_message(OpenStartDmRequested);
    app.update();

    assert!(!is_open(&app));
}
