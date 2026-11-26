//! T095: every legacy and current membership shape is read; only the captured
//! `org.matrix.msc3401.call.member` form is ever sent (research R15).
#![allow(
    clippy::panic,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

mod common;

use common::{FakePort, entry};
use elementium_matrixrtc::membership::{
    Parsed, Slot, StateEvent, parse_member_event, parse_slot_event,
};
use elementium_matrixrtc::membership_send::{JoinParams, SENT_EVENT_TYPE, send_join, send_leave};
use serde_json::json;

#[test]
fn msc3401_and_unprefixed_call_member_read_the_same_content() {
    let e = entry("a", 75);
    let d = &e["data"];
    let key = d["state_key"].as_str().unwrap();
    let sender = d["sender"].as_str().unwrap();
    let ts = d["origin_server_ts"].as_u64().unwrap();
    let mut seen = Vec::new();
    for ty in ["org.matrix.msc3401.call.member", "m.call.member"] {
        let ev = StateEvent {
            event_type: ty,
            state_key: key,
            sender,
            origin_server_ts: ts,
            content: &d["content"],
        };
        let Parsed::Joined(m) = parse_member_event(&ev).unwrap() else {
            panic!("{ty}: expected a join");
        };
        assert_eq!(m.device_id, "EUMKNKETTM", "{ty}");
        assert!(m.livekit_transport().is_some(), "{ty}");
        seen.push(m);
    }
    assert_eq!(seen[0].user_id, seen[1].user_id);
    assert_eq!(seen[0].expires_at_ms(), seen[1].expires_at_ms());
    assert_ne!(seen[0].form, seen[1].form);
}

// The msc4143 content shape below follows the MSC text; no capture holds one (contract
// section 3, "[capture] left open"), so it is a synthetic fixture. Decided overnight, review.
#[test]
fn msc4143_rtc_member_forms_are_read_and_never_expire_by_content() {
    let content = json!({
        "slot_id": "m.call#ROOM",
        "application": {"type": "m.call"},
        "member": {"id": "m1", "claimed_user_id": "@u:x", "claimed_device_id": "DEV"},
        "rtc_transports": [{"type": "livekit", "livekit_service_url": "https://sfu.test"}],
        "versions": [],
    });
    for ty in ["org.matrix.msc4143.rtc.member", "m.rtc.member"] {
        let ev = StateEvent {
            event_type: ty,
            state_key: "_@u:x_DEV_m.call",
            sender: "@u:x",
            origin_server_ts: 7,
            content: &content,
        };
        let Parsed::Joined(m) = parse_member_event(&ev).unwrap() else {
            panic!("{ty}: expected a join");
        };
        assert_eq!(m.device_id, "DEV", "{ty}");
        assert_eq!(m.user_id, "@u:x", "{ty}");
        assert_eq!(m.expires_at_ms(), None, "{ty}");
        assert!(!m.is_expired(u64::MAX), "{ty}");
        assert_eq!(
            m.livekit_transport().unwrap().service_url.as_deref(),
            Some("https://sfu.test"),
            "{ty}"
        );
        let empty = json!({});
        let leave = StateEvent {
            content: &empty,
            ..ev
        };
        assert_eq!(parse_member_event(&leave).unwrap(), Parsed::Left, "{ty}");
    }
}

#[test]
fn rtc_slot_state_is_read() {
    let content = json!({"application": {"type": "m.call"}});
    let ev = StateEvent {
        event_type: "org.matrix.msc4143.rtc.slot",
        state_key: "m.call#ROOM",
        sender: "@u:x",
        origin_server_ts: 1,
        content: &content,
    };
    assert_eq!(
        parse_slot_event(&ev).unwrap(),
        Some(Slot {
            slot_id: "m.call#ROOM".into(),
            application: "m.call".into(),
        })
    );
    let empty = json!({});
    let closed = StateEvent {
        content: &empty,
        ..ev
    };
    assert_eq!(parse_slot_event(&closed).unwrap(), None);
}

#[tokio::test]
async fn sending_only_ever_uses_the_captured_msc3401_form() {
    assert_eq!(SENT_EVENT_TYPE, "org.matrix.msc3401.call.member");
    let port = FakePort::new(vec![FakePort::ok_event("$1"), FakePort::ok_event("$2")]);
    let params = JoinParams {
        user_id: "@u:x",
        device_id: "D",
        livekit_service_url: "https://sfu.test",
        livekit_alias: "!r:x",
        intent: "video",
        expires_ms: 14_400_000,
    };
    send_join(&port, "http://hs.test", "!r:x", &params)
        .await
        .unwrap();
    send_leave(&port, "http://hs.test", "!r:x", "@u:x", "D")
        .await
        .unwrap();
    for req in port.recorded() {
        assert!(
            req.url.contains("/state/org.matrix.msc3401.call.member/"),
            "{}",
            req.url
        );
        assert!(!req.url.contains("/m.call.member/"), "{}", req.url);
        assert!(!req.url.contains("msc4143"), "{}", req.url);
        assert!(!req.url.contains("m.rtc.member"), "{}", req.url);
    }
}
