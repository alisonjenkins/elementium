//! Counters for audio events that happen on a real-time thread.
//!
//! A capture buffer filling up or a playout buffer running dry happens inside a `cpal` or
//! `PipeWire` callback, which may not lock or allocate. These counters are plain atomics, so
//! the callback side only ever does one relaxed `fetch_add`, and whoever reports them (the
//! call-diagnostics line in `elementium-webrtc`, which depends on this crate and not the
//! other way round) reads the total whenever it likes.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// A shared, monotonically increasing count. Cloning shares the same count.
#[derive(Debug, Clone, Default)]
pub struct EventCounter(Arc<AtomicU64>);

impl EventCounter {
    /// Count one event. Lock-free and allocation-free.
    pub fn record(&self) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }

    /// Everything counted so far.
    #[must_use]
    pub fn total(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}

/// What one outbound audio track's capture side has been through.
///
/// Created by whoever starts the capture pipeline and handed to it, so the counts survive
/// the pipeline being attached to a different peer connection.
#[derive(Debug, Clone, Default)]
pub struct AudioCaptureEvents {
    /// 20ms frames received from the capture backend.
    pub captured: EventCounter,
    /// Frames the Opus encoder emitted.
    pub encoded: EventCounter,
    /// Frames lost because the capture backend's own queue was full. `None` for a capture
    /// path that has no such queue (the `cpal` microphone's channel is unbounded), so a
    /// report can tell "cannot overrun" from "did not overrun".
    pub overruns: Option<EventCounter>,
}

impl AudioCaptureEvents {
    /// Events for a capture path that can overrun.
    #[must_use]
    pub fn with_overruns() -> Self {
        Self {
            overruns: Some(EventCounter::default()),
            ..Self::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clone_counts_into_the_same_total() {
        let counter = EventCounter::default();
        let held_by_the_callback = counter.clone();

        held_by_the_callback.record();
        held_by_the_callback.record();
        counter.record();

        assert_eq!(counter.total(), 3);
        assert_eq!(held_by_the_callback.total(), 3);
    }

    #[test]
    fn counters_in_one_set_are_independent() {
        let events = AudioCaptureEvents::with_overruns();

        events.captured.record();

        assert_eq!(events.captured.total(), 1);
        assert_eq!(events.encoded.total(), 0);
        assert_eq!(events.overruns.as_ref().map(EventCounter::total), Some(0));
    }

    #[test]
    fn a_capture_path_that_cannot_overrun_has_no_overrun_counter() {
        assert!(AudioCaptureEvents::default().overruns.is_none());
    }
}
