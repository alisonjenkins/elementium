//! "Save diagnostics" (FR-026): writes the buffered, already-redacted log lines to one file.

use std::collections::VecDeque;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use tracing::field::{Field, Visit};
use tracing::{Event, Subscriber};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::Context;

use crate::platform;

/// The tracing target the call diagnostics line is emitted on (call/diagnostics.rs).
const CALL_DIAGNOSTICS_TARGET: &str = "call_diagnostics";

/// How many call diagnostics lines the export keeps: one hour of a call at the 10 s report
/// interval. Decided overnight, review.
pub const CALL_LINES_CAPACITY: usize = 360;

/// Heading before the call lines in the export file.
pub const CALL_SECTION_HEADING: &str = "# call diagnostics (recent calls)";
/// Heading before the general log lines in the export file.
pub const LOG_SECTION_HEADING: &str = "# log";

/// The last [`CALL_LINES_CAPACITY`] call diagnostics lines. They live apart from the general
/// log ring so a chatty log cannot push them out. Cloning shares the same ring.
#[derive(Debug, Clone)]
pub struct CallDiagnosticsLines {
    ring: Arc<Mutex<VecDeque<String>>>,
    capacity: usize,
}

impl Default for CallDiagnosticsLines {
    fn default() -> Self {
        Self::new(CALL_LINES_CAPACITY)
    }
}

impl CallDiagnosticsLines {
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self {
            ring: Arc::new(Mutex::new(VecDeque::with_capacity(capacity))),
            capacity,
        }
    }

    /// Keep `line`, dropping the oldest when full.
    pub fn push(&self, line: String) {
        if self.capacity == 0 {
            return;
        }
        let mut ring = self.lock();
        while ring.len() >= self.capacity {
            ring.pop_front();
        }
        ring.push_back(line);
    }

    /// The retained lines, oldest first.
    #[must_use]
    pub fn lines(&self) -> Vec<String> {
        self.lock().iter().cloned().collect()
    }

    // A panic elsewhere must not stop diagnostics from being saved afterwards.
    fn lock(&self) -> std::sync::MutexGuard<'_, VecDeque<String>> {
        self.ring.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A layer that keeps the `line` field of every `call_diagnostics` event in `lines`. The
/// line is already free of separators and key material (`format_line`).
#[must_use]
pub fn call_lines_layer<S: Subscriber>(lines: &CallDiagnosticsLines) -> impl Layer<S> {
    CallLinesLayer(lines.clone())
}

struct CallLinesLayer(CallDiagnosticsLines);

impl<S: Subscriber> Layer<S> for CallLinesLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        if event.metadata().target() != CALL_DIAGNOSTICS_TARGET {
            return;
        }
        let mut visitor = LineVisitor(None);
        event.record(&mut visitor);
        if let Some(line) = visitor.0 {
            self.0.push(line);
        }
    }
}

struct LineVisitor(Option<String>);

impl Visit for LineVisitor {
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "line" {
            self.0 = Some(value.to_owned());
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "line" {
            self.0 = Some(format!("{value:?}"));
        }
    }
}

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
    export_with_calls(lines, &[], dir, now)
}

/// Like [`export`], with the recent calls' diagnostics lines in a section of their own
/// before the log lines. With no call lines the file is the log lines alone.
///
/// # Errors
/// Returns [`ExportError`] naming the path that failed. Nothing is left behind on failure.
pub fn export_with_calls(
    lines: &[String],
    call_lines: &[String],
    dir: &Path,
    now: SystemTime,
) -> Result<PathBuf, ExportError> {
    fs::create_dir_all(dir).map_err(|source| ExportError::CreateDir {
        path: dir.to_path_buf(),
        source,
    })?;
    let name = file_name(now);
    let target = dir.join(&name);
    let temp = dir.join(format!(".{name}.tmp"));
    write_temp(&temp, lines, call_lines).map_err(|source| {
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

fn write_section(out: &mut impl Write, heading: &str, lines: &[String]) -> io::Result<()> {
    out.write_all(heading.as_bytes())?;
    out.write_all(b"\n")?;
    write_lines(out, lines)
}

fn write_lines(out: &mut impl Write, lines: &[String]) -> io::Result<()> {
    for line in lines {
        out.write_all(line.as_bytes())?;
        out.write_all(b"\n")?;
    }
    Ok(())
}

fn write_temp(temp: &Path, lines: &[String], call_lines: &[String]) -> io::Result<()> {
    // A leftover from a crashed save must not block this one.
    match fs::remove_file(temp) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let mut file = io::BufWriter::new(platform::create_private_file(temp)?);
    if call_lines.is_empty() {
        write_lines(&mut file, lines)?;
    } else {
        write_section(&mut file, CALL_SECTION_HEADING, call_lines)?;
        write_section(&mut file, LOG_SECTION_HEADING, lines)?;
    }
    file.into_inner()
        .map_err(io::IntoInnerError::into_error)?
        .sync_all()
}
