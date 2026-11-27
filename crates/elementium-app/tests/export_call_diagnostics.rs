//! FR-026: "Save diagnostics" holds the recent calls' diagnostics lines, and they survive a
//! chatty log.
#![cfg(not(target_arch = "wasm32"))]
#![allow(clippy::expect_used)]

use std::fs;
use std::time::{Duration, SystemTime};

use elementium_app::call::diagnostics::{DiagnosticsReporter, format_line};
use elementium_app::diagnostics_buffer::{DiagnosticsBuffer, layer};
use elementium_app::diagnostics_export::{
    CALL_SECTION_HEADING, CallDiagnosticsLines, LOG_SECTION_HEADING, call_lines_layer,
    export_with_calls,
};
use elementium_platform::call_media::TransportStats;
use tracing_subscriber::prelude::*;

fn now() -> SystemTime {
    SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_secs(1_000))
        .expect("test times are in range")
}

#[test]
fn the_layer_keeps_only_call_diagnostics_lines() {
    let calls = CallDiagnosticsLines::new(10);
    let subscriber = tracing_subscriber::registry().with(call_lines_layer(&calls));
    tracing::subscriber::with_default(subscriber, || {
        tracing::info!("an ordinary line");
        DiagnosticsReporter::default().finish(&TransportStats::default());
    });
    assert_eq!(
        calls.lines(),
        vec![format_line(&TransportStats::default(), true)]
    );
}

#[test]
fn the_ring_drops_the_oldest_line_when_full() {
    let calls = CallDiagnosticsLines::new(2);
    for n in 0..3 {
        calls.push(format!("line {n}"));
    }
    assert_eq!(calls.lines(), vec!["line 1", "line 2"]);
}

#[test]
fn a_chatty_log_does_not_push_call_lines_out_of_the_export() {
    let log = DiagnosticsBuffer::new(3);
    let calls = CallDiagnosticsLines::new(10);
    let subscriber = tracing_subscriber::registry()
        .with(layer(&log))
        .with(call_lines_layer(&calls));
    tracing::subscriber::with_default(subscriber, || {
        DiagnosticsReporter::default().finish(&TransportStats::default());
        for n in 0..20 {
            tracing::info!(n, "noise");
        }
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let path = export_with_calls(&log.lines(), &calls.lines(), dir.path(), now()).expect("export");
    let text = fs::read_to_string(path).expect("read");
    let call_at = text.find(CALL_SECTION_HEADING).expect("call section");
    let log_at = text.find(LOG_SECTION_HEADING).expect("log section");
    assert!(call_at < log_at, "call section first:\n{text}");
    let call_section = text.get(call_at..log_at).expect("section bounds");
    assert!(
        call_section.contains("call final=true state="),
        "the call line is in the call section:\n{text}"
    );
}

#[test]
fn without_call_lines_the_file_is_the_log_alone() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = export_with_calls(&["a".to_owned(), "b".to_owned()], &[], dir.path(), now())
        .expect("export");
    assert_eq!(fs::read_to_string(path).expect("read"), "a\nb\n");
}
