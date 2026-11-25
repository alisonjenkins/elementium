//! `CallMediaBackend::connect` gives each way joining an SFU can fail its own
//! `ConnectError`. Every test dials a loopback listener that this file controls, so the
//! real signalling code runs and no network is touched.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::error::Error as _;
use std::time::Duration;

use elementium_platform::{CallMediaBackend, ConnectError, SfuGrant};
use elementium_webrtc::LiveKitCallMedia;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const TOKEN: &str = "secret-grant-token-do-not-log";

fn grant(url: &str) -> SfuGrant {
    SfuGrant {
        url: url.to_owned(),
        token: TOKEN.to_owned(),
    }
}

async fn connect(url: &str, timeout: Duration) -> Result<(), ConnectError> {
    LiveKitCallMedia::new(timeout)
        .connect(grant(url))
        .await
        .map(|_| ())
}

#[tokio::test]
async fn a_401_on_the_websocket_upgrade_is_unauthorized() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 2048];
        let _ = stream.read(&mut buf).await;
        stream
            .write_all(
                b"HTTP/1.1 401 Unauthorized\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
            )
            .await
            .unwrap();
    });

    let err = connect(&url, Duration::from_secs(5)).await.unwrap_err();
    assert!(matches!(err, ConnectError::Unauthorized), "got {err:?}");
}

#[tokio::test]
async fn a_refused_connection_is_unreachable_and_names_the_url_not_the_token() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    drop(listener);

    let err = connect(&url, Duration::from_secs(5)).await.unwrap_err();
    match &err {
        ConnectError::Unreachable { url: got, .. } => assert_eq!(got, &url),
        other => panic!("expected Unreachable, got {other:?}"),
    }
    assert!(err.source().is_some(), "the cause must be kept");
    assert!(!format!("{err:?} {err}").contains(TOKEN), "token leaked");
}

#[tokio::test]
async fn a_server_that_never_answers_times_out() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    let _held = tokio::spawn(async move {
        let (_stream, _) = listener.accept().await.unwrap();
        std::future::pending::<()>().await;
    });

    let err = connect(&url, Duration::from_millis(300)).await.unwrap_err();
    match &err {
        ConnectError::TimedOut { url: got } => assert_eq!(got, &url),
        other => panic!("expected TimedOut, got {other:?}"),
    }
}

#[tokio::test]
async fn a_socket_closed_before_the_join_response_is_a_signalling_failure() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        drop(ws);
    });

    let err = connect(&url, Duration::from_secs(5)).await.unwrap_err();
    assert!(
        matches!(err, ConnectError::Signalling { .. }),
        "got {err:?}"
    );
    assert!(err.source().is_some(), "the cause must be kept");
}

#[tokio::test]
async fn an_unsupported_url_scheme_is_a_signalling_failure() {
    let err = connect("ftp://sfu.invalid", Duration::from_secs(5))
        .await
        .unwrap_err();
    assert!(
        matches!(err, ConnectError::Signalling { .. }),
        "got {err:?}"
    );
}
