//! FR-026: the save request writes the buffered lines and reports the outcome as app state.
#![cfg(not(target_arch = "wasm32"))]
#![allow(clippy::expect_used)]

use std::fs;

use bevy::prelude::*;
use elementium_app::diagnostics_buffer::{DiagnosticsBuffer, layer};
use elementium_app::ui::save_diagnostics::{
    DiagnosticsDir, SaveDiagnostics, SaveDiagnosticsPlugin, SaveDiagnosticsStatus, SaveFailure,
};
use tracing_subscriber::prelude::*;

fn app_saving_to(dir: Option<std::path::PathBuf>) -> App {
    let buffer = DiagnosticsBuffer::new(10);
    let subscriber = tracing_subscriber::registry().with(layer(&buffer));
    tracing::subscriber::with_default(subscriber, || tracing::info!("a recent event"));
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .insert_resource(DiagnosticsDir(dir))
        .add_plugins(SaveDiagnosticsPlugin::new(buffer));
    app
}

fn status(app: &App) -> &SaveDiagnosticsStatus {
    app.world().resource::<SaveDiagnosticsStatus>()
}

#[test]
fn nothing_is_written_until_asked() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_saving_to(Some(dir.path().to_path_buf()));
    app.update();
    assert!(matches!(status(&app), SaveDiagnosticsStatus::Idle));
    assert_eq!(fs::read_dir(dir.path()).expect("read dir").count(), 0);
}

#[test]
fn a_request_writes_one_file_and_reports_its_path() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_saving_to(Some(dir.path().to_path_buf()));
    app.world_mut().write_message(SaveDiagnostics);
    app.world_mut().write_message(SaveDiagnostics);
    app.update();
    let path = match status(&app) {
        SaveDiagnosticsStatus::Saved(path) => Some(path.clone()),
        _ => None,
    };
    let path = path.expect("status should be Saved");
    assert!(
        fs::read_to_string(path)
            .expect("read back")
            .contains("a recent event")
    );
    assert_eq!(fs::read_dir(dir.path()).expect("read dir").count(), 1);
}

#[test]
fn a_target_without_a_directory_reports_it() {
    let mut app = app_saving_to(None);
    app.world_mut().write_message(SaveDiagnostics);
    app.update();
    assert!(matches!(
        status(&app),
        SaveDiagnosticsStatus::Failed(SaveFailure::NoDirectory)
    ));
}

#[test]
fn a_write_failure_is_reported_not_swallowed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let blocker = dir.path().join("file");
    fs::write(&blocker, "").expect("blocker");
    let mut app = app_saving_to(Some(blocker.join("sub")));
    app.world_mut().write_message(SaveDiagnostics);
    app.update();
    assert!(matches!(
        status(&app),
        SaveDiagnosticsStatus::Failed(SaveFailure::Export(_))
    ));
}

#[test]
fn a_saved_file_carries_the_call_section_when_call_lines_were_kept() {
    use elementium_app::diagnostics_export::{CALL_SECTION_HEADING, CallDiagnosticsLines};

    let dir = tempfile::tempdir().expect("tempdir");
    let calls = CallDiagnosticsLines::new(4);
    calls.push("call final=true".to_owned());
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .insert_resource(DiagnosticsDir(Some(dir.path().to_path_buf())))
        .add_plugins(SaveDiagnosticsPlugin::new(DiagnosticsBuffer::new(4)).with_call_lines(calls));
    app.world_mut().write_message(SaveDiagnostics);
    app.update();
    let path = match status(&app) {
        SaveDiagnosticsStatus::Saved(path) => Some(path.clone()),
        _ => None,
    };
    let text = fs::read_to_string(path.expect("status should be Saved")).expect("read back");
    assert!(text.contains(CALL_SECTION_HEADING), "{text}");
    assert!(text.contains("call final=true"), "{text}");
}
