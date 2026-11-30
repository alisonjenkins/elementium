//! A peer whose Matrix membership arrives before their device joins the SFU still gets a
//! camera tile once they are on the SFU: the refused subscriptions are retried, not dropped.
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
use elementium_app::call::tiles::TileRoster;
use elementium_app::call::{CallJoinRequested, CallStatus};
use elementium_app::runtime::RuntimePlugin;
use elementium_platform::call_media::{ParticipantId, TrackKind};

const ROOM: &str = "!call:example.test";

fn late() -> ParticipantId {
    ParticipantId {
        user_id: "@late:example.test".to_owned(),
        device_id: "LATEDEVICE".to_owned(),
    }
}

/// Updates until `done` holds, for at most eight seconds, so a broken owner fails the test
/// instead of hanging it.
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

fn has_camera_of(w: &World, who: &ParticipantId) -> bool {
    w.resource::<TileRoster>()
        .tracks()
        .iter()
        .any(|t| t.participant.as_ref() == Some(who) && t.kind == TrackKind::Camera)
}

fn camera_attempts(harness: &FakeCallHarness) -> usize {
    harness
        .subscribed()
        .iter()
        .filter(|(who, track)| *who == late() && *track == TrackKind::Camera)
        .count()
}

#[test]
fn a_peer_who_reaches_the_sfu_after_their_membership_gets_a_tile() {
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

    harness.set_off_sfu(vec![late()]);
    harness.set_participants(vec![late()]);
    assert!(
        run_until(&mut app, |_| camera_attempts(&harness) >= 1),
        "the membership never led to a subscribe"
    );
    assert!(
        !has_camera_of(app.world(), &late()),
        "subscribed while off the SFU"
    );

    harness.set_off_sfu(Vec::new());
    assert!(
        run_until(&mut app, |w| has_camera_of(w, &late())),
        "no camera tile after the peer reached the SFU; attempts: {:?}",
        harness.subscribed()
    );
    assert_eq!(app.world().resource::<CallStatus>().participants, 1);
}

#[test]
fn a_peer_who_leaves_before_reaching_the_sfu_is_not_retried() {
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

    harness.set_off_sfu(vec![late()]);
    harness.set_participants(vec![late()]);
    assert!(run_until(&mut app, |_| camera_attempts(&harness) >= 1));
    harness.set_participants(Vec::new());
    // Let the membership change land, then outlast two retry ticks.
    let settle = Instant::now() + Duration::from_millis(300);
    while Instant::now() < settle {
        app.update();
        std::thread::sleep(Duration::from_millis(2));
    }
    let after_leave = camera_attempts(&harness);
    let wait = Instant::now() + Duration::from_millis(2500);
    while Instant::now() < wait {
        app.update();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(
        camera_attempts(&harness),
        after_leave,
        "a peer who left was retried"
    );
}
