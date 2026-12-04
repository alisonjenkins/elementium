//! A call longer than its membership's lifetime renews the membership before it lapses, or the
//! others count this device gone after four hours. Driven by the call's own clock.
#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::unwrap_used
)]

use std::time::{Duration, Instant};

use bevy::prelude::*;
use elementium_app::call::owner::CallOwnerPlugin;
use elementium_app::call::owner::fake::FakeCallHarness;
use elementium_app::call::state::CallState;
use elementium_app::call::{CallJoinRequested, CallStatus};
use elementium_app::runtime::RuntimePlugin;

const ROOM: &str = "!call:example.test";

/// What the fake call's membership is sent with: four hours.
const LIFETIME: Duration = Duration::from_hours(4);

fn run_until(app: &mut App, done: impl Fn(&World) -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < deadline {
        app.update();
        if done(app.world()) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    false
}

/// Updates for `wait`: longer than the owner's one-second tick.
fn run_for(app: &mut App, wait: Duration) {
    let until = Instant::now() + wait;
    while Instant::now() < until {
        app.update();
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn a_long_call_renews_its_membership_before_each_lapse() {
    let harness = FakeCallHarness::new(Vec::new());
    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        RuntimePlugin,
        CallOwnerPlugin::new(harness.clone()),
    ));
    app.update();
    app.world_mut().write_message(CallJoinRequested {
        room_id: ROOM.to_owned(),
    });
    assert!(run_until(&mut app, |w| {
        w.resource::<CallStatus>().state == CallState::Connected
    }));

    // Four hours less twenty minutes.
    harness.advance_clock(Duration::from_mins(220));
    run_for(&mut app, Duration::from_millis(1500));
    assert_eq!(harness.renewals(), 0, "renewed long before the lapse");

    harness.advance_clock(Duration::from_mins(19));
    assert!(
        run_until(&mut app, |_| harness.renewals() == 1),
        "the membership was not renewed a minute before it lapses"
    );
    run_for(&mut app, Duration::from_millis(1500));
    assert_eq!(harness.renewals(), 1, "renewed again with no new deadline");

    harness.advance_clock(LIFETIME);
    assert!(
        run_until(&mut app, |_| harness.renewals() == 2),
        "the renewed membership was not renewed before its own lapse"
    );
    assert_eq!(
        app.world().resource::<CallStatus>().state,
        CallState::Connected
    );
}
