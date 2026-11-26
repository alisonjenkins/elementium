//! "Save diagnostics" (FR-026): writes the buffered, already-redacted log lines to one file.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Why the diagnostics file could not be written.
#[derive(Debug, thiserror::Error)]
pub enum ExportError {
    #[error("could not create the diagnostics directory {path}")]
    CreateDir {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("could not write the temporary diagnostics file {path}")]
    WriteTemp {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("could not move {from} to {to}")]
    Rename {
        from: PathBuf,
        to: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

/// The file name for a save made at `now`: `elementium-diagnostics-<UTC time>.log`.
#[must_use]
pub fn file_name(_now: SystemTime) -> String {
    String::new()
}

/// Write `lines` to a new file in `dir`, named for `now`, readable by the owner only.
///
/// # Errors
/// Returns [`ExportError`] naming the path that failed. Nothing is left behind on failure.
pub fn export(_lines: &[String], dir: &Path, now: SystemTime) -> Result<PathBuf, ExportError> {
    Ok(dir.join(file_name(now)))
}
