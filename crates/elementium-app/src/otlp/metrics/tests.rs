#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::float_cmp,
    clippy::redundant_closure_for_method_calls
)]

use opentelemetry::metrics::MeterProvider as _;
use opentelemetry_sdk::metrics::data::{AggregatedMetrics, MetricData};
use opentelemetry_sdk::metrics::{InMemoryMetricExporter, PeriodicReader, SdkMeterProvider};
use tracing_subscriber::prelude::*;

use super::*;

const LINE: &str = "call final=false state=connected participants=2 own_key_index=1 \
    key_rotations=0 keys_sent=3 keys_received=3 reconnects=0 \
    | video_out track=camera frames_captured=300 frames_encoded=290 bitrate_actual_kbps=1500 \
    encoder_kind=software:vp8 fps_sent=29.5 packet_loss_pct=na rtt_ms=12.0 \
    | in participant=@a:example.org/DEV frames_received=100 jitter_ms=4.5";

fn sample<'a>(samples: &'a [Sample], name: &str, section: &str) -> &'a Sample {
    samples
        .iter()
        .find(|s| {
            s.name == name
                && s.attributes
                    .iter()
                    .any(|(k, v)| k == "section" && v == section)
        })
        .unwrap_or_else(|| panic!("no {name} in section {section}: {samples:?}"))
}

#[test]
fn numeric_fields_become_gauges_with_their_section_and_text_fields_as_attributes() {
    let samples = parse_line(LINE);

    assert_eq!(
        sample(&samples, "elementium.call.participants", "call").value,
        2.0
    );
    let fps = sample(&samples, "elementium.call.fps_sent", "video_out");
    assert!((fps.value - 29.5).abs() < f64::EPSILON);
    assert!(
        fps.attributes
            .contains(&("track".to_owned(), "camera".to_owned())),
        "text fields label the gauge: {fps:?}"
    );
    assert!(
        fps.attributes
            .contains(&("encoder_kind".to_owned(), "software:vp8".to_owned())),
        "{fps:?}"
    );
    let inbound = sample(&samples, "elementium.call.frames_received", "in");
    assert!(
        inbound
            .attributes
            .contains(&("participant".to_owned(), "@a:example.org/DEV".to_owned())),
        "{inbound:?}"
    );
}

#[test]
fn an_unmeasured_field_is_skipped_not_reported_as_zero() {
    let samples = parse_line(LINE);
    assert!(
        samples
            .iter()
            .all(|s| s.name != "elementium.call.packet_loss_pct"),
        "`na` must not become a gauge: {samples:?}"
    );
    assert!(
        samples.iter().all(|s| s.name != "elementium.call.final"),
        "a bool is not a gauge"
    );
}

#[test]
fn a_call_diagnostics_event_reaches_the_metric_exporter() {
    let exporter = InMemoryMetricExporter::default();
    let provider = SdkMeterProvider::builder()
        .with_reader(PeriodicReader::builder(exporter.clone()).build())
        .build();
    let subscriber =
        tracing_subscriber::registry().with(CallMetricsLayer::new(provider.meter("test")));

    tracing::subscriber::with_default(subscriber, || {
        tracing::info!(target: "call_diagnostics", final_report = false, line = %LINE, "call diagnostics");
        tracing::info!(target: "other", line = %LINE, "not a diagnostics event");
    });
    provider.force_flush().expect("flush");

    let finished = exporter
        .get_finished_metrics()
        .expect("metrics are readable");
    let names: Vec<String> = finished
        .iter()
        .flat_map(|rm| rm.scope_metrics())
        .flat_map(|sm| sm.metrics())
        .map(|m| m.name().to_owned())
        .collect();
    assert!(
        names.contains(&"elementium.call.frames_encoded".to_owned()),
        "diagnostics gauges were not exported: {names:?}"
    );
    let gauge_points: usize = finished
        .iter()
        .flat_map(|rm| rm.scope_metrics())
        .flat_map(|sm| sm.metrics())
        .filter(|m| m.name() == "elementium.call.participants")
        .map(|m| match m.data() {
            AggregatedMetrics::F64(MetricData::Gauge(g)) => g.data_points().count(),
            other => panic!("participants is a gauge, got {other:?}"),
        })
        .sum();
    assert_eq!(gauge_points, 1, "only the call_diagnostics event counts");
}
