//! `LineWriter` stores one event as one buffer entry. These tests reach the private writer,
//! so they live in the module as a `#[path]` child. constitution III.
//!
//! Each body runs on a worker thread with a bounded wait. A `push` that loops forever (the
//! eviction bound broken by a mutant) then fails the test instead of hanging the test run.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use super::*;

fn bounded<T: Send + 'static>(body: impl FnOnce() -> T + Send + 'static) -> T {
    let (done, finished) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = done.send(body());
    });
    match finished.recv_timeout(Duration::from_secs(10)) {
        Ok(value) => value,
        Err(RecvTimeoutError::Timeout) => {
            panic!("DiagnosticsBuffer::push did not return within 10 s")
        }
        Err(RecvTimeoutError::Disconnected) => panic!("writer thread panicked"),
    }
}

#[test]
fn flush_stores_the_pending_event_as_one_line() {
    let lines = bounded(|| {
        let buffer = DiagnosticsBuffer::new(4);
        let mut writer = LineWriter {
            buffer: buffer.clone(),
            pending: Vec::new(),
        };
        writer.write_all(b"first line\n").expect("write");
        assert!(
            buffer.lines().is_empty(),
            "a write alone must not store the line"
        );
        writer.flush().expect("flush");
        buffer.lines()
    });
    assert_eq!(lines, vec!["first line".to_owned()]);
}

#[test]
fn flush_with_nothing_pending_stores_nothing() {
    let lines = bounded(|| {
        let buffer = DiagnosticsBuffer::new(4);
        let mut writer = LineWriter {
            buffer: buffer.clone(),
            pending: Vec::new(),
        };
        writer.flush().expect("flush");
        buffer.lines()
    });
    assert!(lines.is_empty());
}
