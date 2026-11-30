//! `KeyringBackend` against a real Secret Service daemon over D-Bus.
//!
//! Ignored by default: it needs a session bus with an unlocked Secret Service
//! (gnome-keyring, `KeePassXC`, ...). Run it with `just keyring-live`, which starts a
//! throwaway session bus and gnome-keyring. The in-memory tests elsewhere in this
//! directory cover the backend's logic. This one covers the transport, which is the
//! part the mocks cannot reach.
//!
//! Both a plain thread and a tokio worker are covered, because the keyring's sync API
//! blocks on D-Bus internally. A transport that needs, or refuses, an ambient async
//! runtime would pass one of these and fail the other.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use elementium_keyring::SecretStore;
use elementium_keyring::keyring_backend::KeyringBackend;

fn round_trip(service: &'static str) {
    let backend = KeyringBackend::try_new_with_service(service).expect("open the Secret Service");
    let key = "mx_access_token";
    backend.set(key, "s3cret value").expect("set");
    assert_eq!(
        backend.get(key).expect("get").as_deref(),
        Some("s3cret value")
    );
    backend.delete(key).expect("delete");
    assert_eq!(backend.get(key).expect("get after delete"), None);
}

#[test]
#[ignore = "needs a Secret Service daemon: run `just keyring-live`"]
fn a_secret_round_trips_through_the_secret_service_from_a_plain_thread() {
    round_trip("com.alisonjenkins.photon.test.plain");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a Secret Service daemon: run `just keyring-live`"]
async fn a_secret_round_trips_through_the_secret_service_from_a_tokio_worker() {
    round_trip("com.alisonjenkins.photon.test.tokio");
}
