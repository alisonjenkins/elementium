//! A session the homeserver ends keeps its room keys for the next sign-in of the same account.
//!
//! Seen 2026-11-30: a failed token refresh ended the session, the store was wiped with every
//! room key in it, and the next sign-in was a new device that could read nothing sent before
//! it existed until the recovery key was entered again.

// The workspace's `expect_used` ban is aimed at the shipping paths, not at assertions.
#![allow(clippy::expect_used)]
#![cfg(not(target_arch = "wasm32"))]

use std::path::PathBuf;

use elementium_client::{
    AccountSession, AuthKind, CarriedOver, SessionMeta, SessionSecrets, SignedIn,
    carry_over_room_keys, retire_ended_session,
};
use elementium_platform::fake::FakeSecretStore;
use matrix_sdk::ruma::room_id;
use matrix_sdk::test_utils::mocks::MatrixMockServer;

fn session(homeserver: &str, user_id: &str, device_id: &str, passphrase: u8) -> AccountSession {
    AccountSession::new(
        SessionMeta {
            user_id: user_id.into(),
            device_id: device_id.into(),
            homeserver: homeserver.into(),
            auth_kind: AuthKind::Password,
            oauth_client_id: None,
        },
        SessionSecrets {
            access_token: format!("syt_{device_id}"),
            refresh_token: None,
            store_passphrase: vec![passphrase; 32],
        },
    )
}

async fn signed_in(
    session: &AccountSession,
    secrets: &FakeSecretStore,
    store: &PathBuf,
) -> SignedIn {
    session.save(secrets).await.expect("save");
    SignedIn::restore(session.meta.clone(), secrets, store)
        .await
        .expect("restore")
}

/// Make a room key on `signed_in`'s device, as sending in an encrypted room would.
async fn make_room_key(signed_in: &SignedIn) -> String {
    let guard = signed_in.client.olm_machine_for_testing().await;
    let machine = guard.as_ref().expect("an Olm machine");
    let room = room_id!("!room:example.org");
    machine
        .share_room_key(
            room,
            std::iter::empty(),
            matrix_sdk_base::crypto::EncryptionSettings::default(),
        )
        .await
        .expect("share");
    let keys = machine
        .store()
        .export_room_keys(|_| true)
        .await
        .expect("export");
    drop(guard);
    keys.into_iter().next().expect("one key").session_id
}

async fn room_key_ids(signed_in: &SignedIn) -> Vec<String> {
    let guard = signed_in.client.olm_machine_for_testing().await;
    let machine = guard.as_ref().expect("an Olm machine");
    let keys = machine
        .store()
        .export_room_keys(|_| true)
        .await
        .expect("export");
    drop(guard);
    keys.into_iter().map(|key| key.session_id).collect()
}

#[tokio::test]
async fn the_next_sign_in_of_the_same_account_gets_the_ended_sessions_room_keys() {
    let server = MatrixMockServer::new().await;
    server.mock_versions().ok().mount().await;
    let secrets = FakeSecretStore::default();
    let dir = tempfile::tempdir().expect("tempdir");
    let store = dir.path().join("store");
    let old = signed_in(
        &session(&server.uri(), "@alice:example.org", "OLDDEV", 0xAA),
        &secrets,
        &store,
    )
    .await;
    let key = make_room_key(&old).await;

    retire_ended_session(old, &secrets, &store)
        .await
        .expect("retire");
    assert!(!store.exists(), "the next sign-in starts with a new store");

    let new = signed_in(
        &session(&server.uri(), "@alice:example.org", "NEWDEV", 0xBB),
        &secrets,
        &store,
    )
    .await;
    let carried = carry_over_room_keys(&new, &secrets, &store).await;

    assert_eq!(
        carried,
        CarriedOver::RoomKeys {
            imported: 1,
            total: 1
        }
    );
    assert_eq!(room_key_ids(&new).await, vec![key]);
    assert_eq!(
        carry_over_room_keys(&new, &secrets, &store).await,
        CarriedOver::Nothing,
        "the ended session's store is gone once its keys are carried over"
    );
    let leftovers: Vec<_> = std::fs::read_dir(dir.path())
        .expect("read dir")
        .filter_map(Result::ok)
        .map(|entry| entry.file_name())
        .filter(|name| name != "store")
        .collect();
    assert!(leftovers.is_empty(), "left behind: {leftovers:?}");
}

#[tokio::test]
async fn another_accounts_ended_session_is_wiped_not_carried_over() {
    let server = MatrixMockServer::new().await;
    server.mock_versions().ok().mount().await;
    let secrets = FakeSecretStore::default();
    let dir = tempfile::tempdir().expect("tempdir");
    let store = dir.path().join("store");
    let old = signed_in(
        &session(&server.uri(), "@alice:example.org", "OLDDEV", 0xAA),
        &secrets,
        &store,
    )
    .await;
    make_room_key(&old).await;
    retire_ended_session(old, &secrets, &store)
        .await
        .expect("retire");

    let bob = signed_in(
        &session(&server.uri(), "@bob:example.org", "BOBDEV", 0xBB),
        &secrets,
        &store,
    )
    .await;

    assert_eq!(
        carry_over_room_keys(&bob, &secrets, &store).await,
        CarriedOver::OtherAccount
    );
    assert!(room_key_ids(&bob).await.is_empty());
    assert_eq!(
        carry_over_room_keys(&bob, &secrets, &store).await,
        CarriedOver::Nothing
    );
}

#[tokio::test]
async fn a_retired_session_no_longer_restores() {
    let server = MatrixMockServer::new().await;
    server.mock_versions().ok().mount().await;
    let secrets = FakeSecretStore::default();
    let dir = tempfile::tempdir().expect("tempdir");
    let store = dir.path().join("store");
    let original = session(&server.uri(), "@alice:example.org", "OLDDEV", 0xAA);
    let old = signed_in(&original, &secrets, &store).await;

    retire_ended_session(old, &secrets, &store)
        .await
        .expect("retire");

    assert!(
        SignedIn::restore(original.meta, &secrets, &store)
            .await
            .is_err(),
        "its tokens are dead, so the saved session is gone"
    );
}
