//! The browser's `tracing` subscriber (research R13): redacted lines go to the console and
//! into the diagnostics ring that "Save diagnostics" reads.
//!
//! Decided overnight, review: `tracing-web` (the R13 candidate) fits, so its console writer is
//! used. It is wrapped by [`crate::redact`] so redaction runs before the console sees a line.

use tracing::Dispatch;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::prelude::*;
use tracing_web::MakeConsoleWriter;

use crate::diagnostics_buffer::{self, DiagnosticsBuffer};
use crate::redact::redacting_layer;

/// Why the subscriber could not be built or installed.
#[derive(Debug, thiserror::Error)]
pub enum SetupError {
    #[error("log filter {filter:?} is not valid")]
    Filter {
        filter: String,
        source: tracing_subscriber::filter::ParseError,
    },
    #[error("a global tracing subscriber is already installed")]
    SetGlobal(#[from] tracing::dispatcher::SetGlobalDefaultError),
}

/// The assembled subscriber and the buffer the app keeps for "Save diagnostics".
#[derive(Debug)]
pub struct WebTracing {
    dispatch: Dispatch,
    diagnostics: DiagnosticsBuffer,
}

impl WebTracing {
    #[must_use]
    pub const fn dispatch(&self) -> &Dispatch {
        &self.dispatch
    }

    #[must_use]
    pub const fn diagnostics(&self) -> &DiagnosticsBuffer {
        &self.diagnostics
    }
}

/// Build the subscriber without installing it: console sink, then the diagnostics buffer,
/// each behind the redacting writer. `filter` is `EnvFilter` directive syntax.
///
/// # Errors
/// Returns [`SetupError::Filter`] if `filter` does not parse.
pub fn build(filter: &str, buffer_capacity: usize) -> Result<WebTracing, SetupError> {
    let env_filter = EnvFilter::try_new(filter).map_err(|source| SetupError::Filter {
        filter: filter.to_owned(),
        source,
    })?;
    let diagnostics = DiagnosticsBuffer::new(buffer_capacity);
    let subscriber = tracing_subscriber::registry()
        .with(env_filter)
        .with(redacting_layer(MakeConsoleWriter))
        .with(diagnostics_buffer::layer(&diagnostics));
    Ok(WebTracing {
        dispatch: Dispatch::new(subscriber),
        diagnostics,
    })
}

/// Build the subscriber and make it the page-wide default.
///
/// # Errors
/// As [`build`], and if another global subscriber is already installed.
pub fn init(filter: &str, buffer_capacity: usize) -> Result<WebTracing, SetupError> {
    let tracing = build(filter, buffer_capacity)?;
    tracing::dispatcher::set_global_default(tracing.dispatch.clone())?;
    Ok(tracing)
}
