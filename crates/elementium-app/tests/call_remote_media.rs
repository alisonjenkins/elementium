//! Remote playback reaches the media: a share is offered but not watched until chosen,
//! watching subscribes to it and lets its audio play, a share that ends is forgotten, and a
//! person's volume reaches the media as a gain.
#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::unwrap_used
)]

use std::time::{Duration, Instant};

use bevy::prelude::*;
use elementium_app::call::controls::CallControlRequest;
use elementium_app::call::owner::CallOwnerPlugin;
use elementium_app::call::owner::fake::FakeCallHarness;
use elementium_app::call::remote::RemoteMedia;
use elementium_app::call::state::CallState;
use elementium_app::call::{CallJoinRequested, CallStatus};
use elementium_app::runtime::RuntimePlugin;
use elementium_platform::call_media::{ParticipantId, TrackKind};
use elementium_platform::fake::PlaybackChange;

const ROOM: &str = "!call:example.test";
const PEER: &str = "@peer:example.test";

fn peer() -> ParticipantId {
    ParticipantId {
        user_id: PEER.to_owned(),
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

fn remote(world: &World) -> &RemoteMedia {
    world.resource::<RemoteMedia>()
}

fn screen_subscribes(harness: &FakeCallHarness) -> usize {
    harness
        .subscribed()
        .iter()
        .filter(|(who, track)| *who == peer() && *track == TrackKind::Screen)
        .count()
}

#[test]
fn a_share_is_offered_and_only_watched_once_chosen() {
    let harness = FakeCallHarness::new(vec![peer()]);
    let mut app = connected(&harness);

    harness.set_sharers(vec![peer()]);
    assert!(
        run_until(&mut app, |w| remote(w).is_sharing(PEER)),
        "the peer's share was never offered"
    );
    assert!(!remote(app.world()).is_watching(PEER));
    assert_eq!(screen_subscribes(&harness), 0, "subscribed before watching");

    app.world_mut()
        .write_message(CallControlRequest::WatchShare {
            user_id: PEER.to_owned(),
            watched: true,
        });
    assert!(
        run_until(&mut app, |w| remote(w).is_watching(PEER)),
        "watching never took"
    );
    assert_eq!(screen_subscribes(&harness), 1);
    assert!(
        harness
            .playback_changes()
            .contains(&PlaybackChange::ShareAudioHeard {
                user_id: PEER.to_owned(),
                heard: true,
            })
    );

    harness.set_sharers(Vec::new());
    assert!(
        run_until(&mut app, |w| {
            let now = remote(w);
            !now.is_sharing(PEER) && !now.is_watching(PEER)
        }),
        "an ended share stayed watched: {:?}",
        remote(app.world())
    );

    harness.set_sharers(vec![peer()]);
    assert!(run_until(&mut app, |w| remote(w).is_sharing(PEER)));
    assert!(
        !remote(app.world()).is_watching(PEER),
        "a new share was watched without being chosen"
    );
}

#[test]
fn a_volume_reaches_the_media_as_a_gain() {
    let harness = FakeCallHarness::new(vec![peer()]);
    let mut app = connected(&harness);

    app.world_mut()
        .write_message(CallControlRequest::SetVolume {
            user_id: PEER.to_owned(),
            percent: 150,
        });
    assert!(
        run_until(&mut app, |w| remote(w).volume(PEER) == 150),
        "the volume never showed: {:?}",
        remote(app.world())
    );
    assert!(
        harness
            .playback_changes()
            .contains(&PlaybackChange::Volume {
                user_id: PEER.to_owned(),
                gain: 1.5,
            })
    );
}

#[test]
fn a_share_volume_reaches_the_media_apart_from_the_voice() {
    let harness = FakeCallHarness::new(vec![peer()]);
    let mut app = connected(&harness);

    app.world_mut()
        .write_message(CallControlRequest::SetShareVolume {
            user_id: PEER.to_owned(),
            percent: 50,
        });
    assert!(
        run_until(&mut app, |w| remote(w).share_volume(PEER) == 50),
        "the share volume never showed: {:?}",
        remote(app.world())
    );
    assert_eq!(remote(app.world()).volume(PEER), 100);
    let changes = harness.playback_changes();
    assert!(changes.contains(&PlaybackChange::ShareVolume {
        user_id: PEER.to_owned(),
        gain: 0.5,
    }));
    assert!(
        !changes
            .iter()
            .any(|change| matches!(change, PlaybackChange::Volume { .. })),
        "the voice volume changed too: {changes:?}"
    );
}
