use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

use cpal::Stream;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use elementium_types::AudioFrame;
use thiserror::Error;

use crate::audio_events::EventCounter;

/// What the producer side hands the output callback: the track, one decoded frame, and the
/// counter that track's underruns are reported to, if anyone is watching.
pub(crate) type PlayoutMessage = (String, AudioFrame, Option<EventCounter>);

#[derive(Error, Debug)]
pub enum PlaybackError {
    #[error("No output device available")]
    NoDevice,
    #[error("Failed to get device config: {0}")]
    Config(String),
    #[error("Failed to build stream: {0}")]
    Stream(String),
}

/// Process-wide count of currently-open `AudioPlayer` output streams.
///
/// Observability for a real suspected bug: if more than one `AudioPlayer` is ever open
/// at once, two independent cpal output streams are both writing to (or contending for)
/// the same physical output device concurrently, which can itself glitch/distort audio
/// independently of whether either stream's decoded content is correct. Logged on every
/// open/close so this is visible in the structured logs instead of having to be inferred.
static ACTIVE_PLAYER_COUNT: AtomicUsize = AtomicUsize::new(0);
static NEXT_PLAYER_ID: AtomicU64 = AtomicU64::new(1);

/// The number of `AudioPlayer` output streams currently open, process-wide.
///
/// Exposed so callers (and tests) can assert on it directly instead of only inferring it
/// from logs -- see the real bug this pins: every `PeerConnection` used to unconditionally
/// open its own `AudioPlayer`, so a single call with two `PeerConnection`s (e.g. two
/// participants' tracks bundled across connections in a mesh call) opened two independent
/// output streams to the same physical device concurrently.
#[must_use]
pub fn active_player_count() -> usize {
    ACTIVE_PLAYER_COUNT.load(Ordering::Relaxed)
}

/// Plays audio to the default output device.
///
/// Holds a `cpal::Stream`, which is deliberately `!Send`/`!Sync` (see
/// `cpal::platform::NotSendSyncAcrossAllPlatforms`) -- it cannot be moved to or shared
/// across threads. To let many threads submit audio to one physical output stream (see
/// [`start_shared`]), get a [`AudioSink`] via [`AudioPlayer::sink`] instead: it holds only
/// a plain, `Send + Sync`, cloneable channel sender, no `Stream`.
pub struct AudioPlayer {
    _stream: Stream,
    sender: mpsc::SyncSender<PlayoutMessage>,
    sample_rate: u32,
    channels: u16,
    id: u64,
    /// Count of frames dropped because the playback thread's buffer was full -- a real,
    /// previously-invisible failure mode: if decode/playback falls behind, frames are
    /// silently discarded rather than queued, which can be heard as stutter/glitches.
    /// Logged (throttled) so a real backlog is visible in logs. `Arc`-shared with every
    /// [`AudioSink`] cloned from this player so all feeders contribute to one true count.
    dropped_frames: Arc<AtomicU64>,
}

/// A cheap, cloneable handle for submitting audio frames to a shared [`AudioPlayer`]'s
/// output stream from any thread.
///
/// Exists because `AudioPlayer` itself can't be shared across threads (see its doc
/// comment) -- this holds only the plain channel sender and playback metadata needed to
/// resample/submit a frame, which are all `Send + Sync`.
///
/// A sink from [`shared_sink`] follows the shared output: when that output's stream is
/// rebuilt after an error, the same handle plays into the new stream, so nobody holding
/// one has to ask again.
#[derive(Clone)]
pub struct AudioSink {
    route: Route,
}

/// Where an [`AudioSink`] sends its frames.
#[derive(Clone)]
enum Route {
    /// One particular stream, for as long as that stream lives.
    Stream(StreamSink),
    /// Whatever stream the shared output has open at the moment a frame is played.
    Shared(Arc<SharedState>),
}

/// The sending end of one output stream.
#[derive(Clone)]
struct StreamSink {
    sender: mpsc::SyncSender<PlayoutMessage>,
    sample_rate: u32,
    channels: u16,
    player_id: u64,
    dropped_frames: Arc<AtomicU64>,
}

/// What a shared sink reports as its format while the output is not open: Opus's own.
const UNOPENED_RATE: u32 = 48_000;
const UNOPENED_CHANNELS: u16 = 2;

impl AudioSink {
    /// Submit an audio frame for playback. Non-blocking; drops if the buffer is full.
    ///
    /// `track_id` must uniquely identify the remote track this frame belongs to (e.g.
    /// `"{pc_id}-{mid}"`). It is **required, not optional**: the mixer plays a single
    /// track's frames sequentially but sums different tracks together, and it can only
    /// tell those cases apart by this id. Passing a shared/constant id for genuinely
    /// distinct tracks time-division-multiplexes them; passing a *varying* id for one
    /// track's consecutive frames superimposes that track on itself at multiplied speed.
    /// Both are audible as "digital screeching" -- see `mix_tracks_into`.
    ///
    /// The frame is resampled/remixed to match the output device's actual negotiated
    /// sample rate and channel count first -- devices are not guaranteed to run at the
    /// decoder's fixed 48kHz/stereo output (e.g. many audio interfaces default to
    /// 44100Hz), and writing samples at the wrong rate straight into the output buffer
    /// produces audible noise rather than a clean error.
    pub fn play(&self, track_id: &str, frame: AudioFrame) {
        self.submit(track_id, frame, None);
    }

    /// [`Self::play`], and every time `track_id`'s buffer runs dry in the output callback
    /// `underruns` counts one.
    ///
    /// Pass the same counter with every frame of a track. The callback binds it when it
    /// first sees the track and keeps it for as long as the track stays queued.
    pub fn play_counting(&self, track_id: &str, frame: AudioFrame, underruns: &EventCounter) {
        self.submit(track_id, frame, Some(underruns.clone()));
    }

    fn submit(&self, track_id: &str, frame: AudioFrame, underruns: Option<EventCounter>) {
        match &self.route {
            Route::Stream(stream) => stream.submit(track_id, frame, underruns),
            // Cloned out so that resampling does not happen under the lock. While the
            // output is closed there is nowhere to play the frame, and it is dropped.
            Route::Shared(shared) => {
                if let Some(stream) = shared.open_stream() {
                    stream.submit(track_id, frame, underruns);
                }
            }
        }
    }

    /// Whether this handle and `other` refer to the same underlying output stream.
    ///
    /// Two handles to the shared output always do, whichever stream it has open. Two
    /// handles from one [`AudioPlayer`] share its `dropped_frames` counter, so pointer
    /// equality on it is exactly "same stream" -- used to test the [`shared_sink`]
    /// singleton invariant without exposing the private `player_id`.
    #[must_use]
    pub fn same_stream_as(&self, other: &Self) -> bool {
        match (&self.route, &other.route) {
            (Route::Stream(a), Route::Stream(b)) => {
                Arc::ptr_eq(&a.dropped_frames, &b.dropped_frames)
            }
            (Route::Shared(a), Route::Shared(b)) => Arc::ptr_eq(a, b),
            (Route::Stream(_), Route::Shared(_)) | (Route::Shared(_), Route::Stream(_)) => false,
        }
    }

    /// The rate frames are resampled to: the open stream's.
    #[must_use]
    pub fn sample_rate(&self) -> u32 {
        match &self.route {
            Route::Stream(stream) => stream.sample_rate,
            Route::Shared(shared) => shared
                .open_stream()
                .map_or(UNOPENED_RATE, |stream| stream.sample_rate),
        }
    }

    #[must_use]
    pub fn channels(&self) -> u16 {
        match &self.route {
            Route::Stream(stream) => stream.channels,
            Route::Shared(shared) => shared
                .open_stream()
                .map_or(UNOPENED_CHANNELS, |stream| stream.channels),
        }
    }
}

impl StreamSink {
    fn submit(&self, track_id: &str, frame: AudioFrame, underruns: Option<EventCounter>) {
        let frame = if frame.sample_rate == self.sample_rate && frame.channels == self.channels {
            frame
        } else {
            let data = remix_and_resample(
                &frame.data,
                frame.channels,
                frame.sample_rate,
                self.channels,
                self.sample_rate,
            );
            AudioFrame {
                sample_rate: self.sample_rate,
                channels: self.channels,
                data,
                timestamp_us: frame.timestamp_us,
            }
        };
        if self
            .sender
            .try_send((track_id.to_string(), frame, underruns))
            .is_err()
        {
            let dropped = self
                .dropped_frames
                .fetch_add(1, Ordering::Relaxed)
                .saturating_add(1);
            // Throttled: this can legitimately fire often under sustained backlog, and
            // logging every single drop would itself perturb timing.
            if dropped.is_multiple_of(50) {
                tracing::warn!(
                    player_id = self.player_id,
                    track_id,
                    dropped_frames = dropped,
                    "AudioPlayer dropped a frame: playback buffer full"
                );
            }
        }
    }
}

/// A sink over a plain channel, for tests of code that plays into one.
#[cfg(test)]
pub(crate) fn test_sink(
    sample_rate: u32,
    channels: u16,
) -> (AudioSink, mpsc::Receiver<PlayoutMessage>) {
    let (sender, receiver) = mpsc::sync_channel(1024);
    let sink = AudioSink {
        route: Route::Stream(StreamSink {
            sender,
            sample_rate,
            channels,
            player_id: 0,
            dropped_frames: Arc::new(AtomicU64::new(0)),
        }),
    };
    (sink, receiver)
}

/// Get the single, process-wide shared audio output stream, starting it on first call.
///
/// A genuine process-wide singleton (not per-caller-site caching): every call site
/// anywhere in the process -- the native WebRTC engine, the `LiveKit` subscriber path,
/// any future caller -- gets a clone of the exact same [`AudioSink`], so it is
/// structurally impossible for two independent output streams to exist at once
/// regardless of which subsystems happen to be active simultaneously. That guarantee is
/// the actual fix for a real confirmed bug: two `PeerConnection`s in one call each used
/// to open their own output stream, and two independent cpal streams writing to the same
/// physical device concurrently caused audio glitching independent of decode
/// correctness.
///
/// Returns `None` (logged) if the output could not be opened. That is not remembered
/// against it: the next call tries again, so an output device that appears later -- or a
/// `PipeWire` that was not up yet -- is picked up when playback is next asked for, at the
/// next call or the next track. Nothing polls for it in between.
///
/// The stream lives on a thread of its own (a `cpal::Stream` is `!Send`), which also
/// rebuilds it when the stream reports that it can no longer play -- see `SharedOutput`.
#[must_use]
pub fn shared_sink() -> Option<AudioSink> {
    shared_output().sink()
}

/// Where the shared output stream is, for a caller that must not wait for it.
#[derive(Clone)]
pub enum SharedSink {
    /// Open and playing.
    Ready(AudioSink),
    /// Still being opened, on a thread of its own.
    Opening,
    /// Opening failed (logged). It is tried again the next time the sink is asked for.
    Unavailable,
}

/// [`shared_sink`] without the wait: the output is opened on a thread of its own and every
/// call returns at once.
///
/// Opening a cpal output can hang: on 2026-12-01 a stuck `PipeWire` graph left the open
/// blocked for minutes. The subscriber media loop opened it inline before taking its first
/// event, so a hung speaker meant no remote audio, no remote video and a full event queue,
/// and the call looked like it had failed to join. Callers that handle media ask this
/// instead and play nothing until it is [`SharedSink::Ready`].
///
/// This is a request for playback, to be made when a call or a track starts: if the
/// output is unavailable it starts another attempt to open it and answers
/// [`SharedSink::Opening`]. To find out how that attempt went, ask
/// [`shared_sink_progress`], which starts nothing -- asking this in a loop would reopen a
/// missing device as fast as it fails.
#[must_use]
pub fn shared_sink_without_waiting() -> SharedSink {
    shared_output().sink_without_waiting()
}

/// Where the shared output is now, without asking for it to be opened.
///
/// For a caller that got [`SharedSink::Opening`] from [`shared_sink_without_waiting`] and
/// is waiting to hear how it ended.
#[must_use]
pub fn shared_sink_progress() -> SharedSink {
    shared_output().progress()
}

fn shared_output() -> &'static SharedOutput {
    static SHARED: std::sync::OnceLock<SharedOutput> = std::sync::OnceLock::new();
    SHARED.get_or_init(|| SharedOutput::new(DefaultDeviceOpener, MIN_UPTIME_TO_REBUILD))
}

/// Opens an output stream. A trait so that a test can stand in for the device.
trait OutputOpener: Send + 'static {
    /// Open the output and start it playing.
    ///
    /// `on_lost` is to be called once the stream can no longer play (its device went away,
    /// the audio server restarted). Any thread may call it, any number of times.
    fn open(&mut self, on_lost: LostCallback) -> Result<Box<dyn OpenOutput>, PlaybackError>;
}

type LostCallback = Box<dyn Fn() + Send + Sync + 'static>;

/// An output that is open. Dropping it closes it.
trait OpenOutput {
    fn stream_sink(&self) -> StreamSink;
}

/// The real opener: the default output device, through cpal.
struct DefaultDeviceOpener;

impl OutputOpener for DefaultDeviceOpener {
    fn open(&mut self, on_lost: LostCallback) -> Result<Box<dyn OpenOutput>, PlaybackError> {
        let player = AudioPlayer::start_reporting_loss(on_lost)?;
        Ok(Box::new(player))
    }
}

impl OpenOutput for AudioPlayer {
    fn stream_sink(&self) -> StreamSink {
        self.stream_sink()
    }
}

/// A stream lost sooner than this after it opened is not rebuilt on the spot: an output
/// that opens and fails at once would otherwise be reopened in a tight loop. It is opened
/// again when playback is next asked for.
const MIN_UPTIME_TO_REBUILD: Duration = Duration::from_secs(5);

/// One output stream that can be opened again: after a failed open, when the sink is next
/// asked for; after the stream is lost, at once.
///
/// The stream belongs to one thread, which sleeps on a channel until it is told to open
/// (by a request for the sink) or that the stream was lost (by the stream's own error
/// callback). Nothing here runs on a timer.
struct SharedOutput {
    state: Arc<SharedState>,
    commands: mpsc::Sender<Command>,
}

/// What every handle to the shared output looks at.
struct SharedState {
    phase: Mutex<Phase>,
    changed: Condvar,
}

#[derive(Clone)]
enum Phase {
    /// Nobody asked for the output yet.
    Unopened,
    Opening,
    Open(StreamSink),
    /// The last attempt failed, or the stream was lost and not rebuilt.
    Unavailable,
}

enum Command {
    Open,
    /// The stream of this generation reported that it cannot play any more.
    Lost(u64),
}

impl SharedState {
    fn phase(&self) -> MutexGuard<'_, Phase> {
        // A panic while holding this lock leaves a `Phase` that is still a whole value.
        self.phase.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set(&self, phase: Phase) {
        *self.phase() = phase;
        self.changed.notify_all();
    }

    fn open_stream(&self) -> Option<StreamSink> {
        match &*self.phase() {
            Phase::Open(stream) => Some(stream.clone()),
            Phase::Unopened | Phase::Opening | Phase::Unavailable => None,
        }
    }
}

impl SharedOutput {
    fn new(opener: impl OutputOpener, min_uptime_to_rebuild: Duration) -> Self {
        let state = Arc::new(SharedState {
            phase: Mutex::new(Phase::Unopened),
            changed: Condvar::new(),
        });
        let (commands, inbox) = mpsc::channel();
        let owner_state = Arc::clone(&state);
        let lost = commands.clone();
        // If the thread cannot be started `inbox` is dropped with the closure, the first
        // request finds the channel closed, and the output reads as unavailable.
        let spawned = std::thread::Builder::new()
            .name("audio-output".to_owned())
            .spawn(move || {
                // Made here, on the thread that keeps it: an open stream is not `Send`.
                let owner = OutputOwner {
                    state: owner_state,
                    opener,
                    lost,
                    min_uptime_to_rebuild,
                    generation: 0,
                    open: None,
                };
                owner.run(&inbox);
            });
        if let Err(error) = spawned {
            tracing::error!(%error, "could not start the audio output thread");
        }
        Self { state, commands }
    }

    /// Ask for the output to be opened unless it is open or opening, and say where it is.
    fn request(&self) -> MutexGuard<'_, Phase> {
        let mut phase = self.state.phase();
        if matches!(*phase, Phase::Unopened | Phase::Unavailable) {
            *phase = if self.commands.send(Command::Open).is_ok() {
                Phase::Opening
            } else {
                Phase::Unavailable
            };
        }
        phase
    }

    fn handle(&self) -> AudioSink {
        AudioSink {
            route: Route::Shared(Arc::clone(&self.state)),
        }
    }

    fn answer(&self, phase: &Phase) -> SharedSink {
        match phase {
            Phase::Open(_) => SharedSink::Ready(self.handle()),
            Phase::Opening | Phase::Unopened => SharedSink::Opening,
            Phase::Unavailable => SharedSink::Unavailable,
        }
    }

    fn sink_without_waiting(&self) -> SharedSink {
        self.answer(&self.request())
    }

    fn progress(&self) -> SharedSink {
        self.answer(&self.state.phase())
    }

    fn sink(&self) -> Option<AudioSink> {
        let phase = self
            .state
            .changed
            .wait_while(self.request(), |phase| matches!(*phase, Phase::Opening))
            .unwrap_or_else(PoisonError::into_inner);
        matches!(*phase, Phase::Open(_)).then(|| self.handle())
    }

    /// Make `stream` the output for good, if nobody asked for the output yet.
    fn install(&self, stream: StreamSink) -> bool {
        let mut phase = self.state.phase();
        let untouched = matches!(*phase, Phase::Unopened);
        if untouched {
            *phase = Phase::Open(stream);
        }
        untouched
    }
}

/// The thread that owns the stream. See [`SharedOutput`].
struct OutputOwner<O> {
    state: Arc<SharedState>,
    opener: O,
    /// Handed to each stream so that it can report its own loss. Holding it keeps the
    /// inbox open, so this thread lives as long as the process, like the output it owns.
    lost: mpsc::Sender<Command>,
    min_uptime_to_rebuild: Duration,
    generation: u64,
    open: Option<(Instant, Box<dyn OpenOutput>)>,
}

impl<O: OutputOpener> OutputOwner<O> {
    fn run(mut self, inbox: &mpsc::Receiver<Command>) {
        while let Ok(command) = inbox.recv() {
            match command {
                Command::Open => self.open(),
                Command::Lost(generation) => self.stream_lost(generation),
            }
        }
    }

    fn open(&mut self) {
        // Close what is open first: two streams on one device glitch each other.
        self.open = None;
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        let lost = self.lost.clone();
        let on_lost = Box::new(move || {
            // The receiver is this thread's inbox; if it is gone, so is the output.
            let _gone = lost.send(Command::Lost(generation));
        });
        match self.opener.open(on_lost) {
            Ok(output) => {
                self.state.set(Phase::Open(output.stream_sink()));
                self.open = Some((Instant::now(), output));
            }
            Err(error) => {
                tracing::error!(
                    %error,
                    "could not open the audio output; it is tried again when playback is \
                     next asked for"
                );
                self.state.set(Phase::Unavailable);
            }
        }
    }

    fn stream_lost(&mut self, generation: u64) {
        // A stream that was already replaced may go on reporting; that is not news.
        if generation != self.generation {
            return;
        }
        let Some((opened_at, _)) = &self.open else {
            return;
        };
        let uptime = opened_at.elapsed();
        if uptime < self.min_uptime_to_rebuild {
            tracing::warn!(
                uptime_ms = u64::try_from(uptime.as_millis()).unwrap_or(u64::MAX),
                "the audio output stream was lost straight after it opened; it is opened \
                 again when playback is next asked for"
            );
            self.state.set(Phase::Unavailable);
            self.open = None;
            return;
        }
        tracing::warn!(
            uptime_s = uptime.as_secs(),
            "the audio output stream was lost; rebuilding it"
        );
        // Until the new stream is open there is nowhere to play a frame.
        self.state.set(Phase::Opening);
        self.open();
    }
}

/// Frames the null output has swallowed, process-wide. Lets a test see that audio arrived
/// without any device being opened.
static NULL_OUTPUT_FRAMES: AtomicU64 = AtomicU64::new(0);

/// How many frames the null output (see [`install_null_shared_sink`]) has received.
#[must_use]
pub fn null_output_frames() -> u64 {
    NULL_OUTPUT_FRAMES.load(Ordering::Relaxed)
}

/// Set once [`install_null_shared_sink`] has taken effect.
static NULL_OUTPUT_INSTALLED: AtomicBool = AtomicBool::new(false);

/// Whether [`shared_sink`] is the null sink, so nothing this process plays can reach a
/// speaker. A test that receives real audio checks this before it connects.
#[must_use]
pub fn shared_sink_is_null() -> bool {
    NULL_OUTPUT_INSTALLED.load(Ordering::Acquire)
}

/// Make [`shared_sink`] a sink that discards what it is given, so no output device is ever
/// opened. For tests that must not reach a speaker.
///
/// Returns `false`, and changes nothing, if `shared_sink` already started (or was already
/// replaced): the first caller in the process decides.
#[must_use]
pub fn install_null_shared_sink() -> bool {
    /// Opus's native format, as the real sink would be asked to resample from.
    const NULL_RATE: u32 = 48_000;
    const NULL_CHANNELS: u16 = 2;
    /// Deep enough that the drain thread never makes a sender count a drop.
    const NULL_QUEUE: usize = 256;

    let (tx, rx) = mpsc::sync_channel::<PlayoutMessage>(NULL_QUEUE);
    let drained = std::thread::Builder::new()
        .name("audio-null-output".to_owned())
        .spawn(move || {
            while rx.recv().is_ok() {
                NULL_OUTPUT_FRAMES.fetch_add(1, Ordering::Relaxed);
            }
        });
    if let Err(error) = drained {
        tracing::error!(%error, "could not start the null audio output");
        return false;
    }
    let sink = StreamSink {
        sender: tx,
        sample_rate: NULL_RATE,
        channels: NULL_CHANNELS,
        player_id: 0,
        dropped_frames: Arc::new(AtomicU64::new(0)),
    };
    let installed = shared_output().install(sink);
    if installed {
        NULL_OUTPUT_INSTALLED.store(true, Ordering::Release);
        tracing::warn!("audio output is a null sink: nothing will be played");
    }
    installed
}

impl AudioPlayer {
    /// Start an audio output stream on the default device.
    ///
    /// # Errors
    ///
    /// Returns [`PlaybackError`] if no output device is available, the device
    /// config cannot be read, or the audio stream cannot be built/started.
    pub fn start() -> Result<Self, PlaybackError> {
        Self::start_reporting_loss(Box::new(|| {}))
    }

    /// [`Self::start`], calling `on_lost` once if the stream reports an error it cannot
    /// play through. See [`stream_is_lost`].
    fn start_reporting_loss(on_lost: LostCallback) -> Result<Self, PlaybackError> {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or(PlaybackError::NoDevice)?;

        // `default_output_config()` is not a query of the device's actual running rate --
        // cpal's own `cmp_default_heuristics` (used to synthesize a "default" when the
        // backend doesn't report one) explicitly biases toward 44100Hz ("CD quality") over
        // any other supported rate. On Linux, "default" almost always routes through
        // PipeWire's ALSA compatibility shim, which runs its whole graph at one fixed rate
        // (commonly 48000Hz) regardless of what an individual ALSA client asks for --
        // ALSA's `set_rate(..., ValueOr::Nearest)` lets it silently substitute a different
        // rate than requested, and cpal never reads the negotiated rate back afterward. If
        // the graph is actually running at 48000Hz while every layer above (our own
        // resampler, cpal's `StreamConfig`) believes it's 44100Hz, that's a ~9% sample-rate
        // mismatch -- audibly indistinguishable from harsh digital noise. Explicitly
        // preferring 48000Hz (Opus's native output rate, so this also removes our own
        // resample step in the common case) when the device advertises it as supported
        // sidesteps cpal's 44100 bias instead of trusting it blindly.
        let config = device
            .supported_output_configs()
            .ok()
            .and_then(|configs| {
                crate::stream_config::pick_preferred_config(
                    configs,
                    crate::stream_config::PREFERRED_RATE,
                )
            })
            .map_or_else(|| device.default_output_config(), Ok)
            .map_err(|e| PlaybackError::Config(e.to_string()))?;

        let sample_rate = config.sample_rate();
        let channels = config.channels();
        let device_name = crate::device_enumeration::device_label(&device)
            .unwrap_or_else(|| "unknown".to_string());

        // Bounded channel to avoid unbounded buffering
        let (tx, rx) = mpsc::sync_channel::<PlayoutMessage>(32);

        let stream = build_output_stream(&device, &config.into(), rx, on_lost)?;
        stream
            .play()
            .map_err(|e| PlaybackError::Stream(e.to_string()))?;

        let id = NEXT_PLAYER_ID.fetch_add(1, Ordering::Relaxed);
        let active_now = ACTIVE_PLAYER_COUNT
            .fetch_add(1, Ordering::Relaxed)
            .saturating_add(1);
        tracing::info!(
            player_id = id,
            device = %device_name,
            sample_rate,
            channels,
            active_player_count = active_now,
            "AudioPlayer output stream opened"
        );
        if active_now > 1 {
            tracing::warn!(
                player_id = id,
                active_player_count = active_now,
                "More than one AudioPlayer output stream open concurrently -- \
                 independent streams writing to the same physical output device can \
                 glitch/distort audio regardless of whether each stream's decoded \
                 content is correct"
            );
        }

        Ok(Self {
            _stream: stream,
            sender: tx,
            sample_rate,
            channels,
            id,
            dropped_frames: Arc::new(AtomicU64::new(0)),
        })
    }

    /// Get a cheap, cloneable, `Send + Sync` handle for submitting frames to this
    /// player's output stream from any thread. See [`AudioSink`].
    #[must_use]
    pub fn sink(&self) -> AudioSink {
        AudioSink {
            route: Route::Stream(self.stream_sink()),
        }
    }

    fn stream_sink(&self) -> StreamSink {
        StreamSink {
            sender: self.sender.clone(),
            sample_rate: self.sample_rate,
            channels: self.channels,
            player_id: self.id,
            dropped_frames: self.dropped_frames.clone(),
        }
    }

    /// Submit an audio frame for playback. Non-blocking; drops if buffer is full.
    ///
    /// The frame is resampled/remixed to match the output device's actual negotiated
    /// sample rate and channel count first -- devices are not guaranteed to run at the
    /// decoder's fixed 48kHz/stereo output (e.g. many audio interfaces default to
    /// 44100Hz), and writing samples at the wrong rate straight into the output buffer
    /// produces audible noise rather than a clean error.
    pub fn play(&self, track_id: &str, frame: AudioFrame) {
        self.sink().play(track_id, frame);
    }

    #[must_use]
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    #[must_use]
    pub const fn channels(&self) -> u16 {
        self.channels
    }
}

impl Drop for AudioPlayer {
    fn drop(&mut self) {
        let active_now = ACTIVE_PLAYER_COUNT
            .fetch_sub(1, Ordering::Relaxed)
            .saturating_sub(1);
        tracing::info!(
            player_id = self.id,
            active_player_count = active_now,
            total_dropped_frames = self.dropped_frames.load(Ordering::Relaxed),
            "AudioPlayer output stream closed"
        );
    }
}

/// Remix `data` (interleaved, `from_channels`-wide, at `from_rate`) to `to_channels` at
/// `to_rate`, returning interleaved f32 samples ready to write straight into an output buffer
/// of that format.
fn remix_and_resample(
    data: &[f32],
    from_channels: u16,
    from_rate: u32,
    to_channels: u16,
    to_rate: u32,
) -> Vec<f32> {
    let remixed = remix_channels(data, from_channels, to_channels);
    if from_rate == to_rate {
        return remixed;
    }
    resample_interleaved(&remixed, to_channels, from_rate, to_rate)
}

/// Remix interleaved `data` from `from_channels` to `to_channels`.
///
/// Only mono<->stereo conversions are meaningfully handled (stereo is downmixed by averaging
/// L+R, mono is upmixed by duplicating to both channels); any other combination falls back to
/// per-frame truncation/repetition of the first channel, since decoded audio in this codebase
/// is always mono or stereo in practice.
fn remix_channels(data: &[f32], from_channels: u16, to_channels: u16) -> Vec<f32> {
    if from_channels == to_channels {
        return data.to_vec();
    }
    let from_channels = usize::from(from_channels).max(1);
    let to_channels = usize::from(to_channels).max(1);
    let frame_count = data.len().checked_div(from_channels).unwrap_or(0);
    let mut out = Vec::with_capacity(frame_count.saturating_mul(to_channels));

    for frame in data.chunks(from_channels) {
        #[allow(clippy::cast_precision_loss, clippy::as_conversions)]
        let frame_len = frame.len().max(1) as f32;
        let mono = frame.iter().copied().sum::<f32>() / frame_len;
        let first = frame.first().copied().unwrap_or(0.0);
        for ch in 0..to_channels {
            out.push(if from_channels == 1 || to_channels == 1 {
                mono
            } else if ch < from_channels {
                frame.get(ch).copied().unwrap_or(first)
            } else {
                first
            });
        }
    }
    out
}

/// Linearly resample interleaved `data` (`channels`-wide) from `from_rate` to `to_rate`.
pub fn resample_interleaved(data: &[f32], channels: u16, from_rate: u32, to_rate: u32) -> Vec<f32> {
    if channels == 0 {
        tracing::warn!(
            requested_channels = 0,
            "clamping anomalous zero-channel resample request"
        );
    }
    let channels = usize::from(channels).max(1);
    let in_frames = data.len().checked_div(channels).unwrap_or(0);
    if in_frames == 0 || from_rate == 0 {
        return Vec::new();
    }
    let ratio = f64::from(to_rate) / f64::from(from_rate);
    // Truncating f64 -> usize is intentional here: out_frames/src_index are sample-buffer
    // offsets derived from a rate ratio applied to an in-memory buffer length, both always
    // far below usize/f64 precision limits for real-time audio frame sizes.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        clippy::as_conversions
    )]
    let out_frames = (in_frames as f64 * ratio).round().max(0.0) as usize;
    let mut out = Vec::with_capacity(out_frames.saturating_mul(channels));

    for out_i in 0..out_frames {
        #[allow(clippy::cast_precision_loss, clippy::as_conversions)]
        let src_pos = out_i as f64 / ratio;
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            clippy::as_conversions
        )]
        let src_index = src_pos.floor() as usize;
        #[allow(clippy::cast_possible_truncation, clippy::as_conversions)]
        let frac = (src_pos - src_pos.floor()) as f32;
        let next_index = src_index.saturating_add(1).min(in_frames.saturating_sub(1));

        for ch in 0..channels {
            let a = data
                .get(src_index.saturating_mul(channels).saturating_add(ch))
                .copied()
                .unwrap_or(0.0);
            let b = data
                .get(next_index.saturating_mul(channels).saturating_add(ch))
                .copied()
                .unwrap_or(a);
            out.push((b - a).mul_add(frac, a));
        }
    }
    out
}

/// One remote track's buffered audio, and whether it is currently playing out.
///
/// The flag is the jitter buffer: a track that has not yet accumulated
/// [`JitterConfig::prefill_samples`] contributes silence and keeps what it has, rather
/// than playing a partial buffer and immediately starving. Without it, every packet that
/// arrives even slightly late tears a hole in the output, which is heard as the
/// crunchy, low-bitrate quality of a stream that is in fact being delivered intact.
#[derive(Default)]
pub struct TrackBuffer {
    samples: std::collections::VecDeque<f32>,
    playing: bool,
    /// Counted once each time a playing track needs a sample and has none.
    underruns: Option<EventCounter>,
}

impl TrackBuffer {
    /// Buffer newly-decoded samples, discarding the oldest if the track has run away.
    ///
    /// An over-full buffer is latency, not safety margin: a listener hears every buffered
    /// sample before they hear the speaker's next word. Trimming from the front keeps the
    /// delay bounded at the cost of one audible skip, which is the better trade against
    /// a conversation that drifts permanently behind.
    pub fn push(&mut self, samples: impl IntoIterator<Item = f32>, config: &JitterConfig) {
        self.samples.extend(samples);
        if self.samples.len() > config.max_samples {
            let excess = self.samples.len().saturating_sub(config.max_samples);
            drop(self.samples.drain(..excess));
        }
    }

    /// Count this track's underruns into `counter`, unless it already reports to one.
    pub fn observe_underruns(&mut self, counter: EventCounter) {
        self.underruns.get_or_insert(counter);
    }

    /// Whether this track should contribute audio to the next callback.
    fn ready(&mut self, config: &JitterConfig) -> bool {
        if !self.playing && self.samples.len() >= config.prefill_samples {
            self.playing = true;
        }
        self.playing
    }

    /// Number of buffered samples, for tests and stats.
    #[must_use]
    pub fn len(&self) -> usize {
        self.samples.len()
    }

    /// Whether the track holds no audio at all.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }
}

/// Per-track sample buffers awaiting playback, keyed by track id.
///
/// One entry per remote track. Samples within an entry are strictly sequential in time;
/// separate entries are concurrent with each other.
pub type TrackQueues = std::collections::HashMap<String, TrackBuffer>;

/// How much audio to hold back before playing a track, and how much to hold at most.
///
/// Both are in interleaved samples, so they depend on the output stream's rate and
/// channel count -- 60ms is 5760 samples at 48kHz stereo and 2646 at 44.1kHz mono, and
/// getting that conversion wrong is the difference between a jitter buffer and a
/// quarter-second of latency.
#[derive(Clone, Copy)]
pub struct JitterConfig {
    prefill_samples: usize,
    max_samples: usize,
}

/// Audio held back before a track starts playing.
///
/// Covers ordinary network and scheduling jitter (a 20ms frame arriving up to two frames
/// late) without being long enough to be perceived as delay in conversation.
const PREFILL: std::time::Duration = std::time::Duration::from_millis(60);

/// The most audio a track may hold before the oldest is discarded.
const MAX_BUFFER: std::time::Duration = std::time::Duration::from_millis(240);

impl JitterConfig {
    /// Buffer depths for an output stream running at `sample_rate` with `channels`.
    #[must_use]
    pub fn for_stream(sample_rate: u32, channels: u16) -> Self {
        let per_second = u64::from(sample_rate).saturating_mul(u64::from(channels.max(1)));
        let samples_for = |d: std::time::Duration| -> usize {
            usize::try_from(
                per_second
                    .saturating_mul(u64::from(d.subsec_millis()))
                    .checked_div(1000)
                    .unwrap_or(0),
            )
            .unwrap_or(usize::MAX)
        };
        Self {
            prefill_samples: samples_for(PREFILL),
            max_samples: samples_for(MAX_BUFFER),
        }
    }

    /// Play everything the instant it arrives.
    ///
    /// For tests that are about mixing arithmetic rather than buffering, and for nothing
    /// else: on a real stream this is what produces the underruns the jitter buffer exists
    /// to prevent.
    #[must_use]
    pub const fn none() -> Self {
        Self {
            prefill_samples: 0,
            max_samples: usize::MAX,
        }
    }
}

/// Mix one callback's worth of audio: sequentially *within* each track, additively
/// *across* tracks.
///
/// The distinction is the whole point, and getting it wrong is a real, confirmed
/// "digital screeching" bug in both directions:
///
/// - Treating concurrent tracks as sequential time-division-multiplexes two speakers into
///   alternating ~20ms chunks of each waveform.
/// - Treating sequential frames as concurrent (the bug this version fixes) sums a track's
///   own consecutive 20ms chunks on top of each other at the same instant. Because every
///   superimposed frame also advances by a full callback's worth of samples, the queue
///   then drains at N times the rate it fills, so audio plays at N-times speed with N
///   different points of the same waveform overlaid, followed by starvation and silence.
///   That is what a single-queue mixer with no track identity does to ordinary jitter --
///   and jitter guarantees more than one frame is queued regularly, since the decode
///   thread produces a 20ms frame every 20ms while the output callback consumes ~25ms at
///   a time.
///
/// A track that runs dry contributes silence for the remainder of the buffer rather than
/// stalling the others. Fully-drained tracks are dropped so idle/departed participants
/// don't accumulate.
pub fn mix_tracks_into(output: &mut [f32], tracks: &mut TrackQueues, config: &JitterConfig) {
    for sample in output.iter_mut() {
        *sample = 0.0;
    }

    for track in tracks.values_mut() {
        if !track.ready(config) {
            continue;
        }
        for sample in output.iter_mut() {
            let Some(value) = track.samples.pop_front() else {
                // Running dry mid-callback means the buffer was too shallow for the
                // jitter actually present. Re-arming the prefill costs one gap now
                // instead of one per callback for as long as the condition lasts.
                track.playing = false;
                if let Some(counter) = &track.underruns {
                    counter.record();
                }
                break;
            };
            *sample += value;
        }
    }

    for sample in output.iter_mut() {
        *sample = sample.clamp(-1.0, 1.0);
    }

    // Fully-drained tracks are dropped so departed participants don't accumulate. A
    // track that returns later re-prefills, which is the same thing that happens to a
    // track that starves without being dropped.
    tracks.retain(|_, track| !track.samples.is_empty());
}

/// Whether a stream that reported `kind` has stopped for good and must be rebuilt.
///
/// cpal reports everything through one callback, including things a stream plays through:
/// an underrun, a refused real-time promotion, a default-device change it followed by
/// itself. Rebuilding on those would tear down a stream that works. An error cpal could
/// not classify is left alone too: it is logged, and the next call asks again anyway.
const fn stream_is_lost(kind: cpal::ErrorKind) -> bool {
    matches!(
        kind,
        cpal::ErrorKind::DeviceNotAvailable
            | cpal::ErrorKind::StreamInvalidated
            | cpal::ErrorKind::HostUnavailable
    )
}

fn build_output_stream(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    rx: mpsc::Receiver<PlayoutMessage>,
    on_lost: LostCallback,
) -> Result<Stream, PlaybackError> {
    // A lost stream is reported once, however many errors it goes on to raise.
    let reported = AtomicBool::new(false);
    let err_fn = move |err: cpal::Error| {
        let lost = stream_is_lost(err.kind());
        tracing::error!(kind = ?err.kind(), lost, "Audio playback error: {err}");
        if lost && !reported.swap(true, Ordering::Relaxed) {
            on_lost();
        }
    };

    // Buffered samples per remote track. Keyed by track so the mixer can tell a track's
    // own consecutive frames (which must play one after another) apart from different
    // tracks' frames (which must be summed) -- see `mix_tracks_into`.
    let mut tracks: TrackQueues = TrackQueues::new();
    let jitter = JitterConfig::for_stream(config.sample_rate, config.channels);

    let stream = device
        .build_output_stream(
            *config,
            move |output: &mut [f32], _info: &cpal::OutputCallbackInfo| {
                // Append everything that arrived since the last callback to its own
                // track's queue, preserving arrival order within each track.
                while let Ok((track_id, frame, underruns)) = rx.try_recv() {
                    let track = tracks.entry(track_id).or_default();
                    if let Some(counter) = underruns {
                        track.observe_underruns(counter);
                    }
                    track.push(frame.data, &jitter);
                }
                mix_tracks_into(output, &mut tracks, &jitter);
            },
            err_fn,
            None,
        )
        .map_err(|e| PlaybackError::Stream(e.to_string()))?;

    Ok(stream)
}

#[cfg(test)]
mod resample_tests {
    use super::*;

    #[test]
    fn same_rate_same_channels_is_passthrough() {
        let data = vec![0.1, 0.2, 0.3, 0.4];
        let out = remix_and_resample(&data, 2, 48000, 2, 48000);
        assert_eq!(out, data);
    }

    #[test]
    fn resample_48k_to_44_1k_shrinks_frame_count() {
        // 480 stereo frames (10ms @ 48kHz) should downsample to roughly 441 frames @ 44.1kHz.
        let data = vec![0.5f32; 480 * 2];
        let out = remix_and_resample(&data, 2, 48000, 2, 44100);
        let out_frames = out.len() / 2;
        assert!(
            (430..=450).contains(&out_frames),
            "expected ~441 output frames, got {out_frames}"
        );
    }

    #[test]
    fn resample_preserves_constant_signal_amplitude() {
        // A constant-value signal resampled should still be (approximately) that same
        // constant -- this catches gross bugs like reading garbage/misaligned samples.
        let data = vec![0.75f32; 480 * 2];
        let out = remix_and_resample(&data, 2, 48000, 2, 44100);
        assert!(out.iter().all(|&s| (s - 0.75).abs() < 1e-4));
    }

    #[test]
    fn stereo_to_mono_averages_channels() {
        let data = vec![1.0, -1.0, 0.5, 0.5];
        let out = remix_and_resample(&data, 2, 48000, 1, 48000);
        assert_eq!(out, vec![0.0, 0.5]);
    }

    #[test]
    fn mono_to_stereo_duplicates_channel() {
        let data = vec![0.3, 0.6];
        let out = remix_and_resample(&data, 1, 48000, 2, 48000);
        assert_eq!(out, vec![0.3, 0.3, 0.6, 0.6]);
    }

    /// Regression test: a misbehaving capture device reporting `channels = 0` must not
    /// panic (the `channels.max(1)` guard holds), and the anomaly must be visible in
    /// structured logs rather than silently masked forever by the guard.
    #[test]
    #[allow(clippy::expect_used)]
    fn zero_channels_is_clamped_without_panic_and_logged() {
        let capture = elementium_observability_test::LogCapture::new();
        let samples = [0.1_f32, 0.2, 0.3, 0.4];

        let output = capture.run(|| resample_interleaved(&samples, 0, 44100, 48000));

        assert!(!output.is_empty());

        let event = capture
            .find_event("clamping anomalous zero-channel resample request")
            .expect("a structured warning should have been emitted for the zero-channels input");
        assert_eq!(event.field("requested_channels"), Some("0"));
    }

    #[test]
    fn nonzero_channels_does_not_log_the_clamp_warning() {
        let capture = elementium_observability_test::LogCapture::new();
        let samples = [0.1_f32, 0.2, 0.3, 0.4];

        capture.run(|| resample_interleaved(&samples, 2, 44100, 48000));

        assert!(
            capture
                .find_event("clamping anomalous zero-channel resample request")
                .is_none()
        );
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod pick_preferred_config_tests {

    fn range(
        channels: u16,
        min: u32,
        max: u32,
        format: cpal::SampleFormat,
    ) -> cpal::SupportedStreamConfigRange {
        cpal::SupportedStreamConfigRange::new(
            channels,
            min,
            max,
            cpal::SupportedBufferSize::Range { min: 0, max: 0 },
            format,
        )
    }

    /// The actual real-world bug this pins: `default_output_config()` biases toward
    /// 44100Hz even when a device also advertises 48000Hz (Opus's native rate, and
    /// commonly the real rate a PipeWire-backed "default" device is running its graph
    /// at). When both are available, explicit 48000 selection must win over whatever
    /// cpal's own default heuristic would have picked.
    #[test]
    fn prefers_exact_48000_over_44100_when_both_available() {
        let configs = vec![
            range(2, 44_100, 44_100, cpal::SampleFormat::F32),
            range(2, 48_000, 48_000, cpal::SampleFormat::F32),
        ];
        let picked = crate::stream_config::pick_preferred_config(configs.into_iter(), 48_000)
            .expect("48000 should be selectable");
        assert_eq!(picked.sample_rate(), 48_000);
    }

    /// A single range that merely spans 48000 (rather than being pinned to it exactly)
    /// must also be usable -- ALSA/PipeWire commonly advertise a min/max range, not a
    /// discrete list of exact rates.
    #[test]
    fn selects_from_a_range_that_covers_the_preferred_rate() {
        let configs = vec![range(2, 8_000, 96_000, cpal::SampleFormat::F32)];
        let picked = crate::stream_config::pick_preferred_config(configs.into_iter(), 48_000)
            .expect("range covering 48000 should be selectable");
        assert_eq!(picked.sample_rate(), 48_000);
    }

    /// Device genuinely cannot do 48000 at all -- caller must fall back to the device's
    /// own default rather than picking something arbitrary or panicking.
    #[test]
    fn returns_none_when_device_cannot_do_the_preferred_rate() {
        let configs = vec![range(2, 22_050, 22_050, cpal::SampleFormat::F32)];
        assert!(crate::stream_config::pick_preferred_config(configs.into_iter(), 48_000).is_none());
    }

    /// Among multiple configs that all support 48000, stereo must be preferred over
    /// mono, matching how the rest of this pipeline (decoder, mixer) already assumes
    /// stereo.
    #[test]
    fn prefers_stereo_over_mono_at_the_same_rate() {
        let configs = vec![
            range(1, 48_000, 48_000, cpal::SampleFormat::F32),
            range(2, 48_000, 48_000, cpal::SampleFormat::F32),
        ];
        let picked = crate::stream_config::pick_preferred_config(configs.into_iter(), 48_000)
            .expect("48000 should be selectable");
        assert_eq!(picked.channels(), 2);
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp, clippy::similar_names)]
mod mix_tracks_tests {
    use super::*;

    fn queues(entries: &[(&str, &[f32])]) -> TrackQueues {
        entries
            .iter()
            .map(|(id, samples)| {
                let mut buffer = TrackBuffer::default();
                buffer.push(samples.iter().copied(), &JitterConfig::none());
                ((*id).to_string(), buffer)
            })
            .collect()
    }

    /// Mix with no buffering, for the tests that are about mixing arithmetic.
    fn mix(output: &mut [f32], tracks: &mut TrackQueues) {
        mix_tracks_into(output, tracks, &JitterConfig::none());
    }

    /// A single track plays through unchanged (mixing is a no-op with one source).
    #[test]
    fn single_track_passes_through() {
        let mut tracks = queues(&[("a", &[0.1, 0.2, 0.3, 0.4])]);
        let mut output = [0.0f32; 4];
        mix(&mut output, &mut tracks);
        assert_eq!(output, [0.1, 0.2, 0.3, 0.4]);
    }

    /// THE regression test for the confirmed "digital screeching" root cause.
    ///
    /// One track's consecutive frames must play one after another, never summed on top of
    /// each other. The previous mixer kept a single queue with no track identity, so any
    /// time jitter left two frames of the same track queued (routine: a 20ms frame is
    /// produced every 20ms while the output callback consumes ~25ms at a time) it
    /// superimposed them *and* advanced both by a full buffer -- draining the queue at
    /// double rate, so the track played at 2x speed with two different points of its own
    /// waveform overlaid, then starved into silence.
    #[test]
    fn one_tracks_consecutive_frames_play_sequentially_not_superimposed() {
        let mut tracks = TrackQueues::new();
        // Two consecutive frames of the SAME track, both queued before the callback runs.
        tracks
            .entry("track-a".to_string())
            .or_default()
            .push([0.1, 0.1, 0.5, 0.5], &JitterConfig::none());

        // Callback only has room for the first frame's worth.
        let mut first = [0.0f32; 2];
        mix(&mut first, &mut tracks);
        assert_eq!(
            first,
            [0.1, 0.1],
            "first callback must play only the first frame, not the sum of both"
        );

        // The second frame must still be queued, and play next -- unconsumed and intact.
        let mut second = [0.0f32; 2];
        mix(&mut second, &mut tracks);
        assert_eq!(
            second,
            [0.5, 0.5],
            "second frame must survive to play next, at its own amplitude"
        );
    }

    /// The complementary case: genuinely concurrent tracks must be summed, not alternated.
    #[test]
    fn two_concurrent_tracks_are_summed() {
        let track_a = [0.1, -0.2, 0.3, -0.1];
        let track_b = [0.05, 0.05, -0.1, 0.2];
        let mut tracks = queues(&[("a", &track_a), ("b", &track_b)]);
        let mut output = [0.0f32; 4];
        mix(&mut output, &mut tracks);

        for (i, (got, (a, b))) in output.iter().zip(track_a.iter().zip(&track_b)).enumerate() {
            assert!(
                (got - (a + b)).abs() < 1e-6,
                "sample {i}: got {got}, want {}",
                a + b
            );
        }
    }

    /// Overlapping loud tracks clamp instead of wrapping into distortion.
    #[test]
    fn summed_output_clamps_to_valid_range() {
        let mut tracks = queues(&[("a", &[0.9, -0.9]), ("b", &[0.8, -0.8])]);
        let mut output = [0.0f32; 2];
        mix(&mut output, &mut tracks);
        assert_eq!(output, [1.0, -1.0]);
    }

    /// A track with more buffered than one callback consumes resumes where it left off.
    #[test]
    fn partially_consumed_track_resumes_across_callbacks() {
        let mut tracks = queues(&[("a", &[0.1, 0.2, 0.3, 0.4])]);
        let mut first = [0.0f32; 2];
        mix(&mut first, &mut tracks);
        assert_eq!(first, [0.1, 0.2]);
        assert_eq!(tracks.len(), 1, "track still has samples, must stay queued");

        let mut second = [0.0f32; 2];
        mix(&mut second, &mut tracks);
        assert_eq!(second, [0.3, 0.4]);
        assert!(tracks.is_empty(), "drained track must be dropped");
    }

    /// A track that runs dry mid-buffer contributes silence for the rest rather than
    /// stalling or repeating -- and must not hold back tracks that still have audio.
    #[test]
    fn underrunning_track_yields_silence_without_blocking_others() {
        let mut tracks = queues(&[("short", &[1.0]), ("long", &[0.0, 0.25])]);
        let mut output = [0.0f32; 2];
        mix(&mut output, &mut tracks);
        assert_eq!(output, [1.0, 0.25]);
    }

    /// Running dry mid-buffer is the one thing the mixer calls an underrun: a playing track
    /// that has to stop is counted, and one that merely finishes exactly is not.
    #[test]
    fn a_track_that_runs_dry_counts_one_underrun_per_starvation() {
        let counter = EventCounter::default();
        let mut tracks = queues(&[("short", &[1.0])]);
        tracks
            .entry("short".to_owned())
            .or_default()
            .observe_underruns(counter.clone());

        let mut output = [0.0f32; 2];
        mix(&mut output, &mut tracks);

        assert_eq!(counter.total(), 1, "needed 2 samples, had 1");
    }

    #[test]
    fn a_track_that_ends_exactly_on_the_buffer_edge_is_not_an_underrun() {
        let counter = EventCounter::default();
        let mut tracks = queues(&[("exact", &[0.5, 0.5])]);
        tracks
            .entry("exact".to_owned())
            .or_default()
            .observe_underruns(counter.clone());

        let mut output = [0.0f32; 2];
        mix(&mut output, &mut tracks);

        assert_eq!(counter.total(), 0);
    }

    /// A track still filling its jitter buffer is waiting, not starving.
    #[test]
    fn a_track_still_prefilling_is_not_an_underrun() {
        let counter = EventCounter::default();
        let cfg = JitterConfig::for_stream(48_000, 2);
        let mut tracks = TrackQueues::new();
        let track = tracks.entry("late".to_owned()).or_default();
        track.observe_underruns(counter.clone());
        track.push([0.1_f32; 4], &cfg);

        let mut output = [0.0f32; 4];
        mix_tracks_into(&mut output, &mut tracks, &cfg);

        assert_eq!(counter.total(), 0);
    }

    /// The first counter a track reports to is the one it keeps.
    #[test]
    fn a_track_keeps_the_counter_it_first_reported_to() {
        let first = EventCounter::default();
        let second = EventCounter::default();
        let mut tracks = queues(&[("t", &[1.0])]);
        let track = tracks.entry("t".to_owned()).or_default();
        track.observe_underruns(first.clone());
        track.observe_underruns(second.clone());

        let mut output = [0.0f32; 2];
        mix(&mut output, &mut tracks);

        assert_eq!((first.total(), second.total()), (1, 0));
    }

    /// No queued audio -> silence, not stale samples from the previous callback.
    #[test]
    fn no_tracks_yields_silence() {
        let mut tracks = TrackQueues::new();
        let mut output = [1.0f32, -1.0, 0.5];
        mix(&mut output, &mut tracks);
        assert_eq!(output, [0.0, 0.0, 0.0]);
    }

    /// End-to-end over the real codec: two participants' independently-encoded streams,
    /// decoded through their own decoders and mixed through the exact production path.
    #[test]
    #[allow(clippy::expect_used)]
    fn concurrent_opus_streams_decode_and_mix_without_screech() {
        use elementium_codec::{OpusDecoder, OpusEncoder};

        let sample_rate = 48_000u32;
        let channels = 2u16;
        let frame_samples = 960usize; // 20ms at 48kHz per channel

        let make_sine = |freq: f32| -> Vec<f32> {
            (0..frame_samples)
                .flat_map(|i| {
                    #[allow(clippy::cast_precision_loss, clippy::as_conversions)]
                    let t = i as f32 / sample_rate as f32;
                    let s = (t * freq * std::f32::consts::TAU).sin() * 0.3;
                    [s, s]
                })
                .collect()
        };

        let mut encoder_a = OpusEncoder::new(sample_rate, channels).expect("encoder a");
        let mut encoder_b = OpusEncoder::new(sample_rate, channels).expect("encoder b");
        let frame_a = AudioFrame {
            sample_rate,
            channels,
            data: make_sine(220.0),
            timestamp_us: 0,
        };
        let frame_b = AudioFrame {
            sample_rate,
            channels,
            data: make_sine(440.0),
            timestamp_us: 0,
        };
        let packet_a = encoder_a.encode(&frame_a).expect("encode a");
        let packet_b = encoder_b.encode(&frame_b).expect("encode b");

        // Separate decoders per track, exactly as the playback pipelines key them by mid.
        let mut decoder_a = OpusDecoder::new(sample_rate, channels).expect("decoder a");
        let mut decoder_b = OpusDecoder::new(sample_rate, channels).expect("decoder b");
        let decoded_a = decoder_a
            .decode(&packet_a, frame_samples)
            .expect("decode a");
        let decoded_b = decoder_b
            .decode(&packet_b, frame_samples)
            .expect("decode b");

        let mut tracks = queues(&[("a", &decoded_a.data), ("b", &decoded_b.data)]);
        let mut output = vec![0.0f32; decoded_a.data.len()];
        mix(&mut output, &mut tracks);

        // Neither participant may be dropped or overwritten by the other.
        assert_ne!(output, decoded_a.data);
        assert_ne!(output, decoded_b.data);

        // And the result must be their true sum (Opus is lossy, so allow tolerance).
        let max_diff = output
            .iter()
            .zip(decoded_a.data.iter().zip(&decoded_b.data))
            .map(|(mixed, (a, b))| (mixed - (a + b)).abs())
            .fold(0.0f32, f32::max);
        assert!(
            max_diff < 0.05,
            "mixed output diverged from sum by {max_diff}"
        );
    }
}

/// The shared output's lifecycle, against an opener that opens no device.
#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
mod shared_output_tests {
    use super::*;
    use std::collections::VecDeque;

    const SOON: Duration = Duration::from_secs(5);

    /// What a test holds of an output the fake opened: where its frames arrive, and the
    /// callback its stream would report its loss through.
    struct Opened {
        frames: mpsc::Receiver<PlayoutMessage>,
        lose: LostCallback,
    }

    struct FakeOutput(StreamSink);

    impl OpenOutput for FakeOutput {
        fn stream_sink(&self) -> StreamSink {
            self.0.clone()
        }
    }

    /// Opens "streams" that are channels, or fails, as scripted: `true` opens.
    struct FakeOpener {
        script: VecDeque<bool>,
        attempts: Arc<AtomicUsize>,
        opened: mpsc::Sender<Opened>,
    }

    impl OutputOpener for FakeOpener {
        fn open(&mut self, on_lost: LostCallback) -> Result<Box<dyn OpenOutput>, PlaybackError> {
            let attempt = self.attempts.fetch_add(1, Ordering::SeqCst);
            if !self.script.pop_front().unwrap_or(false) {
                return Err(PlaybackError::NoDevice);
            }
            let (sender, frames) = mpsc::sync_channel(8);
            self.opened
                .send(Opened {
                    frames,
                    lose: on_lost,
                })
                .map_err(|_| PlaybackError::NoDevice)?;
            Ok(Box::new(FakeOutput(StreamSink {
                sender,
                sample_rate: 48_000,
                channels: 2,
                player_id: u64::try_from(attempt).unwrap_or(u64::MAX),
                dropped_frames: Arc::new(AtomicU64::new(0)),
            })))
        }
    }

    struct Rig {
        output: SharedOutput,
        attempts: Arc<AtomicUsize>,
        opened: mpsc::Receiver<Opened>,
    }

    fn rig(script: &[bool], min_uptime_to_rebuild: Duration) -> Rig {
        let attempts = Arc::new(AtomicUsize::new(0));
        let (opened_tx, opened) = mpsc::channel();
        let fake = FakeOpener {
            script: script.iter().copied().collect(),
            attempts: Arc::clone(&attempts),
            opened: opened_tx,
        };
        Rig {
            output: SharedOutput::new(fake, min_uptime_to_rebuild),
            attempts,
            opened,
        }
    }

    impl Rig {
        /// Block until the output's phase satisfies `done`.
        fn wait_until(&self, what: &str, done: impl Fn(&Phase) -> bool) {
            let (_phase, timeout) = self
                .output
                .state
                .changed
                .wait_timeout_while(self.output.state.phase(), SOON, |phase| !done(phase))
                .unwrap();
            assert!(!timeout.timed_out(), "the output never became {what}");
        }

        fn next_opened(&self) -> Opened {
            self.opened
                .recv_timeout(SOON)
                .expect("the opener was asked to open a stream")
        }
    }

    fn frame() -> AudioFrame {
        AudioFrame {
            sample_rate: 48_000,
            channels: 2,
            data: vec![0.5; 1920],
            timestamp_us: 0,
        }
    }

    fn track_of(opened: &Opened) -> String {
        let (track, _frame, _underruns) = opened
            .frames
            .recv_timeout(SOON)
            .expect("a frame reaches the open stream");
        track
    }

    /// No output device when the first call starts (or `PipeWire` not up yet) used to mean
    /// no call audio until the app was restarted: the failure was cached.
    #[test]
    fn an_output_that_failed_to_open_is_opened_again_when_next_asked_for() {
        let rig = rig(&[false, true], SOON);

        assert!(rig.output.sink().is_none(), "the first open fails");
        let sink = rig
            .output
            .sink()
            .expect("asking again opens the output that is there now");
        sink.play("alice", frame());

        assert_eq!(track_of(&rig.next_opened()), "alice");
        assert_eq!(rig.attempts.load(Ordering::SeqCst), 2);
    }

    /// The media loop's way of asking: it must not wait, and it must not reopen a missing
    /// device every time it looks to see whether the open has finished.
    #[test]
    fn asking_without_waiting_retries_but_watching_the_attempt_does_not() {
        let rig = rig(&[false, true], SOON);

        assert!(matches!(
            rig.output.sink_without_waiting(),
            SharedSink::Opening
        ));
        rig.wait_until("unavailable", |phase| matches!(phase, Phase::Unavailable));
        for _ in 0..3 {
            assert!(matches!(rig.output.progress(), SharedSink::Unavailable));
        }
        assert_eq!(
            rig.attempts.load(Ordering::SeqCst),
            1,
            "watching an attempt must not start another"
        );

        assert!(
            matches!(rig.output.sink_without_waiting(), SharedSink::Opening),
            "the next request for playback tries again"
        );
        rig.wait_until("open", |phase| matches!(phase, Phase::Open(_)));
        let SharedSink::Ready(sink) = rig.output.progress() else {
            panic!("an open output is ready");
        };
        sink.play("alice", frame());
        assert_eq!(track_of(&rig.next_opened()), "alice");
    }

    /// A stream that reports it can no longer play (device unplugged, audio server
    /// restarted) is replaced, and a sink handed out before that plays into the new one.
    #[test]
    fn a_lost_stream_is_rebuilt_and_existing_sinks_follow_it() {
        let rig = rig(&[true, true], Duration::ZERO);
        let sink = rig.output.sink().expect("opens");
        let first = rig.next_opened();

        (first.lose)();
        let second = rig.next_opened();
        rig.wait_until("open", |phase| matches!(phase, Phase::Open(_)));
        sink.play("alice", frame());

        assert_eq!(track_of(&second), "alice");
        assert!(
            first.frames.try_recv().is_err(),
            "nothing is played into the stream that was lost"
        );
    }

    /// An output that opens and fails at once must not be reopened in a loop. It is left
    /// closed, and opened again when playback is next asked for.
    #[test]
    fn a_stream_lost_as_soon_as_it_opened_waits_for_the_next_request() {
        let rig = rig(&[true, true], Duration::from_hours(1));
        let _sink = rig.output.sink().expect("opens");
        let first = rig.next_opened();

        (first.lose)();
        rig.wait_until("unavailable", |phase| matches!(phase, Phase::Unavailable));
        assert_eq!(rig.attempts.load(Ordering::SeqCst), 1, "not rebuilt on the spot");

        let sink = rig.output.sink().expect("the next request opens it again");
        sink.play("alice", frame());
        assert_eq!(track_of(&rig.next_opened()), "alice");
    }

    /// A stream that goes on reporting errors after it was replaced does not take its
    /// replacement down with it.
    #[test]
    fn a_replaced_stream_reporting_again_does_not_close_its_replacement() {
        let rig = rig(&[true, true, true], Duration::ZERO);
        let sink = rig.output.sink().expect("opens");
        let first = rig.next_opened();
        (first.lose)();
        let second = rig.next_opened();
        rig.wait_until("open", |phase| matches!(phase, Phase::Open(_)));

        (first.lose)();

        assert!(
            rig.opened.recv_timeout(Duration::from_millis(200)).is_err(),
            "a stale report must not open a third stream"
        );
        sink.play("alice", frame());
        assert_eq!(track_of(&second), "alice");
    }

    /// Only errors that end the stream are a loss. cpal reports an underrun, a refused
    /// real-time promotion and a followed default-device change through the same
    /// callback, and each of those leaves the stream playing.
    #[test]
    fn only_errors_that_end_the_stream_count_as_losing_it() {
        use cpal::ErrorKind;
        for kind in [
            ErrorKind::DeviceNotAvailable,
            ErrorKind::StreamInvalidated,
            ErrorKind::HostUnavailable,
        ] {
            assert!(stream_is_lost(kind), "{kind:?} ends the stream");
        }
        for kind in [
            ErrorKind::Xrun,
            ErrorKind::DeviceChanged,
            ErrorKind::RealtimeDenied,
            ErrorKind::BackendError,
        ] {
            assert!(!stream_is_lost(kind), "{kind:?} leaves the stream playing");
        }
    }

    /// The null output is chosen once, before anything asks for the real one.
    #[test]
    fn an_output_already_asked_for_cannot_be_replaced() {
        let rig = rig(&[true], SOON);
        let _sink = rig.output.sink().expect("opens");
        let (sender, _frames) = mpsc::sync_channel(1);

        assert!(!rig.output.install(StreamSink {
            sender,
            sample_rate: 48_000,
            channels: 2,
            player_id: 0,
            dropped_frames: Arc::new(AtomicU64::new(0)),
        }));
    }
}

#[cfg(test)]
mod shared_sink_tests {
    use super::*;

    /// Regression test for a real, confirmed bug: every call site used to open its own
    /// `AudioPlayer` (one per `PeerConnection`, one per `LiveKit` subscriber), so two
    /// independent cpal output streams wrote to the same physical device concurrently --
    /// a real cause of audio glitching, separate from and in addition to a since-fixed
    /// per-track decoder bug. `shared_sink()` must hand out the *same* stream to every
    /// caller, not a fresh one each time.
    ///
    /// Runs against whatever audio device is actually available in this environment
    /// (real hardware locally, likely none in headless CI) -- either way, both calls
    /// must agree: both `Some` referring to the same stream, or both `None`.
    #[test]
    #[allow(clippy::panic)]
    fn shared_sink_returns_the_same_stream_on_every_call() {
        let first = shared_sink();
        let second = shared_sink();

        match (first, second) {
            (Some(a), Some(b)) => {
                assert!(
                    a.same_stream_as(&b),
                    "shared_sink() must return handles to the same underlying output \
                     stream on every call, not open a new one each time"
                );
            }
            (None, None) => {
                // No output device in this environment -- consistent failure is
                // correct; the singleton property has nothing to assert further.
            }
            (a, b) => panic!(
                "shared_sink() gave inconsistent results across calls: {:?} vs {:?} \
                 (must be deterministic: always Some referring to one stream, or \
                 always None)",
                a.is_some(),
                b.is_some()
            ),
        }
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)]
mod jitter_buffer_tests {
    use super::{JitterConfig, TrackBuffer, TrackQueues, mix_tracks_into};

    /// 48kHz stereo, and a callback of 10ms -- close enough to a real stream that the
    /// sample counts mean something.
    const RATE: u32 = 48_000;
    const CHANNELS: u16 = 2;
    const CALLBACK_SAMPLES: usize = 960;
    /// One 20ms Opus frame at [`RATE`]/[`CHANNELS`], interleaved.
    const ONE_FRAME: usize = 1_920;

    fn config() -> JitterConfig {
        JitterConfig::for_stream(RATE, CHANNELS)
    }

    fn track(sample_count: usize) -> TrackQueues {
        let mut buffer = TrackBuffer::default();
        buffer.push(std::iter::repeat_n(0.5_f32, sample_count), &config());
        let mut tracks = TrackQueues::new();
        tracks.insert("a".to_string(), buffer);
        tracks
    }

    /// The whole point: one frame's worth of audio is not enough to start on.
    ///
    /// Playing it immediately produces 20ms of audio followed by a gap until the next
    /// packet arrives, and repeats that for the life of the call. The gaps are what a
    /// listener reports as "low bitrate" or "robotic" on a stream that is in fact being
    /// delivered whole.
    #[test]
    fn a_track_holding_less_than_the_prefill_stays_silent_and_keeps_its_audio() {
        let cfg = config();
        let mut tracks = track(ONE_FRAME);
        let mut output = [1.0_f32; CALLBACK_SAMPLES];

        mix_tracks_into(&mut output, &mut tracks, &cfg);

        assert!(
            output.iter().all(|s| *s == 0.0),
            "a track below the prefill threshold must contribute silence"
        );
        assert_eq!(
            tracks.get("a").map(TrackBuffer::len),
            Some(ONE_FRAME),
            "and must keep every sample it has, not consume them into the gap"
        );
    }

    /// Once enough audio has accumulated, it plays -- and keeps playing across callbacks
    /// without re-prefilling.
    #[test]
    fn a_track_past_the_prefill_plays_and_stays_playing() {
        let cfg = config();
        let mut tracks = track(CALLBACK_SAMPLES * 6);
        let mut first = [0.0_f32; CALLBACK_SAMPLES];
        let mut second = [0.0_f32; CALLBACK_SAMPLES];

        mix_tracks_into(&mut first, &mut tracks, &cfg);
        mix_tracks_into(&mut second, &mut tracks, &cfg);

        assert!(first.iter().all(|s| *s == 0.5), "first callback plays");
        assert!(
            second.iter().all(|s| *s == 0.5),
            "and the second does not stall waiting to prefill again"
        );
    }

    /// A track that runs dry mid-callback re-arms its prefill, so the next callback waits
    /// for a margin instead of tearing a fresh hole every time.
    #[test]
    fn a_starved_track_rearms_its_prefill() {
        let cfg = config();
        let mut tracks = track(CALLBACK_SAMPLES * 6);
        let mut output = [0.0_f32; CALLBACK_SAMPLES];

        for _ in 0..6_u8 {
            mix_tracks_into(&mut output, &mut tracks, &cfg);
        }
        assert!(tracks.is_empty(), "a fully drained track is dropped");

        // One late frame arrives. It must not play on its own.
        tracks = track(ONE_FRAME);
        let mut after = [1.0_f32; CALLBACK_SAMPLES];
        mix_tracks_into(&mut after, &mut tracks, &cfg);
        assert!(
            after.iter().all(|s| *s == 0.0),
            "a single late frame must buffer, not play into a starving stream"
        );
    }

    /// Buffered audio is latency. A track that runs away is trimmed from the front, so a
    /// listener catches up with one skip rather than falling permanently behind.
    #[test]
    fn a_runaway_track_is_trimmed_to_the_maximum() {
        let cfg = config();
        let max = JitterConfig::for_stream(RATE, CHANNELS);
        let mut buffer = TrackBuffer::default();
        buffer.push(std::iter::repeat_n(0.1_f32, 10_000_000), &cfg);

        assert_eq!(
            buffer.len(),
            max.max_samples,
            "the buffer must be bounded by the configured maximum"
        );
    }

    /// The depths must be derived from the stream's real rate and channel count -- the
    /// same duration is a different number of samples on every device.
    #[test]
    fn buffer_depths_scale_with_rate_and_channels() {
        let stereo_48k = JitterConfig::for_stream(48_000, 2);
        let mono_48k = JitterConfig::for_stream(48_000, 1);
        let stereo_44k = JitterConfig::for_stream(44_100, 2);

        assert_eq!(stereo_48k.prefill_samples, 5_760, "60ms at 48kHz stereo");
        assert_eq!(mono_48k.prefill_samples, 2_880, "60ms at 48kHz mono");
        assert_eq!(stereo_44k.prefill_samples, 5_292, "60ms at 44.1kHz stereo");
        assert!(stereo_48k.max_samples > stereo_48k.prefill_samples);
    }
}
