#![allow(clippy::unwrap_used, clippy::expect_used)]

use opentelemetry::trace::TracerProvider as _;
use opentelemetry_appender_tracing::layer::OpenTelemetryTracingBridge;
use opentelemetry_sdk::logs::{InMemoryLogExporter, SimpleLogProcessor};
use opentelemetry_sdk::trace::{InMemorySpanExporter, SdkTracerProvider, SimpleSpanProcessor};
use tracing_subscriber::prelude::*;

use super::*;

/// Shaped like a Matrix access token, which the redaction patterns remove.
const TOKEN: &str = "syt_abcdefghijklmnop1234";

fn texts(attributes: &[KeyValue]) -> Vec<String> {
    attributes
        .iter()
        .map(|kv| format!("{}={}", kv.key, kv.value))
        .collect()
}

#[test]
fn span_attributes_reach_the_exporter_redacted() {
    let exporter = InMemorySpanExporter::default();
    let provider = SdkTracerProvider::builder()
        .with_span_processor(RedactingSpanProcessor::new(SimpleSpanProcessor::new(
            exporter.clone(),
        )))
        .build();
    let subscriber = tracing_subscriber::registry()
        .with(tracing_opentelemetry::layer().with_tracer(provider.tracer("test")));

    tracing::subscriber::with_default(subscriber, || {
        let detail = format!("using {TOKEN}");
        let span = tracing::info_span!(
            "sync",
            detail = %detail,
            password = "hunter2hunter2",
            room = "!abc:example.org"
        );
        drop(span.entered());
    });

    let spans = exporter.get_finished_spans().expect("spans are readable");
    let span = spans.first().expect("one span was exported");
    let seen = texts(&span.attributes).join("\n");
    assert!(
        !seen.contains(TOKEN),
        "token leaked in span attributes:\n{seen}"
    );
    assert!(!seen.contains("hunter2"), "password leaked:\n{seen}");
    assert!(
        seen.contains("<redacted"),
        "nothing was marked redacted:\n{seen}"
    );
    assert!(
        seen.contains("room=!abc:example.org"),
        "harmless fields must pass through unchanged:\n{seen}"
    );
}

#[test]
fn log_body_and_attributes_reach_the_exporter_redacted() {
    let exporter = InMemoryLogExporter::default();
    let provider = SdkLoggerProvider::builder()
        .with_log_processor(SimpleLogProcessor::new(exporter.clone()))
        .build();
    let subscriber = tracing_subscriber::registry().with(OpenTelemetryTracingBridge::new(
        &RedactingLoggerProvider::new(provider),
    ));

    // Read inside the scope: dropping the subscriber drops the provider, and the in-memory
    // exporter empties itself when its provider shuts down.
    let logs = tracing::subscriber::with_default(subscriber, || {
        tracing::warn!(target: "elementium_test", session = TOKEN, "refresh with {TOKEN} failed");
        exporter.get_emitted_logs().expect("logs are readable")
    });
    let record = &logs.first().expect("one record was exported").record;
    let body = format!("{:?}", record.body());
    let attributes = format!("{:?}", record.attributes_iter().collect::<Vec<_>>());
    assert!(!body.contains(TOKEN), "token leaked in log body: {body}");
    assert!(
        body.contains("<redacted:token>"),
        "body not redacted: {body}"
    );
    assert!(
        !attributes.contains(TOKEN),
        "token leaked in log attributes: {attributes}"
    );
    assert_eq!(
        record.severity_text(),
        Some("WARN"),
        "level survives the rebuild"
    );
    assert_eq!(
        record.target().map(AsRef::as_ref),
        Some("elementium_test"),
        "target survives the rebuild"
    );
}

#[test]
fn a_secret_named_field_is_blanked_even_when_its_value_looks_plain() {
    assert_eq!(redact_value("password", "hunter2hunter2"), REDACTED_VALUE);
    assert_eq!(redact_value("room", "!abc:example.org"), "!abc:example.org");
}
