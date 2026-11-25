//! Span-capture tests for the in-memory `tracing` fixture.

// Test assertions are meant to panic on failure; expect() with a descriptive
// message is the idiomatic way to do that in test code (same as lib.rs tests).
#![allow(clippy::expect_used)]

use elementium_observability_test::LogCapture;
use tracing::field::Empty;

#[test]
fn captures_root_span_name_fields_and_no_parent() {
    let capture = LogCapture::new();
    capture.run(|| {
        let span = tracing::info_span!("join_room", room = "general", attempt = 2_u32);
        let _guard = span.enter();
    });

    let span = capture
        .find_span("join_room")
        .expect("span should have been captured");
    assert_eq!(span.name, "join_room");
    assert_eq!(span.field("room"), Some("general"));
    assert_eq!(span.field("attempt"), Some("2"));
    assert_eq!(span.parent_name, None);
}

#[test]
fn captures_fields_recorded_after_creation() {
    let capture = LogCapture::new();
    capture.run(|| {
        let span = tracing::info_span!("decode", codec = "h264", status = Empty, items = Empty);
        span.record("status", "ok");
        span.record("items", 3_u64);
    });

    let span = capture
        .find_span("decode")
        .expect("span should have been captured");
    assert_eq!(span.field("codec"), Some("h264"));
    assert_eq!(span.field("status"), Some("ok"));
    assert_eq!(span.field("items"), Some("3"));
}

#[test]
fn nested_span_reports_parent_name() {
    let capture = LogCapture::new();
    capture.run(|| {
        let outer = tracing::info_span!("outer");
        let _outer_guard = outer.enter();
        let inner = tracing::info_span!("inner");
        let _inner_guard = inner.enter();
    });

    let outer = capture
        .find_span("outer")
        .expect("outer span should have been captured");
    assert_eq!(outer.parent_name, None);

    let inner = capture
        .find_span("inner")
        .expect("inner span should have been captured");
    assert_eq!(inner.parent_name.as_deref(), Some("outer"));
}

#[test]
fn events_are_still_captured_alongside_spans() {
    let capture = LogCapture::new();
    capture.run(|| {
        let span = tracing::info_span!("handshake");
        let _guard = span.enter();
        tracing::warn!(reason = "timeout", "handshake retry");
    });

    assert!(
        capture.find_span("handshake").is_some(),
        "span should have been captured"
    );
    let event = capture
        .find_event("handshake retry")
        .expect("event should still be captured");
    assert_eq!(event.field("reason"), Some("timeout"));
    assert_eq!(capture.spans().len(), 1);
    assert_eq!(capture.events().len(), 1);
}
