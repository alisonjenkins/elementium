//! "Save diagnostics" (FR-026): writes the buffered, already-redacted log lines to one file.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::platform;

/// Why the diagnostics file could not be written.
#[derive(Debug, thiserror::Error)]
pub enum ExportError {
    #[error("could not create the diagnostics directory {path}")]
    CreateDir {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("could not write the temporary diagnostics file {path}")]
    WriteTemp {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("could not move {from} to {to}")]
    Rename {
        from: PathBuf,
        to: PathBuf,
        #[source]
        source: io::Error,
    },
}

const SECS_PER_DAY: u64 = 86_400;

/// The file name for a save made at `now`: `elementium-diagnostics-<UTC time>.log`.
#[must_use]
pub fn file_name(now: SystemTime) -> String {
    let secs = now
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let (year, month, day) = civil_date(secs / SECS_PER_DAY);
    let in_day = secs % SECS_PER_DAY;
    let (hour, minute, second) = (in_day / 3600, in_day % 3600 / 60, in_day % 60);
    format!(
        "elementium-diagnostics-{year:04}{month:02}{day:02}T{hour:02}{minute:02}{second:02}Z.log"
    )
}

/// The proleptic Gregorian date `days` after 1970-01-01 (Hinnant's `civil_from_days`).
// Every operand is a day count or a small calendar constant, far from u64's limits.
#[allow(clippy::arithmetic_side_effects)]
const fn civil_date(days: u64) -> (u64, u64, u64) {
    let z = days + 719_468;
    let era = z / 146_097;
    let day_of_era = z % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + if month <= 2 { 1 } else { 0 };
    (year, month, day)
}

/// Write `lines` to a new file in `dir`, named for `now`, readable by the owner only.
///
/// The text goes to a temporary name first and is renamed into place, so a reader never sees
/// half a file. A second save in the same second replaces the first.
///
/// # Errors
/// Returns [`ExportError`] naming the path that failed. Nothing is left behind on failure.
pub fn export(lines: &[String], dir: &Path, now: SystemTime) -> Result<PathBuf, ExportError> {
    fs::create_dir_all(dir).map_err(|source| ExportError::CreateDir {
        path: dir.to_path_buf(),
        source,
    })?;
    let name = file_name(now);
    let target = dir.join(&name);
    let temp = dir.join(format!(".{name}.tmp"));
    write_temp(&temp, lines).map_err(|source| {
        // Best effort: the write error is the one worth reporting.
        let _ = fs::remove_file(&temp);
        ExportError::WriteTemp {
            path: temp.clone(),
            source,
        }
    })?;
    fs::rename(&temp, &target).map_err(|source| {
        let _ = fs::remove_file(&temp);
        ExportError::Rename {
            from: temp.clone(),
            to: target.clone(),
            source,
        }
    })?;
    Ok(target)
}

fn write_temp(temp: &Path, lines: &[String]) -> io::Result<()> {
    // A leftover from a crashed save must not block this one.
    match fs::remove_file(temp) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let mut file = io::BufWriter::new(platform::create_private_file(temp)?);
    for line in lines {
        file.write_all(line.as_bytes())?;
        file.write_all(b"\n")?;
    }
    file.into_inner()
        .map_err(io::IntoInnerError::into_error)?
        .sync_all()
}
