//! Browser call media: `CallMediaBackend` over `RTCPeerConnection` with `LiveKit` signalling
//! on a browser `WebSocket` (T147, research R6).
//!
//! This file is the pure half: join URLs, protobuf framing, the room and publish state
//! machine, stream-id parsing, error mapping and the stats mapping. It builds and is tested
//! natively. The half that touches the browser is `browser` (wasm32 only).
//!
//! The protocol behaviour mirrors `elementium-webrtc`'s `livekit` module, which cannot be
//! depended on from wasm32 (str0m, tokio): the same join query, the same subscriber and
//! publisher split, the same `PA_<sid>|TR_<sid>` stream ids, one outstanding publisher offer.

use std::collections::HashMap;

use elementium_platform::CodecImpl;
use elementium_platform::call_media::{
    ConnectError, InboundTrackStats, OutboundVideoStats, ParticipantId, TrackId, TrackKind,
    VideoTrackSource,
};
use elementium_types::MediaTrackKey;
use livekit_protocol as lk;
use prost::Message as _;
use serde::{Deserialize, Serialize};

use crate::stats::{InboundHealth, OutboundHealth};

#[cfg(target_arch = "wasm32")]
mod browser;
#[cfg(target_arch = "wasm32")]
pub use browser::{
    Dialed, SignalDialer, SignalEvent, SignalLink, TrackProvider, WebCallMedia, WebMediaSession,
    WebSocketDialer,
};

/// What this client reports as its SDK in the join query. Decided overnight, review: the same
/// value as the native client, so the SFU treats both alike.
const SDK_NAME: &str = "rust";
/// Signalling protocol version in the join query; the native client's.
const PROTOCOL_VERSION: &str = "9";

// ---------------------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------------------

/// Why the SFU URL cannot be turned into a join URL.
#[derive(Debug, thiserror::Error)]
pub enum JoinUrlError {
    #[error("invalid SFU URL {url:?}")]
    Invalid {
        url: String,
        #[source]
        source: url::ParseError,
    },
    #[error("unsupported SFU URL scheme {scheme:?} (expected http, https, ws or wss)")]
    UnsupportedScheme { scheme: String },
    #[error("SFU URL {url:?} cannot have its scheme rewritten to {to:?}")]
    SchemeRewrite { url: String, to: &'static str },
}

/// The faults this module reports through `ConnectError::Signalling` and
/// `SessionError::Transport`.
#[derive(Debug, thiserror::Error)]
pub enum WebMediaError {
    #[error("the SFU URL is unusable")]
    JoinUrl(#[from] JoinUrlError),
    #[error("the browser refused to open the signalling socket: {detail}")]
    SocketOpen { detail: String },
    #[error("the SFU closed the signalling socket before the join response (code {code})")]
    ClosedBeforeJoin { code: u16, reason: String },
    #[error("the SFU asked this client to leave before the join response (reason {reason})")]
    LeftBeforeJoin { reason: i32 },
    #[error("a signalling message could not be decoded")]
    Decode(#[source] prost::DecodeError),
    #[error("the signalling socket is closed")]
    SignalClosed,
    #[error("frame encryption is unavailable: {detail}")]
    E2ee { detail: String },
    #[error("no local {track:?} track is available to publish")]
    NoLocalTrack { track: TrackKind },
    #[error("the SFU did not confirm the published track {cid:?}")]
    PublishNotConfirmed { cid: String },
    #[error("the browser failed in {operation}: {detail}")]
    Browser {
        operation: &'static str,
        detail: String,
    },
}

/// What a failed signalling-socket open turned out to be.
///
/// The browser reports only that the socket failed (an `error` event, then close code 1006),
/// never the HTTP status of the upgrade. After a failure the dialer asks the SFU's
/// `/rtc/validate` endpoint, which answers with a real status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenFailure {
    Unauthorized,
    Unreachable,
    Signalling,
}

/// Classify the status `/rtc/validate` answered with; `None` when that request itself failed
/// at the network level.
///
/// Decided overnight, review: only 401 and 403 mean the grant was refused. `/rtc/validate` is
/// the endpoint livekit-client itself consults after a failed upgrade; its behaviour was not
/// checked against a live server here.
#[must_use]
pub const fn classify_validate_status(status: Option<u16>) -> OpenFailure {
    match status {
        None => OpenFailure::Unreachable,
        Some(401 | 403) => OpenFailure::Unauthorized,
        Some(_) => OpenFailure::Signalling,
    }
}

/// The [`ConnectError`] for `failure` at `url`; `source` is kept for the two variants that
/// carry one.
#[must_use]
pub fn connect_error(url: &str, failure: OpenFailure, source: WebMediaError) -> ConnectError {
    match failure {
        OpenFailure::Unauthorized => ConnectError::Unauthorized,
        OpenFailure::Unreachable => ConnectError::Unreachable {
            url: url.to_owned(),
            source: Box::new(source),
        },
        OpenFailure::Signalling => ConnectError::Signalling {
            source: Box::new(source),
        },
    }
}

// ---------------------------------------------------------------------------------------
// URLs
// ---------------------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum Family {
    /// `ws` / `wss`, for the signalling socket.
    Socket,
    /// `http` / `https`, for the validate request.
    Http,
}

fn rtc_url(sfu_url: &str, token: &str, path: &str, family: Family) -> Result<String, JoinUrlError> {
    let mut url = url::Url::parse(sfu_url).map_err(|source| JoinUrlError::Invalid {
        url: sfu_url.to_owned(),
        source,
    })?;
    let target = match (url.scheme(), family) {
        ("https" | "wss", Family::Socket) => "wss",
        ("http" | "ws", Family::Socket) => "ws",
        ("https" | "wss", Family::Http) => "https",
        ("http" | "ws", Family::Http) => "http",
        (scheme, _) => {
            return Err(JoinUrlError::UnsupportedScheme {
                scheme: scheme.to_owned(),
            });
        }
    };
    url.set_scheme(target)
        .map_err(|()| JoinUrlError::SchemeRewrite {
            url: sfu_url.to_owned(),
            to: target,
        })?;
    url.set_path(path);
    url.query_pairs_mut()
        .clear()
        .append_pair("access_token", token)
        .append_pair("auto_subscribe", "true")
        .append_pair("sdk", SDK_NAME)
        .append_pair("protocol", PROTOCOL_VERSION);
    Ok(url.to_string())
}

/// The signalling socket URL: `wss://<sfu>/rtc?access_token=...`. It carries the token, so it
/// must never be logged; log [`log_safe_url`] instead.
///
/// # Errors
///
/// [`JoinUrlError`] when `sfu_url` is not an http(s) or ws(s) URL.
pub fn join_url(sfu_url: &str, token: &str) -> Result<String, JoinUrlError> {
    rtc_url(sfu_url, token, "/rtc", Family::Socket)
}

/// The URL of the SFU's validate endpoint for the same grant.
///
/// # Errors
///
/// As [`join_url`].
pub fn validate_url(sfu_url: &str, token: &str) -> Result<String, JoinUrlError> {
    rtc_url(sfu_url, token, "/rtc/validate", Family::Http)
}

/// `url` with the access token replaced, safe for a log line.
#[must_use]
pub fn log_safe_url(url: &str) -> String {
    let Ok(mut parsed) = url::Url::parse(url) else {
        return "<unparseable url>".to_owned();
    };
    let pairs: Vec<(String, String)> = parsed
        .query_pairs()
        .map(|(k, v)| {
            if k == "access_token" {
                (k.into_owned(), "<redacted>".to_owned())
            } else {
                (k.into_owned(), v.into_owned())
            }
        })
        .collect();
    parsed.query_pairs_mut().clear().extend_pairs(pairs);
    parsed.to_string()
}

// ---------------------------------------------------------------------------------------
// Identities and track ids
// ---------------------------------------------------------------------------------------

/// The `LiveKit` identity Element Call uses: `<user id>:<device id>`.
#[must_use]
pub fn identity_of(participant: &ParticipantId) -> String {
    format!("{}:{}", participant.user_id, participant.device_id)
}

/// The inverse of [`identity_of`]. A Matrix user id contains a colon itself, so the device id
/// is what follows the last one. `None` when either half is empty.
#[must_use]
pub fn participant_of_identity(identity: &str) -> Option<ParticipantId> {
    let (user_id, device_id) = identity.rsplit_once(':')?;
    (!user_id.is_empty() && !device_id.is_empty()).then(|| ParticipantId {
        user_id: user_id.to_owned(),
        device_id: device_id.to_owned(),
    })
}

/// The shared track key (kind and source) for a platform track kind.
#[must_use]
pub const fn track_key(track: TrackKind) -> MediaTrackKey {
    match track {
        TrackKind::Camera => MediaTrackKey::camera(),
        TrackKind::Screen => MediaTrackKey::screen_share(),
        TrackKind::Microphone => MediaTrackKey::microphone(),
        TrackKind::ScreenAudio => MediaTrackKey::screen_share_audio(),
    }
}

const ALL_KINDS: [TrackKind; 4] = [
    TrackKind::Camera,
    TrackKind::Screen,
    TrackKind::Microphone,
    TrackKind::ScreenAudio,
];

/// Whether `track` carries video.
#[must_use]
pub const fn is_video(track: TrackKind) -> bool {
    matches!(track, TrackKind::Camera | TrackKind::Screen)
}

/// The id of a track this client publishes.
#[must_use]
pub fn local_track_id(track: TrackKind) -> TrackId {
    TrackId(track_key(track).cid_suffix())
}

/// The id of `track` as received from `identity`; the scheme the native backend uses.
#[must_use]
pub fn remote_track_id(identity: &str, track: TrackKind) -> TrackId {
    TrackId(format!("{identity}/{}", track_key(track).cid_suffix()))
}

/// The identity and kind a [`remote_track_id`] names.
#[must_use]
pub fn parse_remote_track_id(track_id: &TrackId) -> Option<(&str, TrackKind)> {
    let (identity, suffix) = track_id.0.rsplit_once('/')?;
    ALL_KINDS
        .into_iter()
        .find(|kind| track_key(*kind).cid_suffix() == suffix)
        .map(|kind| (identity, kind))
}

/// Split a stream id, `PA_xxx|TR_yyy`, into participant sid and track sid.
#[must_use]
pub fn split_stream_id(stream_id: &str) -> Option<(&str, &str)> {
    let (participant, track) = stream_id.split_once('|')?;
    (!participant.is_empty() && !track.is_empty()).then_some((participant, track))
}

/// The platform kind of a `LiveKit` track source.
#[must_use]
pub fn kind_of_source(raw: i32) -> Option<TrackKind> {
    match lk::TrackSource::try_from(raw).ok()? {
        lk::TrackSource::Camera => Some(TrackKind::Camera),
        lk::TrackSource::ScreenShare => Some(TrackKind::Screen),
        lk::TrackSource::Microphone => Some(TrackKind::Microphone),
        lk::TrackSource::ScreenShareAudio => Some(TrackKind::ScreenAudio),
        lk::TrackSource::Unknown => None,
    }
}

const fn lk_source(track: TrackKind) -> lk::TrackSource {
    match track {
        TrackKind::Camera => lk::TrackSource::Camera,
        TrackKind::Screen => lk::TrackSource::ScreenShare,
        TrackKind::Microphone => lk::TrackSource::Microphone,
        TrackKind::ScreenAudio => lk::TrackSource::ScreenShareAudio,
    }
}

// ---------------------------------------------------------------------------------------
// Signalling messages
// ---------------------------------------------------------------------------------------

/// The frame-encryption declaration for published tracks.
///
/// Our frame E2EE is AES-GCM in `LiveKit`'s own layout, so a track encrypted by the transform is announced as `Gcm`; one
/// sent in the clear as `None`. The two must agree or subscribers decode ciphertext.
#[must_use]
pub const fn declared_encryption(encrypted: bool) -> lk::encryption::Type {
    if encrypted {
        lk::encryption::Type::Gcm
    } else {
        lk::encryption::Type::None
    }
}

/// The video codec this backend asks the browser to send, and declares to the SFU.
pub const PUBLISH_VIDEO_CODEC: &str = "vp8";

/// The `AddTrackRequest` for publishing `track` under `cid`, which must equal the id of the
/// `MediaStreamTrack` (the SFU pairs it with the offer's `a=msid`).
#[must_use]
pub fn add_track_request(
    track: TrackKind,
    cid: &str,
    size: Option<(u32, u32)>,
    encrypted: bool,
) -> lk::AddTrackRequest {
    let key = track_key(track);
    let kind = if is_video(track) {
        lk::TrackType::Video
    } else {
        lk::TrackType::Audio
    };
    #[allow(deprecated)]
    lk::AddTrackRequest {
        cid: cid.to_owned(),
        name: format!("{}_{}", key.kind().as_str(), key.source().as_str()),
        r#type: kind.into(),
        source: lk_source(track).into(),
        width: size.map_or(0, |(w, _)| w),
        height: size.map_or(0, |(_, h)| h),
        simulcast_codecs: if is_video(track) {
            vec![lk::SimulcastCodec {
                codec: PUBLISH_VIDEO_CODEC.to_owned(),
                cid: cid.to_owned(),
                ..Default::default()
            }]
        } else {
            Vec::new()
        },
        backup_codec_policy: lk::BackupCodecPolicy::PreferRegression.into(),
        encryption: declared_encryption(encrypted).into(),
        ..Default::default()
    }
}

/// Frame `message` as a `SignalRequest`.
#[must_use]
pub fn encode_request(message: lk::signal_request::Message) -> Vec<u8> {
    lk::SignalRequest {
        message: Some(message),
    }
    .encode_to_vec()
}

/// Decode a `SignalResponse`; `Ok(None)` for one that carries no message.
///
/// # Errors
///
/// [`WebMediaError::Decode`] for bytes that are not a `SignalResponse`.
pub fn decode_response(
    bytes: &[u8],
) -> Result<Option<lk::signal_response::Message>, WebMediaError> {
    lk::SignalResponse::decode(bytes)
        .map(|response| response.message)
        .map_err(WebMediaError::Decode)
}

/// An ICE candidate in the JSON shape `LiveKit` carries in `TrickleRequest.candidate_init`
/// (the browser's `RTCIceCandidateInit`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Candidate {
    pub candidate: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sdp_mid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sdp_m_line_index: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username_fragment: Option<String>,
}

/// Which peer connection a trickled candidate belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Publisher,
    Subscriber,
}

impl Target {
    #[must_use]
    pub const fn to_lk(self) -> lk::SignalTarget {
        match self {
            Self::Publisher => lk::SignalTarget::Publisher,
            Self::Subscriber => lk::SignalTarget::Subscriber,
        }
    }

    #[must_use]
    pub fn from_lk(raw: i32) -> Self {
        if raw == i32::from(lk::SignalTarget::Publisher) {
            Self::Publisher
        } else {
            Self::Subscriber
        }
    }
}

/// The `Trickle` request for a local candidate.
///
/// # Errors
///
/// [`WebMediaError::Browser`] if the candidate cannot be serialised (it cannot, in practice).
pub fn trickle_request(
    target: Target,
    candidate: &Candidate,
) -> Result<lk::signal_request::Message, WebMediaError> {
    let candidate_init = serde_json::to_string(candidate).map_err(|e| WebMediaError::Browser {
        operation: "serialising an ICE candidate",
        detail: e.to_string(),
    })?;
    Ok(lk::signal_request::Message::Trickle(lk::TrickleRequest {
        candidate_init,
        target: target.to_lk().into(),
        r#final: false,
    }))
}

/// Parse the candidate in a received `Trickle`. An empty candidate (end of candidates) is
/// `Ok(None)`.
///
/// # Errors
///
/// [`WebMediaError::Browser`] when the JSON is not a candidate.
pub fn parse_candidate(candidate_init: &str) -> Result<Option<Candidate>, WebMediaError> {
    let candidate: Candidate =
        serde_json::from_str(candidate_init).map_err(|e| WebMediaError::Browser {
            operation: "reading a trickled ICE candidate",
            detail: e.to_string(),
        })?;
    Ok((!candidate.candidate.is_empty()).then_some(candidate))
}

// ---------------------------------------------------------------------------------------
// Room state
// ---------------------------------------------------------------------------------------

/// A change in who is in the room.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParticipantChange {
    Joined { identity: String },
    Left { identity: String },
}

#[derive(Debug, Default)]
struct Participant {
    identity: String,
    /// Track sid to what that track is, for tracks of a kind this client shows.
    tracks: HashMap<String, TrackKind>,
}

#[derive(Debug)]
struct Published {
    kind: TrackKind,
    cid: String,
    sid: Option<String>,
}

/// Who owns a received track.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Owner {
    pub identity: String,
    pub kind: TrackKind,
}

/// The state a joined room keeps: participants, what we have published, and the one-offer-at-a-
/// time rule for the publisher connection.
#[derive(Debug, Default)]
pub struct Room {
    local_identity: String,
    /// Participant sid to participant.
    participants: HashMap<String, Participant>,
    published: Vec<Published>,
    /// An offer was sent and its answer has not been applied. A second offer made meanwhile
    /// would be answered against a description the server no longer holds.
    offer_in_flight: bool,
    renegotiate_pending: bool,
}

impl Room {
    /// The room as the join response describes it.
    #[must_use]
    pub fn from_join(join: &lk::JoinResponse) -> Self {
        let mut room = Self {
            local_identity: join
                .participant
                .as_ref()
                .map(|p| p.identity.clone())
                .unwrap_or_default(),
            ..Self::default()
        };
        room.apply_participants(&join.other_participants);
        room
    }

    #[must_use]
    pub fn local_identity(&self) -> &str {
        &self.local_identity
    }

    /// Fold a participant update in. The local participant is not a remote one and is skipped.
    pub fn apply_participants(&mut self, infos: &[lk::ParticipantInfo]) -> Vec<ParticipantChange> {
        let mut changes = Vec::new();
        for info in infos {
            if info.identity == self.local_identity {
                continue;
            }
            if info.state == i32::from(lk::participant_info::State::Disconnected) {
                if let Some(gone) = self.participants.remove(&info.sid) {
                    changes.push(ParticipantChange::Left {
                        identity: gone.identity,
                    });
                }
                continue;
            }
            let tracks = info
                .tracks
                .iter()
                .filter_map(|t| kind_of_source(t.source).map(|k| (t.sid.clone(), k)))
                .collect();
            let known = self.participants.contains_key(&info.sid);
            self.participants.insert(
                info.sid.clone(),
                Participant {
                    identity: info.identity.clone(),
                    tracks,
                },
            );
            if !known {
                changes.push(ParticipantChange::Joined {
                    identity: info.identity.clone(),
                });
            }
        }
        changes
    }

    #[must_use]
    pub fn has_identity(&self, identity: &str) -> bool {
        self.participants.values().any(|p| p.identity == identity)
    }

    #[must_use]
    pub fn participant_count(&self) -> usize {
        self.participants.len()
    }

    /// The identity of the participant with `sid`.
    #[must_use]
    pub fn identity_of_sid(&self, sid: &str) -> Option<&str> {
        self.participants.get(sid).map(|p| p.identity.as_str())
    }

    /// Who owns the track a stream id names. `None` while the participant or the track is not
    /// yet known; the answer is looked up per frame, because the facts arrive in any order.
    #[must_use]
    pub fn resolve_stream(&self, stream_id: &str) -> Option<Owner> {
        let (participant_sid, track_sid) = split_stream_id(stream_id)?;
        let participant = self.participants.get(participant_sid)?;
        let kind = *participant.tracks.get(track_sid)?;
        Some(Owner {
            identity: participant.identity.clone(),
            kind,
        })
    }

    /// Record that `kind` is published under `cid`. Publishing the same kind again keeps the
    /// first entry.
    pub fn announce(&mut self, kind: TrackKind, cid: &str) {
        if !self.published.iter().any(|p| p.kind == kind) {
            self.published.push(Published {
                kind,
                cid: cid.to_owned(),
                sid: None,
            });
        }
    }

    /// Forget a published track.
    pub fn retract(&mut self, kind: TrackKind) {
        self.published.retain(|p| p.kind != kind);
    }

    /// The SFU confirmed `cid` and named it `sid`. The kind it belongs to, if we announced it.
    pub fn track_published(&mut self, cid: &str, sid: &str) -> Option<TrackKind> {
        let entry = self.published.iter_mut().find(|p| p.cid == cid)?;
        entry.sid = Some(sid.to_owned());
        Some(entry.kind)
    }

    /// The SFU's sid for our published `kind`, once it confirmed it.
    #[must_use]
    pub fn sid_of(&self, kind: TrackKind) -> Option<&str> {
        self.published
            .iter()
            .find(|p| p.kind == kind)
            .and_then(|p| p.sid.as_deref())
    }

    /// Ask to send a publisher offer now. `true`: the caller sends it. `false`: one is
    /// outstanding, and another is owed when its answer lands.
    pub const fn request_offer(&mut self) -> bool {
        if self.offer_in_flight {
            self.renegotiate_pending = true;
            false
        } else {
            self.offer_in_flight = true;
            true
        }
    }

    /// The outstanding offer was answered. `true`: an offer was owed, and the caller sends it
    /// now (the flag is already set again for it).
    pub fn offer_answered(&mut self) -> bool {
        self.offer_in_flight = false;
        let owed = std::mem::take(&mut self.renegotiate_pending);
        self.offer_in_flight = owed;
        owed
    }

    /// The offer could not be made or sent; nothing is outstanding.
    pub const fn offer_failed(&mut self) {
        self.offer_in_flight = false;
    }
}

/// What a received track is encoded as, for choosing the frame-decryption layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReceiveFormat {
    Audio,
    Vp8,
    H264,
    /// A codec the frame encryption has no layout for; the name is the mime type.
    Other(String),
}

/// The format a negotiated mime type (`audio/opus`, `video/VP8`) is received in.
#[must_use]
pub fn receive_format(mime: &str) -> ReceiveFormat {
    let lower = mime.to_ascii_lowercase();
    match lower.as_str() {
        m if m.starts_with("audio/") => ReceiveFormat::Audio,
        "video/vp8" => ReceiveFormat::Vp8,
        "video/h264" => ReceiveFormat::H264,
        _ => ReceiveFormat::Other(mime.to_owned()),
    }
}

/// Codecs that ride along with a media codec and are never the media itself.
const AUXILIARY_CODECS: [&str; 7] = [
    "rtx",
    "red",
    "ulpfec",
    "flexfec-03",
    "telephone-event",
    "cn",
    "ulpfec/rtx",
];

/// The primary codec of each audio and video section of `sdp`, by `a=mid`, as a mime type
/// (`video/VP9`): the first payload type in the `m=` line that is not an auxiliary one.
///
/// Read from the SFU's offer before it is applied, because the receiver's own parameters do
/// not list codecs yet when `ontrack` fires.
#[must_use]
pub fn section_codecs(sdp: &str) -> HashMap<String, String> {
    struct Section {
        media: String,
        payloads: Vec<String>,
        names: HashMap<String, String>,
        mid: Option<String>,
    }
    fn finish(section: Option<Section>, out: &mut HashMap<String, String>) {
        let Some(section) = section else { return };
        let Some(mid) = section.mid else { return };
        let primary = section.payloads.iter().find_map(|pt| {
            let name = section.names.get(pt)?;
            let lower = name.to_ascii_lowercase();
            (!AUXILIARY_CODECS.contains(&lower.as_str())).then(|| name.clone())
        });
        if let Some(name) = primary {
            out.insert(mid, format!("{}/{name}", section.media));
        }
    }

    let mut out = HashMap::new();
    let mut current: Option<Section> = None;
    for line in sdp.lines().map(str::trim_end) {
        if let Some(rest) = line.strip_prefix("m=") {
            finish(current.take(), &mut out);
            let mut parts = rest.split_whitespace();
            let media = parts.next().unwrap_or_default();
            current = matches!(media, "audio" | "video").then(|| Section {
                media: media.to_owned(),
                payloads: parts.skip(2).map(str::to_owned).collect(),
                names: HashMap::new(),
                mid: None,
            });
        } else if let Some(section) = current.as_mut() {
            if let Some(mid) = line.strip_prefix("a=mid:") {
                section.mid = Some(mid.to_owned());
            } else if let Some(map) = line.strip_prefix("a=rtpmap:")
                && let Some((pt, encoding)) = map.split_once(' ')
                && let Some(name) = encoding.split('/').next()
            {
                section.names.insert(pt.to_owned(), name.to_owned());
            }
        }
    }
    finish(current, &mut out);
    out
}

// ---------------------------------------------------------------------------------------
// Stats mapping
// ---------------------------------------------------------------------------------------

/// Map one outbound video track's health to the platform's counters. What `getStats` does not
/// report stays zero: the encoder is the browser's, so there are no capture or pacer counts.
#[must_use]
pub fn outbound_video_stats(
    track: VideoTrackSource,
    health: &OutboundHealth,
) -> OutboundVideoStats {
    OutboundVideoStats {
        track,
        frames_captured: 0,
        frames_encoded: 0,
        frames_dropped_pacer: 0,
        keyframes_encoded: 0,
        keyframe_requests_received: health.keyframe_requests_received.unwrap_or(0),
        keyframe_requests_answered: 0,
        bitrate_target_kbps: 0,
        bitrate_actual_kbps: 0,
        encrypt_failures: 0,
        write_failures: 0,
        encoder_kind: CodecImpl::Software {
            codec: PUBLISH_VIDEO_CODEC.to_owned(),
        },
        fps_sent: health.fps_sent.unwrap_or(0.0),
        fps_captured: 0.0,
        packet_loss_pct: health.packet_loss_pct,
        rtt_ms: health.rtt_ms,
    }
}

/// Map one inbound track's health to the platform's counters. `frames_decoded` is the
/// browser's count (`None` for audio); the receive and decrypt counts are not in `getStats`
/// and stay zero.
#[must_use]
pub fn inbound_track_stats(
    participant: ParticipantId,
    health: &InboundHealth,
    frames_decoded: Option<u64>,
) -> InboundTrackStats {
    InboundTrackStats {
        participant,
        frames_received: 0,
        frames_decrypted: 0,
        frames_decoded: frames_decoded.unwrap_or(0),
        decrypt_failures_no_key: 0,
        decrypt_failures_bad_key: 0,
        keyframe_requests_sent: health.keyframe_requests_sent.unwrap_or(0),
        fps_shown: health.fps_shown,
        jitter_ms: health.jitter_ms,
        packet_loss_pct: health.packet_loss_pct,
        playout_underruns: health.playout_underruns,
    }
}

#[cfg(test)]
// Test code: expect/panic on a labelled assertion is how a test fails with a message.
#[allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]
mod tests {
    use super::*;

    fn info(sid: &str, identity: &str, tracks: &[(&str, lk::TrackSource)]) -> lk::ParticipantInfo {
        lk::ParticipantInfo {
            sid: sid.to_owned(),
            identity: identity.to_owned(),
            state: lk::participant_info::State::Active.into(),
            tracks: tracks
                .iter()
                .map(|(sid, source)| lk::TrackInfo {
                    sid: (*sid).to_owned(),
                    source: (*source).into(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }

    fn join(others: Vec<lk::ParticipantInfo>) -> lk::JoinResponse {
        lk::JoinResponse {
            participant: Some(info("PA_me", "@me:x:DEV", &[])),
            other_participants: others,
            ..Default::default()
        }
    }

    #[test]
    fn the_join_url_carries_the_grant_and_the_protocol() {
        let url = join_url("https://sfu.example.org/some/path", "tok").unwrap();
        assert!(url.starts_with("wss://sfu.example.org/rtc?"), "{url}");
        for want in ["access_token=tok", "auto_subscribe=true", "protocol=9"] {
            assert!(url.contains(want), "{url} lacks {want}");
        }
        assert!(
            join_url("http://127.0.0.1:7880", "t")
                .unwrap()
                .starts_with("ws://127.0.0.1:7880/rtc?")
        );
        assert!(
            join_url("wss://h", "t")
                .unwrap()
                .starts_with("wss://h/rtc?")
        );
    }

    #[test]
    fn the_validate_url_is_http_with_the_same_query() {
        let url = validate_url("wss://sfu.example.org", "tok").unwrap();
        assert!(
            url.starts_with("https://sfu.example.org/rtc/validate?"),
            "{url}"
        );
        assert!(url.contains("access_token=tok"));
    }

    #[test]
    fn a_bad_sfu_url_is_named() {
        assert!(matches!(
            join_url("not a url", "t"),
            Err(JoinUrlError::Invalid { .. })
        ));
        assert!(matches!(
            join_url("ftp://example.org", "t"),
            Err(JoinUrlError::UnsupportedScheme { scheme }) if scheme == "ftp"
        ));
    }

    #[test]
    fn the_token_never_reaches_a_log_line() {
        let token = "eyJhbGciOiJIUzI1NiJ9.claims.signature";
        let url = join_url("https://sfu.example.org", token).unwrap();
        let logged = log_safe_url(&url);
        assert!(!logged.contains(token), "{logged}");
        assert!(logged.contains("sfu.example.org"));
        assert!(logged.contains("protocol=9"));
        assert_eq!(log_safe_url("not a url"), "<unparseable url>");
    }

    #[test]
    fn identities_round_trip_through_a_matrix_user_id() {
        let p = ParticipantId {
            user_id: "@alice:example.org".into(),
            device_id: "DEVICE1".into(),
        };
        let identity = identity_of(&p);
        assert_eq!(identity, "@alice:example.org:DEVICE1");
        assert_eq!(participant_of_identity(&identity), Some(p));
        assert_eq!(participant_of_identity("nodevice"), None);
        assert_eq!(participant_of_identity("@a:b:"), None);
        assert_eq!(participant_of_identity(":DEV"), None);
    }

    #[test]
    fn remote_track_ids_round_trip_for_every_kind() {
        for kind in ALL_KINDS {
            let id = remote_track_id("@a:x:DEV", kind);
            assert_eq!(parse_remote_track_id(&id), Some(("@a:x:DEV", kind)));
        }
        assert_eq!(parse_remote_track_id(&TrackId("video-camera".into())), None);
        assert_eq!(parse_remote_track_id(&TrackId("a/bogus".into())), None);
        assert_eq!(local_track_id(TrackKind::Camera).0, "video-camera");
    }

    #[test]
    fn stream_ids_split_into_participant_and_track() {
        assert_eq!(split_stream_id("PA_a|TR_b"), Some(("PA_a", "TR_b")));
        for bad in ["garbage", "|TR_b", "PA_a|", ""] {
            assert_eq!(split_stream_id(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_source_maps_to_one_kind_and_back() {
        for kind in ALL_KINDS {
            assert_eq!(kind_of_source(lk_source(kind).into()), Some(kind));
        }
        assert_eq!(kind_of_source(i32::from(lk::TrackSource::Unknown)), None);
        assert_eq!(kind_of_source(999), None);
    }

    #[test]
    fn add_track_declares_codec_source_and_encryption() {
        let video = add_track_request(TrackKind::Screen, "cid-1", Some((1280, 720)), true);
        assert_eq!(video.cid, "cid-1");
        assert_eq!(video.r#type, i32::from(lk::TrackType::Video));
        assert_eq!(video.source, i32::from(lk::TrackSource::ScreenShare));
        assert_eq!((video.width, video.height), (1280, 720));
        assert_eq!(video.encryption, i32::from(lk::encryption::Type::Gcm));
        assert_eq!(video.name, "video_screen_share");
        assert_eq!(
            video.backup_codec_policy,
            i32::from(lk::BackupCodecPolicy::PreferRegression)
        );
        let codec = video.simulcast_codecs.first().expect("a declared codec");
        assert_eq!((codec.codec.as_str(), codec.cid.as_str()), ("vp8", "cid-1"));

        let audio = add_track_request(TrackKind::Microphone, "cid-2", None, false);
        assert_eq!(audio.r#type, i32::from(lk::TrackType::Audio));
        assert_eq!(audio.source, i32::from(lk::TrackSource::Microphone));
        assert!(audio.simulcast_codecs.is_empty());
        assert_eq!(audio.encryption, i32::from(lk::encryption::Type::None));
    }

    #[test]
    fn requests_and_responses_survive_the_wire() {
        let bytes = encode_request(lk::signal_request::Message::Mute(lk::MuteTrackRequest {
            sid: "TR_x".into(),
            muted: true,
        }));
        let decoded = lk::SignalRequest::decode(bytes.as_slice()).unwrap();
        assert!(matches!(
            decoded.message,
            Some(lk::signal_request::Message::Mute(m)) if m.sid == "TR_x" && m.muted
        ));

        let response = lk::SignalResponse {
            message: Some(lk::signal_response::Message::Pong(7)),
        }
        .encode_to_vec();
        assert!(matches!(
            decode_response(&response).unwrap(),
            Some(lk::signal_response::Message::Pong(7))
        ));
        assert!(matches!(
            decode_response(&[0xff, 0xff, 0xff]),
            Err(WebMediaError::Decode(_))
        ));
    }

    #[test]
    fn a_candidate_round_trips_as_the_json_the_sfu_expects() {
        let candidate = Candidate {
            candidate: "candidate:1 1 udp 2122260223 10.0.0.1 5000 typ host".into(),
            sdp_mid: Some("0".into()),
            sdp_m_line_index: Some(0),
            username_fragment: None,
        };
        let lk::signal_request::Message::Trickle(trickle) =
            trickle_request(Target::Subscriber, &candidate).unwrap()
        else {
            panic!("not a trickle");
        };
        assert_eq!(Target::from_lk(trickle.target), Target::Subscriber);
        assert!(trickle.candidate_init.contains("\"sdpMid\":\"0\""));
        assert!(trickle.candidate_init.contains("\"sdpMLineIndex\":0"));
        assert!(!trickle.candidate_init.contains("usernameFragment"));
        assert_eq!(
            parse_candidate(&trickle.candidate_init).unwrap(),
            Some(candidate)
        );
    }

    #[test]
    fn an_empty_candidate_ends_the_list_and_junk_is_an_error() {
        assert_eq!(parse_candidate(r#"{"candidate":""}"#).unwrap(), None);
        assert!(parse_candidate("nonsense").is_err());
        let from_livekit = r#"{"candidate":"candidate:2 1 udp 1 1.2.3.4 9 typ host","sdpMid":"1","sdpMLineIndex":1,"usernameFragment":"abcd"}"#;
        let parsed = parse_candidate(from_livekit).unwrap().unwrap();
        assert_eq!(parsed.username_fragment.as_deref(), Some("abcd"));
    }

    #[test]
    fn the_primary_codec_of_each_section_is_read_from_the_offer() {
        let sdp = "v=0\r\n\
m=audio 9 UDP/TLS/RTP/SAVPF 111 63 9 0\r\n\
a=mid:0\r\n\
a=rtpmap:111 opus/48000/2\r\n\
a=rtpmap:63 red/48000/2\r\n\
m=video 9 UDP/TLS/RTP/SAVPF 98 99 100 101\r\n\
a=mid:1\r\n\
a=rtpmap:98 VP9/90000\r\n\
a=rtpmap:99 rtx/90000\r\n\
a=rtpmap:100 H264/90000\r\n\
m=video 9 UDP/TLS/RTP/SAVPF 96\r\n\
a=mid:2\r\n\
a=rtpmap:96 rtx/90000\r\n\
m=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\n\
a=mid:3\r\n";
        let codecs = section_codecs(sdp);
        assert_eq!(codecs.get("0").map(String::as_str), Some("audio/opus"));
        assert_eq!(codecs.get("1").map(String::as_str), Some("video/VP9"));
        assert_eq!(codecs.get("2"), None, "only an auxiliary codec");
        assert_eq!(codecs.get("3"), None, "not media");
        assert!(section_codecs("garbage").is_empty());
    }

    #[test]
    fn a_negotiated_mime_picks_the_decryption_layout() {
        assert_eq!(receive_format("audio/opus"), ReceiveFormat::Audio);
        assert_eq!(receive_format("video/VP8"), ReceiveFormat::Vp8);
        assert_eq!(receive_format("video/H264"), ReceiveFormat::H264);
        assert_eq!(
            receive_format("video/AV1"),
            ReceiveFormat::Other("video/AV1".into())
        );
    }

    #[test]
    fn the_target_maps_both_ways() {
        assert_eq!(
            Target::from_lk(lk::SignalTarget::Publisher.into()),
            Target::Publisher
        );
        assert_eq!(Target::Publisher.to_lk(), lk::SignalTarget::Publisher);
    }

    #[test]
    fn a_status_decides_which_connect_error_it_is() {
        assert_eq!(classify_validate_status(None), OpenFailure::Unreachable);
        assert_eq!(
            classify_validate_status(Some(401)),
            OpenFailure::Unauthorized
        );
        assert_eq!(
            classify_validate_status(Some(403)),
            OpenFailure::Unauthorized
        );
        assert_eq!(classify_validate_status(Some(404)), OpenFailure::Signalling);
        assert_eq!(classify_validate_status(Some(200)), OpenFailure::Signalling);

        let closed = || WebMediaError::ClosedBeforeJoin {
            code: 1006,
            reason: String::new(),
        };
        assert!(matches!(
            connect_error("wss://h", OpenFailure::Unauthorized, closed()),
            ConnectError::Unauthorized
        ));
        assert!(matches!(
            connect_error("wss://h", OpenFailure::Unreachable, closed()),
            ConnectError::Unreachable { url, .. } if url == "wss://h"
        ));
        assert!(matches!(
            connect_error("wss://h", OpenFailure::Signalling, closed()),
            ConnectError::Signalling { .. }
        ));
    }

    #[test]
    fn the_room_starts_from_the_join_response() {
        let room = Room::from_join(&join(vec![info("PA_a", "@a:x:A", &[])]));
        assert_eq!(room.local_identity(), "@me:x:DEV");
        assert!(room.has_identity("@a:x:A"));
        assert!(!room.has_identity("@me:x:DEV"));
        assert_eq!(room.participant_count(), 1);
        assert_eq!(room.identity_of_sid("PA_a"), Some("@a:x:A"));
    }

    #[test]
    fn updates_report_joins_and_leaves_once_and_skip_ourselves() {
        let mut room = Room::from_join(&join(vec![]));
        assert_eq!(room.participant_count(), 0);
        let changes = room
            .apply_participants(&[info("PA_a", "@a:x:A", &[]), info("PA_me", "@me:x:DEV", &[])]);
        assert_eq!(
            changes,
            vec![ParticipantChange::Joined {
                identity: "@a:x:A".into()
            }]
        );
        assert_eq!(room.participant_count(), 1);
        assert!(
            room.apply_participants(&[info("PA_a", "@a:x:A", &[])])
                .is_empty()
        );

        let mut gone = info("PA_a", "@a:x:A", &[]);
        gone.state = lk::participant_info::State::Disconnected.into();
        assert_eq!(
            room.apply_participants(&[gone.clone()]),
            vec![ParticipantChange::Left {
                identity: "@a:x:A".into()
            }]
        );
        assert!(room.apply_participants(&[gone]).is_empty());
        assert!(!room.has_identity("@a:x:A"));
    }

    #[test]
    fn a_stream_resolves_once_participant_and_track_are_both_known() {
        let mut room = Room::from_join(&join(vec![]));
        assert_eq!(room.resolve_stream("PA_a|TR_cam"), None);
        room.apply_participants(&[info("PA_a", "@a:x:A", &[])]);
        assert_eq!(
            room.resolve_stream("PA_a|TR_cam"),
            None,
            "track not described yet"
        );
        room.apply_participants(&[info(
            "PA_a",
            "@a:x:A",
            &[
                ("TR_cam", lk::TrackSource::Camera),
                ("TR_scr", lk::TrackSource::ScreenShare),
                ("TR_unk", lk::TrackSource::Unknown),
            ],
        )]);
        assert_eq!(
            room.resolve_stream("PA_a|TR_scr"),
            Some(Owner {
                identity: "@a:x:A".into(),
                kind: TrackKind::Screen
            })
        );
        assert_eq!(room.resolve_stream("PA_a|TR_unk"), None);
        assert_eq!(room.resolve_stream("garbage"), None);
    }

    #[test]
    fn only_one_offer_is_outstanding_and_the_second_is_owed() {
        let mut room = Room::default();
        assert!(room.request_offer(), "the first offer goes out");
        assert!(!room.request_offer(), "the second waits");
        assert!(!room.request_offer(), "and is still just one owed offer");
        assert!(
            room.offer_answered(),
            "the owed offer is sent on the answer"
        );
        assert!(
            !room.offer_answered(),
            "the owed offer is answered; nothing more is owed"
        );
        assert!(room.request_offer(), "idle again");
    }

    #[test]
    fn a_failed_offer_does_not_block_the_next() {
        let mut room = Room::default();
        assert!(room.request_offer());
        room.offer_failed();
        assert!(room.request_offer());
    }

    #[test]
    fn a_confirmed_track_keeps_its_sid_and_is_matched_by_cid() {
        let mut room = Room::default();
        room.announce(TrackKind::Camera, "cid-a");
        room.announce(TrackKind::Camera, "cid-other");
        assert_eq!(room.sid_of(TrackKind::Camera), None);
        assert_eq!(
            room.track_published("cid-other", "TR_1"),
            None,
            "duplicate kept the first"
        );
        assert_eq!(
            room.track_published("cid-a", "TR_1"),
            Some(TrackKind::Camera)
        );
        assert_eq!(room.sid_of(TrackKind::Camera), Some("TR_1"));
        room.retract(TrackKind::Camera);
        assert_eq!(room.sid_of(TrackKind::Camera), None);
    }

    #[test]
    fn health_maps_to_the_platform_counters_with_unknowns_left_empty() {
        let out = outbound_video_stats(
            VideoTrackSource::Camera,
            &OutboundHealth {
                fps_sent: Some(29.5),
                keyframe_requests_received: Some(3),
                packet_loss_pct: Some(1.5),
                rtt_ms: None,
                ..OutboundHealth::default()
            },
        );
        assert_eq!(out.keyframe_requests_received, 3);
        assert!((out.fps_sent - 29.5).abs() < f32::EPSILON);
        assert_eq!(out.packet_loss_pct, Some(1.5));
        assert_eq!(out.rtt_ms, None);

        let who = ParticipantId {
            user_id: "@a:x".into(),
            device_id: "A".into(),
        };
        let inbound = inbound_track_stats(
            who.clone(),
            &InboundHealth {
                fps_shown: Some(24.0),
                playout_underruns: Some(2),
                ..InboundHealth::default()
            },
            Some(120),
        );
        assert_eq!(inbound.participant, who);
        assert_eq!(inbound.frames_decoded, 120);
        assert_eq!(inbound.fps_shown, Some(24.0));
        assert_eq!(inbound.playout_underruns, Some(2));
        assert_eq!(
            inbound_track_stats(who, &InboundHealth::default(), None).frames_decoded,
            0
        );
    }
}
