#![allow(clippy::expect_used, clippy::panic)]
//! The room-state participants feed: who it reports and how it polls.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use elementium_app::call::owner::ParticipantsPort;
use elementium_app::call::participants::{RoomStateParticipants, StateReadError, participants_in};
use elementium_matrixrtc::http::{HttpError, HttpPort, HttpRequest, HttpResponse, Method};
use elementium_matrixrtc::membership_send::{JoinParams, join_content};
use elementium_platform::call_media::ParticipantId;
use serde_json::{Value, json};

const TYPE: &str = "org.matrix.msc3401.call.member";

fn now_ms() -> u64 {
    u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("after 1970")
            .as_millis(),
    )
    .expect("fits")
}

fn id(user: &str, device: &str) -> ParticipantId {
    ParticipantId {
        user_id: user.to_owned(),
        device_id: device.to_owned(),
    }
}

fn member(user: &str, device: &str, expires_ms: u64) -> Value {
    let content = join_content(&JoinParams {
        user_id: user,
        device_id: device,
        livekit_service_url: "https://sfu.example.test",
        livekit_alias: "!room:example.test",
        intent: "video",
        expires_ms,
    });
    json!({
        "type": TYPE,
        "state_key": format!("_{user}_{device}_m.call"),
        "sender": user,
        "origin_server_ts": now_ms(),
        "content": content,
    })
}

fn left(user: &str, device: &str) -> Value {
    json!({
        "type": TYPE,
        "state_key": format!("_{user}_{device}_m.call"),
        "sender": user,
        "origin_server_ts": now_ms(),
        "content": {},
    })
}

fn body(events: &[Value]) -> Vec<u8> {
    serde_json::to_vec(events).expect("json")
}

#[test]
fn lists_other_live_devices_sorted_and_leaves_out_own_expired_and_left() {
    let own = id("@me:example.test", "MINE");
    let events = [
        member("@zed:example.test", "Z1", 14_400_000),
        member("@me:example.test", "MINE", 14_400_000),
        member("@amy:example.test", "A2", 14_400_000),
        member("@amy:example.test", "A1", 14_400_000),
        member("@old:example.test", "O1", 1),
        left("@gone:example.test", "G1"),
        json!({"type": "m.room.name", "state_key": "", "sender": "@amy:example.test",
               "origin_server_ts": 1, "content": {"name": "x"}}),
    ];

    let now = now_ms().saturating_add(10_000);
    let found = participants_in(&body(&events), now, &own).expect("a list");

    assert_eq!(
        found,
        vec![
            id("@amy:example.test", "A1"),
            id("@amy:example.test", "A2"),
            id("@zed:example.test", "Z1"),
        ]
    );
}

#[test]
fn a_body_that_is_not_a_list_is_an_error() {
    let own = id("@me:example.test", "MINE");

    let error = participants_in(br#"{"errcode":"M_UNKNOWN"}"#, 0, &own).expect_err("an object");

    assert_eq!(error, StateReadError::NotAnEventList);
}

/// Answers each request with the next scripted response, and keeps the requests.
struct Scripted {
    replies: Mutex<VecDeque<Result<HttpResponse, HttpError>>>,
    seen: Mutex<Vec<HttpRequest>>,
}

impl Scripted {
    fn new(replies: Vec<Result<HttpResponse, HttpError>>) -> Self {
        Self {
            replies: Mutex::new(replies.into()),
            seen: Mutex::default(),
        }
    }
}

impl HttpPort for &Scripted {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, HttpError> {
        self.seen.lock().expect("lock").push(request);
        self.replies
            .lock()
            .expect("lock")
            .pop_front()
            .expect("the feed asked more often than the script allows")
    }
}

fn ok(events: &[Value]) -> HttpResponse {
    HttpResponse {
        status: 200,
        body: body(events),
    }
}

fn feed(script: &Scripted) -> RoomStateParticipants<&Scripted> {
    RoomStateParticipants {
        port: script,
        homeserver: "https://hs.example.test".to_owned(),
        room_id: "!room:example.test".to_owned(),
        own: id("@me:example.test", "MINE"),
        poll_interval: Duration::ZERO,
    }
}

#[tokio::test]
async fn changed_waits_through_unchanged_reads_and_failures_until_the_room_differs() {
    let peer = member("@amy:example.test", "A1", 14_400_000);
    let script = Scripted::new(vec![
        Ok(ok(&[])),
        Ok(HttpResponse {
            status: 500,
            body: Vec::new(),
        }),
        Err(HttpError {
            host: "hs.example.test".to_owned(),
            reason: "could not connect".to_owned(),
        }),
        Ok(ok(&[peer])),
    ]);
    let feed = feed(&script);

    let found = tokio::time::timeout(Duration::from_secs(5), feed.changed(&[]))
        .await
        .expect("the feed reports the joiner");

    assert_eq!(found, vec![id("@amy:example.test", "A1")]);
    let seen = std::mem::take(&mut *script.seen.lock().expect("lock"));
    assert_eq!(seen.len(), 4);
    assert!(seen.iter().all(|request| request.method == Method::Get
        && request.authenticated
        && request.url
            == "https://hs.example.test/_matrix/client/v3/rooms/%21room%3Aexample.test/state"));
}

#[tokio::test]
async fn changed_reports_a_leaver() {
    let peer = member("@amy:example.test", "A1", 14_400_000);
    let script = Scripted::new(vec![
        Ok(ok(&[peer])),
        Ok(ok(&[left("@amy:example.test", "A1")])),
    ]);
    let feed = feed(&script);
    let known = [id("@amy:example.test", "A1")];

    let found = tokio::time::timeout(Duration::from_secs(5), feed.changed(&known))
        .await
        .expect("the feed reports the leaver");

    assert!(found.is_empty());
}

/// A device that announces itself in both the legacy and the `m.rtc.member` form, as a client
/// moving between the two can, is one participant, not two tiles.
#[test]
fn a_device_in_both_membership_forms_is_listed_once() {
    let own = id("@me:example.test", "MINE");
    let rtc = json!({
        "type": "m.rtc.member",
        "state_key": "_@amy:example.test_A1_m.call",
        "sender": "@amy:example.test",
        "origin_server_ts": now_ms(),
        "content": {
            "member": {"claimed_device_id": "A1"},
            "rtc_transports": [{
                "type": "livekit",
                "livekit_service_url": "https://sfu.example.test",
                "livekit_alias": "!room:example.test",
            }],
        },
    });
    let events = [member("@amy:example.test", "A1", 14_400_000), rtc];

    let found = participants_in(&body(&events), now_ms(), &own).expect("a list");

    assert_eq!(found, vec![id("@amy:example.test", "A1")]);
}

/// Another device of this same user is a participant of its own: only this device is left out.
#[test]
fn another_device_of_this_user_is_listed() {
    let own = id("@me:example.test", "MINE");
    let events = [
        member("@me:example.test", "MINE", 14_400_000),
        member("@me:example.test", "PHONE", 14_400_000),
    ];

    let found = participants_in(&body(&events), now_ms(), &own).expect("a list");

    assert_eq!(found, vec![id("@me:example.test", "PHONE")]);
}
