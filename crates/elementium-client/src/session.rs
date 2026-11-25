//! A signed-in account: plain metadata plus secrets kept in a `SecretStore`.

use std::fmt;

use elementium_platform::{SecretDeleteError, SecretGetError, SecretStore, SecretValue};
use serde::{Deserialize, Serialize};

use matrix_sdk::Client;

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
    /// The OAuth client id the homeserver issued for this device; needed to restore an OIDC session.
    pub oauth_client_id: Option<String>,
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

    /// The `SecretStore` key holding this account's secrets.
    fn secret_key(user_id: &str) -> String {
        format!("elementium.session.{user_id}")
    }

    /// Write the secrets to `store`.
    ///
    /// # Errors
    /// [`SessionSaveError`].
    pub async fn save(&self, store: &dyn SecretStore) -> Result<(), SessionSaveError> {
        let user_id = &self.meta.user_id;
        let bytes =
            serde_json::to_vec(&self.secrets).map_err(|source| SessionSaveError::Encode {
                user_id: user_id.clone(),
                source,
            })?;
        store
            .set(&Self::secret_key(user_id), SecretValue::new(bytes))
            .await
            .map_err(|source| SessionSaveError::Store {
                user_id: user_id.clone(),
                source,
            })
    }

    /// Read the secrets for `meta` from `store`.
    ///
    /// # Errors
    /// [`SessionRestoreError::SecretMissing`] when the store has none.
    pub async fn restore(
        meta: SessionMeta,
        store: &dyn SecretStore,
    ) -> Result<Self, SessionRestoreError> {
        let user_id = meta.user_id.clone();
        let value =
            store
                .get(&Self::secret_key(&user_id))
                .await
                .map_err(|source| match source {
                    SecretGetError::NotFound { .. } => SessionRestoreError::SecretMissing {
                        user_id: user_id.clone(),
                        source,
                    },
                    source => SessionRestoreError::Store {
                        user_id: user_id.clone(),
                        source,
                    },
                })?;
        let secrets = serde_json::from_slice(value.expose())
            .map_err(|source| SessionRestoreError::Corrupt { user_id, source })?;
        Ok(Self { meta, secrets })
    }

    /// Delete the secrets from `store`. A secret that is already gone is not an error.
    ///
    /// # Errors
    /// [`SessionSignOutError`].
    pub async fn sign_out(self, store: &dyn SecretStore) -> Result<(), SessionSignOutError> {
        match store.delete(&Self::secret_key(&self.meta.user_id)).await {
            Ok(()) | Err(SecretDeleteError::NotFound { .. }) => Ok(()),
            Err(source) => Err(SessionSignOutError::Store {
                user_id: self.meta.user_id,
                source,
            }),
        }
    }
}

/// A restored or freshly signed-in account with its live client.
#[derive(Debug, Clone)]
pub struct SignedIn {
    pub session: AccountSession,
    pub client: Client,
}

impl AccountSession {
    /// Build a client for this session. STUB.
    ///
    /// # Errors
    /// [`SessionRestoreError`].
    pub async fn restore_client(
        &self,
        store: &crate::StoreLocation,
    ) -> Result<Client, SessionRestoreError> {
        crate::build_client(&self.meta.homeserver, store)
            .await
            .map_err(|source| SessionRestoreError::Client {
                user_id: self.meta.user_id.clone(),
                source,
            })
    }
}

impl SignedIn {
    /// Restore the session of `meta` from `secrets` into a usable client, without a password.
    ///
    /// # Errors
    /// [`SessionRestoreError`].
    pub async fn restore(
        meta: SessionMeta,
        secrets: &dyn SecretStore,
        store: &crate::StoreLocation,
    ) -> Result<Self, SessionRestoreError> {
        let session = AccountSession::restore(meta, secrets).await?;
        let client = session.restore_client(store).await?;
        Ok(Self { session, client })
    }
}
