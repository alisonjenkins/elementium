//! Call key distribution (T096): who gets which key and when, against the 0c capture.
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::cast_possible_truncation
)]

mod common;

use std::cell::RefCell;
use std::fmt::Write as _;
use std::io;
use std::sync::Once;
use std::sync::atomic::{AtomicUsize, Ordering};

use common::{FakeToDevice, entry};
use elementium_matrixrtc::keys::{
    CallKey, CallKeyRing, DEFAULT_KEY_SWITCH_DELAY_MS, EVENT_TYPE, KeyError, KeySource,
    RETRY_BASE_DELAY_MS, RETRY_MAX_DELAY_MS, Recipient, retry_delay_ms,
};
use elementium_matrixrtc::to_device::{ToDeviceError, ToDeviceMessage, ToDevicePort};
use serde_json::{Value, json};
use tracing::Level;

const ROOM: &str = "!<blob>";
const DELAY: u64 = 5_000;

/// Deterministic keys that are easy to spot: key `n` is sixteen bytes derived from `n`.
struct Counter(u8);

fn key_bytes(n: u8) -> Vec<u8> {
    (0..16_u8)
        .map(|i| {
            n.wrapping_mul(37)
                .wrapping_add(i.wrapping_mul(11))
                .wrapping_add(5)
        })
        .collect()
}

impl KeySource for Counter {
    fn generate(&mut self) -> CallKey {
        let key = CallKey::from_bytes(key_bytes(self.0));
        self.0 = self.0.wrapping_add(1);
        key
    }
}

fn a() -> Recipient {
    Recipient::new("@tester1:localhost", "RNSPSRXKRQ")
}

fn b() -> Recipient {
    Recipient::new("@tester2:localhost", "EUMKNKETTM")
}

fn carol() -> Recipient {
    Recipient::new("@carol:localhost", "CAROLDEV")
}

fn dave() -> Recipient {
    Recipient::new("@dave:localhost", "DAVEDEV")
}

fn ring_for_a() -> CallKeyRing<Counter> {
    CallKeyRing::new(ROOM, &a().user_id, &a().device_id, Counter(0), DELAY)
}

fn b64(bytes: &[u8]) -> String {
    CallKey::from_bytes(bytes.to_vec())
        .expose_base64()
        .to_string()
}

fn key_of(message: &ToDeviceMessage) -> String {
    message.content["media_key"]["key"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[tokio::test]
async fn joiner_gets_the_current_key_and_nobody_else_does() {
    let mut ring = ring_for_a();
    let port = FakeToDevice::new(&[]);

    let report = ring.send_current_to_joiner(&port, &b(), 0).await;

    let sent = port.recorded();
    assert_eq!(sent.len(), 1, "one message, to the joiner only");
    assert_eq!(sent[0].event_type, EVENT_TYPE);
    assert_eq!(
        (sent[0].user_id.as_str(), sent[0].device_id.as_str()),
        ("@tester2:localhost", "EUMKNKETTM")
    );
    assert_eq!(key_of(&sent[0]), b64(&key_bytes(0)));
    assert_eq!(
        (report.index, report.sent, report.failed),
        (0, 1, 0),
        "report counts"
    );
    // The current key is unchanged by a join.
    assert_eq!(ring.current_index(), 0);
    assert_eq!(ring.pending_index(), None);
}

#[tokio::test]
async fn sent_content_matches_the_captured_shape_field_for_field() {
    // A[87]: A sent its key at index 1 to B only. Reach index 1 by one leave and its switch.
    let mut ring = ring_for_a();
    ring.rotate(0);
    assert_eq!(ring.poll_switch(DELAY), Some(1));
    let port = FakeToDevice::new(&[]);

    ring.send_current_to_joiner(&port, &b(), 0).await;

    let mut captured =
        entry("a", 87)["data"]["messages"]["@tester2:localhost"]["EUMKNKETTM"].clone();
    assert!(captured.is_object(), "fixture A[87] holds the message");
    // The fixture redacts key material; put ours in the same two places.
    let ours = key_of(&port.recorded()[0]);
    captured["media_key"]["key"] = json!(ours);
    captured["keys"]["key"] = json!(ours);
    assert_eq!(port.recorded()[0].content, captured);
}

#[tokio::test]
async fn leave_sends_a_new_key_to_the_rest_and_switches_after_the_delay() {
    let mut ring = ring_for_a();
    let port = FakeToDevice::new(&[]);
    let remaining = [b(), carol()];

    // `dave` left; he is not in `remaining`.
    let report = ring.rotate_and_send(&port, &remaining, 1_000).await;

    assert_eq!((report.index, report.sent, report.failed), (1, 2, 0));
    let sent = port.recorded();
    let to: Vec<&str> = sent.iter().map(|m| m.device_id.as_str()).collect();
    assert_eq!(to, ["EUMKNKETTM", "CAROLDEV"]);
    assert!(sent.iter().all(|m| key_of(m) == b64(&key_bytes(1))));
    assert!(sent.iter().all(|m| m.content["media_key"]["index"] == 1));

    // Still encrypting with the old key until the delay passes.
    assert_eq!(ring.current_index(), 0);
    assert_eq!(ring.pending_index(), Some(1));
    assert_eq!(ring.poll_switch(1_000 + DELAY - 1), None);
    assert_eq!(ring.current_index(), 0);
    assert_eq!(
        ring.current_key().unwrap().expose_bytes(),
        key_bytes(0).as_slice()
    );

    assert_eq!(ring.poll_switch(1_000 + DELAY), Some(1));
    assert_eq!(ring.current_index(), 1);
    assert_eq!(
        ring.current_key().unwrap().expose_bytes(),
        key_bytes(1).as_slice()
    );
    assert_eq!(ring.pending_index(), None);
    assert_eq!(
        ring.poll_switch(1_000 + DELAY + 1),
        None,
        "switch fires once"
    );
}

#[tokio::test]
async fn the_default_delay_is_the_documented_one() {
    let mut ring = CallKeyRing::new(
        ROOM,
        &a().user_id,
        &a().device_id,
        Counter(0),
        DEFAULT_KEY_SWITCH_DELAY_MS,
    );
    ring.rotate(10);
    assert_eq!(DEFAULT_KEY_SWITCH_DELAY_MS, 5_000);
    assert_eq!(ring.poll_switch(10 + 4_999), None);
    assert_eq!(ring.poll_switch(10 + 5_000), Some(1));
}

#[tokio::test]
async fn a_second_leave_before_the_switch_makes_another_key_and_restarts_the_delay() {
    let mut ring = ring_for_a();
    let port = FakeToDevice::new(&[]);

    ring.rotate_and_send(&port, &[b(), carol()], 0).await;
    let second = ring.rotate_and_send(&port, &[b()], 3_000).await;

    assert_eq!(second.index, 2);
    assert_ne!(
        port.recorded()[0].content["media_key"]["key"],
        port.recorded()[2].content["media_key"]["key"],
        "the leaver of the second round must not hold the new key"
    );
    assert_eq!(
        ring.poll_switch(DELAY),
        None,
        "restarted from the second leave"
    );
    assert_eq!(ring.poll_switch(3_000 + DELAY), Some(2));
    assert_eq!(ring.current_index(), 2);
}

#[tokio::test]
async fn a_joiner_during_a_pending_rotation_gets_the_pending_key_too() {
    let mut ring = ring_for_a();
    let port = FakeToDevice::new(&[]);
    // `dave` left at t=0: key 1 goes to `b` and is used from t=DELAY on.
    ring.rotate_and_send(&port, &[b()], 0).await;

    // `carol` joins before the switch. She needs key 0 for now and key 1 for after it.
    ring.send_current_to_joiner(&port, &carol(), 0).await;
    let report = ring.send_pending_to_joiner(&port, &carol(), 0).await;

    assert_eq!(
        report.map(|r| (r.index, r.sent, r.failed)),
        Some((1, 1, 0))
    );
    let sent = port.recorded();
    let to_carol: Vec<(u64, String)> = sent
        .iter()
        .filter(|m| m.device_id == "CAROLDEV")
        .map(|m| (m.content["media_key"]["index"].as_u64().unwrap(), key_of(m)))
        .collect();
    assert_eq!(
        to_carol,
        [(0, b64(&key_bytes(0))), (1, b64(&key_bytes(1)))],
        "the joiner holds the key in use and the one about to be"
    );
    assert_eq!(sent.len(), 3, "nobody else is sent anything again");
    // The switch itself is untouched by the join.
    assert_eq!(ring.poll_switch(DELAY), Some(1));
}

#[tokio::test]
async fn a_joiner_with_no_rotation_pending_gets_no_second_key() {
    let mut ring = ring_for_a();
    let port = FakeToDevice::new(&[]);

    assert_eq!(ring.send_pending_to_joiner(&port, &b(), 0).await, None);

    assert!(port.recorded().is_empty());
}

#[tokio::test]
async fn key_index_wraps_after_255() {
    let mut ring = ring_for_a();
    for round in 1..=255_u64 {
        ring.rotate(round);
        ring.poll_switch(round + DELAY);
    }
    assert_eq!(ring.current_index(), 255);
    ring.rotate(1_000);
    assert_eq!(ring.poll_switch(1_000 + DELAY), Some(0));
}

#[tokio::test]
async fn a_failed_send_is_counted_and_does_not_stop_the_rest() {
    let mut ring = ring_for_a();
    let port = FakeToDevice::new(&["EUMKNKETTM"]);

    let report = ring
        .rotate_and_send(&port, &[b(), carol(), dave()], 0)
        .await;

    assert_eq!((report.sent, report.failed), (2, 1));
    assert_eq!(port.recorded().len(), 2);
}

/// Refuses its first `failures` sends, as a homeserver hiccup or a device the SDK has not
/// learned yet does, then delivers.
struct FlakyToDevice {
    failures: AtomicUsize,
    delivered: FakeToDevice,
}

impl FlakyToDevice {
    fn failing_first(failures: usize) -> Self {
        Self {
            failures: AtomicUsize::new(failures),
            delivered: FakeToDevice::new(&[]),
        }
    }

    /// The device and key index of every delivered message, in order.
    fn delivered(&self) -> Vec<(String, u64)> {
        self.delivered
            .recorded()
            .iter()
            .map(|m| {
                (
                    m.device_id.clone(),
                    m.content["media_key"]["index"].as_u64().unwrap(),
                )
            })
            .collect()
    }
}

impl ToDevicePort for FlakyToDevice {
    async fn send(&self, message: ToDeviceMessage) -> Result<(), ToDeviceError> {
        let refuse = self
            .failures
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                left.checked_sub(1)
            })
            .is_ok();
        if refuse {
            return Err(ToDeviceError {
                reason: "device unknown".into(),
            });
        }
        self.delivered.send(message).await
    }
}

#[test]
fn retry_delay_doubles_from_the_base_and_stops_at_the_cap() {
    assert_eq!(retry_delay_ms(0), RETRY_BASE_DELAY_MS);
    assert_eq!(retry_delay_ms(1), RETRY_BASE_DELAY_MS);
    assert_eq!(retry_delay_ms(2), 2_000);
    assert_eq!(retry_delay_ms(5), 16_000);
    assert_eq!(retry_delay_ms(6), RETRY_MAX_DELAY_MS);
    assert_eq!(retry_delay_ms(65), RETRY_MAX_DELAY_MS);
    assert_eq!(retry_delay_ms(u32::MAX), RETRY_MAX_DELAY_MS);
}

#[tokio::test]
async fn a_failed_joiner_send_is_sent_again_once_its_back_off_has_passed() {
    let mut ring = ring_for_a();
    let port = FlakyToDevice::failing_first(1);

    let report = ring.send_current_to_joiner(&port, &b(), 10_000).await;

    assert_eq!((report.sent, report.failed), (0, 1));
    assert_eq!(ring.unsent_count(), 1);
    assert_eq!(ring.retry_at_ms(), Some(10_000 + RETRY_BASE_DELAY_MS));

    // One millisecond early: nothing goes out and the send stays kept.
    let early = 10_000 + RETRY_BASE_DELAY_MS - 1;
    assert_eq!(ring.retry_unsent(&port, early).await, 0);
    assert!(port.delivered().is_empty());
    assert_eq!(ring.unsent_count(), 1);

    assert_eq!(
        ring.retry_unsent(&port, 10_000 + RETRY_BASE_DELAY_MS).await,
        1
    );
    assert_eq!(port.delivered(), [("EUMKNKETTM".to_owned(), 0)]);
    assert_eq!(key_of(&port.delivered.recorded()[0]), b64(&key_bytes(0)));
    assert_eq!(ring.unsent_count(), 0);
    assert_eq!(ring.retry_at_ms(), None);
    // Delivered once: a later tick has nothing left to send.
    assert_eq!(ring.retry_unsent(&port, 99_000).await, 0);
    assert_eq!(port.delivered().len(), 1);
}

#[tokio::test]
async fn a_failed_rotation_send_is_retried_for_that_recipient_only() {
    let mut ring = ring_for_a();
    // The first send of the rotation, to `b`, fails; `carol` gets hers.
    let port = FlakyToDevice::failing_first(1);

    let report = ring.rotate_and_send(&port, &[b(), carol()], 0).await;

    assert_eq!((report.index, report.sent, report.failed), (1, 1, 1));
    assert_eq!(port.delivered(), [("CAROLDEV".to_owned(), 1)]);

    assert_eq!(ring.retry_unsent(&port, RETRY_BASE_DELAY_MS).await, 1);

    assert_eq!(
        port.delivered(),
        [("CAROLDEV".to_owned(), 1), ("EUMKNKETTM".to_owned(), 1)],
        "the rotated key reaches the one who missed it, and nobody twice"
    );
    assert_eq!(ring.unsent_count(), 0);
}

#[tokio::test]
async fn a_send_that_keeps_failing_backs_off_up_to_the_cap() {
    let mut ring = ring_for_a();
    let port = FakeToDevice::new(&["EUMKNKETTM"]);
    let mut now = 0_u64;
    ring.send_current_to_joiner(&port, &b(), now).await;

    let mut waits = Vec::new();
    for _ in 0..7 {
        let due = ring.retry_at_ms().expect("still kept");
        waits.push(due - now);
        now = due;
        assert_eq!(ring.retry_unsent(&port, now).await, 0);
    }

    assert_eq!(
        waits,
        [1_000, 2_000, 4_000, 8_000, 16_000, RETRY_MAX_DELAY_MS, RETRY_MAX_DELAY_MS]
    );
    assert_eq!(ring.unsent_count(), 1, "never given up while they are in the call");
}

#[tokio::test]
async fn a_recipient_who_left_is_not_retried() {
    let mut ring = ring_for_a();
    let port = FlakyToDevice::failing_first(2);
    ring.send_current_to_joiner(&port, &b(), 0).await;
    ring.send_current_to_joiner(&port, &carol(), 0).await;
    assert_eq!(ring.unsent_count(), 2);

    ring.forget(&b());

    assert_eq!(ring.unsent_count(), 1);
    assert_eq!(ring.retry_unsent(&port, RETRY_BASE_DELAY_MS).await, 1);
    assert_eq!(port.delivered(), [("CAROLDEV".to_owned(), 0)]);
}

#[tokio::test]
async fn a_retry_for_a_key_a_rotation_replaced_is_dropped() {
    let mut ring = ring_for_a();
    let port = FlakyToDevice::failing_first(1);
    ring.send_current_to_joiner(&port, &b(), 0).await;
    // Someone else leaves; `b` gets key 1, and after the switch key 0 is no use to anyone.
    ring.rotate_and_send(&port, &[b()], 0).await;
    assert_eq!(ring.poll_switch(DELAY), Some(1));

    assert_eq!(ring.retry_unsent(&port, DELAY).await, 0);

    assert_eq!(port.delivered(), [("EUMKNKETTM".to_owned(), 1)]);
    assert_eq!(ring.unsent_count(), 0);
}

#[tokio::test]
async fn a_failed_send_of_the_current_key_is_still_retried_while_a_switch_is_pending() {
    let mut ring = ring_for_a();
    let port = FlakyToDevice::failing_first(1);
    ring.send_current_to_joiner(&port, &b(), 0).await;
    ring.rotate_and_send(&port, &[b()], 0).await;

    // Before the switch key 0 is what our media uses, so `b` still needs it.
    assert_eq!(ring.retry_unsent(&port, RETRY_BASE_DELAY_MS).await, 1);

    assert_eq!(
        port.delivered(),
        [("EUMKNKETTM".to_owned(), 1), ("EUMKNKETTM".to_owned(), 0)]
    );
}

fn incoming(sender: &Recipient, index: u8, key: &[u8]) -> Value {
    let id = format!("{}:{}", sender.user_id, sender.device_id);
    let text = b64(key);
    json!({
        "room_id": ROOM,
        "member_id": id,
        "media_key": {"index": index, "key": text},
        "keys": {"index": index, "key": text},
        "member": {"claimed_device_id": sender.device_id, "id": id},
    })
}

#[test]
fn receives_the_captured_inbound_shape() {
    // A[90]: B's key at index 0 reaches A, with the key redacted in the fixture.
    let mut content = entry("a", 90)["data"]["content"].clone();
    let key = key_bytes(9);
    content["media_key"]["key"] = json!(b64(&key));
    content["keys"]["key"] = json!(b64(&key));
    let mut ring = ring_for_a();

    let got = ring.receive(EVENT_TYPE, &b(), &content).unwrap();

    assert_eq!((got.sender.clone(), got.index), (b(), 0));
    assert_eq!(
        ring.remote_key(&b(), 0).unwrap().expose_bytes(),
        key.as_slice()
    );
    assert_eq!(ring.remote_key(&b(), 1).map(CallKey::expose_bytes), None);
    assert_eq!(ring.remote_participant_count(), 1);
}

#[test]
fn a_later_index_adds_and_forget_removes() {
    let mut ring = ring_for_a();
    ring.receive(EVENT_TYPE, &b(), &incoming(&b(), 0, &key_bytes(20)))
        .unwrap();
    ring.receive(EVENT_TYPE, &b(), &incoming(&b(), 1, &key_bytes(21)))
        .unwrap();
    assert!(ring.remote_key(&b(), 0).is_some() && ring.remote_key(&b(), 1).is_some());

    ring.forget(&b());
    assert!(ring.remote_key(&b(), 0).is_none());
    assert_eq!(ring.remote_participant_count(), 0);
}

#[test]
fn refuses_events_that_are_not_ours_or_not_from_their_claimed_sender() {
    let mut ring = ring_for_a();
    let good = incoming(&b(), 0, &key_bytes(30));

    assert_eq!(
        ring.receive("m.rtc.encryption_key", &b(), &good)
            .unwrap_err(),
        KeyError::WrongType
    );
    assert_eq!(
        ring.receive(EVENT_TYPE, &carol(), &good).unwrap_err(),
        KeyError::SenderMismatch,
        "an Olm-authenticated sender other than the claimed member"
    );
    let mut other_room = good.clone();
    other_room["room_id"] = json!("!other:localhost");
    assert_eq!(
        ring.receive(EVENT_TYPE, &b(), &other_room).unwrap_err(),
        KeyError::RoomMismatch
    );
    assert_eq!(
        ring.remote_participant_count(),
        0,
        "nothing stored on refusal"
    );
}

#[test]
fn refuses_malformed_key_objects() {
    let mut ring = ring_for_a();
    let id = format!("{}:{}", b().user_id, b().device_id);
    let base = |media_key: Value| json!({"room_id": ROOM, "member_id": id, "media_key": media_key});

    let cases = [
        (
            base(json!({"index": 256, "key": b64(&key_bytes(1))})),
            KeyError::BadIndex,
        ),
        (
            base(json!({"index": -1, "key": b64(&key_bytes(1))})),
            KeyError::BadIndex,
        ),
        (base(json!({"index": 0, "key": "!!!"})), KeyError::BadBase64),
        (
            base(json!({"index": 0, "key": ""})),
            KeyError::BadLength { len: 0 },
        ),
        (base(json!({"index": 0})), KeyError::MissingField("key")),
        (
            base(json!({"key": b64(&key_bytes(1))})),
            KeyError::MissingField("index"),
        ),
        (base(json!("nope")), KeyError::MissingField("media_key")),
    ];
    for (content, expected) in cases {
        assert_eq!(
            ring.receive(EVENT_TYPE, &b(), &content).unwrap_err(),
            expected
        );
    }
    let mut no_room = incoming(&b(), 0, &key_bytes(1));
    no_room.as_object_mut().unwrap().remove("room_id");
    assert_eq!(
        ring.receive(EVENT_TYPE, &b(), &no_room).unwrap_err(),
        KeyError::MissingField("room_id")
    );
    let mut no_member = incoming(&b(), 0, &key_bytes(1));
    no_member.as_object_mut().unwrap().remove("member_id");
    no_member.as_object_mut().unwrap().remove("member");
    assert_eq!(
        ring.receive(EVENT_TYPE, &b(), &no_member).unwrap_err(),
        KeyError::MissingField("member_id")
    );
}

#[test]
fn falls_back_to_keys_when_media_key_is_absent() {
    let mut ring = ring_for_a();
    let mut content = incoming(&b(), 4, &key_bytes(40));
    content.as_object_mut().unwrap().remove("media_key");
    assert_eq!(ring.receive(EVENT_TYPE, &b(), &content).unwrap().index, 4);
}

#[test]
fn ring_debug_shows_no_key_bytes() {
    let mut ring = ring_for_a();
    ring.receive(EVENT_TYPE, &b(), &incoming(&b(), 0, &key_bytes(50)))
        .unwrap();
    let shown = format!("{ring:?} {:?}", ring.current_key());
    assert!(!shown.contains(&b64(&key_bytes(0))));
    assert!(!shown.contains(&b64(&key_bytes(50))));
    let message = ToDeviceMessage {
        event_type: EVENT_TYPE.into(),
        user_id: "@u:h".into(),
        device_id: "D".into(),
        content: ring.content_for(0).unwrap(),
    };
    assert!(!format!("{message:?}").contains(&b64(&key_bytes(0))));
}

thread_local! {
    static LOGS: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

/// Appends into the calling thread's buffer, so parallel tests never see each other's logs.
struct ThreadBuf;

impl io::Write for ThreadBuf {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        LOGS.with(|logs| logs.borrow_mut().extend_from_slice(buf));
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn logs_carry_indices_and_counts_but_never_key_material() {
    // Global, not set_default: a test on another thread can otherwise cache "no subscriber"
    // for these call sites while this one runs.
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(Level::TRACE)
            .with_ansi(false)
            .with_writer(|| ThreadBuf)
            .finish();
        tracing::subscriber::set_global_default(subscriber).expect("no other global subscriber");
    });

    let mut ring = ring_for_a();
    let port = FakeToDevice::new(&["CAROLDEV"]);
    ring.send_current_to_joiner(&port, &b(), 0).await;
    ring.rotate_and_send(&port, &[b(), carol()], 0).await;
    ring.poll_switch(DELAY);
    ring.receive(EVENT_TYPE, &b(), &incoming(&b(), 7, &key_bytes(60)))
        .unwrap();
    ring.receive(EVENT_TYPE, &carol(), &incoming(&b(), 7, &key_bytes(61)))
        .unwrap_err();
    ring.receive(
        EVENT_TYPE,
        &b(),
        &json!({"room_id": ROOM, "member_id": "@tester2:localhost:EUMKNKETTM",
                "media_key": {"index": 0, "key": "SECRET-NOT-BASE64!!"}}),
    )
    .unwrap_err();

    let logs = String::from_utf8(LOGS.with(|logs| logs.borrow().clone())).unwrap();
    assert!(logs.contains("call key sent"), "send is logged: {logs}");
    assert!(
        logs.contains("call key received"),
        "receive is logged: {logs}"
    );
    assert!(logs.contains("recipients=2"), "counts are logged: {logs}");
    assert!(logs.contains("index=7"), "indices are logged: {logs}");
    let engine_padded = |bytes: &[u8]| {
        let mut s = b64(bytes);
        while !s.len().is_multiple_of(4) {
            s.push('=');
        }
        s
    };
    for n in [0_u8, 1, 60, 61] {
        let bytes = key_bytes(n);
        for needle in [b64(&bytes), engine_padded(&bytes)] {
            assert!(!logs.contains(&needle), "key {n} leaked as base64: {logs}");
        }
        let hex = bytes.iter().fold(String::new(), |mut s, x| {
            write!(s, "{x:02x}").unwrap();
            s
        });
        assert!(!logs.contains(&hex), "key {n} leaked as hex: {logs}");
        assert!(
            !logs.contains(&format!("{bytes:?}")),
            "key {n} leaked as bytes: {logs}"
        );
    }
    assert!(
        !logs.contains("SECRET-NOT-BASE64"),
        "refused input leaked: {logs}"
    );
}

#[test]
fn pending_switch_deadline_is_exposed_until_the_switch_fires() {
    let mut ring = ring_for_a();
    assert_eq!(ring.pending_switch_at_ms(), None);
    ring.rotate(1_000);
    assert_eq!(ring.pending_switch_at_ms(), Some(1_000 + DELAY));
    ring.poll_switch(1_000 + DELAY);
    assert_eq!(ring.pending_switch_at_ms(), None);
}

#[test]
fn a_boxed_key_source_generates_through_the_inner_source() {
    let mut boxed: Box<dyn KeySource> = Box::new(Counter(7));
    assert_eq!(boxed.generate().expose_bytes(), key_bytes(7));
    assert_eq!(boxed.generate().expose_bytes(), key_bytes(8));
}

#[test]
fn own_keys_are_readable_by_index_for_the_media_session() {
    let mut ring = ring_for_a();
    assert_eq!(ring.own_key(0).unwrap().expose_bytes(), key_bytes(0));
    assert!(ring.own_key(1).is_none());
    ring.rotate(0);
    assert_eq!(ring.own_key(1).unwrap().expose_bytes(), key_bytes(1));
}

#[test]
fn a_received_to_device_message_never_prints_its_content() {
    let received = elementium_matrixrtc::to_device::ReceivedToDevice {
        event_type: EVENT_TYPE.to_owned(),
        user_id: "@a:x".to_owned(),
        device_id: "DEV".to_owned(),
        content: json!({"media_key": {"index": 1, "key": "SECRETSECRETSECRET"}}),
    };
    let shown = format!("{received:?}");
    assert!(!shown.contains("SECRET"), "{shown}");
    assert!(shown.contains("@a:x") && shown.contains("DEV"));
}

#[test]
fn receives_the_shape_element_call_sends_over_the_homeserver() {
    // What the Element Call widget builds for `io.element.call.encryption_keys` as served on the
    // local stack: no `member_id` and no `media_key`, only `keys` and a `member` object. Found
    // by the native app refusing every key a real participant sent it.
    let key = key_bytes(70);
    let content = json!({
        "keys": {"index": 3, "key": b64(&key)},
        "room_id": ROOM,
        "member": {"claimed_device_id": b().device_id, "id": "opaque-membership-id"},
        "session": {"call_id": "", "application": "m.call", "scope": "m.room"},
        "sent_ts": 1_700_000_000_000_u64,
    });
    let mut ring = ring_for_a();
    let received = ring.receive(EVENT_TYPE, &b(), &content).unwrap();
    assert_eq!(received.index, 3);
    assert!(ring.remote_key(&b(), 3).is_some());

    let mut forged = content;
    forged["member"]["claimed_device_id"] = json!(carol().device_id);
    assert_eq!(
        ring.receive(EVENT_TYPE, &b(), &forged).unwrap_err(),
        KeyError::SenderMismatch,
        "a claimed device other than the Olm-authenticated sender's"
    );
}
