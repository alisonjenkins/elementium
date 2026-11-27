//! A `SecretStore` over `IndexedDB`, with every value sealed under a key the user's
//! passphrase unlocks (research R2).
//!
//! The database holds two object stores: `meta`, with one record (the [`VaultHeader`]), and
//! `secrets`, mapping a name to its sealed value. Nothing is readable without the
//! passphrase except the names.
//!
//! Argon2 runs on the calling thread, so `create` and `unlock` block the page for the
//! duration of one key derivation (a fraction of a second at the default cost).

// Browser handles are not `Send`, and on wasm32 `BoxFuture` does not require it.
#![allow(clippy::future_not_send)]

use elementium_platform::{
    BoxFuture, SecretDeleteError, SecretGetError, SecretSetError, SecretStore, SecretStoreCaps,
    SecretStoreKind, SecretValue,
};
use idb::{Database, DatabaseEvent, Factory, ObjectStoreParams, TransactionMode};
use js_sys::Uint8Array;
use wasm_bindgen::{JsCast, JsValue};

use crate::wrap::{
    HeaderError, KdfParams, MasterKey, OpenError, UnlockFailure, VaultHeader, WrapError,
};

const SECRETS_STORE: &str = "secrets";
/// The object store that holds the header, and the key it is stored under. Public so a test
/// can damage the header; nothing else should touch it.
pub const HEADER_STORE: &str = "meta";
pub const HEADER_KEY: &str = "header";
const DB_VERSION: u32 = 1;
// Decided overnight, review: 64 KiB per value. The store holds access tokens and key
// material, not documents, and `IndexedDB` has no hard limit to borrow, so a bound that
// catches a caller storing a file by mistake.
const MAX_VALUE_LEN: usize = 64 * 1024;

/// An `IndexedDB` failure, as text. The browser's error objects are not `Send`, and
/// the message is all a log line needs. It never contains a secret.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct StorageError(String);

impl StorageError {
    fn from_idb(error: &idb::Error) -> Self {
        Self(error.to_string())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum CreateError {
    #[error("a secret store already exists in database {database}")]
    AlreadyExists { database: String },
    #[error("the passphrase is empty")]
    EmptyPassphrase,
    #[error("the passphrase could not be turned into a key")]
    Wrap(#[source] WrapError),
    #[error("the secret store database {database} could not be written")]
    Backend {
        database: String,
        #[source]
        source: StorageError,
    },
}

/// Why a store would not unlock. The three causes the user acts on differently stay apart.
#[derive(Debug, thiserror::Error)]
pub enum UnlockError {
    /// Nothing was ever sealed in this database.
    #[error("no secret store exists in database {database}")]
    Missing { database: String },
    /// The store is intact and the passphrase does not open it.
    #[error("the passphrase is wrong")]
    WrongPassphrase,
    /// The stored header is damaged, so no passphrase could open it.
    #[error("the secret store header in database {database} is damaged")]
    Corrupt {
        database: String,
        #[source]
        source: HeaderError,
    },
    #[error("the passphrase could not be turned into a key")]
    Wrap(#[source] WrapError),
    #[error("the secret store database {database} could not be read")]
    Backend {
        database: String,
        #[source]
        source: StorageError,
    },
}

/// An unlocked store. Dropping it closes the database and zeroes the key.
pub struct WebSecretStore {
    db: Database,
    key: MasterKey,
}

impl std::fmt::Debug for WebSecretStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebSecretStore")
            .field("database", &self.db.name())
            .finish_non_exhaustive()
    }
}

impl Drop for WebSecretStore {
    fn drop(&mut self) {
        self.db.close();
    }
}

impl WebSecretStore {
    /// Seal a new, empty store in database `database` under `passphrase`.
    ///
    /// # Errors
    ///
    /// [`CreateError::AlreadyExists`] when the database already holds a store: it is never
    /// overwritten, because that would orphan every secret in it.
    pub async fn create(
        database: &str,
        passphrase: &str,
        params: KdfParams,
    ) -> Result<Self, CreateError> {
        if passphrase.is_empty() {
            return Err(CreateError::EmptyPassphrase);
        }
        let backend = |source: &idb::Error| CreateError::Backend {
            database: database.to_owned(),
            source: StorageError::from_idb(source),
        };
        let db = open(database).await.map_err(|e| backend(&e))?;
        // Checked before the slow key derivation. A concurrent create that slips between this
        // and the `add` below is stopped by `add` failing on the existing key, and surfaces
        // as `Backend`.
        match read_header(&db).await {
            Ok(None) => {}
            Ok(Some(_)) => {
                db.close();
                return Err(CreateError::AlreadyExists {
                    database: database.to_owned(),
                });
            }
            Err(e) => {
                db.close();
                return Err(backend(&e));
            }
        }
        let (header, key) = match VaultHeader::create(passphrase.as_bytes(), params) {
            Ok(made) => made,
            Err(e) => {
                db.close();
                return Err(CreateError::Wrap(e));
            }
        };
        match add_header(&db, &header.encode()).await {
            Ok(()) => Ok(Self { db, key }),
            Err(e) => {
                db.close();
                Err(backend(&e))
            }
        }
    }

    /// Unlock the store in database `database`.
    ///
    /// # Errors
    ///
    /// [`UnlockError::Missing`], [`UnlockError::WrongPassphrase`] or
    /// [`UnlockError::Corrupt`], so the caller can tell the user which.
    pub async fn unlock(database: &str, passphrase: &str) -> Result<Self, UnlockError> {
        let backend = |source: &idb::Error| UnlockError::Backend {
            database: database.to_owned(),
            source: StorageError::from_idb(source),
        };
        let db = open(database).await.map_err(|e| backend(&e))?;
        let stored = match read_header(&db).await {
            Ok(stored) => stored,
            Err(e) => {
                db.close();
                return Err(backend(&e));
            }
        };
        let outcome = stored.map_or_else(
            || {
                Err(UnlockError::Missing {
                    database: database.to_owned(),
                })
            },
            |bytes| unlock_header(database, &bytes, passphrase),
        );
        match outcome {
            Ok(key) => Ok(Self { db, key }),
            Err(e) => {
                db.close();
                Err(e)
            }
        }
    }

    /// Whether database `database` holds a store, so a caller can ask for a new passphrase or
    /// for the existing one. A database that does not exist yet is created empty by the
    /// check and reads as no store.
    ///
    /// # Errors
    ///
    /// [`UnlockError::Backend`] when the database cannot be read.
    pub async fn exists(database: &str) -> Result<bool, UnlockError> {
        let backend = |source: &idb::Error| UnlockError::Backend {
            database: database.to_owned(),
            source: StorageError::from_idb(source),
        };
        let db = open(database).await.map_err(|e| backend(&e))?;
        let stored = read_header(&db).await;
        db.close();
        stored
            .map(|header| header.is_some())
            .map_err(|e| backend(&e))
    }

    /// Delete database `database` with every secret in it. Close every open store on it
    /// first: the browser holds the delete back while a connection is open.
    ///
    /// # Errors
    ///
    /// [`UnlockError::Backend`] when the browser refuses the delete.
    pub async fn destroy(database: &str) -> Result<(), UnlockError> {
        let backend = |source: &idb::Error| UnlockError::Backend {
            database: database.to_owned(),
            source: StorageError::from_idb(source),
        };
        Factory::new()
            .map_err(|e| backend(&e))?
            .delete(database)
            .map_err(|e| backend(&e))?
            .await
            .map_err(|e| backend(&e))
    }

    async fn read_sealed(&self, key: &str) -> Result<Option<Vec<u8>>, idb::Error> {
        let tx = self
            .db
            .transaction(&[SECRETS_STORE], TransactionMode::ReadOnly)?;
        let store = tx.object_store(SECRETS_STORE)?;
        let found = store.get(JsValue::from_str(key))?.await?;
        Ok(found.and_then(bytes_of))
    }

    async fn write_sealed(&self, key: &str, sealed: &[u8]) -> Result<(), idb::Error> {
        let tx = self
            .db
            .transaction(&[SECRETS_STORE], TransactionMode::ReadWrite)?;
        let store = tx.object_store(SECRETS_STORE)?;
        store
            .put(&Uint8Array::from(sealed), Some(&JsValue::from_str(key)))?
            .await?;
        tx.commit()?.await?;
        Ok(())
    }

    async fn remove_sealed(&self, key: &str) -> Result<bool, idb::Error> {
        let tx = self
            .db
            .transaction(&[SECRETS_STORE], TransactionMode::ReadWrite)?;
        let store = tx.object_store(SECRETS_STORE)?;
        let present = store.get_key(JsValue::from_str(key))?.await?.is_some();
        if present {
            store.delete(JsValue::from_str(key))?.await?;
        }
        tx.commit()?.await?;
        Ok(present)
    }
}

fn unlock_header(database: &str, bytes: &[u8], passphrase: &str) -> Result<MasterKey, UnlockError> {
    let header = VaultHeader::decode(bytes).map_err(|source| UnlockError::Corrupt {
        database: database.to_owned(),
        source,
    })?;
    header
        .unlock(passphrase.as_bytes())
        .map_err(|failure| match failure {
            UnlockFailure::WrongPassphrase => UnlockError::WrongPassphrase,
            UnlockFailure::Other(e) => UnlockError::Wrap(e),
        })
}

async fn open(database: &str) -> Result<Database, idb::Error> {
    let mut request = Factory::new()?.open(database, Some(DB_VERSION))?;
    request.on_upgrade_needed(|event| {
        // An upgrade handler cannot return an error; if creating a store fails the open
        // request aborts and the caller sees the failure from the await below.
        if let Ok(db) = event.database() {
            let _ = db.create_object_store(HEADER_STORE, ObjectStoreParams::new());
            let _ = db.create_object_store(SECRETS_STORE, ObjectStoreParams::new());
        }
    });
    request.await
}

async fn read_header(db: &Database) -> Result<Option<Vec<u8>>, idb::Error> {
    let tx = db.transaction(&[HEADER_STORE], TransactionMode::ReadOnly)?;
    let store = tx.object_store(HEADER_STORE)?;
    let found = store.get(JsValue::from_str(HEADER_KEY))?.await?;
    // A record that is not bytes is a damaged header, not an absent one: hand the decoder
    // an empty slice so it reports `Corrupt`.
    Ok(found.map(|v| bytes_of(v).unwrap_or_default()))
}

async fn add_header(db: &Database, header: &[u8]) -> Result<(), idb::Error> {
    let tx = db.transaction(&[HEADER_STORE], TransactionMode::ReadWrite)?;
    let store = tx.object_store(HEADER_STORE)?;
    store
        .add(
            &Uint8Array::from(header),
            Some(&JsValue::from_str(HEADER_KEY)),
        )?
        .await?;
    tx.commit()?.await?;
    Ok(())
}

fn bytes_of(value: JsValue) -> Option<Vec<u8>> {
    value.dyn_into::<Uint8Array>().ok().map(|a| a.to_vec())
}

impl SecretStore for WebSecretStore {
    fn capabilities(&self) -> SecretStoreCaps {
        SecretStoreCaps { persistent: true }
    }

    fn kind(&self) -> SecretStoreKind {
        SecretStoreKind::PassphraseWrapped
    }

    fn get<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<SecretValue, SecretGetError>> {
        Box::pin(async move {
            let backend =
                |source: Box<dyn std::error::Error + Send + Sync>| SecretGetError::Backend {
                    key: key.to_owned(),
                    source,
                };
            let sealed = self
                .read_sealed(key)
                .await
                .map_err(|e| backend(Box::new(StorageError::from_idb(&e))))?
                .ok_or_else(|| SecretGetError::NotFound {
                    key: key.to_owned(),
                })?;
            let plain = self
                .key
                .open_value(key, &sealed)
                .map_err(|e: OpenError| backend(Box::new(e)))?;
            Ok(SecretValue::new(plain.to_vec()))
        })
    }

    fn set<'a>(
        &'a self,
        key: &'a str,
        value: SecretValue,
    ) -> BoxFuture<'a, Result<(), SecretSetError>> {
        Box::pin(async move {
            let len = value.expose().len();
            if len > MAX_VALUE_LEN {
                return Err(SecretSetError::TooLarge {
                    key: key.to_owned(),
                    len,
                });
            }
            let backend =
                |source: Box<dyn std::error::Error + Send + Sync>| SecretSetError::Backend {
                    key: key.to_owned(),
                    source,
                };
            let sealed = self
                .key
                .seal_value(key, value.expose())
                .map_err(|e| backend(Box::new(e)))?;
            self.write_sealed(key, &sealed)
                .await
                .map_err(|e| backend(Box::new(StorageError::from_idb(&e))))
        })
    }

    fn delete<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<(), SecretDeleteError>> {
        Box::pin(async move {
            let present =
                self.remove_sealed(key)
                    .await
                    .map_err(|e| SecretDeleteError::Backend {
                        key: key.to_owned(),
                        source: Box::new(StorageError::from_idb(&e)),
                    })?;
            if present {
                Ok(())
            } else {
                Err(SecretDeleteError::NotFound {
                    key: key.to_owned(),
                })
            }
        })
    }
}
