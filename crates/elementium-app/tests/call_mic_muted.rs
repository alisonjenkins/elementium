//! Whoever mutes their microphone shows as muted, and unmuting clears it: another person as
//! the media reports them, this device from its own mute control.
#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::unwrap_used
)]

use std::time::{Duration, Instant};

use bevy::prelude::*;
use elementium_app::call::controls::CallControlRequest;
use elementium_app::call::members::CallMembers;
use elementium_app::call::mic_muted::MicMuted;
use elementium_app::call::owner::CallOwnerPlugin;
use elementium_app::call::owner::fake::FakeCallHarness;
use elementium_app::call::state::CallState;
use elementium_app::call::{CallJoinRequested, CallStatus};
use elementium_app::runtime::RuntimePlugin;
use elementium_platform::call_media::ParticipantId;

const ROOM: &str = "!call:example.test";

fn peer(user: &str) -> ParticipantId {
    ParticipantId {
        user_id: user.to_owned(),
        device_id: "PEER".to_owned(),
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

fn muted(w: &World, user: &str) -> bool {
    w.resource::<MicMuted>().user_is_muted(user)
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
fn someone_who_mutes_shows_muted_until_they_unmute() {
    let harness = FakeCallHarness::new(Vec::new());
    let mut app = connected(&harness);
    let (alex, sam) = (peer("@alex:example.test"), peer("@sam:example.test"));

    harness.set_participants(vec![alex.clone(), sam.clone()]);
    assert!(run_until(&mut app, |w| {
        w.resource::<CallMembers>().others.len() == 2
    }));
    assert!(!muted(app.world(), &alex.user_id));
    assert!(!muted(app.world(), &sam.user_id));

    harness.set_microphones_off(vec![sam.clone()]);
    assert!(
        run_until(&mut app, |w| muted(w, &sam.user_id)),
        "sam muted and never showed as muted"
    );
    assert!(!muted(app.world(), &alex.user_id), "only sam muted");

    harness.set_microphones_off(Vec::new());
    assert!(
        run_until(&mut app, |w| !muted(w, &sam.user_id)),
        "sam unmuted and still showed as muted"
    );
}

#[test]
fn this_device_shows_muted_from_its_own_mute_control() {
    let harness = FakeCallHarness::new(Vec::new());
    let mut app = connected(&harness);
    let own = harness.own().user_id;
    assert!(
        !muted(app.world(), &own),
        "the call joins with the microphone on"
    );

    app.world_mut()
        .write_message(CallControlRequest::SetMuted(true));
    assert!(run_until(&mut app, |w| muted(w, &own)));

    app.world_mut()
        .write_message(CallControlRequest::SetMuted(false));
    assert!(run_until(&mut app, |w| !muted(w, &own)));
}
