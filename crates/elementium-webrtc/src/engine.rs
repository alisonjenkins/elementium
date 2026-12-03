use std::collections::HashMap;
use std::net::UdpSocket;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use tokio::sync::mpsc;

use elementium_e2ee::E2eeContext;
use elementium_media::audio_playback::AudioSink;
use elementium_types::{MediaTrackKey, PlaintextMedia, VideoFrame, WireMedia};

use crate::e2ee_io::{EncryptionPolicy, StartupHold, encrypt_or_drop, maybe_decrypt_event};
use crate::livekit::LiveKitRoom;
use crate::peer_connection::{
    self, PcEvent, PeerConnectionHandle, discover_and_add_srflx, lock_pc,
};

/// Bind a UDP socket at `addr` and look up its local address, tagging any failure with
/// which `role` the socket was being set up for.
///
/// Shared by [`WebRtcEngine::create_connection`] and
/// [`crate::livekit::transport::Transport::new_with_e2ee`] -- see
/// [`crate::error::SocketRole`] for why the sharing is safe under constitution principle
/// I. `addr` is a parameter (production callers always pass `"0.0.0.0:0"`) so a test can
/// force a genuine bind failure by colliding two sockets on the same fixed address,
/// rather than asserting on a hand-constructed error value.
pub(crate) fn bind_socket(
    addr: &str,
    role: crate::error::SocketRole,
) -> Result<(UdpSocket, std::net::SocketAddr), crate::error::SocketSetupError> {
    let socket = UdpSocket::bind(addr).map_err(|source| crate::error::SocketSetupError {
        role,
        step: crate::error::SocketSetupStep::Bind,
        source,
    })?;
    let local_addr = socket
        .local_addr()
        .map_err(|source| crate::error::SocketSetupError {
            role,
            step: crate::error::SocketSetupStep::LocalAddr,
            source,
        })?;
    Ok((socket, local_addr))
}

/// ICE server configuration (STUN/TURN) passed from the signaling layer.
#[derive(Debug, Clone)]
pub struct IceServerConfig {
    pub urls: Vec<String>,
    pub username: Option<String>,
    pub credential: Option<String>,
}

/// Command sent to the I/O loop task.
pub enum IoCommand {
    /// Write an encoded Opus frame to the peer connection. Carries [`PlaintextMedia`]
    /// so it cannot reach the socket without passing through encryption first.
    ///
    /// The [`MediaTrackKey`] says which of our tracks the frame belongs to. Audio has two
    /// once a share is running -- the microphone and the shared application -- and they go
    /// to different m-lines.
    WriteAudio(MediaTrackKey, PlaintextMedia),
    /// Write an encoded video frame to the peer connection. See [`IoCommand::WriteAudio`].
    ///
    /// The codec travels with the frame rather than being assumed. Two things downstream
    /// need it and get it wrong in different ways: the payload type written into the RTP
    /// header, and how much of the frame E2EE leaves in the clear. The second is invisible
    /// to the sender -- a frame framed by the wrong codec's rules is one only the peer
    /// notices, by being unable to authenticate it.
    ///
    /// The track key is here for the same class of reason: a camera frame and a screen
    /// frame are both video, and sending one down the other's m-line fails in a way only
    /// the receivers can see.
    WriteVideo(MediaTrackKey, PlaintextMedia, elementium_codec::VideoCodec),
    /// Shut down the I/O loop.
    Shutdown,
}

/// A shared buffer of the latest decoded video frame per track.
/// The protocol handler reads from this to serve frames to the webview.
pub type VideoFrameBuffer = Arc<Mutex<HashMap<String, VideoFrame>>>;

/// The receiving ends of a connection's two event channels, handed to whichever task
/// forwards them.
///
/// Owned rather than shared behind a lock. The forwarder is the sole consumer of both, and
/// owning them is what lets it `await` a message instead of polling one out from under a
/// mutex -- see [`ManagedPc::take_receivers`].
pub struct PcReceivers {
    /// High-rate media events (`AudioData`/`VideoData`), bounded so a stalled consumer
    /// sheds load instead of growing without limit. See [`PcEvent::is_media`].
    pub event_rx: mpsc::Receiver<PcEvent>,
    /// Control events (connection/ICE state, candidates, stats, keyframe requests).
    /// Unbounded: each is the only notice of a transition that will not repeat, so this
    /// side of the split must never drop under backpressure. Defensible as unbounded
    /// specifically because these are rare and bounded by real state transitions, not by
    /// anything an adversary or a busy network could drive unboundedly -- there is no
    /// event source here that fires faster than the state machine it reports on.
    pub control_rx: mpsc::UnboundedReceiver<PcEvent>,
}

/// Info about a managed peer connection.
pub struct ManagedPc {
    pub handle: PeerConnectionHandle,
    pub socket: Arc<UdpSocket>,
    pub io_cmd_tx: mpsc::Sender<IoCommand>,
    /// The event receivers, until something takes them. See [`ManagedPc::take_receivers`].
    receivers: Mutex<Option<PcReceivers>>,
    /// The `peer_connection` tracing span this connection was created under, carrying
    /// its `correlation_id`. Retained so later operations on this connection (e.g.
    /// closing it) can re-enter the same span.
    pub span: tracing::Span,
}

impl ManagedPc {
    /// Take ownership of this connection's event receivers, leaving nothing behind.
    ///
    /// Returns `None` on the second call: exactly one task may consume these channels, and
    /// a second consumer would silently split the event stream between them rather than
    /// failing. Making that unrepresentable is the point of moving the receivers out
    /// instead of sharing them behind a mutex -- the previous shape let any number of
    /// pollers race for each message, and forced the one real consumer to take a lock per
    /// event on the hot path.
    #[must_use]
    pub fn take_receivers(&self) -> Option<PcReceivers> {
        self.receivers.lock().ok()?.take()
    }
}

/// The WebRTC engine manages all active peer connections.
pub struct WebRtcEngine {
    connections: HashMap<String, ManagedPc>,
    /// Shared video frame buffer for all connections.
    pub video_frames: VideoFrameBuffer,
    /// Shared E2EE policy for frame encryption/decryption.
    /// Uses `Arc<Mutex<>>` so it can be shared with the caller and populated
    /// after I/O loops are already running.
    pub e2ee: Arc<Mutex<EncryptionPolicy>>,
}

impl Default for WebRtcEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl WebRtcEngine {
    #[must_use]
    pub fn new() -> Self {
        Self {
            connections: HashMap::new(),
            video_frames: Arc::new(Mutex::new(HashMap::new())),
            e2ee: Arc::new(Mutex::new(EncryptionPolicy::default())),
        }
    }

    /// Get the process-wide shared audio output stream handle (starting it on first call
    /// anywhere in the process). See [`elementium_media::audio_playback::shared_sink`] for
    /// why this is a process-wide singleton, not per-engine: a single call can involve
    /// more than one native `PeerConnection` (confirmed via a real session log), and each
    /// connection used to open its own output stream, which is a real, confirmed source
    /// of audio glitching independent of decode correctness.
    #[must_use]
    pub fn shared_audio_player(&self) -> Option<AudioSink> {
        elementium_media::audio_playback::shared_sink()
    }

    /// Create a new peer connection. Binds a UDP socket and starts the I/O loop.
    ///
    /// If `ice_servers` are provided, performs STUN discovery to find the
    /// server-reflexive (public) address and adds it as an srflx candidate.
    ///
    /// # Errors
    ///
    /// Returns an error if the UDP socket cannot be bound or its local
    /// address cannot be determined.
    pub fn create_connection(
        &mut self,
        id: String,
        ice_servers: Option<&[IceServerConfig]>,
    ) -> Result<(), crate::error::WebRtcError> {
        // Captured here (rather than at `spawn_blocking` time) so it reflects whatever
        // span the caller was in when it asked for this connection to be created — in
        // practice the `peer_connection` span entered by the caller, carrying this
        // connection's `correlation_id`.
        let span = tracing::Span::current();

        let mut pc_inner = peer_connection::create_peer_connection(id.clone());

        // Bind a UDP socket for this connection
        let (socket, local_addr) = bind_socket("0.0.0.0:0", crate::error::SocketRole::Connection)?;

        // Add the socket address as a local ICE candidate (host)
        peer_connection::add_local_candidate(&mut pc_inner, local_addr);

        // Perform STUN discovery using provided ICE servers
        if let Some(servers) = ice_servers {
            discover_and_add_srflx(&socket, &mut pc_inner, local_addr, servers);
        }

        let handle: PeerConnectionHandle = Arc::new(Mutex::new(pc_inner));
        let socket = Arc::new(socket);

        // Channels for the I/O loop. Media (`event_tx`) stays bounded and droppable;
        // control (`control_tx`) is unbounded so a burst of media never costs it an event
        // -- see the fields' doc comments on `ManagedPc` and `PcEvent::is_media`.
        let (io_cmd_tx, io_cmd_rx) = mpsc::channel::<IoCommand>(256);
        let (event_tx, event_rx) = mpsc::channel::<PcEvent>(256);
        let (control_tx, control_rx) = mpsc::unbounded_channel::<PcEvent>();

        // Spawn the I/O loop as a blocking task (it does synchronous UDP I/O)
        let loop_handle = handle.clone();
        let loop_socket = socket.clone();
        let loop_e2ee = self.e2ee.clone(); // clones the Arc, shares the policy
        let loop_span = span.clone();
        tokio::task::spawn_blocking(move || {
            let _enter = loop_span.enter();
            io_loop(
                &loop_handle,
                &loop_socket,
                io_cmd_rx,
                &event_tx,
                &control_tx,
                &loop_e2ee,
            );
        });

        self.connections.insert(
            id,
            ManagedPc {
                handle,
                socket,
                io_cmd_tx,
                receivers: Mutex::new(Some(PcReceivers {
                    event_rx,
                    control_rx,
                })),
                span,
            },
        );

        Ok(())
    }

    /// Get a reference to a managed peer connection.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<&ManagedPc> {
        self.connections.get(id)
    }

    /// Remove and shut down a peer connection.
    pub fn remove(&mut self, id: &str) -> Option<ManagedPc> {
        if let Some(managed) = self.connections.remove(id) {
            let span = managed.span.clone();
            let _enter = span.enter();
            tracing::info!(pc_id = %id, "peer connection removed from engine");
            let _ = managed.io_cmd_tx.try_send(IoCommand::Shutdown);
            // Clean up video frames for this connection
            if let Ok(mut frames) = self.video_frames.lock() {
                frames.retain(|k, _| !k.starts_with(id));
            }
            Some(managed)
        } else {
            None
        }
    }

    /// How many connections the engine holds.
    ///
    /// Separate from [`WebRtcEngine::connection_ids`] because the count has a caller that runs
    /// on a timer -- the forwarder's leak census, which compares it against how many event
    /// forwarders are alive -- and cloning every id to then call `.len()` on the vector is a
    /// waste in exactly the situation the census exists to notice, where there are far too
    /// many of them.
    #[must_use]
    pub fn connection_count(&self) -> usize {
        self.connections.len()
    }

    /// Get the IDs of all active connections.
    #[must_use]
    pub fn connection_ids(&self) -> Vec<String> {
        self.connections.keys().cloned().collect()
    }
}

/// How evenly audio frames actually reach str0m, which is when they reach the wire.
///
/// str0m runs with `PacerImpl::null()` (we do not enable BWE), so it transmits each packet
/// the moment it is handed over. The capture thread already measures its *own* output
/// cadence, and after fixing the input buffer that is a clean frame every 20ms -- but that
/// is not the wire cadence. Between the two sits this I/O loop, which blocks in
/// `recv_and_feed` for up to 20ms and then drains every queued command at once. If it does,
/// smoothly-produced frames are handed to str0m in clumps and transmitted in clumps, and
/// the far end's jitter buffer conceals the gaps -- robotic audio with, by construction,
/// zero packet loss for RTCP to report.
/// Wait for inbound UDP and feed it to str0m. Returns `false` when the loop should exit.
///
/// Split out so the peer-connection lock is released as soon as the receive is done rather
/// than being held for the rest of the iteration.
fn recv_phase(
    handle: &PeerConnectionHandle,
    socket: &UdpSocket,
    recv_buf: &mut [u8],
    wait: Duration,
) -> bool {
    // Waited for with the connection unlocked: holding it across the wait starved every other
    // user of the connection (see `peer_connection::wait_for_datagram`).
    let received = peer_connection::wait_for_datagram(socket, recv_buf, wait);
    let mut pc = lock_pc(handle);
    if !pc.alive {
        tracing::info!(pc_id = %pc.id, "Peer connection no longer alive");
        return false;
    }
    // A disconnected ICE agent is given time to recover before the loop exits; str0m keeps
    // running connectivity checks throughout, so exiting early is what turns a transient
    // blip into a permanent outage.
    if peer_connection::ice_disconnect_expired(pc.ice_disconnected_since, Instant::now()) {
        tracing::warn!(
            pc_id = %pc.id,
            grace_secs = peer_connection::ICE_DISCONNECT_GRACE.as_secs(),
            "ICE stayed disconnected past the grace period; giving up"
        );
        pc.alive = false;
        return false;
    }
    match received
        .and_then(|received| peer_connection::feed_received(&mut pc, socket, recv_buf, received))
    {
        Ok(true) => peer_connection::drain_backlog(&mut pc, socket, recv_buf),
        Ok(false) => {}
        Err(e) => tracing::debug!("recv_and_feed: {e}"),
    }
    // Released explicitly: the caller's next step is `poll_once`, which takes the same
    // lock, and holding it until the end of scope would serialise the two needlessly.
    drop(pc);
    true
}

#[derive(Default)]
struct WritePacing {
    last_write: Option<Instant>,
    writes: u64,
    burst_writes: u64,
    max_gap_ms: u64,
    /// Writes the pacer below held back for at least one iteration.
    spaced: u64,
    /// Times the pacer found the backlog too deep to keep pacing and flushed instead.
    gave_up: u64,
    /// An audio write already pulled off the command channel and encrypted, held here
    /// because `decide_audio_pace` said it was early. Only ever one at a time: as long as
    /// this is `Some`, `drain_io_commands` will not pull another audio write out of order
    /// behind it, so a second slot is never needed.
    deferred: Option<(MediaTrackKey, Vec<WireMedia>)>,
}

impl WritePacing {
    /// Report every 250 writes: at a nominal 50 frames/sec that is roughly every 5s,
    /// matching the capture side's reporting cadence so the two can be compared directly.
    const REPORT_EVERY: u64 = 250;

    fn record(&mut self, pc_id: &str) {
        let now = Instant::now();
        self.writes = self.writes.saturating_add(1);
        if let Some(previous) = self.last_write {
            let gap = now.saturating_duration_since(previous);
            self.max_gap_ms = self
                .max_gap_ms
                .max(u64::try_from(gap.as_millis()).unwrap_or(u64::MAX));
            if gap < Duration::from_millis(5) {
                self.burst_writes = self.burst_writes.saturating_add(1);
            }
        }
        self.last_write = Some(now);

        if self.writes.is_multiple_of(Self::REPORT_EVERY) {
            tracing::info!(
                pc_id,
                writes = self.writes,
                burst_writes = self.burst_writes,
                max_gap_ms = self.max_gap_ms,
                spaced = self.spaced,
                gave_up = self.gave_up,
                "Outbound audio wire pacing"
            );
            self.burst_writes = 0;
            self.max_gap_ms = 0;
            self.spaced = 0;
            self.gave_up = 0;
        }
    }
}

/// What `decide_audio_pace` chose to do with one queued audio write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AudioPaceDecision {
    /// Write now: no backlog, pacing disabled, an already-late frame, or a healthy gap.
    /// This is the only outcome a single-frame stream (rule 1) ever sees.
    Send,
    /// Hold for one more I/O loop iteration: this write would otherwise land early, and the
    /// backlog behind it is still shallow enough to be worth catching up on.
    Defer,
    /// Backlog is deep enough that continuing to hold writes back would grow the queue
    /// faster than the burst it is meant to prevent; write now instead.
    GiveUp,
}

/// Below this gap, two consecutive sends are "clumped" -- matches
/// `AudioSendPacing::CLUMPED_BELOW_US` in `peer_connection.rs`, the instrumentation that first
/// measured this. A write processed sooner than this after the last one is only early
/// because it queued up behind something, not because it is actually due, so only writes
/// this close to the last one are worth spacing out.
/// How often to report media dropped because the forwarder is behind.
///
/// The first is always reported, so the condition is never invisible, and then one in this
/// many. Reporting every one cost more than the drop did.
const DROPPED_EVENT_REPORT_EVERY: u64 = 500;

const AUDIO_PACE_EARLY_BELOW: Duration = Duration::from_millis(5);

/// Nominal Opus frame cadence, and the ceiling a deferred write may be pushed out to. A write
/// already at least this far behind the last one has already missed its slot -- holding it
/// longer only adds mouth-to-ear latency without curing whatever caused the stall (rule 2).
const AUDIO_PACE_NOMINAL_CADENCE: Duration = Duration::from_millis(20);

/// How many writes may sit queued behind the one being paced before the pacer gives up and
/// flushes instead of deferring further (rule 3). Four is one nominal cadence period's worth
/// of catch-up (4 x 20ms = 80ms of backlog); past that, continuing to hold audio back grows
/// the queue faster than letting the burst through would, which defeats the point of pacing.
const AUDIO_PACE_MAX_BACKLOG: usize = 4;

/// Pure pacing policy for one audio write.
///
/// Given whether pacing is enabled at all, how long it has been since the previous write
/// actually reached str0m, how many more audio writes are already queued behind this one,
/// and whether this write is already running at or past the nominal cadence, decide whether
/// to send it now, hold it for one more I/O loop iteration, or give up pacing and flush.
///
/// Pure and free of the clock/channel/socket around it, so the policy itself -- not the
/// plumbing -- is what the unit tests below pin.
fn decide_audio_pace(
    pacing_enabled: bool,
    since_last_write: Duration,
    backlog_depth: usize,
    already_late: bool,
) -> AudioPaceDecision {
    if !pacing_enabled {
        return AudioPaceDecision::Send;
    }
    // Rule 1: a lone frame with nothing queued behind it takes the untouched path.
    if backlog_depth == 0 {
        return AudioPaceDecision::Send;
    }
    // Rule 2: never delay a frame that is already behind, or merely on schedule -- only a
    // frame that would land early is worth spacing out.
    if already_late || since_last_write >= AUDIO_PACE_EARLY_BELOW {
        return AudioPaceDecision::Send;
    }
    // Rule 3: catching up is bounded -- a backlog this deep is worse held than flushed.
    if backlog_depth > AUDIO_PACE_MAX_BACKLOG {
        return AudioPaceDecision::GiveUp;
    }
    AudioPaceDecision::Defer
}

/// Whether the audio write pacer (`decide_audio_pace`) is active at all.
///
/// `ELEMENTIUM_AUDIO_PACING=0` disables it, restoring today's send-immediately behaviour.
/// This exists because the burst the pacer targets was only ever measured on a real 2-minute
/// call (see `AudioSendPacing`'s docs in `peer_connection.rs`) -- there is no offline repro to
/// validate against, so the next real call needs an easy way to A/B this change.
///
/// Read once via `OnceLock`.
fn audio_pacing_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        let disabled = std::env::var_os("ELEMENTIUM_AUDIO_PACING")
            .is_some_and(|v| v == std::ffi::OsStr::new("0"));
        if disabled {
            tracing::info!("audio write pacing disabled via ELEMENTIUM_AUDIO_PACING=0");
        }
        !disabled
    })
}

/// Send `frames` now and record pacing stats. Shared by the direct path and by a write
/// released from the pacer's one-slot hold.
fn write_audio_now(
    handle: &PeerConnectionHandle,
    key: MediaTrackKey,
    frames: &[WireMedia],
    pacing: &mut WritePacing,
) {
    let mut pc = lock_pc(handle);
    pacing.record(&pc.id.clone());
    let mut failure = None;
    for data in frames {
        if let Err(e) = peer_connection::write_audio(&mut pc, key, data) {
            failure = Some(e);
        }
    }
    if let Some(e) = failure {
        // Throttled warn, not debug: this is the last hop before the network, so a
        // persistent failure here means nobody hears us -- and at `debug` it produced a
        // completely clean log while doing so. The usual causes (no audio mid negotiated,
        // no Opus payload type) are steady-state, not transient, hence the coarse throttle.
        static WRITE_FAILURES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = WRITE_FAILURES
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            .saturating_add(1);
        if n == 1 || n.is_multiple_of(250) {
            tracing::warn!(
                pc_id = %pc.id,
                failures = n,
                error = %e,
                "Outbound audio frame not written to the peer connection"
            );
        }
    }
}

/// Send `frames` now, or hold them in `pacing` for one more I/O loop iteration, per
/// `decide_audio_pace`.
///
/// `backlog_depth` counts everything still queued behind this write, audio and video alike
/// -- there is no cheap way to filter the channel to audio-only without pulling items out of
/// it. Video is far lower rate, so this only ever over-counts, which costs an unnecessary
/// defer, never a missed one.
fn dispatch_audio_write(
    handle: &PeerConnectionHandle,
    cmd_rx: &mpsc::Receiver<IoCommand>,
    pacing: &mut WritePacing,
    key: MediaTrackKey,
    frames: Vec<WireMedia>,
) {
    let now = Instant::now();
    let since_last_write = pacing
        .last_write
        .map_or(Duration::MAX, |last| now.saturating_duration_since(last));
    let already_late = since_last_write >= AUDIO_PACE_NOMINAL_CADENCE;
    let backlog_depth = cmd_rx.len();

    match decide_audio_pace(
        audio_pacing_enabled(),
        since_last_write,
        backlog_depth,
        already_late,
    ) {
        AudioPaceDecision::Defer => {
            pacing.spaced = pacing.spaced.saturating_add(1);
            pacing.deferred = Some((key, frames));
        }
        AudioPaceDecision::GiveUp => {
            pacing.gave_up = pacing.gave_up.saturating_add(1);
            write_audio_now(handle, key, &frames, pacing);
        }
        AudioPaceDecision::Send => write_audio_now(handle, key, &frames, pacing),
    }
}

/// Encrypt one queued audio write and hand it to the pacer.
fn handle_write_audio(
    handle: &PeerConnectionHandle,
    cmd_rx: &mpsc::Receiver<IoCommand>,
    e2ee: Option<&E2eeContext>,
    hold: &mut StartupHold,
    pacing: &mut WritePacing,
    key: MediaTrackKey,
    opus_data: PlaintextMedia,
) {
    // Usually one frame. More when end-to-end encryption has just become possible and the
    // audio captured while it came up is released together.
    let frames = hold.encrypt_audio(e2ee, opus_data);
    if frames.is_empty() {
        return;
    }
    dispatch_audio_write(handle, cmd_rx, pacing, key, frames);
}

/// How often a connection reports its video counters (contract: call-diagnostics.md).
pub const DIAGNOSTICS_INTERVAL: Duration = Duration::from_secs(10);

/// Emits the `call-diagnostics` lines for one peer connection: one per track every
/// [`DIAGNOSTICS_INTERVAL`], and one more per track when the connection ends.
///
/// Carries counts, rates and codec names only. Nothing here can see a key, a token or an
/// SDP, so the line cannot leak one.
pub struct DiagnosticsReporter {
    pc_id: String,
    diagnostics: Arc<crate::video_pipeline::PcDiagnostics>,
    window_start: Instant,
    previous: HashMap<MediaTrackKey, crate::video_pipeline::OutboundVideoSnapshot>,
    previous_inbound: HashMap<String, crate::video_pipeline::InboundVideoSnapshot>,
}

impl DiagnosticsReporter {
    #[must_use]
    pub fn new(
        pc_id: String,
        diagnostics: Arc<crate::video_pipeline::PcDiagnostics>,
        now: Instant,
    ) -> Self {
        Self {
            pc_id,
            diagnostics,
            window_start: now,
            previous: HashMap::new(),
            previous_inbound: HashMap::new(),
        }
    }

    /// Emit if a full interval has passed since the last report. Cheap enough to call on
    /// every I/O loop iteration.
    pub fn tick(&mut self, now: Instant) {
        if now.saturating_duration_since(self.window_start) >= DIAGNOSTICS_INTERVAL {
            self.emit(now, false);
        }
    }

    fn emit(&mut self, now: Instant, final_report: bool) {
        let window = now.saturating_duration_since(self.window_start);
        self.window_start = now;

        let mut outbound = self.diagnostics.outbound_snapshots();
        outbound.sort_by_key(|(key, _)| track_label(*key));
        for (key, snapshot) in outbound {
            let earlier = self.previous.remove(&key).unwrap_or_default();
            let rates = snapshot.rates_since(&earlier, window);
            tracing::info!(
                scope = "outbound_video",
                pc_id = %self.pc_id,
                track = track_label(key),
                final_report,
                frames_captured = snapshot.frames_captured,
                frames_encoded = snapshot.frames_encoded,
                frames_dropped_pacer = snapshot.frames_dropped_pacer,
                frames_written = snapshot.frames_written,
                keyframes_written = snapshot.keyframes_written,
                keyframe_requests_received = snapshot.keyframe_requests_received,
                keyframe_requests_answered = snapshot.keyframe_requests_answered,
                bitrate_target_kbps = snapshot.bitrate_target_kbps,
                bitrate_actual_kbps = rates.bitrate_actual_kbps,
                fps_sent = rates.fps_sent,
                encrypt_failures = snapshot.encrypt_failures,
                write_failures = snapshot.write_failures,
                packet_loss_pct = snapshot.link.packet_loss_pct,
                rtt_ms = snapshot.link.rtt_ms,
                encoder_kind = snapshot.encoder_kind.as_deref(),
                "call-diagnostics"
            );
            self.previous.insert(key, snapshot);
        }

        for (mid, snapshot) in self.diagnostics.inbound_snapshots() {
            let earlier = self.previous_inbound.remove(&mid).unwrap_or_default();
            let fps_shown = crate::video_pipeline::fps_shown_since(&snapshot, &earlier, window);
            tracing::info!(
                scope = "inbound_video",
                pc_id = %self.pc_id,
                mid = %mid,
                final_report,
                frames_received = snapshot.frames_received,
                frames_decrypted = snapshot.frames_decrypted,
                frames_decoded = snapshot.frames_decoded,
                decrypt_failures_no_key = snapshot.decrypt_failures_no_key,
                decrypt_failures_bad_key = snapshot.decrypt_failures_bad_key,
                keyframe_requests_sent = snapshot.keyframe_requests_sent,
                fps_shown,
                jitter_ms = snapshot.link.jitter_ms,
                packet_loss_pct = snapshot.link.packet_loss_pct,
                "call-diagnostics"
            );
            self.previous_inbound.insert(mid, snapshot);
        }

        let mut outbound_audio = self.diagnostics.outbound_audio_snapshots();
        outbound_audio.sort_by_key(|(key, _)| audio_source_label(*key));
        for (key, snapshot) in outbound_audio {
            tracing::info!(
                scope = "outbound_audio",
                pc_id = %self.pc_id,
                source = snapshot.source.as_deref().unwrap_or_else(|| audio_source_label(key)),
                final_report,
                frames_captured = snapshot.frames_captured,
                frames_encoded = snapshot.frames_encoded,
                encrypt_failures = snapshot.encrypt_failures,
                write_failures = snapshot.write_failures,
                capture_overruns = snapshot.capture_overruns,
                packet_loss_pct = snapshot.link.packet_loss_pct,
                rtt_ms = snapshot.link.rtt_ms,
                "call-diagnostics"
            );
        }

        for (mid, snapshot) in self.diagnostics.inbound_audio_snapshots() {
            tracing::info!(
                scope = "inbound_audio",
                pc_id = %self.pc_id,
                mid = %mid,
                final_report,
                frames_received = snapshot.frames_received,
                frames_decoded = snapshot.frames_decoded,
                playout_underruns = snapshot.playout_underruns,
                jitter_ms = snapshot.link.jitter_ms,
                packet_loss_pct = snapshot.link.packet_loss_pct,
                "call-diagnostics"
            );
        }
    }
}

fn audio_source_label(key: MediaTrackKey) -> &'static str {
    if key == MediaTrackKey::screen_share_audio() {
        "screen_audio"
    } else {
        "microphone"
    }
}

fn track_label(key: MediaTrackKey) -> &'static str {
    if key == MediaTrackKey::camera() {
        "camera"
    } else {
        "screen"
    }
}

impl Drop for DiagnosticsReporter {
    fn drop(&mut self) {
        self.emit(Instant::now(), true);
    }
}

/// Encrypt one queued video frame and write it to the connection.
fn handle_write_video(
    handle: &PeerConnectionHandle,
    e2ee: Option<&E2eeContext>,
    key: MediaTrackKey,
    frame: PlaintextMedia,
    codec: elementium_codec::VideoCodec,
) {
    let Some(kind) = crate::e2ee_io::video_media_kind(codec) else {
        tracing::warn!(
            reason = "no_e2ee_framing_for_codec",
            codec = codec.sdp_name(),
            "Dropping outbound video frame: this codec has no E2EE framing"
        );
        return;
    };
    // Read before encryption: H.264's NAL headers are not in the clear afterwards.
    let keyframe = crate::video_pipeline::is_keyframe(codec, frame.as_bytes());
    let bytes = frame.as_bytes().len();
    let track = lock_pc(handle).diagnostics.outbound(key);
    let Some(data) = encrypt_or_drop(e2ee, frame, kind, "video") else {
        track.record_encrypt_failure();
        return;
    };
    let mut pc = lock_pc(handle);
    match peer_connection::write_video(&mut pc, key, &data, codec) {
        Ok(()) => track.record_frame_written(Instant::now(), keyframe, bytes),
        Err(e) => {
            track.record_write_failure();
            tracing::debug!("write_video: {e}");
        }
    }
}

/// Drain any pending I/O commands (non-blocking). Returns `true` if the
/// I/O loop should shut down.
fn drain_io_commands(
    cmd_rx: &mut mpsc::Receiver<IoCommand>,
    handle: &PeerConnectionHandle,
    e2ee: Option<&E2eeContext>,
    pacing: &mut WritePacing,
    hold: &mut StartupHold,
) -> bool {
    // Flush anything the pacer held back last iteration before pulling anything new off the
    // channel, so audio can never leave out of order behind it.
    if let Some((key, frames)) = pacing.deferred.take() {
        dispatch_audio_write(handle, cmd_rx, pacing, key, frames);
        if pacing.deferred.is_some() {
            // Still early (or the backlog grew): wait for the next iteration rather than
            // drain more audio out of order behind it.
            return false;
        }
    }

    loop {
        match cmd_rx.try_recv() {
            Ok(IoCommand::WriteAudio(key, opus_data)) => {
                handle_write_audio(handle, cmd_rx, e2ee, hold, pacing, key, opus_data);
                if pacing.deferred.is_some() {
                    // Just queued this write for the pacer to hold; stop draining so
                    // nothing behind it can be sent first.
                    return false;
                }
            }
            Ok(IoCommand::WriteVideo(key, frame, codec)) => {
                handle_write_video(handle, e2ee, key, frame, codec);
            }
            Ok(IoCommand::Shutdown) => {
                tracing::info!(reason = "shutdown_command", "peer connection closed");
                return true;
            }
            Err(mpsc::error::TryRecvError::Empty) => return false,
            Err(mpsc::error::TryRecvError::Disconnected) => {
                tracing::info!(reason = "command_channel_closed", "peer connection closed");
                return true;
            }
        }
    }
}

/// The blocking I/O loop that drives a single peer connection.
fn io_loop(
    handle: &PeerConnectionHandle,
    socket: &Arc<UdpSocket>,
    mut cmd_rx: mpsc::Receiver<IoCommand>,
    event_tx: &mpsc::Sender<PcEvent>,
    control_tx: &mpsc::UnboundedSender<PcEvent>,
    e2ee_ctx: &Arc<Mutex<EncryptionPolicy>>,
) {
    let mut recv_buf = vec![0u8; 2000];
    // Count of `PcEvent`s dropped because `event_tx` (io_loop -> `forward_events`, capacity
    // 256) was full. This is a gap `str0m`'s own `MediaData::contiguous` flag cannot see --
    // `contiguous` reflects RTP-level continuity as decoded by str0m, but a drop here
    // happens strictly after str0m already emitted a complete, contiguous event. If this
    // ever fires, audio/video frames are vanishing between str0m and the playback
    // pipelines without str0m-side loss ever occurring, invisible to the Opus
    // packet-loss-concealment path added for genuine network loss.
    let mut dropped_events: u64 = 0;
    let mut write_pacing = WritePacing::default();
    let mut startup_hold = StartupHold::default();
    let mut diagnostics_reporter = {
        let pc = lock_pc(handle);
        DiagnosticsReporter::new(pc.id.clone(), Arc::clone(&pc.diagnostics), Instant::now())
    };

    loop {
        // Snapshot the E2EE policy for this iteration.
        // EncryptionPolicy::clone() is cheap (Arc::clone inside E2eeContext), and this
        // picks up contexts that were initialized after the I/O loop started.
        let e2ee: EncryptionPolicy = e2ee_ctx.lock().map(|g| g.clone()).unwrap_or_default();

        // Process any pending commands (non-blocking)
        if drain_io_commands(
            &mut cmd_rx,
            handle,
            e2ee.as_context(),
            &mut write_pacing,
            &mut startup_hold,
        ) {
            return;
        }

        // Poll str0m for outputs, decrypt inbound if E2EE is active
        let deadline = {
            let mut pc = lock_pc(handle);
            match peer_connection::poll_once(&mut pc, socket, &mut recv_buf) {
                Ok((events, deadline)) => {
                    for event in events {
                        let Some(event) =
                            maybe_decrypt_event(event, e2ee.as_context(), &pc.diagnostics)
                        else {
                            continue;
                        };
                        // Media is droppable under backpressure; control is not. Splitting
                        // here rather than merging the two channels downstream is what
                        // keeps a media burst from ever being able to starve a control
                        // event of a slot -- there is no shared capacity to contend for.
                        if event.is_media() {
                            if event_tx.try_send(event).is_err() {
                                dropped_events = dropped_events.saturating_add(1);
                                // Throttled, having been written unthrottled on the
                                // assumption that a capacity of 256 meant it could not fire
                                // under normal load. It fires hundreds of times a second on
                                // an ordinary call with inbound video: the forwarder cannot
                                // drain media as fast as a remote participant produces it.
                                //
                                // The volume was not merely noise. Each occurrence formatted
                                // and wrote a line from inside the I/O loop, slowing the
                                // loop that was already behind, which dropped more events.
                                // A log line that makes its own subject worse is the exact
                                // shape the constitution's "throttle, do not flood" exists
                                // to prevent, and it went in as part of writing that rule.
                                if dropped_events == 1
                                    || dropped_events.is_multiple_of(DROPPED_EVENT_REPORT_EVERY)
                                {
                                    tracing::warn!(
                                        pc_id = %pc.id,
                                        dropped_events,
                                        "inbound media dropped: the forwarder is not keeping up"
                                    );
                                }
                            }
                        } else if control_tx.send(event).is_err() {
                            // Only fails when `forward_events` has already returned (the
                            // receiver dropped), which only happens after this connection
                            // was removed -- nothing downstream is listening to lose this
                            // event *to*, so it is not a loss in the sense this split
                            // exists to prevent.
                            tracing::debug!(
                                pc_id = %pc.id,
                                "control event undelivered: forward_events already exited"
                            );
                        }
                    }
                    deadline
                }
                Err(e) => {
                    tracing::error!(error = %e, "peer connection failed");
                    return;
                }
            }
        };

        diagnostics_reporter.tick(Instant::now());

        // Wait for UDP data or timeout
        let wait = deadline
            .saturating_duration_since(Instant::now())
            .max(Duration::from_millis(1));
        let wait = wait.min(Duration::from_millis(20)); // Cap at 20ms for responsiveness

        if !recv_phase(handle, socket, &mut recv_buf, wait) {
            return;
        }
    }
}

// ---------------------------------------------------------------------------------------
// elementium_platform::CallMediaBackend over LiveKit signalling and str0m.
// ---------------------------------------------------------------------------------------

use elementium_platform::{BoxFuture, call_media as platform, codec as platform_codec};

/// How long [`LiveKitCallMedia::connect`] waits for the SFU before reporting
/// [`platform::ConnectError::TimedOut`]: the websocket handshake plus the join response.
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// Joins an SFU through [`LiveKitRoom`] and hands back a [`platform::MediaSession`].
pub struct LiveKitCallMedia {
    connect_timeout: Duration,
    e2ee: elementium_e2ee::E2eeOptions,
}

impl Default for LiveKitCallMedia {
    fn default() -> Self {
        Self::new(DEFAULT_CONNECT_TIMEOUT)
    }
}

impl LiveKitCallMedia {
    #[must_use]
    pub fn new(connect_timeout: Duration) -> Self {
        Self {
            connect_timeout,
            e2ee: elementium_e2ee::E2eeOptions::default(),
        }
    }

    /// Use `options` for the frame key ring of every session this backend joins.
    #[must_use]
    pub fn with_e2ee_options(mut self, options: elementium_e2ee::E2eeOptions) -> Self {
        self.e2ee = options;
        self
    }
}

/// Which [`platform::ConnectError`] a failed [`LiveKitRoom::connect`] is.
///
/// Only a rejected handshake says anything about the grant: the SFU answering the
/// websocket upgrade with 401 or 403 is the token being refused. A transport-level failure
/// (TCP, TLS) means the SFU was not reached. Everything else -- a malformed URL, a socket
/// closed before the join response, a bad HTTP status that is not an auth failure -- is the
/// signalling exchange going wrong, and keeps its cause.
fn map_connect_error(url: &str, err: crate::error::WebRtcError) -> platform::ConnectError {
    use crate::error::{SignalingError, WebRtcError};
    use crate::livekit::SignalError;
    use tokio_tungstenite::tungstenite::Error as WsError;

    enum Kind {
        Unauthorized,
        Unreachable,
        TimedOut,
        Signalling,
    }
    let kind = match &err {
        WebRtcError::Timeout(_) => Kind::TimedOut,
        WebRtcError::Signaling(SignalingError {
            source: SignalError::Handshake(ws),
            ..
        }) => match &**ws {
            WsError::Http(resp) if matches!(resp.status().as_u16(), 401 | 403) => {
                Kind::Unauthorized
            }
            WsError::Io(_) | WsError::Tls(_) => Kind::Unreachable,
            _ => Kind::Signalling,
        },
        _ => Kind::Signalling,
    };
    match kind {
        Kind::Unauthorized => platform::ConnectError::Unauthorized,
        Kind::TimedOut => platform::ConnectError::TimedOut {
            url: url.to_owned(),
        },
        Kind::Unreachable => platform::ConnectError::Unreachable {
            url: url.to_owned(),
            source: Box::new(err),
        },
        Kind::Signalling => platform::ConnectError::Signalling {
            source: Box::new(err),
        },
    }
}

impl platform::CallMediaBackend for LiveKitCallMedia {
    fn capabilities(&self) -> platform::CallMediaCaps {
        platform::CallMediaCaps {
            frame_e2ee: true,
            screen_share: true,
        }
    }

    fn connect(
        &self,
        sfu: platform::SfuGrant,
    ) -> BoxFuture<'_, Result<Box<dyn platform::MediaSession>, platform::ConnectError>> {
        Box::pin(async move {
            let ctx = E2eeContext::new(self.e2ee.clone());
            let attempt = LiveKitRoom::connect(
                &sfu.url,
                &sfu.token,
                elementium_types::CorrelationId::new(),
                EncryptionPolicy::Encrypted(ctx.clone()),
            );
            let (room, events) = match tokio::time::timeout(self.connect_timeout, attempt).await {
                Err(_elapsed) => {
                    return Err(platform::ConnectError::TimedOut { url: sfu.url });
                }
                Ok(Err(e)) => return Err(map_connect_error(&sfu.url, e)),
                Ok(Ok(joined)) => joined,
            };
            ctx.set_local_identity(&room.local_identity);
            let session: Box<dyn platform::MediaSession> =
                Box::new(LiveKitMediaSession::new(room, events, ctx));
            Ok(session)
        })
    }
}

/// Video written before its track's codec is known: what every peer decodes.
const DEFAULT_VIDEO_CODEC: elementium_codec::VideoCodec = elementium_codec::VideoCodec::Vp8;

/// The codec to publish a video track in: H.264 when this machine encodes it in hardware
/// and the SFU allows it, otherwise VP8.
///
/// Only those two, because they are what the app's encoders produce; a hardware AV1 encoder
/// ranked first is passed over for the H.264 behind it. Fixed for the track's life: the SFU
/// is told the codec when the track is added, so an encoder that later fails to start falls
/// back to software H.264, never to VP8.
fn publish_codec(
    width: u32,
    height: u32,
    server_allows: &[elementium_codec::VideoCodec],
) -> elementium_codec::VideoCodec {
    use elementium_codec::VideoCodec;
    let hardware_h264 =
        elementium_codec::hardware::best_backend(VideoCodec::H264, width, height).is_hardware();
    choose_publish_codec(hardware_h264, server_allows)
}

/// The codec a caller that already holds encoded video may publish in: its own, when the SFU
/// allows it, else `None`. There is no fallback here on purpose: the frames exist in that codec
/// only, so publishing another would announce video nobody can decode. The caller transcodes.
fn dictated_publish_codec(
    dictated: platform_codec::VideoCodec,
    server_allows: &[elementium_codec::VideoCodec],
) -> Option<elementium_codec::VideoCodec> {
    let codec = from_platform_codec(dictated)?;
    (server_allows.is_empty() || server_allows.contains(&codec)).then_some(codec)
}

/// The codec this client can send for a platform codec; `None` for one it has no sender for.
const fn from_platform_codec(
    codec: platform_codec::VideoCodec,
) -> Option<elementium_codec::VideoCodec> {
    match codec {
        platform_codec::VideoCodec::Vp8 => Some(elementium_codec::VideoCodec::Vp8),
        platform_codec::VideoCodec::H264 => Some(elementium_codec::VideoCodec::H264),
        platform_codec::VideoCodec::Av1 => Some(elementium_codec::VideoCodec::Av1),
        platform_codec::VideoCodec::Vp9 => None,
    }
}

/// [`publish_codec`] with the hardware probe taken out, so it can be tested.
fn choose_publish_codec(
    hardware_h264: bool,
    server_allows: &[elementium_codec::VideoCodec],
) -> elementium_codec::VideoCodec {
    use elementium_codec::VideoCodec;
    let allowed = |codec| server_allows.is_empty() || server_allows.contains(&codec);
    if hardware_h264 && allowed(VideoCodec::H264) {
        VideoCodec::H264
    } else {
        VideoCodec::Vp8
    }
}

const fn to_platform_codec(codec: elementium_codec::VideoCodec) -> platform_codec::VideoCodec {
    match codec {
        elementium_codec::VideoCodec::Vp8 => platform_codec::VideoCodec::Vp8,
        elementium_codec::VideoCodec::H264 => platform_codec::VideoCodec::H264,
        elementium_codec::VideoCodec::Av1 => platform_codec::VideoCodec::Av1,
    }
}

/// The size announced in `AddTrack`, which goes out before the first frame exists: the most
/// the app's encoders send for the track (see `media_pipeline`'s profiles). The encoder
/// reports the real size through [`platform::MediaWriter::announce_video_size`] and the room
/// corrects the SFU with `UpdateVideoTrack`.
const fn initial_video_size(track: platform::TrackKind) -> (u32, u32) {
    match track {
        platform::TrackKind::Screen => (1920, 1080),
        platform::TrackKind::Camera
        | platform::TrackKind::Microphone
        | platform::TrackKind::ScreenAudio => (1280, 720),
    }
}

struct SessionState {
    room: Option<LiveKitRoom>,
    events: mpsc::UnboundedReceiver<crate::livekit::RoomEvent>,
    /// `LiveKit` identities currently in the room, from the room's own events.
    participants: std::collections::HashSet<String>,
    speakers: Speakers,
    published: HashMap<platform::TrackId, MediaTrackKey>,
    /// The room reported its signalling connection as gone. `stats` then says `Ended`, which
    /// is how the call layer learns it must reconnect.
    connection_lost: bool,
    /// `LiveKit` identity -> the member it belongs to, from the call memberships. Clients that
    /// join under a hashed identity (MSC4195) are only found through this; a `user:device`
    /// identity needs no entry.
    aliases: HashMap<String, platform::ParticipantId>,
}

impl SessionState {
    /// Fold the room events seen since the last call into `participants`.
    fn drain_events(&mut self) {
        use crate::livekit::RoomEvent;
        while let Ok(event) = self.events.try_recv() {
            match event {
                RoomEvent::ParticipantJoined { identity, sid, .. } => {
                    self.speakers.joined(sid, identity.clone());
                    self.participants.insert(identity);
                }
                RoomEvent::ParticipantLeft { identity, sid, .. } => {
                    self.speakers.left(&sid);
                    self.participants.remove(&identity);
                }
                RoomEvent::ActiveSpeakersChanged { speakers, .. } => {
                    self.speakers.changed(&speakers);
                }
                RoomEvent::ConnectionStateChanged { state, .. } if state == "disconnected" => {
                    self.speakers.silence();
                    self.connection_lost = true;
                }
                _ => {}
            }
        }
    }
}

/// Who is speaking, by participant sid, folded from the SFU's speaker changes. The sids are
/// mapped to identities through the joins seen, this device's own included.
#[derive(Debug, Default)]
struct Speakers {
    identities: HashMap<String, String>,
    speaking: std::collections::HashSet<String>,
}

impl Speakers {
    fn joined(&mut self, sid: String, identity: String) {
        self.identities.insert(sid, identity);
    }

    fn left(&mut self, sid: &str) {
        self.identities.remove(sid);
        self.speaking.remove(sid);
    }

    fn changed(&mut self, changes: &[crate::livekit::SpeakerChange]) {
        for change in changes {
            if !self.identities.contains_key(&change.sid) {
                tracing::debug!(sid = %change.sid, "a speaker change names a sid with no join");
            }
            if change.active {
                self.speaking.insert(change.sid.clone());
            } else {
                self.speaking.remove(&change.sid);
            }
        }
    }

    fn silence(&mut self) {
        self.speaking.clear();
    }

    /// The speaking devices whose sid has a known identity; a sid with none is left out,
    /// never guessed.
    fn now(
        &self,
        aliases: &HashMap<String, platform::ParticipantId>,
    ) -> Vec<platform::ParticipantId> {
        self.speaking
            .iter()
            .filter_map(|sid| self.identities.get(sid))
            .map(|identity| participant_named(aliases, identity))
            .collect()
    }
}

/// A joined `LiveKit` room seen as a [`platform::MediaSession`].
pub struct LiveKitMediaSession {
    state: Mutex<SessionState>,
    e2ee: E2eeContext,
    /// Outside `state` so reading a slot never waits on the session lock.
    video: Arc<crate::livekit::RemoteVideoRouter>,
    /// Asks the SFU for a remote screen share only while it is watched.
    shares: crate::livekit::room::ShareSubscriptions,
    writer: Arc<LiveKitWriter>,
}

/// Hands encoded frames to the room's media forwarder without waiting for it.
struct LiveKitWriter {
    media: mpsc::Sender<IoCommand>,
    keyframes: Arc<platform::KeyframeRequests>,
    sizes: crate::livekit::room::VideoSizeAnnouncer,
    /// The codec each video track was published with; a track not in it writes VP8.
    codecs: Mutex<HashMap<MediaTrackKey, elementium_codec::VideoCodec>>,
    /// The connection the tracks are sent on, asked whether a track's section is answered.
    /// `None` only for a writer with no connection behind it, which says every track is ready.
    publisher: Option<crate::peer_connection::PeerConnectionHandle>,
}

impl LiveKitWriter {
    fn codec_of(&self, key: MediaTrackKey) -> elementium_codec::VideoCodec {
        self.codecs
            .lock()
            .ok()
            .and_then(|codecs| codecs.get(&key).copied())
            .unwrap_or(DEFAULT_VIDEO_CODEC)
    }

    fn published_as(&self, key: MediaTrackKey, codec: elementium_codec::VideoCodec) {
        if let Ok(mut codecs) = self.codecs.lock() {
            codecs.insert(key, codec);
        }
    }
}

impl platform::MediaWriter for LiveKitWriter {
    fn write(
        &self,
        track: platform::TrackKind,
        media: PlaintextMedia,
    ) -> Result<(), platform::WriteError> {
        let key = track_key(track);
        let command = if publishes_video(key) {
            // Same codec `publish` declared to the SFU.
            IoCommand::WriteVideo(key, media, self.codec_of(key))
        } else {
            IoCommand::WriteAudio(key, media)
        };
        self.media.try_send(command).map_err(|error| match error {
            mpsc::error::TrySendError::Full(_) => platform::WriteError::Full,
            mpsc::error::TrySendError::Closed(_) => platform::WriteError::Closed,
        })
    }

    fn take_keyframe_request(&self, track: platform::TrackKind) -> bool {
        self.keyframes.take(track)
    }

    fn video_ready(&self, track: platform::TrackKind) -> bool {
        let key = track_key(track);
        let codec = self.codec_of(key);
        // A poisoned lock ends the call elsewhere; holding frames for it would only hide that.
        let Some(publisher) = &self.publisher else {
            return true;
        };
        let Ok(mut pc) = publisher.lock() else {
            return true;
        };
        crate::peer_connection::can_write_video(&mut pc, key, codec)
    }

    fn announce_video_size(&self, track: platform::TrackKind, width: u32, height: u32) {
        let key = track_key(track);
        if !publishes_video(key) {
            return;
        }
        if let Err(error) = self.sizes.announce(key, width, height) {
            tracing::warn!(%error, ?track, "could not report a video size to the SFU");
        }
    }

    fn video_codec(&self, track: platform::TrackKind) -> platform_codec::VideoCodec {
        to_platform_codec(self.codec_of(track_key(track)))
    }
}

/// How the frame key ring names a participant: the `LiveKit` identity Element Call uses.
fn identity_of(participant: &platform::ParticipantId) -> String {
    format!("{}:{}", participant.user_id, participant.device_id)
}

/// The participant an [`identity_of`] names. A Matrix user id holds a `:` itself, so the
/// device is what follows the last one.
fn participant_of(identity: &str) -> platform::ParticipantId {
    let (user_id, device_id) = identity.rsplit_once(':').unwrap_or((identity, ""));
    platform::ParticipantId {
        user_id: user_id.to_owned(),
        device_id: device_id.to_owned(),
    }
}

/// The participant a room identity names: the member a membership gave it to, else the
/// [`participant_of`] reading of `user:device`.
fn participant_named(
    aliases: &HashMap<String, platform::ParticipantId>,
    identity: &str,
) -> platform::ParticipantId {
    aliases
        .get(identity)
        .cloned()
        .unwrap_or_else(|| participant_of(identity))
}

/// The identity `participant` is in the room under, if they are: `user:device`, else one of
/// the aliases their memberships name.
fn room_identity(
    participants: &std::collections::HashSet<String>,
    aliases: &HashMap<String, platform::ParticipantId>,
    participant: &platform::ParticipantId,
) -> Option<String> {
    let plain = identity_of(participant);
    if participants.contains(&plain) {
        return Some(plain);
    }
    aliases
        .iter()
        .filter(|(identity, member)| *member == participant && participants.contains(*identity))
        .map(|(identity, _)| identity.clone())
        .min()
}

/// Whether `key` is sent as a video track, which needs a codec and a size, rather than audio.
fn publishes_video(key: MediaTrackKey) -> bool {
    key.kind() == elementium_types::TrackKind::Video
}

/// The track id for subscribing to `track` of `participant`, or why there is none.
///
/// `participants` is the set of `LiveKit` identities the room reports as present. The id
/// carries the identity the room uses, which the frame router keys slots by.
fn subscribed_track(
    participants: &std::collections::HashSet<String>,
    aliases: &HashMap<String, platform::ParticipantId>,
    participant: platform::ParticipantId,
    track: platform::TrackKind,
) -> Result<platform::TrackId, platform::SessionError> {
    let Some(identity) = room_identity(participants, aliases, &participant) else {
        return Err(platform::SessionError::ParticipantNotFound { participant });
    };
    // The room joins with `auto_subscribe=true`, so the SFU already forwards
    // every track; this names the one the caller wants.
    Ok(platform::TrackId(format!(
        "{identity}/{}",
        track_key(track).cid_suffix()
    )))
}

/// The identity and video source a [`subscribed_track`] id names; `None` for ids that
/// carry no video (audio, or not an id this session handed out).
fn frame_slot_key(track_id: &platform::TrackId) -> Option<(&str, elementium_types::TrackSource)> {
    let (identity, suffix) = track_id.0.rsplit_once('/')?;
    [MediaTrackKey::camera(), MediaTrackKey::screen_share()]
        .into_iter()
        .find(|key| key.cid_suffix() == suffix)
        .map(|key| (identity, key.source()))
}

const fn track_key(track: platform::TrackKind) -> MediaTrackKey {
    match track {
        platform::TrackKind::Camera => MediaTrackKey::camera(),
        platform::TrackKind::Screen => MediaTrackKey::screen_share(),
        platform::TrackKind::Microphone => MediaTrackKey::microphone(),
        platform::TrackKind::ScreenAudio => MediaTrackKey::screen_share_audio(),
    }
}

impl LiveKitMediaSession {
    fn new(
        room: LiveKitRoom,
        events: mpsc::UnboundedReceiver<crate::livekit::RoomEvent>,
        e2ee: E2eeContext,
    ) -> Self {
        let video = room.video_router();
        let shares = room.share_subscriptions();
        let writer = Arc::new(LiveKitWriter {
            media: room.media_sender(),
            keyframes: room.keyframe_requests(),
            sizes: room.video_size_announcer(),
            codecs: Mutex::default(),
            publisher: Some(room.publisher_connection()),
        });
        let mut speakers = Speakers::default();
        speakers.joined(room.local_sid.clone(), room.local_identity.clone());
        for p in room.participants() {
            speakers.joined(p.sid.clone(), p.identity.clone());
        }
        let mut state = SessionState {
            participants: room
                .participants()
                .into_iter()
                .map(|p| p.identity.clone())
                .collect(),
            speakers,
            room: Some(room),
            events,
            published: HashMap::new(),
            connection_lost: false,
            aliases: HashMap::new(),
        };
        state.drain_events();
        Self {
            state: Mutex::new(state),
            e2ee,
            video,
            shares,
            writer,
        }
    }

    /// The participants some room identities name, through the membership aliases.
    fn participants_named(&self, identities: &[String]) -> Vec<platform::ParticipantId> {
        let aliases = self
            .state
            .lock()
            .map(|s| s.aliases.clone())
            .unwrap_or_default();
        identities
            .iter()
            .map(|identity| participant_named(&aliases, identity))
            .collect()
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, SessionState>, platform::SessionError> {
        self.state
            .lock()
            .map_err(|_| platform::SessionError::Transport {
                source: Box::new(crate::error::WebRtcError::LockPoisoned),
            })
    }
}

impl Drop for LiveKitMediaSession {
    /// Leave the room. `Drop` cannot await, so the disconnect runs on the ambient runtime
    /// if there is one; without one the sockets close with the room's own drop.
    fn drop(&mut self) {
        let room = self.state.get_mut().ok().and_then(|s| s.room.take());
        if let (Some(mut room), Ok(handle)) = (room, tokio::runtime::Handle::try_current()) {
            handle.spawn(async move { room.disconnect().await });
        }
    }
}

impl platform::MediaSession for LiveKitMediaSession {
    fn publish(
        &self,
        track: platform::TrackKind,
    ) -> BoxFuture<'_, Result<platform::TrackId, platform::SessionError>> {
        self.publish_with(track, platform::PublishSpec::default())
    }

    fn publish_with(
        &self,
        track: platform::TrackKind,
        spec: platform::PublishSpec,
    ) -> BoxFuture<'_, Result<platform::TrackId, platform::SessionError>> {
        Box::pin(async move {
            let key = track_key(track);
            let mut state = self.lock()?;
            let room = state.room.as_mut().ok_or(platform::SessionError::Closed)?;
            let sent = if publishes_video(key) {
                let (width, height) = spec.size.unwrap_or_else(|| initial_video_size(track));
                let codec = match spec.codec {
                    None => publish_codec(width, height, room.publish_codecs()),
                    Some(dictated) => dictated_publish_codec(dictated, room.publish_codecs())
                        .ok_or(platform::SessionError::CodecNotAllowed { codec: dictated })?,
                };
                tracing::info!(
                    ?track,
                    codec = codec.sdp_name(),
                    dictated = spec.codec.is_some(),
                    "publishing video"
                );
                room.publish_video_track(key, codec, width, height)
                    .map(|()| Some(codec))
            } else {
                room.publish_track(key).map(|()| None)
            };
            let codec = sent.map_err(|e| platform::SessionError::Transport {
                source: Box::new(e),
            })?;
            if let Some(codec) = codec {
                // Before `publish` returns, so the encoder, which starts after, asks and is
                // told the codec the SFU was.
                self.writer.published_as(key, codec);
            }
            let id = platform::TrackId(key.cid_suffix());
            state.published.insert(id.clone(), key);
            drop(state);
            Ok(id)
        })
    }

    fn unpublish(
        &self,
        track_id: platform::TrackId,
    ) -> BoxFuture<'_, Result<(), platform::SessionError>> {
        Box::pin(async move {
            let mut state = self.lock()?;
            let Some(&key) = state.published.get(&track_id) else {
                return Err(platform::SessionError::TrackNotFound { track_id });
            };
            let room = state.room.as_ref().ok_or(platform::SessionError::Closed)?;
            // Unpublished, not muted: a muted track stays listed to every other participant,
            // and a screen share stopped that way stayed on their stages, black. The capture
            // side stops writing when its source is stopped.
            room.unpublish_track(key)
                .map_err(|e| platform::SessionError::Transport {
                    source: Box::new(e),
                })?;
            state.published.remove(&track_id);
            drop(state);
            Ok(())
        })
    }

    fn subscribe(
        &self,
        participant: platform::ParticipantId,
        track: platform::TrackKind,
    ) -> BoxFuture<'_, Result<platform::TrackId, platform::SessionError>> {
        Box::pin(async move {
            let mut state = self.lock()?;
            if state.room.is_none() {
                return Err(platform::SessionError::Closed);
            }
            state.drain_events();
            let result = subscribed_track(&state.participants, &state.aliases, participant, track);
            drop(state);
            result
        })
    }

    fn set_frame_key(
        &self,
        participant: platform::ParticipantId,
        index: u8,
        key: platform::FrameKey,
    ) -> Result<(), platform::SessionError> {
        if key.expose().is_empty() {
            return Err(platform::SessionError::KeyRejected { index });
        }
        self.e2ee
            .set_key(&identity_of(&participant), index, key.expose());
        Ok(())
    }

    fn frame_slot(&self, track_id: &platform::TrackId) -> Option<platform::FrameSlot> {
        let (identity, source) = frame_slot_key(track_id)?;
        Some(self.video.slot(identity, source))
    }

    fn media_writer(&self) -> Option<Arc<dyn platform::MediaWriter>> {
        let writer: Arc<dyn platform::MediaWriter> = self.writer.clone();
        Some(writer)
    }

    fn active_speakers(&self) -> Vec<platform::ParticipantId> {
        // A poisoned lock is reported by every other call; here it reads as nobody speaking.
        self.state.lock().map_or_else(
            |_| Vec::new(),
            |mut state| {
                state.drain_events();
                state.speakers.now(&state.aliases)
            },
        )
    }

    fn screen_sharers(&self) -> Vec<platform::ParticipantId> {
        self.participants_named(&self.video.screen_sharers())
    }

    fn camera_senders(&self) -> Option<Vec<platform::ParticipantId>> {
        Some(self.participants_named(&self.video.camera_senders()))
    }

    fn microphone_senders(&self) -> Option<Vec<platform::ParticipantId>> {
        Some(self.participants_named(&self.video.microphone_senders()))
    }

    fn on_sfu(&self, participant: &platform::ParticipantId) -> Option<bool> {
        let mut state = self.state.lock().ok()?;
        state.room.as_ref()?;
        state.drain_events();
        Some(room_identity(&state.participants, &state.aliases, participant).is_some())
    }

    fn set_participant_identities(&self, identities: Vec<(String, platform::ParticipantId)>) {
        let aliases: HashMap<String, platform::ParticipantId> = identities
            .into_iter()
            .filter(|(identity, member)| *identity != identity_of(member))
            .collect();
        let users = aliases
            .iter()
            .map(|(identity, member)| (identity.clone(), member.user_id.clone()))
            .collect();
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        if state.aliases == aliases {
            return;
        }
        for (identity, member) in &aliases {
            if !state.aliases.contains_key(identity) {
                tracing::info!(
                    %identity,
                    user_id = %member.user_id,
                    device_id = %member.device_id,
                    "a call member joins the SFU under a hashed identity"
                );
            }
        }
        state.aliases = aliases;
        drop(state);
        self.video.set_identity_users(users);
        self.shares.sync();
    }

    fn set_volume(&self, user_id: &str, gain: f32) {
        self.video.set_volume(user_id, gain);
    }

    fn set_share_audio_heard(&self, user_id: &str, heard: bool) {
        self.video.set_share_audio_heard(user_id, heard);
        self.shares.sync();
    }

    fn set_share_volume(&self, user_id: &str, gain: f32) {
        self.video.set_share_volume(user_id, gain);
    }

    fn stats(&self) -> platform::TransportStats {
        // Inbound counts come from the subscriber loop; outbound ones from the app's
        // media pipeline. Fields nobody measures stay `None` or zero rather than guessed.
        let inbound = self
            .video
            .inbound_tracks()
            .iter()
            .map(inbound_stats)
            .collect();
        let (state, participants) =
            self.state
                .lock()
                .map_or((platform::CallState::Ended, 0), |mut s| {
                    s.drain_events();
                    let state = if s.room.is_some() && !s.connection_lost {
                        platform::CallState::Connected
                    } else {
                        platform::CallState::Ended
                    };
                    (state, s.participants.len())
                });
        platform::TransportStats {
            call: platform::CallStats {
                state,
                participants: u32::try_from(participants).unwrap_or(u32::MAX),
                ..platform::CallStats::default()
            },
            inbound,
            ..platform::TransportStats::default()
        }
    }
}

/// One inbound track as the platform reports it. An owner the room has not resolved yet is
/// named by its `mid`, never guessed.
fn inbound_stats(track: &crate::livekit::InboundTrack) -> platform::InboundTrackStats {
    let participant = track.identity.as_deref().map_or_else(
        || platform::ParticipantId {
            user_id: "unresolved".to_owned(),
            device_id: track.mid.clone(),
        },
        participant_of,
    );
    platform::InboundTrackStats {
        participant,
        frames_received: track.count.received,
        // Decryption happens in the transport, before the room sees a frame.
        frames_decrypted: track.count.received,
        frames_decoded: track.count.decoded,
        decrypt_failures_no_key: 0,
        decrypt_failures_bad_key: 0,
        keyframe_requests_sent: 0,
        fps_shown: None,
        jitter_ms: None,
        packet_loss_pct: None,
        playout_underruns: None,
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod media_writer_tests {
    use super::{IoCommand, LiveKitWriter};
    use elementium_codec::VideoCodec;
    use elementium_platform::call_media::{KeyframeRequests, MediaWriter, TrackKind, WriteError};
    use elementium_types::{MediaTrackKey, PlaintextMedia};
    use std::sync::Arc;
    use tokio::sync::mpsc;

    fn media() -> PlaintextMedia {
        PlaintextMedia::from_encoder(vec![7; 20])
    }

    #[test]
    fn audio_goes_to_the_microphone_track_and_video_in_the_published_codec() {
        let (tx, mut rx) = mpsc::channel(4);
        let writer = LiveKitWriter {
            media: tx,
            keyframes: Arc::default(),
            sizes: crate::livekit::room::VideoSizeAnnouncer::for_test().0,
            codecs: std::sync::Mutex::default(),
            publisher: None,
        };
        writer.write(TrackKind::Microphone, media()).expect("room");
        writer.write(TrackKind::Camera, media()).expect("room");

        assert!(matches!(
            rx.try_recv(),
            Ok(IoCommand::WriteAudio(key, _)) if key == MediaTrackKey::microphone()
        ));
        assert!(matches!(
            rx.try_recv(),
            Ok(IoCommand::WriteVideo(key, _, VideoCodec::Vp8)) if key == MediaTrackKey::camera()
        ));
    }

    /// A track published as H.264 is written, and reported to its encoder, as H.264; the
    /// other video track stays VP8.
    #[test]
    fn video_is_written_in_the_codec_its_track_was_published_with() {
        let (tx, mut rx) = mpsc::channel(4);
        let writer = LiveKitWriter {
            media: tx,
            keyframes: Arc::default(),
            sizes: crate::livekit::room::VideoSizeAnnouncer::for_test().0,
            codecs: std::sync::Mutex::default(),
            publisher: None,
        };
        writer.published_as(MediaTrackKey::screen_share(), VideoCodec::H264);
        assert_eq!(
            writer.video_codec(TrackKind::Screen),
            elementium_platform::codec::VideoCodec::H264
        );
        assert_eq!(
            writer.video_codec(TrackKind::Camera),
            elementium_platform::codec::VideoCodec::Vp8
        );
        writer.write(TrackKind::Screen, media()).expect("room");
        writer.write(TrackKind::Camera, media()).expect("room");
        assert!(matches!(
            rx.try_recv(),
            Ok(IoCommand::WriteVideo(_, _, VideoCodec::H264))
        ));
        assert!(matches!(
            rx.try_recv(),
            Ok(IoCommand::WriteVideo(_, _, VideoCodec::Vp8))
        ));
    }

    #[test]
    fn h264_is_published_only_with_a_hardware_encoder_and_the_sfus_leave() {
        use super::choose_publish_codec;
        assert_eq!(choose_publish_codec(true, &[]), VideoCodec::H264);
        assert_eq!(
            choose_publish_codec(true, &[VideoCodec::Vp8, VideoCodec::H264]),
            VideoCodec::H264
        );
        assert_eq!(
            choose_publish_codec(true, &[VideoCodec::Vp8]),
            VideoCodec::Vp8
        );
        assert_eq!(choose_publish_codec(false, &[]), VideoCodec::Vp8);
        assert_eq!(
            choose_publish_codec(false, &[VideoCodec::H264]),
            VideoCodec::Vp8
        );
    }

    /// A caller that already holds encoded video (OBS over WHIP) dictates the codec. It is
    /// used when the SFU allows it, whatever the hardware probe says, and refused otherwise:
    /// publishing anything else would announce a codec the frames are not in.
    #[test]
    fn a_dictated_codec_is_used_only_when_the_sfu_allows_it() {
        use super::dictated_publish_codec;
        use elementium_platform::codec::VideoCodec as Platform;
        assert_eq!(
            dictated_publish_codec(Platform::H264, &[]),
            Some(VideoCodec::H264)
        );
        assert_eq!(
            dictated_publish_codec(Platform::H264, &[VideoCodec::Vp8, VideoCodec::H264]),
            Some(VideoCodec::H264)
        );
        assert_eq!(
            dictated_publish_codec(Platform::H264, &[VideoCodec::Vp8]),
            None
        );
        assert_eq!(
            dictated_publish_codec(Platform::Vp9, &[]),
            None,
            "no VP9 sender"
        );
    }

    /// A video size reaches the SFU as an update for the video track; audio has no size.
    #[test]
    fn a_video_size_is_announced_and_an_audio_one_is_ignored() {
        use crate::livekit::room::VideoSizeAnnouncer;
        let (sizes, mut requests, state) = VideoSizeAnnouncer::for_test();
        state
            .lock()
            .expect("lock")
            .confirm_for_test(MediaTrackKey::camera(), "TR_9");
        let writer = LiveKitWriter {
            media: mpsc::channel(1).0,
            keyframes: Arc::default(),
            sizes,
            codecs: std::sync::Mutex::default(),
            publisher: None,
        };
        writer.announce_video_size(TrackKind::Microphone, 640, 360);
        assert!(requests.try_recv().is_err());
        writer.announce_video_size(TrackKind::Camera, 320, 240);
        let sent = requests.try_recv().expect("an update");
        assert!(matches!(
            sent.message,
            Some(livekit_protocol::signal_request::Message::UpdateVideoTrack(u))
                if (u.track_sid.as_str(), u.width, u.height) == ("TR_9", 320, 240)
        ));
    }

    #[test]
    fn the_writer_hands_out_a_keyframe_ask_the_transport_latched() {
        let keyframes = Arc::<KeyframeRequests>::default();
        let writer = LiveKitWriter {
            media: mpsc::channel(1).0,
            keyframes: Arc::clone(&keyframes),
            sizes: crate::livekit::room::VideoSizeAnnouncer::for_test().0,
            codecs: std::sync::Mutex::default(),
            publisher: None,
        };
        assert!(!writer.take_keyframe_request(TrackKind::Camera));
        keyframes.request(TrackKind::Camera);
        assert!(writer.take_keyframe_request(TrackKind::Camera));
        assert!(!writer.take_keyframe_request(TrackKind::Camera));
    }

    /// Publishing returns when the track is offered, and a frame written before the answer
    /// is lost. The writer says so, so a source that cannot remake its keyframe holds it.
    #[test]
    fn a_video_track_is_ready_only_once_its_section_is_answered() {
        use crate::peer_connection::{
            TransceiverInfo, create_answer, create_offer, create_peer_connection,
            set_remote_description,
        };
        let publisher = Arc::new(std::sync::Mutex::new(create_peer_connection(
            "ready-offerer".to_owned(),
        )));
        let writer = LiveKitWriter {
            media: mpsc::channel(1).0,
            keyframes: Arc::default(),
            sizes: crate::livekit::room::VideoSizeAnnouncer::for_test().0,
            codecs: std::sync::Mutex::default(),
            publisher: Some(Arc::clone(&publisher)),
        };
        writer.published_as(MediaTrackKey::screen_share(), VideoCodec::H264);
        assert!(!writer.video_ready(TrackKind::Screen), "not offered yet");

        let sections = [TransceiverInfo::from_js(
            "video",
            Some("sendonly"),
            None,
            Some("screen_share"),
        )];
        let offer = {
            let mut pc = publisher.lock().expect("pc");
            create_offer(&mut pc, &[], &sections).expect("offer")
        };
        assert!(
            !writer.video_ready(TrackKind::Screen),
            "offered, and the far end has not answered"
        );

        let mut far_end = create_peer_connection("ready-answerer".to_owned());
        set_remote_description(&mut far_end, &offer).expect("the far end takes the offer");
        let answer = create_answer(&mut far_end).expect("answer");
        {
            let mut pc = publisher.lock().expect("pc");
            set_remote_description(&mut pc, &answer).expect("answered");
        }
        assert!(writer.video_ready(TrackKind::Screen));
        assert!(
            !writer.video_ready(TrackKind::Camera),
            "the camera was never offered"
        );
    }

    #[test]
    fn a_full_queue_reports_full_and_a_gone_forwarder_reports_closed() {
        let (tx, rx) = mpsc::channel(1);
        let writer = LiveKitWriter {
            media: tx,
            keyframes: Arc::default(),
            sizes: crate::livekit::room::VideoSizeAnnouncer::for_test().0,
            codecs: std::sync::Mutex::default(),
            publisher: None,
        };
        writer.write(TrackKind::Microphone, media()).expect("room");
        assert_eq!(
            writer.write(TrackKind::Microphone, media()),
            Err(WriteError::Full)
        );
        drop(rx);
        assert_eq!(
            writer.write(TrackKind::Microphone, media()),
            Err(WriteError::Closed)
        );
    }
}

#[cfg(test)]
mod outbound_video_counting_tests {
    use super::handle_write_video;
    use crate::peer_connection::{PeerConnectionHandle, create_peer_connection};
    use elementium_codec::VideoCodec;
    use elementium_e2ee::{E2eeContext, E2eeOptions};
    use elementium_types::{MediaTrackKey, PlaintextMedia};
    use std::sync::{Arc, Mutex};

    fn handle() -> PeerConnectionHandle {
        Arc::new(Mutex::new(create_peer_connection("pc-test".to_owned())))
    }

    fn snapshot(handle: &PeerConnectionHandle) -> crate::video_pipeline::OutboundVideoSnapshot {
        handle
            .lock()
            .map(|pc| pc.diagnostics.outbound(MediaTrackKey::camera()).snapshot())
            .unwrap_or_default()
    }

    #[test]
    fn a_write_the_connection_refuses_is_a_write_failure() {
        let handle = handle();
        // No m-line has been negotiated, so the write has nowhere to go.
        handle_write_video(
            &handle,
            None,
            MediaTrackKey::camera(),
            PlaintextMedia::from_encoder(vec![0x10; 32]),
            VideoCodec::Vp8,
        );

        let s = snapshot(&handle);
        assert_eq!(s.write_failures, 1);
        assert_eq!(s.encrypt_failures, 0);
        assert_eq!(s.frames_written, 0);
    }

    #[test]
    fn a_frame_that_cannot_be_encrypted_is_an_encrypt_failure() {
        let handle = handle();
        let no_keys = E2eeContext::new(E2eeOptions::default());
        handle_write_video(
            &handle,
            Some(&no_keys),
            MediaTrackKey::camera(),
            PlaintextMedia::from_encoder(vec![0x10; 32]),
            VideoCodec::Vp8,
        );

        let s = snapshot(&handle);
        assert_eq!(s.encrypt_failures, 1);
        assert_eq!(s.write_failures, 0, "it never reached the writer");
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod call_diagnostics_tests {
    use super::{DIAGNOSTICS_INTERVAL, DiagnosticsReporter};
    use crate::video_pipeline::{DecryptFailure, PcDiagnostics};
    use elementium_observability_test::LogCapture;
    use elementium_types::MediaTrackKey;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    fn lines(capture: &LogCapture) -> Vec<elementium_observability_test::CapturedEvent> {
        capture
            .events()
            .into_iter()
            .filter(|e| e.message() == Some("call-diagnostics"))
            .collect()
    }

    fn populated() -> Arc<PcDiagnostics> {
        let diagnostics = Arc::new(PcDiagnostics::default());
        let camera = diagnostics.outbound(MediaTrackKey::camera());
        let t0 = Instant::now();
        for _ in 0..300 {
            camera.record_frame_written(t0, false, 1250);
        }
        camera.record_keyframe_request(t0);
        camera.record_frame_written(t0, true, 9000);
        camera.set_encoder_kind("software:vp8");
        let inbound = diagnostics.inbound("4");
        inbound.record_received();
        inbound.record_decrypted();
        inbound.record_decoded();
        inbound.record_decrypt_failure(DecryptFailure::BadKey);
        inbound.record_keyframe_request_sent();
        diagnostics
    }

    #[test]
    fn nothing_is_reported_before_the_interval_has_passed() {
        let t0 = Instant::now();
        let capture = LogCapture::new();
        capture.run(|| {
            let mut reporter = DiagnosticsReporter::new("pc-1".to_owned(), populated(), t0);
            reporter.tick(t0 + (DIAGNOSTICS_INTERVAL / 2));
            std::mem::forget(reporter);
        });
        assert!(lines(&capture).is_empty());
    }

    #[test]
    fn each_track_gets_one_line_when_the_interval_passes() {
        let t0 = Instant::now();
        let capture = LogCapture::new();
        capture.run(|| {
            let mut reporter = DiagnosticsReporter::new("pc-1".to_owned(), populated(), t0);
            reporter.tick(t0 + DIAGNOSTICS_INTERVAL);
            reporter.tick(t0 + DIAGNOSTICS_INTERVAL + Duration::from_secs(1));
            std::mem::forget(reporter);
        });
        let out = lines(&capture);
        assert_eq!(out.len(), 2, "one outbound track, one inbound track, once");

        let outbound = out
            .iter()
            .find(|e| e.field("scope") == Some("outbound_video"));
        let outbound = outbound.expect("an outbound line");
        assert_eq!(outbound.field("pc_id"), Some("pc-1"));
        assert_eq!(outbound.field("track"), Some("camera"));
        assert_eq!(outbound.field("keyframes_written"), Some("1"));
        assert_eq!(outbound.field("keyframe_requests_received"), Some("1"));
        assert_eq!(outbound.field("keyframe_requests_answered"), Some("1"));
        assert_eq!(outbound.field("encoder_kind"), Some("software:vp8"));
        assert_eq!(outbound.field("write_failures"), Some("0"));
        assert_eq!(outbound.field("fps_sent"), Some("30.1"));
        assert_eq!(outbound.field("final_report"), Some("false"));
        assert_eq!(
            outbound.field("frames_captured"),
            None,
            "unwired is absent, not zero"
        );
        assert_eq!(outbound.field("bitrate_target_kbps"), None);

        let inbound = out
            .iter()
            .find(|e| e.field("scope") == Some("inbound_video"));
        let inbound = inbound.expect("an inbound line");
        assert_eq!(inbound.field("mid"), Some("4"));
        assert_eq!(inbound.field("frames_received"), Some("1"));
        assert_eq!(inbound.field("frames_decrypted"), Some("1"));
        assert_eq!(inbound.field("frames_decoded"), Some("1"));
        assert_eq!(inbound.field("decrypt_failures_no_key"), Some("0"));
        assert_eq!(inbound.field("decrypt_failures_bad_key"), Some("1"));
        assert_eq!(inbound.field("keyframe_requests_sent"), Some("1"));
    }

    #[test]
    fn a_second_window_reports_its_own_rate_not_the_whole_call() {
        let t0 = Instant::now();
        let diagnostics = populated();
        let capture = LogCapture::new();
        capture.run(|| {
            let mut reporter =
                DiagnosticsReporter::new("pc-1".to_owned(), Arc::clone(&diagnostics), t0);
            reporter.tick(t0 + DIAGNOSTICS_INTERVAL);
            diagnostics
                .outbound(MediaTrackKey::camera())
                .record_frame_written(t0, false, 100);
            reporter.tick(t0 + DIAGNOSTICS_INTERVAL * 2);
            std::mem::forget(reporter);
        });
        let cameras: Vec<_> = lines(&capture)
            .into_iter()
            .filter(|e| e.field("scope") == Some("outbound_video"))
            .collect();
        assert_eq!(cameras.len(), 2);
        assert_eq!(
            cameras.get(1).and_then(|e| e.field("fps_sent")),
            Some("0.1")
        );
    }

    #[test]
    fn ending_the_connection_reports_once_more_marked_final() {
        let capture = LogCapture::new();
        capture.run(|| {
            drop(DiagnosticsReporter::new(
                "pc-1".to_owned(),
                populated(),
                Instant::now(),
            ));
        });
        let out = lines(&capture);
        assert_eq!(out.len(), 2);
        assert!(out.iter().all(|e| e.field("final_report") == Some("true")));
    }
}

#[cfg(test)]
mod audio_pace_tests {
    use super::{
        AUDIO_PACE_EARLY_BELOW, AUDIO_PACE_MAX_BACKLOG, AudioPaceDecision, decide_audio_pace,
    };
    use std::time::Duration;

    /// Rule 1: a healthy stream, one frame at a time, must take exactly the path it takes
    /// today -- zero backlog is `Send` regardless of how close the gap is, because there is
    /// nothing to pace against. This is the regression this whole design exists not to
    /// cause.
    #[test]
    fn single_frame_in_healthy_stream_is_never_deferred() {
        let decision = decide_audio_pace(true, Duration::from_millis(1), 0, false);
        assert_eq!(decision, AudioPaceDecision::Send);
    }

    /// A frame that would land 1ms after the previous one, with something queued behind it,
    /// is exactly the clumping this pacer exists to smooth out -- `Defer`.
    #[test]
    fn early_frame_with_backlog_is_deferred() {
        let decision = decide_audio_pace(true, Duration::from_millis(1), 1, false);
        assert_eq!(decision, AudioPaceDecision::Defer);
    }

    /// Sanity check on the boundary: a gap right at `AUDIO_PACE_EARLY_BELOW` is not "early"
    /// (the report's own `CLUMPED_BELOW_US` cutoff is exclusive), so this must send.
    #[test]
    fn gap_at_the_early_threshold_is_not_deferred() {
        let decision = decide_audio_pace(true, AUDIO_PACE_EARLY_BELOW, 1, false);
        assert_eq!(decision, AudioPaceDecision::Send);
    }

    /// Rule 2: a frame already flagged late must never be held, no matter how deep the
    /// backlog is -- holding it only adds mouth-to-ear latency without curing the stall that
    /// made it late.
    #[test]
    fn already_late_frame_is_never_deferred_regardless_of_backlog() {
        for backlog_depth in [1, AUDIO_PACE_MAX_BACKLOG, AUDIO_PACE_MAX_BACKLOG + 10] {
            let decision = decide_audio_pace(true, Duration::from_millis(1), backlog_depth, true);
            assert_eq!(
                decision,
                AudioPaceDecision::Send,
                "backlog_depth={backlog_depth} must still send a late frame"
            );
        }
    }

    /// Rule 3: catching up is bounded. Once the backlog is deeper than
    /// `AUDIO_PACE_MAX_BACKLOG`, the pacer must give up and flush rather than defer further,
    /// because holding a growing backlog is worse than letting the burst through.
    #[test]
    fn deep_backlog_gives_up_instead_of_deferring() {
        let decision = decide_audio_pace(
            true,
            Duration::from_millis(1),
            AUDIO_PACE_MAX_BACKLOG + 1,
            false,
        );
        assert_eq!(decision, AudioPaceDecision::GiveUp);
    }

    /// Rule 4: `ELEMENTIUM_AUDIO_PACING=0` disables the pacer entirely. Same inputs that
    /// would otherwise `Defer` must instead `Send`, as if there were no pacer at all.
    #[test]
    fn disabled_pacing_always_sends() {
        let decision = decide_audio_pace(false, Duration::from_millis(1), 1, false);
        assert_eq!(decision, AudioPaceDecision::Send);
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::panic)]
mod socket_setup_tests {
    use super::bind_socket;
    use crate::error::{SocketRole, SocketSetupError, SocketSetupStep};

    /// A genuine bind failure (two sockets fighting over the same fixed address, rather
    /// than the ephemeral `0.0.0.0:0` every real caller uses) must surface as
    /// `SocketSetupError::Bind` naming the role that was being set up, with the real
    /// `io::Error` still attached -- not a formatted string a caller could not match on.
    #[test]
    fn colliding_on_a_fixed_port_is_reported_as_a_bind_failure() {
        let holder = std::net::UdpSocket::bind("127.0.0.1:0").expect("first bind must succeed");
        let addr = holder.local_addr().expect("bound socket has a local addr");

        let result = bind_socket(&addr.to_string(), SocketRole::Publisher);
        assert!(
            matches!(
                result,
                Err(SocketSetupError {
                    role: SocketRole::Publisher,
                    step: SocketSetupStep::Bind,
                    ..
                })
            ),
            "{result:?}"
        );
    }

    /// A clean bind (the common case) must hand back a working socket and its real local
    /// address, not just avoid erroring.
    #[test]
    fn a_clean_bind_reports_its_own_local_address() {
        let (socket, addr) = bind_socket("127.0.0.1:0", SocketRole::Connection)
            .expect("ephemeral bind must succeed");
        assert_eq!(
            socket.local_addr().expect("bound socket has a local addr"),
            addr
        );
    }

    /// `role` and `step` must both reach the message, not just one of them -- a reader
    /// diagnosing a `Transport` with three sockets needs to know which failed and how.
    #[test]
    fn the_role_and_step_both_reach_the_message() {
        let err = SocketSetupError {
            role: SocketRole::Subscriber,
            step: SocketSetupStep::LocalAddr,
            source: std::io::Error::other("simulated"),
        };
        let text = err.to_string();
        assert!(text.contains("subscriber"), "{text}");
        assert!(text.contains("local address lookup"), "{text}");
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod livekit_session_tests {
    use super::platform::CallMediaBackend;
    use super::{
        LiveKitCallMedia, LiveKitMediaSession, LiveKitWriter, SessionState, Speakers, identity_of,
        map_connect_error, participant_of, platform, publishes_video, subscribed_track,
    };
    use crate::error::{SignalingError, SignalingOperation, WebRtcError};
    use crate::livekit::{RoomEvent, SignalError};
    use elementium_e2ee::{E2eeContext, E2eeOptions};
    use elementium_types::{MediaTrackKey, VideoFrame};
    use std::collections::{HashMap, HashSet};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use tokio::sync::mpsc;
    use tokio_tungstenite::tungstenite::{Error as WsError, http::Response};

    fn participant(user: &str, device: &str) -> platform::ParticipantId {
        platform::ParticipantId {
            user_id: user.to_owned(),
            device_id: device.to_owned(),
        }
    }

    fn joined(identity: &str) -> RoomEvent {
        RoomEvent::ParticipantJoined {
            room_id: "room".to_owned(),
            identity: identity.to_owned(),
            sid: format!("PA_{identity}"),
            name: identity.to_owned(),
        }
    }

    fn left(identity: &str) -> RoomEvent {
        RoomEvent::ParticipantLeft {
            room_id: "room".to_owned(),
            identity: identity.to_owned(),
            sid: format!("PA_{identity}"),
        }
    }

    /// A session with no room, so nothing touches a network, and a sender for its events.
    fn roomless_session(
        participants: &[&str],
    ) -> (mpsc::UnboundedSender<RoomEvent>, LiveKitMediaSession) {
        let (tx, events) = mpsc::unbounded_channel();
        let video = Arc::<crate::livekit::RemoteVideoRouter>::default();
        let session = LiveKitMediaSession {
            state: Mutex::new(SessionState {
                room: None,
                events,
                participants: participants.iter().map(|p| (*p).to_owned()).collect(),
                speakers: Speakers::default(),
                published: HashMap::new(),
                connection_lost: false,
                aliases: HashMap::new(),
            }),
            e2ee: E2eeContext::new(E2eeOptions::default()),
            video: Arc::clone(&video),
            shares: crate::livekit::room::ShareSubscriptions::for_test(video).0,
            writer: Arc::new(LiveKitWriter {
                media: mpsc::channel(1).0,
                keyframes: Arc::default(),
                sizes: crate::livekit::room::VideoSizeAnnouncer::for_test().0,
                codecs: std::sync::Mutex::default(),
                publisher: None,
            }),
        };
        (tx, session)
    }

    fn handshake_refused(status: u16) -> WebRtcError {
        let resp = Response::builder()
            .status(status)
            .body(None)
            .expect("a valid response");
        WebRtcError::Signaling(SignalingError {
            operation: SignalingOperation::Connect,
            source: SignalError::Handshake(Box::new(WsError::Http(Box::new(resp)))),
        })
    }

    #[test]
    fn with_e2ee_options_keeps_both_the_timeout_and_the_options() {
        let options = E2eeOptions {
            ratchet_window_size: 9,
            ..E2eeOptions::default()
        };
        let media = LiveKitCallMedia::new(Duration::from_millis(7)).with_e2ee_options(options);
        assert_eq!(media.connect_timeout, Duration::from_millis(7));
        assert_eq!(media.e2ee.ratchet_window_size, 9);
    }

    #[test]
    fn the_livekit_backend_advertises_frame_encryption_and_screen_share() {
        let caps = LiveKitCallMedia::default().capabilities();
        assert!(caps.frame_e2ee, "frames are encrypted with the key ring");
        assert!(caps.screen_share, "LiveKit carries screen share");
    }

    #[test]
    fn a_join_timeout_maps_to_timed_out_with_the_url() {
        let err = map_connect_error("wss://sfu.example", WebRtcError::Timeout("join response"));
        assert!(
            matches!(&err, platform::ConnectError::TimedOut { url } if url == "wss://sfu.example"),
            "got {err:?}"
        );
    }

    #[test]
    fn a_refused_token_maps_to_unauthorized_for_401_and_403() {
        for status in [401, 403] {
            let err = map_connect_error("wss://sfu.example", handshake_refused(status));
            assert!(
                matches!(err, platform::ConnectError::Unauthorized),
                "status {status} gave {err:?}"
            );
        }
    }

    #[test]
    fn other_http_refusals_are_signalling_failures_not_a_bad_token() {
        let err = map_connect_error("wss://sfu.example", handshake_refused(500));
        assert!(
            matches!(err, platform::ConnectError::Signalling { .. }),
            "500 is not an auth failure, got {err:?}"
        );
    }

    #[test]
    fn a_transport_failure_maps_to_unreachable_with_the_url() {
        let err = map_connect_error(
            "wss://sfu.example",
            WebRtcError::Signaling(SignalingError {
                operation: SignalingOperation::Connect,
                source: SignalError::Handshake(Box::new(WsError::Io(std::io::Error::other(
                    "connection refused",
                )))),
            }),
        );
        assert!(
            matches!(&err, platform::ConnectError::Unreachable { url, .. } if url == "wss://sfu.example"),
            "got {err:?}"
        );
    }

    #[test]
    fn a_disconnected_room_event_marks_the_connection_lost() {
        let (tx, events) = mpsc::unbounded_channel();
        let mut state = SessionState {
            room: None,
            events,
            participants: HashSet::new(),
            speakers: Speakers::default(),
            published: HashMap::new(),
            connection_lost: false,
            aliases: HashMap::new(),
        };
        tx.send(RoomEvent::ConnectionStateChanged {
            room_id: "room".to_owned(),
            state: "connected".to_owned(),
        })
        .expect("receiver is open");
        state.drain_events();
        assert!(!state.connection_lost);

        tx.send(RoomEvent::ConnectionStateChanged {
            room_id: "room".to_owned(),
            state: "disconnected".to_owned(),
        })
        .expect("receiver is open");
        state.drain_events();
        assert!(state.connection_lost);
    }

    #[test]
    fn drain_events_tracks_who_is_in_the_room() {
        let (tx, events) = mpsc::unbounded_channel();
        let mut state = SessionState {
            room: None,
            events,
            participants: HashSet::new(),
            speakers: Speakers::default(),
            published: HashMap::new(),
            connection_lost: false,
            aliases: HashMap::new(),
        };
        tx.send(joined("alice:DEV1")).expect("receiver is open");
        tx.send(joined("bob:DEV2")).expect("receiver is open");
        state.drain_events();
        assert_eq!(
            state.participants,
            HashSet::from(["alice:DEV1".to_owned(), "bob:DEV2".to_owned()])
        );

        tx.send(left("alice:DEV1")).expect("receiver is open");
        tx.send(RoomEvent::TrackUnsubscribed {
            room_id: "room".to_owned(),
            participant_sid: "PA_bob".to_owned(),
            track_sid: "TR_1".to_owned(),
        })
        .expect("receiver is open");
        state.drain_events();
        assert_eq!(
            state.participants,
            HashSet::from(["bob:DEV2".to_owned()]),
            "a leave removes its participant and other events change nothing"
        );
    }

    fn speaking(sids: &[(&str, bool)]) -> RoomEvent {
        RoomEvent::ActiveSpeakersChanged {
            room_id: "room".to_owned(),
            speakers: sids
                .iter()
                .map(|(sid, active)| crate::livekit::SpeakerChange {
                    sid: (*sid).to_owned(),
                    active: *active,
                })
                .collect(),
        }
    }

    fn sorted(mut speakers: Vec<platform::ParticipantId>) -> Vec<platform::ParticipantId> {
        speakers.sort_by(|a, b| (&a.user_id, &a.device_id).cmp(&(&b.user_id, &b.device_id)));
        speakers
    }

    fn empty_state() -> (mpsc::UnboundedSender<RoomEvent>, SessionState) {
        let (tx, events) = mpsc::unbounded_channel();
        let state = SessionState {
            room: None,
            events,
            participants: HashSet::new(),
            speakers: Speakers::default(),
            published: HashMap::new(),
            connection_lost: false,
            aliases: HashMap::new(),
        };
        (tx, state)
    }

    #[test]
    fn speaker_changes_fold_into_who_is_speaking_now() {
        let (tx, mut state) = empty_state();
        state
            .speakers
            .joined("PA_me".to_owned(), "@me:x.test:OWN".to_owned());
        tx.send(joined("@a:x.test:A1")).expect("receiver is open");
        tx.send(joined("@b:x.test:B1")).expect("receiver is open");
        tx.send(speaking(&[("PA_@a:x.test:A1", true), ("PA_me", true)]))
            .expect("receiver is open");
        state.drain_events();
        assert_eq!(
            sorted(state.speakers.now(&state.aliases)),
            [
                participant("@a:x.test", "A1"),
                participant("@me:x.test", "OWN")
            ],
            "this device is mapped through its own sid"
        );

        tx.send(speaking(&[("PA_@b:x.test:B1", true), ("PA_me", false)]))
            .expect("receiver is open");
        state.drain_events();
        assert_eq!(
            sorted(state.speakers.now(&state.aliases)),
            [
                participant("@a:x.test", "A1"),
                participant("@b:x.test", "B1")
            ],
            "a change names only who changed; the others keep speaking"
        );
    }

    #[test]
    fn a_speaker_with_no_join_is_left_out() {
        let (tx, mut state) = empty_state();
        tx.send(speaking(&[("PA_stranger", true)]))
            .expect("receiver is open");
        state.drain_events();
        assert!(state.speakers.now(&state.aliases).is_empty());
    }

    #[test]
    fn leaving_or_losing_the_room_stops_the_speaking() {
        let (tx, mut state) = empty_state();
        tx.send(joined("@a:x.test:A1")).expect("receiver is open");
        tx.send(joined("@b:x.test:B1")).expect("receiver is open");
        tx.send(speaking(&[
            ("PA_@a:x.test:A1", true),
            ("PA_@b:x.test:B1", true),
        ]))
        .expect("receiver is open");
        tx.send(left("@a:x.test:A1")).expect("receiver is open");
        state.drain_events();
        assert_eq!(
            state.speakers.now(&state.aliases),
            [participant("@b:x.test", "B1")]
        );

        tx.send(RoomEvent::ConnectionStateChanged {
            room_id: "room".to_owned(),
            state: "disconnected".to_owned(),
        })
        .expect("receiver is open");
        state.drain_events();
        assert!(state.speakers.now(&state.aliases).is_empty());
    }

    #[test]
    fn an_identity_names_its_participant_by_the_last_colon() {
        assert_eq!(
            participant_of("@a:x.test:DEV1"),
            participant("@a:x.test", "DEV1")
        );
        assert_eq!(
            participant_of(&identity_of(&participant("@a:x.test", "D"))),
            participant("@a:x.test", "D")
        );
    }

    #[test]
    fn a_participant_is_keyed_by_user_and_device() {
        assert_eq!(identity_of(&participant("alice", "DEV1")), "alice:DEV1");
    }

    #[test]
    fn publishing_video_is_chosen_by_the_track_kind() {
        assert!(publishes_video(MediaTrackKey::camera()));
        assert!(publishes_video(MediaTrackKey::screen_share()));
        assert!(!publishes_video(MediaTrackKey::microphone()));
        assert!(!publishes_video(MediaTrackKey::screen_share_audio()));
    }

    #[test]
    fn subscribing_names_a_present_participant_and_refuses_an_absent_one() {
        let present = HashSet::from(["alice:DEV1".to_owned()]);
        let id = subscribed_track(
            &present,
            &HashMap::new(),
            participant("alice", "DEV1"),
            platform::TrackKind::Camera,
        )
        .expect("alice is in the room");
        assert_eq!(
            id,
            platform::TrackId(format!(
                "alice:DEV1/{}",
                MediaTrackKey::camera().cid_suffix()
            ))
        );

        let err = subscribed_track(
            &present,
            &HashMap::new(),
            participant("bob", "DEV2"),
            platform::TrackKind::Microphone,
        );
        assert!(
            matches!(err, Err(platform::SessionError::ParticipantNotFound { .. })),
            "bob is not in the room"
        );
    }

    const HASHED: &str = "iEKgZADyOnad+4tKHyl5MofOhcaTddtmirDdIdqMaSY";

    #[test]
    fn a_member_under_a_hashed_identity_is_found_through_its_alias() {
        let present = HashSet::from([HASHED.to_owned()]);
        let terra = participant("@t:x.test", "TDEV");
        let aliases = HashMap::from([(HASHED.to_owned(), terra.clone())]);

        let id = subscribed_track(
            &present,
            &aliases,
            terra.clone(),
            platform::TrackKind::Microphone,
        )
        .expect("terra is in the room under her hash");
        assert_eq!(
            id,
            platform::TrackId(format!(
                "{HASHED}/{}",
                MediaTrackKey::microphone().cid_suffix()
            )),
            "the track id keeps the room's identity, which the router keys by"
        );
        assert!(
            matches!(
                subscribed_track(
                    &present,
                    &HashMap::new(),
                    terra,
                    platform::TrackKind::Camera
                ),
                Err(platform::SessionError::ParticipantNotFound { .. })
            ),
            "without the alias the hash names nobody"
        );
    }

    #[test]
    fn a_hashed_speaker_is_named_as_its_member() {
        let (tx, mut state) = empty_state();
        let terra = participant("@t:x.test", "TDEV");
        state.aliases.insert(HASHED.to_owned(), terra.clone());
        tx.send(joined(HASHED)).expect("receiver is open");
        tx.send(speaking(&[(&format!("PA_{HASHED}"), true)]))
            .expect("receiver is open");
        state.drain_events();
        assert_eq!(state.speakers.now(&state.aliases), [terra]);
    }

    #[test]
    fn identities_from_memberships_name_hashed_senders_and_skip_plain_ones() {
        use platform::MediaSession as _;
        let (_tx, session) = roomless_session(&[HASHED]);
        announce(&session, "PA_t", HASHED, "TR_t", "0");
        let terra = participant("@t:x.test", "TDEV");

        session.set_participant_identities(vec![
            (HASHED.to_owned(), terra.clone()),
            ("@t:x.test:TDEV".to_owned(), terra.clone()),
        ]);

        assert_eq!(session.camera_senders(), Some(vec![terra]));
        assert_eq!(
            session.lock().expect("lock").aliases.len(),
            1,
            "a `user:device` identity needs no alias"
        );
    }

    #[test]
    fn microphone_senders_name_hashed_members_and_leave_out_the_muted() {
        use platform::MediaSession as _;
        let (_tx, session) = roomless_session(&[HASHED, "@b:x.test:B1"]);
        let terra = participant("@t:x.test", "TDEV");
        let microphone = |sid: &str, identity: &str, track: &str, muted: bool| {
            session
                .video
                .note_participant(&livekit_protocol::ParticipantInfo {
                    sid: sid.to_owned(),
                    identity: identity.to_owned(),
                    tracks: vec![livekit_protocol::TrackInfo {
                        sid: track.to_owned(),
                        source: i32::from(livekit_protocol::TrackSource::Microphone),
                        muted,
                        ..livekit_protocol::TrackInfo::default()
                    }],
                    ..livekit_protocol::ParticipantInfo::default()
                });
        };
        microphone("PA_t", HASHED, "TR_tm", false);
        microphone("PA_b", "@b:x.test:B1", "TR_bm", true);
        session.set_participant_identities(vec![(HASHED.to_owned(), terra.clone())]);

        assert_eq!(
            session.microphone_senders(),
            Some(vec![terra]),
            "terra is named through her hash; bob is muted"
        );

        microphone("PA_t", HASHED, "TR_tm", true);
        assert_eq!(session.microphone_senders(), Some(Vec::new()));
    }

    fn announce(
        session: &LiveKitMediaSession,
        sid: &str,
        identity: &str,
        track_sid: &str,
        mid: &str,
    ) {
        session
            .video
            .note_participant(&livekit_protocol::ParticipantInfo {
                sid: sid.to_owned(),
                identity: identity.to_owned(),
                tracks: vec![livekit_protocol::TrackInfo {
                    sid: track_sid.to_owned(),
                    source: i32::from(livekit_protocol::TrackSource::Camera),
                    ..livekit_protocol::TrackInfo::default()
                }],
                ..livekit_protocol::ParticipantInfo::default()
            });
        session
            .video
            .note_mid(mid, Some(&format!("{sid}|{track_sid}")));
    }

    fn rgba(tag: u64) -> VideoFrame {
        VideoFrame {
            width: 1,
            height: 1,
            data: vec![0; 4],
            timestamp_us: tag,
        }
    }

    #[tokio::test]
    async fn a_subscribed_camera_has_one_slot_that_receives_that_participants_frames() {
        use platform::MediaSession as _;
        let (_tx, session) = roomless_session(&["alice:DEV1", "bob:DEV2"]);
        announce(&session, "PA_a", "alice:DEV1", "TR_a", "0");
        announce(&session, "PA_b", "bob:DEV2", "TR_b", "1");
        let alice = {
            let mut state = session.lock().expect("lock");
            state.room = None;
            subscribed_track(
                &state.participants,
                &state.aliases,
                participant("alice", "DEV1"),
                platform::TrackKind::Camera,
            )
            .expect("alice is present")
        };
        let bob = {
            let state = session.lock().expect("lock");
            subscribed_track(
                &state.participants,
                &state.aliases,
                participant("bob", "DEV2"),
                platform::TrackKind::Camera,
            )
            .expect("bob is present")
        };

        let before = session.frame_slot(&alice).expect("a camera has a slot");
        assert!(session.video.route("0", rgba(1)));
        assert!(session.video.route("1", rgba(2)));
        let after = session.frame_slot(&alice).expect("a camera has a slot");
        let bobs = session.frame_slot(&bob).expect("a camera has a slot");

        assert!(before.is_same_slot(&after));
        assert!(!before.is_same_slot(&bobs));
        assert_eq!(after.take().map(|f| f.timestamp_us()), Some(1));
        assert_eq!(bobs.take().map(|f| f.timestamp_us()), Some(2));
    }

    #[test]
    fn audio_track_ids_have_no_frame_slot() {
        use platform::MediaSession as _;
        let (_tx, session) = roomless_session(&["alice:DEV1"]);
        let mic = platform::TrackId(format!(
            "alice:DEV1/{}",
            MediaTrackKey::microphone().cid_suffix()
        ));
        assert!(session.frame_slot(&mic).is_none());
        assert!(
            session
                .frame_slot(&platform::TrackId("nonsense".to_owned()))
                .is_none()
        );
    }

    #[tokio::test]
    async fn subscribing_to_a_closed_session_is_refused() {
        let (_tx, session) = roomless_session(&["alice:DEV1"]);
        let result = platform::MediaSession::subscribe(
            &session,
            participant("alice", "DEV1"),
            platform::TrackKind::Camera,
        )
        .await;
        assert!(
            matches!(result, Err(platform::SessionError::Closed)),
            "a session with no room is closed"
        );
    }

    #[test]
    fn an_empty_frame_key_is_rejected_and_a_real_one_is_installed() {
        let (_tx, session) = roomless_session(&[]);
        let rejected = platform::MediaSession::set_frame_key(
            &session,
            participant("alice", "DEV1"),
            3,
            platform::FrameKey::new(Vec::new()),
        );
        assert!(
            matches!(
                rejected,
                Err(platform::SessionError::KeyRejected { index: 3 })
            ),
            "an empty key must not be installed"
        );
        assert!(!session.e2ee.has_encryption_key());

        platform::MediaSession::set_frame_key(
            &session,
            participant("alice", "DEV1"),
            0,
            platform::FrameKey::new(vec![7; 16]),
        )
        .expect("a non-empty key is accepted");
        assert!(
            session.e2ee.has_encryption_key(),
            "an accepted key must reach the key ring"
        );
    }

    #[test]
    fn stats_reports_the_roster_and_says_the_room_has_ended() {
        let (tx, session) = roomless_session(&["alice:DEV1"]);
        tx.send(joined("bob:DEV2")).expect("receiver is open");
        let stats = platform::MediaSession::stats(&session);
        assert_eq!(stats.call.state, platform::CallState::Ended);
        assert_eq!(stats.call.participants, 2, "alice plus the joined bob");
        assert_eq!(stats.call.key_rotations, 0, "counters not wired are zero");
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod io_loop_tests {
    use super::{StartupHold, WritePacing, drain_io_commands, io_loop};
    use crate::e2ee_io::EncryptionPolicy;
    use crate::peer_connection::{PeerConnectionHandle, create_peer_connection};
    use elementium_codec::VideoCodec;
    use elementium_types::{MediaTrackKey, PlaintextMedia};
    use std::net::UdpSocket;
    use std::sync::{Arc, Mutex};
    use tokio::sync::mpsc;

    use super::IoCommand;

    fn handle() -> PeerConnectionHandle {
        Arc::new(Mutex::new(create_peer_connection("pc-test".to_owned())))
    }

    fn drain(rx: &mut mpsc::Receiver<IoCommand>, handle: &PeerConnectionHandle) -> bool {
        drain_io_commands(
            rx,
            handle,
            None,
            &mut WritePacing::default(),
            &mut StartupHold::default(),
        )
    }

    #[test]
    fn an_empty_command_queue_keeps_the_loop_running() {
        let (_tx, mut rx) = mpsc::channel::<IoCommand>(4);
        assert!(!drain(&mut rx, &handle()));
    }

    #[test]
    fn a_shutdown_command_stops_the_loop() {
        let (tx, mut rx) = mpsc::channel::<IoCommand>(4);
        tx.try_send(IoCommand::Shutdown).expect("queue has room");
        assert!(drain(&mut rx, &handle()));
    }

    #[test]
    fn a_closed_command_channel_stops_the_loop() {
        let (tx, mut rx) = mpsc::channel::<IoCommand>(4);
        drop(tx);
        assert!(drain(&mut rx, &handle()));
    }

    #[test]
    fn commands_ahead_of_a_shutdown_are_still_handled() {
        let handle = handle();
        let (tx, mut rx) = mpsc::channel::<IoCommand>(4);
        tx.try_send(IoCommand::WriteVideo(
            MediaTrackKey::camera(),
            PlaintextMedia::from_encoder(vec![0x10; 32]),
            VideoCodec::Vp8,
        ))
        .expect("queue has room");
        tx.try_send(IoCommand::Shutdown).expect("queue has room");

        assert!(drain(&mut rx, &handle));

        let failures = handle
            .lock()
            .expect("pc lock")
            .diagnostics
            .outbound(MediaTrackKey::camera())
            .snapshot()
            .write_failures;
        assert_eq!(failures, 1, "the write before the shutdown was attempted");
    }

    /// `io_loop` is the thread that owns the connection: it must work through its commands
    /// and then end only on `Shutdown`. A body that returns at once would leave a connection
    /// no one drives.
    #[test]
    fn the_loop_works_through_its_commands_and_ends_on_shutdown() {
        let handle = handle();
        let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").expect("loopback bind"));
        let (cmd_tx, cmd_rx) = mpsc::channel::<IoCommand>(4);
        let (event_tx, _event_rx) = mpsc::channel(4);
        let (control_tx, _control_rx) = mpsc::unbounded_channel();
        let policy = Arc::new(Mutex::new(EncryptionPolicy::default()));
        cmd_tx
            .try_send(IoCommand::WriteVideo(
                MediaTrackKey::camera(),
                PlaintextMedia::from_encoder(vec![0x10; 32]),
                VideoCodec::Vp8,
            ))
            .expect("queue has room");
        cmd_tx
            .try_send(IoCommand::Shutdown)
            .expect("queue has room");

        io_loop(&handle, &socket, cmd_rx, &event_tx, &control_tx, &policy);

        let failures = handle
            .lock()
            .expect("pc lock")
            .diagnostics
            .outbound(MediaTrackKey::camera())
            .snapshot()
            .write_failures;
        assert_eq!(failures, 1, "the queued write was attempted before exit");
    }
}
