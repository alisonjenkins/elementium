//! Mock homeserver pieces shared by the sign-in tests.

#![allow(dead_code, clippy::expect_used)]

use matrix_sdk::test_utils::mocks::MatrixMockServer;
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, ResponseTemplate};

pub const USER_ID: &str = "@alice:example.org";

/// A homeserver that accepts the password login and hands out `access_token`.
pub async fn password_homeserver(access_token: &str, device_id: &str) -> MatrixMockServer {
    let server = MatrixMockServer::new().await;
    server.mock_versions().ok().mount().await;
    Mock::given(method("POST"))
        .and(path("/_matrix/client/v3/login"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": access_token,
            "device_id": device_id,
            "user_id": USER_ID,
        })))
        .mount(server.server())
        .await;
    server
}

/// A homeserver that refuses every password login.
pub async fn refusing_homeserver() -> MatrixMockServer {
    let server = MatrixMockServer::new().await;
    server.mock_versions().ok().mount().await;
    Mock::given(method("POST"))
        .and(path("/_matrix/client/v3/login"))
        .respond_with(ResponseTemplate::new(403).set_body_json(json!({
            "errcode": "M_FORBIDDEN",
            "error": "Invalid username or password",
        })))
        .mount(server.server())
        .await;
    server
}

/// A homeserver whose logout endpoint fails.
pub async fn failing_logout(server: &MatrixMockServer) {
    Mock::given(method("POST"))
        .and(path("/_matrix/client/v3/logout"))
        .respond_with(ResponseTemplate::new(500).set_body_json(json!({
            "errcode": "M_UNKNOWN",
            "error": "boom",
        })))
        .mount(server.server())
        .await;
}

/// Expect exactly `times` logout requests on `server`.
pub async fn expect_logouts(server: &MatrixMockServer, times: u64) {
    Mock::given(method("POST"))
        .and(path("/_matrix/client/v3/logout"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .expect(times)
        .mount(server.server())
        .await;
}
