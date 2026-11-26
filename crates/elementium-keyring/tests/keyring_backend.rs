//! `KeyringBackend` against an in-memory credential store, never the OS keyring or D-Bus.
//!
//! The `keyring` crate routes every `Entry` through one process-wide credential builder. This
//! file installs an in-memory builder before any entry is made, so every read, write and delete
//! lands in a `HashMap` owned by the test. Each test binary is its own process, so the builder
//! never leaks into another test file.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex, Once, OnceLock};

use elementium_keyring::SecretStore;
use elementium_keyring::keyring_backend::KeyringBackend;
use keyring::credential::{Credential, CredentialApi, CredentialBuilder, CredentialBuilderApi};

type Store = Arc<Mutex<HashMap<(String, String), Vec<u8>>>>;

/// One credential handle onto the shared map. Entries are looked up by service and user.
struct MemCredential {
    store: Store,
    service: String,
    user: String,
}

impl MemCredential {
    fn slot(&self) -> (String, String) {
        (self.service.clone(), self.user.clone())
    }
}

impl CredentialApi for MemCredential {
    fn set_secret(&self, secret: &[u8]) -> keyring::Result<()> {
        self.store
            .lock()
            .expect("store lock")
            .insert(self.slot(), secret.to_vec());
        Ok(())
    }

    fn get_secret(&self) -> keyring::Result<Vec<u8>> {
        self.store
            .lock()
            .expect("store lock")
            .get(&self.slot())
            .cloned()
            .ok_or(keyring::Error::NoEntry)
    }

    fn delete_credential(&self) -> keyring::Result<()> {
        let removed = self.store.lock().expect("store lock").remove(&self.slot());
        match removed {
            Some(_) => Ok(()),
            None => Err(keyring::Error::NoEntry),
        }
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

struct MemBuilder {
    store: Store,
}

impl CredentialBuilderApi for MemBuilder {
    fn build(
        &self,
        _target: Option<&str>,
        service: &str,
        user: &str,
    ) -> keyring::Result<Box<Credential>> {
        Ok(Box::new(MemCredential {
            store: Arc::clone(&self.store),
            service: service.to_owned(),
            user: user.to_owned(),
        }))
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

static INSTALL: Once = Once::new();

/// The probe writes one shared key, so it runs once per process. Parallel tests would
/// otherwise race each other's probe entry.
static BACKEND: OnceLock<KeyringBackend> = OnceLock::new();

/// Install the in-memory builder once for this process, before any test makes an entry.
fn backend() -> &'static KeyringBackend {
    INSTALL.call_once(|| {
        let builder: Box<CredentialBuilder> = Box::new(MemBuilder {
            store: Arc::new(Mutex::new(HashMap::new())),
        });
        keyring::set_default_credential_builder(builder);
    });
    BACKEND.get_or_init(|| {
        KeyringBackend::try_new_with_service("elementium-keyring-test").expect("fake keyring probe")
    })
}

#[test]
fn probe_succeeds_against_the_fake_and_leaves_nothing_behind() {
    let backend = backend();
    assert_eq!(backend.get("__elementium_test").unwrap(), None);
}

#[test]
fn set_then_get_round_trips_the_exact_value() {
    let backend = backend();
    backend.set("mx_round_trip", "syt_value_one").unwrap();
    assert_eq!(
        backend.get("mx_round_trip").unwrap(),
        Some("syt_value_one".to_owned())
    );
}

#[test]
fn get_of_an_unknown_key_is_none_not_an_empty_value() {
    let backend = backend();
    assert_eq!(backend.get("mx_never_set").unwrap(), None);
}

#[test]
fn set_overwrites_and_get_returns_the_latest_value() {
    let backend = backend();
    backend.set("mx_overwrite", "first").unwrap();
    backend.set("mx_overwrite", "second").unwrap();
    assert_eq!(
        backend.get("mx_overwrite").unwrap(),
        Some("second".to_owned())
    );
}

#[test]
fn delete_removes_the_entry() {
    let backend = backend();
    backend.set("mx_delete", "to_remove").unwrap();
    backend.delete("mx_delete").unwrap();
    assert_eq!(backend.get("mx_delete").unwrap(), None);
}

#[test]
fn get_all_returns_the_sensitive_keys_that_are_set_and_nothing_else() {
    let backend = backend();
    backend.set("mx_user_id", "@alice:example.test").unwrap();
    backend.set("mx_not_a_sensitive_key", "ignored").unwrap();
    backend.delete("mx_pickle_key").unwrap();

    let all = backend.get_all().unwrap();
    assert_eq!(
        all.get("mx_user_id").map(String::as_str),
        Some("@alice:example.test")
    );
    assert!(!all.contains_key("mx_not_a_sensitive_key"), "{all:?}");
    assert!(!all.contains_key("mx_pickle_key"), "{all:?}");
    assert!(all.keys().all(|key| !key.is_empty()), "{all:?}");
    assert_eq!(all.len(), 1, "{all:?}");
}

#[test]
fn delete_of_a_missing_entry_is_not_an_error() {
    let backend = backend();
    backend.delete("mx_already_gone").unwrap();
    assert_eq!(backend.get("mx_already_gone").unwrap(), None);
}
