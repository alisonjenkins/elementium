//! Constitution II: join, publish and subscribe each open a span carrying the call's
//! correlation id (and the track's, for the track steps), and no span carries the SFU token or
//! a user id (T099).
//!
//! One process-wide capture serves every test here, so each test looks only at spans whose
//! `call_id` it read from its own session.
#![cfg(not(target_arch = "wasm32"))]
#![allow(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::sync::OnceLock;
use std::time::Duration;

use elementium_app::call::session::{CallSession, CallSessionConfig, MembershipPort};
use elementium_app::call::state::ReconnectPolicy;
use elementium_matrixrtc::membership_send::SendError;
use elementium_matrixrtc::sfu_grant::{
    GrantRequest, Jwt, SfuGrant as GrantReply, SfuGrantError, SfuGrantProvider,
};
use elementium_observability_test::{CapturedSpan, LogCapture};
use elementium_platform::call_media::{ParticipantId, TrackKind};
use elementium_platform::fake::FakeCallMedia;

const NOW: Duration = Duration::ZERO;
const JWT: &str = "jwt-SPANLEAK-5d2a";
const USER_ID: &str = "@alice-spanleak:example.test";

fn capture() -> &'static LogCapture {
    static CAPTURE: OnceLock<LogCapture> = OnceLock::new();
    CAPTURE.get_or_init(|| {
        let capture = LogCapture::new();
        capture.install_global();
        capture
    })
}

struct Grants;

impl SfuGrantProvider for Grants {
    async fn grant(&self, _request: &GrantRequest) -> Result<GrantReply, SfuGrantError> {
        Ok(GrantReply {
            url: "wss://sfu.example.test".to_owned(),
            jwt: Jwt::new(JWT.to_owned()),
        })
    }
}

struct Membership;

impl MembershipPort for Membership {
    async fn send_join(&self) -> Result<(), SendError> {
        Ok(())
    }

    async fn send_leave(&self) -> Result<(), SendError> {
        Ok(())
    }
}

fn session() -> CallSession<FakeCallMedia, Grants, Membership> {
    capture();
    CallSession::new(
        FakeCallMedia::default(),
        Grants,
        Membership,
        CallSessionConfig {
            grant_request: GrantRequest {
                room_id: "!room:example.test".to_owned(),
                device_id: "DEVICE".to_owned(),
            },
            publish: vec![TrackKind::Camera, TrackKind::Microphone],
            reconnect: ReconnectPolicy::default(),
        },
    )
}

/// Spans called `name` that carry `call_id = id`.
fn spans_of(name: &str, id: &str) -> Vec<CapturedSpan> {
    capture()
        .spans()
        .into_iter()
        .filter(|span| span.name == name && span.field("call_id") == Some(id))
        .collect()
}

fn all_for_call(id: &str) -> Vec<CapturedSpan> {
    capture()
        .spans()
        .into_iter()
        .filter(|span| span.field("call_id") == Some(id))
        .collect()
}

#[tokio::test]
async fn join_opens_a_span_per_step_with_the_call_id() {
    let mut session = session();
    let id = session.call_id().to_string();

    session.join(NOW).await.unwrap();

    for name in [
        "call.join",
        "call.join.membership",
        "call.join.jwt",
        "call.join.sfu",
    ] {
        assert_eq!(
            spans_of(name, &id).len(),
            1,
            "expected one {name} span carrying call_id {id}"
        );
    }
}

#[tokio::test]
async fn each_call_draws_its_own_id() {
    let first = session();
    let second = session();
    assert_ne!(first.call_id(), second.call_id());
}

#[tokio::test]
async fn publish_opens_a_span_per_track_with_call_and_track_ids() {
    let mut session = session();
    let id = session.call_id().to_string();

    session.join(NOW).await.unwrap();

    let spans = spans_of("call.publish", &id);
    let mut kinds: Vec<_> = spans.iter().filter_map(|s| s.field("kind")).collect();
    kinds.sort_unstable();
    assert_eq!(kinds, ["Camera", "Microphone"]);
    let mut track_ids: Vec<_> = spans.iter().filter_map(|s| s.field("track_id")).collect();
    track_ids.sort_unstable();
    track_ids.dedup();
    assert_eq!(track_ids.len(), 2, "each track has its own correlation id");
    assert!(
        spans
            .iter()
            .all(|s| s.field("track_id") != Some(id.as_str())),
        "a track id is not the call id"
    );
}

#[tokio::test]
async fn subscribe_opens_a_span_with_call_and_track_ids() {
    let mut session = session();
    let id = session.call_id().to_string();
    session.join(NOW).await.unwrap();

    session
        .subscribe(
            ParticipantId {
                user_id: USER_ID.to_owned(),
                device_id: "ALICEDEV".to_owned(),
            },
            TrackKind::Camera,
        )
        .await
        .unwrap();

    let spans = spans_of("call.subscribe", &id);
    assert_eq!(spans.len(), 1, "expected one call.subscribe span");
    assert_eq!(spans[0].field("kind"), Some("Camera"));
    assert!(spans[0].field("track_id").is_some_and(|t| !t.is_empty()));
}

#[tokio::test]
async fn no_span_carries_the_token_or_a_user_id() {
    let mut session = session();
    let id = session.call_id().to_string();
    session.join(NOW).await.unwrap();
    session
        .subscribe(
            ParticipantId {
                user_id: USER_ID.to_owned(),
                device_id: "ALICEDEV".to_owned(),
            },
            TrackKind::Camera,
        )
        .await
        .unwrap();

    let spans = all_for_call(&id);
    assert!(!spans.is_empty());
    for span in spans {
        for (key, value) in &span.fields {
            assert!(
                !value.contains(JWT) && !value.contains("spanleak"),
                "span {} field {key} leaks a secret or user id",
                span.name
            );
        }
    }
}

#[test]
#[ignore = "CallSession has no key exchange yet; the key spans live in elementium-matrixrtc (tests/key_spans.rs) until the session wires CallKeyRing"]
fn key_exchange_through_the_session_opens_spans_with_the_call_id() {}
