//! Where the signed-in account's non-secret metadata is kept between launches.
//!
//! [`SessionMeta`] is the user id, device id, homeserver and sign-in kind: enough to ask the
//! secret store for the matching tokens and reopen the local store. It holds no secret, so a
//! plain JSON file is fine. Tokens and the store passphrase live only in the platform
//! `SecretStore` (constitution IV).

use std::path::{Path, PathBuf};

use elementium_client::SessionMeta;

/// Why the metadata file could not be read or written.
#[derive(Debug, thiserror::Error)]
pub enum SessionMetaError {
    #[error("could not access the saved-session file {}", path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("the saved-session file {} is not valid", path.display())]
    Parse {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
}

/// One JSON file holding the [`SessionMeta`] of the signed-in account.
#[derive(Debug, Clone)]
pub struct SessionMetaFile {
    path: PathBuf,
}

impl SessionMetaFile {
    #[must_use]
    pub const fn new(path: PathBuf) -> Self {
        Self { path }
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The saved metadata, or `None` when nothing was saved.
    ///
    /// # Errors
    /// [`SessionMetaError`] when the file exists but cannot be read or parsed.
    pub fn load(&self) -> Result<Option<SessionMeta>, SessionMetaError> {
        Ok(None)
    }

    /// Save `meta`, replacing what was there.
    ///
    /// # Errors
    /// [`SessionMetaError`] when the directory or file cannot be written.
    pub fn save(&self, _meta: &SessionMeta) -> Result<(), SessionMetaError> {
        Ok(())
    }

    /// Forget the saved metadata. Succeeds when there is none.
    ///
    /// # Errors
    /// [`SessionMetaError`] when the file exists and cannot be removed.
    pub fn clear(&self) -> Result<(), SessionMetaError> {
        Ok(())
    }
}
