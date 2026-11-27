//! "Save diagnostics" (FR-026): a message asks for the export; the outcome is app state.
//!
//! No file dialog yet: the file goes to [`DiagnosticsDir`], which [`platform`](crate::platform)
//! chooses and tests override.

use std::path::PathBuf;
use std::time::SystemTime;

use bevy::prelude::*;

use crate::diagnostics_buffer::DiagnosticsBuffer;
use crate::diagnostics_export::{self, CallDiagnosticsLines, ExportError};
use crate::platform;

/// Ask for the diagnostics to be saved. Any system or UI control may write it.
#[derive(Message, Debug, Clone, Copy, Default)]
pub struct SaveDiagnostics;

/// The directory the file is written to. `None` means this target has no place to save to.
#[derive(Resource, Debug, Clone)]
pub struct DiagnosticsDir(pub Option<PathBuf>);

/// The outcome of the latest save, for the UI to show.
#[derive(Resource, Debug, Default)]
pub enum SaveDiagnosticsStatus {
    #[default]
    Idle,
    Saved(PathBuf),
    Failed(SaveFailure),
}

/// Why a save failed, in a form the UI can show.
#[derive(Debug, thiserror::Error)]
pub enum SaveFailure {
    #[error("this device has no place to save diagnostics")]
    NoDirectory,
    #[error("could not save diagnostics")]
    Export(#[from] ExportError),
}

/// The line the UI shows for `status`: where the file went, or why it was not saved.
#[must_use]
pub fn diagnostics_text(status: &SaveDiagnosticsStatus) -> String {
    match status {
        SaveDiagnosticsStatus::Idle => String::new(),
        SaveDiagnosticsStatus::Saved(path) => format!("Diagnostics saved to {}", path.display()),
        SaveDiagnosticsStatus::Failed(error) => std::error::Error::source(error)
            .map_or_else(|| error.to_string(), |cause| format!("{error}: {cause}")),
    }
}

/// Adds the save message, its status and the system that handles it.
#[derive(Debug, Clone)]
pub struct SaveDiagnosticsPlugin {
    buffer: DiagnosticsBuffer,
    call_lines: CallDiagnosticsLines,
}

impl SaveDiagnosticsPlugin {
    /// Save the lines held by `buffer`, to the platform's default directory.
    #[must_use]
    pub fn new(buffer: DiagnosticsBuffer) -> Self {
        Self {
            buffer,
            call_lines: CallDiagnosticsLines::new(0),
        }
    }

    /// Also save the recent calls' diagnostics lines, in a section of their own.
    #[must_use]
    pub fn with_call_lines(mut self, call_lines: CallDiagnosticsLines) -> Self {
        self.call_lines = call_lines;
        self
    }
}

#[derive(Resource, Debug, Clone)]
struct DiagnosticsSource {
    buffer: DiagnosticsBuffer,
    call_lines: CallDiagnosticsLines,
}

impl Plugin for SaveDiagnosticsPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<SaveDiagnostics>()
            .init_resource::<SaveDiagnosticsStatus>()
            .insert_resource(DiagnosticsSource {
                buffer: self.buffer.clone(),
                call_lines: self.call_lines.clone(),
            })
            .add_systems(Update, save_on_request);
        if !app.world().contains_resource::<DiagnosticsDir>() {
            app.insert_resource(DiagnosticsDir(platform::default_diagnostics_dir()));
        }
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
#[tracing::instrument(name = "save_diagnostics", skip_all)]
fn save_on_request(
    mut requests: MessageReader<SaveDiagnostics>,
    source: Res<DiagnosticsSource>,
    dir: Res<DiagnosticsDir>,
    mut status: ResMut<SaveDiagnosticsStatus>,
) {
    // One file per frame however many requests arrived.
    if requests.read().count() == 0 {
        return;
    }
    let result = dir.0.as_ref().map_or(Err(SaveFailure::NoDirectory), |dir| {
        diagnostics_export::export_with_calls(
            &source.buffer.lines(),
            &source.call_lines.lines(),
            dir,
            SystemTime::now(),
        )
        .map_err(SaveFailure::from)
    });
    *status = match result {
        Ok(path) => {
            tracing::info!(path = %path.display(), "diagnostics saved");
            SaveDiagnosticsStatus::Saved(path)
        }
        Err(error) => {
            tracing::error!(error = %error, cause = ?std::error::Error::source(&error), "diagnostics not saved");
            SaveDiagnosticsStatus::Failed(error)
        }
    };
}
