//! Assembles the app's `tracing` subscriber (research R13).

use std::path::PathBuf;

use elementium_types::CorrelationId;
use tracing::{Dispatch, Span};

use crate::diagnostics_buffer::DiagnosticsBuffer;

/// Where the log goes and how much of it is kept.
#[derive(Debug, Clone)]
pub struct TracingConfig {
    pub log_path: PathBuf,
    pub buffer_capacity: usize,
    /// `EnvFilter` directive syntax, e.g. `info,wgpu=warn`.
    pub filter: String,
}

#[derive(Debug, thiserror::Error)]
pub enum SetupError {
    #[error("could not set the global tracing subscriber")]
    SetGlobal(#[from] tracing::dispatcher::SetGlobalDefaultError),
}

/// The assembled subscriber and the handles the app keeps for its lifetime.
pub struct Tracing {
    dispatch: Dispatch,
    diagnostics: DiagnosticsBuffer,
    correlation_id: CorrelationId,
    app_span: Span,
}

impl Tracing {
    #[must_use]
    pub const fn dispatch(&self) -> &Dispatch {
        &self.dispatch
    }

    #[must_use]
    pub const fn diagnostics(&self) -> &DiagnosticsBuffer {
        &self.diagnostics
    }

    #[must_use]
    pub const fn correlation_id(&self) -> &CorrelationId {
        &self.correlation_id
    }

    #[must_use]
    pub const fn app_span(&self) -> &Span {
        &self.app_span
    }
}

/// Build the subscriber without installing it.
///
/// # Errors
/// Never, in this stub.
pub fn build(config: TracingConfig) -> Result<Tracing, SetupError> {
    Ok(Tracing {
        dispatch: Dispatch::new(tracing_subscriber::registry()),
        diagnostics: DiagnosticsBuffer::new(config.buffer_capacity),
        correlation_id: CorrelationId::new(),
        app_span: Span::none(),
    })
}
