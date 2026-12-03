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

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bevy::prelude::*;
use elementium_app::call::CallJoinRequested;
use elementium_app::call::keys::{KeyClock, KeyExchange, KeyState};
use elementium_app::call::owner::CallOwnerPlugin;
use elementium_app::call::owner::fake::FakeCallHarness;
use elementium_app::runtime::RuntimePlugin;
use elementium_matrixrtc::keys::{
    CallKey, CallKeyRing, EVENT_TYPE, KeySource, OsKeySource, Recipient, key_content,
};
use elementium_matrixrtc::to_device::{
    ReceivedToDevice, ToDeviceError, ToDeviceMessage, ToDevicePort,
};
use elementium_platform::BoxFuture;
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

/// A clock a test moves by hand; its sleeps return at once.
#[derive(Default)]
struct ManualClock(AtomicU64);

impl KeyClock for ManualClock {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }

    fn sleep(&self, _ms: u64) -> BoxFuture<'static, ()> {
        Box::pin(std::future::ready(()))
    }
}

/// Records what the exchange sends.
#[derive(Clone, Default)]
struct Recorder(Arc<Mutex<Vec<ToDeviceMessage>>>);

impl Recorder {
    /// The key indices sent to `device`, in order.
    fn indices_to(&self, device: &str) -> Vec<u64> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter(|message| message.device_id == device)
            .map(|message| index_in(&message.content))
            .collect()
    }
}

impl ToDevicePort for Recorder {
    async fn send(&self, message: ToDeviceMessage) -> Result<(), ToDeviceError> {
        self.0.lock().unwrap().push(message);
        Ok(())
    }
}

const SWITCH_DELAY_MS: u64 = 5_000;

/// The key exchange alone, on a clock the test moves, sending through `port`.
fn exchange<T: ToDevicePort>(port: T, clock: &Arc<ManualClock>) -> KeyState<T> {
    let own = peer("me", "OWNDEVICE");
    let source: Box<dyn KeySource> = Box::new(OsKeySource);
    let ring = CallKeyRing::new(ROOM, &own.user_id, &own.device_id, source, SWITCH_DELAY_MS);
    let (_feed, incoming) = futures_channel::mpsc::unbounded();
    let clock: Arc<dyn KeyClock> = clock.clone();
    KeyExchange {
        port,
        incoming,
        ring,
        own,
        clock,
        hold: None,
    }
    .split()
    .1
}

fn block_on<F: Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("a runtime")
        .block_on(future)
}

#[test]
fn a_joiner_before_the_switch_gets_the_rotated_key_as_well_as_the_current_one() {
    let stays = peer("peer", "PEERDEVICE");
    let leaves = peer("gone", "GONEDEVICE");
    let rejoins = peer("gone", "BACKDEVICE");
    let clock = Arc::new(ManualClock::default());
    let port = Recorder::default();
    let mut keys = exchange(port.clone(), &clock);
    let everyone = [stays.clone(), leaves];
    let rest = [stays.clone()];

    block_on(async {
        keys.participants_changed(&[], &everyone).await;
        // The leave rotates to key 1, used from `SWITCH_DELAY_MS` on.
        keys.participants_changed(&everyone, &rest).await;
        clock.0.store(1_000, Ordering::SeqCst);
        keys.participants_changed(&rest, &[stays.clone(), rejoins.clone()])
            .await;
    });

    assert_eq!(
        port.indices_to(&rejoins.device_id),
        [0, 1],
        "the joiner needs the key in use and the one the call switches to"
    );
    assert_eq!(
        port.indices_to(&stays.device_id),
        [0, 1],
        "nobody else is sent a key again"
    );
}

#[test]
fn a_leave_and_a_join_seen_together_send_the_joiner_each_key_once() {
    let stays = peer("peer", "PEERDEVICE");
    let leaves = peer("gone", "GONEDEVICE");
    let joins = peer("late", "LATEDEVICE");
    let clock = Arc::new(ManualClock::default());
    let port = Recorder::default();
    let mut keys = exchange(port.clone(), &clock);
    let before = [stays.clone(), leaves];

    block_on(async {
        keys.participants_changed(&[], &before).await;
        keys.participants_changed(&before, &[stays, joins.clone()])
            .await;
    });

    let mut to_joiner = port.indices_to(&joins.device_id);
    to_joiner.sort_unstable();
    assert_eq!(to_joiner, [0, 1]);
}

/// Refuses every send to one device and records the rest.
#[derive(Clone)]
struct Unreachable {
    device: String,
    delivered: Recorder,
}

impl ToDevicePort for Unreachable {
    async fn send(&self, message: ToDeviceMessage) -> Result<(), ToDeviceError> {
        if message.device_id == self.device {
            return Err(ToDeviceError {
                reason: "device unknown".to_owned(),
            });
        }
        self.delivered.send(message).await
    }
}

#[test]
fn a_key_send_that_fails_is_sent_again_on_a_later_tick() {
    let existing = peer("peer", "PEERDEVICE");
    let harness = FakeCallHarness::new(vec![existing.clone()]);
    harness.refuse_sends(1);
    let mut app = app(&harness);
    join(&mut app);

    // The first send fails. Nothing but the owner's own tick can send it again.
    assert!(
        run_until(&mut app, || !harness.sent().is_empty()),
        "the key never reached the peer after its first send failed"
    );

    let sent = harness.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].user_id, existing.user_id);
    assert_eq!(sent[0].device_id, existing.device_id);
    assert_eq!(index_in(&sent[0].content), 0);
    assert_eq!(key_in(&sent[0].content), harness.frame_keys()[0].bytes);
}

#[test]
fn a_failed_key_send_sets_the_retry_timer_and_a_leave_clears_it() {
    let unreachable = peer("fresh", "FRESHDEVICE");
    let clock = Arc::new(ManualClock::default());
    let port = Unreachable {
        device: unreachable.device_id.clone(),
        delivered: Recorder::default(),
    };
    let mut keys = exchange(port.clone(), &clock);
    assert_eq!(keys.timer_wait(), None, "an idle call sets no key timer");

    block_on(keys.participants_changed(&[], std::slice::from_ref(&unreachable)));

    assert_eq!(
        keys.timer_wait(),
        Some(Duration::from_secs(1)),
        "the failed send is due again after its back-off"
    );

    // They leave with nobody else in the call. The rotation that follows has no one to go to,
    // so only its switch is left on the timer: the retry went with the leaver.
    block_on(keys.participants_changed(std::slice::from_ref(&unreachable), &[]));
    clock.0.store(2_000, Ordering::SeqCst);
    block_on(keys.retry_unsent());

    assert_eq!(
        keys.timer_wait(),
        Some(Duration::from_millis(SWITCH_DELAY_MS - 2_000))
    );
    assert!(port.delivered.0.lock().unwrap().is_empty());
}

/// A homeserver that takes the request and never answers.
struct Hung;

impl ToDevicePort for Hung {
    async fn send(&self, _message: ToDeviceMessage) -> Result<(), ToDeviceError> {
        std::future::pending().await
    }
}

#[test]
fn a_key_send_that_never_returns_does_not_hold_up_the_subscribe() {
    let existing = peer("peer", "PEERDEVICE");
    let harness = FakeCallHarness::new(vec![existing.clone()]);
    harness.hang_sends();
    let mut app = app(&harness);
    join(&mut app);

    assert!(
        run_until(&mut app, || !harness.subscribed().is_empty()),
        "the peer's tracks were never subscribed while the key send hung"
    );

    assert!(
        harness
            .subscribed()
            .iter()
            .all(|(participant, _)| *participant == existing)
    );
    assert!(harness.sent().is_empty(), "the send is still out");
}

#[test]
fn a_key_send_that_never_returns_is_given_up_and_kept_for_a_retry() {
    let joiner = peer("peer", "PEERDEVICE");
    // This clock's sleeps return at once, so the send's time limit has always just passed.
    let clock = Arc::new(ManualClock::default());
    let mut keys = exchange(Hung, &clock);

    let finished = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("a runtime")
        .block_on(async {
            tokio::time::timeout(
                Duration::from_secs(2),
                keys.participants_changed(&[], std::slice::from_ref(&joiner)),
            )
            .await
            .is_ok()
        });

    assert!(finished, "a hung send stalled the key exchange");
    assert_eq!(
        keys.timer_wait(),
        Some(Duration::from_secs(1)),
        "the send that was given up is retried like a failed one"
    );
}
