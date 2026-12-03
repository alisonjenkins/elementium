//! The call key exchange in the running owner, over the fakes: our key is set on join and sent to
//! the people in the call, a joiner gets it, a leaver triggers a rotation, and a key a peer sends
//! reaches the media session.
#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::unwrap_used
)]

use std::time::{Duration, Instant};

use bevy::prelude::*;
use elementium_app::call::CallJoinRequested;
use elementium_app::call::owner::CallOwnerPlugin;
use elementium_app::call::owner::fake::FakeCallHarness;
use elementium_app::runtime::RuntimePlugin;
use elementium_matrixrtc::keys::{CallKey, EVENT_TYPE, Recipient, key_content};
use elementium_matrixrtc::to_device::ReceivedToDevice;
use elementium_platform::call_media::ParticipantId;

const ROOM: &str = "!call:example.test";

fn peer(user: &str, device: &str) -> ParticipantId {
    ParticipantId {
        user_id: format!("@{user}:example.test"),
        device_id: device.to_owned(),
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

fn run_until(app: &mut App, done: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        app.update();
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    false
}

fn join(app: &mut App) {
    app.world_mut().write_message(CallJoinRequested {
        room_id: ROOM.to_owned(),
    });
}

/// The key bytes a to-device message carries, from its wire content.
fn key_in(content: &serde_json::Value) -> Vec<u8> {
    let text = content["media_key"]["key"].as_str().expect("a key");
    CallKey::from_base64(text)
        .expect("valid key")
        .expose_bytes()
        .to_vec()
}

fn index_in(content: &serde_json::Value) -> u64 {
    content["media_key"]["index"].as_u64().expect("an index")
}

#[test]
fn our_key_is_set_on_the_media_session_when_the_call_connects() {
    let harness = FakeCallHarness::new(vec![]);
    let mut app = app(&harness);
    join(&mut app);

    assert!(run_until(&mut app, || !harness.frame_keys().is_empty()));

    let keys = harness.frame_keys();
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0].participant, harness.own());
    assert_eq!(keys[0].index, 0);
    assert_eq!(keys[0].bytes.len(), 16);
}

#[test]
fn our_key_is_sent_to_a_participant_already_in_the_call() {
    let existing = peer("peer", "PEERDEVICE");
    let harness = FakeCallHarness::new(vec![existing.clone()]);
    let mut app = app(&harness);
    join(&mut app);

    assert!(run_until(&mut app, || !harness.sent().is_empty()));

    let sent = harness.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].event_type, EVENT_TYPE);
    assert_eq!(sent[0].user_id, existing.user_id);
    assert_eq!(sent[0].device_id, existing.device_id);
    let own_key = &harness.frame_keys()[0];
    assert_eq!(key_in(&sent[0].content), own_key.bytes);
    assert_eq!(index_in(&sent[0].content), 0);
}

#[test]
fn a_joiner_gets_the_current_key_and_nobody_else_gets_it_again() {
    let first = peer("peer", "PEERDEVICE");
    let second = peer("late", "LATEDEVICE");
    let harness = FakeCallHarness::new(vec![first.clone()]);
    let mut app = app(&harness);
    join(&mut app);
    assert!(run_until(&mut app, || harness.sent().len() == 1));

    harness.set_participants(vec![first.clone(), second.clone()]);
    assert!(run_until(&mut app, || harness.sent().len() == 2));

    let sent = harness.sent();
    assert_eq!(sent[1].user_id, second.user_id);
    assert_eq!(sent[1].device_id, second.device_id);
    assert_eq!(key_in(&sent[1].content), harness.frame_keys()[0].bytes);
    assert_eq!(
        sent.iter().filter(|m| m.user_id == first.user_id).count(),
        1,
        "the first participant already had the key"
    );
}

/// A peer who reloads comes back with an empty key ring. Their leave and join can land in one
/// sync, so they never show as gone; they must still get our key again and be subscribed to
/// again, or they cannot hear us and their tiles never return.
#[test]
fn a_device_that_joins_anew_gets_the_current_key_again_and_is_subscribed_to_again() {
    let reloads = peer("peer", "PEERDEVICE");
    let stays = peer("stays", "STAYSDEVICE");
    let harness = FakeCallHarness::new(vec![reloads.clone(), stays.clone()]);
    let mut app = app(&harness);
    join(&mut app);
    assert!(run_until(&mut app, || harness.sent().len() == 2));
    let subscribes = |who: &ParticipantId| {
        harness
            .subscribed()
            .iter()
            .filter(|(participant, _)| participant == who)
            .count()
    };
    assert!(run_until(&mut app, || subscribes(&reloads) == 2));

    harness.rejoin(&reloads);
    assert!(
        run_until(&mut app, || harness.sent().len() == 3),
        "no second key message to the device that joined anew; sent: {}",
        harness.sent().len()
    );

    let sent = harness.sent();
    assert_eq!(sent[2].user_id, reloads.user_id);
    assert_eq!(sent[2].device_id, reloads.device_id);
    assert_eq!(key_in(&sent[2].content), harness.frame_keys()[0].bytes);
    assert_eq!(
        index_in(&sent[2].content),
        0,
        "a rejoin is not a leave: no rotation"
    );
    assert!(
        run_until(&mut app, || subscribes(&reloads) == 4),
        "their tracks were not subscribed to again"
    );
    assert_eq!(
        sent.iter().filter(|m| m.user_id == stays.user_id).count(),
        1,
        "the peer who stayed already had the key"
    );
    assert_eq!(
        subscribes(&stays),
        2,
        "the peer who stayed keeps their tracks"
    );
}

#[test]
fn a_leave_rotates_the_key_to_those_who_remain_and_switches_after_the_delay() {
    let stays = peer("peer", "PEERDEVICE");
    let leaves = peer("gone", "GONEDEVICE");
    let harness = FakeCallHarness::new(vec![stays.clone(), leaves]);
    let mut app = app(&harness);
    join(&mut app);
    assert!(run_until(&mut app, || harness.sent().len() == 2));
    let first_key = harness.frame_keys()[0].bytes.clone();

    harness.set_participants(vec![stays.clone()]);
    assert!(run_until(&mut app, || harness.sent().len() == 3));

    let sent = harness.sent();
    assert_eq!(sent[2].user_id, stays.user_id);
    assert_eq!(index_in(&sent[2].content), 1);
    assert_ne!(key_in(&sent[2].content), first_key);
    assert!(
        harness.frame_keys().iter().all(|k| k.index == 0),
        "the new key is not used before its delay"
    );

    assert!(run_until(&mut app, || harness.frame_keys().len() == 2));
    let switched = &harness.frame_keys()[1];
    assert_eq!(switched.participant, harness.own());
    assert_eq!(switched.index, 1);
    assert_eq!(switched.bytes, key_in(&sent[2].content));
}

#[test]
fn a_key_a_peer_sends_reaches_the_media_session() {
    let sender = peer("peer", "PEERDEVICE");
    let harness = FakeCallHarness::new(vec![sender.clone()]);
    let mut app = app(&harness);
    join(&mut app);
    // The first key is ours; wait for it before injecting.
    assert!(run_until(&mut app, || !harness.frame_keys().is_empty()));

    let theirs = CallKey::from_bytes(vec![0x42; 16]);
    let content = key_content(
        ROOM,
        &Recipient::new(&sender.user_id, &sender.device_id),
        3,
        &theirs,
    );
    assert!(harness.deliver(ReceivedToDevice {
        event_type: EVENT_TYPE.to_owned(),
        user_id: sender.user_id.clone(),
        device_id: sender.device_id.clone(),
        content,
    }));

    assert!(run_until(&mut app, || harness.frame_keys().len() == 2));
    let got = &harness.frame_keys()[1];
    assert_eq!(got.participant, sender);
    assert_eq!(got.index, 3);
    assert_eq!(got.bytes, vec![0x42; 16]);
}

#[test]
fn a_key_claimed_for_another_device_is_refused() {
    let sender = peer("peer", "PEERDEVICE");
    let harness = FakeCallHarness::new(vec![sender.clone()]);
    let mut app = app(&harness);
    join(&mut app);
    assert!(run_until(&mut app, || !harness.frame_keys().is_empty()));

    let content = key_content(
        ROOM,
        &Recipient::new("@other:example.test", "OTHERDEVICE"),
        3,
        &CallKey::from_bytes(vec![0x42; 16]),
    );
    assert!(harness.deliver(ReceivedToDevice {
        event_type: EVENT_TYPE.to_owned(),
        user_id: sender.user_id,
        device_id: sender.device_id,
        content,
    }));

    // Let the owner see it; a refused key never reaches the session.
    let _ = run_until(&mut app, || harness.frame_keys().len() > 1);
    assert_eq!(harness.frame_keys().len(), 1);
}
