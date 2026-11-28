//! Creating a room: the request the homeserver receives and the id handed back.

#![allow(clippy::expect_used)]
#![cfg(not(target_arch = "wasm32"))]

mod homeserver;

use elementium_client::{
    CreateRoomError, NewRoom, PasswordCredentials, RoomPrivacy, SignedIn, create_room,
    sign_in_with_password,
};
use elementium_platform::fake::FakeSecretStore;
use matrix_sdk::test_utils::mocks::MatrixMockServer;
use serde_json::json;
use wiremock::matchers::{body_partial_json, method, path};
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
async fn a_private_room_is_created_encrypted_and_its_id_returned() {
    let server = homeserver::password_homeserver("syt_room_access", "ROOMDEV").await;
    Mock::given(method("POST"))
        .and(path("/_matrix/client/v3/createRoom"))
        .and(body_partial_json(json!({
            "name": "Team",
            "preset": "private_chat",
            "initial_state": [{ "type": "m.room.encryption", "state_key": "" }],
        })))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({ "room_id": "!team:example.org" })),
        )
        .expect(1)
        .mount(server.server())
        .await;
    let dir = tempfile::tempdir().expect("tempdir");
    let session = signed_in(&server, &dir.path().join("store")).await;

    let room = NewRoom {
        name: "Team".into(),
        privacy: RoomPrivacy::Private,
        ..NewRoom::default()
    };
    let room_id = create_room(&session, &room).await.expect("created");

    assert_eq!(room_id, "!team:example.org");
}

#[tokio::test]
async fn a_refused_request_is_reported() {
    let server = homeserver::password_homeserver("syt_room_access", "ROOMDEV").await;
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

    let room = NewRoom {
        name: "Team".into(),
        ..NewRoom::default()
    };
    let error = create_room(&session, &room).await.expect_err("refused");

    assert!(
        matches!(error, CreateRoomError::Request { .. }),
        "{error:?}"
    );
}
