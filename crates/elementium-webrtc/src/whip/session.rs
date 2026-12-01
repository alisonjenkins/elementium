//! One WHIP session: a receive-only str0m `Rtc` on a loopback UDP socket.
//!
//! OBS offers, this answers as ICE-lite with one host candidate on `127.0.0.1`, and str0m
//! does DTLS-SRTP and depacketises. What comes out of `Event::MediaData` is already a whole
//! Annex B access unit (video) or Opus packet (audio); it passes the stream gate and goes
//! on as [`EncodedMedia`] without being decoded.
//!
//! Datagrams from anywhere but this machine are dropped before str0m sees them: the SDP lists
//! OBS's LAN candidates, and the endpoint must stay local regardless (research R1). OBS's ICE
//! agent sends from a socket bound to its LAN candidate, so its datagrams reach the loopback
//! socket with the machine's own LAN address as their source; an address counts as this
//! machine's when a socket can bind to it.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use elementium_platform::call_media::TrackKind;
use elementium_platform::encoded_share::{EncodedMedia, EncodedShareEnd};
use elementium_types::PlaintextMedia;
use str0m::change::SdpOffer;
use str0m::format::Codec;
use str0m::media::{KeyframeRequestKind, MediaData, Mid};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc, RtcConfig};
use tokio::net::UdpSocket;
use tokio::sync::{Notify, mpsc};

use super::gate::{self, GateRefusal};
use super::http::OfferRefusal;

/// How a session behaves; the defaults are the spec's.
#[derive(Debug, Clone, Copy)]
pub struct SessionConfig {
    /// End the session when nothing arrives for this long.
    pub no_media: Duration,
    /// Send at most one PLI per this interval.
    pub keyframe_interval: Duration,
    /// Longest the loop sleeps, so stop and keyframe asks are noticed promptly.
    pub tick: Duration,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            no_media: Duration::from_secs(10),
            keyframe_interval: Duration::from_millis(500),
            tick: Duration::from_millis(20),
        }
    }
}

/// State a session shares with whoever reads its frames.
#[derive(Debug, Default)]
pub struct SessionShared {
    keyframe_wanted: AtomicBool,
    stop: Notify,
    ended: Mutex<Option<EncodedShareEnd>>,
    size: Mutex<Option<(u32, u32)>>,
    /// Frames thrown away because the reader was behind.
    pub dropped: AtomicU64,
    /// PLIs sent to OBS.
    pub plis_sent: AtomicU64,
}

impl SessionShared {
    /// Ask OBS for a keyframe; coalesced and rate-limited by the session loop.
    pub fn request_keyframe(&self) {
        self.keyframe_wanted.store(true, Ordering::Release);
    }

    /// End the session from this side.
    pub fn stop(&self) {
        self.end(EncodedShareEnd::Stopped);
        self.stop.notify_one();
    }

    #[must_use]
    pub fn end_reason(&self) -> Option<EncodedShareEnd> {
        self.ended
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    #[must_use]
    pub fn size(&self) -> Option<(u32, u32)> {
        *self.size.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Record why it ended; the first reason wins.
    pub fn end(&self, reason: EncodedShareEnd) {
        self.ended
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_or_insert(reason);
    }

    fn set_size(&self, size: (u32, u32)) {
        *self.size.lock().unwrap_or_else(PoisonError::into_inner) = Some(size);
    }
}

/// Answer `offer` and start the session's loop on the current tokio runtime. Frames go to
/// `frames`; dropping the receiver ends the session.
///
/// # Errors
/// [`OfferRefusal::NotAcceptable`] when the offer gate refuses, [`OfferRefusal::Failed`] when
/// the socket or str0m cannot be set up.
pub fn accept(
    offer: &str,
    frames: mpsc::Sender<EncodedMedia>,
    shared: Arc<SessionShared>,
    config: SessionConfig,
) -> Result<String, OfferRefusal> {
    gate::check_offer(offer).map_err(|refusal| OfferRefusal::NotAcceptable {
        reason: refusal.to_string(),
    })?;
    let failed = |what: &str, error: &dyn std::fmt::Display| OfferRefusal::Failed {
        reason: format!("{what}: {error}"),
    };
    let socket = std::net::UdpSocket::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
        .map_err(|e| failed("binding the media socket", &e))?;
    socket
        .set_nonblocking(true)
        .map_err(|e| failed("configuring the media socket", &e))?;
    let local = socket
        .local_addr()
        .map_err(|e| failed("reading the media socket", &e))?;
    let socket =
        UdpSocket::from_std(socket).map_err(|e| failed("registering the media socket", &e))?;

    let now = Instant::now();
    let mut rtc = RtcConfig::new()
        .clear_codecs()
        .enable_opus(true, false)
        .enable_h264(true)
        .set_ice_lite(true)
        .build(now);
    // str0m's DTLS layer needs a timeout before any output is polled.
    rtc.handle_input(Input::Timeout(now))
        .map_err(|e| failed("starting the session", &e))?;
    let candidate = Candidate::host(local, "udp").map_err(|e| failed("the local candidate", &e))?;
    rtc.add_local_candidate(candidate);
    let offer = SdpOffer::from_sdp_string(offer).map_err(|e| OfferRefusal::NotAcceptable {
        reason: format!("the offer is not valid SDP: {e}"),
    })?;
    let answer = rtc
        .sdp_api()
        .accept_offer(offer)
        .map_err(|e| failed("answering the offer", &e))?;
    tracing::info!(%local, "WHIP session answered");
    tokio::spawn(drive(Loop {
        rtc,
        socket,
        local,
        frames,
        shared,
        config,
        state: StreamState::new(now),
        sources: Sources::default(),
    }));
    Ok(answer.to_sdp_string())
}

/// Everything the session loop owns.
struct Loop {
    rtc: Rtc,
    socket: UdpSocket,
    local: SocketAddr,
    frames: mpsc::Sender<EncodedMedia>,
    shared: Arc<SessionShared>,
    config: SessionConfig,
    state: StreamState,
    sources: Sources,
}

/// Which datagram sources are this machine, learnt as they arrive.
#[derive(Default)]
struct Sources {
    own: Vec<IpAddr>,
    foreign: Vec<IpAddr>,
}

impl Sources {
    /// Whether `ip` is one of this machine's addresses. Each address is checked once; a
    /// foreign one is logged once.
    fn is_own(&mut self, ip: IpAddr) -> bool {
        if ip.is_loopback() || self.own.contains(&ip) {
            return true;
        }
        if self.foreign.contains(&ip) {
            return false;
        }
        if std::net::UdpSocket::bind(SocketAddr::new(ip, 0)).is_ok() {
            self.own.push(ip);
            true
        } else {
            tracing::warn!(%ip, "WHIP media from off this machine dropped");
            self.foreign.push(ip);
            false
        }
    }
}

/// What the loop has learnt about the stream.
struct StreamState {
    video_mid: Option<Mid>,
    last_media: Instant,
    last_pli: Option<Instant>,
    /// After a gap or a drop: forward no video until a keyframe.
    awaiting_keyframe: bool,
}

impl StreamState {
    const fn new(now: Instant) -> Self {
        Self {
            video_mid: None,
            last_media: now,
            last_pli: None,
            awaiting_keyframe: true,
        }
    }
}

async fn drive(mut l: Loop) {
    let mut buf = vec![0_u8; 2000];
    let reason = loop {
        let deadline = match pump_outputs(&mut l).await {
            Ok(deadline) => deadline,
            Err(reason) => break reason,
        };
        if let Some(reason) = housekeeping(&mut l, Instant::now()) {
            break reason;
        }
        let wait = deadline
            .saturating_duration_since(Instant::now())
            .min(l.config.tick);
        tokio::select! {
            received = l.socket.recv_from(&mut buf) => {
                if let Ok((len, source)) = received {
                    receive(&mut l, buf.get(..len).unwrap_or_default(), source);
                }
            }
            () = tokio::time::sleep(wait) => {}
            () = l.shared.stop.notified() => break EncodedShareEnd::Stopped,
        }
        if l.frames.is_closed() {
            break EncodedShareEnd::Stopped;
        }
    };
    tracing::info!(%reason, "WHIP session ended");
    l.shared.end(reason);
    l.rtc.disconnect();
}

/// Feed a datagram to str0m, if it came from this machine.
fn receive(l: &mut Loop, datagram: &[u8], source: SocketAddr) {
    if !l.sources.is_own(source.ip()) {
        return;
    }
    let Ok(contents) = datagram.try_into() else {
        return;
    };
    let input = Input::Receive(
        Instant::now(),
        Receive {
            proto: Protocol::Udp,
            source,
            destination: l.local,
            contents,
        },
    );
    if let Err(error) = l.rtc.handle_input(input) {
        tracing::debug!(%error, "WHIP datagram refused by str0m");
    }
}

/// Send what str0m wants sent and handle its events, until it asks to be woken later.
async fn pump_outputs(l: &mut Loop) -> Result<Instant, EncodedShareEnd> {
    loop {
        l.rtc
            .handle_input(Input::Timeout(Instant::now()))
            .map_err(|_| EncodedShareEnd::ConnectionLost)?;
        match l.rtc.poll_output() {
            Ok(Output::Transmit(transmit)) => {
                if let Err(error) = l
                    .socket
                    .send_to(&transmit.contents, transmit.destination)
                    .await
                {
                    tracing::debug!(%error, "WHIP send failed");
                }
            }
            Ok(Output::Event(event)) => on_event(l, event)?,
            Ok(Output::Timeout(deadline)) => return Ok(deadline),
            Err(error) => {
                tracing::warn!(%error, "WHIP session failed");
                return Err(EncodedShareEnd::ConnectionLost);
            }
        }
    }
}

fn on_event(l: &mut Loop, event: Event) -> Result<(), EncodedShareEnd> {
    match event {
        Event::IceConnectionStateChange(IceConnectionState::Disconnected) => {
            Err(EncodedShareEnd::ConnectionLost)
        }
        Event::Connected => {
            tracing::info!("WHIP media connected");
            Ok(())
        }
        Event::MediaData(data) => on_media(l, &data),
        _ => Ok(()),
    }
}

fn on_media(l: &mut Loop, data: &MediaData) -> Result<(), EncodedShareEnd> {
    l.state.last_media = Instant::now();
    match data.params.spec().codec {
        Codec::Opus => {
            forward(
                l,
                EncodedMedia {
                    track: TrackKind::ScreenAudio,
                    keyframe: false,
                    data: PlaintextMedia::from_encoder(data.data.to_vec()),
                },
            );
            Ok(())
        }
        Codec::H264 => on_video(l, data),
        other => {
            tracing::debug!(?other, "WHIP media in an unexpected codec dropped");
            Ok(())
        }
    }
}

fn on_video(l: &mut Loop, data: &MediaData) -> Result<(), EncodedShareEnd> {
    l.state.video_mid.get_or_insert(data.mid);
    let unit =
        gate::inspect(&data.data).map_err(|refusal: GateRefusal| EncodedShareEnd::Unsupported {
            reason: refusal.to_string(),
        })?;
    if let Some(sps) = unit.sps {
        l.shared.set_size((sps.width, sps.height));
    }
    if !data.contiguous && !unit.keyframe {
        // A gap: frames after it reference what was lost. Wait for a keyframe and ask for one.
        l.state.awaiting_keyframe = true;
        l.shared.request_keyframe();
    }
    if unit.keyframe {
        l.state.awaiting_keyframe = false;
    }
    if l.state.awaiting_keyframe {
        l.shared.request_keyframe();
        return Ok(());
    }
    if !forward(
        l,
        EncodedMedia {
            track: TrackKind::Screen,
            keyframe: unit.keyframe,
            data: PlaintextMedia::from_encoder(data.data.to_vec()),
        },
    ) {
        // A dropped video frame breaks the frames after it the same way a lost one does.
        l.state.awaiting_keyframe = true;
        l.shared.request_keyframe();
    }
    Ok(())
}

/// Hand a frame on without waiting; `false` when the reader is behind and it was dropped.
fn forward(l: &Loop, media: EncodedMedia) -> bool {
    let sent = l.frames.try_send(media).is_ok();
    if !sent {
        l.shared.dropped.fetch_add(1, Ordering::Relaxed);
    }
    sent
}

/// Keyframe asks and the no-media timeout.
fn housekeeping(l: &mut Loop, now: Instant) -> Option<EncodedShareEnd> {
    if now.saturating_duration_since(l.state.last_media) >= l.config.no_media {
        return Some(EncodedShareEnd::NoMedia {
            seconds: l.config.no_media.as_secs(),
        });
    }
    let due = l
        .state
        .last_pli
        .is_none_or(|last| now.saturating_duration_since(last) >= l.config.keyframe_interval);
    if due
        && let Some(mid) = l.state.video_mid
        && l.shared.keyframe_wanted.swap(false, Ordering::AcqRel)
    {
        let sent = l
            .rtc
            .writer(mid)
            .map(|mut writer| writer.request_keyframe(None, KeyframeRequestKind::Pli));
        if matches!(sent, Some(Ok(()))) {
            l.state.last_pli = Some(now);
            l.shared.plis_sent.fetch_add(1, Ordering::Relaxed);
        }
    }
    None
}
