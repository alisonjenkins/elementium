//! Signing out, headless, against the client fake: the session ends on the homeserver and
//! on this device, the chat state empties and the sign-in panel comes back.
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
    AuthState, ClientHandle, OpenRoomRequested, RestoreRequested, RoomOpenState, RoomsState,
    SignInError, SignInRequested, SignOutRequested, TimelineState,
};
use elementium_app::client_port::{ClientPortError, FakePort, Password, PasswordSignIn};
use elementium_app::runtime::RuntimePlugin;
use elementium_app::ui::ChatLogicPlugin;
use elementium_client::fake::{FakeClient, Operation};
use elementium_client::{Membership, RoomSummary, UnreadCounts};

const USER: &str = "@tester1:example.org";
const PASSWORD: &str = "correct horse battery staple";
const ROOM: &str = "!a:example.org";

fn fake() -> FakeClient {
    FakeClient::new().with_account(USER, PASSWORD).with_room(
        RoomSummary {
            room_id: ROOM.to_owned(),
            display_name: "General".to_owned(),
            encrypted: true,
            unread: UnreadCounts::default(),
            membership: Membership::Joined,
            kind: elementium_client::RoomKind::Room,
        },
        vec![],
    )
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

fn sign_in_request() -> SignInRequested {
    SignInRequested(PasswordSignIn {
        homeserver: "https://example.org".to_owned(),
        username: USER.to_owned(),
        password: Password::new(PASSWORD.to_owned()),
    })
}

fn signed_in_app(client: &FakeClient) -> App {
    let mut app = app_over(client);
    app.world_mut().write_message(sign_in_request());
    assert!(run_until(&mut app, |w| w.resource::<RoomsState>().loaded));
    app.world_mut().write_message(OpenRoomRequested {
        room_id: ROOM.to_owned(),
    });
    assert!(run_until(&mut app, |w| matches!(
        w.resource::<RoomOpenState>(),
        RoomOpenState::Open(_)
    )));
    app
}

fn signed_out(world: &World) -> bool {
    matches!(world.resource::<AuthState>(), AuthState::SignedOut)
}

#[test]
fn signing_out_empties_the_chat_and_forgets_the_saved_session() {
    let client = fake();
    let mut app = signed_in_app(&client);

    app.world_mut().write_message(SignOutRequested);

    assert!(run_until(&mut app, signed_out));
    let world = app.world();
    assert!(world.resource::<SignInError>().0.is_none());
    assert!(world.resource::<RoomsState>().rooms.is_empty());
    assert!(!world.resource::<RoomsState>().loaded);
    assert!(matches!(
        world.resource::<RoomOpenState>(),
        RoomOpenState::Idle
    ));
    assert!(world.resource::<TimelineState>().items.is_empty());

    app.world_mut().write_message(RestoreRequested);
    assert!(run_until(&mut app, |w| w
        .resource::<SignInError>()
        .0
        .is_some()));
    assert!(matches!(
        app.world().resource::<SignInError>().0,
        Some(ClientPortError::NoSavedSession)
    ));
}

#[test]
fn a_failed_sign_out_still_signs_out_and_says_why() {
    let client = fake();
    let mut app = signed_in_app(&client);
    client.fail_next(Operation::SignOut, "homeserver unreachable");

    app.world_mut().write_message(SignOutRequested);

    assert!(run_until(&mut app, signed_out));
    assert!(matches!(
        app.world().resource::<SignInError>().0,
        Some(ClientPortError::Failed { .. })
    ));
    assert!(app.world().resource::<RoomsState>().rooms.is_empty());
}

#[test]
fn signing_in_waits_until_signing_out_has_finished() {
    let client = fake();
    let mut app = signed_in_app(&client);

    app.world_mut().write_message(SignOutRequested);
    app.world_mut().write_message(sign_in_request());

    assert!(run_until(&mut app, signed_out));
    for _ in 0..20 {
        app.update();
    }
    assert!(signed_out(app.world()));
}

#[test]
fn signing_out_when_nobody_is_signed_in_does_nothing() {
    let mut app = app_over(&fake());

    app.world_mut().write_message(SignOutRequested);
    for _ in 0..5 {
        app.update();
    }

    assert!(signed_out(app.world()));
    assert!(app.world().resource::<SignInError>().0.is_none());
}
