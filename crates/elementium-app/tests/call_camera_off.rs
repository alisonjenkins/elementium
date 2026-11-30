//! A device that turns its camera off loses its camera tile, so the stage shows its avatar
//! instead of the last frame it sent; turning the camera back on brings the tile back.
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
use elementium_platform::call_media::{ParticipantId, TrackKind};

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

fn has_camera_tile_of(w: &World, who: &ParticipantId) -> bool {
    w.resource::<TileRoster>()
        .tracks()
        .iter()
        .any(|t| t.kind == TrackKind::Camera && t.participant.as_ref() == Some(who))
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
fn a_camera_turned_off_gives_way_to_the_avatar_and_comes_back_on() {
    let harness = FakeCallHarness::new(Vec::new());
    let mut app = connected(&harness);
    let other = other_device(&harness);

    harness.set_participants(vec![other.clone()]);
    assert!(
        run_until(&mut app, |w| has_camera_tile_of(w, &other)),
        "the second device never got a camera tile"
    );

    harness.set_cameras_off(vec![other.clone()]);
    assert!(
        run_until(&mut app, |w| !has_camera_tile_of(w, &other)),
        "the camera tile stayed after the camera was turned off"
    );
    // Still in the call, so the stage gives them an avatar in place of the tile.
    assert!(is_member(app.world(), &other));
    assert_eq!(app.world().resource::<CallStatus>().participants, 1);

    harness.set_cameras_off(Vec::new());
    assert!(
        run_until(&mut app, |w| has_camera_tile_of(w, &other)),
        "the camera tile did not come back when the camera was turned on"
    );
}
