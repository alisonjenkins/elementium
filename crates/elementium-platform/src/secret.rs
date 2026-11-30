//! Secret storage: the keyring on native, a passphrase-wrapped `IndexedDB` store on the web.

use std::fmt;

use crate::{BoxError, BoxFuture, MaybeSend, MaybeSync};

/// Which kind of store this is, so the UI can warn when only a weaker one is available.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretStoreKind {
    /// The desktop's Secret Service (or the platform keychain).
    SecretService,
    /// An encrypted file the app manages itself.
    EncryptedFile,
    /// `IndexedDB` wrapped with a key the user's passphrase unlocks.
    PassphraseWrapped,
    /// Lost at exit.
    Memory,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SecretStoreCaps {
    /// Secrets survive a restart.
    pub persistent: bool,
}

/// A stored secret. Its `Debug` output hides the contents.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretValue(Vec<u8>);

impl SecretValue {
    #[must_use]
    pub const fn new(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    #[must_use]
    pub fn expose(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for SecretValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SecretValue(<{} bytes>)", self.0.len())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SecretGetError {
    #[error("no secret stored under {key}")]
    NotFound { key: String },
    #[error("the secret store is locked")]
    Locked,
    #[error("the platform denied access to the secret store")]
    PermissionDenied,
    #[error("the secret store failed to read {key}")]
    Backend {
        key: String,
        #[source]
        source: BoxError,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum SecretSetError {
    #[error("the secret store is locked")]
    Locked,
    #[error("the platform denied access to the secret store")]
    PermissionDenied,
    #[error("the secret for {key} is {len} bytes, more than the store accepts")]
    TooLarge { key: String, len: usize },
    #[error("the secret store failed to write {key}")]
    Backend {
        key: String,
        #[source]
        source: BoxError,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum SecretDeleteError {
    #[error("no secret stored under {key}")]
    NotFound { key: String },
    #[error("the secret store is locked")]
    Locked,
    #[error("the platform denied access to the secret store")]
    PermissionDenied,
    #[error("the secret store failed to delete {key}")]
    Backend {
        key: String,
        #[source]
        source: BoxError,
    },
}

pub trait SecretStore: MaybeSend + MaybeSync {
    fn capabilities(&self) -> SecretStoreCaps;

    fn kind(&self) -> SecretStoreKind;

    /// Read the secret under `key`.
    ///
    /// # Errors
    ///
    /// [`SecretGetError::NotFound`] when there is none: absence is not an empty `Ok`.
    fn get<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<SecretValue, SecretGetError>>;

    /// Store `value` under `key`, replacing any existing secret.
    ///
    /// # Errors
    ///
    /// [`SecretSetError`].
    fn set<'a>(
        &'a self,
        key: &'a str,
        value: SecretValue,
    ) -> BoxFuture<'a, Result<(), SecretSetError>>;

    /// Remove the secret under `key`.
    ///
    /// # Errors
    ///
    /// [`SecretDeleteError::NotFound`] when there is none.
    fn delete<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<(), SecretDeleteError>>;
}

/// One store shared by several holders (the client and the OBS page) forwards to the store.
impl<S: SecretStore + ?Sized> SecretStore for std::sync::Arc<S> {
    fn capabilities(&self) -> SecretStoreCaps {
        (**self).capabilities()
    }

    fn kind(&self) -> SecretStoreKind {
        (**self).kind()
    }

    fn get<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<SecretValue, SecretGetError>> {
        (**self).get(key)
    }

    fn set<'a>(
        &'a self,
        key: &'a str,
        value: SecretValue,
    ) -> BoxFuture<'a, Result<(), SecretSetError>> {
        (**self).set(key, value)
    }

    fn delete<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<(), SecretDeleteError>> {
        (**self).delete(key)
    }
}
