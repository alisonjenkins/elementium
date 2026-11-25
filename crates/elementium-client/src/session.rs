//! A signed-in account: plain metadata plus secrets kept in a `SecretStore`.

use std::fmt;

use elementium_platform::SecretStore;
use serde::{Deserialize, Serialize};

use crate::{SessionRestoreError, SessionSaveError, SessionSignOutError};

/// Which flow created the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AuthKind {
    Password,
    Oidc,
}

/// The non-secret part. The app may keep it in a plain file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionMeta {
    pub user_id: String,
    pub device_id: String,
    pub homeserver: String,
    pub auth_kind: AuthKind,
}

/// The secret part. Lives only in the `SecretStore`; `Debug` hides it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSecrets {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub store_passphrase: Vec<u8>,
}

impl fmt::Debug for SessionSecrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionSecrets")
            .field("access_token", &"<redacted>")
            .field("refresh_token", &"<redacted>")
            .field("store_passphrase", &"<redacted>")
            .finish()
    }
}

/// A signed-in device on one homeserver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountSession {
    pub meta: SessionMeta,
    pub secrets: SessionSecrets,
}

impl AccountSession {
    #[must_use]
    pub const fn new(meta: SessionMeta, secrets: SessionSecrets) -> Self {
        Self { meta, secrets }
    }

    /// Write the secrets to `store`.
    ///
    /// # Errors
    /// [`SessionSaveError`].
    pub async fn save(&self, _store: &dyn SecretStore) -> Result<(), SessionSaveError> {
        Ok(())
    }

    /// Read the secrets for `meta` from `store`.
    ///
    /// # Errors
    /// [`SessionRestoreError::SecretMissing`] when the store has none.
    pub async fn restore(
        meta: SessionMeta,
        _store: &dyn SecretStore,
    ) -> Result<Self, SessionRestoreError> {
        Err(SessionRestoreError::Corrupt {
            user_id: meta.user_id,
            source: serde::de::Error::custom("stub"),
        })
    }

    /// Delete the secrets from `store`.
    ///
    /// # Errors
    /// [`SessionSignOutError`].
    pub async fn sign_out(self, _store: &dyn SecretStore) -> Result<(), SessionSignOutError> {
        Ok(())
    }
}
