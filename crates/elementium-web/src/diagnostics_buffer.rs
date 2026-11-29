//! In-memory ring of recent redacted log lines, read by "Save diagnostics" (FR-026).
//!
//! Decided overnight, review: a small copy of `elementium-app`'s `diagnostics_buffer.rs`, for
//! the reason given in [`crate::redact`]. It keeps the events' redacted lines only.

use std::collections::VecDeque;
use std::io::{self, Write};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tracing::Subscriber;
use tracing_subscriber::Layer;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::registry::LookupSpan;

use crate::redact::redacting_layer;

/// The last N redacted log lines, one entry per event. Cloning shares the same buffer.
#[derive(Debug, Clone)]
pub struct DiagnosticsBuffer {
    ring: Arc<Mutex<Ring>>,
}

#[derive(Debug)]
struct Ring {
    capacity: usize,
    lines: VecDeque<String>,
}

impl DiagnosticsBuffer {
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self {
            ring: Arc::new(Mutex::new(Ring {
                capacity,
                lines: VecDeque::with_capacity(capacity),
            })),
        }
    }

    /// The retained lines, oldest first.
    #[must_use]
    pub fn lines(&self) -> Vec<String> {
        self.lock().lines.iter().cloned().collect()
    }

    fn push(&self, line: String) {
        let mut ring = self.lock();
        if ring.capacity == 0 {
            return;
        }
        while ring.lines.len() >= ring.capacity {
            ring.lines.pop_front();
        }
        ring.lines.push_back(line);
    }

    // A panic elsewhere must not stop diagnostics from being saved afterwards.
    fn lock(&self) -> MutexGuard<'_, Ring> {
        self.ring.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A layer that records every event into `buffer`, redacted.
#[must_use]
pub fn layer<S>(buffer: &DiagnosticsBuffer) -> impl Layer<S>
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    redacting_layer(BufferSink(buffer.clone()))
}

#[derive(Debug, Clone)]
struct BufferSink(DiagnosticsBuffer);

impl MakeWriter<'_> for BufferSink {
    type Writer = LineWriter;

    fn make_writer(&self) -> LineWriter {
        LineWriter {
            buffer: self.0.clone(),
            pending: Vec::new(),
        }
    }
}

/// Collects one event's bytes and stores them as a single buffer entry.
#[derive(Debug)]
struct LineWriter {
    buffer: DiagnosticsBuffer,
    pending: Vec<u8>,
}

impl LineWriter {
    fn store(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        let bytes = std::mem::take(&mut self.pending);
        let text = String::from_utf8_lossy(&bytes);
        self.buffer
            .push(text.trim_end_matches(['\r', '\n']).to_owned());
    }
}

impl Write for LineWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.pending.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.store();
        Ok(())
    }
}

impl Drop for LineWriter {
    fn drop(&mut self) {
        self.store();
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::io::Write;

    use tracing_subscriber::fmt::MakeWriter;
    use tracing_subscriber::prelude::*;

    use super::{BufferSink, DiagnosticsBuffer, layer};

    #[test]
    fn flush_stores_the_line_without_waiting_for_drop() {
        let buffer = DiagnosticsBuffer::new(2);
        let mut writer = BufferSink(buffer.clone()).make_writer();
        writer.write_all(b"one\n").unwrap();
        writer.flush().unwrap();
        assert_eq!(buffer.lines(), vec!["one".to_owned()]);
        drop(writer);
        assert_eq!(
            buffer.lines(),
            vec!["one".to_owned()],
            "a line is stored once"
        );
    }

    #[test]
    fn keeps_only_the_newest_lines_and_redacts() {
        let buffer = DiagnosticsBuffer::new(2);
        let subscriber = tracing_subscriber::registry().with(layer(&buffer));
        tracing::subscriber::with_default(subscriber, || {
            tracing::info!("one");
            tracing::info!("two password=hunter2");
            tracing::info!("three");
        });
        let lines = buffer.lines();
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(
            lines
                .first()
                .is_some_and(|line| line.contains("two") && !line.contains("hunter2")),
            "{lines:?}"
        );
        assert!(
            lines.get(1).is_some_and(|line| line.contains("three")),
            "{lines:?}"
        );
    }
}
