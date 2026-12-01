//! Answering an invite: rooms the account does not know are refused before anything is sent.

#![allow(clippy::expect_used)]
#![cfg(not(target_arch = "wasm32"))]

mod homeserver;

use elementium_client::{
    InviteError, PasswordCredentials, SignedIn, accept_invite, decline_invite,
    sign_in_with_password,
};
use elementium_platform::fake::FakeSecretStore;

async fn signed_in(
    store: &std::path::PathBuf,
) -> (matrix_sdk::test_utils::mocks::MatrixMockServer, SignedIn) {
    let server = homeserver::password_homeserver("syt_invite_access", "INVITEDEV").await;
    let session = sign_in_with_password(
        &PasswordCredentials {
            homeserver: &server.uri(),
            username: "alice",
            password: "hunter2",
        },
        "Elementium",
        &FakeSecretStore::default(),
        store,
    )
    .await
    .expect("sign in");
    (server, session)
}

#[tokio::test]
async fn accepting_an_unknown_room_is_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (_server, session) = signed_in(&dir.path().join("store")).await;

    let error = accept_invite(&session, "!unknown:example.org")
        .await
        .expect_err("no such room");

    assert!(
        matches!(error, InviteError::UnknownRoom { .. }),
        "{error:?}"
    );
}

#[tokio::test]
async fn declining_a_malformed_room_id_is_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (_server, session) = signed_in(&dir.path().join("store")).await;

    let error = decline_invite(&session, "not a room")
        .await
        .expect_err("bad id");

    assert!(
        matches!(error, InviteError::InvalidRoomId { .. }),
        "{error:?}"
    );
}
