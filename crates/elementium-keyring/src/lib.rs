pub mod error;
pub mod file_backend;
pub mod keyring_backend;

use std::collections::HashMap;
use std::path::PathBuf;
use std::result::Result as StdResult;

use elementium_platform::secret::{
    SecretDeleteError, SecretGetError, SecretSetError, SecretStoreCaps, SecretStoreKind,
    SecretValue,
};
use elementium_platform::{BoxFuture, SecretStore as PlatformStore};
use elementium_types::product::KEYRING_SERVICE;
use file_backend::FileBackend;
use keyring_backend::{KeyringBackend, OpenRetry};

use error::Result;

pub const SERVICE_NAME: &str = "io.github.elementium";

/// localStorage keys that contain sensitive session data.
pub const SENSITIVE_KEYS: &[&str] = &[
    "mx_access_token",
    "mx_pickle_key",
    "mx_has_pickle_key",
    "mx_user_id",
    "mx_device_id",
    "mx_hs_url",
    "mx_is_guest",
];

/// Unified interface for secret storage backends.
pub trait SecretStore: Send + Sync {
    /// # Errors
    /// Returns an error if the backend fails to read the value.
    fn get(&self, key: &str) -> Result<Option<String>>;

    /// # Errors
    /// Returns an error if the backend fails to store the value.
    fn set(&self, key: &str, value: &str) -> Result<()>;

    /// # Errors
    /// Returns an error if the backend fails to delete the value.
    fn delete(&self, key: &str) -> Result<()>;

    /// # Errors
    /// Returns an error if the backend fails to enumerate stored values.
    fn get_all(&self) -> Result<HashMap<String, String>>;
}

/// Which backend is active.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BackendType {
    OsKeyring,
    EncryptedFile,
    NeedsSetup,
}

/// The active secret-storage backend, if one has been set up.
///
/// A closed enum instead of `Box<dyn SecretStore>`: there are exactly two concrete
/// backends and they're both known at compile time, so an enum dispatches without the
/// indirection/no-generics-across-the-call-site tradeoffs of a trait object. It also
/// doubles as the single source of truth for [`BackendType`] via [`SecretBackend::kind`]
/// -- callers no longer need to keep a backend and a separately-tracked `BackendType`
/// in sync by hand (previously two independent `Mutex`es in Tauri's `SecretStoreState`
/// that could in principle drift apart).
pub enum SecretBackend {
    Keyring(keyring_backend::KeyringBackend),
    File(file_backend::FileBackend),
}

impl SecretBackend {
    #[must_use]
    pub const fn kind(&self) -> BackendType {
        match self {
            Self::Keyring(_) => BackendType::OsKeyring,
            Self::File(_) => BackendType::EncryptedFile,
        }
    }

    /// # Errors
    /// Returns an error if the backend fails to read the value.
    pub fn get(&self, key: &str) -> Result<Option<String>> {
        match self {
            Self::Keyring(k) => k.get(key),
            Self::File(f) => f.get(key),
        }
    }

    /// # Errors
    /// Returns an error if the backend fails to store the value.
    pub fn set(&self, key: &str, value: &str) -> Result<()> {
        match self {
            Self::Keyring(k) => k.set(key, value),
            Self::File(f) => f.set(key, value),
        }
    }

    /// # Errors
    /// Returns an error if the backend fails to delete the value.
    pub fn delete(&self, key: &str) -> Result<()> {
        match self {
            Self::Keyring(k) => k.delete(key),
            Self::File(f) => f.delete(key),
        }
    }

    /// # Errors
    /// Returns an error if the backend fails to enumerate stored values.
    pub fn get_all(&self) -> Result<HashMap<String, String>> {
        match self {
            Self::Keyring(k) => k.get_all(),
            Self::File(f) => f.get_all(),
        }
    }
}

/// Try to create the best available backend.
///
/// Returns `None` if no backend could be initialized (the frontend should prompt for
/// manual encrypted-file setup, i.e. [`BackendType::NeedsSetup`] -- represented here by
/// the absence of a backend rather than a separate enum variant tracked alongside it).
#[must_use]
pub fn create_backend() -> Option<SecretBackend> {
    match keyring_backend::KeyringBackend::try_new() {
        Ok(kb) => {
            tracing::info!("using OS keyring for secret storage");
            Some(SecretBackend::Keyring(kb))
        }
        Err(e) => {
            tracing::warn!(
                "OS keyring unavailable ({e}), secrets need manual setup or will fall back to localStorage"
            );
            None
        }
    }
}

/// Check if a given localStorage key is sensitive.
#[must_use]
pub fn is_sensitive_key(key: &str) -> bool {
    SENSITIVE_KEYS.contains(&key)
}

/// Platform [`elementium_platform::SecretStore`]: Secret Service when it is reachable,
/// otherwise the passphrase-encrypted 0600 file.
///
/// Named apart from the crate-root [`SecretStore`] trait, which src-tauri still uses under
/// [`SERVICE_NAME`]. This type files its keyring entries under [`KEYRING_SERVICE`] instead,
/// so it does not see entries that src-tauri wrote under [`SERVICE_NAME`].
pub struct PlatformSecretStore {
    backend: PlatformBackend,
}

enum PlatformBackend {
    SecretService(KeyringBackend),
    EncryptedFile(FileBackend),
}

impl PlatformSecretStore {
    /// Open the store, trying Secret Service under [`KEYRING_SERVICE`] first and the
    /// encrypted file at the default path second.
    ///
    /// # Errors
    /// Returns an error if the default path cannot be determined, or the file fallback
    /// cannot be opened (see [`FileBackend::open_at`]).
    pub fn open_default(password: &str) -> Result<Self> {
        let secret_service =
            match KeyringBackend::try_open_with_retry(KEYRING_SERVICE, OpenRetry::default()) {
                Ok(kb) => Some(kb),
                Err(e) => {
                    tracing::warn!("Secret Service unavailable ({e}); using the encrypted file");
                    None
                }
            };
        Self::open_with(secret_service, file_backend::secrets_file_path()?, password)
    }

    /// Open Secret Service under [`KEYRING_SERVICE`] alone, for when no passphrase exists to
    /// open the encrypted file.
    ///
    /// # Errors
    /// Returns an error if Secret Service stays unreachable, or keeps failing its
    /// write-and-read probe, through every retry.
    pub fn open_secret_service() -> Result<Self> {
        let kb = KeyringBackend::try_open_with_retry(KEYRING_SERVICE, OpenRetry::default())?;
        Ok(Self {
            backend: PlatformBackend::SecretService(kb),
        })
    }

    /// Open the store with an already-probed Secret Service, or `None` for the encrypted
    /// file at `path`. The probe result is injected so tests never reach the real keyring.
    ///
    /// # Errors
    /// Returns [`SecretStoreError::UnsafePath`] if `path` is a symlink, directory or another
    /// user's file, and any error from opening the encrypted file.
    pub fn open_with(
        secret_service: Option<KeyringBackend>,
        path: PathBuf,
        password: &str,
    ) -> Result<Self> {
        let backend = match secret_service {
            Some(kb) => PlatformBackend::SecretService(kb),
            None => PlatformBackend::EncryptedFile(FileBackend::open_at(path, password)?),
        };
        Ok(Self { backend })
    }

    /// The active backend as the crate's own trait, for the blocking calls below.
    fn legacy(&self) -> &dyn SecretStore {
        match &self.backend {
            PlatformBackend::SecretService(kb) => kb,
            PlatformBackend::EncryptedFile(fb) => fb,
        }
    }
}

impl PlatformStore for PlatformSecretStore {
    fn capabilities(&self) -> SecretStoreCaps {
        SecretStoreCaps { persistent: true }
    }

    fn kind(&self) -> SecretStoreKind {
        match &self.backend {
            PlatformBackend::SecretService(_) => SecretStoreKind::SecretService,
            PlatformBackend::EncryptedFile(_) => SecretStoreKind::EncryptedFile,
        }
    }

    fn get<'a>(&'a self, key: &'a str) -> BoxFuture<'a, StdResult<SecretValue, SecretGetError>> {
        Box::pin(async move {
            match self.legacy().get(key) {
                Ok(Some(value)) => Ok(SecretValue::new(value.into_bytes())),
                Ok(None) => Err(SecretGetError::NotFound {
                    key: key.to_owned(),
                }),
                Err(source) => Err(SecretGetError::Backend {
                    key: key.to_owned(),
                    source: Box::new(source),
                }),
            }
        })
    }

    fn set<'a>(
        &'a self,
        key: &'a str,
        value: SecretValue,
    ) -> BoxFuture<'a, StdResult<(), SecretSetError>> {
        Box::pin(async move {
            // `from_utf8` rather than `String::from_utf8`: the error carries no bytes, so a
            // logged or traced failure cannot print the secret.
            let text =
                std::str::from_utf8(value.expose()).map_err(|source| SecretSetError::Backend {
                    key: key.to_owned(),
                    source: Box::new(source),
                })?;
            self.legacy()
                .set(key, text)
                .map_err(|source| SecretSetError::Backend {
                    key: key.to_owned(),
                    source: Box::new(source),
                })
        })
    }

    fn delete<'a>(&'a self, key: &'a str) -> BoxFuture<'a, StdResult<(), SecretDeleteError>> {
        Box::pin(async move {
            let backend = self.legacy();
            let present = backend
                .get(key)
                .map_err(|source| SecretDeleteError::Backend {
                    key: key.to_owned(),
                    source: Box::new(source),
                })?;
            if present.is_none() {
                return Err(SecretDeleteError::NotFound {
                    key: key.to_owned(),
                });
            }
            backend
                .delete(key)
                .map_err(|source| SecretDeleteError::Backend {
                    key: key.to_owned(),
                    source: Box::new(source),
                })
        })
    }
}
