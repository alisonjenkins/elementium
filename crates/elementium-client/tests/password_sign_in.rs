//! Password sign-in against a mock homeserver.

#![allow(clippy::expect_used, clippy::panic)]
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

/// The directories beside `store` that a sign-in moved an older store into.
fn set_aside_stores(store: &std::path::Path) -> Vec<std::path::PathBuf> {
    let name = store
        .file_name()
        .expect("name")
        .to_string_lossy()
        .into_owned();
    let mut found: Vec<_> = std::fs::read_dir(store.parent().expect("parent"))
        .expect("read dir")
        .map(|entry| entry.expect("entry").path())
        .filter(|path| {
            path.file_name().is_some_and(|n| {
                n.to_string_lossy()
                    .starts_with(&format!("{name}.replaced-"))
            })
        })
        .collect();
    found.sort();
    found
}

/// A fresh sign-in where an earlier session's store still sits, encrypted with a passphrase
/// this sign-in does not have. It used to fail opening that store ("Failed to initialize the
/// store cipher"), shown as "Could not reach a Matrix server". The old store is moved aside,
/// not deleted: it holds the earlier device's keys.
#[tokio::test]
async fn a_sign_in_over_an_earlier_sessions_store_moves_that_store_aside() {
    let server = homeserver::password_homeserver("syt_pw_access", "PWDEV").await;
    let secrets = FakeSecretStore::default();
    let dir = tempfile::tempdir().expect("tempdir");
    let store = dir.path().join("store");
    let earlier =
        sign_in_with_password(&credentials(&server.uri()), "Elementium", &secrets, &store)
            .await
            .expect("earlier sign-in");
    drop(earlier);

    let again = sign_in_with_password(&credentials(&server.uri()), "Elementium", &secrets, &store)
        .await
        .expect("a sign-in over the old store works");
    assert!(again.client.is_active());

    let aside = set_aside_stores(&store);
    let [earlier_store] = aside.as_slice() else {
        panic!("the earlier store is kept beside the new one: {aside:?}");
    };
    assert!(
        std::fs::read_dir(earlier_store)
            .expect("set-aside store")
            .next()
            .is_some(),
        "the earlier store's files moved with it"
    );
}

/// A failed sign-in leaves the earlier store exactly where it was, so the saved session it
/// belongs to can still be restored.
#[tokio::test]
async fn a_failed_sign_in_puts_the_earlier_store_back() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = dir.path().join("store");
    std::fs::create_dir_all(&store).expect("mkdir");
    std::fs::write(store.join("matrix-sdk-crypto.sqlite3"), b"earlier keys").expect("write");

    let server = homeserver::refusing_homeserver().await;
    let secrets = FakeSecretStore::default();
    sign_in_with_password(&credentials(&server.uri()), "Elementium", &secrets, &store)
        .await
        .expect_err("wrong password");

    assert_eq!(
        std::fs::read(store.join("matrix-sdk-crypto.sqlite3")).expect("still there"),
        b"earlier keys"
    );
    assert!(
        set_aside_stores(&store).is_empty(),
        "{:?}",
        set_aside_stores(&store)
    );
}
