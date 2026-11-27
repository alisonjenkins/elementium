//! Research R13: the app's subscriber redacts before the file and the buffer, writes a
//! private log file, and opens an app-instance span carrying a `CorrelationId`.
#![cfg(not(target_arch = "wasm32"))]
// A test that cannot set itself up should stop loudly.
#![allow(clippy::expect_used)]

use elementium_app::tracing_setup::{Tracing, TracingConfig, bridge_log_records, build};

const TOKEN: &str = "syt_YWxpY2U_AbCdEfGhIjKlMnOp_0aBcDe";

fn config(dir: &tempfile::TempDir) -> TracingConfig {
    TracingConfig {
        log_path: dir.path().join("logs").join("elementium.log"),
        buffer_capacity: 16,
        filter: "info".to_owned(),
    }
}

fn log_inside_app_span(tracing: &Tracing, f: impl FnOnce()) {
    tracing::dispatcher::with_default(tracing.dispatch(), || tracing.app_span().in_scope(f));
}

#[test]
fn secrets_reach_neither_the_file_nor_the_buffer() {
    let dir = tempfile::tempdir().expect("tempdir");
    let cfg = config(&dir);
    let path = cfg.log_path.clone();
    let tracing = build(&cfg).expect("build");
    log_inside_app_span(&tracing, || {
        tracing::info!(access_token = TOKEN, "login finished");
    });
    let buffer = tracing.diagnostics().clone();
    drop(tracing);

    let file = std::fs::read_to_string(&path).expect("read log");
    let buffered = buffer.lines().join("\n");
    for (sink, text) in [("file", &file), ("buffer", &buffered)] {
        assert!(
            text.contains("login finished"),
            "{sink} lost the event: {text}"
        );
        assert!(
            !text.contains("AbCdEfGhIjKlMnOp"),
            "{sink} leaked the token: {text}"
        );
    }
}

#[cfg(unix)]
#[test]
fn log_file_is_created_private() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = tempfile::tempdir().expect("tempdir");
    let cfg = config(&dir);
    let path = cfg.log_path.clone();
    let tracing = build(&cfg).expect("build");
    drop(tracing);

    let mode = std::fs::metadata(&path)
        .expect("log file missing")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600, "mode was {mode:o}");
}

#[cfg(unix)]
#[test]
fn an_existing_world_readable_log_is_tightened() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = tempfile::tempdir().expect("tempdir");
    let cfg = config(&dir);
    let path = cfg.log_path.clone();
    std::fs::create_dir_all(path.parent().unwrap_or_else(|| dir.path())).expect("test setup");
    std::fs::write(&path, "old line\n").expect("test setup");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).expect("test setup");

    drop(build(&cfg).expect("build"));

    let mode = std::fs::metadata(&path)
        .expect("test setup")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600, "mode was {mode:o}");
    let text = std::fs::read_to_string(&path).expect("test setup");
    assert!(
        text.starts_with("old line"),
        "existing log must be appended to: {text}"
    );
}

#[test]
fn startup_opens_an_app_instance_span_with_a_correlation_id() {
    let dir = tempfile::tempdir().expect("tempdir");
    let cfg = config(&dir);
    let path = cfg.log_path.clone();
    let tracing = build(&cfg).expect("build");
    let id = tracing.correlation_id().to_string();
    log_inside_app_span(&tracing, || tracing::info!("inside the app"));
    let buffer = tracing.diagnostics().clone();
    drop(tracing);

    assert!(!id.is_empty());
    let file = std::fs::read_to_string(&path).expect("read log");
    let buffered = buffer.lines().join("\n");
    for (sink, text) in [("file", &file), ("buffer", &buffered)] {
        assert!(
            text.contains("app_instance"),
            "{sink} has no app span: {text}"
        );
        assert!(
            text.contains(&id),
            "{sink} lacks the correlation id {id}: {text}"
        );
    }
}

#[test]
fn log_crate_records_reach_the_subscriber() {
    let dir = tempfile::tempdir().expect("tempdir");
    let tracing = build(&config(&dir)).expect("build");
    // wgpu and other dependencies log through the `log` crate. A second call must not panic.
    bridge_log_records();
    bridge_log_records();
    log_inside_app_span(&tracing, || log::warn!("adapter lost from a log line"));

    let buffered = tracing.diagnostics().lines().join("\n");
    assert!(
        buffered.contains("adapter lost from a log line"),
        "the log record never reached the buffer: {buffered}"
    );
}

#[test]
fn an_unparseable_filter_is_an_error_not_a_silent_default() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut cfg = config(&dir);
    cfg.filter = "info,=[not a directive".to_owned();
    assert!(build(&cfg).is_err());
}

#[test]
fn call_diagnostics_lines_are_kept_apart_from_the_log_buffer() {
    let dir = tempfile::tempdir().expect("tempdir");
    let tracing = build(&config(&dir)).expect("build");
    log_inside_app_span(&tracing, || {
        tracing::info!(target: "call_diagnostics", line = "call final=false", "report");
        tracing::info!("an ordinary line");
    });
    assert_eq!(tracing.call_lines().lines(), vec!["call final=false"]);
}
