//! Shared plumbing of the web capture backends: getting a `MediaStreamTrack`'s frames to a
//! sink and its `ended` event to a [`CaptureEnd`].
//!
//! The layout helpers and the `ended` wiring are pure and tested natively; the pumps that
//! read a real track are wasm32-only (see `browser` below) and are not unit tested.

use std::rc::Rc;

use elementium_platform::CaptureEnd;

/// The one event of a media track the backends care about.
pub trait TrackEvents {
    /// Run `handler` when the track ends by itself (device unplugged, the user pressed the
    /// browser's "Stop sharing"). Replaces any earlier handler.
    fn set_on_ended(&self, handler: Rc<dyn Fn()>);

    /// Stop listening. Called before our own `stop()` so a deliberate stop is not reported
    /// as the source going away.
    fn clear_on_ended(&self);
}

/// Raise `end` when `track` ends by itself.
pub fn watch_end(track: &impl TrackEvents, end: &CaptureEnd) {
    let end = end.clone();
    track.set_on_ended(Rc::new(move || end.signal()));
}

/// Planar channels to one interleaved buffer. Channels of unequal length are cut to the
/// shortest, so the result is always whole frames.
#[must_use]
pub fn interleave(channels: &[&[f32]]) -> Vec<f32> {
    let frames = channels
        .iter()
        .map(|channel| channel.len())
        .min()
        .unwrap_or(0);
    let mut out = Vec::with_capacity(frames.saturating_mul(channels.len()));
    for frame in 0..frames {
        out.extend(channels.iter().filter_map(|channel| channel.get(frame)));
    }
    out
}

/// An interleaved buffer to one plane per channel. A trailing partial frame is dropped.
#[must_use]
pub fn deinterleave(data: &[f32], channels: usize) -> Vec<Vec<f32>> {
    if channels == 0 {
        return Vec::new();
    }
    (0..channels)
        .map(|channel| {
            data.iter()
                .skip(channel)
                .step_by(channels)
                .copied()
                .collect()
        })
        .map(|mut plane: Vec<f32>| {
            plane.truncate(data.len().checked_div(channels).unwrap_or(0));
            plane
        })
        .collect()
}

/// Microseconds from a browser timestamp in milliseconds. Negative and non-finite values
/// become 0.
#[must_use]
pub fn timestamp_us_from_ms(ms: f64) -> u64 {
    if !ms.is_finite() || ms <= 0.0 {
        return 0;
    }
    // `as` saturates for out-of-range floats and the value is finite and positive.
    #[allow(
        clippy::as_conversions,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    let us = (ms * 1000.0).round() as u64;
    us
}
