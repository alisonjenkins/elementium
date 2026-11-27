//! The SFU grant path selector (T177) over two scripted providers. Each test checks which
//! provider ran, what was returned, and what the log says about the choice (research R15).
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::cell::RefCell;
use std::io;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Once};

use elementium_matrixrtc::sfu_grant::select::SelectingGrant;
use elementium_matrixrtc::sfu_grant::{
    GrantRequest, Jwt, SfuGrant, SfuGrantError, SfuGrantProvider,
};
use tracing::Level;

/// A provider that returns one scripted result and counts its calls in a shared counter.
struct Scripted {
    reply: Result<SfuGrant, SfuGrantError>,
    calls: Arc<AtomicUsize>,
}

impl SfuGrantProvider for Scripted {
    async fn grant(&self, _request: &GrantRequest) -> Result<SfuGrant, SfuGrantError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.reply.clone()
    }
}

/// A scripted provider, plus the counter handle that reads its calls after it has been moved
/// into the selector.
fn scripted(reply: Result<SfuGrant, SfuGrantError>) -> (Scripted, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let provider = Scripted {
        reply,
        calls: Arc::clone(&calls),
    };
    (provider, calls)
}

fn calls(counter: &Arc<AtomicUsize>) -> usize {
    counter.load(Ordering::SeqCst)
}

fn grant_request() -> GrantRequest {
    GrantRequest {
        room_id: "!room:hs.test".into(),
        device_id: "DEVICE1".into(),
    }
}

fn grant_with_jwt(jwt: &str) -> SfuGrant {
    SfuGrant {
        url: "wss://sfu.test/livekit/sfu".into(),
        jwt: Jwt::new(jwt.into()),
    }
}

fn service_error(host: &str, status: Option<u16>) -> SfuGrantError {
    SfuGrantError::ServiceRequest {
        host: host.into(),
        status,
        reason: "scripted failure".into(),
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

/// Everything this test's thread has logged so far.
fn captured_logs() -> String {
    String::from_utf8(LOGS.with(|logs| logs.borrow().clone())).expect("logs are UTF-8")
}

#[tokio::test]
async fn delegated_ok_is_returned_and_legacy_is_not_called() {
    install_log_capture();
    let (delegated, delegated_calls) = scripted(Ok(grant_with_jwt("delegated-jwt")));
    let (legacy, legacy_calls) = scripted(Ok(grant_with_jwt("legacy-jwt")));
    let selector = SelectingGrant::new(delegated, legacy);

    let got = selector.grant(&grant_request()).await;

    assert_eq!(got, Ok(grant_with_jwt("delegated-jwt")));
    assert_eq!(calls(&delegated_calls), 1);
    assert_eq!(
        calls(&legacy_calls),
        0,
        "legacy must not run after a delegated Ok"
    );
    let logs = captured_logs();
    assert!(logs.contains("delegated"), "logs name the path: {logs}");
    assert!(logs.contains("advertised"), "logs give the reason: {logs}");
}

#[tokio::test]
async fn not_advertised_falls_back_to_legacy() {
    install_log_capture();
    let (delegated, delegated_calls) = scripted(Err(SfuGrantError::NotAdvertised));
    let (legacy, legacy_calls) = scripted(Ok(grant_with_jwt("legacy-jwt")));
    let selector = SelectingGrant::new(delegated, legacy);

    let got = selector.grant(&grant_request()).await;

    assert_eq!(got, Ok(grant_with_jwt("legacy-jwt")));
    assert_eq!(calls(&delegated_calls), 1);
    assert_eq!(calls(&legacy_calls), 1);
    let logs = captured_logs();
    assert!(logs.contains("legacy"), "logs name the path: {logs}");
    assert!(
        logs.contains("not advertised"),
        "logs give the reason: {logs}"
    );
}

#[tokio::test]
async fn delegated_service_failure_falls_back_and_logs_the_status() {
    install_log_capture();
    let (delegated, _) = scripted(Err(service_error("hs.test", Some(500))));
    let (legacy, legacy_calls) = scripted(Ok(grant_with_jwt("legacy-jwt")));
    let selector = SelectingGrant::new(delegated, legacy);

    let got = selector.grant(&grant_request()).await;

    assert_eq!(got, Ok(grant_with_jwt("legacy-jwt")));
    assert_eq!(calls(&legacy_calls), 1, "legacy runs after a delegated 500");
    let logs = captured_logs();
    assert!(
        logs.contains("delegated failed"),
        "logs give the reason: {logs}"
    );
    assert!(logs.contains("500"), "logs carry the status: {logs}");
}

#[tokio::test]
async fn delegated_invalid_response_falls_back_to_legacy() {
    install_log_capture();
    let (delegated, _) = scripted(Err(SfuGrantError::InvalidResponse {
        host: "hs.test".into(),
        reason: "token body lacks url or jwt".into(),
    }));
    let (legacy, legacy_calls) = scripted(Ok(grant_with_jwt("legacy-jwt")));
    let selector = SelectingGrant::new(delegated, legacy);

    let got = selector.grant(&grant_request()).await;

    assert_eq!(got, Ok(grant_with_jwt("legacy-jwt")));
    assert_eq!(
        calls(&legacy_calls),
        1,
        "legacy runs after an invalid delegated response"
    );
}

#[tokio::test]
async fn both_failing_returns_the_legacy_error() {
    install_log_capture();
    let (delegated, _) = scripted(Err(service_error("hs.test", Some(500))));
    let legacy_error = service_error("sfu.test", Some(403));
    let (legacy, _) = scripted(Err(legacy_error.clone()));
    let selector = SelectingGrant::new(delegated, legacy);

    let got = selector.grant(&grant_request()).await;

    assert_eq!(got, Err(legacy_error));
    let logs = captured_logs();
    assert!(
        logs.contains("legacy"),
        "the legacy failure is logged: {logs}"
    );
    assert!(logs.contains("403"), "the legacy status is logged: {logs}");
}

#[tokio::test]
async fn the_jwt_never_appears_in_logs() {
    const JWT: &str = "secret-jwt-123";
    install_log_capture();
    let (delegated, _) = scripted(Err(SfuGrantError::NotAdvertised));
    let (legacy, _) = scripted(Ok(grant_with_jwt(JWT)));
    let selector = SelectingGrant::new(delegated, legacy);

    let got = selector
        .grant(&grant_request())
        .await
        .expect("legacy grant");

    assert_eq!(got.jwt.expose(), JWT, "the caller still gets the token");
    let logs = captured_logs();
    assert!(logs.contains("legacy"), "logs were captured: {logs}");
    assert!(!logs.contains(JWT), "jwt leaked into logs: {logs}");
}
