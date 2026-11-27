//! A restored session whose access token has expired trades its refresh token for new tokens.

// The workspace's `expect_used` ban is aimed at the shipping paths, not at assertions.
#![allow(clippy::expect_used)]
#![cfg(not(target_arch = "wasm32"))]

use std::sync::Arc;

use elementium_client::{
    AccountSession, AuthKind, SessionEnded, SessionMeta, SessionSecrets, SessionWatch, SignedIn,
};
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
        .and(body_json(
            serde_json::json!({ "refresh_token": OLD_REFRESH }),
        ))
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

    let whoami = signed_in
        .client
        .whoami()
        .await
        .expect("whoami after refresh");
    assert_eq!(whoami.user_id.as_str(), "@alice:example.org");
    let tokens = signed_in.client.session_tokens().expect("tokens");
    assert_eq!(tokens.access_token, NEW_ACCESS);
    assert_eq!(tokens.refresh_token.as_deref(), Some(NEW_REFRESH));
}

/// Wait for `check` to hold; the watch task runs on its own.
async fn eventually(mut check: impl AsyncFnMut() -> bool) -> bool {
    for _ in 0..100 {
        if check().await {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    false
}

#[tokio::test]
async fn refreshed_tokens_are_saved_so_the_next_launch_can_use_them() {
    let server = MatrixMockServer::new().await;
    mount_expired_then_refreshable(&server).await;
    let secrets = Arc::new(FakeSecretStore::default());
    let original = session(&server.uri());
    original.save(&*secrets).await.expect("save");
    let dir = tempfile::tempdir().expect("tempdir");
    let signed_in = SignedIn::restore(original.meta.clone(), &*secrets, &dir.path().to_path_buf())
        .await
        .expect("restore");
    let _watch = SessionWatch::start(&signed_in, secrets.clone());

    signed_in
        .client
        .whoami()
        .await
        .expect("whoami after refresh");

    let meta = original.meta.clone();
    let store = Arc::clone(&secrets);
    assert!(
        eventually(async || {
            AccountSession::restore(meta.clone(), &*store)
                .await
                .is_ok_and(|saved| saved.secrets.access_token == NEW_ACCESS)
        })
        .await,
        "the refreshed tokens were never saved"
    );
    let saved = AccountSession::restore(original.meta, &*secrets)
        .await
        .expect("restore saved");
    assert_eq!(saved.secrets.refresh_token.as_deref(), Some(NEW_REFRESH));
    assert_eq!(
        saved.secrets.store_passphrase,
        original.secrets.store_passphrase
    );
}

#[tokio::test]
async fn a_failed_refresh_ends_the_session_and_keeps_the_saved_tokens() {
    let server = MatrixMockServer::new().await;
    server.mock_versions().ok().mount().await;
    let unknown_token = ResponseTemplate::new(401).set_body_json(serde_json::json!({
        "errcode": "M_UNKNOWN_TOKEN",
        "error": "Token is not active",
        "soft_logout": false,
    }));
    Mock::given(method("GET"))
        .and(path("/_matrix/client/v3/account/whoami"))
        .respond_with(unknown_token.clone())
        .mount(server.server())
        .await;
    Mock::given(method("POST"))
        .and(path("/_matrix/client/v3/refresh"))
        .respond_with(unknown_token)
        .mount(server.server())
        .await;
    let secrets = Arc::new(FakeSecretStore::default());
    let original = session(&server.uri());
    original.save(&*secrets).await.expect("save");
    let dir = tempfile::tempdir().expect("tempdir");
    let signed_in = SignedIn::restore(original.meta.clone(), &*secrets, &dir.path().to_path_buf())
        .await
        .expect("restore");
    let mut watch = SessionWatch::start(&signed_in, secrets.clone());

    signed_in
        .client
        .whoami()
        .await
        .expect_err("the token is dead");

    let mut ended = None;
    assert!(
        eventually(async || {
            ended = watch.try_ended();
            ended.is_some()
        })
        .await,
        "the session never reported its end"
    );
    assert_eq!(ended, Some(SessionEnded { soft_logout: false }));
    let saved = AccountSession::restore(original.meta.clone(), &*secrets)
        .await
        .expect("restore saved");
    assert_eq!(
        saved, original,
        "a dead session must not overwrite the saved secrets"
    );
}
