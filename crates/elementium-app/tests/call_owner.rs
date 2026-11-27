//! The app's call owner, headless over the platform fakes: a join request reaches `Connected`
//! with a remote participant subscribed, and leaving returns to `Idle` (US1). No device or
//! network is opened.
#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::unwrap_used
)]

use std::time::{Duration, Instant};

use bevy::prelude::*;
use elementium_app::call::controls::{CallControlRequest, ControlsStatus};
use elementium_app::call::members::CallMembers;
use elementium_app::call::owner::CallOwnerPlugin;
use elementium_app::call::owner::fake::FakeCallBuilder;
use elementium_app::call::state::CallState;
use elementium_app::call::tiles::TileRoster;
use elementium_app::call::{CallJoinRequested, CallStatus};
use elementium_app::runtime::RuntimePlugin;
use elementium_platform::call_media::TrackKind;

const ROOM: &str = "!call:example.test";

fn app() -> App {
    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        RuntimePlugin,
        CallOwnerPlugin::new(FakeCallBuilder),
    ));
    app.update();
    app
}

/// Updates until `done` holds, for at most five seconds, so a broken owner fails the test
/// instead of hanging it.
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

fn status(app: &App) -> CallStatus {
    app.world().resource::<CallStatus>().clone()
}

fn join(app: &mut App) {
    app.world_mut().write_message(CallJoinRequested {
        room_id: ROOM.to_owned(),
    });
}

#[test]
fn a_join_request_connects_and_subscribes_to_the_remote_participant() {
    let mut app = app();
    join(&mut app);
    let connected = run_until(&mut app, |w| {
        let call = w.resource::<CallStatus>();
        call.state == CallState::Connected && call.participants > 0
    });
    assert!(
        connected,
        "never connected with a participant: {:?}",
        status(&app)
    );
    let call = status(&app);
    assert_eq!(call.room_id.as_deref(), Some(ROOM));
    assert_eq!(call.participants, 1, "one peer, two tracks, counted once");
    let controls = app.world().resource::<ControlsStatus>();
    assert!(controls.microphone_live && controls.camera_live);
}

#[test]
fn leaving_ends_the_call_and_a_second_call_can_follow() {
    let mut app = app();
    join(&mut app);
    assert!(run_until(&mut app, |w| w.resource::<CallStatus>().state
        == CallState::Connected));
    app.world_mut().write_message(CallControlRequest::Leave);
    assert!(
        run_until(&mut app, |w| w.resource::<CallStatus>().state
            == CallState::Idle),
        "{:?}",
        status(&app)
    );
    assert!(!app.world().resource::<ControlsStatus>().microphone_live);
    join(&mut app);
    assert!(run_until(&mut app, |w| {
        let call = w.resource::<CallStatus>();
        call.state == CallState::Connected && call.participants == 1
    }));
}

#[test]
fn muting_in_the_call_reaches_the_controls_status() {
    let mut app = app();
    join(&mut app);
    assert!(run_until(&mut app, |w| w
        .resource::<ControlsStatus>()
        .microphone_live));
    app.world_mut()
        .write_message(CallControlRequest::SetMuted(true));
    assert!(run_until(&mut app, |w| !w
        .resource::<ControlsStatus>()
        .microphone_live));
    assert_eq!(status(&app).state, CallState::Connected);
}

#[test]
fn a_second_join_while_in_a_call_is_ignored() {
    let mut app = app();
    join(&mut app);
    assert!(run_until(&mut app, |w| w.resource::<CallStatus>().state
        == CallState::Connected));
    app.world_mut().write_message(CallJoinRequested {
        room_id: "!other:example.test".to_owned(),
    });
    for _ in 0..20 {
        app.update();
        std::thread::sleep(Duration::from_millis(2));
    }
    let call = status(&app);
    assert_eq!(call.room_id.as_deref(), Some(ROOM));
    assert_eq!(call.state, CallState::Connected);
}

#[test]
fn the_members_list_this_device_and_the_peer_and_empties_on_leave() {
    let mut app = app();
    assert_eq!(app.world().resource::<CallMembers>().lines().len(), 0);
    join(&mut app);
    let listed = run_until(&mut app, |w| w.resource::<CallMembers>().lines().len() == 2);
    assert!(
        listed,
        "members: {:?}",
        app.world().resource::<CallMembers>()
    );
    let lines = app.world().resource::<CallMembers>().lines();
    assert!(lines[0].ends_with("(you)"), "{lines:?}");
    assert_eq!(lines[1], "@peer:example.test");

    app.world_mut().write_message(CallControlRequest::Leave);
    assert!(
        run_until(&mut app, |w| w.resource::<CallMembers>().lines().is_empty()),
        "members stayed after leaving"
    );
}

fn roster_has_camera(w: &World, local: bool) -> bool {
    w.resource::<TileRoster>()
        .tracks()
        .iter()
        .any(|t| t.participant.is_none() == local && t.kind == TrackKind::Camera)
}

#[test]
fn the_tile_roster_follows_the_call_and_empties_on_leave() {
    let mut app = app();
    assert!(app.world().resource::<TileRoster>().tracks().is_empty());
    join(&mut app);
    let tiled = run_until(&mut app, |w| {
        roster_has_camera(w, true) && roster_has_camera(w, false)
    });
    assert!(
        tiled,
        "no local and remote camera tiles: {:?}",
        app.world().resource::<TileRoster>().tracks()
    );
    assert!(
        app.world()
            .resource::<TileRoster>()
            .tracks()
            .iter()
            .all(|t| matches!(t.kind, TrackKind::Camera | TrackKind::Screen)),
        "only video tracks get tiles"
    );

    // A new snapshot with the same tracks must not mark the roster changed.
    let before = app.world().resource_ref::<TileRoster>().last_changed();
    app.world_mut()
        .write_message(CallControlRequest::SetMuted(true));
    assert!(
        run_until(&mut app, |w| !w
            .resource::<ControlsStatus>()
            .microphone_live),
        "the mute never reached the controls status"
    );
    assert_eq!(
        app.world().resource_ref::<TileRoster>().last_changed(),
        before,
        "an unchanged track set must not touch the roster"
    );

    app.world_mut().write_message(CallControlRequest::Leave);
    assert!(
        run_until(&mut app, |w| w.resource::<TileRoster>().tracks().is_empty()),
        "roster kept tracks after leaving: {:?}",
        app.world().resource::<TileRoster>().tracks()
    );
}
