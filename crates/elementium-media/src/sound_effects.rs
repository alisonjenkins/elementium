//! [`SoundOutput`] over cpal: plays short sound effects on the default output.
//!
//! During a call the shared output stream is already open (see
//! [`crate::audio_playback::shared_sink`]), so a sound is mixed into it as one more track: two
//! streams on one device glitch each other. Outside a call a sound opens an output of its own and
//! closes it shortly after the last sound ends, so nothing keeps the device open, or a callback
//! running, while the app sits idle.
//!
//! The sounds are played on one thread that sleeps on a channel between them. A clip is handed
//! to the mixer in 20 ms frames, paced in real time a little ahead of the output, because the
//! mixer holds at most a quarter-second per track.

use std::sync::mpsc;
use std::time::{Duration, Instant};

use elementium_platform::sound::{SoundClip, SoundError, SoundOutput};
use elementium_types::AudioFrame;

use crate::audio_playback::{AudioPlayer, AudioSink, SharedSink, shared_sink_progress};

/// One frame handed to the mixer.
const FRAME: Duration = Duration::from_millis(20);

/// How far ahead of the output the frames are handed over. More than the mixer's prefill (60 ms)
/// so a sound starts at once, less than its cap (240 ms) so nothing is trimmed.
const LEAD: Duration = Duration::from_millis(100);

/// How long an output opened for sounds stays open after the last one ends, so a burst of
/// sounds does not reopen the device for each.
const LINGER: Duration = Duration::from_secs(2);

/// The default output, for sounds.
#[derive(Debug)]
pub struct CpalSoundOutput {
    queue: mpsc::Sender<(SoundClip, f32)>,
}

impl Default for CpalSoundOutput {
    fn default() -> Self {
        Self::new()
    }
}

impl CpalSoundOutput {
    /// Start the sound thread. It opens nothing until a sound is played.
    #[must_use]
    pub fn new() -> Self {
        let (queue, inbox) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("sound-effects".to_owned())
            .spawn(move || run(&inbox, &mut CpalOutputs::default()));
        if let Err(error) = spawned {
            // The inbox went with the closure, so every play answers `Stopped`.
            tracing::error!(%error, "could not start the sound effects thread");
        }
        Self { queue }
    }
}

impl SoundOutput for CpalSoundOutput {
    fn play(&self, clip: SoundClip, volume: f32) -> Result<(), SoundError> {
        self.queue
            .send((clip, volume))
            .map_err(|_| SoundError::Stopped)
    }
}

/// Where a sound can be played. A trait so that a test can stand in for the devices.
trait Outputs {
    /// The call's output, if it is open now. Never opens it.
    fn shared(&mut self) -> Option<AudioSink>;
    /// An output for sounds alone, opened if it is not open.
    fn own(&mut self) -> Option<AudioSink>;
    /// Close the output for sounds alone, if open.
    fn close_own(&mut self);
    fn has_own(&self) -> bool;
    /// Wait until `deadline`.
    fn wait_until(&mut self, deadline: Instant);
}

#[derive(Default)]
struct CpalOutputs {
    own: Option<AudioPlayer>,
}

impl Outputs for CpalOutputs {
    fn shared(&mut self) -> Option<AudioSink> {
        match shared_sink_progress() {
            SharedSink::Ready(sink) => Some(sink),
            SharedSink::Opening | SharedSink::Unavailable => None,
        }
    }

    fn own(&mut self) -> Option<AudioSink> {
        if self.own.is_none() {
            match AudioPlayer::start() {
                Ok(player) => self.own = Some(player),
                Err(error) => {
                    tracing::warn!(%error, "could not open the audio output for a sound");
                    return None;
                }
            }
        }
        self.own.as_ref().map(AudioPlayer::sink)
    }

    fn close_own(&mut self) {
        self.own = None;
    }

    fn has_own(&self) -> bool {
        self.own.is_some()
    }

    fn wait_until(&mut self, deadline: Instant) {
        std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
    }
}

/// Plays each queued sound until every sender is gone.
fn run(inbox: &mpsc::Receiver<(SoundClip, f32)>, outputs: &mut impl Outputs) {
    let mut serial: u64 = 0;
    loop {
        let next = if outputs.has_own() {
            match inbox.recv_timeout(LINGER) {
                Ok(next) => next,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    outputs.close_own();
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
        } else {
            match inbox.recv() {
                Ok(next) => next,
                Err(mpsc::RecvError) => return,
            }
        };
        let (clip, volume) = next;
        serial = serial.wrapping_add(1);
        // The call's output wins; an output of our own would fight it for the device.
        let sink = match outputs.shared() {
            Some(sink) => {
                outputs.close_own();
                sink
            }
            None => match outputs.own() {
                Some(sink) => sink,
                None => continue,
            },
        };
        let track = format!("sound-effect-{serial}");
        let ends = feed(&clip, volume, &sink, &track, outputs);
        // Let the tail play out before anything closes the output.
        outputs.wait_until(ends);
    }
}

/// Hand `clip` to `sink` at `volume`, paced as described in the module docs. Returns when the
/// last frame should have played.
fn feed(
    clip: &SoundClip,
    volume: f32,
    sink: &AudioSink,
    track: &str,
    outputs: &mut impl Outputs,
) -> Instant {
    let volume = if volume.is_finite() {
        volume.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let start = Instant::now();
    let per_frame = usize::try_from(
        u64::from(clip.sample_rate).saturating_mul(u64::try_from(FRAME.as_millis()).unwrap_or(20))
            / 1000,
    )
    .unwrap_or(usize::MAX)
    .max(1);
    let mut at = Duration::ZERO;
    for chunk in clip.samples.chunks(per_frame) {
        if at > LEAD {
            outputs.wait_until(start.checked_add(at.saturating_sub(LEAD)).unwrap_or(start));
        }
        sink.play(
            track,
            AudioFrame {
                sample_rate: clip.sample_rate,
                channels: 1,
                data: chunk.iter().map(|sample| sample * volume).collect(),
                timestamp_us: 0,
            },
        );
        at = at.saturating_add(FRAME);
    }
    start.checked_add(at).unwrap_or(start)
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::audio_playback::test_sink;

    type Received = mpsc::Receiver<crate::audio_playback::PlayoutMessage>;

    /// Outputs over channels; waiting only records the deadline.
    struct FakeOutputs {
        shared: Option<AudioSink>,
        own: Option<AudioSink>,
        opened_own: usize,
        own_open: bool,
        waits: usize,
    }

    impl Outputs for FakeOutputs {
        fn shared(&mut self) -> Option<AudioSink> {
            self.shared.clone()
        }
        fn own(&mut self) -> Option<AudioSink> {
            if !self.own_open {
                self.opened_own += 1;
                self.own_open = true;
            }
            self.own.clone()
        }
        fn close_own(&mut self) {
            self.own_open = false;
        }
        fn has_own(&self) -> bool {
            self.own_open
        }
        fn wait_until(&mut self, _deadline: Instant) {
            self.waits += 1;
        }
    }

    fn clip(seconds_tenths: usize) -> SoundClip {
        SoundClip {
            sample_rate: 48_000,
            samples: vec![0.5; 4_800 * seconds_tenths].into(),
        }
    }

    fn drain(received: &Received) -> Vec<(String, AudioFrame)> {
        received
            .try_iter()
            .map(|(track, frame, _)| (track, frame))
            .collect()
    }

    #[test]
    fn a_clip_goes_out_in_twenty_ms_frames_at_its_volume() {
        let (sink, received) = test_sink(48_000, 1);
        let mut outputs = FakeOutputs {
            shared: None,
            own: None,
            opened_own: 0,
            own_open: false,
            waits: 0,
        };
        feed(&clip(5), 0.5, &sink, "t", &mut outputs);
        let frames = drain(&received);
        assert_eq!(frames.len(), 25, "500 ms in 20 ms frames");
        assert!(frames.iter().all(|(track, frame)| track == "t"
            && frame.data.len() == 960
            && frame.data.iter().all(|s| (s - 0.25).abs() < 1e-6)));
        // The first 100 ms (and the frame at exactly 100 ms) go at once; the rest are paced.
        assert_eq!(outputs.waits, 25 - 6);
    }

    #[test]
    fn volume_is_kept_between_silent_and_as_made() {
        let (sink, received) = test_sink(48_000, 1);
        let mut outputs = FakeOutputs {
            shared: None,
            own: None,
            opened_own: 0,
            own_open: false,
            waits: 0,
        };
        feed(&clip(1), 7.0, &sink, "t", &mut outputs);
        feed(&clip(1), f32::NAN, &sink, "u", &mut outputs);
        let frames = drain(&received);
        assert!(
            frames
                .iter()
                .filter(|(track, _)| track == "t")
                .all(|(_, frame)| frame.data.iter().all(|s| (s - 0.5).abs() < 1e-6))
        );
        assert!(
            frames
                .iter()
                .filter(|(track, _)| track == "u")
                .all(|(_, frame)| frame.data.iter().all(|s| *s == 0.0))
        );
    }

    #[test]
    fn a_sound_mixes_into_the_call_output_when_it_is_open() {
        let (shared, from_call) = test_sink(48_000, 2);
        let (own, from_own) = test_sink(48_000, 2);
        let mut outputs = FakeOutputs {
            shared: Some(shared),
            own: Some(own),
            opened_own: 0,
            own_open: false,
            waits: 0,
        };
        let (queue, inbox) = mpsc::channel();
        queue.send((clip(1), 1.0)).unwrap();
        drop(queue);
        run(&inbox, &mut outputs);
        assert_eq!(outputs.opened_own, 0, "no second stream on the device");
        assert!(drain(&from_own).is_empty());
        let frames = drain(&from_call);
        assert_eq!(frames.len(), 5);
        assert!(frames[0].0.starts_with("sound-effect-"));
        // Remixed to the output's two channels.
        assert_eq!(frames[0].1.data.len(), 1920);
    }

    #[test]
    fn outside_a_call_a_sound_opens_its_own_output_and_reuses_it() {
        let (own, from_own) = test_sink(48_000, 1);
        let mut outputs = FakeOutputs {
            shared: None,
            own: Some(own),
            opened_own: 0,
            own_open: false,
            waits: 0,
        };
        let (queue, inbox) = mpsc::channel();
        queue.send((clip(1), 1.0)).unwrap();
        queue.send((clip(1), 1.0)).unwrap();
        drop(queue);
        run(&inbox, &mut outputs);
        assert_eq!(outputs.opened_own, 1);
        let tracks: Vec<String> = drain(&from_own).into_iter().map(|(t, _)| t).collect();
        assert_eq!(tracks.len(), 10);
        assert_ne!(
            tracks[0], tracks[9],
            "two sounds are two tracks, so they may overlap"
        );
    }

    #[test]
    fn the_own_output_closes_once_the_sounds_stop() {
        let (own, _from_own) = test_sink(48_000, 1);
        let mut outputs = FakeOutputs {
            shared: None,
            own: Some(own),
            opened_own: 0,
            own_open: false,
            waits: 0,
        };
        let (queue, inbox) = mpsc::channel();
        queue.send((clip(1), 1.0)).unwrap();
        let worker = std::thread::spawn(move || {
            run(&inbox, &mut outputs);
            outputs
        });
        // Past the linger time with nothing queued, then hang up.
        std::thread::sleep(LINGER + Duration::from_millis(300));
        drop(queue);
        let outputs = worker.join().unwrap();
        assert_eq!(outputs.opened_own, 1);
        assert!(!outputs.has_own(), "closed after lingering");
    }

    #[test]
    fn a_stopped_output_says_so() {
        let (queue, inbox) = mpsc::channel();
        drop(inbox);
        let output = CpalSoundOutput { queue };
        assert!(matches!(
            output.play(
                SoundClip {
                    sample_rate: 48_000,
                    samples: Arc::from(Vec::new())
                },
                1.0
            ),
            Err(SoundError::Stopped)
        ));
    }
}
