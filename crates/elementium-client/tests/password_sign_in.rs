//! Password sign-in against a mock homeserver.

#![allow(clippy::expect_used)]
#![cfg(not(target_arch = "wasm32"))]

mod homeserver;

use elementium_client::{
    AccountSession, AuthKind, PasswordCredentials, PasswordSignInError, SessionRestoreError,
    SignedIn, sign_in_with_password,
};
use elementium_platform::SecretSetError;
use elementium_platform::fake::FakeSecretStore;

const PASSWORD: &str = "correct horse battery staple";

const fn credentials(homeserver: &str) -> PasswordCredentials<'_> {
    PasswordCredentials {
        homeserver,
        username: "alice",
        password: PASSWORD,
    }
}

#[tokio::test]
async fn sign_in_saves_a_session_that_restores_without_the_password() {
    let server = homeserver::password_homeserver("syt_pw_access", "PWDEV").await;
    let secrets = FakeSecretStore::default();
    let dir = tempfile::tempdir().expect("tempdir");
    let store = dir.path().join("store");

    let signed_in =
        sign_in_with_password(&credentials(&server.uri()), "Elementium", &secrets, &store)
            .await
            .expect("sign in");

    let meta = &signed_in.session.meta;
    assert_eq!(meta.user_id, homeserver::USER_ID);
    assert_eq!(meta.device_id, "PWDEV");
    assert_eq!(meta.homeserver, server.uri());
    assert_eq!(meta.auth_kind, AuthKind::Password);
    assert_eq!(signed_in.session.secrets.access_token, "syt_pw_access");
    assert!(signed_in.client.is_active());

    drop(signed_in.client);
    let restored = SignedIn::restore(meta.clone(), &secrets, &store)
        .await
        .expect("restore after sign-in, no password involved");
    assert_eq!(restored.session.secrets, signed_in.session.secrets);
    assert!(restored.client.is_active());
}

#[tokio::test]
async fn every_sign_in_draws_a_fresh_store_passphrase() {
    let server = homeserver::password_homeserver("syt_pw_access", "PWDEV").await;
    let secrets = FakeSecretStore::default();
    let dir = tempfile::tempdir().expect("tempdir");
    let first = sign_in_with_password(
        &credentials(&server.uri()),
        "Elementium",
        &secrets,
        &dir.path().join("a"),
    )
    .await
    .expect("first");
    let second = sign_in_with_password(
        &credentials(&server.uri()),
        "Elementium",
        &secrets,
        &dir.path().join("b"),
    )
    .await
    .expect("second");
    let a = &first.session.secrets.store_passphrase;
    let b = &second.session.secrets.store_passphrase;
    assert_eq!(a.len(), 32);
    assert_ne!(a, b);
    assert!(a.iter().any(|byte| *byte != 0));
}

#[tokio::test]
async fn a_refused_password_is_rejected_and_leaves_nothing_behind() {
    let server = homeserver::refusing_homeserver().await;
    let secrets = FakeSecretStore::default();
    let dir = tempfile::tempdir().expect("tempdir");
    let store = dir.path().join("store");

    let err = sign_in_with_password(&credentials(&server.uri()), "Elementium", &secrets, &store)
        .await
        .expect_err("wrong password");

    assert!(
        matches!(err, PasswordSignInError::Rejected { .. }),
        "got {err:?}"
    );
    assert!(
        !store.exists(),
        "the store directory this attempt created is removed"
    );
    let restore = AccountSession::restore(
        elementium_client::SessionMeta {
            user_id: homeserver::USER_ID.into(),
            device_id: "PWDEV".into(),
            homeserver: server.uri(),
            auth_kind: AuthKind::Password,
            oauth_client_id: None,
        },
        &secrets,
    )
    .await;
    assert!(matches!(
        restore,
        Err(SessionRestoreError::SecretMissing { .. })
    ));
}

#[tokio::test]
async fn when_the_secret_cannot_be_saved_the_new_device_is_logged_out_again() {
    let server = homeserver::password_homeserver("syt_pw_access", "PWDEV").await;
    homeserver::expect_logouts(&server, 1).await;
    let secrets = FakeSecretStore::default();
    secrets.set.set(SecretSetError::Locked);
    let dir = tempfile::tempdir().expect("tempdir");
    let store = dir.path().join("store");

    let err = sign_in_with_password(&credentials(&server.uri()), "Elementium", &secrets, &store)
        .await
        .expect_err("store is locked");

    assert!(
        matches!(err, PasswordSignInError::Save { .. }),
        "got {err:?}"
    );
    assert!(!store.exists());
}

#[test]
fn credentials_debug_hides_the_password() {
    let text = format!("{:?}", credentials("https://matrix.example.org"));
    assert!(!text.contains(PASSWORD));
}
