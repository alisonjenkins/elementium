//! Starting a direct message: refused for the account's own id, and a refused room creation is
//! reported rather than handed back as a room.

#![allow(clippy::expect_used)]
#![cfg(not(target_arch = "wasm32"))]

mod homeserver;

use elementium_client::{
    PasswordCredentials, SignedIn, StartDmError, sign_in_with_password, start_dm,
};
use elementium_platform::fake::FakeSecretStore;
use matrix_sdk::test_utils::mocks::MatrixMockServer;
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, ResponseTemplate};

async fn signed_in(server: &MatrixMockServer, store: &std::path::PathBuf) -> SignedIn {
    sign_in_with_password(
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
    .expect("sign in")
}

#[tokio::test]
async fn a_dm_with_yourself_is_refused() {
    let server = homeserver::password_homeserver("syt_dm_access", "DMDEV").await;
    let dir = tempfile::tempdir().expect("tempdir");
    let session = signed_in(&server, &dir.path().join("store")).await;

    let error = start_dm(&session, homeserver::USER_ID)
        .await
        .expect_err("own id");

    assert!(matches!(error, StartDmError::OwnUserId), "{error:?}");
}

#[tokio::test]
async fn a_refused_room_creation_is_reported() {
    let server = homeserver::password_homeserver("syt_dm_access", "DMDEV").await;
    Mock::given(method("POST"))
        .and(path("/_matrix/client/v3/createRoom"))
        .respond_with(ResponseTemplate::new(403).set_body_json(json!({
            "errcode": "M_FORBIDDEN",
            "error": "You are not allowed to create rooms",
        })))
        .mount(server.server())
        .await;
    let dir = tempfile::tempdir().expect("tempdir");
    let session = signed_in(&server, &dir.path().join("store")).await;

    let error = start_dm(&session, "@bob:example.org")
        .await
        .expect_err("refused");

    assert!(matches!(error, StartDmError::Request { .. }), "{error:?}");
}
