//! T093: membership is read and sent exactly as the 0c capture shows
//! (`contracts/matrixrtc-wire.md` section 3).
#![allow(
    clippy::panic,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

mod common;

use common::{FakePort, entry, percent_decode};
use elementium_matrixrtc::http::{HttpError, HttpResponse, Method};
use elementium_matrixrtc::membership::{
    ActiveMembers, Parsed, StateEvent, active_members, parse_member_event,
};
use elementium_matrixrtc::membership_send::{
    JoinParams, SENT_EVENT_TYPE, SendError, join_content, join_created_ts, leave_content,
    leave_leftover, renewal_content, send_join, send_leave, state_key,
};
use serde_json::{Value, json};

const HS: &str = "http://localhost:8008";

struct JoinParamsOwned {
    user: String,
    device: String,
    alias: String,
    url: String,
    intent: String,
    expires: u64,
}

impl JoinParamsOwned {
    fn borrow(&self) -> JoinParams<'_> {
        JoinParams {
            user_id: &self.user,
            device_id: &self.device,
            livekit_service_url: &self.url,
            livekit_alias: &self.alias,
            intent: &self.intent,
            expires_ms: self.expires,
        }
    }
}

/// Room id and join parameters recovered from a captured send, so the emitted content can be
/// compared field for field.
fn join_for(captured: &Value, user: &str) -> (String, JoinParamsOwned) {
    let c = &captured["data"]["content"];
    let s = |v: &Value| v.as_str().unwrap().to_owned();
    (
        s(&captured["data"]["room_id"]),
        JoinParamsOwned {
            user: user.to_owned(),
            device: s(&c["device_id"]),
            alias: s(&c["foci_preferred"][0]["livekit_alias"]),
            url: s(&c["foci_preferred"][0]["livekit_service_url"]),
            intent: s(&c["m.call.intent"]),
            expires: c["expires"].as_u64().unwrap(),
        },
    )
}

#[test]
fn join_content_equals_the_captured_content_for_both_participants() {
    for (p, user) in [("a", "@tester1:localhost"), ("b", "@tester2:localhost")] {
        let cap = entry(p, 48);
        let (_, params) = join_for(&cap, user);
        assert_eq!(
            join_content(&params.borrow()),
            cap["data"]["content"],
            "participant {p}"
        );
        assert_eq!(
            state_key(user, &params.device),
            cap["data"]["state_key"].as_str().unwrap(),
            "participant {p}"
        );
    }
    assert_eq!(
        SENT_EVENT_TYPE,
        entry("a", 48)["data"]["type"].as_str().unwrap()
    );
}

#[test]
fn leave_content_equals_the_captured_empty_content() {
    assert_eq!(leave_content(), entry("a", 108)["data"]["content"]);
    assert_eq!(leave_content(), entry("b", 70)["data"]["content"]);
}

#[tokio::test]
async fn send_join_puts_the_captured_http_request() {
    let http = entry("a", 50);
    let cap = entry("a", 48);
    let (room, params) = join_for(&cap, "@tester1:localhost");
    let port = FakePort::new(vec![FakePort::ok_event("$EVENT_6")]);

    let event_id = send_join(&port, HS, &room, &params.borrow()).await.unwrap();

    assert_eq!(event_id, "$EVENT_6");
    let reqs = port.recorded();
    assert_eq!(reqs.len(), 1);
    let req = &reqs[0];
    assert_eq!(req.method, Method::Put);
    assert!(req.authenticated);
    assert_eq!(percent_decode(&req.url), http["url"].as_str().unwrap());
    assert_eq!(req.body.as_ref().unwrap(), &http["requestBody"]);
    assert!(
        !req.url.contains('@') && !req.url.contains('!'),
        "{}",
        req.url
    );
}

fn state_answer(status: u16, content: &Value) -> HttpResponse {
    HttpResponse {
        status,
        body: serde_json::to_vec(content).unwrap(),
    }
}

#[tokio::test]
async fn a_leftover_join_is_left_so_peers_see_the_next_join_as_new() {
    let cap = entry("a", 48);
    let (room, params) = join_for(&cap, "@tester1:localhost");
    let params = params.borrow();
    let port = FakePort::new(vec![
        Ok(state_answer(200, &join_content(&params))),
        FakePort::ok_event("$LEAVE"),
    ]);

    let left = leave_leftover(&port, HS, &room, params.user_id, params.device_id)
        .await
        .unwrap();

    assert!(left, "a live membership from an earlier run must be left");
    let reqs = port.recorded();
    assert_eq!(reqs.len(), 2);
    assert_eq!(reqs[0].method, Method::Get);
    assert!(reqs[0].authenticated);
    assert_eq!(reqs[1].method, Method::Put);
    assert_eq!(
        reqs[1].url, reqs[0].url,
        "the leave goes to the same state key"
    );
    assert_eq!(reqs[1].body.as_ref().unwrap(), &leave_content());
}

#[tokio::test]
async fn nothing_is_sent_when_there_is_no_leftover_join() {
    for answer in [
        Ok(state_answer(404, &json!({"errcode": "M_NOT_FOUND"}))),
        Ok(state_answer(200, &leave_content())),
    ] {
        let port = FakePort::new(vec![answer]);

        let left = leave_leftover(&port, HS, "!r:x", "@u:x", "D")
            .await
            .unwrap();

        assert!(!left);
        assert_eq!(port.recorded().len(), 1, "only the read");
    }
}

#[tokio::test]
async fn a_refused_read_is_a_typed_error() {
    let port = FakePort::new(vec![Ok(state_answer(
        401,
        &json!({"errcode": "M_UNKNOWN_TOKEN"}),
    ))]);

    let err = leave_leftover(&port, HS, "!r:x", "@u:x", "D")
        .await
        .unwrap_err();

    assert!(
        matches!(err, SendError::Status { status: 401, .. }),
        "{err:?}"
    );
    assert_eq!(
        port.recorded().len(),
        1,
        "no leave without knowing the state"
    );
}

#[tokio::test]
async fn send_leave_puts_the_captured_empty_body() {
    let http = entry("a", 110);
    let room = entry("a", 108)["data"]["room_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let port = FakePort::new(vec![FakePort::ok_event("$EVENT_10")]);

    send_leave(&port, HS, &room, "@tester1:localhost", "RNSPSRXKRQ")
        .await
        .unwrap();

    let reqs = port.recorded();
    let req = &reqs[0];
    assert_eq!(req.method, Method::Put);
    assert_eq!(percent_decode(&req.url), http["url"].as_str().unwrap());
    assert_eq!(req.body.as_ref().unwrap(), &http["requestBody"]);
}

#[tokio::test]
async fn refused_send_is_a_typed_error_with_the_status() {
    let port = FakePort::new(vec![Ok(HttpResponse {
        status: 403,
        body: b"{}".to_vec(),
    })]);
    let err = send_leave(&port, HS, "!r:x", "@u:x", "D")
        .await
        .unwrap_err();
    assert!(
        matches!(err, SendError::Status { status: 403, .. }),
        "{err:?}"
    );
}

#[tokio::test]
async fn unreachable_homeserver_is_a_typed_error() {
    let port = FakePort::new(vec![Err(HttpError {
        host: "localhost".into(),
        reason: "refused".into(),
    })]);
    let err = send_leave(&port, HS, "!r:x", "@u:x", "D")
        .await
        .unwrap_err();
    assert!(matches!(err, SendError::Transport(_)), "{err:?}");
}

#[tokio::test]
async fn a_2xx_without_an_event_id_is_invalid() {
    let port = FakePort::new(vec![Ok(HttpResponse {
        status: 200,
        body: b"{}".to_vec(),
    })]);
    let err = send_leave(&port, HS, "!r:x", "@u:x", "D")
        .await
        .unwrap_err();
    assert!(matches!(err, SendError::InvalidResponse { .. }), "{err:?}");
}

/// The membership event A received when B joined (`A[75]`).
fn received_b_join() -> (Value, String, String, u64) {
    let e = entry("a", 75);
    let d = &e["data"];
    (
        d["content"].clone(),
        d["state_key"].as_str().unwrap().to_owned(),
        d["sender"].as_str().unwrap().to_owned(),
        d["origin_server_ts"].as_u64().unwrap(),
    )
}

const fn event<'a>(
    event_type: &'a str,
    state_key: &'a str,
    sender: &'a str,
    ts: u64,
    content: &'a Value,
) -> StateEvent<'a> {
    StateEvent {
        event_type,
        state_key,
        sender,
        origin_server_ts: ts,
        content,
    }
}

#[test]
fn a_captured_join_parses_into_a_membership() {
    let (content, key, sender, ts) = received_b_join();
    let ev = event(
        "org.matrix.msc3401.call.member",
        &key,
        &sender,
        ts,
        &content,
    );
    let Parsed::Joined(m) = parse_member_event(&ev).unwrap() else {
        panic!("expected a join");
    };
    assert_eq!(m.user_id, "@tester2:localhost");
    assert_eq!(m.device_id, "EUMKNKETTM");
    assert_eq!(m.created_ts_ms, ts);
    assert_eq!(m.expires_at_ms(), Some(ts + 14_400_000));
    assert_eq!(m.intent.as_deref(), Some("video"));
    let lk = m.livekit_transport().unwrap();
    assert_eq!(lk.service_url.as_deref(), Some("http://localhost:8090"));
    assert!(lk.alias.as_deref().unwrap().starts_with('!'));
}

#[test]
fn our_own_emitted_content_reads_back() {
    let cap = entry("a", 48);
    let (_, params) = join_for(&cap, "@tester1:localhost");
    let content = join_content(&params.borrow());
    let key = state_key("@tester1:localhost", "RNSPSRXKRQ");
    let ev = event(SENT_EVENT_TYPE, &key, "@tester1:localhost", 1000, &content);
    let Parsed::Joined(m) = parse_member_event(&ev).unwrap() else {
        panic!("expected a join");
    };
    assert_eq!(m.device_id, "RNSPSRXKRQ");
    assert_eq!(m.expires_at_ms(), Some(14_401_000));
}

#[test]
fn empty_content_is_a_leave() {
    let content = json!({});
    let key = state_key("@u:x", "D");
    let ev = event(SENT_EVENT_TYPE, &key, "@u:x", 5, &content);
    assert_eq!(parse_member_event(&ev).unwrap(), Parsed::Left);
}

#[test]
fn expiry_boundary_is_exclusive_at_the_expiry_instant() {
    let (content, key, sender, ts) = received_b_join();
    let ev = event(
        "org.matrix.msc3401.call.member",
        &key,
        &sender,
        ts,
        &content,
    );
    let Parsed::Joined(m) = parse_member_event(&ev).unwrap() else {
        panic!("expected a join");
    };
    let end = m.expires_at_ms().unwrap();
    assert!(!m.is_expired(end - 1), "1 ms before");
    assert!(m.is_expired(end), "exactly at expiry");
    assert!(m.is_expired(end + 1), "1 ms after");
}

#[test]
fn created_ts_in_content_takes_precedence_over_the_event_timestamp() {
    let content = json!({
        "application": "m.call", "device_id": "D", "created_ts": 100, "expires": 50,
        "foci_preferred": [{"type": "livekit", "livekit_service_url": "https://sfu.test"}],
    });
    let ev = event(SENT_EVENT_TYPE, "_@u:x_D_m.call", "@u:x", 9_000, &content);
    let Parsed::Joined(m) = parse_member_event(&ev).unwrap() else {
        panic!("expected a join");
    };
    assert_eq!(m.created_ts_ms, 100);
    assert_eq!(m.expires_at_ms(), Some(150));
}

#[test]
fn missing_expires_defaults_to_four_hours() {
    let content = json!({
        "application": "m.call", "device_id": "D",
        "foci_preferred": [{"type": "livekit", "livekit_service_url": "https://sfu.test"}],
    });
    let ev = event(SENT_EVENT_TYPE, "_@u:x_D_m.call", "@u:x", 0, &content);
    let Parsed::Joined(m) = parse_member_event(&ev).unwrap() else {
        panic!("expected a join");
    };
    assert_eq!(m.expires_at_ms(), Some(14_400_000));
}

#[test]
fn active_members_drops_and_counts_expired_non_livekit_and_malformed() {
    let (good, key, sender, ts) = received_b_join();
    let other = json!({
        "application": "m.call", "device_id": "O", "expires": 1000,
        "foci_preferred": [{"type": "livekit", "livekit_service_url": "https://sfu.test"}],
    });
    let nolk = json!({
        "application": "m.call", "device_id": "N", "expires": 99_999_999,
        "foci_preferred": [{"type": "other", "service": "x"}],
    });
    let bad = json!({"application": "m.call", "expires": "soon"});
    let left = json!({});
    let unrelated = json!({"body": "hi"});
    let evs = [
        event("org.matrix.msc3401.call.member", &key, &sender, ts, &good),
        event(SENT_EVENT_TYPE, "_@o:x_O_m.call", "@o:x", ts, &other),
        event(SENT_EVENT_TYPE, "_@n:x_N_m.call", "@n:x", ts, &nolk),
        event(SENT_EVENT_TYPE, "_@b:x_B_m.call", "@b:x", ts, &bad),
        event(SENT_EVENT_TYPE, "_@l:x_L_m.call", "@l:x", ts, &left),
        event("m.room.message", "", "@z:x", ts, &unrelated),
    ];
    let now = ts + 2000;
    let ActiveMembers { members, ignored } = active_members(&evs, now);
    assert_eq!(members.len(), 1);
    assert_eq!(members[0].device_id, "EUMKNKETTM");
    assert_eq!(ignored.expired, 1);
    assert_eq!(ignored.no_livekit_focus, 1);
    assert_eq!(ignored.malformed, 1);
}

#[test]
fn malformed_content_is_a_typed_error() {
    let content = json!({"application": "m.call"});
    let ev = event(SENT_EVENT_TYPE, "_@u:x_D_m.call", "@u:x", 0, &content);
    assert!(parse_member_event(&ev).is_err());
    let ev = event("m.room.message", "", "@u:x", 0, &content);
    assert!(parse_member_event(&ev).is_err());
}

fn joined(
    event_type: &str,
    sender: &str,
    content: &Value,
) -> elementium_matrixrtc::membership::Membership {
    let ev = event(event_type, "k", sender, 1000, content);
    let Parsed::Joined(m) = parse_member_event(&ev).unwrap() else {
        panic!("expected a join");
    };
    m
}

#[test]
fn the_rtc_identity_matches_the_msc4195_test_vector() {
    assert_eq!(
        elementium_matrixrtc::membership::rtc_identity("@alice:example.com", "memberABC"),
        "M3VnsLXrkbxIDINXO64u8PZzFyD9ZYFiQULR2dshWYs"
    );
}

#[test]
fn a_legacy_member_with_a_url_transport_is_reached_by_its_hashed_membership_id() {
    let content = json!({
        "application": "m.call", "call_id": "", "scope": "m.room", "device_id": "DEV",
        "membershipID": "abc-123",
        "foci_preferred": [{"type": "livekit", "url": "https://sfu.example"}],
    });
    let m = joined("org.matrix.msc3401.call.member", "@t:x.test", &content);
    assert_eq!(m.member_id.as_deref(), Some("abc-123"));
    assert_eq!(
        m.backend_identities(),
        vec![elementium_matrixrtc::membership::rtc_identity(
            "@t:x.test",
            "abc-123"
        )]
    );
}

#[test]
fn a_legacy_member_without_a_membership_id_hashes_user_and_device() {
    let content = json!({
        "application": "m.call", "device_id": "DEV",
        "foci_preferred": [
            {"type": "livekit", "url": "https://sfu.example"},
            {"type": "livekit", "livekit_service_url": "https://jwt.example", "livekit_alias": "!r"},
        ],
    });
    let m = joined("org.matrix.msc3401.call.member", "@t:x.test", &content);
    assert_eq!(m.member_id, None);
    assert_eq!(
        m.backend_identities(),
        vec![
            elementium_matrixrtc::membership::rtc_identity("@t:x.test", "@t:x.test:DEV"),
            elementium_matrixrtc::membership::legacy_rtc_identity(
                "@t:x.test",
                "DEV",
                "@t:x.test:DEV"
            ),
            "@t:x.test:DEV".to_owned(),
        ]
    );
}

#[test]
fn a_legacy_service_url_transport_offers_the_hashed_legacy_and_plain_identities() {
    let content = json!({
        "application": "m.call", "device_id": "DEV", "membershipID": "abc-123",
        "foci_preferred": [{"type": "livekit", "livekit_service_url": "https://jwt.example"}],
    });
    let m = joined("org.matrix.msc3401.call.member", "@t:x.test", &content);
    assert_eq!(
        m.backend_identities(),
        vec![
            elementium_matrixrtc::membership::legacy_rtc_identity(
                "@t:x.test",
                "DEV",
                "@t:x.test:DEV"
            ),
            elementium_matrixrtc::membership::legacy_rtc_identity("@t:x.test", "DEV", "abc-123"),
            "@t:x.test:DEV".to_owned(),
        ]
    );
}

#[test]
fn the_legacy_rtc_identity_hashes_user_device_and_member_id() {
    // sha256 of `["@alice:example.com","DEV","@alice:example.com:DEV"]`, by `sha256sum`.
    assert_eq!(
        elementium_matrixrtc::membership::legacy_rtc_identity(
            "@alice:example.com",
            "DEV",
            "@alice:example.com:DEV"
        ),
        "gXBFPn1cpWurusBUHcyV6AbOfHrSLH4rqtpzdifG9WI"
    );
}

#[test]
fn an_rtc_member_is_reached_by_its_hashed_member_id() {
    let content = json!({
        "member": {"id": "m-9", "claimed_device_id": "DEV", "claimed_user_id": "@t:x.test"},
        "rtc_transports": [{"type": "livekit", "url": "https://sfu.example"}],
    });
    let m = joined("m.rtc.member", "@t:x.test", &content);
    assert_eq!(m.member_id.as_deref(), Some("m-9"));
    assert_eq!(
        m.livekit_transport().unwrap().url.as_deref(),
        Some("https://sfu.example")
    );
    assert_eq!(
        m.backend_identities(),
        vec![elementium_matrixrtc::membership::rtc_identity(
            "@t:x.test",
            "m-9"
        )]
    );
}

/// A renewal is the join with the join's time kept and the expiry moved on: never the same
/// content (the homeserver would drop it), and read back it is the same join.
#[test]
fn a_renewal_keeps_the_join_and_its_time_and_moves_the_expiry() {
    let cap = entry("a", 48);
    let (_room, owned) = join_for(&cap, "@tester1:localhost");
    let join = owned.borrow();
    let renewal = JoinParams {
        expires_ms: join.expires_ms * 2,
        ..join
    };

    let content = renewal_content(&renewal, 1_700_000_000_000);

    let mut expected = join_content(&join);
    expected["created_ts"] = json!(1_700_000_000_000_u64);
    expected["expires"] = json!(join.expires_ms * 2);
    assert_eq!(content, expected);
    assert_ne!(content, join_content(&join));
}

#[tokio::test]
async fn the_join_time_is_its_created_ts_else_the_homeservers_stamp() {
    let stamped = json!({ "origin_server_ts": 1_000_u64, "content": { "expires": 5 } });
    let renewed = json!({ "origin_server_ts": 9_000_u64, "content": { "created_ts": 1_000_u64 } });
    let port = FakePort::new(vec![
        Ok(state_answer(200, &stamped)),
        Ok(state_answer(200, &renewed)),
        Ok(state_answer(404, &json!({}))),
    ]);

    assert_eq!(join_created_ts(&port, HS, "!r:x", "$a").await, Ok(1_000));
    assert_eq!(join_created_ts(&port, HS, "!r:x", "$b").await, Ok(1_000));
    assert!(matches!(
        join_created_ts(&port, HS, "!r:x", "$c").await,
        Err(SendError::Status { status: 404, .. })
    ));
    let reqs = port.recorded();
    assert_eq!(reqs[0].method, Method::Get);
    assert!(reqs[0].authenticated);
    assert_eq!(
        reqs[0].url,
        "http://localhost:8008/_matrix/client/v3/rooms/%21r%3Ax/event/%24a"
    );
}
