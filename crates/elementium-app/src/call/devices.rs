//! The microphone and camera a call opens, and the way a test keeps them off real hardware.
//!
//! A real build opens the signed-in user's default microphone and the first `PipeWire` camera.
//! A test must not: it sets `ELEMENTIUM_TEST_SYNTHETIC_MEDIA=1` on an app built with the
//! `test-control` feature, and then the camera is a generated moving pattern, the microphone
//! must be a file (`ELEMENTIUM_FAKE_MIC`, played by `elementium-media`) and no device is
//! enumerated. Without the feature the variable is not read at all.
//!
//! Decided overnight, review: the synthetic switch lives in the call's device types rather
//! than in `platform.rs`, because a call builds its own devices (`call/real.rs`) and never
//! uses the ones `build_backends` makes. A synthetic microphone with no `ELEMENTIUM_FAKE_MIC`
//! fails the capture instead of falling back to the real one.

use elementium_media::camera::PipewireCameraBackend;
use elementium_media::device_enumeration::CpalAudioDevices;
use elementium_platform::BoxFuture;
use elementium_platform::capture::{AudioFrameSink, CaptureHandle, VideoFrameSink};
use elementium_platform::devices::{
    AudioDeviceError, AudioDevices, AudioDevicesCaps, AudioPlayback, CameraBackend, CameraCaps,
    CameraError,
};
use elementium_types::MediaDevice;

/// The environment variable that turns synthetic media on in a `test-control` build.
pub const SYNTHETIC_MEDIA_ENV: &str = "ELEMENTIUM_TEST_SYNTHETIC_MEDIA";

/// Whether this process was asked for synthetic media, and is allowed to honour it.
#[must_use]
pub fn synthetic_requested() -> bool {
    cfg!(feature = "test-control") && is_on(std::env::var(SYNTHETIC_MEDIA_ENV).ok().as_deref())
}

fn is_on(value: Option<&str>) -> bool {
    value == Some("1")
}

/// The call's audio devices: the platform's, or the file-fed microphone of a test.
#[derive(Debug, Clone, Copy)]
pub struct CallAudio {
    platform: CpalAudioDevices,
    synthetic: bool,
}

impl CallAudio {
    /// The platform devices, or the synthetic ones when [`synthetic_requested`].
    #[must_use]
    pub fn from_env() -> Self {
        Self {
            platform: CpalAudioDevices,
            synthetic: synthetic_requested(),
        }
    }

    #[cfg(test)]
    const fn synthetic() -> Self {
        Self {
            platform: CpalAudioDevices,
            synthetic: true,
        }
    }
}

impl AudioDevices for CallAudio {
    fn capabilities(&self) -> AudioDevicesCaps {
        if self.synthetic {
            return AudioDevicesCaps {
                input: true,
                output: false,
                select_output: false,
            };
        }
        self.platform.capabilities()
    }

    fn list_inputs(&self) -> BoxFuture<'_, Result<Vec<MediaDevice>, AudioDeviceError>> {
        if self.synthetic {
            return Box::pin(async { Ok(Vec::new()) });
        }
        self.platform.list_inputs()
    }

    fn list_outputs(&self) -> BoxFuture<'_, Result<Vec<MediaDevice>, AudioDeviceError>> {
        if self.synthetic {
            return Box::pin(async { Ok(Vec::new()) });
        }
        self.platform.list_outputs()
    }

    fn start_capture(
        &self,
        device_id: Option<String>,
        sink: AudioFrameSink,
    ) -> BoxFuture<'_, Result<CaptureHandle, AudioDeviceError>> {
        // The platform capture plays `ELEMENTIUM_FAKE_MIC` instead of a device whenever it is
        // set; refusing here when it is not is what keeps a synthetic run off the real one.
        if self.synthetic && elementium_media::fake_mic::requested().is_none() {
            return Box::pin(async {
                Err(AudioDeviceError::Backend {
                    source: "synthetic media is on but ELEMENTIUM_FAKE_MIC is not set; \
                             refusing to open a real microphone"
                        .into(),
                })
            });
        }
        self.platform.start_capture(device_id, sink)
    }

    fn start_playback(
        &self,
        device_id: Option<String>,
    ) -> BoxFuture<'_, Result<AudioPlayback, AudioDeviceError>> {
        if self.synthetic {
            return Box::pin(async {
                Err(AudioDeviceError::Unsupported {
                    direction: "output",
                })
            });
        }
        self.platform.start_playback(device_id)
    }
}

/// The call's camera: the platform's, or a generated picture for a test.
#[derive(Debug, Clone, Copy)]
pub enum CallCamera {
    Platform(PipewireCameraBackend),
    #[cfg(feature = "test-control")]
    Synthetic,
}

impl CallCamera {
    /// The platform camera, or the generated one when [`synthetic_requested`].
    #[must_use]
    // Only `const`-able when the synthetic branch is compiled out.
    #[cfg_attr(not(feature = "test-control"), expect(clippy::missing_const_for_fn))]
    pub fn from_env() -> Self {
        #[cfg(feature = "test-control")]
        if synthetic_requested() {
            return Self::Synthetic;
        }
        Self::Platform(PipewireCameraBackend)
    }
}

impl CameraBackend for CallCamera {
    fn capabilities(&self) -> CameraCaps {
        match self {
            Self::Platform(camera) => camera.capabilities(),
            #[cfg(feature = "test-control")]
            Self::Synthetic => CameraCaps { available: true },
        }
    }

    fn list(&self) -> BoxFuture<'_, Result<Vec<MediaDevice>, CameraError>> {
        match self {
            Self::Platform(camera) => camera.list(),
            #[cfg(feature = "test-control")]
            Self::Synthetic => Box::pin(async { Ok(Vec::new()) }),
        }
    }

    fn start(
        &self,
        device_id: Option<String>,
        sink: VideoFrameSink,
    ) -> BoxFuture<'_, Result<CaptureHandle, CameraError>> {
        match self {
            Self::Platform(camera) => camera.start(device_id, sink),
            #[cfg(feature = "test-control")]
            Self::Synthetic => Box::pin(async move { Ok(synthetic::start(sink)) }),
        }
    }
}

#[cfg(feature = "test-control")]
pub(super) mod synthetic {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    use elementium_platform::capture::{CaptureHandle, CaptureStopError, VideoFrameSink};
    use elementium_types::VideoFrame;

    pub const WIDTH: u32 = 320;
    pub const HEIGHT: u32 = 240;
    /// Frames per second of the generated picture.
    const FPS: u64 = 15;
    /// Width of the moving bar, and how many pixels it advances per frame.
    const BAR: u32 = 32;
    const STEP: u32 = 8;

    /// One RGBA frame: a grey field with a white bar at horizontal position `phase`, wrapping.
    /// Successive phases differ, so a receiver can tell a live picture from a frozen one.
    pub fn frame(phase: u32, timestamp_us: u64) -> VideoFrame {
        let mut data = Vec::with_capacity(
            usize::try_from(WIDTH.saturating_mul(HEIGHT).saturating_mul(4)).unwrap_or(0),
        );
        let start = phase % WIDTH;
        for _row in 0..HEIGHT {
            for x in 0..WIDTH {
                let offset = x.saturating_add(WIDTH).saturating_sub(start) % WIDTH;
                let value = if offset < BAR { 255 } else { 64 };
                data.extend_from_slice(&[value, value, value, 255]);
            }
        }
        VideoFrame {
            width: WIDTH,
            height: HEIGHT,
            data,
            timestamp_us,
        }
    }

    /// Deliver a frame to `sink` every `1/FPS` s until the handle is stopped.
    pub fn start(sink: VideoFrameSink) -> CaptureHandle {
        tracing::warn!("synthetic media: the camera is a generated pattern; no camera is opened");
        paced(
            "camera-synthetic",
            Duration::from_millis(1000 / FPS),
            move |count, micros| (*sink)(frame(count.wrapping_mul(STEP), micros).into()),
        )
    }

    /// Call `tick(count, micros_since_start)` every `period` on a thread of its own until the
    /// returned handle is stopped.
    pub fn paced(
        name: &str,
        period: Duration,
        mut tick: impl FnMut(u32, u64) + Send + 'static,
    ) -> CaptureHandle {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let label = name.to_owned();
        let thread = std::thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || {
                let begun = Instant::now();
                let mut count: u32 = 0;
                while !flag.load(Ordering::Relaxed) {
                    let micros = u64::try_from(begun.elapsed().as_micros()).unwrap_or(u64::MAX);
                    tick(count, micros);
                    count = count.wrapping_add(1);
                    // A fixed schedule from the start instant, so the rate does not drift.
                    let due = period.saturating_mul(count);
                    if let Some(wait) = due.checked_sub(begun.elapsed()) {
                        std::thread::sleep(wait);
                    }
                }
            });
        CaptureHandle::new(move || {
            stop.store(true, Ordering::Relaxed);
            match thread {
                Ok(handle) => handle.join().map_err(|_| CaptureStopError::Backend {
                    source: format!("synthetic {label} thread panicked").into(),
                }),
                Err(error) => Err(CaptureStopError::Backend {
                    source: Box::new(error),
                }),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_value_one_turns_synthetic_media_on() {
        assert!(is_on(Some("1")));
        assert!(!is_on(None));
        assert!(!is_on(Some("")));
        assert!(!is_on(Some("0")));
        assert!(!is_on(Some("true")));
    }

    #[test]
    fn a_synthetic_microphone_refuses_to_open_without_a_file() {
        // The test environment must not have the file switch set, or the refusal is not what
        // is being exercised.
        if elementium_media::fake_mic::requested().is_some() {
            return;
        }
        let audio = CallAudio::synthetic();
        let sink: AudioFrameSink = std::sync::Arc::new(|_| {});
        let result = futures_executor_block(audio.start_capture(None, sink));
        assert!(
            matches!(result, Err(AudioDeviceError::Backend { .. })),
            "expected a refusal, got {result:?}"
        );
    }

    #[test]
    fn a_synthetic_microphone_lists_no_real_device() {
        let audio = CallAudio::synthetic();
        let inputs = futures_executor_block(audio.list_inputs());
        assert!(matches!(inputs, Ok(ref devices) if devices.is_empty()));
    }

    #[cfg(feature = "test-control")]
    #[test]
    fn the_synthetic_picture_moves() {
        let a = synthetic::frame(0, 0);
        let b = synthetic::frame(8, 0);
        assert_eq!(a.data.len(), 320 * 240 * 4);
        assert_ne!(a.data, b.data);
    }

    #[cfg(feature = "test-control")]
    #[test]
    fn the_synthetic_camera_delivers_frames_until_stopped() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let seen = std::sync::Arc::new(AtomicUsize::new(0));
        let counter = std::sync::Arc::clone(&seen);
        let sink: VideoFrameSink = std::sync::Arc::new(move |_| {
            counter.fetch_add(1, Ordering::Relaxed);
        });
        let handle = synthetic::start(sink);
        std::thread::sleep(std::time::Duration::from_millis(250));
        assert!(handle.stop().is_ok());
        assert!(seen.load(Ordering::Relaxed) >= 2);
    }

    /// Poll a future that completes without waiting on anything.
    #[allow(clippy::panic)] // a test helper: a pending future is a broken test
    fn futures_executor_block<T>(future: BoxFuture<'_, T>) -> T {
        use std::task::{Context, Poll, Waker};
        let mut future = future;
        let mut context = Context::from_waker(Waker::noop());
        match future.as_mut().poll(&mut context) {
            Poll::Ready(value) => value,
            Poll::Pending => panic!("the future was expected to be ready at once"),
        }
    }
}
