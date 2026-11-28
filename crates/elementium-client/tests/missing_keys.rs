//! A signed-in session asks for the room keys it is missing.
//!
//! Without key requests a message whose key never reached this device stays unreadable for
//! good, even when another of the user's own devices holds the key and would forward it.

// The workspace's `expect_used` ban is aimed at the shipping paths, not at assertions.
#![allow(clippy::expect_used)]
#![cfg(not(target_arch = "wasm32"))]

use elementium_client::{AccountSession, AuthKind, SessionMeta, SessionSecrets, SignedIn};
use elementium_platform::fake::FakeSecretStore;
use matrix_sdk::test_utils::mocks::MatrixMockServer;

fn session(homeserver: &str) -> AccountSession {
    AccountSession::new(
        SessionMeta {
            user_id: "@alice:example.org".into(),
            device_id: "KEYSDEV".into(),
            homeserver: homeserver.into(),
            auth_kind: AuthKind::Password,
            oauth_client_id: None,
        },
        SessionSecrets {
            access_token: "syt_keys_access".into(),
            refresh_token: None,
            store_passphrase: vec![0xCD; 32],
        },
    )
}

#[tokio::test]
async fn a_signed_in_session_requests_and_accepts_forwarded_room_keys() {
    let server = MatrixMockServer::new().await;
    server.mock_versions().ok().mount().await;
    let secrets = FakeSecretStore::default();
    let original = session(&server.uri());
    original.save(&secrets).await.expect("save");
    let dir = tempfile::tempdir().expect("tempdir");

    let signed_in = SignedIn::restore(original.meta.clone(), &secrets, &dir.path().to_path_buf())
        .await
        .expect("restore");

    let (requests, forwarding) = {
        let guard = signed_in.client.olm_machine_for_testing().await;
        let machine = guard
            .as_ref()
            .expect("a signed-in client has an Olm machine");
        let enabled = (
            machine.are_room_key_requests_enabled(),
            machine.is_room_key_forwarding_enabled(),
        );
        drop(guard);
        enabled
    };
    assert!(
        requests,
        "a missing room key is requested from the user's other devices"
    );
    assert!(
        forwarding,
        "a key another of the user's verified devices asks for is shared with it"
    );
}
