//! Fetching media: a homeserver that has no such file is an error, never empty bytes.

#![allow(clippy::expect_used)]
#![cfg(not(target_arch = "wasm32"))]

mod homeserver;

use elementium_client::{
    Media, MediaError, MediaSize, PasswordCredentials, fetch_media, sign_in_with_password,
};
use elementium_platform::fake::FakeSecretStore;
use serde_json::json;
use wiremock::matchers::method;
use wiremock::{Mock, ResponseTemplate};

#[tokio::test]
async fn missing_media_is_an_error_naming_the_file() {
    let server = homeserver::password_homeserver("syt_media_access", "MEDIADEV").await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(404).set_body_json(json!({
            "errcode": "M_NOT_FOUND",
            "error": "Not found",
        })))
        .mount(server.server())
        .await;
    let dir = tempfile::tempdir().expect("tempdir");
    let session = sign_in_with_password(
        &PasswordCredentials {
            homeserver: &server.uri(),
            username: "alice",
            password: "hunter2",
        },
        "Elementium",
        &FakeSecretStore::default(),
        &dir.path().join("store"),
    )
    .await
    .expect("sign in");

    let error = fetch_media(
        &session,
        &Media::plain("mxc://example.org/missing"),
        MediaSize::Full,
    )
    .await
    .expect_err("not found");

    let MediaError::Fetch { key, .. } = error;
    assert_eq!(key, "mxc://example.org/missing");
}
