//! Signing in and out.

#[cfg(not(target_arch = "wasm32"))]
mod loopback;
pub mod oauth;
pub mod password;
mod retired;

use elementium_platform::SecretStore;
use tracing::Instrument;

use crate::{SignOutError, SignedIn, StoreLocation};

pub use oauth::{OAuthSignInRequest, sign_in_with_oauth};
pub use password::{PasswordCredentials, sign_in_with_password};
pub use retired::{CarriedOver, carry_over_room_keys, retire_ended_session};

/// Sign out: log the device out of the homeserver, delete the session's secrets from `secrets`,
/// and wipe the local store at `store`.
///
/// The server logout is best effort: a homeserver that is unreachable or no longer knows the
/// token must not keep the session alive on this machine, so a failure is logged and the local
/// steps still run. Every step is attempted even if an earlier local one fails; the secret
/// store's error is reported first. The secret goes before the store so that a failed wipe
/// leaves an encrypted store nobody holds the passphrase to.
///
/// `signed_in` is consumed so its client is dropped before the store is wiped. Any other clone of
/// that client must be dropped by the caller first.
///
/// # Errors
/// [`SignOutError`].
#[cfg_attr(
    target_arch = "wasm32",
    allow(
        clippy::future_not_send,
        reason = "matrix-sdk's futures are !Send on wasm32, where everything runs on the one browser thread"
    )
)]
pub async fn sign_out(
    signed_in: SignedIn,
    secrets: &dyn SecretStore,
    store: &StoreLocation,
) -> Result<(), SignOutError> {
    let SignedIn {
        session,
        client,
        session_id,
    } = signed_in;
    async {
        log_out_best_effort(&client, "signing out locally anyway").await;
        drop(client);
        let secret = session
            .sign_out(secrets)
            .await
            .map_err(|source| SignOutError::Secret { source });
        let wipe = wipe_store(store);
        match (secret, wipe) {
            (Err(error), wipe) => {
                if let Err(wipe_error) = wipe {
                    tracing::warn!(error = %wipe_error, "wiping the local store also failed");
                }
                Err(error)
            }
            (Ok(()), wipe) => wipe,
        }
    }
    .instrument(tracing::info_span!("sign_out", session_id = %session_id))
    .await
}

#[cfg(not(target_arch = "wasm32"))]
fn wipe_store(store: &StoreLocation) -> Result<(), SignOutError> {
    match std::fs::remove_dir_all(store) {
        Err(source) if source.kind() != std::io::ErrorKind::NotFound => {
            Err(SignOutError::Wipe { source })
        }
        _ => Ok(()),
    }
}

#[cfg(target_arch = "wasm32")]
#[allow(
    clippy::unnecessary_wraps,
    reason = "same signature as the native build"
)]
fn wipe_store(store: &StoreLocation) -> Result<(), SignOutError> {
    delete_store_databases(store);
    Ok(())
}

/// The `IndexedDB` databases matrix-sdk-indexeddb 0.19 opens for a store named `prefix`: the state
/// store and its metadata, the crypto store and its metadata, the media store, the event cache.
#[cfg(any(target_arch = "wasm32", test))]
fn store_database_names(prefix: &str) -> [String; 6] {
    [
        prefix.to_owned(),
        format!("{prefix}::matrix-sdk-state"),
        format!("{prefix}::matrix-sdk-crypto"),
        format!("{prefix}::matrix-sdk-crypto-meta"),
        format!("{prefix}::media"),
        format!("{prefix}::event_cache"),
    ]
}

/// Queue deletion of every database of the store named `prefix`. `IndexedDB` holds a later open
/// of the same name until the deletion is done, so the next client starts from an empty store.
#[cfg(target_arch = "wasm32")]
fn delete_store_databases(prefix: &str) {
    let Some(Ok(Some(factory))) = web_sys::window().map(|window| window.indexed_db()) else {
        tracing::warn!("no IndexedDB in this page: the store is left in place");
        return;
    };
    for name in store_database_names(prefix) {
        if let Err(error) = factory.delete_database(&name) {
            tracing::warn!(database = %name, error = ?error, "could not delete a store database");
        }
    }
}

/// 256 bits: the size of the key the store's passphrase stands in for.
const STORE_PASSPHRASE_BYTES: usize = 32;

/// A fresh store passphrase from the operating system's CSPRNG.
pub(crate) fn new_store_passphrase() -> Result<Vec<u8>, getrandom::Error> {
    let mut bytes = vec![0_u8; STORE_PASSPHRASE_BYTES];
    getrandom::fill(&mut bytes)?;
    Ok(bytes)
}

/// How long a best-effort logout may take. matrix-sdk retries a failing request with backoff
/// for minutes, which nobody signing out should wait for.
#[cfg(not(target_arch = "wasm32"))]
const LOGOUT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Log `client`'s device out at the homeserver, logging instead of failing. The browser build
/// has no timer here and waits as long as the SDK does.
pub(crate) async fn log_out_best_effort(client: &matrix_sdk::Client, then: &str) {
    #[cfg(not(target_arch = "wasm32"))]
    let result = match tokio::time::timeout(LOGOUT_TIMEOUT, client.logout()).await {
        Ok(result) => result.map_err(|error| error.to_string()),
        Err(_elapsed) => Err(format!("no answer within {LOGOUT_TIMEOUT:?}")),
    };
    #[cfg(target_arch = "wasm32")]
    let result = client.logout().await.map_err(|error| error.to_string());
    if let Err(error) = result {
        tracing::warn!(%error, "logout at the homeserver failed; {then}");
    }
}

/// An earlier session's store that a fresh sign-in moved out of its way.
///
/// A fresh sign-in draws a new store passphrase, and the earlier store is encrypted with
/// another one, so opening it fails ("Failed to initialize the store cipher"). Moving it aside
/// rather than deleting it keeps the earlier device's keys, should that session's secret turn
/// up again; a failed sign-in puts it back.
#[cfg(not(target_arch = "wasm32"))]
#[must_use = "put the store back if the sign-in fails"]
pub(crate) struct SetAside {
    store: std::path::PathBuf,
    aside: std::path::PathBuf,
}

#[cfg(not(target_arch = "wasm32"))]
impl SetAside {
    /// Move `store` aside if it exists. A store that cannot be moved is left alone and logged:
    /// the sign-in then fails as before rather than losing anything.
    pub(crate) fn existing(store: &crate::StoreLocation) -> Option<Self> {
        if !store.exists() {
            return None;
        }
        let aside = aside_path(store);
        match std::fs::rename(store, &aside) {
            Ok(()) => {
                tracing::warn!(
                    store = %store.display(),
                    aside = %aside.display(),
                    "an earlier session's store was in the way of this sign-in; moved it aside"
                );
                Some(Self {
                    store: store.clone(),
                    aside,
                })
            }
            Err(error) => {
                tracing::warn!(%error, store = %store.display(), "could not move an earlier session's store aside");
                None
            }
        }
    }

    /// Put the earlier store back where it was. The failed sign-in's own store must be gone.
    pub(crate) fn put_back(self) {
        if let Err(error) = std::fs::rename(&self.aside, &self.store) {
            tracing::warn!(
                %error,
                aside = %self.aside.display(),
                "could not put the earlier session's store back"
            );
        }
    }
}

/// Browser build: the store is a set of `IndexedDB` databases, not a directory, so there is
/// nothing to move aside and a fresh sign-in starts from an empty store.
#[cfg(target_arch = "wasm32")]
pub(crate) struct SetAside;

#[cfg(target_arch = "wasm32")]
impl SetAside {
    #[allow(
        clippy::unnecessary_wraps,
        reason = "same signature as the native build"
    )]
    pub(crate) const fn existing(_store: &crate::StoreLocation) -> Option<Self> {
        None
    }

    #[allow(clippy::unused_self, reason = "same signature as the native build")]
    pub(crate) const fn put_back(self) {}
}

/// `<store>.replaced-<unix seconds>`, with a counter on the end if that is taken.
#[cfg(not(target_arch = "wasm32"))]
fn aside_path(store: &crate::StoreLocation) -> std::path::PathBuf {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let name = store.file_name().map_or_else(
        || "store".into(),
        |name| name.to_string_lossy().into_owned(),
    );
    let base = store.with_file_name(format!("{name}.replaced-{seconds}"));
    if !base.exists() {
        return base;
    }
    (1_u32..=1000)
        .map(|n| store.with_file_name(format!("{name}.replaced-{seconds}-{n}")))
        .find(|candidate| !candidate.exists())
        .unwrap_or(base)
}

/// Whether `store` does not exist yet, so a failed sign-in may remove what it creates there.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn store_is_new(store: &crate::StoreLocation) -> bool {
    !store.exists()
}

/// In the browser there is no cheap way to tell whether the databases exist, and any that do were
/// encrypted under the passphrase of a session that is gone, so a new sign-in could not open
/// them. They are deleted, and the store counts as new.
#[cfg(target_arch = "wasm32")]
pub(crate) fn store_is_new(store: &crate::StoreLocation) -> bool {
    delete_store_databases(store);
    true
}

/// Remove a store that a failed sign-in created. The caller drops its client first.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn discard_new_store(store: &crate::StoreLocation) {
    if let Err(error) = std::fs::remove_dir_all(store)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(%error, "could not remove the store of a failed sign-in");
    }
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn discard_new_store(store: &crate::StoreLocation) {
    delete_store_databases(store);
}

#[cfg(all(test, not(target_arch = "wasm32")))]
// Tests assert with `expect`; panicking on bad setup is the point.
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use elementium_observability_test::LogCapture;

    /// A path whose removal fails with something other than `NotFound`: it sits under a file.
    fn unremovable() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("file");
        std::fs::write(&file, b"x").expect("write");
        (dir, file.join("store"))
    }

    fn populated_store() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = dir.path().join("store");
        std::fs::create_dir_all(store.join("nested")).expect("mkdir");
        std::fs::write(store.join("nested").join("db"), b"x").expect("write");
        (dir, store)
    }

    #[test]
    fn wipe_store_removes_the_directory() {
        let (_dir, store) = populated_store();
        wipe_store(&store).expect("wiped");
        assert!(!store.exists());
    }

    #[test]
    fn wipe_store_of_a_missing_directory_is_fine() {
        let dir = tempfile::tempdir().expect("tempdir");
        wipe_store(&dir.path().join("never-created")).expect("nothing to wipe");
    }

    #[test]
    fn wipe_store_reports_a_failure_other_than_not_found() {
        let (_dir, store) = unremovable();
        let error = wipe_store(&store).expect_err("cannot remove");
        assert!(matches!(error, SignOutError::Wipe { .. }), "got {error:?}");
    }

    #[test]
    fn a_store_that_exists_is_not_new() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(!store_is_new(&dir.path().to_path_buf()));
        assert!(store_is_new(&dir.path().join("never-created")));
    }

    /// A database left out survives sign-out, and the next sign-in cannot decrypt it.
    #[test]
    fn browser_store_deletion_covers_every_database_the_sdk_opens() {
        assert_eq!(
            store_database_names("app"),
            [
                "app",
                "app::matrix-sdk-state",
                "app::matrix-sdk-crypto",
                "app::matrix-sdk-crypto-meta",
                "app::media",
                "app::event_cache",
            ]
        );
    }

    #[test]
    fn discard_new_store_removes_the_directory() {
        let (_dir, store) = populated_store();
        discard_new_store(&store);
        assert!(!store.exists());
    }

    #[test]
    fn discard_new_store_warns_only_when_removal_fails_for_a_real_reason() {
        let capture = LogCapture::new();
        let dir = tempfile::tempdir().expect("tempdir");
        let missing = dir.path().join("never-created");
        capture.run(|| discard_new_store(&missing));
        assert!(
            capture.find_event("could not remove the store").is_none(),
            "a store that is already gone is not worth a warning"
        );
        let (_dir, unremovable) = unremovable();
        capture.run(|| discard_new_store(&unremovable));
        assert!(
            capture.find_event("could not remove the store").is_some(),
            "a store that cannot be removed must be logged"
        );
    }
}
