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
    #[error("the stored secret for the session of {user_id} is not valid")]
    Corrupt {
        user_id: String,
        #[source]
        source: serde_json::Error,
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

/// Why a list of diffs could not be applied to a local copy of the list.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ListDiffError {
    #[error("diff `{op}` at index {index} is out of range for a list of {len} items")]
    OutOfRange {
        op: &'static str,
        index: usize,
        len: usize,
    },
}

/// Why the sync service or the room list could not be started.
#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    #[error("building the sync service")]
    Build {
        #[source]
        source: matrix_sdk_ui::sync_service::Error,
    },
    #[error("opening the room list")]
    RoomList {
        #[source]
        source: matrix_sdk_ui::room_list_service::Error,
    },
}

/// Why a room's timeline could not be opened, paged or written to.
#[derive(Debug, thiserror::Error)]
pub enum TimelineError {
    #[error("opening the timeline of {room_id}")]
    Open {
        room_id: String,
        #[source]
        source: matrix_sdk_ui::timeline::Error,
    },
    #[error("paginating the timeline of {room_id}")]
    Paginate {
        room_id: String,
        #[source]
        source: matrix_sdk_ui::timeline::Error,
    },
    #[error("sending a message to {room_id}")]
    Send {
        room_id: String,
        #[source]
        source: matrix_sdk_ui::timeline::Error,
    },
}
