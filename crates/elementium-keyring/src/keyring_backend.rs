use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use keyring_core::{CredentialStore, Entry};
use tracing::{debug, warn};

use crate::error::{Result, SecretStoreError};
use crate::{SENSITIVE_KEYS, SERVICE_NAME, SecretStore};

pub struct KeyringBackend {
    /// Keyring service name every entry is filed under.
    service: &'static str,
}

/// Build an OS-keyring `Entry` for `key` under `service`, mapping the (rare,
/// environment-level) construction failure into our own error type.
fn entry(service: &str, key: &str) -> Result<Entry> {
    install_store().map_err(SecretStoreError::Keyring)?;
    Entry::new(service, key).map_err(SecretStoreError::Keyring)
}

/// Make this OS's credential store keyring-core's default, once per process. A default that
/// is already set is kept, which is how the tests put an in-memory store in its place. A
/// failure is not remembered, so the next try opens the store again: the keyring daemon may
/// still be starting.
fn install_store() -> keyring_core::Result<()> {
    static INSTALL: Mutex<()> = Mutex::new(());
    let _one_at_a_time = INSTALL.lock().unwrap_or_else(PoisonError::into_inner);
    if keyring_core::get_default_store().is_none() {
        keyring_core::set_default_store(platform_store()?);
    }
    Ok(())
}

/// The Secret Service. It finds items by their `service` and `username` attributes, as
/// keyring 3 did, so secrets saved before keyring 4 still read back.
#[cfg(target_os = "linux")]
fn platform_store() -> keyring_core::Result<Arc<CredentialStore>> {
    Ok(zbus_secret_service_keyring_store::Store::new()?)
}

#[cfg(target_os = "macos")]
fn platform_store() -> keyring_core::Result<Arc<CredentialStore>> {
    Ok(apple_native_keyring_store::keychain::Store::new()?)
}

#[cfg(target_os = "windows")]
fn platform_store() -> keyring_core::Result<Arc<CredentialStore>> {
    Ok(windows_native_keyring_store::Store::new()?)
}

/// No OS keyring here yet, so the caller falls back to the encrypted file.
#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn platform_store() -> keyring_core::Result<Arc<CredentialStore>> {
    Err(keyring_core::Error::NoDefaultStore)
}

/// How often, and how patiently, to try opening the keyring before giving up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenRetry {
    /// Tries in total, the first included. Zero is treated as one.
    pub attempts: u32,
    /// The wait before the second try; each later wait doubles it.
    pub first_delay: Duration,
}

impl Default for OpenRetry {
    /// Three tries over about three quarters of a second: long enough for a keyring daemon
    /// that is still starting, short enough not to hold up the sign-in screen.
    fn default() -> Self {
        Self {
            attempts: 3,
            first_delay: Duration::from_millis(250),
        }
    }
}

/// A probe entry name no other opener uses. With one shared name, two launches opening at the
/// same moment deleted each other's probe, and the loser reported the keyring as unusable.
fn probe_key() -> String {
    let nonce: u64 = rand::random();
    format!("__elementium_probe_{}_{nonce:016x}", std::process::id())
}

impl KeyringBackend {
    /// [`Self::try_new_with_service`], tried again per `retry` while it fails. A
    /// [`SecretStoreError::ProbeMismatch`] is not retried: a keyring that stores the wrong
    /// value will not start storing the right one.
    ///
    /// # Errors
    /// The last attempt's error.
    pub fn try_open_with_retry(service: &'static str, retry: OpenRetry) -> Result<Self> {
        let attempts = retry.attempts.max(1);
        let mut delay = retry.first_delay;
        for attempt in 1..attempts {
            match Self::try_new_with_service(service) {
                Ok(backend) => return Ok(backend),
                Err(error @ SecretStoreError::ProbeMismatch) => return Err(error),
                Err(error) => {
                    warn!(%error, attempt, attempts, "opening the OS keyring failed; trying again");
                    std::thread::sleep(delay);
                    delay = delay.saturating_mul(2);
                }
            }
        }
        Self::try_new_with_service(service)
    }

    /// Attempt to create a keyring backend under [`SERVICE_NAME`].
    ///
    /// # Errors
    /// Returns an error if the OS keyring cannot be reached, or the probe entry
    /// cannot be written, read back correctly, or deleted.
    pub fn try_new() -> Result<Self> {
        Self::try_new_with_service(SERVICE_NAME)
    }

    /// Attempt to create a keyring backend filed under `service` by testing
    /// read/write/delete of a probe entry. Returns `Err` if the OS keyring is unavailable.
    ///
    /// # Errors
    /// Returns an error if the OS keyring cannot be reached, or the probe entry
    /// cannot be written, read back correctly, or deleted.
    pub fn try_new_with_service(service: &'static str) -> Result<Self> {
        let test_key = probe_key();
        let test_value = "probe";

        let entry = entry(service, &test_key)?;

        entry
            .set_password(test_value)
            .map_err(SecretStoreError::Keyring)?;

        let readback = entry.get_password().map_err(SecretStoreError::Keyring)?;

        if readback != test_value {
            return Err(SecretStoreError::ProbeMismatch);
        }

        entry
            .delete_credential()
            .map_err(SecretStoreError::Keyring)?;

        debug!("OS keyring backend available");
        Ok(Self { service })
    }
}

impl SecretStore for KeyringBackend {
    fn get(&self, key: &str) -> Result<Option<String>> {
        let entry = entry(self.service, key)?;

        match entry.get_password() {
            Ok(val) => Ok(Some(val)),
            Err(keyring_core::Error::NoEntry) => Ok(None),
            Err(e) => {
                warn!("keyring get({key}) failed: {e}");
                Err(SecretStoreError::Keyring(e))
            }
        }
    }

    fn set(&self, key: &str, value: &str) -> Result<()> {
        let entry = entry(self.service, key)?;

        entry.set_password(value).map_err(SecretStoreError::Keyring)
    }

    fn delete(&self, key: &str) -> Result<()> {
        let entry = entry(self.service, key)?;

        match entry.delete_credential() {
            Ok(()) | Err(keyring_core::Error::NoEntry) => Ok(()), // already gone
            Err(e) => Err(SecretStoreError::Keyring(e)),
        }
    }

    fn get_all(&self) -> Result<HashMap<String, String>> {
        let mut map = HashMap::new();
        for &key in SENSITIVE_KEYS {
            if let Some(val) = self.get(key)? {
                map.insert(key.to_string(), val);
            }
        }
        Ok(map)
    }
}
