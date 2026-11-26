//! Signing in and out.

#[cfg(not(target_arch = "wasm32"))]
mod loopback;
pub mod oauth;
pub mod password;

use elementium_platform::SecretStore;

use crate::{SignOutError, SignedIn, StoreLocation};

pub use oauth::{OAuthSignInRequest, sign_in_with_oauth};
pub use password::{PasswordCredentials, sign_in_with_password};

/// Sign out. STUB.
///
/// # Errors
/// [`SignOutError`].
#[allow(clippy::unused_async)]
pub async fn sign_out(
    _signed_in: SignedIn,
    _secrets: &dyn SecretStore,
    _store: &StoreLocation,
) -> Result<(), SignOutError> {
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
    if let Err(error) = std::fs::remove_dir_all(store) {
        if error.kind() != std::io::ErrorKind::NotFound {
            tracing::warn!(%error, "could not remove the store of a failed sign-in");
        }
    }
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn discard_new_store(_store: &crate::StoreLocation) {
    tracing::warn!("the IndexedDB store of a failed sign-in is left in place");
}
