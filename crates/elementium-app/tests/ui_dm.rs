//! Direct messages, headless, against the client fake: starting one opens it, starting it
//! again reuses the room, and a refused one says why.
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
use elementium_app::client_bridge::{
    ClientHandle, RoomOpenState, RoomsState, SignInRequested, StartDmFlow, StartDmRequested,
};
use elementium_app::client_port::{ClientPortError, FakePort, Password, PasswordSignIn};
use elementium_app::runtime::RuntimePlugin;
use elementium_app::ui::ChatLogicPlugin;
use elementium_client::RoomKind;
use elementium_client::fake::{FakeClient, Operation};

const USER: &str = "@tester1:example.org";
const PASSWORD: &str = "correct horse battery staple";
const FRIEND: &str = "@friend:example.org";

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

fn signed_in_app(client: &FakeClient) -> App {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, RuntimePlugin, ChatLogicPlugin))
        .insert_resource(ClientHandle::new(Arc::new(FakePort::new(client.clone()))))
        .init_resource::<ButtonInput<KeyCode>>();
    app.world_mut()
        .write_message(SignInRequested(PasswordSignIn {
            homeserver: "https://example.org".to_owned(),
            username: USER.to_owned(),
            password: Password::new(PASSWORD.to_owned()),
        }));
    assert!(run_until(&mut app, |w| w.resource::<RoomsState>().loaded));
    app
}

fn open_room(world: &World) -> Option<String> {
    match world.resource::<RoomOpenState>() {
        RoomOpenState::Open(room) => Some(room.room_id.clone()),
        _ => None,
    }
}

fn start(app: &mut App, user_id: &str) {
    app.world_mut().write_message(StartDmRequested {
        user_id: user_id.to_owned(),
    });
    app.update();
}

#[test]
fn a_new_dm_opens_and_is_listed_under_people() {
    let client = FakeClient::new().with_account(USER, PASSWORD);
    let mut app = signed_in_app(&client);

    start(&mut app, FRIEND);

    assert!(run_until(&mut app, |w| open_room(w).is_some()));
    let room_id = open_room(app.world()).unwrap();
    assert_eq!(
        app.world().resource::<StartDmFlow>().started.as_deref(),
        Some(room_id.as_str())
    );
    assert!(run_until(&mut app, |w| w
        .resource::<RoomsState>()
        .rooms
        .iter()
        .any(
            |room| room.room_id == room_id && room.kind == RoomKind::Direct
        )));
}

#[test]
fn starting_again_with_the_same_user_reuses_the_room() {
    let client = FakeClient::new().with_account(USER, PASSWORD);
    let mut app = signed_in_app(&client);
    start(&mut app, FRIEND);
    assert!(run_until(&mut app, |w| open_room(w).is_some()));
    let first = open_room(app.world()).unwrap();

    start(&mut app, FRIEND);
    assert!(run_until(&mut app, |w| {
        let flow = w.resource::<StartDmFlow>();
        !flow.busy && flow.started.is_some()
    }));

    assert_eq!(
        app.world().resource::<StartDmFlow>().started.as_deref(),
        Some(first.as_str())
    );
    let dms = app
        .world()
        .resource::<RoomsState>()
        .rooms
        .iter()
        .filter(|room| room.kind == RoomKind::Direct)
        .count();
    assert_eq!(dms, 1);
}

#[test]
fn a_refused_dm_says_why_without_internals() {
    let client = FakeClient::new().with_account(USER, PASSWORD);
    client.fail_next(Operation::StartDm, "secret-internal-detail");
    let mut app = signed_in_app(&client);

    start(&mut app, FRIEND);

    assert!(run_until(&mut app, |w| w
        .resource::<StartDmFlow>()
        .error
        .is_some()));
    let error = app
        .world()
        .resource::<StartDmFlow>()
        .error
        .as_ref()
        .unwrap();
    assert!(!error.to_string().contains("secret-internal-detail"));
    assert!(open_room(app.world()).is_none());
}

#[test]
fn the_accounts_own_id_is_refused() {
    let client = FakeClient::new().with_account(USER, PASSWORD);
    let mut app = signed_in_app(&client);

    start(&mut app, USER);

    assert!(run_until(&mut app, |w| w
        .resource::<StartDmFlow>()
        .error
        .is_some()));
    assert!(matches!(
        app.world().resource::<StartDmFlow>().error,
        Some(ClientPortError::OwnUserId)
    ));
}
