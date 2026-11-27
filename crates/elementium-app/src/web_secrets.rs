//! The browser's secret store, opened on first use.
//!
//! [`WebSecretStore`] needs a passphrase and its open is async, so it cannot be built while
//! [`PlatformBackends`](crate::platform::PlatformBackends) is. This wrapper holds the
//! passphrase and opens the store the first time the client asks for a secret, creating it
//! when the database holds none yet. Without a passphrase it answers `Locked`.

use std::rc::Rc;

use elementium_platform::{
    BoxError, BoxFuture, SecretStore,
    secret::{
        SecretDeleteError, SecretGetError, SecretSetError, SecretStoreCaps, SecretStoreKind,
        SecretValue,
    },
};
use elementium_web::secret::{CreateError, UnlockError, WebSecretStore};
use elementium_web::wrap::KdfParams;
use futures_util::lock::Mutex;

/// Why the store could not be opened.
#[derive(Debug, thiserror::Error)]
enum OpenError {
    #[error("no passphrase was configured for the secret store")]
    NoPassphrase,
    #[error("the passphrase does not open the secret store")]
    WrongPassphrase,
    #[error("could not open the secret store")]
    Unlock(#[source] UnlockError),
    #[error("could not create the secret store")]
    Create(#[source] CreateError),
}

pub struct LazyWebSecrets {
    database: String,
    passphrase: Option<String>,
    opened: Mutex<Option<Rc<WebSecretStore>>>,
}

impl LazyWebSecrets {
    #[must_use]
    pub const fn new(database: String, passphrase: Option<String>) -> Self {
        Self {
            database,
            passphrase,
            opened: Mutex::new(None),
        }
    }

    /// The open store, opening it now on first use. A failed open is not remembered, so the
    /// next call tries again. The lock is held across the open so that two first calls do not
    /// both create the store.
    #[allow(clippy::significant_drop_tightening)]
    async fn store(&self) -> Result<Rc<WebSecretStore>, OpenError> {
        let mut slot = self.opened.lock().await;
        if let Some(store) = slot.as_ref() {
            return Ok(Rc::clone(store));
        }
        let passphrase = self.passphrase.as_deref().ok_or(OpenError::NoPassphrase)?;
        let store = match WebSecretStore::unlock(&self.database, passphrase).await {
            Ok(store) => store,
            Err(UnlockError::Missing { .. }) => {
                WebSecretStore::create(&self.database, passphrase, KdfParams::DEFAULT)
                    .await
                    .map_err(OpenError::Create)?
            }
            Err(UnlockError::WrongPassphrase) => return Err(OpenError::WrongPassphrase),
            Err(error) => return Err(OpenError::Unlock(error)),
        };
        let store = Rc::new(store);
        *slot = Some(Rc::clone(&store));
        Ok(store)
    }
}

fn backend(error: OpenError) -> BoxError {
    Box::new(error)
}

impl SecretStore for LazyWebSecrets {
    fn capabilities(&self) -> SecretStoreCaps {
        SecretStoreCaps { persistent: true }
    }

    fn kind(&self) -> SecretStoreKind {
        SecretStoreKind::PassphraseWrapped
    }

    fn get<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<SecretValue, SecretGetError>> {
        Box::pin(async move {
            match self.store().await {
                Ok(store) => store.get(key).await,
                Err(OpenError::NoPassphrase) => Err(SecretGetError::Locked),
                Err(OpenError::WrongPassphrase) => Err(SecretGetError::PermissionDenied),
                Err(error) => Err(SecretGetError::Backend {
                    key: key.to_owned(),
                    source: backend(error),
                }),
            }
        })
    }

    fn set<'a>(
        &'a self,
        key: &'a str,
        value: SecretValue,
    ) -> BoxFuture<'a, Result<(), SecretSetError>> {
        Box::pin(async move {
            match self.store().await {
                Ok(store) => store.set(key, value).await,
                Err(OpenError::NoPassphrase) => Err(SecretSetError::Locked),
                Err(OpenError::WrongPassphrase) => Err(SecretSetError::PermissionDenied),
                Err(error) => Err(SecretSetError::Backend {
                    key: key.to_owned(),
                    source: backend(error),
                }),
            }
        })
    }

    fn delete<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<(), SecretDeleteError>> {
        Box::pin(async move {
            match self.store().await {
                Ok(store) => store.delete(key).await,
                Err(OpenError::NoPassphrase) => Err(SecretDeleteError::Locked),
                Err(OpenError::WrongPassphrase) => Err(SecretDeleteError::PermissionDenied),
                Err(error) => Err(SecretDeleteError::Backend {
                    key: key.to_owned(),
                    source: backend(error),
                }),
            }
        })
    }
}
