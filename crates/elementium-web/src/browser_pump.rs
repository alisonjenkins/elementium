//! The browser-facing half of [`crate::track_pump`] (wasm32 only): read a real
//! `MediaStreamTrack` into a sink, play frames out, and build the [`CaptureHandle`].
//!
//! This is the part no unit test reaches, because every path through it needs a real track.
//! It is checked by building it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use elementium_platform::{
    AudioFrameSink, CaptureEnd, CaptureHandle, CaptureStopError, VideoFrameSink,
};
use elementium_types::{AudioFrame, VideoFrame};
use js_sys::Reflect;
use wasm_bindgen::prelude::*;
use web_sys::{
    AudioContext, AudioProcessingEvent, CanvasRenderingContext2d, DomException, HtmlCanvasElement,
    HtmlVideoElement, MediaStream, MediaStreamTrack,
};

use crate::track_pump::{TrackEvents, deinterleave, interleave, timestamp_us_from_ms, watch_end};

/// Stops one pump and releases what it holds.
pub type StopPump = Box<dyn FnOnce()>;

/// A frame callback that re-arms itself through its own slot.
type TickSlot = Rc<RefCell<Option<Closure<dyn FnMut()>>>>;

/// [`MediaStreamTrack`] seen through the one event the backends use.
#[derive(Debug, Clone)]
pub struct Track(pub MediaStreamTrack);

impl TrackEvents for Track {
    fn set_on_ended(&self, handler: Rc<dyn Fn()>) {
        let closure = Closure::<dyn FnMut()>::new(move || handler());
        self.0.set_onended(Some(closure.as_ref().unchecked_ref()));
        // One small closure per track: the browser must be able to call it after this scope
        // ends, and `clear_on_ended` detaches it.
        closure.forget();
    }

    fn clear_on_ended(&self) {
        self.0.set_onended(None);
    }
}

/// `DOMException` name and message of a rejected media promise.
#[must_use]
pub fn dom_error_parts(error: &JsValue) -> (String, String) {
    if let Some(exception) = error.dyn_ref::<DomException>() {
        return (exception.name(), exception.message());
    }
    let message = error.as_string().unwrap_or_else(|| format!("{error:?}"));
    ("Error".to_owned(), message)
}

/// Channels `track` delivers: mono unless the browser says otherwise, at most 8.
#[must_use]
pub fn track_channels(track: &MediaStreamTrack) -> u32 {
    Reflect::get(&track.get_settings(), &JsValue::from_str("channelCount"))
        .ok()
        .and_then(|value| value.as_f64())
        .map_or(1, |count| {
            // Clamped to 1..=8, so the cast cannot truncate or change sign.
            #[allow(
                clippy::as_conversions,
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss
            )]
            let channels = count.clamp(1.0, 8.0) as u32;
            channels
        })
}

/// A stream carrying only `track`, so a pump reads one kind of media.
fn stream_of(track: &MediaStreamTrack) -> Result<MediaStream, JsValue> {
    let stream = MediaStream::new()?;
    stream.add_track(track);
    Ok(stream)
}

fn now_ms() -> f64 {
    web_sys::window()
        .and_then(|window| window.performance())
        .map_or(0.0, |performance| performance.now())
}

/// Read `track`'s frames into `sink` as RGBA, through a hidden `<video>` and a canvas.
///
/// decided overnight, review: this path (rather than `MediaStreamTrackProcessor`) because
/// Firefox has no processor. It runs on `requestAnimationFrame`, so a hidden tab slows it.
///
/// # Errors
///
/// The browser refused to build the `<video>` or canvas.
pub fn pump_video(track: &MediaStreamTrack, sink: VideoFrameSink) -> Result<StopPump, JsValue> {
    let window = web_sys::window().ok_or_else(|| JsValue::from_str("no window"))?;
    let document = window
        .document()
        .ok_or_else(|| JsValue::from_str("no document"))?;
    let video: HtmlVideoElement = document.create_element("video")?.dyn_into()?;
    video.set_muted(true);
    video.set_attribute("playsinline", "")?;
    video.set_src_object(Some(&stream_of(track)?));
    // A play() the browser refuses leaves no frames, which shows as a silent sink.
    let _ = video.play()?;
    let canvas: HtmlCanvasElement = document.create_element("canvas")?.dyn_into()?;
    let context: CanvasRenderingContext2d = canvas
        .get_context("2d")?
        .ok_or_else(|| JsValue::from_str("no 2d context"))?
        .dyn_into()?;

    let running = Rc::new(Cell::new(true));
    let tick: TickSlot = Rc::new(RefCell::new(None));
    let tick_again = Rc::clone(&tick);
    let still_running = Rc::clone(&running);
    let tick_video = video.clone();
    let tick_window = window.clone();
    *tick.borrow_mut() = Some(Closure::new(move || {
        if !still_running.get() {
            return;
        }
        let (width, height) = (tick_video.video_width(), tick_video.video_height());
        if width > 0 && height > 0 {
            canvas.set_width(width);
            canvas.set_height(height);
            if context
                .draw_image_with_html_video_element(&tick_video, 0.0, 0.0)
                .is_ok()
                && let Ok(image) =
                    context.get_image_data(0.0, 0.0, f64::from(width), f64::from(height))
            {
                sink(
                    VideoFrame {
                        width,
                        height,
                        data: image.data().0,
                        timestamp_us: timestamp_us_from_ms(now_ms()),
                    }
                    .into(),
                );
            }
        }
        if let Some(next) = tick_again.borrow().as_ref() {
            // A refused request ends the pump; there is nothing to retry with.
            let _ = tick_window.request_animation_frame(next.as_ref().unchecked_ref());
        }
    }));
    if let Some(first) = tick.borrow().as_ref() {
        window.request_animation_frame(first.as_ref().unchecked_ref())?;
    }

    Ok(Box::new(move || {
        running.set(false);
        video.pause().ok();
        video.set_src_object(None);
        // Breaks the closure's reference to itself.
        tick.borrow_mut().take();
    }))
}

const fn sample_rate_u32(rate: f32) -> u32 {
    // Sample rates are small positive numbers; `as` saturates anything else.
    #[allow(
        clippy::as_conversions,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    let value = rate.round() as u32;
    value
}

const fn sample_rate_f32(rate: u32) -> f32 {
    // Real sample rates are far below the range where f32 stops being exact.
    #[allow(clippy::as_conversions, clippy::cast_precision_loss)]
    let value = rate as f32;
    value
}

/// Read `track`'s samples into `sink` as interleaved `f32` through a `ScriptProcessorNode`.
///
/// decided overnight, review: `ScriptProcessorNode` is deprecated but needs no worklet module
/// file to ship and works in every browser; an `AudioWorklet` is the follow-up if its
/// main-thread cost shows up in a trace.
///
/// # Errors
///
/// The browser refused to build the audio graph.
pub fn pump_audio(
    track: &MediaStreamTrack,
    channels: u32,
    sink: AudioFrameSink,
) -> Result<StopPump, JsValue> {
    const BUFFER_FRAMES: u32 = 4096;
    let context = AudioContext::new()?;
    // Autoplay policy: a context made outside a gesture starts suspended.
    let _ = context.resume()?;
    let source = context.create_media_stream_source(&stream_of(track)?)?;
    let processor = context
        .create_script_processor_with_buffer_size_and_number_of_input_channels_and_number_of_output_channels(
            BUFFER_FRAMES,
            channels,
            channels,
        )?;
    let rate = context.sample_rate();
    let on_audio =
        Closure::<dyn FnMut(AudioProcessingEvent)>::new(move |event: AudioProcessingEvent| {
            let Ok(input) = event.input_buffer() else {
                return;
            };
            let planes: Vec<Vec<f32>> = (0..input.number_of_channels())
                .filter_map(|index| input.get_channel_data(index).ok())
                .collect();
            let refs: Vec<&[f32]> = planes.iter().map(Vec::as_slice).collect();
            sink(AudioFrame {
                sample_rate: sample_rate_u32(rate),
                channels: u16::try_from(refs.len()).unwrap_or(u16::MAX),
                data: interleave(&refs),
                timestamp_us: timestamp_us_from_ms(now_ms()),
            });
        });
    processor.set_onaudioprocess(Some(on_audio.as_ref().unchecked_ref()));
    source.connect_with_audio_node(&processor)?;
    // Some browsers only run a processor that is connected onward; its output is silence.
    processor.connect_with_audio_node(&context.destination())?;

    Ok(Box::new(move || {
        processor.set_onaudioprocess(None);
        let _ = source.disconnect();
        let _ = processor.disconnect();
        let _ = context.close();
        drop(on_audio);
    }))
}

/// Frames pushed into the returned sink play through `context`, each scheduled right after the
/// previous one. The second value closes the context.
#[must_use]
pub fn play_audio(context: AudioContext) -> (AudioFrameSink, StopPump) {
    // A little headroom so scheduling jitter does not leave gaps between buffers.
    const LEAD_SECONDS: f64 = 0.02;
    let next_start = Cell::new(0.0_f64);
    let player = context.clone();
    let sink: AudioFrameSink = Rc::new(move |frame: AudioFrame| {
        let planes = deinterleave(&frame.data, usize::from(frame.channels));
        let Some(frames) = planes.first().map(Vec::len) else {
            return;
        };
        let Ok(frames) = u32::try_from(frames) else {
            return;
        };
        let Ok(buffer) = player.create_buffer(
            u32::from(frame.channels),
            frames,
            sample_rate_f32(frame.sample_rate),
        ) else {
            return;
        };
        for (index, plane) in planes.iter().enumerate() {
            let Ok(index) = i32::try_from(index) else {
                return;
            };
            if buffer.copy_to_channel(plane, index).is_err() {
                return;
            }
        }
        let Ok(source) = player.create_buffer_source() else {
            return;
        };
        source.set_buffer(Some(&buffer));
        if source
            .connect_with_audio_node(&player.destination())
            .is_err()
        {
            return;
        }
        let start = next_start.get().max(player.current_time() + LEAD_SECONDS);
        if source.start_with_when(start).is_ok() {
            next_start.set(start + buffer.duration());
        }
    });
    let stop: StopPump = Box::new(move || {
        let _ = context.close();
    });
    (sink, stop)
}

/// A [`CaptureHandle`] that stops `tracks` and runs `pumps`, and whose `source_ended` turns
/// true when any of `tracks` ends by itself.
#[must_use]
pub fn capture_handle(tracks: Vec<MediaStreamTrack>, pumps: Vec<StopPump>) -> CaptureHandle {
    let end = CaptureEnd::default();
    for track in &tracks {
        watch_end(&Track(Clone::clone(track)), &end);
    }
    CaptureHandle::new(move || {
        for track in &tracks {
            // Detach first: stopping a track must not read as the source going away.
            Track(Clone::clone(track)).clear_on_ended();
            track.stop();
        }
        for pump in pumps {
            pump();
        }
        Ok::<(), CaptureStopError>(())
    })
    .with_end(end)
}
