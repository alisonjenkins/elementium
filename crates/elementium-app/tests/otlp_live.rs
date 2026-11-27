//! Sends one span, one log record and one call-diagnostics line to a real collector.
//!
//! Ignored by default because it needs a collector. Run it with
//! `OTEL_EXPORTER_OTLP_ENDPOINT=http://127.0.0.1:4318 cargo test -p elementium-app
//! --test otlp_live -- --ignored`, then look for `service.name=elementium` in Tempo and Loki,
//! and `elementium_call_frames_encoded` in Prometheus. The span, the log and the line all carry
//! a token-shaped value, which must not show up there.

#![cfg(feature = "otlp")]
#![allow(clippy::expect_used)]

use elementium_app::tracing_setup::{TracingConfig, build};

#[test]
#[ignore = "needs an OTLP collector at OTEL_EXPORTER_OTLP_ENDPOINT"]
fn one_of_each_signal_reaches_the_collector() {
    let dir = tempfile::tempdir().expect("temp dir");
    let tracing = build(&TracingConfig {
        log_path: dir.path().join("live.log"),
        buffer_capacity: 16,
        filter: "info".to_owned(),
    })
    .expect("subscriber builds");

    tracing::dispatcher::with_default(tracing.dispatch(), || {
        let span = tracing::info_span!(
            "otlp_live_probe",
            secret_looking = "syt_abcdefghijklmnop1234"
        );
        span.in_scope(|| {
            tracing::info!(room = "!probe:example.org", "otlp live probe, token syt_abcdefghijklmnop1234");
            tracing::info!(
                target: "call_diagnostics",
                final_report = false,
                line = "call final=false state=connected participants=2 own_key_index=1 key_rotations=0 \
                        keys_sent=3 keys_received=3 reconnects=0 \
                        | video_out track=camera frames_captured=300 frames_encoded=290 fps_sent=29.5",
                "call diagnostics"
            );
        });
    });
    // Dropping flushes and shuts the exporters down, the same path the app takes on exit.
    drop(tracing);
}
