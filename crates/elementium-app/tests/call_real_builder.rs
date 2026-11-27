//! The real call builder refuses to start a call it cannot build, and says why, without opening a
//! device or a socket. The joined call itself needs `LiveKit` and a homeserver, so it is checked by
//! hand against a real account, not here.
#![cfg(target_os = "linux")]
#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::unreachable,
    clippy::unwrap_used
)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use bevy::prelude::*;
use elementium_app::call::controls::CallControlRequest;
use elementium_app::call::owner::CallOwnerPlugin;
use elementium_app::call::real::RealCallBuilder;
use elementium_app::call::state::{CallError, CallState};
use elementium_app::call::{CallJoinRequested, CallStatus};
use elementium_app::client_port::FakePort;
use elementium_app::runtime::RuntimePlugin;
use elementium_client::fake::FakeClient;

const ROOM: &str = "!call:example.test";

fn run_until(app: &mut App, done: impl Fn(&World) -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        app.update();
        if done(app.world()) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    false
}

#[test]
fn a_port_with_no_homeserver_fails_the_join_with_a_reason_and_leaving_clears_it() {
    let port = Arc::new(FakePort::new(FakeClient::new()));
    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        RuntimePlugin,
        CallOwnerPlugin::new(RealCallBuilder::new(port)),
    ));
    app.update();
    app.world_mut().write_message(CallJoinRequested {
        room_id: ROOM.to_owned(),
    });

    let failed = run_until(&mut app, |world| {
        matches!(
            world.resource::<CallStatus>().state,
            CallState::Failed(CallError::MembershipNotSent { .. })
        )
    });
    assert!(failed, "{:?}", app.world().resource::<CallStatus>());
    let CallState::Failed(CallError::MembershipNotSent { reason }) =
        &app.world().resource::<CallStatus>().state
    else {
        unreachable!("checked above");
    };
    assert!(reason.contains("Calling"), "{reason}");

    app.world_mut().write_message(CallControlRequest::Leave);
    let idle = run_until(&mut app, |world| {
        world.resource::<CallStatus>().state == CallState::Idle
    });
    assert!(idle, "{:?}", app.world().resource::<CallStatus>());
}
