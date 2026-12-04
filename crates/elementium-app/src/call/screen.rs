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
//! The picker offers one window, "application A", and the share audio models a desktop on which
//! two applications play: A, a steady 880 Hz tone, and a second one, a 1760 Hz tone. Sharing the
//! window captures A only; sharing the whole screen captures both. So a test that shares the
//! window can tell "heard the first application only" from "heard the desktop" by whether
//! 1760 Hz arrives. It cannot test the platform's own per-application filter, which is the
//! `PipeWire` backend's (quickstart section 6).
//!
//! For A/V sync, one picture every 2 s is a white flash, and the audio carries a 100 ms 1320 Hz
//! beep that starts within one audio frame (20 ms) of that picture being handed to the encoder.
//! A receiver that measures the flash and the beep at its own end therefore reads the sync the
//! pipeline delivered, to within that 20 ms.
//!
//! In a synthetic run the platform backends are never built, and a source that is not the
//! synthetic one is refused rather than handed to a real backend.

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
            // The capture is told what a share is sent at, so a monitor far larger than that
            // is shrunk as it is read instead of converted whole and scaled afterwards.
            let (width, height) = super::media_pipeline::SCREEN_MAX_SIZE;
            Arc::new(Traced::new(
                WaylandScreenBackend::with_max_useful_size(width, height),
                id.clone(),
            ))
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
    use std::sync::atomic::{AtomicU32, Ordering};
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
    const FLASH_COLOUR: [u8; 4] = [255, 255, 255, 255];
    /// Every this long one picture is a white flash, so a receiver can pair each flash with
    /// its beep even when they are a second apart.
    const FLASH_EVERY_US: u64 = 2_000_000;

    /// The monitor the synthetic screen offers when only monitors are asked for, and the
    /// window it offers otherwise. Both are accepted; nothing else is.
    const SOURCE_ID: &str = "synthetic-screen";
    const WINDOW_ID: &str = "synthetic-window";
    const WINDOW_TITLE: &str = "Synthetic application A";
    /// The application whose audio the window's share carries.
    const APP_A: &str = "synthetic-app-a";

    const SAMPLE_RATE: u32 = 48_000;
    const SAMPLE_RATE_F: f32 = 48_000.0;
    const CHANNELS: u16 = 2;
    const FRAME_MS: u64 = 20;
    /// Samples per channel in one frame, and frames in the second after which the tone repeats
    /// exactly (880 whole cycles), so there is no seam.
    const FRAME_SAMPLES: u32 = 960;
    const FRAMES_PER_CYCLE: u32 = 50;
    /// Application A, steady.
    const APP_A_HZ: f32 = 880.0;
    const APP_A_LEVEL: f32 = 0.1;
    /// The second application playing on the desktop, steady. Never in A's share.
    const APP_B_HZ: f32 = 1760.0;
    const APP_B_LEVEL: f32 = 0.3;
    /// The sync beep, which is part of A's audio.
    const BEEP_HZ: f32 = 1320.0;
    const BEEP_LEVEL: f32 = 0.3;
    /// Audio frames a beep lasts: 100 ms.
    const BEEP_FRAMES: u32 = 5;

    /// What an audio capture of the synthetic desktop contains.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Mix {
        /// Application A only.
        ApplicationA,
        /// Everything playing: A and the second application.
        Desktop,
    }

    /// How many flashes the picture has sent, read by the audio to start a beep for each.
    #[derive(Debug, Default)]
    struct FlashCount(AtomicU32);

    /// One RGBA frame: a blue field with a yellow bar at horizontal position `phase`, wrapping,
    /// or, for a `flash`, all white.
    pub fn frame(phase: u32, flash: bool, timestamp_us: u64) -> VideoFrame {
        let mut data = Vec::with_capacity(
            usize::try_from(WIDTH.saturating_mul(HEIGHT).saturating_mul(4)).unwrap_or(0),
        );
        let start = phase % WIDTH;
        for _row in 0..HEIGHT {
            for x in 0..WIDTH {
                let offset = x.saturating_add(WIDTH).saturating_sub(start) % WIDTH;
                data.extend_from_slice(if flash {
                    &FLASH_COLOUR
                } else if offset < BAR {
                    &BAR_COLOUR
                } else {
                    &FIELD
                });
            }
        }
        VideoFrame {
            width: WIDTH,
            height: HEIGHT,
            data,
            timestamp_us,
        }
    }

    /// The `index`th 20 ms frame of the desktop's audio, stereo, continuing the one before it:
    /// application A, its beep when `beep`, and the second application when `mix` is the
    /// desktop.
    fn tone(index: u32, beep: bool, mix: Mix, timestamp_us: u64) -> AudioFrame {
        let first = (index % FRAMES_PER_CYCLE).saturating_mul(FRAME_SAMPLES);
        let mut data = Vec::with_capacity(
            usize::try_from(FRAME_SAMPLES.saturating_mul(u32::from(CHANNELS))).unwrap_or(0),
        );
        for at in 0..FRAME_SAMPLES {
            let position = u16::try_from(first.saturating_add(at)).unwrap_or(0);
            let sine = |hz: f32, level: f32| {
                level * (std::f32::consts::TAU * hz * f32::from(position) / SAMPLE_RATE_F).sin()
            };
            let mut sample = sine(APP_A_HZ, APP_A_LEVEL);
            if beep {
                sample += sine(BEEP_HZ, BEEP_LEVEL);
            }
            if mix == Mix::Desktop {
                sample += sine(APP_B_HZ, APP_B_LEVEL);
            }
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
        let flashes = Arc::new(FlashCount::default());
        ScreenBackends {
            capture: Arc::new(SyntheticScreen {
                flashes: Arc::clone(&flashes),
            }),
            audio: Arc::new(SyntheticShareAudio { flashes }),
        }
    }

    /// A screen with one monitor and one window, both a generated picture.
    #[derive(Debug, Clone, Default)]
    pub struct SyntheticScreen {
        flashes: Arc<FlashCount>,
    }

    impl ScreenCaptureBackend for SyntheticScreen {
        fn capabilities(&self) -> ScreenCaptureCaps {
            ScreenCaptureCaps {
                monitors: true,
                windows: true,
                app_audio: true,
            }
        }

        fn pick(&self, request: PickRequest) -> BoxFuture<'_, Result<ShareSource, PickError>> {
            Box::pin(async move {
                if request.windows {
                    Ok(ShareSource::Window {
                        id: WINDOW_ID.to_owned(),
                        title: WINDOW_TITLE.to_owned(),
                    })
                } else if request.monitors {
                    Ok(ShareSource::Monitor {
                        id: SOURCE_ID.to_owned(),
                        name: "Synthetic screen".to_owned(),
                    })
                } else {
                    Err(PickError::Unsupported)
                }
            })
        }

        fn start(
            &self,
            source: ShareSource,
            sink: VideoFrameSink,
        ) -> BoxFuture<'_, Result<CaptureHandle, CaptureStartError>> {
            let flashes = Arc::clone(&self.flashes);
            Box::pin(async move {
                let (ShareSource::Monitor { id, .. } | ShareSource::Window { id, .. }) = &source;
                if id != SOURCE_ID && id != WINDOW_ID {
                    // Never fall through to a real backend: a synthetic run opens no screen.
                    return Err(CaptureStartError::SourceGone {
                        source_id: id.clone(),
                    });
                }
                tracing::warn!(
                    "synthetic media: the screen is a generated pattern; no portal or screen is opened"
                );
                let mut last_flash: Option<u64> = None;
                Ok(paced(
                    "screen-synthetic",
                    Duration::from_millis(1000 / FPS),
                    move |count, micros| {
                        // By the clock, not by the count: a loaded machine runs this thread late,
                        // and a flash every N pictures would then drift from every 2 s.
                        let period = micros / FLASH_EVERY_US;
                        let flash = last_flash != Some(period);
                        if flash {
                            last_flash = Some(period);
                            // Counted before the picture leaves, so the beep is never early.
                            flashes.0.fetch_add(1, Ordering::Release);
                        }
                        (*sink)(frame(count.wrapping_mul(STEP), flash, micros).into());
                    },
                ))
            })
        }
    }

    /// The audio of the synthetic desktop: what the scope asks for of two playing applications.
    #[derive(Debug, Clone, Default)]
    pub struct SyntheticShareAudio {
        flashes: Arc<FlashCount>,
    }

    impl ShareAudioBackend for SyntheticShareAudio {
        fn capabilities(&self) -> ShareAudioCaps {
            ShareAudioCaps {
                application: true,
                system_mix: true,
            }
        }

        fn scope_for(&self, source: &ShareSource) -> AudioScope {
            match source {
                ShareSource::Window { .. } => AudioScope::Application {
                    name: APP_A.to_owned(),
                    stream: None,
                },
                ShareSource::Monitor { .. } => AudioScope::SystemMix,
            }
        }

        fn start(
            &self,
            scope: AudioScope,
            sink: AudioFrameSink,
        ) -> BoxFuture<'_, Result<CaptureHandle, ShareAudioError>> {
            let flashes = Arc::clone(&self.flashes);
            Box::pin(async move {
                let mix = match &scope {
                    AudioScope::Application { name, .. } if name == APP_A => Mix::ApplicationA,
                    AudioScope::SystemMix => Mix::Desktop,
                    AudioScope::Application { .. } | AudioScope::NoAudio => {
                        return Err(ShareAudioError::ScopeUnavailable { scope });
                    }
                };
                tracing::warn!(
                    "synthetic media: the share audio is generated tones; no audio stream is opened"
                );
                // Flashes sent before this capture began are not owed a beep.
                let mut beeped = flashes.0.load(Ordering::Acquire);
                let mut beep_left: u32 = 0;
                Ok(paced(
                    "screen-audio-synthetic",
                    Duration::from_millis(FRAME_MS),
                    move |count, micros| {
                        let sent = flashes.0.load(Ordering::Acquire);
                        if sent != beeped {
                            beeped = sent;
                            beep_left = BEEP_FRAMES;
                        }
                        let beep = beep_left > 0;
                        beep_left = beep_left.saturating_sub(1);
                        (*sink)(tone(count, beep, mix, micros));
                    },
                ))
            })
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// Amplitude of `hz` in the left channel of `frame`, by correlation with a sine and a
        /// cosine of that frequency.
        fn amplitude(frame: &AudioFrame, hz: f32) -> f32 {
            let (mut re, mut im) = (0.0_f32, 0.0_f32);
            let mut count = 0.0_f32;
            for (at, left) in frame.data.iter().step_by(2).enumerate() {
                let position = f32::from(u16::try_from(at).unwrap_or(0));
                let angle = std::f32::consts::TAU * hz * position / SAMPLE_RATE_F;
                re = left.mul_add(angle.cos(), re);
                im = left.mul_add(angle.sin(), im);
                count += 1.0;
            }
            2.0 * re.hypot(im) / count
        }

        #[test]
        fn the_synthetic_picture_is_not_the_cameras_and_it_moves() {
            let a = frame(0, false, 0);
            let b = frame(STEP, false, 0);
            assert_eq!((a.width, a.height), (640, 360));
            assert_ne!(a.data, b.data);
            assert_eq!(a.data.len(), 640 * 360 * 4);
        }

        #[test]
        fn a_flash_is_all_white() {
            let f = frame(0, true, 0);
            assert!(f.data.chunks(4).all(|px| px == FLASH_COLOUR));
        }

        #[test]
        fn the_tone_is_stereo_and_repeats_each_second() {
            let a = tone(0, false, Mix::ApplicationA, 0);
            assert_eq!((a.sample_rate, a.channels), (48_000, 2));
            assert_eq!(a.data.len(), 960 * 2);
            assert_eq!(
                a.data,
                tone(FRAMES_PER_CYCLE, false, Mix::ApplicationA, 0).data
            );
        }

        #[test]
        fn application_a_alone_has_no_second_application_in_it() {
            let a = tone(3, false, Mix::ApplicationA, 0);
            assert!(amplitude(&a, APP_A_HZ) > 0.08, "application A is missing");
            assert!(
                amplitude(&a, APP_B_HZ) < 0.02,
                "the second application leaked in"
            );
        }

        #[test]
        fn the_desktop_mix_has_both_applications() {
            let a = tone(3, false, Mix::Desktop, 0);
            assert!(amplitude(&a, APP_A_HZ) > 0.08);
            assert!(amplitude(&a, APP_B_HZ) > 0.25);
        }

        #[test]
        fn the_beep_is_in_application_a_and_only_when_asked() {
            assert!(amplitude(&tone(3, true, Mix::ApplicationA, 0), BEEP_HZ) > 0.25);
            assert!(amplitude(&tone(3, false, Mix::ApplicationA, 0), BEEP_HZ) < 0.02);
        }

        #[allow(clippy::panic)] // a test helper: a pending future is a broken test
        fn poll<T>(mut future: BoxFuture<'_, T>) -> T {
            use std::task::{Context, Poll, Waker};
            let mut context = Context::from_waker(Waker::noop());
            match future.as_mut().poll(&mut context) {
                Poll::Ready(value) => value,
                Poll::Pending => panic!("the synthetic backend should answer at once"),
            }
        }

        #[test]
        fn a_source_that_is_not_the_synthetic_one_is_refused() {
            let sink: VideoFrameSink = Arc::new(|_| {});
            let screen = SyntheticScreen::default();
            let result = poll(screen.start(
                ShareSource::Window {
                    id: "real-window".to_owned(),
                    title: "Real".to_owned(),
                },
                sink,
            ));
            assert!(matches!(result, Err(CaptureStartError::SourceGone { .. })));
        }

        #[test]
        fn sharing_the_window_asks_for_application_audio_and_the_screen_for_the_mix() {
            let screen = SyntheticScreen::default();
            let audio = SyntheticShareAudio::default();
            let request = PickRequest {
                monitors: true,
                windows: true,
            };
            let picked = poll(screen.pick(request));
            assert!(matches!(picked, Ok(ShareSource::Window { .. })));
            let window = picked.unwrap_or(ShareSource::Window {
                id: String::new(),
                title: String::new(),
            });
            assert_eq!(
                audio.scope_for(&window),
                AudioScope::Application {
                    name: APP_A.to_owned(),
                    stream: None,
                }
            );
            let monitor = ShareSource::Monitor {
                id: SOURCE_ID.to_owned(),
                name: String::new(),
            };
            assert_eq!(audio.scope_for(&monitor), AudioScope::SystemMix);
        }

        #[test]
        fn another_application_is_not_offered() {
            let sink: AudioFrameSink = Arc::new(|_| {});
            let audio = SyntheticShareAudio::default();
            let result = poll(audio.start(
                AudioScope::Application {
                    name: "some-other-app".to_owned(),
                    stream: None,
                },
                sink,
            ));
            assert!(matches!(
                result,
                Err(ShareAudioError::ScopeUnavailable { .. })
            ));
        }
    }
}
