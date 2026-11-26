//! Signing in and out.

#[cfg(not(target_arch = "wasm32"))]
mod loopback;
pub mod oauth;
pub mod password;

use elementium_platform::SecretStore;
use tracing::Instrument;

use crate::{SignOutError, SignedIn, StoreLocation};

pub use oauth::{OAuthSignInRequest, sign_in_with_oauth};
pub use password::{PasswordCredentials, sign_in_with_password};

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
/// In the browser build the `IndexedDB` database is not deleted; that is logged.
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
fn wipe_store(_store: &StoreLocation) -> Result<(), SignOutError> {
    tracing::warn!("the IndexedDB store is left in place: deleting it is not implemented");
    Ok(())
}

/// 256 bits: the size of the key the store's passphrase stands in for.
const STORE_PASSPHRASE_BYTES: usize = 32;

/// A fresh store passphrase from the operating system's CSPRNG.
pub(crate) fn new_store_passphrase() -> Result<Vec<u8>, getrandom::Error> {
    let mut bytes = vec![0_u8; STORE_PASSPHRASE_BYTES];
    getrandom::getrandom(&mut bytes)?;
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

/// Whether `store` does not exist yet, so a failed sign-in may remove what it creates there.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn store_is_new(store: &crate::StoreLocation) -> bool {
    !store.exists()
}

#[cfg(target_arch = "wasm32")]
pub(crate) const fn store_is_new(_store: &crate::StoreLocation) -> bool {
    false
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
pub(crate) fn discard_new_store(_store: &crate::StoreLocation) {
    tracing::warn!("the IndexedDB store of a failed sign-in is left in place");
}
