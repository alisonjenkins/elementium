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
        let bytes = match std::fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(source) if source.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(source) => return Err(self.io(source)),
        };
        serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|source| SessionMetaError::Parse {
                path: self.path.clone(),
                source,
            })
    }

    /// Save `meta`, replacing what was there.
    ///
    /// # Errors
    /// [`SessionMetaError`] when the directory or file cannot be written.
    pub fn save(&self, meta: &SessionMeta) -> Result<(), SessionMetaError> {
        let json = serde_json::to_vec_pretty(meta).map_err(|source| SessionMetaError::Parse {
            path: self.path.clone(),
            source,
        })?;
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(|source| self.io(source))?;
        }
        // Write beside the file and rename over it, so a crash never leaves half a file.
        let mut temporary = self.path.clone().into_os_string();
        temporary.push(".tmp");
        let temporary = PathBuf::from(temporary);
        std::fs::write(&temporary, json).map_err(|source| self.io(source))?;
        std::fs::rename(&temporary, &self.path).map_err(|source| self.io(source))
    }

    /// Forget the saved metadata. Succeeds when there is none.
    ///
    /// # Errors
    /// [`SessionMetaError`] when the file exists and cannot be removed.
    pub fn clear(&self) -> Result<(), SessionMetaError> {
        match std::fs::remove_file(&self.path) {
            Err(source) if source.kind() != std::io::ErrorKind::NotFound => Err(self.io(source)),
            _ => Ok(()),
        }
    }

    fn io(&self, source: std::io::Error) -> SessionMetaError {
        SessionMetaError::Io {
            path: self.path.clone(),
            source,
        }
    }
}
