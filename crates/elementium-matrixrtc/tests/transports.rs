//! Transport discovery order, skipping and logging (T091, contract `matrixrtc-wire.md` section 1).
// Panicking on bad test setup is correct in tests.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::VecDeque;
use std::io::{self, Write};
use std::sync::{Arc, Mutex, OnceLock};

use elementium_matrixrtc::http::{HttpError, HttpPort, HttpRequest, HttpResponse, Method};
use elementium_matrixrtc::transports::{
    Discovered, LiveKitTransport, TransportDiscoveryError, TransportSource, discover,
};
use serde_json::{Value, json};
use tracing_subscriber::fmt::MakeWriter;

const HOMESERVER: &str = "https://hs.example.test";
const RTC_URL: &str =
    "https://hs.example.test/_matrix/client/unstable/org.matrix.msc4143/rtc/transports";
const WELL_KNOWN_URL: &str = "https://hs.example.test/.well-known/matrix/client";
const LK_A: &str = "https://lk-a.example.test";
const LK_B: &str = "https://lk-b.example.test";

type Scripted = Result<HttpResponse, HttpError>;

/// Replays scripted responses in order and records every request it was sent.
#[derive(Default)]
struct FakePort {
    responses: Mutex<VecDeque<Scripted>>,
    requests: Mutex<Vec<HttpRequest>>,
}

impl FakePort {
    fn with(responses: Vec<Scripted>) -> Self {
        Self {
            responses: Mutex::new(responses.into()),
            requests: Mutex::new(Vec::new()),
        }
    }

    fn requests(&self) -> Vec<HttpRequest> {
        self.requests.lock().expect("requests lock").clone()
    }
}

impl HttpPort for FakePort {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, HttpError> {
        self.requests.lock().expect("requests lock").push(request);
        self.responses
            .lock()
            .expect("responses lock")
            .pop_front()
            .expect("fake port: no scripted response left")
    }
}

// The Result mirrors `HttpPort::send`, so scripted responses read like the port's output.
#[allow(clippy::unnecessary_wraps)]
fn ok_json(value: &Value) -> Scripted {
    Ok(HttpResponse {
        status: 200,
        body: serde_json::to_vec(value).expect("serialise fixture"),
    })
}

#[allow(clippy::unnecessary_wraps)]
fn status(code: u16) -> Scripted {
    Ok(HttpResponse {
        status: code,
        body: b"{}".to_vec(),
    })
}

fn rtc_body(entries: &Value) -> Value {
    json!({ "rtc_transports": entries })
}

fn well_known_body(entries: &Value) -> Value {
    json!({
        "m.homeserver": { "base_url": HOMESERVER },
        "org.matrix.msc4143.rtc_foci": entries,
    })
}

fn livekit(url: &str) -> Value {
    json!({ "type": "livekit", "livekit_service_url": url })
}

fn lk(url: &str) -> LiveKitTransport {
    LiveKitTransport {
        livekit_service_url: url.to_owned(),
    }
}

fn get(url: &str, authenticated: bool) -> HttpRequest {
    HttpRequest {
        method: Method::Get,
        url: url.to_owned(),
        authenticated,
        body: None,
    }
}

fn expect_found(result: Result<Discovered, TransportDiscoveryError>) -> Discovered {
    result.expect("discovery should find a LiveKit transport")
}

/// Captures everything the test subscriber writes, so a test can read its own log lines.
#[derive(Clone, Default)]
struct LogBuffer(Arc<Mutex<Vec<u8>>>);

impl LogBuffer {
    fn clear(&self) {
        self.0.lock().expect("log lock").clear();
    }

    fn text(&self) -> String {
        String::from_utf8(self.0.lock().expect("log lock").clone()).expect("logs are UTF-8")
    }
}

impl Write for LogBuffer {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().expect("log lock").extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl MakeWriter<'_> for LogBuffer {
    type Writer = Self;

    fn make_writer(&self) -> Self {
        self.clone()
    }
}

static LOGS: OnceLock<LogBuffer> = OnceLock::new();
static SERIAL: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();

/// One global INFO subscriber for the whole file, and one test at a time. A thread-local
/// subscriber races with tracing's global callsite interest cache when tests run in
/// parallel, so a warn line could be dropped. Serial runs keep each test's log lines its own.
async fn serial_and_logs() -> (tokio::sync::MutexGuard<'static, ()>, LogBuffer) {
    let serial = SERIAL
        .get_or_init(|| tokio::sync::Mutex::new(()))
        .lock()
        .await;
    let logs = LOGS
        .get_or_init(|| {
            let buffer = LogBuffer::default();
            let subscriber = tracing_subscriber::fmt()
                .with_writer(buffer.clone())
                .with_ansi(false)
                .with_max_level(tracing::Level::INFO)
                .finish();
            tracing::subscriber::set_global_default(subscriber)
                .expect("test subscriber installs once per test binary");
            buffer
        })
        .clone();
    logs.clear();
    (serial, logs)
}

#[tokio::test]
async fn rtc_transports_wins_with_one_authenticated_request() {
    let (_serial, _logs) = serial_and_logs().await;
    let port = FakePort::with(vec![ok_json(&rtc_body(&json!([livekit(LK_A)])))]);

    let found = expect_found(discover(&port, HOMESERVER).await);

    assert_eq!(found.source, TransportSource::RtcTransports);
    assert_eq!(found.transports, vec![lk(LK_A)]);
    assert_eq!(port.requests(), vec![get(RTC_URL, true)]);
}

#[tokio::test]
async fn falls_back_to_well_known_when_rtc_transports_is_404() {
    let (_serial, _logs) = serial_and_logs().await;
    let port = FakePort::with(vec![
        status(404),
        ok_json(&well_known_body(&json!([livekit(LK_A)]))),
    ]);

    let found = expect_found(discover(&port, HOMESERVER).await);

    assert_eq!(found.source, TransportSource::WellKnown);
    assert_eq!(found.transports, vec![lk(LK_A)]);
    assert_eq!(
        port.requests(),
        vec![get(RTC_URL, true), get(WELL_KNOWN_URL, false)]
    );
}

#[tokio::test]
async fn falls_back_to_well_known_when_rtc_transports_is_bad_json() {
    let (_serial, _logs) = serial_and_logs().await;
    let port = FakePort::with(vec![
        Ok(HttpResponse {
            status: 200,
            body: b"<html>not json</html>".to_vec(),
        }),
        ok_json(&well_known_body(&json!([livekit(LK_A)]))),
    ]);

    let found = expect_found(discover(&port, HOMESERVER).await);

    assert_eq!(found.source, TransportSource::WellKnown);
    assert_eq!(found.transports, vec![lk(LK_A)]);
}

#[tokio::test]
async fn falls_back_to_well_known_when_rtc_transports_has_only_other_types() {
    let (_serial, _logs) = serial_and_logs().await;
    let port = FakePort::with(vec![
        ok_json(&rtc_body(
            &json!([{ "type": "other-sfu", "url": "https://x.example.test" }]),
        )),
        ok_json(&well_known_body(&json!([livekit(LK_B)]))),
    ]);

    let found = expect_found(discover(&port, HOMESERVER).await);

    assert_eq!(found.source, TransportSource::WellKnown);
    assert_eq!(found.transports, vec![lk(LK_B)]);
}

#[tokio::test]
async fn skips_non_livekit_entries_and_keeps_order() {
    let (_serial, logs) = serial_and_logs().await;
    let port = FakePort::with(vec![ok_json(&rtc_body(&json!([
        { "type": "x-custom", "url": "https://x.example.test" },
        livekit(LK_A),
        { "type": "other-sfu" },
        livekit(LK_B),
    ])))]);

    let found = expect_found(discover(&port, HOMESERVER).await);

    assert_eq!(found.source, TransportSource::RtcTransports);
    assert_eq!(found.transports, vec![lk(LK_A), lk(LK_B)]);
    let text = logs.text();
    assert!(
        text.contains("x-custom"),
        "skipped type not logged at info: {text}"
    );
    assert!(
        text.contains("other-sfu"),
        "skipped type not logged at info: {text}"
    );
}

#[tokio::test]
async fn none_advertised_when_both_steps_fail() {
    let (_serial, _logs) = serial_and_logs().await;
    let port = FakePort::with(vec![status(500), status(404)]);

    let result = discover(&port, HOMESERVER).await;

    assert_eq!(result, Err(TransportDiscoveryError::NoneAdvertised));
    assert_eq!(port.requests().len(), 2);
}

#[tokio::test]
async fn none_advertised_when_well_known_lacks_the_key() {
    let (_serial, _logs) = serial_and_logs().await;
    let port = FakePort::with(vec![status(404), ok_json(&json!({ "m.homeserver": {} }))]);

    let result = discover(&port, HOMESERVER).await;

    assert_eq!(result, Err(TransportDiscoveryError::NoneAdvertised));
}

#[tokio::test]
async fn http_error_on_rtc_transports_still_tries_well_known() {
    let (_serial, _logs) = serial_and_logs().await;
    let port = FakePort::with(vec![
        Err(HttpError {
            host: "hs.example.test".to_owned(),
            reason: "connection reset".to_owned(),
        }),
        ok_json(&well_known_body(&json!([livekit(LK_A)]))),
    ]);

    let found = expect_found(discover(&port, HOMESERVER).await);

    assert_eq!(found.source, TransportSource::WellKnown);
    assert_eq!(port.requests().len(), 2);
}

#[tokio::test]
async fn failed_step_causes_are_logged_with_host_only() {
    let (_serial, logs) = serial_and_logs().await;
    let port = FakePort::with(vec![status(404), ok_json(&json!({ "m.homeserver": {} }))]);

    let result = discover(&port, HOMESERVER).await;

    assert_eq!(result, Err(TransportDiscoveryError::NoneAdvertised));
    let text = logs.text();
    assert!(text.contains("404"), "HTTP status not logged: {text}");
    assert!(text.contains("absent"), "absent key not logged: {text}");
    assert!(text.contains("hs.example.test"), "host not logged: {text}");
    assert!(
        !text.contains("/_matrix/") && !text.contains("/.well-known/"),
        "full URL leaked into logs: {text}"
    );
}

#[tokio::test]
async fn winning_source_is_logged_at_info() {
    let (_serial, logs) = serial_and_logs().await;
    let port = FakePort::with(vec![
        status(404),
        ok_json(&well_known_body(&json!([livekit(LK_A)]))),
    ]);

    expect_found(discover(&port, HOMESERVER).await);

    let text = logs.text();
    assert!(
        text.contains("INFO") && text.contains("well_known"),
        "winning source not logged at info: {text}"
    );
}

#[tokio::test]
async fn trailing_slash_on_homeserver_does_not_double() {
    let (_serial, _logs) = serial_and_logs().await;
    let port = FakePort::with(vec![
        status(404),
        ok_json(&well_known_body(&json!([livekit(LK_A)]))),
    ]);

    expect_found(discover(&port, "https://hs.example.test/").await);

    assert_eq!(
        port.requests(),
        vec![get(RTC_URL, true), get(WELL_KNOWN_URL, false)]
    );
}
