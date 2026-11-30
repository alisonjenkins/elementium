use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait};
use elementium_types::{AudioFrame, MediaDevice, MediaDeviceKind};

use crate::audio_capture::{AudioCapturer, CaptureError};
use crate::audio_playback::{AudioPlayer, AudioSink, PlaybackError};

/// Turn the names of one class of audio devices into the ids and labels the picker shows.
///
/// `names` is in enumeration order, and each id is the position in it (`audio-input-{i}`,
/// `audio-output-{i}`), so [`crate::audio_capture::AudioCapturer::start_on_device`] can
/// resolve an id back to the device it was listed from. A device whose name cannot be read
/// is still listed, under a label built from its position.
///
/// `kind` must be [`MediaDeviceKind::AudioInput`] or [`MediaDeviceKind::AudioOutput`]; any
/// other kind yields an empty list.
#[must_use]
pub fn audio_devices_from_names(
    kind: MediaDeviceKind,
    names: &[Option<String>],
) -> Vec<MediaDevice> {
    let (prefix, fallback) = match kind {
        MediaDeviceKind::AudioInput => ("audio-input", "Microphone"),
        MediaDeviceKind::AudioOutput => ("audio-output", "Speaker"),
        MediaDeviceKind::VideoInput => return Vec::new(),
    };
    names
        .iter()
        .enumerate()
        .map(|(i, name)| MediaDevice {
            id: format!("{prefix}-{i}"),
            label: name.clone().unwrap_or_else(|| format!("{fallback} {i}")),
            kind,
        })
        .collect()
}

/// The human-readable name of `device`, as the device picker and the logs show it.
///
/// cpal 0.18 dropped `Device::name()`; the name now comes from the device's description.
/// `None` when the backend cannot describe the device.
pub(crate) fn device_label(device: &cpal::Device) -> Option<String> {
    device
        .description()
        .ok()
        .map(|description| description.name().to_owned())
}

/// Enumerate all available audio input and output devices.
#[must_use]
pub fn enumerate_audio_devices() -> Vec<MediaDevice> {
    let host = cpal::default_host();
    let mut devices = Vec::new();

    // Input devices (microphones)
    match host.input_devices() {
        Ok(inputs) => {
            for (i, device) in inputs.enumerate() {
                let label = device_label(&device).unwrap_or_else(|| format!("Microphone {i}"));
                devices.push(MediaDevice {
                    id: format!("audio-input-{i}"),
                    label,
                    kind: MediaDeviceKind::AudioInput,
                });
            }
        }
        Err(e) => {
            // Distinct from "no microphones are plugged in": a cpal failure here (the host
            // API itself refusing to enumerate) removed the entire input device class from
            // the list, and looked in the UI exactly like a machine with no microphones --
            // there was nothing to tell the two apart. Logged so the difference survives.
            tracing::error!(error = %e, "failed to enumerate audio input devices");
        }
    }

    // Output devices (speakers)
    match host.output_devices() {
        Ok(outputs) => {
            for (i, device) in outputs.enumerate() {
                let label = device_label(&device).unwrap_or_else(|| format!("Speaker {i}"));
                devices.push(MediaDevice {
                    id: format!("audio-output-{i}"),
                    label,
                    kind: MediaDeviceKind::AudioOutput,
                });
            }
        }
        Err(e) => {
            // Same reasoning as the input-device case above.
            tracing::error!(error = %e, "failed to enumerate audio output devices");
        }
    }

    devices
}

/// Get the default input device config (sample rate, channels).
#[must_use]
pub fn default_input_config() -> Option<(u32, u16)> {
    let host = cpal::default_host();
    let device = host.default_input_device()?;
    let config = device.default_input_config().ok()?;
    Some((config.sample_rate(), config.channels()))
}

/// Get the default output device config.
#[must_use]
pub fn default_output_config() -> Option<(u32, u16)> {
    let host = cpal::default_host();
    let device = host.default_output_device()?;
    let config = device.default_output_config().ok()?;
    Some((config.sample_rate(), config.channels()))
}

/// The names of every device of one audio direction, in enumeration order.
///
/// A failure of the host to enumerate is an error here, not an empty list: the trait reserves
/// "no devices" for a host that answered with none.
fn device_names(kind: MediaDeviceKind) -> Result<Vec<Option<String>>, cpal::Error> {
    match kind {
        MediaDeviceKind::AudioInput => Ok(cpal::default_host()
            .input_devices()?
            .map(|device| device_label(&device))
            .collect()),
        MediaDeviceKind::AudioOutput => Ok(cpal::default_host()
            .output_devices()?
            .map(|device| device_label(&device))
            .collect()),
        MediaDeviceKind::VideoInput => Ok(Vec::new()),
    }
}

/// The audio devices of one direction, as the platform trait lists them.
///
/// # Errors
///
/// [`cpal::Error`] when the host refuses to enumerate that direction.
pub fn list_audio_devices(kind: MediaDeviceKind) -> Result<Vec<MediaDevice>, cpal::Error> {
    Ok(audio_devices_from_names(kind, &device_names(kind)?))
}

/// Microphones and speakers through `cpal`.
///
/// Stateless: each call asks the host afresh, so the value can be shared freely.
#[derive(Debug, Default, Clone, Copy)]
pub struct CpalAudioDevices;

impl elementium_platform::AudioDevices for CpalAudioDevices {
    fn capabilities(&self) -> elementium_platform::AudioDevicesCaps {
        elementium_platform::AudioDevicesCaps {
            input: true,
            output: true,
            // `AudioPlayer` opens the host's default output and has no device parameter.
            select_output: false,
        }
    }

    fn list_inputs(
        &self,
    ) -> elementium_platform::BoxFuture<
        '_,
        Result<Vec<MediaDevice>, elementium_platform::AudioDeviceError>,
    > {
        Box::pin(async move {
            list_audio_devices(MediaDeviceKind::AudioInput).map_err(|source| {
                elementium_platform::AudioDeviceError::Backend {
                    source: Box::new(source),
                }
            })
        })
    }

    fn list_outputs(
        &self,
    ) -> elementium_platform::BoxFuture<
        '_,
        Result<Vec<MediaDevice>, elementium_platform::AudioDeviceError>,
    > {
        Box::pin(async move {
            list_audio_devices(MediaDeviceKind::AudioOutput).map_err(|source| {
                elementium_platform::AudioDeviceError::Backend {
                    source: Box::new(source),
                }
            })
        })
    }

    fn start_capture(
        &self,
        device_id: Option<String>,
        sink: elementium_platform::AudioFrameSink,
    ) -> elementium_platform::BoxFuture<
        '_,
        Result<elementium_platform::CaptureHandle, elementium_platform::AudioDeviceError>,
    > {
        Box::pin(async move {
            let index = match device_id.as_deref() {
                None => None,
                Some(id) => Some(audio_input_index(id).ok_or_else(|| {
                    elementium_platform::AudioDeviceError::NotFound {
                        device_id: id.to_owned(),
                    }
                })?),
            };
            let label = device_id.unwrap_or_else(|| DEFAULT_DEVICE.to_owned());
            start_capture_thread(index, label, sink)
        })
    }

    fn start_playback(
        &self,
        device_id: Option<String>,
    ) -> elementium_platform::BoxFuture<
        '_,
        Result<elementium_platform::AudioPlayback, elementium_platform::AudioDeviceError>,
    > {
        Box::pin(async move {
            // `select_output` is false: the player cannot be pointed at a named device.
            if device_id.is_some() {
                return Err(elementium_platform::AudioDeviceError::Unsupported {
                    direction: "output",
                });
            }
            start_playback_thread()
        })
    }
}

/// The label a device error names when the request did not name a device.
const DEFAULT_DEVICE: &str = "default";

/// How long a capture or playback thread may take to open its device.
const START_TIMEOUT: Duration = Duration::from_secs(5);

/// How long a pump sleeps when no buffer is waiting.
const POLL_INTERVAL: Duration = Duration::from_millis(5);

/// The `cpal` input index an `audio-input-{i}` id names.
fn audio_input_index(device_id: &str) -> Option<usize> {
    device_id.strip_prefix("audio-input-")?.parse().ok()
}

/// Why a [`pump`] stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PumpEnd {
    /// The stop flag was set.
    Stopped,
    /// `failed` reported the source dead while it had nothing to deliver.
    Failed,
}

/// Deliver items from `next` to `deliver` until `stop` is set or the source reports `failed`.
///
/// Sleeps for [`POLL_INTERVAL`] while `next` has nothing waiting. Shared by the capture pumps
/// so that their loops can be tested without a device.
pub(crate) fn pump<T>(
    stop: &AtomicBool,
    mut next: impl FnMut() -> Option<T>,
    mut failed: impl FnMut() -> bool,
    mut deliver: impl FnMut(T),
) -> PumpEnd {
    while !stop.load(Ordering::Relaxed) {
        match next() {
            Some(item) => deliver(item),
            None if failed() => return PumpEnd::Failed,
            None => std::thread::sleep(POLL_INTERVAL),
        }
    }
    PumpEnd::Stopped
}

/// Block, polling every [`POLL_INTERVAL`], until `stop` is set. Holds a playback stream open.
pub(crate) fn hold_until_stopped(stop: &AtomicBool) {
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(POLL_INTERVAL);
    }
}

/// Ask a thread to stop and wait for it. A thread that panicked is reported, not ignored.
pub(crate) fn stop_thread(
    stop: &AtomicBool,
    thread: JoinHandle<()>,
) -> Result<(), elementium_platform::CaptureStopError> {
    stop.store(true, Ordering::Relaxed);
    thread
        .join()
        .map_err(|_| elementium_platform::CaptureStopError::Backend {
            source: Box::new(std::io::Error::other("audio thread panicked")),
        })
}

fn capture_error(error: CaptureError, device_id: String) -> elementium_platform::AudioDeviceError {
    match error {
        CaptureError::NoDevice => elementium_platform::AudioDeviceError::NotFound { device_id },
        other => elementium_platform::AudioDeviceError::Backend {
            source: Box::new(other),
        },
    }
}

/// Open the input on its own thread (the stream is not required to be `Send`) and pump its
/// buffers into `sink` until the returned handle stops.
fn start_capture_thread(
    index: Option<usize>,
    device_id: String,
    sink: elementium_platform::AudioFrameSink,
) -> Result<elementium_platform::CaptureHandle, elementium_platform::AudioDeviceError> {
    let stop = Arc::new(AtomicBool::new(false));
    let (ready_tx, ready_rx) = mpsc::channel::<Result<(), CaptureError>>();
    let thread_stop = Arc::clone(&stop);
    let pump = std::thread::Builder::new()
        .name("audio-platform-capture".to_owned())
        .spawn(move || {
            let capturer = match AudioCapturer::start_on_device(index) {
                Ok(capturer) => {
                    let _ = ready_tx.send(Ok(()));
                    capturer
                }
                Err(error) => {
                    let _ = ready_tx.send(Err(error));
                    return;
                }
            };
            pump(
                &thread_stop,
                || capturer.try_recv(),
                || false,
                |frame| (*sink)(frame),
            );
        })
        .map_err(|source| elementium_platform::AudioDeviceError::Backend {
            source: Box::new(source),
        })?;

    match ready_rx.recv_timeout(START_TIMEOUT) {
        Ok(Ok(())) => Ok(elementium_platform::CaptureHandle::new(move || {
            stop_thread(&stop, pump)
        })),
        Ok(Err(error)) => {
            let _ = pump.join();
            Err(capture_error(error, device_id))
        }
        Err(_) => {
            stop.store(true, Ordering::Relaxed);
            Err(elementium_platform::AudioDeviceError::Backend {
                source: Box::new(std::io::Error::other("audio capture did not start in time")),
            })
        }
    }
}

/// The track id every platform playback frame is queued under.
const PLAYBACK_TRACK: &str = "platform-playback";

/// Open the default output on its own thread and keep it alive until the handle stops.
fn start_playback_thread()
-> Result<elementium_platform::AudioPlayback, elementium_platform::AudioDeviceError> {
    let stop = Arc::new(AtomicBool::new(false));
    let (ready_tx, ready_rx) = mpsc::channel::<Result<AudioSink, PlaybackError>>();
    let thread_stop = Arc::clone(&stop);
    let thread = std::thread::Builder::new()
        .name("audio-platform-playback".to_owned())
        .spawn(move || {
            let player = match AudioPlayer::start() {
                Ok(player) => {
                    let _ = ready_tx.send(Ok(player.sink()));
                    player
                }
                Err(error) => {
                    let _ = ready_tx.send(Err(error));
                    return;
                }
            };
            hold_until_stopped(&thread_stop);
            // Dropping the player here closes the output stream.
            drop(player);
        })
        .map_err(|source| elementium_platform::AudioDeviceError::Backend {
            source: Box::new(source),
        })?;

    let sink = match ready_rx.recv_timeout(START_TIMEOUT) {
        Ok(Ok(sink)) => sink,
        Ok(Err(error)) => {
            let _ = thread.join();
            return Err(match error {
                PlaybackError::NoDevice => elementium_platform::AudioDeviceError::NotFound {
                    device_id: DEFAULT_DEVICE.to_owned(),
                },
                other => elementium_platform::AudioDeviceError::Backend {
                    source: Box::new(other),
                },
            });
        }
        Err(_) => {
            stop.store(true, Ordering::Relaxed);
            return Err(elementium_platform::AudioDeviceError::Backend {
                source: Box::new(std::io::Error::other(
                    "audio playback did not start in time",
                )),
            });
        }
    };
    let frame_sink: elementium_platform::AudioFrameSink =
        Arc::new(move |frame: AudioFrame| sink.play(PLAYBACK_TRACK, frame));
    Ok(elementium_platform::AudioPlayback {
        sink: frame_sink,
        handle: elementium_platform::CaptureHandle::new(move || stop_thread(&stop, thread)),
    })
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    reason = "tests fail by panicking"
)]
mod tests {
    use super::*;

    #[test]
    fn a_video_input_has_no_audio_device_names() {
        assert!(matches!(
            device_names(MediaDeviceKind::VideoInput),
            Ok(names) if names.is_empty()
        ));
    }

    #[test]
    fn an_audio_input_id_names_the_cpal_index_it_carries() {
        assert_eq!(audio_input_index("audio-input-0"), Some(0));
        assert_eq!(audio_input_index("audio-input-3"), Some(3));
    }

    #[test]
    fn an_id_that_is_not_an_audio_input_index_names_nothing() {
        assert_eq!(audio_input_index("audio-input-"), None);
        assert_eq!(audio_input_index("audio-input-x"), None);
        assert_eq!(audio_input_index("audio-output-1"), None);
        assert_eq!(audio_input_index("video-input-1"), None);
        assert_eq!(audio_input_index(""), None);
    }

    #[test]
    fn stop_thread_reports_a_thread_that_panicked() {
        let stop = AtomicBool::new(false);
        let thread: JoinHandle<()> = std::thread::spawn(|| panic!("boom"));
        assert!(matches!(
            stop_thread(&stop, thread),
            Err(elementium_platform::CaptureStopError::Backend { .. })
        ));
    }

    #[test]
    fn stop_thread_sets_the_flag_and_waits_for_a_clean_exit() {
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let thread = std::thread::spawn(move || hold_until_stopped(&thread_stop));
        // Run the stop on its own thread so a stop that never returns fails the test instead of
        // hanging it. Without the bound, a `hold_until_stopped` that ignores a flag already set
        // would spin forever.
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(stop_thread(&stop, thread).is_ok());
        });
        assert!(
            rx.recv_timeout(Duration::from_secs(5))
                .expect("stop_thread returned after the flag was set"),
            "stop_thread reported a clean exit as a failure"
        );
    }

    #[test]
    fn pump_delivers_what_arrives_and_stops_when_told() {
        let stop = AtomicBool::new(false);
        let mut script = vec![None, Some(7_u8)].into_iter();
        let mut delivered = Vec::new();
        let end = pump(
            &stop,
            || script.next().flatten(),
            || false,
            |item| {
                delivered.push(item);
                stop.store(true, Ordering::Relaxed);
            },
        );
        assert_eq!(end, PumpEnd::Stopped);
        assert_eq!(delivered, vec![7]);
    }

    #[test]
    fn pump_reports_a_source_that_failed_while_idle() {
        // Runs on its own thread so that a pump which never returns fails the test by
        // timing out rather than hanging the suite.
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let stop = AtomicBool::new(false);
            let end = pump(&stop, || None::<u8>, || true, |_| {});
            let _ = tx.send(end);
        });
        let end = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("pump returned");
        assert_eq!(end, PumpEnd::Failed);
    }

    #[test]
    fn hold_until_stopped_blocks_until_the_flag_is_set() {
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            hold_until_stopped(&thread_stop);
            let _ = tx.send(());
        });
        assert!(
            rx.recv_timeout(Duration::from_millis(50)).is_err(),
            "returned before stop was set"
        );
        stop.store(true, Ordering::Relaxed);
        rx.recv_timeout(Duration::from_secs(5))
            .expect("returned after stop was set");
    }
}
