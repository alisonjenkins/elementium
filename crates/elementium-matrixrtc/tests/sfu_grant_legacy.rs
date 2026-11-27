//! The legacy SFU grant (T092): replays the 0c fixtures and checks each error mapping.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::cell::RefCell;
use std::collections::VecDeque;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Once};

use elementium_matrixrtc::http::{HttpError, HttpPort, HttpRequest, HttpResponse, Method};
use elementium_matrixrtc::sfu_grant::legacy::LegacyGrant;
use elementium_matrixrtc::sfu_grant::{GrantRequest, SfuGrant, SfuGrantError, SfuGrantProvider};
use serde_json::{Value, json};
use tracing::Level;

type Scripted = Result<HttpResponse, HttpError>;

/// Replays scripted responses in order and records every request it was sent.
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

fn transport(host: &str, reason: &str) -> Scripted {
    Err(HttpError {
        host: host.into(),
        reason: reason.into(),
    })
}

fn openid_body(access_token: &str) -> Value {
    json!({
        "access_token": access_token,
        "token_type": "Bearer",
        "matrix_server_name": "hs.test",
        "expires_in": 3600
    })
}

fn sfu_body() -> Value {
    json!({"url": "wss://sfu.test/livekit/sfu", "jwt": "header.payload.signature"})
}

fn grant_request() -> GrantRequest {
    GrantRequest {
        room_id: "!room:hs.test".into(),
        device_id: "DEVICE1".into(),
    }
}

/// Runs one grant over a fresh fake with fixed, slash-terminated bases.
async fn run(script: Vec<Scripted>) -> (Result<SfuGrant, SfuGrantError>, Vec<HttpRequest>) {
    let fake = Fake::new(script);
    let grant = LegacyGrant::new(
        fake.clone(),
        "https://hs.test/",
        "@alice:hs.test",
        "https://sfu.test:7443/",
    );
    let result = grant.grant(&grant_request()).await;
    (result, fake.requests())
}

/// Splits an absolute URL into (host with port, percent-decoded path).
fn split_url(url: &str) -> (String, String) {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let idx = rest.find('/').unwrap_or(rest.len());
    let (host, path) = rest.split_at(idx);
    (host.to_owned(), percent_decode(path))
}

fn percent_decode(input: &str) -> String {
    let mut out = Vec::new();
    let mut bytes = input.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let hex: Vec<u8> = bytes.by_ref().take(2).collect();
            let text = std::str::from_utf8(&hex).unwrap();
            out.push(u8::from_str_radix(text, 16).unwrap());
        } else {
            out.push(byte);
        }
    }
    String::from_utf8(out).unwrap()
}

fn fixture(name: &str) -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    let text = std::fs::read_to_string(path).expect("fixture file is readable");
    serde_json::from_str(&text).expect("fixture file is JSON")
}

/// Finds a recorded http exchange by URL fragment, so the tests never depend on an index.
fn http_entry<'a>(doc: &'a Value, needle: &str) -> &'a Value {
    doc["entries"]
        .as_array()
        .expect("entries array")
        .iter()
        .find(|e| e["kind"] == "http" && e["url"].as_str().is_some_and(|u| u.contains(needle)))
        .expect("http entry for the needle")
}

fn status_of(entry: &Value) -> u16 {
    u16::try_from(entry["status"].as_u64().expect("status")).expect("status fits u16")
}

async fn replay_fixture(name: &str) {
    let doc = fixture(name);
    let openid = http_entry(&doc, "openid/request_token");
    let sfu = http_entry(&doc, "/sfu/get");
    let openid_url = openid["url"].as_str().expect("openid url");
    let sfu_url = sfu["url"].as_str().expect("sfu url");
    let homeserver = openid_url
        .split("/_matrix/")
        .next()
        .expect("homeserver base");
    let livekit = sfu_url.strip_suffix("/sfu/get").expect("livekit base");
    let user_id = openid_url
        .split_once("/user/")
        .and_then(|(_, r)| r.strip_suffix("/openid/request_token"))
        .expect("user id in the openid path");

    let sent_body = &sfu["requestBody"];
    let room_id = sent_body["room"].as_str().expect("room");
    let device_id = sent_body["device_id"].as_str().expect("device_id");

    let fake = Fake::new(vec![
        json_reply(status_of(openid), &openid["responseBody"]),
        json_reply(status_of(sfu), &sfu["responseBody"]),
    ]);
    let grant = LegacyGrant::new(fake.clone(), homeserver, user_id, livekit);
    let got = grant
        .grant(&GrantRequest {
            room_id: room_id.into(),
            device_id: device_id.into(),
        })
        .await
        .expect("grant succeeds on the fixture exchange");

    let sent = fake.requests();
    assert_eq!(sent.len(), 2, "{name}: exactly two requests");
    let first = sent.first().expect("step 1 request");
    let second = sent.get(1).expect("step 2 request");

    assert_eq!(first.method, Method::Post, "{name}: step 1 method");
    assert_eq!(
        split_url(&first.url),
        split_url(openid_url),
        "{name}: step 1 host and path"
    );
    assert!(first.authenticated, "{name}: step 1 is authenticated");
    assert_eq!(first.body, Some(json!({})), "{name}: step 1 body is {{}}");

    assert_eq!(second.method, Method::Post, "{name}: step 2 method");
    assert_eq!(
        split_url(&second.url),
        split_url(sfu_url),
        "{name}: step 2 host and path"
    );
    assert!(!second.authenticated, "{name}: step 2 is not authenticated");
    assert_eq!(
        second.body,
        Some(sent_body.clone()),
        "{name}: step 2 body is the fixture requestBody"
    );

    let fixture_reply = &sfu["responseBody"];
    assert_eq!(
        got.url,
        fixture_reply["url"].as_str().expect("fixture url"),
        "{name}: returned url"
    );
    assert_eq!(
        got.jwt.expose(),
        fixture_reply["jwt"].as_str().expect("fixture jwt"),
        "{name}: returned jwt"
    );
}

#[tokio::test]
async fn replays_participant_a_fixture() {
    replay_fixture("element-call-0.29.0-participant-a.json").await;
}

#[tokio::test]
async fn replays_participant_b_fixture() {
    replay_fixture("element-call-0.29.0-participant-b.json").await;
}

#[tokio::test]
async fn urls_use_trimmed_bases_and_an_encoded_user_id() {
    let (got, sent) = run(vec![
        json_reply(200, &openid_body("tok")),
        json_reply(200, &sfu_body()),
    ])
    .await;
    got.expect("grant succeeds");

    assert_eq!(
        sent.first().expect("step 1").url,
        "https://hs.test/_matrix/client/v3/user/%40alice%3Ahs.test/openid/request_token"
    );
    assert_eq!(
        sent.get(1).expect("step 2").url,
        "https://sfu.test:7443/sfu/get"
    );
    assert_eq!(
        sent.get(1).expect("step 2").body,
        Some(json!({
            "room": "!room:hs.test",
            "openid_token": openid_body("tok"),
            "device_id": "DEVICE1"
        }))
    );
}

#[tokio::test]
async fn request_token_transport_error_has_no_status() {
    let (got, _) = run(vec![transport("hs.test", "connection refused")]).await;
    assert_eq!(
        got,
        Err(SfuGrantError::OpenIdRequest {
            status: None,
            reason: "connection refused".into(),
        })
    );
}

#[tokio::test]
async fn request_token_non_2xx_keeps_its_status() {
    let (got, _) = run(vec![json_reply(403, &json!({"errcode": "M_FORBIDDEN"}))]).await;
    assert!(
        matches!(
            got,
            Err(SfuGrantError::OpenIdRequest {
                status: Some(403),
                ..
            })
        ),
        "got {got:?}"
    );
}

#[tokio::test]
async fn request_token_bad_json_is_an_openid_error_at_200() {
    let not_json = Ok(HttpResponse {
        status: 200,
        body: b"<html>not json</html>".to_vec(),
    });
    let (got, _) = run(vec![not_json]).await;
    assert!(
        matches!(
            got,
            Err(SfuGrantError::OpenIdRequest {
                status: Some(200),
                ..
            })
        ),
        "got {got:?}"
    );
}

#[tokio::test]
async fn request_token_missing_field_is_an_openid_error_at_200() {
    let body = json!({
        "access_token": "tok",
        "token_type": "Bearer",
        "matrix_server_name": "hs.test"
    });
    let (got, _) = run(vec![json_reply(200, &body)]).await;
    assert!(
        matches!(
            got,
            Err(SfuGrantError::OpenIdRequest {
                status: Some(200),
                ..
            })
        ),
        "got {got:?}"
    );
}

#[tokio::test]
async fn sfu_transport_error_names_the_service_host() {
    let (got, _) = run(vec![
        json_reply(200, &openid_body("tok")),
        transport("sfu.test:7443", "timed out"),
    ])
    .await;
    assert_eq!(
        got,
        Err(SfuGrantError::ServiceRequest {
            host: "sfu.test:7443".into(),
            status: None,
            reason: "timed out".into(),
        })
    );
}

#[tokio::test]
async fn sfu_non_2xx_names_host_and_status() {
    let (got, _) = run(vec![
        json_reply(200, &openid_body("tok")),
        json_reply(500, &json!({"error": "boom"})),
    ])
    .await;
    assert!(
        matches!(
            got,
            Err(SfuGrantError::ServiceRequest {
                ref host,
                status: Some(500),
                ..
            }) if host == "sfu.test:7443"
        ),
        "got {got:?}"
    );
}

#[tokio::test]
async fn sfu_bad_json_is_an_invalid_response() {
    let not_json = Ok(HttpResponse {
        status: 200,
        body: b"<html>".to_vec(),
    });
    let (got, _) = run(vec![json_reply(200, &openid_body("tok")), not_json]).await;
    assert!(
        matches!(
            got,
            Err(SfuGrantError::InvalidResponse { ref host, .. }) if host == "sfu.test:7443"
        ),
        "got {got:?}"
    );
}

#[tokio::test]
async fn sfu_missing_jwt_is_an_invalid_response() {
    let (got, _) = run(vec![
        json_reply(200, &openid_body("tok")),
        json_reply(200, &json!({"url": "wss://sfu.test/livekit/sfu"})),
    ])
    .await;
    assert!(
        matches!(got, Err(SfuGrantError::InvalidResponse { .. })),
        "got {got:?}"
    );
}

#[tokio::test]
async fn sfu_missing_url_is_an_invalid_response() {
    let (got, _) = run(vec![
        json_reply(200, &openid_body("tok")),
        json_reply(200, &json!({"jwt": "header.payload.signature"})),
    ])
    .await;
    assert!(
        matches!(got, Err(SfuGrantError::InvalidResponse { .. })),
        "got {got:?}"
    );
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
async fn logs_and_errors_never_carry_tokens() {
    const ACCESS: &str = "ACCESS-SENTINEL-4d8e1f";
    const JWT: &str = "JWT-SENTINEL-9b27c0.payload.sig";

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

    let (success, _) = run(vec![
        json_reply(200, &openid_body(ACCESS)),
        json_reply(
            200,
            &json!({"url": "wss://sfu.test/livekit/sfu", "jwt": JWT}),
        ),
    ])
    .await;
    let success = success.expect("grant succeeds");

    // The failing body echoes both secrets; neither may reach the error or the log.
    let (failure, _) = run(vec![
        json_reply(200, &openid_body(ACCESS)),
        json_reply(403, &json!({"error": JWT, "access_token": ACCESS})),
    ])
    .await;
    let failure = failure.expect_err("a 403 from the grant service is an error");

    let logs = String::from_utf8(LOGS.with(|logs| logs.borrow().clone())).expect("logs are UTF-8");
    assert!(
        logs.contains("legacy"),
        "success logs the legacy path: {logs}"
    );
    assert!(logs.contains("sfu.test:7443"), "logs name the host: {logs}");
    assert!(logs.contains("403"), "failure logs the HTTP status: {logs}");

    for text in [
        format!("{success:?}"),
        format!("{failure:?}"),
        failure.to_string(),
        logs,
    ] {
        for secret in [ACCESS, JWT] {
            assert!(!text.contains(secret), "secret leaked into: {text}");
        }
    }
}
