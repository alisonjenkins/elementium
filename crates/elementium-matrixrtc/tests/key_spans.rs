//! Constitution II: key exchange opens spans carrying the call's correlation id and the key
//! index, and no span carries key material or a user id (T099).
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

mod common;

use std::sync::OnceLock;

use common::FakeToDevice;
use elementium_matrixrtc::keys::{CallKey, CallKeyRing, EVENT_TYPE, KeySource, Recipient};
use elementium_observability_test::{CapturedSpan, LogCapture};
use elementium_types::CorrelationId;
use serde_json::json;

const ROOM: &str = "!room:example.test";
const KEY: [u8; 16] = [0x5A; 16];

struct Fixed;

impl KeySource for Fixed {
    fn generate(&mut self) -> CallKey {
        CallKey::from_bytes(KEY.to_vec())
    }
}

fn capture() -> &'static LogCapture {
    static CAPTURE: OnceLock<LogCapture> = OnceLock::new();
    CAPTURE.get_or_init(|| {
        let capture = LogCapture::new();
        capture.install_global();
        capture
    })
}

fn spans_of(name: &str, id: &CorrelationId) -> Vec<CapturedSpan> {
    capture()
        .spans()
        .into_iter()
        .filter(|span| span.name == name && span.field("call_id") == Some(id.as_str()))
        .collect()
}

fn own() -> Recipient {
    Recipient::new("@spanleak-own:localhost", "OWNDEV")
}

fn peer() -> Recipient {
    Recipient::new("@spanleak-peer:localhost", "PEERDEV")
}

fn ring(id: &CorrelationId) -> CallKeyRing<Fixed> {
    capture();
    CallKeyRing::new(ROOM, &own().user_id, &own().device_id, Fixed, 5_000).with_call_id(id.clone())
}

fn assert_clean(spans: &[CapturedSpan]) {
    let key_text = CallKey::from_bytes(KEY.to_vec())
        .expose_base64()
        .to_string();
    for span in spans {
        for (key, value) in &span.fields {
            assert!(
                !value.contains(&key_text) && !value.contains("spanleak"),
                "span {} field {key} leaks key material or a user id",
                span.name
            );
        }
    }
}

#[tokio::test]
async fn sending_a_key_opens_a_span_with_the_call_id_and_index() {
    let id = CorrelationId::new();
    let mut ring = ring(&id);
    let port = FakeToDevice::new(&[]);

    ring.send_current_to_joiner(&port, &peer(), 0).await;

    let spans = spans_of("call_key.send", &id);
    assert_eq!(spans.len(), 1, "expected one call_key.send span");
    assert_eq!(spans[0].field("key_index"), Some("0"));
    assert_clean(&spans);
}

#[tokio::test]
async fn a_rotation_send_carries_the_new_index() {
    let id = CorrelationId::new();
    let mut ring = ring(&id);
    let port = FakeToDevice::new(&[]);

    ring.rotate_and_send(&port, &[peer()], 0).await;

    let spans = spans_of("call_key.send", &id);
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0].field("key_index"), Some("1"));
}

#[test]
fn receiving_a_key_opens_a_span_with_the_call_id_and_index() {
    let id = CorrelationId::new();
    let mut ring = ring(&id);
    let sender = peer();
    let member = format!("{}:{}", sender.user_id, sender.device_id);
    let text = CallKey::from_bytes(KEY.to_vec())
        .expose_base64()
        .to_string();
    let content = json!({
        "room_id": ROOM,
        "member_id": member,
        "media_key": {"index": 3, "key": text},
        "keys": {"index": 3, "key": text},
        "member": {"claimed_device_id": sender.device_id, "id": member},
    });

    ring.receive(EVENT_TYPE, &sender, &content).unwrap();

    let spans = spans_of("call_key.receive", &id);
    assert_eq!(spans.len(), 1, "expected one call_key.receive span");
    assert_eq!(spans[0].field("key_index"), Some("3"));
    assert_clean(&spans);
}

#[test]
fn a_rejected_key_still_opens_the_span() {
    let id = CorrelationId::new();
    let mut ring = ring(&id);

    ring.receive("m.other", &peer(), &json!({})).unwrap_err();

    assert_eq!(spans_of("call_key.receive", &id).len(), 1);
}
