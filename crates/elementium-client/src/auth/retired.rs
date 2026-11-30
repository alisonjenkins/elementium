//! Keep the room keys of a session the homeserver ended, for the next sign-in of that account.
//!
//! A session can end without the user asking: a refresh token the homeserver no longer
//! accepts, a device removed from another client. Wiping its store then would throw away every
//! room key the device held, and the next sign-in (a new device) could read nothing sent before
//! it existed until the recovery key was entered again. So the ended session's store is moved
//! to `<store>.retired` and its passphrase kept in the secret store, and the next sign-in of
//! the same account imports its room keys. Another account's retired store is wiped instead.
//!
//! The browser build keeps nothing: its store is a set of `IndexedDB` databases, and an ended
//! session is wiped as on sign-out.

use elementium_platform::SecretStore;

use crate::{SignOutError, SignedIn, StoreLocation};

/// What [`carry_over_room_keys`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CarriedOver {
    /// No ended session was waiting.
    Nothing,
    /// The ended session's room keys are in this session's store now.
    RoomKeys { imported: usize, total: usize },
    /// The ended session belonged to another account; its store was wiped.
    OtherAccount,
    /// The keys could not be carried over; the ended session's store is kept for a later try.
    Failed,
}

/// End `signed_in` without losing its room keys: stop using its client, move its store aside
/// with its passphrase kept, and forget its dead tokens. The caller drops every other clone of
/// the client first.
///
/// # Errors
/// [`SignOutError`]: the tokens could not be forgotten, or the store could neither be moved
/// aside nor wiped.
#[cfg_attr(
    target_arch = "wasm32",
    allow(
        clippy::future_not_send,
        reason = "matrix-sdk's futures are !Send on wasm32, where everything runs on the one browser thread"
    )
)]
pub async fn retire_ended_session(
    signed_in: SignedIn,
    secrets: &dyn SecretStore,
    store: &StoreLocation,
) -> Result<(), SignOutError> {
    let SignedIn {
        session, client, ..
    } = signed_in;
    drop(client);
    let kept = native::keep(&session, secrets, store).await;
    let secret = session
        .sign_out(secrets)
        .await
        .map_err(|source| SignOutError::Secret { source });
    let wipe = if kept {
        Ok(())
    } else {
        super::wipe_store(store)
    };
    secret.and(wipe)
}

/// Bring the room keys of this account's ended session into `signed_in`'s store.
///
/// That session's store is removed once they are in. Logged, never fatal: a sign-in that
/// cannot carry the keys over still works, it only lacks them.
#[cfg_attr(
    target_arch = "wasm32",
    allow(
        clippy::future_not_send,
        reason = "matrix-sdk's futures are !Send on wasm32, where everything runs on the one browser thread"
    )
)]
pub async fn carry_over_room_keys(
    signed_in: &SignedIn,
    secrets: &dyn SecretStore,
    store: &StoreLocation,
) -> CarriedOver {
    let carried = native::carry_over(signed_in, secrets, store).await;
    match carried {
        CarriedOver::Nothing => {}
        CarriedOver::RoomKeys { imported, total } => {
            tracing::info!(imported, total, "carry_over.room_keys");
        }
        CarriedOver::OtherAccount => {
            tracing::info!("carry_over.room_keys: the ended session was another account's; wiped");
        }
        CarriedOver::Failed => {
            tracing::warn!("carry_over.room_keys failed; the ended session's store is kept");
        }
    }
    carried
}

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use elementium_platform::{SecretGetError, SecretStore, SecretValue};
    use matrix_sdk::Client;
    use matrix_sdk::authentication::matrix::MatrixSession;
    use matrix_sdk::ruma::{OwnedDeviceId, UserId};
    use serde::{Deserialize, Serialize};

    use super::CarriedOver;
    use crate::session::passphrase_text;
    use crate::{AccountSession, SignedIn, StoreLocation};

    /// The secret store's key for the ended session's store passphrase. One slot: a newer ended
    /// session replaces an older one whose keys were never carried over.
    const SECRET_KEY: &str = "elementium.retired-store";

    /// Nothing listens here, so the ended session's client cannot reach anyone.
    const NOWHERE: &str = "http://127.0.0.1:9";

    /// What it takes to open the ended session's store again. `Debug` hides the passphrase.
    #[derive(Serialize, Deserialize)]
    struct Retired {
        user_id: String,
        device_id: String,
        store_passphrase: Vec<u8>,
    }

    fn retired_path(store: &StoreLocation) -> std::path::PathBuf {
        let name = store.file_name().map_or_else(
            || "store".into(),
            |name| name.to_string_lossy().into_owned(),
        );
        store.with_file_name(format!("{name}.retired"))
    }

    fn export_path(store: &StoreLocation) -> std::path::PathBuf {
        let name = store.file_name().map_or_else(
            || "store".into(),
            |name| name.to_string_lossy().into_owned(),
        );
        store.with_file_name(format!("{name}.carry-over"))
    }

    fn remove_dir(path: &std::path::Path) {
        if let Err(error) = std::fs::remove_dir_all(path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(%error, path = %path.display(), "could not remove an ended session's store");
        }
    }

    /// Move the store aside and keep its passphrase. `false` when it could not be kept.
    pub(super) async fn keep(
        session: &AccountSession,
        secrets: &dyn SecretStore,
        store: &StoreLocation,
    ) -> bool {
        if !store.exists() {
            return false;
        }
        let retired = retired_path(store);
        remove_dir(&retired);
        if let Err(error) = std::fs::rename(store, &retired) {
            tracing::warn!(%error, "could not keep the ended session's store; wiping it");
            return false;
        }
        let record = Retired {
            user_id: session.meta.user_id.clone(),
            device_id: session.meta.device_id.clone(),
            store_passphrase: session.secrets.store_passphrase.clone(),
        };
        let saved = match serde_json::to_vec(&record) {
            Ok(bytes) => secrets
                .set(SECRET_KEY, SecretValue::new(bytes))
                .await
                .map_err(|error| error.to_string()),
            Err(error) => Err(error.to_string()),
        };
        if let Err(error) = saved {
            tracing::warn!(%error, "could not keep the ended session's store passphrase; wiping its store");
            remove_dir(&retired);
            return false;
        }
        tracing::info!(device_id = %record.device_id, "kept the ended session's room keys for the next sign-in");
        true
    }

    async fn forget(secrets: &dyn SecretStore, retired: &std::path::Path) {
        remove_dir(retired);
        if let Err(error) = secrets.delete(SECRET_KEY).await {
            tracing::warn!(%error, "could not delete the ended session's store passphrase");
        }
    }

    pub(super) async fn carry_over(
        signed_in: &SignedIn,
        secrets: &dyn SecretStore,
        store: &StoreLocation,
    ) -> CarriedOver {
        let retired = retired_path(store);
        let record = match secrets.get(SECRET_KEY).await {
            Ok(value) => serde_json::from_slice::<Retired>(value.expose()).ok(),
            Err(SecretGetError::NotFound { .. }) => {
                // A store without its passphrase can never be opened.
                remove_dir(&retired);
                return CarriedOver::Nothing;
            }
            Err(error) => {
                tracing::warn!(%error, "could not read the ended session's store passphrase");
                return CarriedOver::Failed;
            }
        };
        let Some(record) = record.filter(|_| retired.exists()) else {
            forget(secrets, &retired).await;
            return CarriedOver::Nothing;
        };
        if record.user_id != signed_in.session.meta.user_id {
            forget(secrets, &retired).await;
            return CarriedOver::OtherAccount;
        }
        match transfer(&record, &retired, &signed_in.client, store).await {
            Ok(carried) => {
                forget(secrets, &retired).await;
                carried
            }
            Err(error) => {
                tracing::warn!(error = %error, "carrying the ended session's room keys over failed");
                CarriedOver::Failed
            }
        }
    }

    /// Export every room key of the retired store to a file under a one-off passphrase, and
    /// import that file into `into`. The file is removed whatever happens.
    async fn transfer(
        record: &Retired,
        retired: &std::path::Path,
        into: &Client,
        store: &StoreLocation,
    ) -> Result<CarriedOver, String> {
        let export = export_path(store);
        let passphrase = crate::auth::new_store_passphrase()
            .map(|bytes| zeroize::Zeroizing::new(passphrase_text(&bytes)))
            .map_err(|error| error.to_string())?;
        let result = async {
            let old = open_retired(record, retired).await?;
            old.encryption()
                .export_room_keys(export.clone(), &passphrase, |_| true)
                .await
                .map_err(|error| format!("export: {error}"))?;
            drop(old);
            let imported = into
                .encryption()
                .import_room_keys(export.clone(), &passphrase)
                .await
                .map_err(|error| format!("import: {error}"))?;
            Ok(CarriedOver::RoomKeys {
                imported: imported.imported_count,
                total: imported.total_count,
            })
        }
        .await;
        if let Err(error) = std::fs::remove_file(&export)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(%error, "could not remove the room key export");
        }
        result
    }

    /// The retired store's client, offline: it never syncs and points at nothing, so it only
    /// reads its own store.
    async fn open_retired(record: &Retired, retired: &std::path::Path) -> Result<Client, String> {
        let client = Client::builder()
            .homeserver_url(NOWHERE)
            .sqlite_store(retired, Some(&passphrase_text(&record.store_passphrase)))
            .build()
            .await
            .map_err(|error| format!("open: {error}"))?;
        let user_id = UserId::parse(&record.user_id).map_err(|error| error.to_string())?;
        client
            .restore_session(MatrixSession {
                meta: matrix_sdk::SessionMeta {
                    user_id,
                    device_id: OwnedDeviceId::from(record.device_id.as_str()),
                },
                tokens: matrix_sdk::SessionTokens {
                    access_token: String::new(),
                    refresh_token: None,
                },
            })
            .await
            .map_err(|error| format!("restore: {error}"))?;
        Ok(client)
    }
}

#[cfg(target_arch = "wasm32")]
mod native {
    use elementium_platform::SecretStore;

    use super::CarriedOver;
    use crate::{AccountSession, SignedIn, StoreLocation};

    #[allow(clippy::unused_async, reason = "same signature as the native build")]
    pub(super) async fn keep(
        _session: &AccountSession,
        _secrets: &dyn SecretStore,
        _store: &StoreLocation,
    ) -> bool {
        false
    }

    #[allow(clippy::unused_async, reason = "same signature as the native build")]
    pub(super) async fn carry_over(
        _signed_in: &SignedIn,
        _secrets: &dyn SecretStore,
        _store: &StoreLocation,
    ) -> CarriedOver {
        CarriedOver::Nothing
    }
}
