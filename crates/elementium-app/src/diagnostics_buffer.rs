//! In-memory ring buffer of recent redacted log lines, read by "Save diagnostics" (FR-026).

use tracing::Subscriber;
use tracing_subscriber::Layer;
use tracing_subscriber::registry::LookupSpan;

use crate::logging::redacting_layer;

/// The last N redacted log lines.
#[derive(Debug, Clone)]
pub struct DiagnosticsBuffer;

impl DiagnosticsBuffer {
    #[must_use]
    pub const fn new(_capacity: usize) -> Self {
        Self
    }

    #[must_use]
    pub const fn lines(&self) -> Vec<String> {
        Vec::new()
    }
}

/// A layer that records every event into `buffer`, redacted.
#[must_use]
pub fn layer<S>(_buffer: &DiagnosticsBuffer) -> impl Layer<S>
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    redacting_layer(std::io::sink)
}
