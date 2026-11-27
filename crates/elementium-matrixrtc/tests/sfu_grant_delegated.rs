//! The delegated SFU grant (T176) against a fake homeserver. The shapes are decisions in
//! research R15, not captures, so these tests pin our reading of them.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::cell::RefCell;
use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Mutex, Once};

use elementium_matrixrtc::http::{HttpError, HttpPort, HttpRequest, HttpResponse, Method};
use elementium_matrixrtc::sfu_grant::delegated::DelegatedGrant;
use elementium_matrixrtc::sfu_grant::{GrantRequest, SfuGrant, SfuGrantError, SfuGrantProvider};
use serde_json::{Value, json};
use tracing::Level;

type Scripted = Result<HttpResponse, HttpError>;

const TRANSPORTS_URL: &str =
    "https://hs.test/_matrix/client/unstable/org.matrix.msc4519/rtc/transports";
const TOKEN_URL: &str =
    "https://hs.test/_matrix/client/unstable/io.element.msc4195/rtc/livekit/get_token";
const LEAVE_URL: &str =
    "https://hs.test/_matrix/client/unstable/io.element.msc4195/rtc/livekit/delegate_delayed_leave";

#[derive(Clone)]
struct Fake {
    script: Arc<Mutex<VecDeque<Scripted>>>,
    seen: Arc<Mutex<Vec<HttpRequest>>>,
}

impl Fake {
    fn new(script: Vec<Scripted>) -> Self {
        Self {
            script: Arc::new(Mutex::new(script.into())),
            seen: Arc::default(),
        }
    }

    fn requests(&self) -> Vec<HttpRequest> {
        self.seen.lock().unwrap().clone()
    }
}

impl HttpPort for Fake {
    async fn send(&self, request: HttpRequest) -> Scripted {
        self.seen.lock().unwrap().push(request);
        self.script
            .lock()
            .unwrap()
            .pop_front()
            .expect("fake port ran out of scripted responses")
    }
}

// The port's return type is `Scripted`; the `Result` is the point of this helper, not a wrap.
#[allow(clippy::unnecessary_wraps)]
fn json_reply(status: u16, body: &Value) -> Scripted {
    Ok(HttpResponse {
        status,
        body: serde_json::to_vec(body).expect("serialise body"),
    })
}

fn transports_body() -> Value {
    json!({"rtc_transports": [
        {"type": "other", "foo": "bar"},
        {"type": "livekit", "livekit_service_url": "https://sfu.test/livekit/jwt"}
    ]})
}

fn token_body(jwt: &str) -> Value {
    json!({"url": "wss://sfu.test/livekit/sfu", "jwt": jwt})
}

fn grant_request() -> GrantRequest {
    GrantRequest {
        room_id: "!room:hs.test".into(),
        device_id: "DEVICE1".into(),
    }
}

async fn run(script: Vec<Scripted>) -> (Result<SfuGrant, SfuGrantError>, Vec<HttpRequest>) {
    let fake = Fake::new(script);
    let grant = DelegatedGrant::new(fake.clone(), "https://hs.test/");
    let result = grant.grant(&grant_request()).await;
    (result, fake.requests())
}

#[tokio::test]
async fn discovers_then_gets_a_token_from_the_homeserver() {
    let (got, sent) = run(vec![
        json_reply(200, &transports_body()),
        json_reply(200, &token_body("header.payload.signature")),
    ])
    .await;
    let got = got.expect("grant succeeds");
    assert_eq!(got.url, "wss://sfu.test/livekit/sfu");
    assert_eq!(got.jwt.expose(), "header.payload.signature");

    assert_eq!(
        sent,
        vec![
            HttpRequest {
                method: Method::Get,
                url: TRANSPORTS_URL.into(),
                authenticated: true,
                body: None,
            },
            HttpRequest {
                method: Method::Post,
                url: TOKEN_URL.into(),
                authenticated: true,
                body: Some(json!({
                    "room_id": "!room:hs.test",
                    "device_id": "DEVICE1",
                    "livekit_service_url": "https://sfu.test/livekit/jwt",
                })),
            },
        ]
    );
}

#[tokio::test]
async fn unimplemented_discovery_is_not_advertised() {
    let (got, sent) = run(vec![json_reply(404, &json!({"errcode": "M_UNRECOGNIZED"}))]).await;
    assert_eq!(got, Err(SfuGrantError::NotAdvertised));
    assert_eq!(sent.len(), 1, "no token request after failed discovery");
}

#[tokio::test]
async fn discovery_without_a_livekit_transport_is_not_advertised() {
    let (got, sent) = run(vec![json_reply(
        200,
        &json!({"rtc_transports": [{"type": "other"}]}),
    )])
    .await;
    assert_eq!(got, Err(SfuGrantError::NotAdvertised));
    assert_eq!(sent.len(), 1);
}

#[tokio::test]
async fn unimplemented_token_endpoint_is_not_advertised() {
    let (got, _) = run(vec![
        json_reply(200, &transports_body()),
        json_reply(404, &json!({"errcode": "M_UNRECOGNIZED"})),
    ])
    .await;
    assert_eq!(got, Err(SfuGrantError::NotAdvertised));
}

#[tokio::test]
async fn transport_error_names_the_homeserver_host() {
    let (got, _) = run(vec![Err(HttpError {
        host: "hs.test".into(),
        reason: "timed out".into(),
    })])
    .await;
    assert_eq!(
        got,
        Err(SfuGrantError::ServiceRequest {
            host: "hs.test".into(),
            status: None,
            reason: "timed out".into(),
        })
    );
}

#[tokio::test]
async fn refusals_keep_their_status() {
    for (script, step) in [
        (vec![json_reply(403, &json!({}))], "discovery"),
        (
            vec![
                json_reply(200, &transports_body()),
                json_reply(500, &json!({})),
            ],
            "token",
        ),
    ] {
        let (got, _) = run(script).await;
        assert!(
            matches!(
                got,
                Err(SfuGrantError::ServiceRequest { ref host, status: Some(s), .. })
                    if host == "hs.test" && (s == 403 || s == 500)
            ),
            "{step}: got {got:?}"
        );
    }
}

#[tokio::test]
async fn bad_json_is_an_invalid_response() {
    let not_json = || {
        Ok(HttpResponse {
            status: 200,
            body: b"<html>".to_vec(),
        })
    };
    let (discovery, _) = run(vec![not_json()]).await;
    let (token, _) = run(vec![json_reply(200, &transports_body()), not_json()]).await;
    for got in [discovery, token] {
        assert!(
            matches!(got, Err(SfuGrantError::InvalidResponse { ref host, .. }) if host == "hs.test"),
            "got {got:?}"
        );
    }
}

#[tokio::test]
async fn token_missing_url_or_jwt_is_an_invalid_response() {
    for body in [
        json!({"url": "wss://sfu.test/livekit/sfu"}),
        json!({"jwt": "header.payload.signature"}),
        json!({"url": "", "jwt": "x"}),
    ] {
        let (got, _) = run(vec![
            json_reply(200, &transports_body()),
            json_reply(200, &body),
        ])
        .await;
        assert!(
            matches!(got, Err(SfuGrantError::InvalidResponse { .. })),
            "{body}: got {got:?}"
        );
    }
}

#[tokio::test]
async fn delayed_leave_posts_the_delay_id_to_the_homeserver() {
    let fake = Fake::new(vec![json_reply(200, &json!({}))]);
    let grant = DelegatedGrant::new(fake.clone(), "https://hs.test");
    grant
        .delegate_delayed_leave(&grant_request(), "delay-1")
        .await
        .expect("delegation succeeds");
    assert_eq!(
        fake.requests(),
        vec![HttpRequest {
            method: Method::Post,
            url: LEAVE_URL.into(),
            authenticated: true,
            body: Some(json!({
                "room_id": "!room:hs.test",
                "device_id": "DEVICE1",
                "delay_id": "delay-1",
            })),
        }]
    );
}

#[tokio::test]
async fn delayed_leave_maps_404_and_other_failures() {
    for (reply, expected) in [
        (json_reply(404, &json!({})), SfuGrantError::NotAdvertised),
        (
            json_reply(500, &json!({})),
            SfuGrantError::ServiceRequest {
                host: "hs.test".into(),
                status: Some(500),
                reason: "delegate_delayed_leave answered HTTP 500".into(),
            },
        ),
    ] {
        let grant = DelegatedGrant::new(Fake::new(vec![reply]), "https://hs.test");
        let got = grant.delegate_delayed_leave(&grant_request(), "d").await;
        assert_eq!(got, Err(expected));
    }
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

/// A global subscriber, so no thread can cache "no subscriber" for a call site mid-test.
fn install_log_capture() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(Level::TRACE)
            .with_ansi(false)
            .with_writer(|| ThreadBuf)
            .finish();
        tracing::subscriber::set_global_default(subscriber).expect("no other global subscriber");
    });
}

#[tokio::test]
async fn logs_and_errors_never_carry_tokens() {
    const JWT: &str = "JWT-SENTINEL-9b27c0.payload.sig";

    install_log_capture();

    let (success, _) = run(vec![
        json_reply(200, &transports_body()),
        json_reply(200, &token_body(JWT)),
    ])
    .await;
    let success = success.expect("grant succeeds");

    // The failing body echoes the secret; it may reach neither the error nor the log.
    let (failure, _) = run(vec![
        json_reply(200, &transports_body()),
        json_reply(403, &json!({"error": JWT, "jwt": JWT})),
    ])
    .await;
    let failure = failure.expect_err("a 403 from the homeserver is an error");

    let logs = String::from_utf8(LOGS.with(|logs| logs.borrow().clone())).expect("logs are UTF-8");
    assert!(
        logs.contains("delegated"),
        "logs name the delegated path: {logs}"
    );
    assert!(logs.contains("hs.test"), "logs name the host: {logs}");
    assert!(logs.contains("403"), "failure logs the HTTP status: {logs}");

    for text in [
        format!("{success:?}"),
        format!("{failure:?}"),
        failure.to_string(),
        logs,
    ] {
        assert!(!text.contains(JWT), "secret leaked into: {text}");
    }
}
