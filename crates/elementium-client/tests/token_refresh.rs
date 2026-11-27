//! A restored session whose access token has expired trades its refresh token for new tokens.

// The workspace's `expect_used` ban is aimed at the shipping paths, not at assertions.
#![allow(clippy::expect_used)]
#![cfg(not(target_arch = "wasm32"))]

use elementium_client::{AccountSession, AuthKind, SessionMeta, SessionSecrets, SignedIn};
use elementium_platform::fake::FakeSecretStore;
use matrix_sdk::test_utils::mocks::MatrixMockServer;
use wiremock::matchers::{body_json, header, method, path};
use wiremock::{Mock, ResponseTemplate};

const OLD_ACCESS: &str = "syt_old_access";
const OLD_REFRESH: &str = "syr_old_refresh";
const NEW_ACCESS: &str = "syt_new_access";
const NEW_REFRESH: &str = "syr_new_refresh";

fn session(homeserver: &str) -> AccountSession {
    AccountSession::new(
        SessionMeta {
            user_id: "@alice:example.org".into(),
            device_id: "REFRESHDEV".into(),
            homeserver: homeserver.into(),
            auth_kind: AuthKind::Password,
            oauth_client_id: None,
        },
        SessionSecrets {
            access_token: OLD_ACCESS.into(),
            refresh_token: Some(OLD_REFRESH.into()),
            store_passphrase: vec![0xAB; 32],
        },
    )
}

/// The homeserver rejects the old access token and accepts the refresh and the new one.
async fn mount_expired_then_refreshable(server: &MatrixMockServer) {
    server.mock_versions().ok().mount().await;
    Mock::given(method("GET"))
        .and(path("/_matrix/client/v3/account/whoami"))
        .and(header("authorization", format!("Bearer {OLD_ACCESS}")))
        .respond_with(ResponseTemplate::new(401).set_body_json(serde_json::json!({
            "errcode": "M_UNKNOWN_TOKEN",
            "error": "Token is not active",
            "soft_logout": true,
        })))
        .mount(server.server())
        .await;
    Mock::given(method("POST"))
        .and(path("/_matrix/client/v3/refresh"))
        .and(body_json(serde_json::json!({ "refresh_token": OLD_REFRESH })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": NEW_ACCESS,
            "refresh_token": NEW_REFRESH,
            "expires_in_ms": 300_000,
        })))
        .expect(1)
        .mount(server.server())
        .await;
    Mock::given(method("GET"))
        .and(path("/_matrix/client/v3/account/whoami"))
        .and(header("authorization", format!("Bearer {NEW_ACCESS}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "user_id": "@alice:example.org",
            "device_id": "REFRESHDEV",
        })))
        .mount(server.server())
        .await;
}

#[tokio::test]
async fn an_expired_access_token_is_refreshed_and_the_request_retried() {
    let server = MatrixMockServer::new().await;
    mount_expired_then_refreshable(&server).await;
    let secrets = FakeSecretStore::default();
    let original = session(&server.uri());
    original.save(&secrets).await.expect("save");
    let dir = tempfile::tempdir().expect("tempdir");

    let signed_in = SignedIn::restore(original.meta.clone(), &secrets, &dir.path().to_path_buf())
        .await
        .expect("restore");

    let whoami = signed_in.client.whoami().await.expect("whoami after refresh");
    assert_eq!(whoami.user_id.as_str(), "@alice:example.org");
    let tokens = signed_in.client.session_tokens().expect("tokens");
    assert_eq!(tokens.access_token, NEW_ACCESS);
    assert_eq!(tokens.refresh_token.as_deref(), Some(NEW_REFRESH));
}
