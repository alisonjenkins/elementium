//! Matrix client layer over `matrix-sdk`.
//!
//! The same builder on both targets; only where the store lives differs: a `SQLite` file
//! natively, an `IndexedDB` database in the browser.

use matrix_sdk::Client;

mod error;
pub mod recovery;
mod session;
pub mod verification;

pub use error::{
    ClientError, RecoveryRestoreError, RecoverySetupError, RecoveryStatusError,
    SessionRestoreError, SessionSaveError, SessionSignOutError, VerificationError,
};
pub use recovery::{
    BackupStatus, EncryptionStatus, OlderHistory, RecoveryKey, RecoveryStatus,
};
pub use session::{AccountSession, AuthKind, SessionMeta, SessionSecrets};
pub use verification::{StateStream, VerificationHandle, VerificationState};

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
    let builder = Client::builder().homeserver_url(homeserver_url);
    #[cfg(not(target_arch = "wasm32"))]
    let builder = builder.sqlite_store(store, None);
    #[cfg(target_arch = "wasm32")]
    let builder = builder.indexeddb_store(store, None);
    builder.build().await.map_err(|source| ClientError::Build {
        homeserver: homeserver_url.to_owned(),
        source,
    })
}
