//! A saved session comes back on relaunch as a usable client, without a password.

// The workspace's `expect_used` ban is aimed at the shipping paths, not at assertions.
#![allow(clippy::expect_used)]
#![cfg(not(target_arch = "wasm32"))]

use elementium_client::{
    AccountSession, AuthKind, SessionMeta, SessionRestoreError, SessionSecrets, SignedIn,
};
use elementium_platform::SecretGetError;
use elementium_platform::fake::FakeSecretStore;
use matrix_sdk::test_utils::mocks::MatrixMockServer;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, ResponseTemplate};

const ACCESS_TOKEN: &str = "syt_restore_access";

fn session(homeserver: &str) -> AccountSession {
    AccountSession::new(
        SessionMeta {
            user_id: "@alice:example.org".into(),
            device_id: "RESTOREDEV".into(),
            homeserver: homeserver.into(),
            auth_kind: AuthKind::Password,
            oauth_client_id: None,
        },
        SessionSecrets {
            access_token: ACCESS_TOKEN.into(),
            refresh_token: None,
            store_passphrase: vec![0xAB; 32],
        },
    )
}

#[tokio::test]
async fn saved_session_restores_into_a_client_that_authenticates_without_a_password() {
    let server = MatrixMockServer::new().await;
    server.mock_versions().ok().mount().await;
    Mock::given(method("GET"))
        .and(path("/_matrix/client/v3/account/whoami"))
        .and(header("authorization", format!("Bearer {ACCESS_TOKEN}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "user_id": "@alice:example.org",
            "device_id": "RESTOREDEV",
        })))
        .expect(1)
        .mount(server.server())
        .await;

    let secrets = FakeSecretStore::default();
    let original = session(&server.uri());
    original.save(&secrets).await.expect("save");
    let dir = tempfile::tempdir().expect("tempdir");

    let signed_in = SignedIn::restore(original.meta.clone(), &secrets, &dir.path().to_path_buf())
        .await
        .expect("restore");

    assert_eq!(signed_in.session, original);
    assert!(signed_in.client.is_active(), "client holds a session");
    assert_eq!(
        signed_in
            .client
            .user_id()
            .map(ToString::to_string)
            .as_deref(),
        Some("@alice:example.org")
    );
    let whoami = signed_in
        .client
        .whoami()
        .await
        .expect("whoami with the stored token");
    assert_eq!(whoami.user_id.as_str(), "@alice:example.org");
}

#[tokio::test]
async fn the_store_is_opened_under_the_saved_passphrase() {
    let server = MatrixMockServer::new().await;
    let original = session(&server.uri());
    let dir = tempfile::tempdir().expect("tempdir");
    let location = dir.path().to_path_buf();

    drop(
        original
            .restore_client(&location)
            .await
            .expect("first restore"),
    );
    drop(
        original
            .restore_client(&location)
            .await
            .expect("second restore, same passphrase"),
    );

    let mut other = original;
    other.secrets.store_passphrase = vec![0xCD; 32];
    let err = other
        .restore_client(&location)
        .await
        .expect_err("a different passphrase cannot open the store");
    assert!(
        matches!(err, SessionRestoreError::Client { .. }),
        "got {err:?}"
    );
}

#[tokio::test]
async fn a_refused_store_read_is_a_store_error_not_a_missing_secret() {
    let secrets = FakeSecretStore::default();
    secrets.get.set(SecretGetError::Locked);
    let dir = tempfile::tempdir().expect("tempdir");
    let err = SignedIn::restore(
        session("https://matrix.example.org").meta,
        &secrets,
        &dir.path().to_path_buf(),
    )
    .await
    .expect_err("store is locked");
    assert!(
        matches!(
            err,
            SessionRestoreError::Store {
                source: SecretGetError::Locked,
                ..
            }
        ),
        "got {err:?}"
    );
}

#[tokio::test]
async fn a_missing_secret_is_secret_missing() {
    let secrets = FakeSecretStore::default();
    let dir = tempfile::tempdir().expect("tempdir");
    let err = SignedIn::restore(
        session("https://matrix.example.org").meta,
        &secrets,
        &dir.path().to_path_buf(),
    )
    .await
    .expect_err("nothing stored");
    assert!(
        matches!(err, SessionRestoreError::SecretMissing { .. }),
        "got {err:?}"
    );
}
