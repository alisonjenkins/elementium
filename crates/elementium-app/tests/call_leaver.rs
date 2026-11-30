//! A device that leaves the call loses its tile, its member entry and its place in the count,
//! whether the leave shows in the Matrix membership or on the SFU first.
#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::unwrap_used
)]

use std::time::{Duration, Instant};

use bevy::prelude::*;
use elementium_app::call::members::CallMembers;
use elementium_app::call::owner::CallOwnerPlugin;
use elementium_app::call::owner::fake::FakeCallHarness;
use elementium_app::call::state::CallState;
use elementium_app::call::tiles::TileRoster;
use elementium_app::call::{CallJoinRequested, CallStatus};
use elementium_app::runtime::RuntimePlugin;
use elementium_platform::call_media::ParticipantId;

const ROOM: &str = "!call:example.test";

/// A second device of this user, as when the same person also joins from another client.
fn other_device(harness: &FakeCallHarness) -> ParticipantId {
    ParticipantId {
        user_id: harness.own().user_id,
        device_id: "OTHERDEVICE".to_owned(),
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

fn has_tile_of(w: &World, who: &ParticipantId) -> bool {
    w.resource::<TileRoster>()
        .tracks()
        .iter()
        .any(|t| t.participant.as_ref() == Some(who))
}

fn is_member(w: &World, who: &ParticipantId) -> bool {
    w.resource::<CallMembers>().others.contains(who)
}

fn connected(harness: &FakeCallHarness) -> App {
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
    app
}

#[test]
fn a_device_that_leaves_the_membership_loses_its_tile() {
    let harness = FakeCallHarness::new(Vec::new());
    let mut app = connected(&harness);
    let other = other_device(&harness);

    harness.set_participants(vec![other.clone()]);
    assert!(
        run_until(&mut app, |w| has_tile_of(w, &other) && is_member(w, &other)),
        "the second device never got a tile"
    );

    harness.set_participants(Vec::new());
    assert!(
        run_until(&mut app, |w| !has_tile_of(w, &other)),
        "the device that left kept its tile"
    );
    assert!(run_until(&mut app, |w| !is_member(w, &other)));
    assert!(run_until(&mut app, |w| w
        .resource::<CallStatus>()
        .participants
        == 0));
}

#[test]
fn a_device_that_drops_off_the_sfu_loses_its_tile_and_gets_it_back_on_return() {
    let harness = FakeCallHarness::new(Vec::new());
    let mut app = connected(&harness);
    let other = other_device(&harness);

    harness.set_participants(vec![other.clone()]);
    assert!(run_until(&mut app, |w| has_tile_of(w, &other)));

    // Gone from the SFU while its membership lingers, as after a crash or a closed tab.
    harness.set_off_sfu(vec![other.clone()]);
    assert!(
        run_until(&mut app, |w| !has_tile_of(w, &other)),
        "the device that left the SFU kept its tile"
    );
    assert!(run_until(&mut app, |w| w
        .resource::<CallStatus>()
        .participants
        == 0));

    harness.set_off_sfu(Vec::new());
    assert!(
        run_until(&mut app, |w| has_tile_of(w, &other)),
        "the device that came back to the SFU got no tile"
    );
}
