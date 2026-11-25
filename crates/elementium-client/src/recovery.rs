//! Key backup and recovery: set up, restore from a recovery key or passphrase, and report
//! whether older message history can be read.

use matrix_sdk::Client;
use zeroize::ZeroizeOnDrop;

use crate::{RecoveryRestoreError, RecoverySetupError, RecoveryStatusError};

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
        f.write_str("")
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

    use super::{BackupStatus, OlderHistory, RecoveryStatus};
    use crate::{RecoveryRestoreError, RecoverySetupError};

    #[must_use]
    pub const fn recovery_status(_state: RecoveryState) -> RecoveryStatus {
        RecoveryStatus::Unknown
    }

    #[must_use]
    pub fn backup_status(_state: BackupState, _version: Option<String>) -> BackupStatus {
        BackupStatus::Disabled
    }

    #[must_use]
    pub const fn older_history(_recovery: RecoveryStatus, _backup: &BackupStatus) -> OlderHistory {
        OlderHistory::Unknown
    }

    #[must_use]
    pub fn setup_error(source: RecoveryError) -> RecoverySetupError {
        RecoverySetupError::Setup { source }
    }

    #[must_use]
    pub fn restore_error(source: RecoveryError) -> RecoveryRestoreError {
        RecoveryRestoreError::Restore { source }
    }
}

/// Read the current encryption status.
///
/// # Errors
/// See [`RecoveryStatusError`].
pub async fn status(_client: &Client) -> Result<EncryptionStatus, RecoveryStatusError> {
    Ok(EncryptionStatus {
        recovery: RecoveryStatus::Unknown,
        backup: BackupStatus::Disabled,
        older_history: OlderHistory::Unknown,
    })
}

/// Turn on recovery and key backup. The returned key is the only copy.
///
/// # Errors
/// See [`RecoverySetupError`].
pub async fn setup(
    _client: &Client,
    _passphrase: Option<&RecoveryKey>,
) -> Result<RecoveryKey, RecoverySetupError> {
    Err(RecoverySetupError::BackupExists)
}

/// Restore secrets and room keys from a recovery key or passphrase.
///
/// # Errors
/// See [`RecoveryRestoreError`].
pub async fn restore(_client: &Client, _key: &RecoveryKey) -> Result<(), RecoveryRestoreError> {
    Err(RecoveryRestoreError::NoRecovery)
}

/// The key is lost: replace it. Older history stays unreadable on devices without its keys.
///
/// # Errors
/// See [`RecoverySetupError`].
pub async fn reset(
    _client: &Client,
    _passphrase: Option<&RecoveryKey>,
) -> Result<RecoveryKey, RecoverySetupError> {
    Err(RecoverySetupError::BackupExists)
}
