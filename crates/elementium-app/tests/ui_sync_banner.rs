//! The connection banner, headless, against the client fake: lost sync shows a banner, a
//! failed sync is restarted after a delay, and working sync hides the banner again.
#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_used
)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use bevy::prelude::*;
use bevy::time::TimeUpdateStrategy;
use elementium_app::client_bridge::{AuthState, ClientHandle, SignInRequested, SignOutRequested};
use elementium_app::client_port::{FakePort, Password, PasswordSignIn};
use elementium_app::runtime::RuntimePlugin;
use elementium_app::ui::ChatLogicPlugin;
use elementium_app::ui::sync_banner::{SyncConnection, SyncRetry, banner_text, retry_delay};
use elementium_client::SyncStatus;
use elementium_client::fake::{FakeClient, Operation};

const USER: &str = "@tester1:example.org";
const PASSWORD: &str = "correct horse battery staple";
/// Each update moves the clock this far, so the tests never sleep through a retry delay.
const TICK: Duration = Duration::from_millis(250);

fn signed_in_app(client: &FakeClient) -> App {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, RuntimePlugin, ChatLogicPlugin))
        .insert_resource(ClientHandle::new(Arc::new(FakePort::new(client.clone()))))
        .insert_resource(TimeUpdateStrategy::ManualDuration(TICK))
        .init_resource::<ButtonInput<KeyCode>>();
    app.world_mut()
        .write_message(SignInRequested(PasswordSignIn {
            homeserver: "https://example.org".to_owned(),
            username: USER.to_owned(),
            password: Password::new(PASSWORD.to_owned()),
        }));
    assert!(run_until(&mut app, |w| matches!(
        w.resource::<AuthState>(),
        AuthState::SignedIn(_)
    )));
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

fn connection(app: &App) -> SyncConnection {
    app.world().resource::<SyncConnection>().clone()
}

/// Run `updates` frames, so the clock moves `updates * TICK`.
fn run_for(app: &mut App, updates: u32) {
    for _ in 0..updates {
        app.update();
    }
}

#[test]
fn offline_shows_the_banner_and_leaves_the_retries_to_the_sdk() {
    let client = FakeClient::new().with_account(USER, PASSWORD);
    let mut app = signed_in_app(&client);
    assert_eq!(connection(&app), SyncConnection::Connected);

    client.set_sync_status(SyncStatus::Offline);
    run_for(&mut app, 2);

    assert_eq!(connection(&app), SyncConnection::Offline);
    assert!(banner_text(&connection(&app)).is_some());
    // Well past every retry delay: the SDK reconnects by itself, so the app never restarts it.
    run_for(&mut app, 200);
    assert_eq!(client.sync_restarts(), 0);
}

#[test]
fn a_failed_sync_is_restarted_after_the_delay_and_the_banner_goes() {
    let client = FakeClient::new().with_account(USER, PASSWORD);
    let mut app = signed_in_app(&client);

    client.set_sync_status(SyncStatus::Error {
        message: "the server said no".to_owned(),
    });
    run_for(&mut app, 1);
    assert_eq!(
        connection(&app),
        SyncConnection::Failed {
            message: "the server said no".to_owned()
        }
    );
    assert!(
        banner_text(&connection(&app))
            .unwrap()
            .contains("the server said no")
    );

    assert!(run_until(&mut app, |_| client.sync_restarts() == 1));
    assert!(run_until(&mut app, |w| *w.resource::<SyncConnection>()
        == SyncConnection::Connected));
    assert_eq!(banner_text(&connection(&app)), None);
    assert_eq!(app.world().resource::<SyncRetry>().attempt, 0);
}

#[test]
fn a_sync_that_keeps_failing_waits_longer_before_each_restart() {
    let client = FakeClient::new().with_account(USER, PASSWORD);
    client.fail_always(Operation::RestartSync, "still broken");
    let mut app = signed_in_app(&client);
    let attempt = |app: &App| app.world().resource::<SyncRetry>().attempt;

    client.set_sync_status(SyncStatus::Error {
        message: "the server said no".to_owned(),
    });
    run_for(&mut app, 1);
    assert_eq!(attempt(&app), 0, "restarted before the first delay");

    // The first restart is due one second after the failure, four ticks on.
    run_for(&mut app, 3);
    assert_eq!(attempt(&app), 0);
    run_for(&mut app, 1);
    assert_eq!(attempt(&app), 1);

    // The second waits two seconds more.
    run_for(&mut app, 7);
    assert_eq!(attempt(&app), 1);
    run_for(&mut app, 1);
    assert_eq!(attempt(&app), 2);
    assert!(matches!(connection(&app), SyncConnection::Failed { .. }));
}

#[test]
fn signing_out_forgets_the_lost_connection() {
    let client = FakeClient::new().with_account(USER, PASSWORD);
    let mut app = signed_in_app(&client);
    client.set_sync_status(SyncStatus::Offline);
    run_for(&mut app, 2);
    assert_eq!(connection(&app), SyncConnection::Offline);

    app.world_mut().write_message(SignOutRequested);

    assert!(run_until(&mut app, |w| matches!(
        w.resource::<AuthState>(),
        AuthState::SignedOut
    )));
    run_for(&mut app, 1);
    assert_eq!(connection(&app), SyncConnection::Connected);
}

#[test]
fn the_retry_delay_doubles_up_to_a_cap() {
    let delays: Vec<u64> = (0..7)
        .map(|attempt| retry_delay(attempt).as_secs())
        .collect();
    assert_eq!(delays, [1, 2, 4, 8, 16, 30, 30]);
    assert_eq!(retry_delay(u32::MAX), Duration::from_secs(30));
}
