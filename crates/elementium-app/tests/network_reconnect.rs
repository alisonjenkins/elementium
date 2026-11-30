//! A network change, headless, against the fakes: once the network settles, sync starts again
//! and the call is told, once per burst of changes.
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
use elementium_app::call::controls::CallControlRequest;
use elementium_app::client_bridge::{AuthState, ClientHandle, SignInRequested};
use elementium_app::client_port::{FakePort, Password, PasswordSignIn};
use elementium_app::network::{NetworkChanges, NetworkPlugin, SETTLE};
use elementium_app::runtime::RuntimePlugin;
use elementium_app::ui::ChatLogicPlugin;
use elementium_client::fake::FakeClient;
use elementium_platform::fake::FakeNetworkWatch;

const USER: &str = "@tester1:example.org";
const PASSWORD: &str = "correct horse battery staple";
const TICK: Duration = Duration::from_millis(250);

/// Counts the requests the call would have been sent.
#[derive(Resource, Default)]
struct CallRequests(Vec<CallControlRequest>);

fn record_call_requests(
    mut requests: MessageReader<CallControlRequest>,
    mut seen: ResMut<CallRequests>,
) {
    seen.0.extend(requests.read().cloned());
}

fn app(client: &FakeClient, watch: &FakeNetworkWatch) -> App {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, RuntimePlugin, ChatLogicPlugin))
        .insert_resource(ClientHandle::new(Arc::new(FakePort::new(client.clone()))))
        .insert_resource(TimeUpdateStrategy::ManualDuration(TICK))
        .init_resource::<ButtonInput<KeyCode>>()
        .add_plugins(NetworkPlugin::new(Some(Box::new(watch.clone()))))
        .init_resource::<CallRequests>()
        .add_systems(Last, record_call_requests);
    app
}

fn sign_in(app: &mut App) {
    app.world_mut()
        .write_message(SignInRequested(PasswordSignIn {
            homeserver: "https://example.org".to_owned(),
            username: USER.to_owned(),
            password: Password::new(PASSWORD.to_owned()),
        }));
    assert!(run_until(app, |w| matches!(
        w.resource::<AuthState>(),
        AuthState::SignedIn(_)
    )));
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

fn run_for(app: &mut App, updates: u32) {
    for _ in 0..updates {
        app.update();
    }
}

fn network_changed_requests(app: &App) -> usize {
    app.world()
        .resource::<CallRequests>()
        .0
        .iter()
        .filter(|request| **request == CallControlRequest::NetworkChanged)
        .count()
}

/// Frames covering the settle time, with one to spare.
fn settle_frames() -> u32 {
    u32::try_from(SETTLE.as_millis() / TICK.as_millis()).unwrap() + 2
}

#[test]
fn the_plugin_keeps_the_watch_running() {
    let watch = FakeNetworkWatch::default();
    let _app = app(&FakeClient::new().with_account(USER, PASSWORD), &watch);
    assert_eq!(watch.watching(), 1);
}

#[test]
fn a_change_restarts_sync_and_tells_the_call_once_settled() {
    let client = FakeClient::new().with_account(USER, PASSWORD);
    let watch = FakeNetworkWatch::default();
    let mut app = app(&client, &watch);
    sign_in(&mut app);
    run_for(&mut app, 2);
    assert_eq!(client.sync_restarts(), 0);

    watch.change();
    run_for(&mut app, 1);
    // Not yet: the network may still be moving.
    assert_eq!(client.sync_restarts(), 0);
    assert_eq!(network_changed_requests(&app), 0);

    assert!(run_until(&mut app, |_| client.sync_restarts() == 1));
    assert_eq!(network_changed_requests(&app), 1);
}

#[test]
fn a_burst_of_changes_reconnects_once() {
    let client = FakeClient::new().with_account(USER, PASSWORD);
    let watch = FakeNetworkWatch::default();
    let mut app = app(&client, &watch);
    sign_in(&mut app);

    for _ in 0..3 {
        watch.change();
        run_for(&mut app, 1);
    }
    run_for(&mut app, settle_frames() * 4);
    assert!(run_until(&mut app, |_| client.sync_restarts() >= 1));
    run_for(&mut app, settle_frames());
    assert_eq!(client.sync_restarts(), 1);
    assert_eq!(network_changed_requests(&app), 1);
    assert_eq!(app.world().resource::<NetworkChanges>().acted, 1);
}

#[test]
fn signed_out_there_is_no_sync_to_restart() {
    let client = FakeClient::new().with_account(USER, PASSWORD);
    let watch = FakeNetworkWatch::default();
    let mut app = app(&client, &watch);
    run_for(&mut app, 2);

    watch.change();
    run_for(&mut app, settle_frames() * 2);
    assert_eq!(app.world().resource::<NetworkChanges>().acted, 1);
    assert_eq!(client.sync_restarts(), 0);
}

#[test]
fn a_refused_watch_leaves_the_app_running_without_one() {
    let watch = FakeNetworkWatch::default();
    watch.refuse();
    let mut app = app(&FakeClient::new().with_account(USER, PASSWORD), &watch);
    run_for(&mut app, 3);
    assert_eq!(watch.watching(), 0);
    assert_eq!(app.world().resource::<NetworkChanges>().acted, 0);
}
