//! Verifying another person from their direct message, headless, against the client fake:
//! the panel offers it only in a direct message, names the person, and starts a flow with
//! them rather than with this account's other sessions.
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
    ClientHandle, RoomOpenState, RoomsState, SignInRequested, StartDmRequested,
    StartVerificationRequested, VerificationFlow,
};
use elementium_app::client_port::{ClientPortError, FakePort, Password, PasswordSignIn};
use elementium_app::runtime::RuntimePlugin;
use elementium_app::ui::ChatLogicPlugin;
use elementium_app::ui::verification::{self, DirectPerson, VerificationAction};
use elementium_client::VerificationState;
use elementium_client::fake::FakeClient;

const USER: &str = "@tester1:example.org";
const PASSWORD: &str = "correct horse battery staple";
const FRIEND: &str = "@friend:example.org";

const OPEN_VERIFICATION: [KeyCode; 4] = [
    KeyCode::ControlLeft,
    KeyCode::AltLeft,
    KeyCode::ShiftLeft,
    KeyCode::KeyV,
];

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

fn open_room(world: &World) -> Option<String> {
    match world.resource::<RoomOpenState>() {
        RoomOpenState::Open(room) => Some(room.room_id.clone()),
        _ => None,
    }
}

fn person(app: &App) -> Option<DirectPerson> {
    verification::direct_person(
        app.world().resource::<RoomOpenState>(),
        app.world().resource::<RoomsState>(),
    )
}

fn view(app: &App) -> verification::VerificationView {
    verification::view_model_with(
        app.world().resource::<VerificationFlow>(),
        person(app).as_ref(),
    )
}

/// Signed in with a direct message to [`FRIEND`] open.
fn in_dm(client: &FakeClient) -> (App, String) {
    let mut app = signed_in_app(client);
    app.world_mut().write_message(StartDmRequested {
        user_id: FRIEND.to_owned(),
    });
    assert!(run_until(&mut app, |w| open_room(w).is_some()));
    assert!(run_until(&mut app, |w| {
        verification::direct_person(w.resource::<RoomOpenState>(), w.resource::<RoomsState>())
            .is_some()
    }));
    let room_id = open_room(app.world()).unwrap();
    (app, room_id)
}

#[test]
fn a_direct_message_offers_to_verify_the_person_first() {
    let client = FakeClient::new().with_account(USER, PASSWORD);
    let (mut app, room_id) = in_dm(&client);

    assert_eq!(
        person(&app),
        Some(DirectPerson {
            room_id,
            name: FRIEND.to_owned(),
        })
    );
    tap(&mut app, &OPEN_VERIFICATION);

    let view = view(&app);
    assert_eq!(
        view.actions,
        vec![
            VerificationAction::VerifyPerson,
            VerificationAction::Start,
            VerificationAction::Close
        ]
    );
    assert!(
        view.lines.iter().any(|line| line.contains(FRIEND)),
        "{:?}",
        view.lines
    );
}

#[test]
fn enter_starts_verifying_the_person_not_our_sessions() {
    let client = FakeClient::new().with_account(USER, PASSWORD);
    let (mut app, _) = in_dm(&client);
    tap(&mut app, &OPEN_VERIFICATION);

    tap(&mut app, &[KeyCode::Enter]);

    assert!(run_until(&mut app, |w| w
        .resource::<VerificationFlow>()
        .session
        .is_some()));
    let session = app
        .world()
        .resource::<VerificationFlow>()
        .session
        .clone()
        .unwrap();
    assert_eq!(session.other_user_id, FRIEND);
    assert!(!session.is_self);
    assert!(session.we_started);
    assert_eq!(session.state, VerificationState::Requested);
    assert_eq!(
        view(&app).lines,
        vec![format!("Waiting for {FRIEND} to accept.")]
    );
}

#[test]
fn outside_a_direct_message_only_self_verification_is_offered() {
    let client = FakeClient::new().with_account(USER, PASSWORD);
    let mut app = signed_in_app(&client);
    tap(&mut app, &OPEN_VERIFICATION);

    assert_eq!(person(&app), None);
    assert_eq!(
        view(&app).actions,
        vec![VerificationAction::Start, VerificationAction::Close]
    );
}

#[test]
fn while_starting_the_panel_names_the_person() {
    let person = DirectPerson {
        room_id: "!dm:example.org".to_owned(),
        name: "Friend".to_owned(),
    };
    let flow = VerificationFlow {
        starting: true,
        starting_room: Some(person.room_id.clone()),
        ..VerificationFlow::default()
    };

    let view = verification::view_model_with(&flow, Some(&person));

    assert_eq!(
        view.lines,
        vec!["Waiting for Friend to answer...".to_owned()]
    );
    assert_eq!(view.actions, vec![VerificationAction::Close]);
}

#[test]
fn a_room_that_is_not_a_direct_message_is_refused() {
    let client = FakeClient::new().with_account(USER, PASSWORD);
    let mut app = signed_in_app(&client);

    app.world_mut().write_message(StartVerificationRequested {
        direct_room: Some("!nowhere:example.org".to_owned()),
    });

    assert!(run_until(&mut app, |w| w
        .resource::<VerificationFlow>()
        .error
        .is_some()));
    let flow = app.world().resource::<VerificationFlow>();
    assert!(
        matches!(flow.error, Some(ClientPortError::NotDirect { .. })),
        "{:?}",
        flow.error
    );
    assert!(!flow.starting);
    assert!(flow.session.is_none());
}
