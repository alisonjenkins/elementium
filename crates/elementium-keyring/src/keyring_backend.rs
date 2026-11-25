use std::collections::HashMap;

use keyring::Entry;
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
    Entry::new(service, key).map_err(SecretStoreError::Keyring)
}

impl KeyringBackend {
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
        let test_key = "__elementium_test";
        let test_value = "probe";

        let entry = entry(service, test_key)?;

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
            Err(keyring::Error::NoEntry) => Ok(None),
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
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()), // already gone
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
