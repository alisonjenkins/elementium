//! Sessions keep their secrets in a `SecretStore`, never anywhere else.

// The workspace's `expect_used` ban is aimed at the shipping paths, not at assertions.
#![allow(clippy::expect_used)]

use elementium_client::{
    AccountSession, AuthKind, SessionMeta, SessionRestoreError, SessionSaveError, SessionSecrets,
};
use elementium_platform::SecretSetError;
use elementium_platform::fake::FakeSecretStore;

fn session() -> AccountSession {
    AccountSession::new(
        SessionMeta {
            user_id: "@alice:example.org".into(),
            device_id: "DEVICE".into(),
            homeserver: "https://matrix.example.org".into(),
            auth_kind: AuthKind::Password,
            oauth_client_id: None,
        },
        SessionSecrets {
            access_token: "syt_secret_access".into(),
            refresh_token: Some("syr_secret_refresh".into()),
            store_passphrase: vec![1, 2, 3, 4],
        },
    )
}

#[tokio::test]
async fn save_then_restore_round_trips() {
    let store = FakeSecretStore::default();
    let original = session();
    original.save(&store).await.expect("save");
    let restored = AccountSession::restore(original.meta.clone(), &store)
        .await
        .expect("restore");
    assert_eq!(restored, original);
}

#[tokio::test]
async fn restore_without_secret_is_secret_missing() {
    let store = FakeSecretStore::default();
    let err = AccountSession::restore(session().meta, &store)
        .await
        .expect_err("no secret stored");
    assert!(
        matches!(err, SessionRestoreError::SecretMissing { .. }),
        "got {err:?}"
    );
}

#[tokio::test]
async fn store_failure_on_save_keeps_its_source() {
    let store = FakeSecretStore::default();
    store.set.set(SecretSetError::Locked);
    let err = session().save(&store).await.expect_err("store is locked");
    assert!(
        matches!(
            err,
            SessionSaveError::Store {
                source: SecretSetError::Locked,
                ..
            }
        ),
        "got {err:?}"
    );
    assert!(std::error::Error::source(&err).is_some());
}

#[tokio::test]
async fn sign_out_deletes_the_secret() {
    let store = FakeSecretStore::default();
    let s = session();
    s.save(&store).await.expect("save");
    let meta = s.meta.clone();
    s.sign_out(&store).await.expect("sign out");
    let err = AccountSession::restore(meta, &store)
        .await
        .expect_err("deleted");
    assert!(matches!(err, SessionRestoreError::SecretMissing { .. }));
}

#[test]
fn debug_never_shows_secrets() {
    let text = format!("{:?}", session());
    assert!(!text.contains("syt_secret_access"));
    assert!(!text.contains("syr_secret_refresh"));
}

#[test]
fn debug_output_redacts_every_secret() {
    let secrets = session().secrets;
    let shown = format!("{secrets:?}");
    for secret in ["syt_secret_access", "syr_secret_refresh", "1, 2, 3, 4"] {
        assert!(!shown.contains(secret), "Debug leaked a secret: {shown}");
    }
    assert!(shown.contains("SessionSecrets"), "{shown}");
    assert_eq!(shown.matches("<redacted>").count(), 3, "{shown}");
    let account = format!("{:?}", session());
    assert!(!account.contains("syt_secret_access"), "{account}");
}

#[tokio::test]
async fn secrets_are_stored_under_one_key_per_user() {
    use elementium_platform::SecretStore as _;
    let store = FakeSecretStore::default();
    session().save(&store).await.expect("save");
    let value = store
        .get("elementium.session.@alice:example.org")
        .await
        .expect("stored under the per-user key");
    let stored: SessionSecrets = serde_json::from_slice(value.expose()).expect("json");
    assert_eq!(stored, session().secrets);
}
