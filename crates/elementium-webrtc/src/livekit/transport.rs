//! Dual `PeerConnection` transport for `LiveKit` SFU.
//!
//! `LiveKit` uses two `PeerConnections`:
//! - **Publisher**: Client creates offers, sends local audio/video to the SFU.
//! - **Subscriber**: SFU creates offers, sends remote audio/video to the client.
//!
//! Each PC has its own UDP socket and I/O loop, reusing the str0m engine pattern
//! from `engine.rs`.

use std::net::UdpSocket;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::mpsc;
use tracing::{Instrument, Span};

use elementium_e2ee::{E2eeContext, MediaKind as E2eeMediaKind};
use elementium_platform::call_media::{KeyframeRequests, TrackKind as PlatformTrack};
use elementium_types::{MediaTrackKey, SessionDescription, TrackSource};

use crate::e2ee_io::EncryptionPolicy;

use crate::engine::IceServerConfig;
use crate::livekit::write_wake::{WakeReceipt, WriteWake};
use crate::peer_connection::{
    self, PcEvent, PeerConnectionHandle, WirePcEvent, discover_and_add_srflx, lock_pc,
};

/// Events from the transport layer to the room.
#[derive(Debug)]
pub enum TransportEvent {
    /// Publisher PC event.
    PublisherEvent(PcEvent),
    /// Subscriber PC event.
    SubscriberEvent(PcEvent),
}

/// Commands to the transport I/O loops.
pub enum TransportCommand {
    /// Write an encoded Opus audio frame to the Publisher PC. Carries
    /// [`elementium_types::PlaintextMedia`] so it cannot reach the socket without
    /// passing through encryption first.
    WriteAudio(
        elementium_types::MediaTrackKey,
        elementium_types::PlaintextMedia,
    ),
    /// Write an encoded video frame to the Publisher PC, in the codec named alongside it.
    /// See [`TransportCommand::WriteAudio`] and [`crate::engine::IoCommand::WriteVideo`].
    WriteVideo(
        elementium_types::MediaTrackKey,
        elementium_types::PlaintextMedia,
        elementium_codec::VideoCodec,
    ),
    /// Shut down the transport.
    Shutdown,
}

/// Manages the Publisher and Subscriber `PeerConnections` for a `LiveKit` room.
pub struct Transport {
    pub publisher: PeerConnectionHandle,
    pub subscriber: PeerConnectionHandle,
    pub pub_socket: Arc<UdpSocket>,
    pub sub_socket: Arc<UdpSocket>,
    pub cmd_tx: mpsc::Sender<TransportCommand>,
    pub event_rx: Arc<Mutex<mpsc::Receiver<TransportEvent>>>,
    pub e2ee: EncryptionPolicy,
    /// The subscriber I/O loop's command channel, kept only so it can be closed.
    ///
    /// Nothing is ever sent on it -- a subscriber has no media to write. It exists
    /// because a `spawn_blocking` task that never returns is one the tokio runtime can
    /// never shut down, so *something* has to tell that loop its transport is gone.
    /// Dropping this sender does it: the loop sees `Disconnected` and returns.
    sub_cmd_tx: mpsc::Sender<PcCommand>,
    /// Keyframe asks the SFU made of our published video tracks, for the encoders to read.
    pub keyframes: Arc<KeyframeRequests>,
    /// Which received video tracks wait for a keyframe. The subscriber loop sends the
    /// asks; the decode thread reports here the frames its decoders refuse.
    pub keyframe_needs: Arc<crate::keyframe_needs::KeyframeNeeds>,
}

impl Transport {
    /// Create a new dual-PC transport with an E2EE policy and optional ICE servers.
    ///
    /// # Errors
    ///
    /// Returns `Err` if either UDP socket fails to bind or its local address
    /// cannot be determined.
    pub fn new_with_e2ee(
        room_id: &str,
        e2ee: EncryptionPolicy,
        ice_servers: Option<&[IceServerConfig]>,
    ) -> Result<Self, crate::error::WebRtcError> {
        // Create Publisher PC
        let pub_id = format!("{room_id}-pub");
        let mut pub_inner = peer_connection::create_peer_connection(pub_id);
        let (pub_socket, pub_addr) =
            crate::engine::bind_socket("0.0.0.0:0", crate::error::SocketRole::Publisher)
                .inspect_err(|e| tracing::error!(reason = %e, "transport connect failed"))?;
        peer_connection::add_local_candidate(&mut pub_inner, pub_addr);
        // STUN discovery for publisher
        if let Some(servers) = ice_servers {
            discover_and_add_srflx(&pub_socket, &mut pub_inner, pub_addr, servers);
        }
        // Without a wake the loop still takes queued frames, up to 20 ms late.
        let (wake, wake_receipt) = match WriteWake::for_socket(&pub_socket) {
            Ok((wake, receipt)) => {
                pub_inner.wake_source = Some(receipt.source);
                (Some(wake), Some(receipt))
            }
            Err(error) => {
                tracing::warn!(%error, "publisher wake unavailable; frames may leave up to 20 ms late");
                (None, None)
            }
        };
        let pub_handle: PeerConnectionHandle = Arc::new(Mutex::new(pub_inner));
        let pub_socket = Arc::new(pub_socket);

        // Create Subscriber PC
        let sub_id = format!("{room_id}-sub");
        let mut sub_inner = peer_connection::create_peer_connection(sub_id);
        let (sub_socket, sub_addr) =
            crate::engine::bind_socket("0.0.0.0:0", crate::error::SocketRole::Subscriber)
                .inspect_err(|e| tracing::error!(reason = %e, "transport connect failed"))?;
        peer_connection::add_local_candidate(&mut sub_inner, sub_addr);
        // STUN discovery for subscriber
        if let Some(servers) = ice_servers {
            discover_and_add_srflx(&sub_socket, &mut sub_inner, sub_addr, servers);
        }
        // The subscriber receives every remote video track, so it is the one that asks
        // their senders for keyframes.
        let keyframe_needs = Arc::new(crate::keyframe_needs::KeyframeNeeds::default());
        sub_inner.keyframe_needs = Some(Arc::clone(&keyframe_needs));
        let sub_handle: PeerConnectionHandle = Arc::new(Mutex::new(sub_inner));
        let sub_socket = Arc::new(sub_socket);

        // Transport command/event channels
        let (cmd_tx, cmd_rx) = mpsc::channel::<TransportCommand>(256);
        let (event_tx, event_rx) = mpsc::channel::<TransportEvent>(256);

        // Internal channels for per-PC events
        let (pub_event_tx, pub_event_rx) = mpsc::channel::<PcEvent>(256);
        let (sub_event_tx, sub_event_rx) = mpsc::channel::<PcEvent>(256);
        let (pub_cmd_tx, pub_cmd_rx) = mpsc::channel::<PcCommand>(256);
        // See `Transport::sub_cmd_tx`: the subscriber's only use for a command channel is
        // learning when to stop.
        let (sub_cmd_tx, sub_cmd_rx) = mpsc::channel::<PcCommand>(1);

        // spawn_blocking doesn't propagate the ambient span on its own, so capture it
        // here and enter it inside each closure to keep the same correlation_id.
        let io_loop_span = Span::current();

        let keyframes = Arc::new(KeyframeRequests::default());

        // Spawn Publisher I/O loop
        let pub_h = pub_handle.clone();
        let pub_s = pub_socket.clone();
        let pub_e2ee = e2ee.clone();
        let pub_span = io_loop_span.clone();
        let pub_keyframes = Arc::clone(&keyframes);
        tokio::task::spawn_blocking(move || {
            let _guard = pub_span.enter();
            pc_io_loop(
                pub_h,
                pub_s,
                Some(pub_cmd_rx),
                pub_event_tx,
                pub_e2ee,
                Some(pub_keyframes),
                wake_receipt,
            );
        });

        // Spawn Subscriber I/O loop
        let sub_h = sub_handle.clone();
        let sub_s = sub_socket.clone();
        let sub_e2ee = e2ee.clone();
        tokio::task::spawn_blocking(move || {
            let _guard = io_loop_span.enter();
            pc_io_loop(
                sub_h,
                sub_s,
                Some(sub_cmd_rx),
                sub_event_tx,
                sub_e2ee,
                None,
                None,
            );
        });

        // Spawn dispatcher: routes TransportCommands to Publisher and merges events
        tokio::spawn(
            transport_dispatch(
                cmd_rx,
                pub_cmd_tx,
                wake,
                pub_event_rx,
                sub_event_rx,
                event_tx,
            )
            .instrument(Span::current()),
        );

        Ok(Self {
            publisher: pub_handle,
            subscriber: sub_handle,
            pub_socket,
            sub_socket,
            cmd_tx,
            event_rx: Arc::new(Mutex::new(event_rx)),
            e2ee,
            sub_cmd_tx,
            keyframes,
            keyframe_needs,
        })
    }

    /// Set the SDP answer on the Publisher PC (received from SFU).
    ///
    /// # Errors
    ///
    /// Returns `Err` if the Publisher PC lock is poisoned or applying the
    /// remote description fails.
    pub fn set_publisher_answer(
        &self,
        answer: &SessionDescription,
    ) -> Result<(), crate::error::WebRtcError> {
        let mut pc = self
            .publisher
            .lock()
            .map_err(|_| crate::error::WebRtcError::LockPoisoned)?;
        peer_connection::set_remote_description(&mut pc, answer)?;
        Ok(())
    }

    /// Set the SDP offer on the Subscriber PC (from SFU) and return the answer.
    ///
    /// Currently unreferenced: `room.rs`'s signal loop applies subscriber offers by
    /// calling `peer_connection::set_remote_description` directly on the subscriber
    /// handle rather than going through this method. Kept in the same shape as that
    /// live call site (see the `set_subscriber_offer` case of X6,
    /// specs/BACKLOG-2026-08-09-errors.md) so the two do not silently drift apart if
    /// this is ever wired back up.
    ///
    /// # Errors
    ///
    /// Returns `Err` if the Subscriber PC lock is poisoned, applying the remote
    /// description fails, or -- see below -- no answer is produced.
    ///
    /// X6: `offer` here always carries `sdp_type: Offer`, and `set_remote_description`'s
    /// `Offer` arm has exactly one return, `Ok(Some(answer))`; it cannot yield `Ok(None)`
    /// the way the Answer arm legitimately can. So `answer.ok_or_else` below is not the
    /// "no pending offer" condition that caused the 2026-08-09 outage -- it would mean an
    /// SFU offer produced no answer at all, which is a genuine fault (subscription can
    /// never complete), correctly modelled as `Err` rather than silently swallowed.
    pub fn set_subscriber_offer(
        &self,
        offer: &SessionDescription,
    ) -> Result<SessionDescription, crate::error::WebRtcError> {
        let mut guard = self
            .subscriber
            .lock()
            .map_err(|_| crate::error::WebRtcError::LockPoisoned)?;
        let answer = peer_connection::set_remote_description(&mut guard, offer)?;
        drop(guard);
        answer.ok_or_else(|| {
            crate::error::WebRtcError::Sdp(crate::error::SubscriberOfferError::NoAnswerProduced)
        })
    }

    /// Send a command to write audio/video or shutdown.
    ///
    /// # Errors
    ///
    /// Returns `Err` if the transport command channel has been closed.
    pub async fn send_command(
        &self,
        cmd: TransportCommand,
    ) -> Result<(), crate::error::WebRtcError> {
        self.cmd_tx
            .send(cmd)
            .await
            .map_err(|_| crate::error::WebRtcError::ChannelClosed("transport command"))
    }

    /// Shut down both `PeerConnections`.
    ///
    /// Both, not just the publisher: the dispatcher only reaches the publisher, and a
    /// subscriber loop left running holds a `spawn_blocking` thread open for good.
    pub async fn shutdown(&self) {
        // Each send only fails if its I/O loop is already gone -- and if it is, that
        // loop never got a chance to run its own `PcCommand::Shutdown` teardown (str0m
        // closing out its ICE/DTLS session cleanly). The SFU is then left holding a
        // PeerConnection this side considers closed, with the same downstream shape as
        // a missed `Leave`: the next call's negotiation can trip over state the server
        // still thinks is live. X9 (specs/BACKLOG-2026-08-09-errors.md): previously
        // discarded with `let _ =` and no log, so this was never observable.
        if self.cmd_tx.send(TransportCommand::Shutdown).await.is_err() {
            tracing::warn!(
                "publisher I/O loop was already gone before shutdown was requested; \
                 its PeerConnection was not told to close cleanly"
            );
        }
        if self.sub_cmd_tx.send(PcCommand::Shutdown).await.is_err() {
            tracing::warn!(
                "subscriber I/O loop was already gone before shutdown was requested; \
                 its PeerConnection was not told to close cleanly"
            );
        }
    }
}

/// What a write is, carrying whatever the rest of the path needs to know about it.
///
/// The video codec travels here rather than being assumed, because two decisions downstream
/// depend on it: the RTP payload type, and how much of the frame E2EE leaves in the clear.
#[derive(Clone, Copy)]
enum WriteKind {
    Audio,
    Video(elementium_codec::VideoCodec),
}

/// Internal command for the Publisher I/O loop.
enum PcCommand {
    WriteAudio(
        elementium_types::MediaTrackKey,
        elementium_types::PlaintextMedia,
    ),
    WriteVideo(
        elementium_types::MediaTrackKey,
        elementium_types::PlaintextMedia,
        elementium_codec::VideoCodec,
    ),
    Shutdown,
}

/// The published video track a receiver's keyframe ask on `mid` is about, if we send video there.
fn keyframe_track(
    send_mids: &std::collections::HashMap<MediaTrackKey, str0m::media::Mid>,
    mid: &str,
) -> Option<PlatformTrack> {
    let (key, _) = send_mids
        .iter()
        .find(|(_, sent_on)| sent_on.to_string() == mid)?;
    match key.source() {
        TrackSource::Camera => Some(PlatformTrack::Camera),
        TrackSource::ScreenShare => Some(PlatformTrack::Screen),
        TrackSource::Microphone | TrackSource::ScreenShareAudio => None,
    }
}

/// Latch `event` if it is a receiver's keyframe ask and there is somewhere to latch it.
fn note_keyframe_event(
    keyframes: Option<&KeyframeRequests>,
    event: &WirePcEvent,
    send_mids: &std::collections::HashMap<MediaTrackKey, str0m::media::Mid>,
) {
    if let (Some(keyframes), WirePcEvent::KeyframeRequested { mid }) = (keyframes, event) {
        note_keyframe_request(keyframes, send_mids, mid);
    }
}

/// Latch a receiver's keyframe ask for the encoder of the track it names.
fn note_keyframe_request(
    keyframes: &KeyframeRequests,
    send_mids: &std::collections::HashMap<MediaTrackKey, str0m::media::Mid>,
    mid: &str,
) {
    if let Some(track) = keyframe_track(send_mids, mid) {
        keyframes.request(track);
    }
}

/// Asks a video track's producer for a keyframe once frames flow again after one was lost.
///
/// The writer takes a frame without waiting, so a frame lost further on (no room in a queue,
/// no frame key yet, a section the far end has not answered) is lost with the producer none
/// the wiser: it goes on sending frames that build on one no receiver has. The ask is latched
/// when the first frame after the loss gets through and is not itself a keyframe, which is
/// when a keyframe can be sent; asking at each loss would have an encoder make keyframes for
/// as long as none can leave.
#[derive(Debug, Default)]
pub(crate) struct KeyframeRecovery {
    keyframes: Option<Arc<KeyframeRequests>>,
    camera_broken: bool,
    screen_broken: bool,
}

impl KeyframeRecovery {
    /// Latches into `keyframes`; with `None` (a connection that sends nothing) it only counts.
    pub(crate) const fn new(keyframes: Option<Arc<KeyframeRequests>>) -> Self {
        Self {
            keyframes,
            camera_broken: false,
            screen_broken: false,
        }
    }

    const fn broken(&mut self, key: MediaTrackKey) -> Option<(&mut bool, PlatformTrack)> {
        match key.source() {
            TrackSource::Camera => Some((&mut self.camera_broken, PlatformTrack::Camera)),
            TrackSource::ScreenShare => Some((&mut self.screen_broken, PlatformTrack::Screen)),
            TrackSource::Microphone | TrackSource::ScreenShareAudio => None,
        }
    }

    /// Whether `key` has lost a frame and not yet sent one since.
    pub(crate) const fn is_broken(&self, key: MediaTrackKey) -> bool {
        match key.source() {
            TrackSource::Camera => self.camera_broken,
            TrackSource::ScreenShare => self.screen_broken,
            TrackSource::Microphone | TrackSource::ScreenShareAudio => false,
        }
    }

    /// A video frame of `key` was lost after the writer took it.
    pub(crate) const fn lost(&mut self, key: MediaTrackKey) {
        if let Some((broken, _)) = self.broken(key) {
            *broken = true;
        }
    }

    /// A video frame of `key` went on. After a loss, one that is not a keyframe latches an
    /// ask for one; `keyframe` is only read then.
    pub(crate) fn sent(&mut self, key: MediaTrackKey, keyframe: bool) {
        let Some((broken, track)) = self.broken(key) else {
            return;
        };
        if !std::mem::take(broken) || keyframe {
            return;
        }
        tracing::info!(
            ?track,
            "video frames were lost before they were sent; asking the producer for a keyframe"
        );
        if let Some(keyframes) = &self.keyframes {
            keyframes.request(track);
        }
    }
}

/// Blocking I/O loop for a single `PeerConnection`.
// `handle`/`socket`/`event_tx`/`e2ee` must be owned: this function runs for the
// lifetime of a dedicated `spawn_blocking` thread (see call sites in `new_with_e2ee`),
// which requires `'static` captures, so references are not viable here.
// `significant_drop_tightening` proposes dropping the connection's lock inside the loop
// over the polled events, each of which is handled under it.
#[allow(clippy::needless_pass_by_value, clippy::significant_drop_tightening)]
fn pc_io_loop(
    handle: PeerConnectionHandle,
    socket: Arc<UdpSocket>,
    cmd_rx: Option<mpsc::Receiver<PcCommand>>,
    event_tx: mpsc::Sender<PcEvent>,
    e2ee: EncryptionPolicy,
    keyframes: Option<Arc<KeyframeRequests>>,
    wake: Option<WakeReceipt>,
) {
    let mut recv_buf = vec![0u8; 2000];
    let mut cmd_rx = cmd_rx;
    tracing::info!(
        e2ee_active = e2ee.as_context().is_some(),
        "PC I/O loop starting"
    );
    let mut inbound_audio_count: u64 = 0;
    let mut audio_publish = PublishCounters::default();
    let mut video_publish = PublishCounters::default();
    let mut recovery = KeyframeRecovery::new(keyframes.clone());
    // See `engine::io_loop`'s `dropped_events` -- same invisible-loss blind spot on the
    // LiveKit subscriber path's own event channel to `room.rs`.
    let mut dropped_events: u64 = 0;
    let mut diagnostics_reporter = {
        let pc = lock_pc(&handle);
        crate::engine::DiagnosticsReporter::new(
            pc.id.clone(),
            std::sync::Arc::clone(&pc.diagnostics),
            std::time::Instant::now(),
        )
    };

    loop {
        // Process commands (only Publisher has commands)
        if let Some(ref mut rx) = cmd_rx {
            if let Some(wake) = &wake {
                wake.taking_frames();
            }
            loop {
                match rx.try_recv() {
                    Ok(PcCommand::WriteAudio(key, data)) => {
                        write_encrypted_or_drop(
                            &handle,
                            e2ee.as_context(),
                            key,
                            data,
                            WriteKind::Audio,
                            &mut audio_publish,
                            &mut recovery,
                        );
                    }
                    Ok(PcCommand::WriteVideo(key, data, codec)) => {
                        write_encrypted_or_drop(
                            &handle,
                            e2ee.as_context(),
                            key,
                            data,
                            WriteKind::Video(codec),
                            &mut video_publish,
                            &mut recovery,
                        );
                    }
                    Ok(PcCommand::Shutdown) => {
                        tracing::info!("Transport PC I/O loop shutting down");
                        return;
                    }
                    Err(mpsc::error::TryRecvError::Empty) => break,
                    Err(mpsc::error::TryRecvError::Disconnected) => return,
                }
            }
        }

        // Poll str0m
        let deadline = {
            let mut pc = lock_pc(&handle);
            match peer_connection::poll_once(&mut pc, &socket, &mut recv_buf) {
                Ok((events, deadline)) => {
                    for event in events {
                        note_keyframe_event(keyframes.as_deref(), &event, &pc.send_mids);
                        if let Some(event) = log_and_decrypt_event(
                            &mut pc,
                            event,
                            e2ee.as_context(),
                            &mut inbound_audio_count,
                        ) && event_tx.try_send(event).is_err()
                        {
                            dropped_events = dropped_events.saturating_add(1);
                            tracing::warn!(
                                dropped_events,
                                "PcEvent dropped: event_tx to room.rs full"
                            );
                        }
                    }
                    deadline
                }
                Err(e) => {
                    tracing::error!(reason = %e, "poll_once failed");
                    return;
                }
            }
        };

        diagnostics_reporter.tick(Instant::now());

        let wait = deadline
            .saturating_duration_since(Instant::now())
            .max(Duration::from_millis(1));
        let wait = wait.min(Duration::from_millis(20));

        if !receive_phase(&handle, &socket, &mut recv_buf, wait) {
            return;
        }
    }
}

/// Wait for inbound UDP and feed it to the connection. Returns `false` when the connection
/// is no longer alive and the loop should end.
///
/// The wait for a datagram is the one long step of the loop, so it happens with the
/// connection unlocked (see `wait_for_datagram`); only feeding the result in needs the lock.
fn receive_phase(
    handle: &PeerConnectionHandle,
    socket: &UdpSocket,
    recv_buf: &mut [u8],
    wait: Duration,
) -> bool {
    let received = peer_connection::wait_for_datagram(socket, recv_buf, wait);
    let mut pc = lock_pc(handle);
    if !pc.alive {
        tracing::info!(pc_id = %pc.id, "Transport PC no longer alive");
        return false;
    }
    match received
        .and_then(|received| peer_connection::feed_received(&mut pc, socket, recv_buf, received))
    {
        Ok(true) => peer_connection::drain_backlog(&mut pc, socket, recv_buf),
        Ok(false) => {}
        Err(e) => {
            tracing::debug!(reason = %e, "recv_and_feed failed");
        }
    }
    true
}

/// What happened to the frames we tried to publish, per media kind.
///
/// Every stage between "the encoder produced a frame" and "str0m accepted it" can fail
/// silently and independently: encryption drops a frame when no key is set, and the write
/// fails when no mid or payload type has been negotiated yet. Each was a `debug!` on the
/// individual frame, which at 50 frames a second is unreadable when it fires and
/// indistinguishable from success when it does not. Counting them makes "the far end
/// hears nothing" a question with an answer.
#[derive(Default)]
struct PublishCounters {
    offered: u64,
    encrypt_dropped: u64,
    written: u64,
    write_failed: u64,
    last_failure: Option<String>,
}

impl PublishCounters {
    /// Report every this many offered frames -- one second of audio, ~2s of video.
    const REPORT_EVERY: u64 = 50;

    fn report(&self, kind: &str) {
        if self.written == 0 {
            tracing::warn!(
                kind,
                offered = self.offered,
                encrypt_dropped = self.encrypt_dropped,
                write_failed = self.write_failed,
                last_failure = self.last_failure.as_deref().unwrap_or("none"),
                "publishing produced no frames on the wire"
            );
        } else {
            tracing::info!(
                kind,
                offered = self.offered,
                written = self.written,
                encrypt_dropped = self.encrypt_dropped,
                write_failed = self.write_failed,
                last_failure = self.last_failure.as_deref().unwrap_or("none"),
                "publishing"
            );
        }
    }
}

/// Encrypt an outbound audio/video frame (if E2EE is active, via the shared
/// [`crate::e2ee_io::encrypt_or_drop`]) and write it to the peer connection. A video frame
/// that does not get there is told to `recovery`, so its producer is asked for a keyframe.
fn write_encrypted_or_drop(
    handle: &PeerConnectionHandle,
    e2ee: Option<&E2eeContext>,
    key: elementium_types::MediaTrackKey,
    data: elementium_types::PlaintextMedia,
    what: WriteKind,
    counters: &mut PublishCounters,
    recovery: &mut KeyframeRecovery,
) {
    let label = match what {
        WriteKind::Audio => "audio",
        WriteKind::Video(_) => "video",
    };
    counters.offered = counters.offered.saturating_add(1);

    let kind = match what {
        WriteKind::Audio => E2eeMediaKind::Audio,
        WriteKind::Video(codec) => {
            let Some(kind) = crate::e2ee_io::video_media_kind(codec) else {
                counters.encrypt_dropped = counters.encrypt_dropped.saturating_add(1);
                counters.last_failure = Some(format!(
                    "{} has no E2EE framing a peer could undo",
                    codec.sdp_name()
                ));
                recovery.lost(key);
                return;
            };
            kind
        }
    };

    let video_track = match what {
        WriteKind::Audio => None,
        WriteKind::Video(codec) => Some((
            lock_pc(handle).diagnostics.outbound(key),
            crate::video_pipeline::is_keyframe(codec, data.as_bytes()),
            data.as_bytes().len(),
        )),
    };
    let Some(data) = crate::e2ee_io::encrypt_or_drop(e2ee, data, kind, label) else {
        if let Some((track, _, _)) = &video_track {
            track.record_encrypt_failure();
            recovery.lost(key);
        }
        counters.encrypt_dropped = counters.encrypt_dropped.saturating_add(1);
        counters.last_failure = Some("e2ee encryption failed".to_owned());
        if counters
            .offered
            .is_multiple_of(PublishCounters::REPORT_EVERY)
        {
            counters.report(label);
        }
        return;
    };

    let result = {
        let mut pc = lock_pc(handle);
        match what {
            WriteKind::Audio => peer_connection::write_audio(&mut pc, key, &data),
            WriteKind::Video(codec) => peer_connection::write_video(&mut pc, key, &data, codec),
        }
    };
    if let Some((track, keyframe, bytes)) = &video_track {
        if result.is_ok() {
            track.record_frame_written(std::time::Instant::now(), *keyframe, *bytes);
            recovery.sent(key, *keyframe);
        } else {
            track.record_write_failure();
            recovery.lost(key);
        }
    }
    match result {
        Ok(()) => counters.written = counters.written.saturating_add(1),
        Err(e) => {
            counters.write_failed = counters.write_failed.saturating_add(1);
            counters.last_failure = Some(e.to_string());
        }
    }

    if counters
        .offered
        .is_multiple_of(PublishCounters::REPORT_EVERY)
    {
        counters.report(label);
    }
}

/// Log throttled diagnostics for inbound audio events (every 100th frame), then delegate to
/// [`crate::keyframe_needs::decrypt_inbound`], which decrypts and asks the sender for a
/// keyframe when a video frame calls for one. Split out from `pc_io_loop` to keep that
/// function under clippy's line-count limit.
fn log_and_decrypt_event(
    pc: &mut peer_connection::PeerConnectionInner,
    event: crate::peer_connection::WirePcEvent,
    e2ee: Option<&E2eeContext>,
    inbound_audio_count: &mut u64,
) -> Option<PcEvent> {
    if let PcEvent::AudioData { ref data, .. } = event {
        *inbound_audio_count = inbound_audio_count.saturating_add(1);
        if inbound_audio_count.is_multiple_of(100) {
            tracing::info!(
                count = *inbound_audio_count,
                encrypted_len = data.len(),
                e2ee_active = e2ee.is_some(),
                "Inbound audio RTP payload received"
            );
        }
    }
    let decrypted = crate::keyframe_needs::decrypt_inbound(pc, event, e2ee, Instant::now());
    if let Some(PcEvent::AudioData { ref data, .. }) = decrypted
        && inbound_audio_count.is_multiple_of(100)
    {
        tracing::info!(
            count = *inbound_audio_count,
            decrypted_len = data.len(),
            "Inbound audio payload after E2EE step"
        );
    }
    decrypted
}

/// Async dispatcher: routes `TransportCommands` to the Publisher and merges PC events.
async fn transport_dispatch(
    mut cmd_rx: mpsc::Receiver<TransportCommand>,
    pub_cmd_tx: mpsc::Sender<PcCommand>,
    wake: Option<WriteWake>,
    mut pub_event_rx: mpsc::Receiver<PcEvent>,
    mut sub_event_rx: mpsc::Receiver<PcEvent>,
    event_tx: mpsc::Sender<TransportEvent>,
) {
    // Reported once: a gone publisher stays gone, and the failure repeats per frame.
    let mut publisher_gone_reported = false;
    loop {
        tokio::select! {
            cmd = cmd_rx.recv() => {
                match cmd {
                    Some(TransportCommand::WriteAudio(key, data)) => {
                        // A failed send means the publisher task has gone: every frame from
                        // here on is discarded, and the far end simply stops receiving. That
                        // is a permanent condition being reported once rather than a
                        // per-frame log, because if it happens it happens fifty times a
                        // second and the first one has already said everything.
                        let sent = pub_cmd_tx.send(PcCommand::WriteAudio(key, data)).await;
                        ring(wake.as_ref());
                        if sent.is_err() && !publisher_gone_reported
                        {
                            publisher_gone_reported = true;
                            tracing::error!(
                                track = %key,
                                "the publisher task is gone; outbound media is being discarded"
                            );
                        }
                    }
                    Some(TransportCommand::WriteVideo(key, data, codec)) => {
                        let sent = pub_cmd_tx.send(PcCommand::WriteVideo(key, data, codec)).await;
                        ring(wake.as_ref());
                        if sent.is_err() && !publisher_gone_reported
                        {
                            publisher_gone_reported = true;
                            tracing::error!(
                                track = %key,
                                "the publisher task is gone; outbound media is being discarded"
                            );
                        }
                    }
                    Some(TransportCommand::Shutdown) => {
                        // Distinct from `Transport::shutdown`'s own send, which only
                        // proves the dispatcher (this task) received the request -- not
                        // that the publisher I/O loop, one hop further, got told. If
                        // that loop already died (its own `poll_once` failure is logged
                        // at its source in `pc_io_loop`), this confirms the shutdown
                        // path never reached it either, rather than leaving both silent.
                        if pub_cmd_tx.send(PcCommand::Shutdown).await.is_err() {
                            tracing::warn!(
                                "publisher I/O loop already gone; shutdown could not be \
                                 forwarded to it"
                            );
                        }
                        break;
                    }
                    None => break,
                }
            }
            // A `None` here means that I/O loop has ended, which only happens when the
            // transport is being torn down. Breaking rather than ignoring it matters:
            // `recv` on a closed channel returns immediately and forever, so an ignored
            // `None` turns this select into a busy loop that spins a core until the
            // process exits.
            ev = pub_event_rx.recv() => {
                let Some(ev) = ev else { break };
                let _ = event_tx.send(TransportEvent::PublisherEvent(ev)).await;
            }
            ev = sub_event_rx.recv() => {
                let Some(ev) = ev else { break };
                let _ = event_tx.send(TransportEvent::SubscriberEvent(ev)).await;
            }
        }
    }
    tracing::info!("Transport dispatch ended");
}

/// Wake the publisher loop for a frame just queued (see [`WriteWake`]).
fn ring(wake: Option<&WriteWake>) {
    if let Some(wake) = wake {
        wake.ring();
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::panic)]
mod subscriber_offer_error_tests {
    use crate::error::{SubscriberOfferError, WebRtcError};

    /// `set_subscriber_offer` cannot genuinely reach `NoAnswerProduced` through real
    /// `peer_connection::set_remote_description` calls -- its `Offer` arm always returns
    /// `Ok(Some(answer))` (see the X6 note on `SubscriberOfferError` in `error.rs`), so
    /// there is no live path to drive this test through. Constructed directly instead,
    /// same rationale as `SignalError::SchemeRewriteRejected` in `signaling.rs`: this
    /// pins the variant and its `#[from]` conversion into `WebRtcError::Sdp`, not a
    /// message.
    #[test]
    fn no_answer_produced_converts_into_the_sdp_variant() {
        let err = WebRtcError::from(SubscriberOfferError::NoAnswerProduced);
        assert!(
            matches!(
                err,
                WebRtcError::Sdp(SubscriberOfferError::NoAnswerProduced)
            ),
            "{err:?}"
        );
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod publish_loop_tests {
    use super::{
        KeyframeRecovery, KeyframeRequests, PcCommand, PlatformTrack, PublishCounters, WriteKind,
        log_and_decrypt_event, pc_io_loop, write_encrypted_or_drop,
    };
    use crate::e2ee_io::EncryptionPolicy;
    use crate::peer_connection::{PcEvent, PeerConnectionHandle, create_peer_connection};
    use elementium_codec::VideoCodec;
    use elementium_types::{MediaTrackKey, PlaintextMedia, WireMedia};
    use std::net::UdpSocket;
    use std::sync::{Arc, Mutex};
    use tokio::sync::mpsc;

    fn handle() -> PeerConnectionHandle {
        Arc::new(Mutex::new(create_peer_connection("pc-test".to_owned())))
    }

    fn video_write_failures(handle: &PeerConnectionHandle) -> u64 {
        handle
            .lock()
            .expect("pc lock")
            .diagnostics
            .outbound(MediaTrackKey::camera())
            .snapshot()
            .write_failures
    }

    /// No m-line is negotiated, so the write has nowhere to go: it is offered, refused by the
    /// connection, and counted as a failed write rather than dropped without trace.
    #[test]
    fn a_write_the_connection_refuses_is_counted_as_offered_and_failed() {
        let handle = handle();
        let mut counters = PublishCounters::default();

        write_encrypted_or_drop(
            &handle,
            None,
            MediaTrackKey::camera(),
            PlaintextMedia::from_encoder(vec![0x10; 32]),
            WriteKind::Video(VideoCodec::Vp8),
            &mut counters,
            &mut KeyframeRecovery::default(),
        );

        assert_eq!(counters.offered, 1);
        assert_eq!(counters.write_failed, 1);
        assert_eq!(counters.written, 0);
        assert_eq!(counters.encrypt_dropped, 0);
        assert!(counters.last_failure.is_some());
        assert_eq!(video_write_failures(&handle), 1);
    }

    #[test]
    fn an_audio_write_the_connection_refuses_is_counted_too() {
        let handle = handle();
        let mut counters = PublishCounters::default();

        write_encrypted_or_drop(
            &handle,
            None,
            MediaTrackKey::camera(),
            PlaintextMedia::from_encoder(vec![0x10; 8]),
            WriteKind::Audio,
            &mut counters,
            &mut KeyframeRecovery::default(),
        );

        assert_eq!((counters.offered, counters.write_failed), (1, 1));
    }

    #[test]
    fn inbound_audio_is_counted_and_passed_through_without_e2ee() {
        let handle = handle();
        let mut pc = handle.lock().expect("pc lock");
        let mut count = 0_u64;
        let event = PcEvent::AudioData {
            mid: "aud".to_owned(),
            data: WireMedia::from_network(vec![1, 2, 3]),
            contiguous: true,
        };

        let out = log_and_decrypt_event(&mut pc, event, None, &mut count)
            .expect("unencrypted audio passes through");
        drop(pc);

        assert_eq!(count, 1);
        assert!(
            matches!(&out, PcEvent::AudioData { mid, contiguous: true, .. } if mid == "aud"),
            "{out:?}"
        );
    }

    /// `pc_io_loop` owns the publisher connection: it must work through its commands and end
    /// only on `Shutdown`. A body that returns at once would drop every queued frame.
    #[test]
    fn the_publisher_loop_works_through_its_commands_and_ends_on_shutdown() {
        let handle = handle();
        let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").expect("loopback bind"));
        let (cmd_tx, cmd_rx) = mpsc::channel::<PcCommand>(4);
        let (event_tx, _event_rx) = mpsc::channel(4);
        cmd_tx
            .try_send(PcCommand::WriteVideo(
                MediaTrackKey::camera(),
                PlaintextMedia::from_encoder(vec![0x10; 32]),
                VideoCodec::Vp8,
            ))
            .expect("queue has room");
        cmd_tx
            .try_send(PcCommand::Shutdown)
            .expect("queue has room");

        pc_io_loop(
            Arc::clone(&handle),
            socket,
            Some(cmd_rx),
            event_tx,
            EncryptionPolicy::default(),
            None,
            None,
        );

        assert_eq!(video_write_failures(&handle), 1);
    }

    /// Publishing waited seconds for the connection because the io loop held its lock for the
    /// whole of every idle wait for a datagram and, the mutex being unfair, took it straight
    /// back. Anyone else who needed the connection -- an offer, an applied answer -- was
    /// starved. With the wait done unlocked, a locker gets in within a poll or two.
    #[test]
    fn an_idle_io_loop_leaves_the_connection_free_for_other_users() {
        let handle = handle();
        let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").expect("loopback bind"));
        let (cmd_tx, cmd_rx) = mpsc::channel::<PcCommand>(4);
        let (event_tx, _event_rx) = mpsc::channel(4);
        let io = {
            let handle = Arc::clone(&handle);
            std::thread::spawn(move || {
                pc_io_loop(
                    handle,
                    socket,
                    Some(cmd_rx),
                    event_tx,
                    EncryptionPolicy::default(),
                    None,
                    None,
                );
            })
        };
        std::thread::sleep(std::time::Duration::from_millis(100));

        let mut worst = std::time::Duration::ZERO;
        for _ in 0..25 {
            let asked = std::time::Instant::now();
            drop(handle.lock().expect("pc lock"));
            worst = worst.max(asked.elapsed());
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        cmd_tx
            .try_send(PcCommand::Shutdown)
            .expect("queue has room");
        io.join().expect("io loop ends");

        assert!(
            worst < std::time::Duration::from_millis(200),
            "the connection was unavailable for {worst:?} while the io loop sat idle"
        );
    }

    /// A frame queued while the loop waits on its socket is taken at once, not when the wait
    /// times out: the wake ends the wait, and is discarded rather than handed over as media.
    #[test]
    fn a_wake_ends_the_loops_wait_without_reaching_the_connection() {
        use super::receive_phase;
        use crate::livekit::write_wake::WriteWake;
        use std::time::{Duration, Instant};

        let socket = UdpSocket::bind("0.0.0.0:0").expect("bind");
        let (wake, receipt) = WriteWake::for_socket(&socket).expect("wake");
        let handle = handle();
        handle.lock().expect("pc lock").wake_source = Some(receipt.source);
        let mut recv_buf = vec![0u8; 2000];

        wake.ring();
        let started = Instant::now();
        assert!(receive_phase(
            &handle,
            &socket,
            &mut recv_buf,
            Duration::from_secs(10)
        ));

        assert!(
            started.elapsed() < Duration::from_secs(2),
            "the wake ended the wait, which took {:?}",
            started.elapsed()
        );
        assert_eq!(
            handle.lock().expect("pc lock").recv_log_count,
            0,
            "the wake was not fed to the connection"
        );
    }

    /// A frame lost after the writer took it leaves the frames behind it undecodable. The
    /// producer is asked for a keyframe when the next frame gets through, once, and for the
    /// track that lost it.
    #[test]
    fn a_keyframe_is_asked_for_when_video_flows_again_after_a_loss() {
        let requests = Arc::new(KeyframeRequests::default());
        let mut recovery = KeyframeRecovery::new(Some(Arc::clone(&requests)));
        let screen = MediaTrackKey::screen_share();

        recovery.sent(screen, false);
        assert!(!requests.take(PlatformTrack::Screen), "nothing was lost");

        recovery.lost(screen);
        recovery.lost(screen);
        assert!(
            !requests.take(PlatformTrack::Screen),
            "no ask while nothing can be sent"
        );
        recovery.sent(screen, false);
        assert!(requests.take(PlatformTrack::Screen));
        assert!(
            !requests.take(PlatformTrack::Camera),
            "the camera lost nothing"
        );
        recovery.sent(screen, false);
        assert!(!requests.take(PlatformTrack::Screen), "asked once per loss");
    }

    /// When the first frame through after a loss is a keyframe, receivers can start on it.
    #[test]
    fn a_keyframe_after_a_loss_needs_no_ask() {
        let requests = Arc::new(KeyframeRequests::default());
        let mut recovery = KeyframeRecovery::new(Some(Arc::clone(&requests)));
        recovery.lost(MediaTrackKey::camera());
        recovery.sent(MediaTrackKey::camera(), true);
        recovery.sent(MediaTrackKey::camera(), false);
        assert!(!requests.take(PlatformTrack::Camera));

        recovery.lost(MediaTrackKey::microphone());
        recovery.sent(MediaTrackKey::microphone(), false);
        assert!(
            !recovery.is_broken(MediaTrackKey::microphone()),
            "audio has no keyframes"
        );
    }

    /// The share's first keyframe is written before the far end has answered its section,
    /// and the write fails. That loss is recorded, so the frame that does get through asks.
    #[test]
    fn a_video_frame_the_connection_refuses_is_recorded_as_lost() {
        let handle = handle();
        let mut counters = PublishCounters::default();
        let mut recovery = KeyframeRecovery::default();
        let screen = MediaTrackKey::screen_share();
        write_encrypted_or_drop(
            &handle,
            None,
            screen,
            PlaintextMedia::from_encoder(vec![0, 0, 0, 1, 0x65, 0x88]),
            WriteKind::Video(VideoCodec::H264),
            &mut counters,
            &mut recovery,
        );
        assert_eq!(counters.write_failed, 1, "the track has no section yet");
        assert!(recovery.is_broken(screen));
        assert!(!recovery.is_broken(MediaTrackKey::camera()));
    }

    #[test]
    fn a_keyframe_ask_on_a_video_mid_latches_that_track_only() {
        use super::{KeyframeRequests, PlatformTrack, note_keyframe_request};
        use elementium_types::MediaTrackKey;
        use std::collections::HashMap;
        use str0m::media::Mid;

        let send_mids = HashMap::from([
            (MediaTrackKey::microphone(), Mid::from("0")),
            (MediaTrackKey::camera(), Mid::from("1")),
            (MediaTrackKey::screen_share(), Mid::from("2")),
        ]);
        let requests = KeyframeRequests::default();

        note_keyframe_request(&requests, &send_mids, "2");
        assert!(requests.take(PlatformTrack::Screen));
        assert!(!requests.take(PlatformTrack::Camera));

        note_keyframe_request(&requests, &send_mids, "0");
        note_keyframe_request(&requests, &send_mids, "9");
        assert!(
            !requests.take(PlatformTrack::Camera),
            "audio and unknown mids ask for nothing"
        );
    }
}
