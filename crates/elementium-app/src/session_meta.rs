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
        let Some(bytes) =
            crate::platform::read_session_meta(&self.path).map_err(|source| self.io(source))?
        else {
            return Ok(None);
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
        crate::platform::write_session_meta(&self.path, &json).map_err(|source| self.io(source))
    }

    /// Forget the saved metadata. Succeeds when there is none.
    ///
    /// # Errors
    /// [`SessionMetaError`] when the file exists and cannot be removed.
    pub fn clear(&self) -> Result<(), SessionMetaError> {
        crate::platform::remove_session_meta(&self.path).map_err(|source| self.io(source))
    }

    /// The homeserver of the last account that signed in here, kept after a sign-out so the
    /// sign-in form can offer it again. `None` when there is none or it can't be read.
    #[must_use]
    pub fn last_homeserver(&self) -> Option<String> {
        let bytes = crate::platform::read_session_meta(&self.last_homeserver_path()).ok()??;
        let server = String::from_utf8(bytes).ok()?;
        let server = server.trim();
        (!server.is_empty()).then(|| server.to_owned())
    }

    /// Remember `homeserver` for [`Self::last_homeserver`]. [`Self::clear`] leaves it.
    ///
    /// # Errors
    /// [`SessionMetaError`] when the file cannot be written.
    pub fn remember_homeserver(&self, homeserver: &str) -> Result<(), SessionMetaError> {
        let path = self.last_homeserver_path();
        crate::platform::write_session_meta(&path, homeserver.trim().as_bytes())
            .map_err(|source| SessionMetaError::Io { path, source })
    }

    /// Beside the metadata file, a plain-text file natively and a `localStorage` key in the
    /// browser.
    fn last_homeserver_path(&self) -> PathBuf {
        self.path.with_file_name("last-homeserver")
    }

    fn io(&self, source: std::io::Error) -> SessionMetaError {
        SessionMetaError::Io {
            path: self.path.clone(),
            source,
        }
    }
}
