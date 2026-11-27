//! Opt-in OTLP export of traces, logs and call metrics (research R13), native builds only.
//!
//! Active only when `OTEL_EXPORTER_OTLP_ENDPOINT` is set; otherwise [`start`] returns
//! `Ok(None)` after one env read. Export is http/protobuf from the SDK's own batch threads,
//! so it needs no tokio runtime of its own, and it is redacted ([`redact`]) before anything is
//! queued, so no unredacted text leaves the process.

pub mod metrics;
pub mod redact;

use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use elementium_types::CorrelationId;
use opentelemetry::KeyValue;
use opentelemetry::metrics::MeterProvider as _;
use opentelemetry::trace::TracerProvider as _;
use opentelemetry_appender_tracing::layer::OpenTelemetryTracingBridge;
use opentelemetry_otlp::{Protocol, WithExportConfig as _};
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::error::OTelSdkResult;
use opentelemetry_sdk::logs::{BatchLogProcessor, LogBatch, LogExporter, SdkLoggerProvider};
use opentelemetry_sdk::metrics::data::ResourceMetrics;
use opentelemetry_sdk::metrics::exporter::PushMetricExporter;
use opentelemetry_sdk::metrics::{PeriodicReader, SdkMeterProvider, Temporality};
use opentelemetry_sdk::trace::{BatchSpanProcessor, SdkTracerProvider, SpanData, SpanExporter};
use tracing::Subscriber;
use tracing_subscriber::Layer;
use tracing_subscriber::filter::filter_fn;
use tracing_subscriber::registry::LookupSpan;

use self::redact::{RedactingLoggerProvider, RedactingSpanProcessor};

/// The standard variable that turns export on.
pub const ENDPOINT_ENV: &str = "OTEL_EXPORTER_OTLP_ENDPOINT";
const PROTOCOL_ENV: &str = "OTEL_EXPORTER_OTLP_PROTOCOL";
/// The only protocol built in. The SDK's other transports would add a gRPC stack (tonic and a
/// second runtime) for no benefit to a local collector.
const SUPPORTED_PROTOCOL: &str = "http/protobuf";

/// How long one export may take. A collector that is down must not stall the app; the
/// batch threads wait this long at most per attempt.
const EXPORT_TIMEOUT: Duration = Duration::from_secs(2);
/// How long closing the app waits for the final flush before giving up.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);
/// How often gauges are exported. The call diagnostics line itself is 10 s apart, so a
/// faster rate would only repeat values.
const METRIC_INTERVAL: Duration = Duration::from_secs(10);

/// Why export could not start. The app carries on without it.
#[derive(Debug, thiserror::Error)]
pub enum OtlpError {
    #[error("could not build the OTLP {signal} exporter for {endpoint}")]
    Exporter {
        signal: &'static str,
        endpoint: String,
        source: opentelemetry_otlp::ExporterBuildError,
    },
}

type ShutdownJob = Box<dyn FnOnce() -> OTelSdkResult + Send>;

/// The live providers. Dropping this flushes and shuts them down, bounded by
/// [`SHUTDOWN_TIMEOUT`].
#[derive(Debug)]
pub struct Otlp {
    endpoint: String,
    traces: SdkTracerProvider,
    logs: SdkLoggerProvider,
    metrics: SdkMeterProvider,
}

/// The protocol the environment asked for when it is not the one built in, so the app can
/// say it used http/protobuf instead.
#[must_use]
pub fn unsupported_protocol() -> Option<String> {
    std::env::var(PROTOCOL_ENV)
        .ok()
        .filter(|value| !value.trim().is_empty() && value.trim() != SUPPORTED_PROTOCOL)
}

/// Start export if the environment asks for it.
///
/// # Errors
/// Returns an error if an exporter cannot be built from the configured endpoint.
pub fn start(correlation_id: &CorrelationId) -> Result<Option<Otlp>, OtlpError> {
    let Some(endpoint) = std::env::var(ENDPOINT_ENV)
        .ok()
        .filter(|value| !value.trim().is_empty())
    else {
        return Ok(None);
    };
    let resource = Resource::builder()
        .with_service_name("elementium")
        .with_attributes([
            KeyValue::new("service.version", env!("CARGO_PKG_VERSION")),
            KeyValue::new("elementium.instance_id", correlation_id.to_string()),
        ])
        .build();
    let failed = Arc::new(AtomicBool::new(false));

    let span_exporter = opentelemetry_otlp::SpanExporter::builder()
        .with_http()
        .with_protocol(Protocol::HttpBinary)
        .with_timeout(EXPORT_TIMEOUT)
        .build()
        .map_err(|source| OtlpError::Exporter {
            signal: "trace",
            endpoint: endpoint.clone(),
            source,
        })?;
    let traces = SdkTracerProvider::builder()
        .with_span_processor(RedactingSpanProcessor::new(
            BatchSpanProcessor::builder(WarnOnce::new(span_exporter, &failed, &endpoint)).build(),
        ))
        .with_resource(resource.clone())
        .build();

    let log_exporter = opentelemetry_otlp::LogExporter::builder()
        .with_http()
        .with_protocol(Protocol::HttpBinary)
        .with_timeout(EXPORT_TIMEOUT)
        .build()
        .map_err(|source| OtlpError::Exporter {
            signal: "log",
            endpoint: endpoint.clone(),
            source,
        })?;
    let logs = SdkLoggerProvider::builder()
        .with_log_processor(
            BatchLogProcessor::builder(WarnOnce::new(log_exporter, &failed, &endpoint)).build(),
        )
        .with_resource(resource.clone())
        .build();

    let metric_exporter = opentelemetry_otlp::MetricExporter::builder()
        .with_http()
        .with_protocol(Protocol::HttpBinary)
        .with_timeout(EXPORT_TIMEOUT)
        .build()
        .map_err(|source| OtlpError::Exporter {
            signal: "metric",
            endpoint: endpoint.clone(),
            source,
        })?;
    let metrics = SdkMeterProvider::builder()
        .with_reader(
            PeriodicReader::builder(WarnOnce::new(metric_exporter, &failed, &endpoint))
                .with_interval(METRIC_INTERVAL)
                .build(),
        )
        .with_resource(resource)
        .build();

    Ok(Some(Otlp {
        endpoint,
        traces,
        logs,
        metrics,
    }))
}

impl Otlp {
    #[must_use]
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    /// The layers that feed the providers: spans to traces, events to logs, call
    /// diagnostics events to gauges.
    ///
    /// The export path's own HTTP stack logs through `tracing` too; those targets are kept
    /// out, or each export would produce the records that the next export carries.
    #[must_use]
    pub fn layers<S>(&self) -> Vec<Box<dyn Layer<S> + Send + Sync>>
    where
        S: Subscriber + for<'a> LookupSpan<'a> + Send + Sync,
    {
        let tracer = self.traces.tracer("elementium");
        let spans = tracing_opentelemetry::layer()
            .with_tracer(tracer)
            .with_filter(filter_fn(|meta| !is_export_noise(meta.target())));
        let events =
            OpenTelemetryTracingBridge::new(&RedactingLoggerProvider::new(self.logs.clone()))
                .with_filter(filter_fn(|meta| !is_export_noise(meta.target())));
        let calls = metrics::CallMetricsLayer::new(self.metrics.meter("elementium")).with_filter(
            filter_fn(|meta| meta.target() == metrics::CALL_DIAGNOSTICS_TARGET),
        );
        vec![Box::new(spans), Box::new(events), Box::new(calls)]
    }
}

fn is_export_noise(target: &str) -> bool {
    const PREFIXES: [&str; 7] = [
        "hyper",
        "hyper_util",
        "reqwest",
        "h2",
        "tower",
        "opentelemetry",
        "tracing_opentelemetry",
    ];
    // The crate itself or one of its `_`-suffixed siblings (`hyper_util`, `opentelemetry_sdk`).
    PREFIXES.iter().any(|prefix| {
        target
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with("::") || rest.starts_with('_'))
    })
}

impl Drop for Otlp {
    fn drop(&mut self) {
        let (done, results) = std::sync::mpsc::channel();
        let traces = self.traces.clone();
        let logs = self.logs.clone();
        let metrics = self.metrics.clone();
        let jobs: [(&str, ShutdownJob); 3] = [
            (
                "trace",
                Box::new(move || traces.shutdown_with_timeout(SHUTDOWN_TIMEOUT)),
            ),
            (
                "log",
                Box::new(move || logs.shutdown_with_timeout(SHUTDOWN_TIMEOUT)),
            ),
            (
                "metric",
                Box::new(move || metrics.shutdown_with_timeout(SHUTDOWN_TIMEOUT)),
            ),
        ];
        let mut started = 0_u8;
        for (signal, job) in jobs {
            let done = done.clone();
            let spawned = std::thread::Builder::new()
                .name(format!("otlp-shutdown-{signal}"))
                .spawn(move || {
                    // The receiver may have given up; nothing then wants the result.
                    let _ = done.send((signal, job()));
                });
            if spawned.is_ok() {
                started = started.saturating_add(1);
            }
        }
        drop(done);
        // The SDK bounds each shutdown by the timeout, so this wait is a backstop for a
        // thread that fails to return at all.
        let wait = SHUTDOWN_TIMEOUT.saturating_add(Duration::from_millis(500));
        let begun = std::time::Instant::now();
        for _ in 0..started {
            let left = wait.saturating_sub(begun.elapsed());
            match results.recv_timeout(left) {
                Ok((signal, Err(error))) => {
                    eprintln!("OTLP {signal} shutdown did not finish cleanly: {error}");
                }
                Ok((_, Ok(()))) => {}
                Err(_) => break,
            }
        }
    }
}

/// Wraps an exporter to log one warning, the first time any export fails, so an unreachable
/// collector is visible once and not on every batch. The flag is shared across signals.
#[derive(Debug)]
struct WarnOnce<E> {
    inner: E,
    warned: Arc<AtomicBool>,
    endpoint: String,
}

impl<E> WarnOnce<E> {
    fn new(inner: E, warned: &Arc<AtomicBool>, endpoint: &str) -> Self {
        Self {
            inner,
            warned: Arc::clone(warned),
            endpoint: endpoint.to_owned(),
        }
    }

    fn note(&self, result: &OTelSdkResult) {
        if let Err(error) = result
            && !self.warned.swap(true, Ordering::Relaxed)
        {
            tracing::warn!(
                endpoint = %self.endpoint,
                %error,
                "OTLP export failed; telemetry is dropped until the collector answers"
            );
        }
    }
}

impl<E: SpanExporter> SpanExporter for WarnOnce<E> {
    fn export(&self, batch: Vec<SpanData>) -> impl Future<Output = OTelSdkResult> + Send {
        let pending = self.inner.export(batch);
        async move {
            let result = pending.await;
            self.note(&result);
            result
        }
    }

    fn shutdown_with_timeout(&self, timeout: Duration) -> OTelSdkResult {
        self.inner.shutdown_with_timeout(timeout)
    }

    fn force_flush(&self) -> OTelSdkResult {
        self.inner.force_flush()
    }

    fn set_resource(&mut self, resource: &Resource) {
        self.inner.set_resource(resource);
    }
}

impl<E: LogExporter> LogExporter for WarnOnce<E> {
    async fn export(&self, batch: LogBatch<'_>) -> OTelSdkResult {
        let result = self.inner.export(batch).await;
        self.note(&result);
        result
    }

    fn shutdown_with_timeout(&self, timeout: Duration) -> OTelSdkResult {
        self.inner.shutdown_with_timeout(timeout)
    }

    fn set_resource(&mut self, resource: &Resource) {
        self.inner.set_resource(resource);
    }
}

impl<E: PushMetricExporter> PushMetricExporter for WarnOnce<E> {
    async fn export(&self, metrics: &ResourceMetrics) -> OTelSdkResult {
        let result = self.inner.export(metrics).await;
        self.note(&result);
        result
    }

    fn force_flush(&self) -> OTelSdkResult {
        self.inner.force_flush()
    }

    fn shutdown_with_timeout(&self, timeout: Duration) -> OTelSdkResult {
        self.inner.shutdown_with_timeout(timeout)
    }

    fn temporality(&self) -> Temporality {
        self.inner.temporality()
    }
}

#[cfg(test)]
mod tests;
