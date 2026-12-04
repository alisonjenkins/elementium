//! A call whose media transport loses the SFU reconnects in the running owner, over the fakes:
//! the machine goes `Reconnecting`, the media session is rebuilt with our tracks and every frame
//! key, and the call is `Connected` again; when every attempt fails the call is `Failed`.
#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::unwrap_used
)]

use std::time::{Duration, Instant};

use bevy::prelude::*;
use elementium_app::call::controls::CallControlRequest;
use elementium_app::call::owner::CallOwnerPlugin;
use elementium_app::call::owner::fake::FakeCallHarness;
use elementium_app::call::state::{CallError, CallState};
use elementium_app::call::{CallJoinRequested, CallStatus};
use elementium_app::runtime::RuntimePlugin;
use elementium_matrixrtc::keys::{CallKey, EVENT_TYPE, Recipient, key_content};
use elementium_matrixrtc::to_device::ReceivedToDevice;
use elementium_platform::call_media::{ParticipantId, TrackKind};

const ROOM: &str = "!call:example.test";

fn peer() -> ParticipantId {
    ParticipantId {
        user_id: "@peer:example.test".to_owned(),
        device_id: "PEERDEVICE".to_owned(),
    }
}

fn app(harness: &FakeCallHarness) -> App {
    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        RuntimePlugin,
        CallOwnerPlugin::new(harness.clone()),
    ));
    app.update();
    app
}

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

fn state(world: &World) -> CallState {
    world.resource::<CallStatus>().state.clone()
}

/// A call that is connected, has both our tracks published and has the peer's key installed.
fn connected_call(harness: &FakeCallHarness) -> App {
    let mut app = app(harness);
    app.world_mut().write_message(CallJoinRequested {
        room_id: ROOM.to_owned(),
    });
    assert!(run_until(&mut app, |w| state(w) == CallState::Connected));
    assert!(run_until(&mut app, |w| {
        w.resource::<CallStatus>().participants == 1
    }));
    let sender = peer();
    let content = key_content(
        ROOM,
        &Recipient::new(&sender.user_id, &sender.device_id),
        3,
        &CallKey::from_bytes(vec![0x42; 16]),
    );
    assert!(harness.deliver(ReceivedToDevice {
        event_type: EVENT_TYPE.to_owned(),
        user_id: sender.user_id,
        device_id: sender.device_id,
        content,
    }));
    assert!(run_until(&mut app, |_| harness.frame_keys().len() == 2));
    app
}

#[test]
fn a_lost_transport_reconnects_with_tracks_republished_and_keys_reinstalled() {
    let harness = FakeCallHarness::new(vec![peer()]);
    let mut app = connected_call(&harness);
    assert_eq!(harness.connects(), 1);
    let before = harness.frame_keys();
    let published_before = harness.published().len();

    harness.drop_transport();

    assert!(
        run_until(&mut app, |w| harness.connects() == 2
            && state(w) == CallState::Connected),
        "the call should be connected again on a second media session"
    );
    let published = harness.published();
    assert_eq!(published.len(), published_before * 2);
    assert_eq!(
        published[published_before..],
        published[..published_before],
        "the same tracks go out again"
    );
    assert!(published.contains(&TrackKind::Camera));
    let after = harness.frame_keys();
    assert_eq!(
        after.len(),
        before.len() * 2,
        "every key is installed again"
    );
    for key in &before {
        assert!(
            after[before.len()..].contains(key),
            "a key was not reinstalled"
        );
    }
    assert!(
        run_until(&mut app, |w| w.resource::<CallStatus>().participants == 1),
        "the remote tracks are subscribed again"
    );
}

#[test]
fn a_reconnect_that_fails_is_retried_after_a_back_off() {
    let harness = FakeCallHarness::new(vec![peer()]);
    let mut app = connected_call(&harness);

    harness.refuse_connects(2);
    harness.drop_transport();

    assert!(run_until(&mut app, |w| matches!(
        state(w),
        CallState::Reconnecting { .. }
    )));
    assert!(
        run_until(&mut app, |w| harness.connects() == 2
            && state(w) == CallState::Connected),
        "the third attempt connects"
    );
}

#[test]
fn tracks_survive_a_failed_attempt_and_go_out_on_the_attempt_that_connects() {
    let harness = FakeCallHarness::new(vec![peer()]);
    let mut app = connected_call(&harness);
    let published_before = harness.published().len();

    harness.refuse_connects(1);
    harness.drop_transport();

    assert!(
        run_until(&mut app, |w| harness.connects() == 2
            && state(w) == CallState::Connected),
        "the second attempt connects"
    );
    assert_eq!(
        harness.published().len(),
        published_before * 2,
        "the retry publishes what the first attempt had to give up"
    );
}

#[test]
fn a_call_whose_attempts_all_fail_ends_failed() {
    let harness = FakeCallHarness::new(vec![peer()]);
    let mut app = connected_call(&harness);

    harness.refuse_connects(100);
    harness.drop_transport();

    assert!(run_until(&mut app, |w| matches!(
        state(w),
        CallState::Failed(CallError::ReconnectGaveUp { attempts: 3 })
    )));
}

#[test]
fn a_network_change_reconnects_a_connected_call_at_once() {
    // After a Wi-Fi or VPN switch the transport looks alive but carries nothing; the call
    // does not wait for it to notice.
    let harness = FakeCallHarness::new(vec![peer()]);
    let mut app = connected_call(&harness);
    let published_before = harness.published().len();

    app.world_mut()
        .write_message(CallControlRequest::NetworkChanged);

    assert!(
        run_until(&mut app, |w| harness.connects() == 2
            && state(w) == CallState::Connected),
        "the call should be on a second media session"
    );
    assert_eq!(harness.published().len(), published_before * 2);
}

#[test]
fn a_call_that_gave_up_reconnects_when_the_network_comes_back() {
    let harness = FakeCallHarness::new(vec![peer()]);
    let mut app = connected_call(&harness);

    harness.refuse_connects(3);
    harness.drop_transport();
    assert!(run_until(&mut app, |w| matches!(
        state(w),
        CallState::Failed(CallError::ReconnectGaveUp { attempts: 3 })
    )));

    app.world_mut()
        .write_message(CallControlRequest::NetworkChanged);

    assert!(
        run_until(&mut app, |w| harness.connects() == 2
            && state(w) == CallState::Connected),
        "the network coming back should bring the call back"
    );
}

/// An SFU that restarts, or a network blip, can bring Photon back before a peer is on the SFU
/// again. Their resubscribe is refused then; once they are back they must get their tiles
/// again, not stay heard (their membership and keys are unchanged) but unseen.
#[test]
fn a_peer_not_back_on_the_sfu_when_the_call_reconnects_is_subscribed_once_they_are() {
    let harness = FakeCallHarness::new(vec![peer()]);
    let mut app = connected_call(&harness);
    let attempts = || {
        harness
            .subscribed()
            .iter()
            .filter(|(who, _)| *who == peer())
            .count()
    };
    let before = attempts();

    harness.restart_sfu_without(vec![peer()]);
    assert!(
        run_until(&mut app, |w| harness.connects() == 2
            && state(w) == CallState::Connected
            && attempts() > before),
        "the call reconnects and tries the peer's tracks again"
    );
    assert!(run_until(&mut app, |w| {
        w.resource::<CallStatus>().participants == 0
    }));

    harness.set_off_sfu(Vec::new());
    assert!(
        run_until(&mut app, |w| w.resource::<CallStatus>().participants == 1),
        "the peer back on the SFU has no tracks; subscribe attempts: {:?}",
        harness.subscribed()
    );
}
