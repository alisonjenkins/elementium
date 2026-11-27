//! The numeric fields of the throttled `call_diagnostics` event as OTLP gauges.
//!
//! The call path emits one event per call every 10 s whose only structured field is `line`, a
//! `key=value` text (call/diagnostics.rs). This layer reads that line instead of asking the
//! call path for a second event, so instrumented code is untouched (R13). Each numeric field
//! becomes the gauge `elementium.call.<field>`; the section it came from (`call`,
//! `video_out`, `audio_out`, `in`) and its text fields (`track`, `source`, `participant`, ...)
//! are the gauge's attributes. `na` (not measured) is skipped, not reported as zero.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use opentelemetry::KeyValue;
use opentelemetry::metrics::{Gauge, Meter};
use tracing::field::{Field, Visit};
use tracing::{Event, Subscriber};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::Context;

use crate::logging::redact;

/// The tracing target of the event (call/diagnostics.rs).
pub const CALL_DIAGNOSTICS_TARGET: &str = "call_diagnostics";
/// Fields that say nothing a graph needs, or that would add a series per call end.
const SKIPPED_TEXT_FIELDS: [&str; 1] = ["final"];

/// One numeric field of one section of the line.
#[derive(Debug, Clone, PartialEq)]
pub struct Sample {
    pub name: String,
    pub value: f64,
    pub attributes: Vec<(String, String)>,
}

/// The gauges for every numeric field in `line`.
#[must_use]
pub fn parse_line(line: &str) -> Vec<Sample> {
    let mut samples = Vec::new();
    for section in line.split(" | ") {
        let mut words = section.split_whitespace();
        let Some(kind) = words.next() else { continue };
        let mut numbers = Vec::new();
        let mut attributes = vec![("section".to_owned(), kind.to_owned())];
        for word in words {
            let Some((key, value)) = word.split_once('=') else {
                continue;
            };
            match value.parse::<f64>() {
                Ok(number) if number.is_finite() => numbers.push((key, number)),
                Ok(_) => {}
                Err(_) if value == "na" || SKIPPED_TEXT_FIELDS.contains(&key) => {}
                Err(_) => attributes.push((key.to_owned(), value.to_owned())),
            }
        }
        samples.extend(numbers.into_iter().map(|(key, value)| Sample {
            name: format!("elementium.call.{key}"),
            value,
            attributes: attributes.clone(),
        }));
    }
    samples
}

/// Records [`parse_line`]'s samples on gauges of `meter`.
pub struct CallMetricsLayer {
    meter: Meter,
    gauges: Mutex<HashMap<String, Gauge<f64>>>,
}

impl CallMetricsLayer {
    #[must_use]
    pub fn new(meter: Meter) -> Self {
        Self {
            meter,
            gauges: Mutex::new(HashMap::new()),
        }
    }

    fn gauge(&self, name: String) -> Gauge<f64> {
        let mut gauges = self.gauges.lock().unwrap_or_else(PoisonError::into_inner);
        gauges
            .entry(name.clone())
            .or_insert_with(|| self.meter.f64_gauge(name).build())
            .clone()
    }

    fn record(&self, line: &str) {
        let samples = parse_line(line);
        for sample in samples {
            let attributes: Vec<KeyValue> = sample
                .attributes
                .into_iter()
                .map(|(key, value)| KeyValue::new(key, redact(&value).into_owned()))
                .collect();
            let gauge = self.gauge(sample.name);
            gauge.record(sample.value, &attributes);
        }
    }
}

impl<S: Subscriber> Layer<S> for CallMetricsLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        if event.metadata().target() != CALL_DIAGNOSTICS_TARGET {
            return;
        }
        let mut visitor = LineVisitor(None);
        event.record(&mut visitor);
        if let Some(line) = visitor.0 {
            self.record(&line);
        }
    }
}

struct LineVisitor(Option<String>);

impl Visit for LineVisitor {
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "line" {
            self.0 = Some(value.to_owned());
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "line" {
            self.0 = Some(format!("{value:?}"));
        }
    }
}

#[cfg(test)]
mod tests;
