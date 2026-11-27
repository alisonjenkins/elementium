//! The screen and the share audio a call can send, and the way a test keeps them off the real
//! screen.
//!
//! A real build uses the platform's: the desktop portal on Wayland or X11 capture, and the
//! `PipeWire` share audio. A test sets `ELEMENTIUM_TEST_SYNTHETIC_MEDIA=1` on an app built with
//! the `test-control` feature (see [`super::devices`]), and then the "screen" is a generated
//! moving picture, its audio is a fixed tone, and no portal, monitor or audio stream is
//! opened. Without the feature the variable is not read at all.
//!
//! Decided overnight, review: the synthetic screen is 640x360 at 10 fps, dark blue with a yellow
//! bar, so a receiver can tell it from the synthetic camera (320x240, grey and white) by size.
//! Its audio is a stereo 880 Hz tone, apart from the microphone's tone ladder. In a synthetic
//! run the platform backends are never built, and a source that is not the synthetic one is
//! refused rather than handed to a real backend.

use std::sync::Arc;

use elementium_types::CorrelationId;

use super::controls::ScreenBackends;

/// The screen backends for one call: the synthetic ones when a test asked for them, else the
/// platform's, wrapped so every call opens a span carrying `id`.
#[must_use]
pub fn backends(id: &CorrelationId) -> ScreenBackends {
    #[cfg(feature = "test-control")]
    if super::devices::synthetic_requested() {
        return synthetic::backends();
    }
    platform(id)
}

fn platform(id: &CorrelationId) -> ScreenBackends {
    use elementium_platform::Traced;
    use elementium_screen::share::PipewireShareAudio;
    use elementium_screen::wayland::WaylandScreenBackend;
    use elementium_screen::window_owner::detect_window_owner;
    use elementium_screen::x11::X11ScreenBackend;

    let capture: Arc<dyn elementium_platform::ScreenCaptureBackend> =
        if crate::platform::wayland_session() {
            Arc::new(Traced::new(WaylandScreenBackend::default(), id.clone()))
        } else {
            Arc::new(Traced::new(X11ScreenBackend, id.clone()))
        };
    ScreenBackends {
        capture,
        audio: Arc::new(Traced::new(
            PipewireShareAudio::new().with_window_owner(detect_window_owner()),
            id.clone(),
        )),
    }
}

#[cfg(feature = "test-control")]
mod synthetic {
    use std::sync::Arc;
    use std::time::Duration;

    use elementium_platform::capture::{AudioFrameSink, CaptureHandle, VideoFrameSink};
    use elementium_platform::{
        AudioScope, BoxFuture, CaptureStartError, PickError, PickRequest, ScreenCaptureBackend,
        ScreenCaptureCaps, ShareAudioBackend, ShareAudioCaps, ShareAudioError, ShareSource,
    };
    use elementium_types::{AudioFrame, VideoFrame};

    use super::ScreenBackends;
    use crate::call::devices::synthetic::paced;

    const WIDTH: u32 = 640;
    const HEIGHT: u32 = 360;
    /// Frames per second of the generated picture.
    const FPS: u64 = 10;
    /// Width of the moving bar, and how many pixels it advances per frame.
    const BAR: u32 = 64;
    const STEP: u32 = 16;
    const FIELD: [u8; 4] = [20, 40, 160, 255];
    const BAR_COLOUR: [u8; 4] = [255, 220, 0, 255];

    /// The one source the synthetic screen offers and accepts.
    const SOURCE_ID: &str = "synthetic-screen";

    const SAMPLE_RATE: u32 = 48_000;
    const SAMPLE_RATE_F: f32 = 48_000.0;
    const CHANNELS: u16 = 2;
    const FRAME_MS: u64 = 20;
    /// Samples per channel in one frame, and frames in the second after which the tone repeats
    /// exactly (880 whole cycles), so there is no seam.
    const FRAME_SAMPLES: u32 = 960;
    const FRAMES_PER_CYCLE: u32 = 50;
    const TONE_HZ: f32 = 880.0;
    const TONE_LEVEL: f32 = 0.3;

    /// One RGBA frame: a blue field with a yellow bar at horizontal position `phase`, wrapping.
    pub fn frame(phase: u32, timestamp_us: u64) -> VideoFrame {
        let mut data = Vec::with_capacity(
            usize::try_from(WIDTH.saturating_mul(HEIGHT).saturating_mul(4)).unwrap_or(0),
        );
        let start = phase % WIDTH;
        for _row in 0..HEIGHT {
            for x in 0..WIDTH {
                let offset = x.saturating_add(WIDTH).saturating_sub(start) % WIDTH;
                data.extend_from_slice(if offset < BAR { &BAR_COLOUR } else { &FIELD });
            }
        }
        VideoFrame {
            width: WIDTH,
            height: HEIGHT,
            data,
            timestamp_us,
        }
    }

    /// The `index`th 20 ms frame of the tone, stereo, continuing the one before it.
    pub fn tone(index: u32, timestamp_us: u64) -> AudioFrame {
        let first = (index % FRAMES_PER_CYCLE).saturating_mul(FRAME_SAMPLES);
        let mut data = Vec::with_capacity(
            usize::try_from(FRAME_SAMPLES.saturating_mul(u32::from(CHANNELS))).unwrap_or(0),
        );
        for at in 0..FRAME_SAMPLES {
            let position = u16::try_from(first.saturating_add(at)).unwrap_or(0);
            let angle = std::f32::consts::TAU * TONE_HZ * f32::from(position) / SAMPLE_RATE_F;
            let sample = TONE_LEVEL * angle.sin();
            for _channel in 0..CHANNELS {
                data.push(sample);
            }
        }
        AudioFrame {
            sample_rate: SAMPLE_RATE,
            channels: CHANNELS,
            data,
            timestamp_us,
        }
    }

    pub fn backends() -> ScreenBackends {
        ScreenBackends {
            capture: Arc::new(SyntheticScreen),
            audio: Arc::new(SyntheticShareAudio),
        }
    }

    /// A screen with one monitor, which is a generated picture.
    #[derive(Debug, Clone, Copy)]
    pub struct SyntheticScreen;

    impl ScreenCaptureBackend for SyntheticScreen {
        fn capabilities(&self) -> ScreenCaptureCaps {
            ScreenCaptureCaps {
                monitors: true,
                windows: false,
                app_audio: false,
            }
        }

        fn pick(&self, request: PickRequest) -> BoxFuture<'_, Result<ShareSource, PickError>> {
            Box::pin(async move {
                if !request.monitors {
                    return Err(PickError::Unsupported);
                }
                Ok(ShareSource::Monitor {
                    id: SOURCE_ID.to_owned(),
                    name: "Synthetic screen".to_owned(),
                })
            })
        }

        fn start(
            &self,
            source: ShareSource,
            sink: VideoFrameSink,
        ) -> BoxFuture<'_, Result<CaptureHandle, CaptureStartError>> {
            Box::pin(async move {
                let ShareSource::Monitor { id, .. } = &source else {
                    return Err(CaptureStartError::Unsupported);
                };
                if id != SOURCE_ID {
                    // Never fall through to a real backend: a synthetic run opens no screen.
                    return Err(CaptureStartError::SourceGone {
                        source_id: id.clone(),
                    });
                }
                tracing::warn!(
                    "synthetic media: the screen is a generated pattern; no portal or screen is opened"
                );
                Ok(paced(
                    "screen-synthetic",
                    Duration::from_millis(1000 / FPS),
                    move |count, micros| (*sink)(frame(count.wrapping_mul(STEP), micros)),
                ))
            })
        }
    }

    /// The audio of the synthetic screen: a fixed tone, the whole desktop mix.
    #[derive(Debug, Clone, Copy)]
    pub struct SyntheticShareAudio;

    impl ShareAudioBackend for SyntheticShareAudio {
        fn capabilities(&self) -> ShareAudioCaps {
            ShareAudioCaps {
                application: false,
                system_mix: true,
            }
        }

        fn scope_for(&self, _source: &ShareSource) -> AudioScope {
            AudioScope::SystemMix
        }

        fn start(
            &self,
            scope: AudioScope,
            sink: AudioFrameSink,
        ) -> BoxFuture<'_, Result<CaptureHandle, ShareAudioError>> {
            Box::pin(async move {
                if scope != AudioScope::SystemMix {
                    return Err(ShareAudioError::ScopeUnavailable { scope });
                }
                tracing::warn!(
                    "synthetic media: the share audio is a generated tone; no audio stream is opened"
                );
                Ok(paced(
                    "screen-audio-synthetic",
                    Duration::from_millis(FRAME_MS),
                    move |count, micros| (*sink)(tone(count, micros)),
                ))
            })
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn the_synthetic_picture_is_not_the_cameras_and_it_moves() {
            let a = frame(0, 0);
            let b = frame(STEP, 0);
            assert_eq!((a.width, a.height), (640, 360));
            assert_ne!(a.data, b.data);
            assert_eq!(a.data.len(), 640 * 360 * 4);
        }

        #[test]
        fn the_tone_is_stereo_at_a_fixed_level_and_repeats_each_second() {
            let a = tone(0, 0);
            assert_eq!((a.sample_rate, a.channels), (48_000, 2));
            assert_eq!(a.data.len(), 960 * 2);
            assert!(a.data.iter().any(|s| s.abs() > 0.2));
            assert!(a.data.iter().all(|s| s.abs() <= TONE_LEVEL));
            assert_eq!(a.data, tone(FRAMES_PER_CYCLE, 0).data);
        }

        #[test]
        fn a_source_that_is_not_the_synthetic_one_is_refused() {
            use std::task::{Context, Poll, Waker};
            let sink: VideoFrameSink = Arc::new(|_| {});
            let mut future = SyntheticScreen.start(
                ShareSource::Monitor {
                    id: "real-monitor".to_owned(),
                    name: "Real".to_owned(),
                },
                sink,
            );
            let mut context = Context::from_waker(Waker::noop());
            assert!(matches!(
                future.as_mut().poll(&mut context),
                Poll::Ready(Err(CaptureStartError::SourceGone { .. }))
            ));
        }
    }
}
