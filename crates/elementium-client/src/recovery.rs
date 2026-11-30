//! Key backup and recovery: set up, restore from a recovery key or passphrase, and report
//! whether older message history can be read.

use futures_util::{Stream, StreamExt, stream};
use matrix_sdk::Client;
use matrix_sdk::encryption::backups::BackupState;
use matrix_sdk::ruma::api::client::backup::get_latest_backup_info;
use zeroize::ZeroizeOnDrop;

use crate::{CorrelationId, RecoveryRestoreError, RecoverySetupError};

/// A recovery key, or the passphrase typed in its place. Shown once, never stored or logged:
/// no `Display`, no `Clone`, a redacting `Debug`, and the text is wiped on drop.
#[derive(ZeroizeOnDrop)]
pub struct RecoveryKey(String);

impl RecoveryKey {
    #[must_use]
    pub const fn new(text: String) -> Self {
        Self(text)
    }

    /// The secret text. Hand it to the user or to the SDK; do not log it.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for RecoveryKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RecoveryKey(<redacted>)")
    }
}

/// Secret storage, as far as this device is concerned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryStatus {
    /// Not yet synced; unknown.
    Unknown,
    Disabled,
    /// Set up, but this device lacks the secrets: restore with the key.
    Incomplete,
    Enabled,
}

/// The server-side key backup, as far as this device is concerned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackupStatus {
    Disabled,
    Enabled {
        /// `None` when the server could not be asked.
        version: Option<String>,
    },
    /// Room keys are being downloaded. The SDK does not report progress; the counts are
    /// `None` until it does.
    Restoring {
        done: Option<u64>,
        total: Option<u64>,
    },
}

/// Whether messages from before this device existed can be decrypted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OlderHistory {
    Unknown,
    Available,
    /// A recovery key would unlock it.
    NeedsKey,
    /// No key and no backup: the older history cannot be read, now or after a restore.
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncryptionStatus {
    pub recovery: RecoveryStatus,
    pub backup: BackupStatus,
    pub older_history: OlderHistory,
}

/// Pure mappings from the SDK's states to ours. Public for the tests only.
#[doc(hidden)]
pub mod mapping {
    use matrix_sdk::encryption::backups::BackupState;
    use matrix_sdk::encryption::recovery::{RecoveryError, RecoveryState};
    use matrix_sdk::encryption::secret_storage::SecretStorageError;

    use super::{BackupStatus, OlderHistory, RecoveryStatus};
    use crate::{RecoveryRestoreError, RecoverySetupError};

    #[must_use]
    pub const fn recovery_status(state: RecoveryState) -> RecoveryStatus {
        match state {
            RecoveryState::Unknown => RecoveryStatus::Unknown,
            RecoveryState::Enabled => RecoveryStatus::Enabled,
            RecoveryState::Disabled => RecoveryStatus::Disabled,
            RecoveryState::Incomplete => RecoveryStatus::Incomplete,
        }
    }

    /// A backup that is still being created, enabled or removed is not active yet.
    #[must_use]
    pub fn backup_status(state: BackupState, version: Option<String>) -> BackupStatus {
        match state {
            BackupState::Enabled => BackupStatus::Enabled { version },
            BackupState::Downloading => BackupStatus::Restoring {
                done: None,
                total: None,
            },
            _ => BackupStatus::Disabled,
        }
    }

    #[must_use]
    pub const fn older_history(recovery: RecoveryStatus, backup: &BackupStatus) -> OlderHistory {
        match (recovery, backup) {
            (RecoveryStatus::Enabled, _)
            | (_, BackupStatus::Enabled { .. } | BackupStatus::Restoring { .. }) => {
                OlderHistory::Available
            }
            (RecoveryStatus::Incomplete, BackupStatus::Disabled) => OlderHistory::NeedsKey,
            (RecoveryStatus::Disabled, BackupStatus::Disabled) => OlderHistory::Unavailable,
            (RecoveryStatus::Unknown, BackupStatus::Disabled) => OlderHistory::Unknown,
        }
    }

    #[must_use]
    pub fn setup_error(source: RecoveryError) -> RecoverySetupError {
        match source {
            RecoveryError::BackupExistsOnServer => RecoverySetupError::BackupExists,
            other => RecoverySetupError::Setup { source: other },
        }
    }

    #[must_use]
    pub fn restore_error(source: RecoveryError) -> RecoveryRestoreError {
        match source {
            RecoveryError::SecretStorage(SecretStorageError::MissingKeyInfo { .. }) => {
                RecoveryRestoreError::NoRecovery
            }
            RecoveryError::SecretStorage(SecretStorageError::SecretStorageKey(_)) => {
                RecoveryRestoreError::InvalidKey
            }
            other => RecoveryRestoreError::Restore { source: other },
        }
    }
}

/// Read the current encryption status.
#[tracing::instrument(name = "recovery.status", skip_all, fields(session_id = %session_id))]
pub async fn status(client: &Client, session_id: &CorrelationId) -> EncryptionStatus {
    let encryption = client.encryption();
    let recovery = mapping::recovery_status(encryption.recovery().state());
    let backup_state = encryption.backups().state();
    let version = if matches!(backup_state, BackupState::Enabled) {
        client
            .send(get_latest_backup_info::v3::Request::new())
            .await
            .ok()
            .map(|response| response.version)
    } else {
        None
    };
    let backup = mapping::backup_status(backup_state, version);
    let older_history = mapping::older_history(recovery, &backup);
    EncryptionStatus {
        recovery,
        backup,
        older_history,
    }
}

/// Changes to the status, starting with the current one.
pub fn status_changes(
    client: &Client,
    session_id: &CorrelationId,
) -> impl Stream<Item = EncryptionStatus> + use<> {
    let encryption = client.encryption();
    let recovery = encryption.recovery().state_stream().map(|_| ());
    let backup = encryption.backups().state_stream().map(|_| ());
    let client = client.clone();
    let session_id = session_id.clone();
    stream::once(std::future::ready(()))
        .chain(stream::select(recovery, backup))
        .then(move |()| {
            let client = client.clone();
            let session_id = session_id.clone();
            async move { status(&client, &session_id).await }
        })
}

/// Follows [`status_changes`] for one client until dropped, so the app learns when the SDK
/// settles the status after sign-in (a new device often reads `Unknown` first, `Incomplete` a
/// moment later).
#[derive(Debug)]
pub struct StatusWatch {
    changes: tokio::sync::mpsc::UnboundedReceiver<EncryptionStatus>,
    _task: crate::rooms::TaskGuard,
}

impl StatusWatch {
    /// Start following `client`'s status. The first change reported is the current status.
    #[must_use]
    pub fn start(client: &Client, session_id: &CorrelationId) -> Self {
        let (tx, changes) = tokio::sync::mpsc::unbounded_channel();
        let stream = status_changes(client, session_id);
        let task = crate::rooms::spawn_guarded(async move {
            let mut stream = std::pin::pin!(stream);
            while let Some(status) = stream.next().await {
                if tx.send(status).is_err() {
                    return;
                }
                elementium_platform::ui_wake::request();
            }
        });
        Self {
            changes,
            _task: task,
        }
    }

    /// The latest status change not read yet. Never blocks.
    pub fn try_next(&mut self) -> Option<EncryptionStatus> {
        let mut latest = None;
        while let Ok(status) = self.changes.try_recv() {
            latest = Some(status);
        }
        latest
    }
}

/// Turn on recovery and key backup. The returned key is the only copy.
///
/// # Errors
/// See [`RecoverySetupError`].
#[tracing::instrument(name = "recovery.setup", skip_all, fields(session_id = %session_id))]
pub async fn setup(
    client: &Client,
    session_id: &CorrelationId,
    passphrase: Option<&RecoveryKey>,
) -> Result<RecoveryKey, RecoverySetupError> {
    let recovery = client.encryption().recovery();
    let enable = recovery.enable();
    let enable = match passphrase {
        Some(p) => enable.with_passphrase(p.expose()),
        None => enable,
    };
    enable
        .await
        .map(RecoveryKey::new)
        .map_err(mapping::setup_error)
}

/// Restore secrets and room keys from a recovery key or passphrase.
///
/// # Errors
/// See [`RecoveryRestoreError`].
#[tracing::instrument(name = "recovery.restore", skip_all, fields(session_id = %session_id))]
pub async fn restore(
    client: &Client,
    session_id: &CorrelationId,
    key: &RecoveryKey,
) -> Result<(), RecoveryRestoreError> {
    client
        .encryption()
        .recovery()
        .recover(key.expose())
        .await
        .map_err(mapping::restore_error)
}

/// The key is lost: replace it. Older history stays unreadable on devices without its keys.
///
/// # Errors
/// See [`RecoverySetupError`].
#[tracing::instrument(name = "recovery.reset", skip_all, fields(session_id = %session_id))]
pub async fn reset(
    client: &Client,
    session_id: &CorrelationId,
    passphrase: Option<&RecoveryKey>,
) -> Result<RecoveryKey, RecoverySetupError> {
    let recovery = client.encryption().recovery();
    let reset = recovery.reset_key();
    let reset = match passphrase {
        Some(p) => reset.with_passphrase(p.expose()),
        None => reset,
    };
    reset
        .await
        .map(RecoveryKey::new)
        .map_err(mapping::setup_error)
}
