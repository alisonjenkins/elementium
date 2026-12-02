//! One WHIP session: a receive-only str0m `Rtc` on this machine's UDP sockets.
//!
//! OBS offers, this answers as ICE-lite with a host candidate on `127.0.0.1`, and str0m
//! does DTLS-SRTP and depacketises. What comes out of `Event::MediaData` is already a whole
//! Annex B access unit (video) or Opus packet (audio); it passes the stream gate and goes
//! on as [`EncodedMedia`] without being decoded.
//!
//! Datagrams from anywhere but this machine are dropped before str0m sees them: the SDP lists
//! OBS's LAN candidates, and the endpoint must stay local regardless (research R1). An address
//! counts as this machine's when a socket can bind to it.
//!
//! OBS's ICE agent gathers no loopback candidate and binds one socket per interface, so its
//! checks to `127.0.0.1` may never be paired or delivered. So the answer also carries a host
//! candidate on each of OBS's candidate addresses that is this machine's: OBS then checks
//! from its LAN socket to the same address, which never leaves the machine. Those sockets
//! still drop anything not from this machine; Linux refuses a packet arriving from the
//! network with one of its own addresses as the source, so that check holds there too.

use std::borrow::Cow;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use elementium_codec::h264_slice_header::move_pps_id_into_the_clear;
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
use tokio::task::JoinHandle;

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
    let mut sockets = vec![
        media_socket(IpAddr::V4(Ipv4Addr::LOCALHOST))
            .map_err(|e| failed("binding the media socket", &e))?,
    ];
    let offered: Vec<String> = offer
        .lines()
        .filter(|l| l.starts_with("a=candidate:"))
        .map(candidate_summary)
        .collect();
    tracing::info!(candidates = %offered.join(", "), "WHIP offer");
    let mut own = own_candidate_addresses(offer);
    if own.is_empty() {
        // An offer without usable candidates (trickled later, or names): meet OBS on the
        // address this machine sends from, which its per-interface sockets include.
        own.extend(primary_address());
    }
    for ip in own {
        match media_socket(ip) {
            Ok(socket) => sockets.push(socket),
            Err(error) => tracing::info!(%ip, %error, "no media socket on this address"),
        }
    }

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
    for (local, _) in &sockets {
        let candidate =
            Candidate::host(*local, "udp").map_err(|e| failed("the local candidate", &e))?;
        rtc.add_local_candidate(candidate);
    }
    let offer = SdpOffer::from_sdp_string(offer).map_err(|e| OfferRefusal::NotAcceptable {
        reason: format!("the offer is not valid SDP: {e}"),
    })?;
    let answer = rtc
        .sdp_api()
        .accept_offer(offer)
        .map_err(|e| failed("answering the offer", &e))?;
    let locals: Vec<String> = sockets.iter().map(|(a, _)| a.to_string()).collect();
    tracing::info!(local = %locals.join(" "), "WHIP session answered");
    tokio::spawn(drive(Loop {
        rtc,
        sockets,
        frames,
        shared,
        config,
        state: StreamState::new(now),
        sources: Sources::default(),
    }));
    Ok(answer.to_sdp_string())
}

/// Most extra media sockets a session opens, one per address of this machine OBS offered.
const MAX_OWN_ADDRESSES: usize = 8;

/// A non-blocking media socket on `ip`, with its address.
fn media_socket(ip: IpAddr) -> std::io::Result<(SocketAddr, Arc<UdpSocket>)> {
    let socket = std::net::UdpSocket::bind(SocketAddr::new(ip, 0))?;
    socket.set_nonblocking(true)?;
    let local = socket.local_addr()?;
    Ok((local, Arc::new(UdpSocket::from_std(socket)?)))
}

/// The addresses of OBS's UDP candidates that are this machine's, other than loopback and
/// link-local (whose scope a candidate cannot carry): each one, once, up to
/// [`MAX_OWN_ADDRESSES`].
fn own_candidate_addresses(offer: &str) -> Vec<IpAddr> {
    let mut own: Vec<IpAddr> = Vec::new();
    for ip in offer.lines().filter_map(candidate_address) {
        if own.len() >= MAX_OWN_ADDRESSES {
            break;
        }
        let usable = !ip.is_loopback()
            && !ip.is_unspecified()
            && !is_link_local(ip)
            && !own.contains(&ip)
            && std::net::UdpSocket::bind(SocketAddr::new(ip, 0)).is_ok();
        if usable {
            own.push(ip);
        }
    }
    own
}

/// An `a=candidate` line reduced to transport, address, port and type, for the log.
fn candidate_summary(line: &str) -> String {
    let fields: Vec<&str> = line.split_whitespace().collect();
    let pick = |i: usize| fields.get(i).copied().unwrap_or("?");
    format!("{} {}:{} {}", pick(2), pick(4), pick(5), pick(7))
}

/// The address this machine sends from by default, if it has one other than loopback.
/// Connecting a UDP socket only picks a route; nothing is sent.
fn primary_address() -> Option<IpAddr> {
    let probe =
        std::net::UdpSocket::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0)).ok()?;
    probe
        .connect(SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1)), 9))
        .ok()?;
    let ip = probe.local_addr().ok()?.ip();
    (!ip.is_loopback() && !ip.is_unspecified()).then_some(ip)
}

/// The address of an `a=candidate` line for UDP, if the line is one.
fn candidate_address(line: &str) -> Option<IpAddr> {
    // a=candidate:<foundation> <component> <transport> <priority> <address> <port> typ <type>
    let fields: Vec<&str> = line
        .trim()
        .strip_prefix("a=candidate:")?
        .split_whitespace()
        .collect();
    let transport = fields.get(2)?;
    if !transport.eq_ignore_ascii_case("udp") {
        return None;
    }
    fields.get(4)?.parse().ok()
}

const fn is_link_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_link_local(),
        IpAddr::V6(v6) => v6.is_unicast_link_local(),
    }
}

/// Everything the session loop owns.
struct Loop {
    rtc: Rtc,
    /// Each media socket with its address; the first is loopback.
    sockets: Vec<(SocketAddr, Arc<UdpSocket>)>,
    frames: mpsc::Sender<EncodedMedia>,
    shared: Arc<SessionShared>,
    config: SessionConfig,
    state: StreamState,
    sources: Sources,
}

/// Most foreign sources remembered (and logged).
const MAX_FOREIGN: usize = 64;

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
        if self.foreign.len() >= MAX_FOREIGN {
            // The sockets on LAN addresses can hear the LAN: stop learning, keep refusing.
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
    /// The stream's SPS and PPS, for keyframes OBS sends without them.
    parameter_sets: gate::ParameterSets,
    /// Whether a keyframe has been completed with them yet, so the log says so once.
    completed_logged: bool,
    /// Whether removing unneeded NAL units has been logged yet.
    trimmed_logged: bool,
    /// From the latest SPS: what keyframes need to have their PPS id moved into the clear.
    frame_num_bits: Option<u8>,
    /// Datagrams from this machine handed to str0m, and the first one's source, for the log.
    received: u64,
    first_source: Option<SocketAddr>,
}

impl StreamState {
    const fn new(now: Instant) -> Self {
        Self {
            video_mid: None,
            last_media: now,
            last_pli: None,
            awaiting_keyframe: true,
            parameter_sets: gate::ParameterSets::new(),
            completed_logged: false,
            trimmed_logged: false,
            frame_num_bits: None,
            received: 0,
            first_source: None,
        }
    }
}

/// A datagram one of the media sockets received.
struct Datagram {
    data: Vec<u8>,
    source: SocketAddr,
    destination: SocketAddr,
}

/// Datagrams queued between the socket readers and the loop before more are dropped.
const DATAGRAM_QUEUE: usize = 512;

/// Read `socket` (bound to `local`) into `to` until the session ends.
fn read_socket(
    local: SocketAddr,
    socket: Arc<UdpSocket>,
    to: mpsc::Sender<Datagram>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut buf = vec![0_u8; 2000];
        while let Ok((len, source)) = socket.recv_from(&mut buf).await {
            let datagram = Datagram {
                data: buf.get(..len).unwrap_or_default().to_vec(),
                source,
                destination: local,
            };
            if let Err(mpsc::error::TrySendError::Closed(_)) = to.try_send(datagram) {
                break;
            }
        }
    })
}

async fn drive(mut l: Loop) {
    let (to_loop, mut datagrams) = mpsc::channel(DATAGRAM_QUEUE);
    let readers: Vec<JoinHandle<()>> = l
        .sockets
        .iter()
        .map(|(local, socket)| read_socket(*local, Arc::clone(socket), to_loop.clone()))
        .collect();
    drop(to_loop);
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
            received = datagrams.recv() => {
                if let Some(datagram) = received {
                    receive(&mut l, &datagram);
                }
            }
            () = tokio::time::sleep(wait) => {}
            () = l.shared.stop.notified() => break EncodedShareEnd::Stopped,
        }
        if l.frames.is_closed() {
            break EncodedShareEnd::Stopped;
        }
    };
    let first = l
        .state
        .first_source
        .map_or_else(|| "none".to_owned(), |s| s.to_string());
    tracing::info!(%reason, received = l.state.received, first_source = %first, "WHIP session ended");
    for reader in readers {
        reader.abort();
    }
    l.shared.end(reason);
    l.rtc.disconnect();
}

/// Feed a datagram to str0m, if it came from this machine.
fn receive(l: &mut Loop, datagram: &Datagram) {
    if !l.sources.is_own(datagram.source.ip()) {
        return;
    }
    l.state.received = l.state.received.saturating_add(1);
    l.state.first_source.get_or_insert(datagram.source);
    let Ok(contents) = datagram.data.as_slice().try_into() else {
        return;
    };
    let input = Input::Receive(
        Instant::now(),
        Receive {
            proto: Protocol::Udp,
            source: datagram.source,
            destination: datagram.destination,
            contents,
        },
    );
    if let Err(error) = l.rtc.handle_input(input) {
        if l.state.received <= 3 {
            tracing::info!(%error, source = %datagram.source, "WHIP datagram refused by str0m");
        } else {
            tracing::debug!(%error, "WHIP datagram refused by str0m");
        }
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
                // From the socket str0m chose: the candidate the check or media belongs to.
                let socket = l
                    .sockets
                    .iter()
                    .find(|(local, _)| *local == transmit.source)
                    .or_else(|| l.sockets.first())
                    .map(|(_, socket)| Arc::clone(socket));
                let Some(socket) = socket else {
                    continue;
                };
                if let Err(error) = socket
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
        Event::IceConnectionStateChange(state) => {
            tracing::info!(?state, "WHIP ICE state");
            Ok(())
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
        l.state.frame_num_bits = sps.frame_num_bits;
    }
    // Every access unit, forwarded or not, so the parameter sets are known before they are
    // needed.
    let completed = l.state.parameter_sets.complete(&data.data, unit.keyframe);
    if completed.is_some() && !std::mem::replace(&mut l.state.completed_logged, true) {
        tracing::info!("WHIP keyframes arrive without SPS/PPS; sending them with the stream's");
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
    let frame = completed.as_deref().unwrap_or(&data.data);
    let trimmed = gate::essential_units(frame);
    if let Some((kept, removed)) = &trimmed
        && !std::mem::replace(&mut l.state.trimmed_logged, true)
    {
        tracing::info!(
            ?removed,
            before = frame.len(),
            after = kept.len(),
            keyframe = unit.keyframe,
            "WHIP frames carry NAL units receivers do not need; sending parameter sets and \
             slices only"
        );
    }
    // The trimmed copy is handed on as it is; only an untrimmed frame still needs copying out
    // of str0m's buffer.
    let frame = trimmed.map_or(Cow::Borrowed(frame), |(kept, _)| Cow::Owned(kept));
    if !forward(
        l,
        EncodedMedia {
            track: TrackKind::Screen,
            keyframe: unit.keyframe,
            data: PlaintextMedia::from_encoder(clear_pps_id(l, unit.keyframe, frame)),
        },
    ) {
        // A dropped video frame breaks the frames after it the same way a lost one does.
        l.state.awaiting_keyframe = true;
        l.shared.request_keyframe();
    }
    Ok(())
}

/// x264 marks IDR slices `slice_type` 7, which puts the PPS id past the bytes `LiveKit`'s
/// encryption leaves in the clear, and Chromium then drops every keyframe ("No PPS with
/// id"), so Element shows a grey tile. Rewrite them the way the VAAPI encoder does.
fn clear_pps_id(l: &Loop, keyframe: bool, frame: Cow<'_, [u8]>) -> Vec<u8> {
    let rewritten = keyframe
        .then_some(l.state.frame_num_bits)
        .flatten()
        .and_then(|bits| move_pps_id_into_the_clear(&frame, bits));
    if rewritten.is_some() {
        tracing::debug!("WHIP keyframe slice_type rewritten so its PPS id is in the clear");
    }
    rewritten.unwrap_or_else(|| frame.into_owned())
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

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr};

    use super::{candidate_address, own_candidate_addresses};

    #[test]
    fn a_udp_candidate_line_gives_its_address() {
        let line = "a=candidate:1 1 UDP 2130706431 192.0.2.7 50000 typ host";
        assert_eq!(
            candidate_address(line),
            Some(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 7)))
        );
    }

    #[test]
    fn tcp_and_other_lines_give_nothing() {
        assert_eq!(
            candidate_address("a=candidate:1 1 TCP 2130706431 192.0.2.7 9 typ host tcptype active"),
            None
        );
        assert_eq!(candidate_address("a=mid:0"), None);
        assert_eq!(
            candidate_address("a=candidate:1 1 udp 1 obs.local 5 typ host"),
            None
        );
    }

    /// Addresses that are not this machine's, loopback and link-local get no socket.
    #[test]
    fn only_this_machines_routable_addresses_are_kept() {
        let offer = "a=candidate:1 1 udp 1 192.0.2.7 5 typ host\r\n\
                     a=candidate:2 1 udp 1 127.0.0.1 6 typ host\r\n\
                     a=candidate:3 1 udp 1 169.254.3.4 7 typ host\r\n";
        assert!(own_candidate_addresses(offer).is_empty());
    }
}
