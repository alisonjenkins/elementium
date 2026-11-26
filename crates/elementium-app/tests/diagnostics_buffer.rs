//! FR-026: "Save diagnostics" reads the last N redacted log lines from memory.

#![allow(clippy::panic)]

use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use elementium_app::diagnostics_buffer::{DiagnosticsBuffer, layer};
use tracing_subscriber::prelude::*;

/// Runs `f` on a worker thread and waits a bounded time for it. A `push` that loops forever
/// (an eviction bound broken by a mutant) then fails the test instead of hanging the run.
fn run_with<F: FnOnce() + Send + 'static>(buffer: &DiagnosticsBuffer, f: F) {
    let worker_buffer = buffer.clone();
    let (done, finished) = mpsc::channel();
    std::thread::spawn(move || {
        let subscriber = tracing_subscriber::registry().with(layer(&worker_buffer));
        tracing::subscriber::with_default(subscriber, f);
        let _ = done.send(());
    });
    match finished.recv_timeout(Duration::from_secs(10)) {
        Ok(()) => {}
        Err(RecvTimeoutError::Timeout) => {
            panic!("logging did not return within 10 s: DiagnosticsBuffer::push is looping")
        }
        Err(RecvTimeoutError::Disconnected) => panic!("logging thread panicked"),
    }
}

#[test]
fn keeps_the_last_n_lines_and_drops_the_oldest() {
    let buffer = DiagnosticsBuffer::new(3);
    run_with(&buffer, || {
        for i in 0..5 {
            tracing::info!("event number {i}");
        }
    });
    let lines = buffer.lines();
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert!(
        lines.first().is_some_and(|l| l.contains("event number 2")),
        "{lines:?}"
    );
    assert!(
        lines.get(1).is_some_and(|l| l.contains("event number 3")),
        "{lines:?}"
    );
    assert!(
        lines.get(2).is_some_and(|l| l.contains("event number 4")),
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .all(|l| !l.contains("event number 0") && !l.contains("event number 1")),
        "{lines:?}"
    );
}

#[test]
fn holds_fewer_lines_than_capacity_without_padding() {
    let buffer = DiagnosticsBuffer::new(10);
    run_with(&buffer, || tracing::info!("only one"));
    assert_eq!(buffer.lines().len(), 1);
}

#[test]
fn stored_lines_are_redacted() {
    let buffer = DiagnosticsBuffer::new(4);
    run_with(&buffer, || {
        tracing::info!(
            access_token = "syt_YWxpY2U_AbCdEfGhIjKlMnOp_0aBcDe",
            "login finished"
        );
    });
    let joined = buffer.lines().join("\n");
    assert!(joined.contains("login finished"), "{joined}");
    assert!(
        !joined.contains("AbCdEfGhIjKlMnOp"),
        "token leaked: {joined}"
    );
}

#[test]
fn a_zero_capacity_buffer_keeps_nothing() {
    let buffer = DiagnosticsBuffer::new(0);
    run_with(&buffer, || tracing::info!("dropped at once"));
    assert!(buffer.lines().is_empty());
}

#[test]
fn lines_carry_no_trailing_newline() {
    let buffer = DiagnosticsBuffer::new(2);
    run_with(&buffer, || tracing::info!("tidy"));
    assert!(
        buffer.lines().iter().all(|l| !l.ends_with('\n')),
        "{:?}",
        buffer.lines()
    );
}
