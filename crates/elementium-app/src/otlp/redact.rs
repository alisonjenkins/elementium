//! Redaction for what leaves the process over OTLP (constitution IV).
//!
//! The file and stderr sinks redact their formatted text. OTLP carries structured values
//! instead, so every string in a span (name, attributes, event names and attributes, error
//! status) and in a log record (body and attributes) goes through [`crate::logging::redact`]
//! here, before the batch processor queues it. The wrappers sit in front of the SDK's own
//! processor and logger, so nothing reaches an exporter unredacted.

use std::borrow::Cow;
use std::collections::HashMap;
use std::time::Duration;

use opentelemetry::logs::{AnyValue, LogRecord as _, Logger, LoggerProvider, Severity};
use opentelemetry::trace::Status;
use opentelemetry::{Array, Context, InstrumentationScope, Key, KeyValue, StringValue, Value};
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::error::OTelSdkResult;
use opentelemetry_sdk::logs::{SdkLogRecord, SdkLogger, SdkLoggerProvider};
use opentelemetry_sdk::trace::{Span, SpanData, SpanProcessor};

use crate::logging::redact;

/// What replaces a value whose attribute name marks it as a secret.
const REDACTED_VALUE: &str = "<redacted>";

/// `value` with secrets removed. `key` is the attribute name: the log patterns key off
/// `name=value` text, so the pair is checked as one too, which catches `token = "abc"` style
/// fields whose value alone looks harmless.
fn redact_value(key: &str, value: &str) -> Cow<'static, str> {
    let cleaned = redact(value);
    let pair = format!("{key}={cleaned}");
    if matches!(redact(&pair), Cow::Owned(_)) {
        return Cow::Borrowed(REDACTED_VALUE);
    }
    match cleaned {
        Cow::Borrowed(_) => Cow::Owned(value.to_owned()),
        Cow::Owned(text) => Cow::Owned(text),
    }
}

fn redact_string(text: &str) -> Cow<'static, str> {
    match redact(text) {
        Cow::Borrowed(_) => Cow::Owned(text.to_owned()),
        Cow::Owned(text) => Cow::Owned(text),
    }
}

fn redact_attribute(attribute: &mut KeyValue) {
    let key = attribute.key.as_str().to_owned();
    match &mut attribute.value {
        Value::String(text) => {
            let cleaned = redact_value(&key, text.as_str());
            *text = StringValue::from(cleaned);
        }
        Value::Array(Array::String(items)) => {
            for item in items {
                let cleaned = redact_value(&key, item.as_str());
                *item = StringValue::from(cleaned);
            }
        }
        // Numbers and booleans carry no text; the enum is non-exhaustive, so the rest too.
        _ => {}
    }
}

fn redact_any(key: &str, value: AnyValue) -> AnyValue {
    match value {
        AnyValue::String(text) => AnyValue::String(redact_value(key, text.as_str()).into()),
        AnyValue::ListAny(items) => AnyValue::ListAny(Box::new(
            items
                .into_iter()
                .map(|item| redact_any(key, item))
                .collect(),
        )),
        AnyValue::Map(map) => AnyValue::Map(Box::new(
            map.into_iter()
                .map(|(name, item)| {
                    let item = redact_any(name.as_str(), item);
                    (name, item)
                })
                .collect::<HashMap<Key, AnyValue>>(),
        )),
        other => other,
    }
}

/// Redacts a span's strings as it ends, then hands it to `next`.
#[derive(Debug)]
pub struct RedactingSpanProcessor<P> {
    next: P,
}

impl<P> RedactingSpanProcessor<P> {
    pub const fn new(next: P) -> Self {
        Self { next }
    }
}

impl<P: SpanProcessor> SpanProcessor for RedactingSpanProcessor<P> {
    fn on_start(&self, span: &mut Span, cx: &Context) {
        self.next.on_start(span, cx);
    }

    fn on_end(&self, mut span: SpanData) {
        span.name = redact_string(&span.name);
        span.attributes.iter_mut().for_each(redact_attribute);
        for event in &mut span.events.events {
            event.name = redact_string(&event.name);
            event.attributes.iter_mut().for_each(redact_attribute);
        }
        for link in &mut span.links.links {
            link.attributes.iter_mut().for_each(redact_attribute);
        }
        if let Status::Error { description } = &span.status {
            span.status = Status::Error {
                description: redact_string(description),
            };
        }
        self.next.on_end(span);
    }

    fn force_flush(&self) -> OTelSdkResult {
        self.next.force_flush()
    }

    fn shutdown_with_timeout(&self, timeout: Duration) -> OTelSdkResult {
        self.next.shutdown_with_timeout(timeout)
    }

    fn set_resource(&mut self, resource: &Resource) {
        self.next.set_resource(resource);
    }
}

/// A logger provider whose loggers redact each record's body and attributes before
/// emitting it. The tracing bridge takes any [`LoggerProvider`], so this slots in front of
/// the SDK's.
#[derive(Debug, Clone)]
pub struct RedactingLoggerProvider {
    inner: SdkLoggerProvider,
}

impl RedactingLoggerProvider {
    #[must_use]
    pub const fn new(inner: SdkLoggerProvider) -> Self {
        Self { inner }
    }
}

impl LoggerProvider for RedactingLoggerProvider {
    type Logger = RedactingLogger;

    fn logger_with_scope(&self, scope: InstrumentationScope) -> Self::Logger {
        RedactingLogger {
            inner: self.inner.logger_with_scope(scope),
        }
    }
}

#[derive(Debug, Clone)]
pub struct RedactingLogger {
    inner: SdkLogger,
}

impl Logger for RedactingLogger {
    type LogRecord = SdkLogRecord;

    fn create_log_record(&self) -> Self::LogRecord {
        self.inner.create_log_record()
    }

    /// The record's attributes cannot be edited in place, so a fresh record is built from
    /// the redacted parts.
    fn emit(&self, record: Self::LogRecord) {
        let mut clean = self.inner.create_log_record();
        if let Some(name) = record.event_name() {
            clean.set_event_name(name);
        }
        if let Some(target) = record.target() {
            clean.set_target(target.clone());
        }
        if let Some(time) = record.timestamp() {
            clean.set_timestamp(time);
        }
        if let Some(time) = record.observed_timestamp() {
            clean.set_observed_timestamp(time);
        }
        if let Some(text) = record.severity_text() {
            clean.set_severity_text(text);
        }
        if let Some(number) = record.severity_number() {
            clean.set_severity_number(number);
        }
        if let Some(context) = record.trace_context() {
            clean.set_trace_context(context.trace_id, context.span_id, context.trace_flags);
        }
        if let Some(body) = record.body() {
            clean.set_body(redact_any("body", body.clone()));
        }
        for (key, value) in record.attributes_iter() {
            clean.add_attribute(key.clone(), redact_any(key.as_str(), value.clone()));
        }
        self.inner.emit(clean);
    }

    fn event_enabled(&self, level: Severity, target: &str, name: Option<&str>) -> bool {
        self.inner.event_enabled(level, target, name)
    }
}

#[cfg(test)]
mod tests;
