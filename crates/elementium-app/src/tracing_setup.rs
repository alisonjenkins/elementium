//! Assembles the app's `tracing` subscriber (research R13).

use std::fs::{File, OpenOptions};
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};

use elementium_types::CorrelationId;
use tracing::{Dispatch, Span};
use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::prelude::*;

use crate::diagnostics_buffer::{self, DiagnosticsBuffer};
use crate::diagnostics_export::{CallDiagnosticsLines, call_lines_layer};
use crate::logging::{redacting_json_layer, redacting_layer};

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
    #[error("log filter {filter:?} is not valid")]
    Filter {
        filter: String,
        source: tracing_subscriber::filter::ParseError,
    },
    #[error("could not create the log directory {}", path.display())]
    CreateLogDir {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("could not open the log file {}", path.display())]
    OpenLog {
        path: PathBuf,
        source: std::io::Error,
    },
    #[cfg(unix)]
    #[error("could not restrict the log file {} to its owner", path.display())]
    RestrictLog {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("a global tracing subscriber is already installed")]
    SetGlobal(#[from] tracing::dispatcher::SetGlobalDefaultError),
}

/// The assembled subscriber and the handles the app keeps for its lifetime.
pub struct Tracing {
    dispatch: Dispatch,
    diagnostics: DiagnosticsBuffer,
    call_lines: CallDiagnosticsLines,
    correlation_id: CorrelationId,
    app_span: Span,
    // Flushes the log file's background writer when the app drops this.
    _log_guard: WorkerGuard,
    // Flushes and shuts down the OTLP exporters when the app drops this.
    #[cfg(feature = "otlp")]
    _otlp: Option<crate::otlp::Otlp>,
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
    pub const fn call_lines(&self) -> &CallDiagnosticsLines {
        &self.call_lines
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
/// Sinks, in order: the JSON log file, the diagnostics ring buffer, the call diagnostics
/// lines, stderr. Each is built
/// through the redacting layers in [`crate::logging`], so redaction runs before any of them
/// sees a line. The app-instance span is opened here so that every later event carries the
/// instance's [`CorrelationId`].
///
/// # Errors
/// Returns an error if the filter does not parse or the log file cannot be created or
/// made private.
pub fn build(config: &TracingConfig) -> Result<Tracing, SetupError> {
    let filter = EnvFilter::try_new(&config.filter).map_err(|source| SetupError::Filter {
        filter: config.filter.clone(),
        source,
    })?;
    let file = open_private_log(&config.log_path)?;
    let (file_writer, log_guard) = tracing_appender::non_blocking(file);
    let diagnostics = DiagnosticsBuffer::new(config.buffer_capacity);
    let call_lines = CallDiagnosticsLines::default();

    let correlation_id = CorrelationId::new();
    #[cfg(feature = "otlp")]
    let (otlp, otlp_error) = match crate::otlp::start(&correlation_id) {
        Ok(otlp) => (otlp, None),
        Err(error) => (None, Some(error)),
    };

    let registry = tracing_subscriber::registry().with(filter);
    #[cfg(feature = "otlp")]
    let registry = registry.with(otlp.as_ref().map(crate::otlp::Otlp::layers));
    let subscriber = registry
        .with(redacting_json_layer(file_writer))
        .with(diagnostics_buffer::layer(&diagnostics))
        .with(call_lines_layer(&call_lines))
        .with(redacting_layer(std::io::stderr));
    let dispatch = Dispatch::new(subscriber);

    let app_span = tracing::dispatcher::with_default(&dispatch, || {
        let span = tracing::info_span!("app_instance", correlation_id = %correlation_id);
        span.in_scope(|| tracing::info!(log_path = %config.log_path.display(), "logging started"));
        #[cfg(feature = "otlp")]
        span.in_scope(|| report_otlp(otlp.as_ref(), otlp_error.as_ref()));
        span
    });

    Ok(Tracing {
        dispatch,
        diagnostics,
        call_lines,
        correlation_id,
        app_span,
        _log_guard: log_guard,
        #[cfg(feature = "otlp")]
        _otlp: otlp,
    })
}

#[cfg(feature = "otlp")]
fn report_otlp(otlp: Option<&crate::otlp::Otlp>, error: Option<&crate::otlp::OtlpError>) {
    if let Some(error) = error {
        tracing::warn!(%error, "OTLP export is off: the exporter could not be built");
    }
    if let Some(otlp) = otlp {
        tracing::info!(endpoint = %otlp.endpoint(), "OTLP export on (http/protobuf)");
        if let Some(asked) = crate::otlp::unsupported_protocol() {
            tracing::warn!(
                asked,
                "OTEL_EXPORTER_OTLP_PROTOCOL is not supported; using http/protobuf"
            );
        }
    }
}

/// Route records from the `log` crate (wgpu, naga and most other dependencies) into `tracing`.
///
/// Safe to call more than once. If another `log` logger is already installed it stays, and
/// the records then do not reach `tracing`.
pub fn bridge_log_records() {
    // `registry().init()` would do this itself, but `init` below installs the dispatcher
    // directly, so nothing else does. An error only means a logger is already set.
    drop(tracing_log::LogTracer::init());
}

/// Build the subscriber and make it the process-wide default.
///
/// # Errors
/// As [`build`], and if another global subscriber is already installed.
pub fn init(config: &TracingConfig) -> Result<Tracing, SetupError> {
    let tracing = build(config)?;
    tracing::dispatcher::set_global_default(tracing.dispatch.clone())?;
    bridge_log_records();
    Ok(tracing)
}

/// Open the log for appending, owner-only. The log holds call and account diagnostics, so
/// a file left readable by others by an earlier version or a loose umask is tightened too.
fn open_private_log(path: &Path) -> Result<File, SetupError> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|source| SetupError::CreateLogDir {
            path: dir.to_path_buf(),
            source,
        })?;
    }
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    options.mode(0o600);
    let file = options.open(path).map_err(|source| SetupError::OpenLog {
        path: path.to_path_buf(),
        source,
    })?;
    #[cfg(unix)]
    file.set_permissions(std::fs::Permissions::from_mode(0o600))
        .map_err(|source| SetupError::RestrictLog {
            path: path.to_path_buf(),
            source,
        })?;
    Ok(file)
}
