//! Matrix client layer over `matrix-sdk`.
//!
//! The same builder on both targets; only where the store lives differs: a `SQLite` file
//! natively, an `IndexedDB` database in the browser.

use matrix_sdk::Client;

pub mod auth;
mod error;
mod session;

pub use auth::{
    OAuthSignInRequest, PasswordCredentials, sign_in_with_oauth, sign_in_with_password, sign_out,
};
pub use error::{
    ClientError, OAuthSignInError, OpenBrowserError, PasswordSignInError, SessionRestoreError,
    SessionSaveError, SessionSignOutError, SignOutError,
};
pub use session::{AccountSession, AuthKind, SessionMeta, SessionSecrets, SignedIn};

/// Where the client keeps its state.
#[cfg(not(target_arch = "wasm32"))]
pub type StoreLocation = std::path::PathBuf;

/// The name of the `IndexedDB` database the client keeps its state in.
#[cfg(target_arch = "wasm32")]
pub type StoreLocation = String;

/// Build a client for `homeserver_url` with its store at `store`.
///
/// # Errors
/// Returns [`ClientError::Build`] when the homeserver URL is invalid or the store cannot be
/// opened.
#[cfg_attr(
    target_arch = "wasm32",
    allow(
        clippy::future_not_send,
        reason = "matrix-sdk's futures are !Send on wasm32, where everything runs on the one browser thread"
    )
)]
pub async fn build_client(
    homeserver_url: &str,
    store: &StoreLocation,
) -> Result<Client, ClientError> {
    build_client_with_passphrase(homeserver_url, store, None).await
}

/// [`build_client`] with the store encrypted under `passphrase`.
#[cfg_attr(
    target_arch = "wasm32",
    allow(
        clippy::future_not_send,
        reason = "matrix-sdk's futures are !Send on wasm32, where everything runs on the one browser thread"
    )
)]
pub(crate) async fn build_client_with_passphrase(
    homeserver_url: &str,
    store: &StoreLocation,
    passphrase: Option<&str>,
) -> Result<Client, ClientError> {
    let builder = Client::builder().homeserver_url(homeserver_url);
    #[cfg(not(target_arch = "wasm32"))]
    let builder = builder.sqlite_store(store, passphrase);
    #[cfg(target_arch = "wasm32")]
    let builder = builder.indexeddb_store(store, passphrase);
    builder.build().await.map_err(|source| ClientError::Build {
        homeserver: homeserver_url.to_owned(),
        source,
    })
}
