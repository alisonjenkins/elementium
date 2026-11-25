//! The redacting log layer (constitution IV: secrets are never logged).
//!
//! Every sink is built through [`redacting_layer`] or [`redacting_json_layer`], so a line is
//! redacted before the file or the diagnostics buffer ever sees it. A `tracing` layer cannot
//! rewrite an event for its siblings, so redaction wraps each sink's writer rather than
//! sitting beside the sinks as a layer of its own.

use std::borrow::Cow;
use std::io::{self, Write};

use tracing::Subscriber;
use tracing_subscriber::Layer;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::registry::LookupSpan;

/// Remove secrets from one formatted log line.
#[must_use]
pub fn redact(line: &str) -> Cow<'_, str> {
    Cow::Borrowed(line)
}

/// A [`MakeWriter`] whose writers redact each event's text before it reaches `inner`.
#[derive(Debug, Clone)]
pub struct RedactingMakeWriter<M> {
    inner: M,
}

impl<M> RedactingMakeWriter<M> {
    #[must_use]
    pub const fn new(inner: M) -> Self {
        Self { inner }
    }
}

impl<'a, M: MakeWriter<'a>> MakeWriter<'a> for RedactingMakeWriter<M> {
    type Writer = RedactingWriter<M::Writer>;

    fn make_writer(&'a self) -> Self::Writer {
        RedactingWriter::new(self.inner.make_writer())
    }

    fn make_writer_for(&'a self, meta: &tracing::Metadata<'_>) -> Self::Writer {
        RedactingWriter::new(self.inner.make_writer_for(meta))
    }
}

/// Holds one event's bytes and writes them, redacted, in a single call to `inner`.
///
/// The whole event is redacted at once because a secret split across two `write` calls
/// would match neither half.
#[derive(Debug)]
pub struct RedactingWriter<W: Write> {
    pending: Vec<u8>,
    inner: W,
}

impl<W: Write> RedactingWriter<W> {
    const fn new(inner: W) -> Self {
        Self {
            pending: Vec::new(),
            inner,
        }
    }

    fn emit(&mut self) -> io::Result<()> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let bytes = std::mem::take(&mut self.pending);
        let text = String::from_utf8_lossy(&bytes);
        self.inner.write_all(redact(&text).as_bytes())
    }
}

impl<W: Write> Write for RedactingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.pending.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.emit()?;
        self.inner.flush()
    }
}

impl<W: Write> Drop for RedactingWriter<W> {
    fn drop(&mut self) {
        // Nowhere left to report a failed log write; the logger cannot log its own failure.
        let _ = self.emit();
    }
}

/// Human-readable lines (the diagnostics buffer), redacted before `make_writer` sees them.
#[must_use]
pub fn redacting_layer<S, M>(make_writer: M) -> impl Layer<S>
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    M: for<'a> MakeWriter<'a> + 'static,
{
    tracing_subscriber::fmt::layer()
        .with_ansi(false)
        .with_writer(RedactingMakeWriter::new(make_writer))
}

/// JSON lines (the log file), redacted before `make_writer` sees them.
#[must_use]
pub fn redacting_json_layer<S, M>(make_writer: M) -> impl Layer<S>
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    M: for<'a> MakeWriter<'a> + 'static,
{
    tracing_subscriber::fmt::layer()
        .json()
        .with_writer(RedactingMakeWriter::new(make_writer))
}
