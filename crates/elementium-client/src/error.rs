//! One error enum per operation group. Each variant carries its source.

use elementium_platform::{SecretDeleteError, SecretGetError, SecretSetError};

/// Why a client could not be built.
#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("building a client for {homeserver}: {source}")]
    Build {
        homeserver: String,
        #[source]
        source: matrix_sdk::ClientBuildError,
    },
}

/// Why a stored session could not be restored.
#[derive(Debug, thiserror::Error)]
pub enum SessionRestoreError {
    /// The session is known but its secret is gone. Never treat this as a sign-out.
    #[error("the secret for the session of {user_id} is missing from the secret store")]
    SecretMissing {
        user_id: String,
        #[source]
        source: SecretGetError,
    },
    #[error("reading the secret for the session of {user_id}")]
    Store {
        user_id: String,
        #[source]
        source: SecretGetError,
    },
    #[error("the stored user id {user_id} is not a Matrix user id")]
    InvalidId {
        user_id: String,
        #[source]
        source: matrix_sdk::IdParseError,
    },
    #[error("the OIDC session of {user_id} has no OAuth client id")]
    MissingOAuthClientId { user_id: String },
    #[error("opening the client for the session of {user_id}")]
    Client {
        user_id: String,
        #[source]
        source: ClientError,
    },
    #[error("the homeserver session of {user_id} could not be restored into the client")]
    Session {
        user_id: String,
        #[source]
        source: matrix_sdk::Error,
    },
    #[error("the stored secret for the session of {user_id} is not valid")]
    Corrupt {
        user_id: String,
        #[source]
        source: serde_json::Error,
    },
}

/// Why a password sign-in failed.
#[derive(Debug, thiserror::Error)]
pub enum PasswordSignInError {
    #[error("drawing a random passphrase for the local store")]
    Passphrase {
        #[source]
        source: getrandom::Error,
    },
    #[error("opening the client for {homeserver}")]
    Client {
        homeserver: String,
        #[source]
        source: ClientError,
    },
    /// The homeserver refused the username or password.
    #[error("{homeserver} refused the username or password")]
    Rejected {
        homeserver: String,
        #[source]
        source: matrix_sdk::Error,
    },
    #[error("signing in to {homeserver}")]
    Login {
        homeserver: String,
        #[source]
        source: matrix_sdk::Error,
    },
    #[error("the homeserver issued no usable session for {user_id}")]
    NoSession { user_id: String },
    #[error("keeping the session of {user_id} in the secret store")]
    Save {
        user_id: String,
        #[source]
        source: SessionSaveError,
    },
}

/// Why a session could not be saved.
#[derive(Debug, thiserror::Error)]
pub enum SessionSaveError {
    #[error("encoding the secret for the session of {user_id}")]
    Encode {
        user_id: String,
        #[source]
        source: serde_json::Error,
    },
    #[error("writing the secret for the session of {user_id}")]
    Store {
        user_id: String,
        #[source]
        source: SecretSetError,
    },
}

/// Why a session could not be signed out.
#[derive(Debug, thiserror::Error)]
pub enum SessionSignOutError {
    #[error("deleting the secret for the session of {user_id}")]
    Store {
        user_id: String,
        #[source]
        source: SecretDeleteError,
    },
}
