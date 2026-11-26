#![recursion_limit = "256"]
//! Constitution II: sign-in, sync and send each open a span carrying the session's correlation
//! id, and no event or span carries message content.
//!
//! One process-wide capture serves every test here, so each test looks only at spans whose
//! `session_id` it drew itself.

#![allow(clippy::expect_used, clippy::indexing_slicing)]
#![cfg(not(target_arch = "wasm32"))]

mod homeserver;

use std::sync::OnceLock;

use elementium_client::{
    CorrelationId, PasswordCredentials, SyncHandle, TimelineHandle, sign_in_with_password,
};
use elementium_observability_test::LogCapture;
use elementium_platform::fake::FakeSecretStore;
use matrix_sdk::ruma::{event_id, room_id};
use matrix_sdk::test_utils::mocks::MatrixMockServer;

const BODY: &str = "SPANLEAK-message-body-7c1e";
const TOKEN: &str = "syt_SPANLEAK_access";

fn capture() -> &'static LogCapture {
    static CAPTURE: OnceLock<LogCapture> = OnceLock::new();
    CAPTURE.get_or_init(|| {
        let capture = LogCapture::new();
        capture.install_global();
        capture
    })
}

/// Whether a span called `name` carries `session_id = id`.
fn span_has_session(name: &str, id: &CorrelationId) -> bool {
    capture()
        .spans()
        .iter()
        .any(|span| span.name == name && span.field("session_id") == Some(id.as_str()))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sign_in_opens_a_span_with_the_session_id() {
    capture();
    let server = homeserver::password_homeserver(TOKEN, "SPANDEV").await;
    let dir = tempfile::tempdir().expect("tempdir");
    let secrets = FakeSecretStore::default();
    let mut ids = Vec::new();
    for attempt in ["one", "two"] {
        let signed_in = sign_in_with_password(
            &PasswordCredentials {
                homeserver: &server.uri(),
                username: "alice",
                password: "hunter2",
            },
            "Elementium",
            &secrets,
            &dir.path().join(attempt),
        )
        .await
        .expect("sign in");
        let id = signed_in.session_id.clone();
        assert!(
            span_has_session("sign_in_password", &id),
            "no sign_in_password span carries session_id {id}"
        );
        assert!(
            !id.as_str().contains("alice") && !id.as_str().contains(TOKEN),
            "the id must not be derived from the user id or the token"
        );
        ids.push(id);
    }
    assert_ne!(ids[0], ids[1], "each sign-in draws a fresh id");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sync_opens_spans_with_the_session_id() {
    capture();
    let server = MatrixMockServer::new().await;
    let client = server.client_builder().build().await;
    let id = CorrelationId::new();
    let handle = SyncHandle::new(client, &id).await.expect("builds");
    handle.start().await;
    handle.stop().await;
    for name in ["sync.build", "sync.start", "sync.stop"] {
        assert!(
            span_has_session(name, &id),
            "no {name} span carries session_id {id}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn send_opens_a_span_with_the_session_id_and_no_event_carries_the_body() {
    capture();
    let server = MatrixMockServer::new().await;
    let client = server.client_builder().build().await;
    let room = server
        .sync_joined_room(&client, room_id!("!room:example.org"))
        .await;
    server.mock_room_state_encryption().plain().mount().await;
    server.mock_room_send().ok(event_id!("$sent")).mount().await;

    let id = CorrelationId::new();
    let handle = TimelineHandle::open(&room, &id).await.expect("opens");
    handle.send_text(BODY).await.expect("queued");
    // Let the send queue run so its own events are captured too.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;

    for name in ["timeline.open", "timeline.send"] {
        assert!(
            span_has_session(name, &id),
            "no {name} span carries session_id {id}"
        );
    }
    let text = captured_text(capture());
    assert!(
        !text.iter().any(|line| line.contains(BODY)),
        "a captured event or span carries the message body"
    );
}

/// Every string the capture holds: names, field keys and values, of events and spans.
fn captured_text(capture: &LogCapture) -> Vec<String> {
    let mut text = Vec::new();
    for event in capture.events() {
        text.push(event.name.clone());
        for (key, value) in &event.fields {
            text.push(key.clone());
            text.push(value.clone());
        }
    }
    for span in capture.spans() {
        text.push(span.name.clone());
        for (key, value) in &span.fields {
            text.push(key.clone());
            text.push(value.clone());
        }
    }
    text
}
