#![recursion_limit = "256"]
#![allow(clippy::panic, clippy::expect_used)]
//! The `HttpPort` adapter over the signed-in client: where the access token goes and where it
//! never does.

use elementium_client::{CallAccount, CallAccountError, CallKeyInbox, ClientHttp};
use elementium_matrixrtc::http::{HttpPort, HttpRequest, Method};
use matrix_sdk::Client;
use matrix_sdk::ruma::{device_id, user_id};
use matrix_sdk::test_utils::mocks::MatrixMockServer;
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const TOKEN: &str = "syt_secret_token";

async fn signed_in(server: &MatrixMockServer) -> Client {
    server
        .client_builder()
        .logged_in_with_token(
            TOKEN.to_owned(),
            user_id!("@alice:example.org").to_owned(),
            device_id!("DEVICE").to_owned(),
        )
        .build()
        .await
}

const fn request(url: String, authenticated: bool) -> HttpRequest {
    HttpRequest {
        method: Method::Get,
        url,
        authenticated,
        body: None,
    }
}

async fn echo_ok(server: &MockServer, route: &str) {
    Mock::given(path(route))
        .respond_with(ResponseTemplate::new(200).set_body_string("ok"))
        .mount(server)
        .await;
}

async fn auth_headers(server: &MockServer, route: &str) -> Vec<Option<String>> {
    server
        .received_requests()
        .await
        .expect("recording is on")
        .iter()
        .filter(|received| received.url.path() == route)
        .map(|received| {
            received
                .headers
                .get("authorization")
                .map(|value| value.to_str().expect("ascii").to_owned())
        })
        .collect()
}

#[tokio::test]
async fn authenticated_request_carries_the_bearer_token() {
    let server = MatrixMockServer::new().await;
    let client = signed_in(&server).await;
    echo_ok(server.server(), "/thing").await;
    let port = ClientHttp::new(client);

    let response = port
        .send(request(format!("{}/thing", server.uri()), true))
        .await
        .expect("sent");

    assert_eq!(response.status, 200);
    assert_eq!(response.body, b"ok");
    assert_eq!(
        auth_headers(server.server(), "/thing").await,
        vec![Some(format!("Bearer {TOKEN}"))]
    );
}

#[tokio::test]
async fn unauthenticated_request_carries_no_token() {
    let server = MatrixMockServer::new().await;
    let client = signed_in(&server).await;
    echo_ok(server.server(), "/thing").await;
    let port = ClientHttp::new(client);

    port.send(request(format!("{}/thing", server.uri()), false))
        .await
        .expect("sent");

    assert_eq!(auth_headers(server.server(), "/thing").await, vec![None]);
}

#[tokio::test]
async fn authenticated_request_to_another_origin_is_refused_and_not_sent() {
    let server = MatrixMockServer::new().await;
    let client = signed_in(&server).await;
    let foreign = MockServer::start().await;
    echo_ok(&foreign, "/sfu").await;
    let port = ClientHttp::new(client);

    let error = port
        .send(request(format!("{}/sfu?room=secret", foreign.uri()), true))
        .await
        .expect_err("refused");

    assert_eq!(error.host, "127.0.0.1");
    assert!(!error.reason.contains(TOKEN) && !error.reason.contains("secret"));
    assert!(
        foreign
            .received_requests()
            .await
            .expect("recording is on")
            .is_empty(),
        "nothing may reach the foreign origin"
    );
}

#[tokio::test]
async fn unauthenticated_request_to_another_origin_is_sent_without_a_token() {
    let server = MatrixMockServer::new().await;
    let client = signed_in(&server).await;
    let foreign = MockServer::start().await;
    echo_ok(&foreign, "/sfu").await;
    let port = ClientHttp::new(client);

    port.send(request(format!("{}/sfu", foreign.uri()), false))
        .await
        .expect("sent");

    assert_eq!(auth_headers(&foreign, "/sfu").await, vec![None]);
}

#[tokio::test]
async fn non_2xx_is_a_response_and_a_body_is_sent_as_json() {
    let server = MatrixMockServer::new().await;
    let client = signed_in(&server).await;
    Mock::given(method("PUT"))
        .and(path("/state"))
        .respond_with(ResponseTemplate::new(403).set_body_json(json!({"errcode": "M_FORBIDDEN"})))
        .mount(server.server())
        .await;
    let port = ClientHttp::new(client);

    let response = port
        .send(HttpRequest {
            method: Method::Put,
            url: format!("{}/state", server.uri()),
            authenticated: true,
            body: Some(json!({"a": 1})),
        })
        .await
        .expect("a 403 is a response");

    assert_eq!(response.status, 403);
    assert!(String::from_utf8_lossy(&response.body).contains("M_FORBIDDEN"));
    let received = server.server().received_requests().await.expect("on");
    let put = received
        .iter()
        .find(|received| received.url.path() == "/state")
        .expect("the PUT arrived");
    assert_eq!(put.body, br#"{"a":1}"#);
    assert_eq!(
        put.headers
            .get("content-type")
            .and_then(|value| value.to_str().ok()),
        Some("application/json")
    );
}

#[tokio::test]
async fn connection_failure_reports_the_host_only() {
    let server = MatrixMockServer::new().await;
    let client = signed_in(&server).await;
    let closed = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port_number = closed.local_addr().expect("addr").port();
    drop(closed);
    let port = ClientHttp::new(client);

    let error = port
        .send(request(
            format!("http://127.0.0.1:{port_number}/path?secret=1"),
            false,
        ))
        .await
        .expect_err("nothing listens");

    assert_eq!(error.host, "127.0.0.1");
    let text = error.to_string();
    assert!(
        !text.contains("secret")
            && !text.contains("/path")
            && !text.contains(&port_number.to_string()),
        "{text}"
    );
}

#[tokio::test]
async fn call_account_carries_the_signed_in_identity_and_a_working_adapter() {
    let server = MatrixMockServer::new().await;
    let client = signed_in(&server).await;
    echo_ok(server.server(), "/thing").await;

    let account =
        CallAccount::from_client(&client, CallKeyInbox::start(&client)).expect("signed in");

    assert_eq!(account.user_id, "@alice:example.org");
    assert_eq!(account.device_id, "DEVICE");
    assert_eq!(account.homeserver.trim_end_matches('/'), server.uri());
    account
        .http
        .send(request(format!("{}/thing", server.uri()), true))
        .await
        .expect("sent");
    assert_eq!(
        auth_headers(server.server(), "/thing").await,
        vec![Some(format!("Bearer {TOKEN}"))]
    );
}

#[tokio::test]
async fn call_account_needs_a_signed_in_client() {
    let server = MatrixMockServer::new().await;
    let client = server.client_builder().unlogged().build().await;

    let error =
        CallAccount::from_client(&client, CallKeyInbox::start(&client)).expect_err("not signed in");

    assert_eq!(error, CallAccountError::NotSignedIn);
}
