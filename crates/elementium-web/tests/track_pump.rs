//! The pure parts shared by the web capture backends: PCM layout, timestamps and the
//! `ended` -> `CaptureEnd` wiring, the last through a plain test double rather than a
//! `MediaStreamTrack`. Nothing here opens a device.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::cell::RefCell;
use std::rc::Rc;

use elementium_platform::CaptureEnd;
use elementium_web::track_pump::{
    TrackEvents, deinterleave, interleave, timestamp_us_from_ms, watch_end,
};

#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::{wasm_bindgen_test, wasm_bindgen_test_configure};

#[cfg(target_arch = "wasm32")]
wasm_bindgen_test_configure!(run_in_browser);

#[derive(Default)]
struct FakeTrack {
    handler: RefCell<Option<Rc<dyn Fn()>>>,
}

impl FakeTrack {
    fn fire_ended(&self) {
        let handler = self.handler.borrow().clone();
        if let Some(handler) = handler {
            handler();
        }
    }
}

impl TrackEvents for FakeTrack {
    fn set_on_ended(&self, handler: Rc<dyn Fn()>) {
        *self.handler.borrow_mut() = Some(handler);
    }

    fn clear_on_ended(&self) {
        *self.handler.borrow_mut() = None;
    }
}

#[cfg_attr(not(target_arch = "wasm32"), test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn ended_event_signals_capture_end() {
    let track = FakeTrack::default();
    let end = CaptureEnd::default();
    watch_end(&track, &end);
    assert!(!end.is_signalled());
    track.fire_ended();
    assert!(end.is_signalled());
}

#[cfg_attr(not(target_arch = "wasm32"), test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn a_cleared_watch_no_longer_signals() {
    let track = FakeTrack::default();
    let end = CaptureEnd::default();
    watch_end(&track, &end);
    let handler = track.handler.borrow().clone().unwrap();
    track.clear_on_ended();
    track.fire_ended();
    assert!(!end.is_signalled(), "cleared handler must not run");
    // A handler the browser had already queued still must not be able to hurt: it only sets
    // the flag, which is what a late `ended` after our own stop would do anyway.
    handler();
    assert!(end.is_signalled());
}

#[cfg_attr(not(target_arch = "wasm32"), test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn interleave_alternates_channels() {
    let left = [1.0_f32, 2.0];
    let right = [3.0_f32, 4.0];
    assert_eq!(interleave(&[&left, &right]), [1.0, 3.0, 2.0, 4.0]);
}

#[cfg_attr(not(target_arch = "wasm32"), test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn interleave_truncates_to_the_shortest_channel_and_handles_none() {
    let long = [1.0_f32, 2.0, 3.0];
    let short = [9.0_f32];
    assert_eq!(interleave(&[&long, &short]), [1.0, 9.0]);
    assert!(interleave(&[]).is_empty());
}

#[cfg_attr(not(target_arch = "wasm32"), test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn deinterleave_splits_into_planes_and_drops_a_partial_frame() {
    let planes = deinterleave(&[1.0, 3.0, 2.0, 4.0, 5.0], 2);
    assert_eq!(planes, vec![vec![1.0, 2.0], vec![3.0, 4.0]]);
    assert!(deinterleave(&[1.0, 2.0], 0).is_empty());
}

#[cfg_attr(not(target_arch = "wasm32"), test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn timestamps_convert_milliseconds_and_clamp_nonsense() {
    assert_eq!(timestamp_us_from_ms(1.5), 1500);
    assert_eq!(timestamp_us_from_ms(-3.0), 0);
    assert_eq!(timestamp_us_from_ms(f64::NAN), 0);
    assert_eq!(timestamp_us_from_ms(f64::INFINITY), 0);
}
