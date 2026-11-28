//! Who is speaking reaches the app: the media's active speakers land in the [`Speaking`]
//! resource while connected, follow changes, and clear when the call ends.
#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::unwrap_used
)]

use std::time::{Duration, Instant};

use bevy::prelude::*;
use elementium_app::call::controls::CallControlRequest;
use elementium_app::call::members::Speaking;
use elementium_app::call::owner::CallOwnerPlugin;
use elementium_app::call::owner::fake::FakeCallHarness;
use elementium_app::call::state::CallState;
use elementium_app::call::{CallJoinRequested, CallStatus};
use elementium_app::runtime::RuntimePlugin;
use elementium_platform::call_media::ParticipantId;

const ROOM: &str = "!call:example.test";

fn peer() -> ParticipantId {
    ParticipantId {
        user_id: "@peer:example.test".to_owned(),
        device_id: "PEERDEVICE".to_owned(),
    }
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

fn speaking(world: &World) -> &Speaking {
    world.resource::<Speaking>()
}

#[test]
fn speakers_reach_the_app_follow_changes_and_clear_on_leave() {
    let harness = FakeCallHarness::new(vec![peer()]);
    let mut app = connected(&harness);
    assert_eq!(speaking(app.world()), &Speaking::default());

    harness.set_speakers(vec![peer()]);
    assert!(
        run_until(&mut app, |w| speaking(w)
            .user_is_speaking("@peer:example.test")),
        "the peer never showed as speaking"
    );

    harness.set_speakers(vec![harness.own()]);
    assert!(
        run_until(&mut app, |w| {
            let now = speaking(w);
            now.user_is_speaking(&harness.own().user_id)
                && !now.user_is_speaking("@peer:example.test")
        }),
        "speaking did not move to this device: {:?}",
        speaking(app.world())
    );

    app.world_mut().write_message(CallControlRequest::Leave);
    assert!(
        run_until(&mut app, |w| speaking(w).participants().is_empty()),
        "speakers stayed after leaving: {:?}",
        speaking(app.world())
    );
}
