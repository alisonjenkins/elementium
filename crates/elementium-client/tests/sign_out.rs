//! Sign-out: server logout (best effort), the secret store, and the local store directory.

#![allow(clippy::expect_used)]
#![cfg(not(target_arch = "wasm32"))]

mod homeserver;

use elementium_client::{
    AccountSession, PasswordCredentials, SessionRestoreError, SignOutError, SignedIn,
    sign_in_with_password, sign_out,
};
use elementium_platform::SecretDeleteError;
use elementium_platform::fake::FakeSecretStore;
use matrix_sdk::test_utils::mocks::MatrixMockServer;

async fn signed_in(
    server: &MatrixMockServer,
    secrets: &FakeSecretStore,
    store: &std::path::PathBuf,
) -> SignedIn {
    sign_in_with_password(
        &PasswordCredentials {
            homeserver: &server.uri(),
            username: "alice",
            password: "hunter2",
        },
        "Elementium",
        secrets,
        store,
    )
    .await
    .expect("sign in")
}

#[tokio::test]
async fn sign_out_logs_out_clears_the_secret_and_wipes_the_store() {
    let server = homeserver::password_homeserver("syt_out_access", "OUTDEV").await;
    homeserver::expect_logouts(&server, 1).await;
    let secrets = FakeSecretStore::default();
    let dir = tempfile::tempdir().expect("tempdir");
    let store = dir.path().join("store");
    let session = signed_in(&server, &secrets, &store).await;
    let meta = session.session.meta.clone();
    assert!(store.exists());

    sign_out(session, &secrets, &store).await.expect("sign out");

    let restore = AccountSession::restore(meta, &secrets).await;
    assert!(matches!(
        restore,
        Err(SessionRestoreError::SecretMissing { .. })
    ));
    assert!(!store.exists(), "the local store directory is gone");
}

#[tokio::test]
async fn a_homeserver_that_refuses_the_logout_does_not_keep_the_session_alive_locally() {
    let server = homeserver::password_homeserver("syt_out_access", "OUTDEV").await;
    homeserver::failing_logout(&server).await;
    let secrets = FakeSecretStore::default();
    let dir = tempfile::tempdir().expect("tempdir");
    let store = dir.path().join("store");
    let session = signed_in(&server, &secrets, &store).await;
    let meta = session.session.meta.clone();

    sign_out(session, &secrets, &store)
        .await
        .expect("sign out anyway");

    assert!(matches!(
        AccountSession::restore(meta, &secrets).await,
        Err(SessionRestoreError::SecretMissing { .. })
    ));
    assert!(!store.exists());
}

#[tokio::test]
async fn a_secret_store_that_refuses_the_delete_is_reported_but_the_store_is_still_wiped() {
    let server = homeserver::password_homeserver("syt_out_access", "OUTDEV").await;
    homeserver::expect_logouts(&server, 1).await;
    let secrets = FakeSecretStore::default();
    let dir = tempfile::tempdir().expect("tempdir");
    let store = dir.path().join("store");
    let session = signed_in(&server, &secrets, &store).await;
    secrets.delete.set(SecretDeleteError::Locked);

    let err = sign_out(session, &secrets, &store)
        .await
        .expect_err("store is locked");

    assert!(matches!(err, SignOutError::Secret { .. }), "got {err:?}");
    assert!(
        !store.exists(),
        "without its passphrase the store is wiped anyway"
    );
}
