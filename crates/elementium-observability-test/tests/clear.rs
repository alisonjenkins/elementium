//! `LogCapture::clear` empties both captured events and captured spans, and keeps capturing.

#![allow(clippy::expect_used)]

use elementium_observability_test::LogCapture;

#[test]
fn clear_discards_captured_events_and_spans_and_keeps_capturing() {
    let capture = LogCapture::new();
    capture.run(|| {
        tracing::info!("before clear");
        let _span = tracing::info_span!("warm_up").entered();
    });
    assert_eq!(capture.events().len(), 1, "setup should capture one event");
    assert_eq!(capture.spans().len(), 1, "setup should capture one span");

    capture.clear();
    assert!(capture.events().is_empty(), "events survived clear");
    assert!(capture.spans().is_empty(), "spans survived clear");

    capture.run(|| tracing::info!("after clear"));
    let events = capture.events();
    assert_eq!(events.len(), 1, "capture stopped after clear");
    assert_eq!(
        events.first().and_then(|event| event.message()),
        Some("after clear")
    );
}
