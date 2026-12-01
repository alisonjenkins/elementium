//! Signing out, headless, against the client fake: the session ends on the homeserver and
//! on this device, the chat state empties and the sign-in panel comes back. Ctrl+Alt+Shift+O asks
//! first, and a call is left before the session ends.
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
use bevy::time::TimeUpdateStrategy;
use elementium_app::call::CallStatus;
use elementium_app::call::controls::CallControlRequest;
use elementium_app::call::state::CallState;
use elementium_app::client_bridge::{
    AuthState, ClientHandle, OpenRoomRequested, RestoreRequested, RoomOpenState, RoomsState,
    SignInError, SignInRequested, SignOutRequested, TimelineState,
};
use elementium_app::client_port::{ClientPortError, FakePort, Password, PasswordSignIn};
use elementium_app::runtime::RuntimePlugin;
use elementium_app::ui::ChatLogicPlugin;
use elementium_app::ui::focus::{FocusStop, OpenPanels, UiFocus};
use elementium_app::ui::sign_out::{LEAVE_CALL_TIMEOUT, SignOutCard};
use elementium_client::fake::{FakeClient, Operation};
use elementium_client::{Membership, RoomSummary, UnreadCounts};

const USER: &str = "@tester1:example.org";
const PASSWORD: &str = "correct horse battery staple";
const ROOM: &str = "!a:example.org";

fn fake() -> FakeClient {
    FakeClient::new().with_account(USER, PASSWORD).with_room(
        RoomSummary {
            call: Vec::new(),
            avatar: None,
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
        .insert_resource(ClientHandle::new(Arc::new(FakePort::new(client.clone()))))
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<Controls>()
        .add_systems(Update, collect);
    app
}

#[derive(Resource, Default)]
struct Controls(Vec<CallControlRequest>);

fn collect(mut controls: MessageReader<CallControlRequest>, mut sent: ResMut<Controls>) {
    sent.0.extend(controls.read().cloned());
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

fn open_sign_out_shortcut(app: &mut App) {
    tap(
        app,
        &[
            KeyCode::ControlLeft,
            KeyCode::AltLeft,
            KeyCode::ShiftLeft,
            KeyCode::KeyO,
        ],
    );
}

fn card_open(app: &App) -> bool {
    app.world().resource::<OpenPanels>().sign_out
}

fn in_a_call(app: &mut App) {
    *app.world_mut().resource_mut::<CallStatus>() = CallStatus {
        room_id: Some(ROOM.to_owned()),
        state: CallState::Connected,
        participants: 2,
    };
    app.update();
}

#[test]
fn open_sign_out_shortcut_asks_and_escape_keeps_the_session() {
    let mut app = signed_in_app(&fake());

    open_sign_out_shortcut(&mut app);
    assert!(card_open(&app));
    assert_eq!(app.world().resource::<UiFocus>().stop, FocusStop::SignOut);

    tap(&mut app, &[KeyCode::Escape]);
    for _ in 0..5 {
        app.update();
    }

    assert!(!card_open(&app));
    assert_ne!(app.world().resource::<UiFocus>().stop, FocusStop::SignOut);
    assert!(matches!(
        app.world().resource::<AuthState>(),
        AuthState::SignedIn(_)
    ));
}

#[test]
fn enter_on_the_card_signs_out_and_closes_it() {
    let mut app = signed_in_app(&fake());
    open_sign_out_shortcut(&mut app);

    tap(&mut app, &[KeyCode::Enter]);

    assert!(run_until(&mut app, signed_out));
    app.update();
    assert!(!card_open(&app));
    assert!(app.world().resource::<Controls>().0.is_empty());
}

#[test]
fn the_card_does_not_open_while_signed_out() {
    let mut app = app_over(&fake());

    open_sign_out_shortcut(&mut app);

    assert!(!card_open(&app));
}

#[test]
fn in_a_call_the_call_is_left_before_signing_out() {
    let mut app = signed_in_app(&fake());
    in_a_call(&mut app);
    open_sign_out_shortcut(&mut app);

    tap(&mut app, &[KeyCode::Enter]);
    for _ in 0..5 {
        app.update();
    }

    assert_eq!(
        app.world().resource::<Controls>().0,
        [CallControlRequest::Leave]
    );
    assert!(matches!(
        app.world().resource::<AuthState>(),
        AuthState::SignedIn(_)
    ));
    assert!(card_open(&app), "the card stays while the call ends");

    tap(&mut app, &[KeyCode::Escape]);
    assert!(
        card_open(&app),
        "Escape cannot take back a sign-out under way"
    );

    app.world_mut().resource_mut::<CallStatus>().state = CallState::Idle;
    assert!(run_until(&mut app, signed_out));
}

#[test]
fn a_call_that_will_not_end_does_not_hold_up_signing_out() {
    let mut app = signed_in_app(&fake());
    in_a_call(&mut app);
    open_sign_out_shortcut(&mut app);
    tap(&mut app, &[KeyCode::Enter]);
    assert!(matches!(
        *app.world().resource::<SignOutCard>(),
        SignOutCard::LeavingCall { .. }
    ));

    app.insert_resource(TimeUpdateStrategy::ManualDuration(LEAVE_CALL_TIMEOUT));
    app.update();
    app.update();

    assert!(run_until(&mut app, signed_out));
}
