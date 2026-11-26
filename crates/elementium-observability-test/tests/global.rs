//! `LogCapture::install_global` routes events from every thread into the fixture. This is its own
//! test binary, because the global default can be set only once per process.

#![allow(clippy::expect_used)]

use elementium_observability_test::LogCapture;

#[test]
fn install_global_captures_events_from_another_thread() {
    let capture = LogCapture::new();
    capture.install_global();

    std::thread::spawn(|| tracing::info!("from another thread"))
        .join()
        .expect("thread should finish");

    let events = capture.events();
    assert!(
        events
            .iter()
            .any(|event| event.message() == Some("from another thread")),
        "global capture missed the event: {events:?}"
    );
}
