//! The browser's secret store, opened on first use.
//!
//! [`WebSecretStore`] needs a passphrase and its open is async, so it cannot be built while
//! [`PlatformBackends`](crate::platform::PlatformBackends) is. This wrapper holds the
//! passphrase and opens the store the first time the client asks for a secret, creating it
//! when the database holds none yet. Without a passphrase it answers `Locked`.
//!
//! The passphrase prompt reaches the same store through [`WebVault`]: it opens (or creates, or
//! deletes) the store directly, so the passphrase is used once and dropped instead of being
//! kept for later opens.

use std::cell::RefCell;
use std::future::Future;
use std::rc::Rc;
use std::sync::Arc;

use elementium_platform::local_actor::{LocalActor, LocalFuture};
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
use zeroize::Zeroizing;

use crate::client_port::Password;
use crate::ui::passphrase::gate::{VaultError, VaultPort};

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

struct Inner {
    database: String,
    /// A passphrase the builder supplied. Dropped (and zeroed) once the store has opened.
    passphrase: RefCell<Option<Zeroizing<String>>>,
    opened: Mutex<Option<Rc<WebSecretStore>>>,
}

/// The browser's secret store. Clones share one store, so the prompt's [`WebVault`] and the
/// client's secret store see the same opened store.
#[derive(Clone)]
pub struct LazyWebSecrets {
    inner: Rc<Inner>,
}

impl LazyWebSecrets {
    #[must_use]
    pub fn new(database: String, passphrase: Option<String>) -> Self {
        Self {
            inner: Rc::new(Inner {
                database,
                passphrase: RefCell::new(passphrase.map(Zeroizing::new)),
                opened: Mutex::new(None),
            }),
        }
    }

    /// The open store, opening it now on first use. A failed open is not remembered, so the
    /// next call tries again. The lock is held across the open so that two first calls do not
    /// both create the store.
    #[allow(clippy::significant_drop_tightening)]
    async fn store(&self) -> Result<Rc<WebSecretStore>, OpenError> {
        let mut slot = self.inner.opened.lock().await;
        if let Some(store) = slot.as_ref() {
            return Ok(Rc::clone(store));
        }
        let database = &self.inner.database;
        let passphrase = self
            .inner
            .passphrase
            .borrow()
            .clone()
            .ok_or(OpenError::NoPassphrase)?;
        let store = match WebSecretStore::unlock(database, &passphrase).await {
            Ok(store) => store,
            Err(UnlockError::Missing { .. }) => {
                WebSecretStore::create(database, &passphrase, KdfParams::DEFAULT)
                    .await
                    .map_err(OpenError::Create)?
            }
            Err(UnlockError::WrongPassphrase) => return Err(OpenError::WrongPassphrase),
            Err(error) => return Err(OpenError::Unlock(error)),
        };
        self.inner.passphrase.borrow_mut().take();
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

/// Log why a prompt operation failed. The user sees [`VaultError`]'s text instead; the
/// errors passed here never contain a passphrase.
fn vault_failure(operation: &'static str, error: &(dyn std::error::Error + 'static)) {
    tracing::warn!(operation, %error, cause = ?error.source(), "secret store");
}

// Each operation holds the slot for its whole run, so that a client's lazy open cannot slip
// between a create and the store landing in the slot, or reopen a database being deleted.
#[allow(clippy::significant_drop_tightening)]
impl LazyWebSecrets {
    /// Whether a store exists: one is open, or the database holds a header.
    async fn vault_exists(&self) -> Result<bool, VaultError> {
        let slot = self.inner.opened.lock().await;
        if slot.is_some() {
            return Ok(true);
        }
        WebSecretStore::exists(&self.inner.database)
            .await
            .map_err(|error| {
                vault_failure("exists", &error);
                VaultError::Storage
            })
    }

    /// Create the store under `passphrase` and keep it open for the client.
    async fn vault_create(&self, passphrase: Password) -> Result<(), VaultError> {
        let mut slot = self.inner.opened.lock().await;
        if slot.is_some() {
            return Err(VaultError::AlreadyExists);
        }
        let store = WebSecretStore::create(
            &self.inner.database,
            passphrase.expose(),
            KdfParams::DEFAULT,
        )
        .await
        .map_err(|error| match error {
            CreateError::AlreadyExists { .. } => VaultError::AlreadyExists,
            other => {
                vault_failure("create", &other);
                VaultError::Storage
            }
        })?;
        *slot = Some(Rc::new(store));
        Ok(())
    }

    /// Open the store with `passphrase` and keep it open for the client.
    async fn vault_unlock(&self, passphrase: Password) -> Result<(), VaultError> {
        let mut slot = self.inner.opened.lock().await;
        if slot.is_some() {
            return Ok(());
        }
        let store = WebSecretStore::unlock(&self.inner.database, passphrase.expose())
            .await
            .map_err(|error| match error {
                UnlockError::WrongPassphrase => VaultError::WrongPassphrase,
                UnlockError::Missing { .. } => VaultError::Missing,
                UnlockError::Corrupt { .. } => {
                    vault_failure("unlock", &error);
                    VaultError::Damaged
                }
                other => {
                    vault_failure("unlock", &other);
                    VaultError::Storage
                }
            })?;
        *slot = Some(Rc::new(store));
        Ok(())
    }

    /// Close the open store, if any, and delete the database.
    async fn vault_forget(&self) -> Result<(), VaultError> {
        let mut slot = self.inner.opened.lock().await;
        // The browser holds a delete back while a connection is open.
        slot.take();
        WebSecretStore::destroy(&self.inner.database)
            .await
            .map_err(|error| {
                vault_failure("forget", &error);
                VaultError::Storage
            })
    }
}

/// The prompt's handle to the browser's secret store: `Send + Sync`, with the store itself on
/// the page's thread behind a [`LocalActor`].
pub struct WebVault {
    actor: LocalActor<LazyWebSecrets>,
}

impl WebVault {
    /// Move a handle to `secrets` onto the page's event loop. Call it on the page's thread.
    #[must_use]
    pub fn start(secrets: LazyWebSecrets) -> Arc<dyn VaultPort> {
        Arc::new(Self {
            actor: LocalActor::start(secrets, |future: LocalFuture| {
                wasm_bindgen_futures::spawn_local(future);
            }),
        })
    }

    fn forward<R, F, Fut>(&self, job: F) -> BoxFuture<'static, Result<R, VaultError>>
    where
        R: Send + 'static,
        F: FnOnce(LazyWebSecrets) -> Fut + Send + 'static,
        Fut: Future<Output = Result<R, VaultError>> + 'static,
    {
        let call = self.actor.call(job);
        Box::pin(async move { call.await.unwrap_or(Err(VaultError::Storage)) })
    }
}

impl VaultPort for WebVault {
    fn exists(&self) -> BoxFuture<'static, Result<bool, VaultError>> {
        self.forward(|secrets| async move { secrets.vault_exists().await })
    }

    fn create(&self, passphrase: Password) -> BoxFuture<'static, Result<(), VaultError>> {
        self.forward(move |secrets| async move { secrets.vault_create(passphrase).await })
    }

    fn unlock(&self, passphrase: Password) -> BoxFuture<'static, Result<(), VaultError>> {
        self.forward(move |secrets| async move { secrets.vault_unlock(passphrase).await })
    }

    fn forget(&self) -> BoxFuture<'static, Result<(), VaultError>> {
        self.forward(|secrets| async move { secrets.vault_forget().await })
    }
}
