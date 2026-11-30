//! The browser half of [`super`]: the signalling socket, the two `RTCPeerConnection`s and the
//! `MediaSession`. Wasm32 only.
//!
//! One task drains the signalling queue in order, so a trickled candidate never races the
//! `setRemoteDescription` of the offer before it. No `RefCell` borrow is held across an
//! `.await`: JS callbacks re-enter this code.

// Browser handles are not `Send`, and the platform traits drop that bound on wasm32.
#![allow(clippy::future_not_send)]

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::future::Future;
use std::rc::{Rc, Weak};

use elementium_e2ee::MediaKind;
use elementium_platform::call_media::{
    CallMediaBackend, CallMediaCaps, CallState, CallStats, ConnectError, FrameKey, FrameSlot,
    MediaSession, ParticipantId, SessionError, SfuGrant, TrackId, TrackKind, TransportStats,
    UnsupportedMedia, UnsupportedReason, VideoTrackSource,
};
use elementium_platform::{BoxFuture, VideoFrameSink};
use futures_channel::{mpsc, oneshot};
use futures_util::StreamExt;
use futures_util::future::{Either, select};
use js_sys::{Array, Function, Promise, Reflect};
use livekit_protocol as lk;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_sys::{
    BinaryType, CloseEvent, Event, HtmlMediaElement, MediaStream, MediaStreamTrack, MessageEvent,
    RtcConfiguration, RtcIceCandidate, RtcIceCandidateInit, RtcIceServer, RtcPeerConnection,
    RtcPeerConnectionIceEvent, RtcPeerConnectionState, RtcRtpReceiver, RtcRtpTransceiver,
    RtcRtpTransceiverDirection, RtcRtpTransceiverInit, RtcSdpType, RtcSessionDescriptionInit,
    RtcTrackEvent, WebSocket,
};

use super::{
    Candidate, Owner, ParticipantChange, ReceiveFormat, Room, Target, WebMediaError,
    add_track_request, classify_validate_status, connect_error, decode_response, encode_request,
    identity_of, inbound_track_stats, is_video, join_url, local_track_id, log_safe_url,
    outbound_video_stats, parse_candidate, parse_remote_track_id, participant_of_identity,
    receive_format, remote_track_id, section_codecs, split_stream_id, trickle_request,
    validate_url,
};
use crate::browser_pump::{StopPump, pump_video};
use crate::e2ee::E2eeOptions;
use crate::e2ee_attach::{E2eeSession, TransformPath, detect_path};
use crate::stats::{StatsSnapshot, inbound_health, outbound_health, read_report};

/// How long a join may take end to end: socket, join response, peer connections.
const DEFAULT_CONNECT_TIMEOUT_MS: u32 = 15_000;
/// How long the SFU may take to confirm a published track.
const PUBLISH_CONFIRM_TIMEOUT_MS: u32 = 10_000;
/// The housekeeping tick: stats polling and keepalive pings.
const TICK_MS: u32 = 1_000;
/// Seconds between keepalive pings when the SFU does not say.
const DEFAULT_PING_SECONDS: u32 = 10;

fn js_error(operation: &'static str, error: &JsValue) -> WebMediaError {
    WebMediaError::Browser {
        operation,
        detail: error
            .as_string()
            .or_else(|| {
                Reflect::get(error, &"message".into())
                    .ok()
                    .and_then(|m| m.as_string())
            })
            .unwrap_or_else(|| format!("{error:?}")),
    }
}

fn transport(error: WebMediaError) -> SessionError {
    SessionError::Transport {
        source: Box::new(error),
    }
}

async fn sleep_ms(ms: u32) {
    let promise = Promise::new(&mut |resolve, _| {
        if let Some(window) = web_sys::window() {
            // A window that refuses the timer leaves a promise that never settles; the
            // callers race this against real work and only ever use it as a deadline.
            let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(
                &resolve,
                i32::try_from(ms).unwrap_or(i32::MAX),
            );
        }
    });
    // The promise only resolves.
    let _ = JsFuture::from(promise).await;
}

/// `fut`'s output, or `None` when `ms` pass first.
async fn with_timeout<F: Future>(ms: u32, fut: F) -> Option<F::Output> {
    match select(Box::pin(fut), Box::pin(sleep_ms(ms))).await {
        Either::Left((value, _)) => Some(value),
        Either::Right(((), _)) => None,
    }
}

// ---------------------------------------------------------------------------------------
// The signalling link
// ---------------------------------------------------------------------------------------

/// Something that arrives from the SFU.
#[derive(Debug)]
pub enum SignalEvent {
    /// One binary `SignalResponse`.
    Message(Vec<u8>),
    /// The socket closed.
    Closed { code: u16, reason: String },
}

/// The sending half of a signalling connection.
pub trait SignalLink {
    /// Queue one binary `SignalRequest`.
    ///
    /// # Errors
    ///
    /// [`WebMediaError::SignalClosed`] when the socket is no longer open.
    fn send(&self, bytes: &[u8]) -> Result<(), WebMediaError>;

    /// Close the connection. Idempotent.
    fn close(&self);
}

/// An open signalling connection: where to send, and what arrives.
pub struct Dialed {
    pub link: Rc<dyn SignalLink>,
    pub events: mpsc::UnboundedReceiver<SignalEvent>,
}

/// Opens the signalling connection for a grant. The browser `WebSocket` is the real one; a
/// test substitutes an in-page channel and scripts the SFU on the other end.
pub trait SignalDialer {
    /// # Errors
    ///
    /// The [`ConnectError`] that says why the SFU was not reached.
    fn dial<'a>(&'a self, sfu: &'a SfuGrant) -> BoxFuture<'a, Result<Dialed, ConnectError>>;
}

/// The real thing: a browser `WebSocket` to the SFU's `/rtc` endpoint.
#[derive(Debug, Clone, Copy, Default)]
pub struct WebSocketDialer;

struct WebSocketLink {
    socket: WebSocket,
    handlers: Vec<Box<dyn Any>>,
}

impl SignalLink for WebSocketLink {
    fn send(&self, bytes: &[u8]) -> Result<(), WebMediaError> {
        self.socket
            .send_with_u8_array(bytes)
            .map_err(|_| WebMediaError::SignalClosed)
    }

    fn close(&self) {
        // Closing a socket that is already closing is not a fault.
        let _ = self.socket.close();
    }
}

impl Drop for WebSocketLink {
    fn drop(&mut self) {
        self.socket.set_onopen(None);
        self.socket.set_onmessage(None);
        self.socket.set_onclose(None);
        self.socket.set_onerror(None);
        let _ = self.socket.close();
        self.handlers.clear();
    }
}

type OpenSlot = Rc<RefCell<Option<oneshot::Sender<Result<(), u16>>>>>;

/// Resolve the open slot once; later calls find it empty.
fn settle(slot: &OpenSlot, result: Result<(), u16>) {
    if let Some(tx) = slot.borrow_mut().take() {
        // The dialer stopped waiting (its deadline passed); nobody needs the answer.
        let _ = tx.send(result);
    }
}

/// The status of the SFU's validate endpoint, `None` when the request itself failed.
async fn validate_status(url: &str) -> Option<u16> {
    let window = web_sys::window()?;
    let response = JsFuture::from(window.fetch_with_str(url)).await.ok()?;
    response
        .dyn_into::<web_sys::Response>()
        .ok()
        .map(|r| r.status())
}

impl SignalDialer for WebSocketDialer {
    fn dial<'a>(&'a self, sfu: &'a SfuGrant) -> BoxFuture<'a, Result<Dialed, ConnectError>> {
        Box::pin(async move {
            let signalling = |e: WebMediaError| ConnectError::Signalling {
                source: Box::new(e),
            };
            let url = join_url(&sfu.url, &sfu.token).map_err(|e| signalling(e.into()))?;
            tracing::info!(url = %log_safe_url(&url), "opening the signalling socket");
            let socket = WebSocket::new(&url).map_err(|e| {
                signalling(WebMediaError::SocketOpen {
                    detail: js_error("opening the signalling socket", &e).to_string(),
                })
            })?;
            socket.set_binary_type(BinaryType::Arraybuffer);

            let (open_tx, open_rx) = oneshot::channel();
            let open: OpenSlot = Rc::new(RefCell::new(Some(open_tx)));
            let (events_tx, events) = mpsc::unbounded();

            let on_open = {
                let open = Rc::clone(&open);
                Closure::<dyn FnMut(Event)>::new(move |_| settle(&open, Ok(())))
            };
            let on_message = {
                let events_tx = events_tx.clone();
                Closure::<dyn FnMut(MessageEvent)>::new(move |event: MessageEvent| {
                    let data = event.data();
                    if data.is_instance_of::<js_sys::ArrayBuffer>() {
                        let bytes = js_sys::Uint8Array::new(&data).to_vec();
                        // The loop is gone when the session was dropped.
                        let _ = events_tx.unbounded_send(SignalEvent::Message(bytes));
                    }
                })
            };
            let on_close = {
                let open = Rc::clone(&open);
                Closure::<dyn FnMut(CloseEvent)>::new(move |event: CloseEvent| {
                    settle(&open, Err(event.code()));
                    let _ = events_tx.unbounded_send(SignalEvent::Closed {
                        code: event.code(),
                        reason: event.reason(),
                    });
                })
            };
            let on_error = {
                let open = Rc::clone(&open);
                // The browser says nothing about why; the close that follows has code 1006.
                Closure::<dyn FnMut(Event)>::new(move |_| settle(&open, Err(1006)))
            };
            socket.set_onopen(Some(on_open.as_ref().unchecked_ref()));
            socket.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
            socket.set_onclose(Some(on_close.as_ref().unchecked_ref()));
            socket.set_onerror(Some(on_error.as_ref().unchecked_ref()));
            let link = WebSocketLink {
                socket,
                handlers: vec![
                    Box::new(on_open),
                    Box::new(on_message),
                    Box::new(on_close),
                    Box::new(on_error),
                ],
            };

            match open_rx.await {
                Ok(Ok(())) => Ok(Dialed {
                    link: Rc::new(link),
                    events,
                }),
                Ok(Err(code)) => {
                    drop(link);
                    let status = match validate_url(&sfu.url, &sfu.token) {
                        Ok(check) => validate_status(&check).await,
                        Err(_) => None,
                    };
                    let failure = classify_validate_status(status);
                    tracing::warn!(
                        code,
                        ?status,
                        ?failure,
                        "the signalling socket did not open"
                    );
                    Err(connect_error(
                        &sfu.url,
                        failure,
                        WebMediaError::SocketOpen {
                            detail: format!(
                                "closed with code {code}; the validate endpoint answered {status:?}"
                            ),
                        },
                    ))
                }
                Err(_) => Err(signalling(WebMediaError::SignalClosed)),
            }
        })
    }
}

// ---------------------------------------------------------------------------------------
// Peers
// ---------------------------------------------------------------------------------------

struct Peer {
    target: Target,
    pc: RtcPeerConnection,
    /// The remote description is set, so candidates can be added.
    remote_ready: Cell<bool>,
    queued: RefCell<Vec<RtcIceCandidateInit>>,
    handlers: RefCell<Vec<Box<dyn Any>>>,
}

fn candidate_init(candidate: &Candidate) -> RtcIceCandidateInit {
    let init = RtcIceCandidateInit::new(&candidate.candidate);
    init.set_sdp_mid(candidate.sdp_mid.as_deref());
    init.set_sdp_m_line_index(candidate.sdp_m_line_index);
    if let Some(ufrag) = &candidate.username_fragment {
        // No typed setter for this field in web-sys.
        let _ = Reflect::set(&init, &"usernameFragment".into(), &JsValue::from_str(ufrag));
    }
    init
}

fn session_description(kind: RtcSdpType, sdp: &str) -> RtcSessionDescriptionInit {
    let init = RtcSessionDescriptionInit::new(kind);
    init.set_sdp(sdp);
    init
}

fn sdp_of(description: &JsValue) -> Result<String, WebMediaError> {
    Reflect::get(description, &"sdp".into())
        .ok()
        .and_then(|v| v.as_string())
        .ok_or_else(|| WebMediaError::Browser {
            operation: "reading a session description",
            detail: "no sdp".to_owned(),
        })
}

impl Peer {
    fn new(target: Target, config: &RtcConfiguration) -> Result<Self, WebMediaError> {
        let pc = RtcPeerConnection::new_with_configuration(config)
            .map_err(|e| js_error("creating a peer connection", &e))?;
        Ok(Self {
            target,
            pc,
            remote_ready: Cell::new(false),
            queued: RefCell::new(Vec::new()),
            handlers: RefCell::new(Vec::new()),
        })
    }

    async fn set_remote(&self, kind: RtcSdpType, sdp: &str) -> Result<(), WebMediaError> {
        JsFuture::from(
            self.pc
                .set_remote_description(&session_description(kind, sdp)),
        )
        .await
        .map_err(|e| js_error("setting the remote description", &e))?;
        self.remote_ready.set(true);
        let queued = std::mem::take(&mut *self.queued.borrow_mut());
        for candidate in queued {
            self.add_now(&candidate).await;
        }
        Ok(())
    }

    async fn add_now(&self, init: &RtcIceCandidateInit) {
        let added = self
            .pc
            .add_ice_candidate_with_opt_rtc_ice_candidate_init(Some(init));
        if let Err(e) = JsFuture::from(added).await {
            tracing::debug!(
                target = ?self.target,
                reason = %js_error("adding an ICE candidate", &e),
                "a remote ICE candidate was refused"
            );
        }
    }

    /// Add a remote candidate, or hold it until the remote description is set.
    async fn add_candidate(&self, candidate: &Candidate) {
        let init = candidate_init(candidate);
        if self.remote_ready.get() {
            self.add_now(&init).await;
        } else {
            self.queued.borrow_mut().push(init);
        }
    }

    fn close(&self) {
        self.pc.set_onicecandidate(None);
        self.pc.set_ontrack(None);
        self.pc.set_onconnectionstatechange(None);
        self.pc.close();
        self.handlers.borrow_mut().clear();
    }
}

fn rtc_configuration(
    servers: &[lk::IceServer],
    insertable_streams: bool,
) -> Result<RtcConfiguration, WebMediaError> {
    let config = RtcConfiguration::new();
    let list = Array::new();
    for server in servers {
        let entry = RtcIceServer::new();
        let urls: Array = server.urls.iter().map(|u| JsValue::from_str(u)).collect();
        entry.set_urls(&urls);
        if !server.username.is_empty() {
            entry.set_username(&server.username);
        }
        if !server.credential.is_empty() {
            entry.set_credential(&server.credential);
        }
        list.push(&entry);
    }
    config.set_ice_servers(&list);
    if insertable_streams {
        // The legacy insertable-streams path needs this at construction; web-sys has no
        // setter for it.
        Reflect::set(&config, &"encodedInsertableStreams".into(), &JsValue::TRUE)
            .map_err(|e| js_error("configuring insertable streams", &e))?;
    }
    Ok(config)
}

// ---------------------------------------------------------------------------------------
// The session
// ---------------------------------------------------------------------------------------

/// Where `publish` gets the `MediaStreamTrack` to send for a kind.
///
/// Decided overnight, review: the platform's `publish` names only a kind, and the web capture backends hand out frames,
/// not tracks, so whoever owns the capture hands the track over here. `None` fails the
/// publish.
pub type TrackProvider = Rc<dyn Fn(TrackKind) -> Option<MediaStreamTrack>>;

struct LocalTrack {
    kind: TrackKind,
    transceiver: RtcRtpTransceiver,
}

struct RemoteTrack {
    stream_id: String,
    receiver: RtcRtpReceiver,
    video: bool,
    unsupported: Option<String>,
    reported: Cell<bool>,
    pump: RefCell<Option<StopPump>>,
    audio: RefCell<Option<HtmlMediaElement>>,
}

impl Drop for RemoteTrack {
    fn drop(&mut self) {
        if let Some(stop) = self.pump.borrow_mut().take() {
            stop();
        }
        if let Some(element) = self.audio.borrow_mut().take() {
            let _ = element.pause();
            element.set_src_object(None);
        }
    }
}

/// A receiver whose owner was not known when its track arrived.
struct PendingReceiver {
    participant_sid: String,
    receiver: RtcRtpReceiver,
    kind: MediaKind,
}

#[derive(Default)]
struct StatsCache {
    published: TransportStats,
    previous_out: HashMap<TrackKind, StatsSnapshot>,
    previous_in: HashMap<String, StatsSnapshot>,
    busy: bool,
}

struct Timer {
    handle: i32,
    _callback: Closure<dyn FnMut()>,
}

impl Drop for Timer {
    fn drop(&mut self) {
        if let Some(window) = web_sys::window() {
            window.clear_interval_with_handle(self.handle);
        }
    }
}

struct Inner {
    link: Rc<dyn SignalLink>,
    room: RefCell<Room>,
    publisher: Peer,
    subscriber: Peer,
    e2ee: Option<E2eeSession>,
    provider: TrackProvider,
    published: RefCell<HashMap<TrackId, LocalTrack>>,
    confirms: RefCell<HashMap<String, oneshot::Sender<String>>>,
    slots: RefCell<HashMap<(String, TrackKind), FrameSlot>>,
    remotes: RefCell<Vec<Rc<RemoteTrack>>>,
    unresolved: RefCell<Vec<PendingReceiver>>,
    /// The primary codec per `mid` of the SFU's latest offer.
    offer_codecs: RefCell<HashMap<String, String>>,
    stats: RefCell<StatsCache>,
    state: Cell<CallState>,
    closed: Cell<bool>,
    ticks: Cell<u32>,
    ping_every: u32,
    timer: RefCell<Option<Timer>>,
}

const fn media_kind_of(track: TrackKind) -> MediaKind {
    if is_video(track) {
        MediaKind::VideoVp8
    } else {
        MediaKind::Audio
    }
}

fn settings_number(track: &MediaStreamTrack, key: &str) -> Option<u32> {
    let value = Reflect::get(&track.get_settings(), &key.into())
        .ok()?
        .as_f64()?;
    // Pixel sizes: finite, small, whole.
    #[allow(
        clippy::as_conversions,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    (value.is_finite() && value >= 1.0).then_some(value as u32)
}

/// Put VP8 first in what the transceiver may send, so the codec the SFU is told about
/// (`vp8`) is the one on the wire. Failure is not fatal: the browser's own order then applies
/// and the declaration may disagree with it.
fn prefer_vp8(transceiver: &RtcRtpTransceiver) {
    let attempt = || -> Result<(), JsValue> {
        let sender_class = Reflect::get(&js_sys::global(), &"RTCRtpSender".into())?;
        let get_capabilities: Function =
            Reflect::get(&sender_class, &"getCapabilities".into())?.dyn_into()?;
        let capabilities = get_capabilities.call1(&sender_class, &"video".into())?;
        let codecs: Array = Reflect::get(&capabilities, &"codecs".into())?.dyn_into()?;
        let (vp8, rest): (Vec<JsValue>, Vec<JsValue>) = codecs.iter().partition(|codec| {
            Reflect::get(codec, &"mimeType".into())
                .ok()
                .and_then(|m| m.as_string())
                .is_some_and(|m| m.eq_ignore_ascii_case("video/vp8"))
        });
        let ordered: Array = vp8.into_iter().chain(rest).collect();
        let set: Function = Reflect::get(transceiver, &"setCodecPreferences".into())?.dyn_into()?;
        set.call1(transceiver, &ordered)?;
        Ok(())
    };
    if let Err(e) = attempt() {
        tracing::warn!(reason = ?e, "could not prefer VP8; the declared codec may not match the wire");
    }
}

/// The codec a receiver negotiated, from its parameters.
fn negotiated_mime(receiver: &RtcRtpReceiver, video: bool) -> Option<String> {
    let get: Function = Reflect::get(receiver, &"getParameters".into())
        .ok()?
        .dyn_into()
        .ok()?;
    let parameters = get.call0(receiver).ok()?;
    let codecs: Array = Reflect::get(&parameters, &"codecs".into())
        .ok()?
        .dyn_into()
        .ok()?;
    let prefix = if video { "video/" } else { "audio/" };
    codecs
        .iter()
        .filter_map(|c| Reflect::get(&c, &"mimeType".into()).ok()?.as_string())
        .find(|m| {
            let lower = m.to_ascii_lowercase();
            lower.starts_with(prefix)
                && !["rtx", "red", "ulpfec", "flexfec"]
                    .iter()
                    .any(|aux| lower.ends_with(aux))
        })
}

fn whole_frames(value: Option<f64>) -> Option<u64> {
    let v = value?;
    // Counters are whole and far below 2^53.
    #[allow(
        clippy::as_conversions,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    (v.is_finite() && v >= 0.0).then_some(v as u64)
}

impl Inner {
    fn send(&self, message: lk::signal_request::Message) -> Result<(), WebMediaError> {
        self.link.send(&encode_request(message))
    }

    const fn ensure_open(&self) -> Result<(), SessionError> {
        if self.closed.get() {
            Err(SessionError::Closed)
        } else {
            Ok(())
        }
    }

    fn slot(&self, identity: &str, kind: TrackKind) -> FrameSlot {
        self.slots
            .borrow_mut()
            .entry((identity.to_owned(), kind))
            .or_default()
            .clone()
    }

    fn install_handlers(self: &Rc<Self>) {
        for peer in [&self.publisher, &self.subscriber] {
            let target = peer.target;
            let weak = Rc::downgrade(self);
            let on_candidate = Closure::<dyn FnMut(RtcPeerConnectionIceEvent)>::new(
                move |event: RtcPeerConnectionIceEvent| {
                    let Some(inner) = weak.upgrade() else { return };
                    let Some(raw) = event.candidate() else { return };
                    inner.trickle_local(target, &raw);
                },
            );
            peer.pc
                .set_onicecandidate(Some(on_candidate.as_ref().unchecked_ref()));
            let weak = Rc::downgrade(self);
            let on_state = Closure::<dyn FnMut(Event)>::new(move |_| {
                if let Some(inner) = weak.upgrade() {
                    inner.on_connection_state(target);
                }
            });
            peer.pc
                .set_onconnectionstatechange(Some(on_state.as_ref().unchecked_ref()));
            let mut handlers = peer.handlers.borrow_mut();
            handlers.push(Box::new(on_candidate));
            handlers.push(Box::new(on_state));
        }
        let weak = Rc::downgrade(self);
        let on_track = Closure::<dyn FnMut(RtcTrackEvent)>::new(move |event: RtcTrackEvent| {
            if let Some(inner) = weak.upgrade() {
                inner.on_track(&event);
            }
        });
        self.subscriber
            .pc
            .set_ontrack(Some(on_track.as_ref().unchecked_ref()));
        self.subscriber
            .handlers
            .borrow_mut()
            .push(Box::new(on_track));
    }

    fn trickle_local(&self, target: Target, raw: &RtcIceCandidate) {
        let candidate = Candidate {
            candidate: raw.candidate(),
            sdp_mid: raw.sdp_mid(),
            sdp_m_line_index: raw.sdp_m_line_index(),
            username_fragment: Reflect::get(raw, &"usernameFragment".into())
                .ok()
                .and_then(|v| v.as_string()),
        };
        if candidate.candidate.is_empty() {
            return;
        }
        let sent = trickle_request(target, &candidate).and_then(|m| self.send(m));
        if let Err(e) = sent {
            tracing::warn!(?target, reason = %e, "a local ICE candidate could not be sent");
        }
    }

    fn on_connection_state(&self, target: Target) {
        if self.closed.get() {
            return;
        }
        let peer = match target {
            Target::Publisher => &self.publisher,
            Target::Subscriber => &self.subscriber,
        };
        let state = peer.pc.connection_state();
        tracing::info!(?target, ?state, "peer connection state changed");
        match state {
            RtcPeerConnectionState::Connected => self.state.set(CallState::Connected),
            RtcPeerConnectionState::Disconnected => self.state.set(CallState::Reconnecting),
            RtcPeerConnectionState::Failed => {
                tracing::error!(
                    ?target,
                    "a peer connection failed; this client does not reconnect"
                );
                self.state.set(CallState::Ended);
            }
            _ => {}
        }
    }

    // ---- receiving ----

    fn on_track(self: &Rc<Self>, event: &RtcTrackEvent) {
        let track = event.track();
        let receiver = event.receiver();
        let stream = event.streams().get(0).dyn_into::<MediaStream>().ok();
        let stream_id = stream.as_ref().map(MediaStream::id).unwrap_or_default();
        let video = track.kind() == "video";
        let mime = event
            .transceiver()
            .mid()
            .and_then(|mid| self.offer_codecs.borrow().get(&mid).cloned())
            .or_else(|| negotiated_mime(&receiver, video));
        let format = mime.as_deref().map_or_else(
            || {
                if video {
                    tracing::warn!(%stream_id, "no negotiated codec on a received track; assuming VP8");
                    ReceiveFormat::Vp8
                } else {
                    ReceiveFormat::Audio
                }
            },
            receive_format,
        );
        tracing::info!(%stream_id, video, ?mime, "remote track received");

        let unsupported = match &format {
            ReceiveFormat::Other(codec) => Some(codec.clone()),
            _ => None,
        };
        let remote = Rc::new(RemoteTrack {
            stream_id: stream_id.clone(),
            receiver: receiver.clone(),
            video,
            unsupported,
            reported: Cell::new(false),
            pump: RefCell::new(None),
            audio: RefCell::new(None),
        });

        if remote.unsupported.is_none() {
            self.attach_decryption(&stream_id, &receiver, &format);
            if video {
                self.start_video(&remote, &track);
            } else if let Some(stream) = &stream {
                Self::start_audio(&remote, stream);
            }
        } else {
            tracing::warn!(%stream_id, ?mime, "a track in a codec this client cannot decode");
        }
        self.remotes.borrow_mut().push(remote);
    }

    fn attach_decryption(
        &self,
        stream_id: &str,
        receiver: &RtcRtpReceiver,
        format: &ReceiveFormat,
    ) {
        let Some(e2ee) = &self.e2ee else { return };
        let kind = match format {
            ReceiveFormat::Audio => MediaKind::Audio,
            ReceiveFormat::H264 => MediaKind::VideoH264,
            ReceiveFormat::Vp8 | ReceiveFormat::Other(_) => MediaKind::VideoVp8,
        };
        let Some((participant_sid, _)) = split_stream_id(stream_id) else {
            tracing::warn!(%stream_id, "a received track has no PA_|TR_ stream id; it cannot be decrypted");
            return;
        };
        let identity = self
            .room
            .borrow()
            .identity_of_sid(participant_sid)
            .map(str::to_owned);
        if let Some(identity) = identity {
            if let Err(e) = e2ee.attach_receiver(receiver, &identity, kind) {
                tracing::error!(%identity, reason = %e, "could not attach the decryption transform");
            }
        } else {
            tracing::warn!(
                participant_sid,
                "a received track arrived before its participant was described; decryption waits"
            );
            self.unresolved.borrow_mut().push(PendingReceiver {
                participant_sid: participant_sid.to_owned(),
                receiver: receiver.clone(),
                kind,
            });
        }
    }

    fn retry_unresolved(&self) {
        let Some(e2ee) = &self.e2ee else { return };
        let pending = std::mem::take(&mut *self.unresolved.borrow_mut());
        let mut still = Vec::new();
        for item in pending {
            let identity = self
                .room
                .borrow()
                .identity_of_sid(&item.participant_sid)
                .map(str::to_owned);
            match identity {
                Some(identity) => {
                    if let Err(e) = e2ee.attach_receiver(&item.receiver, &identity, item.kind) {
                        tracing::error!(%identity, reason = %e, "could not attach the decryption transform");
                    }
                }
                None => still.push(item),
            }
        }
        self.unresolved.borrow_mut().extend(still);
    }

    fn start_video(self: &Rc<Self>, remote: &Rc<RemoteTrack>, track: &MediaStreamTrack) {
        let weak = Rc::downgrade(self);
        let stream_id = remote.stream_id.clone();
        let sink: VideoFrameSink = Rc::new(move |frame| {
            let Some(inner) = weak.upgrade() else { return };
            let owner = inner.room.borrow().resolve_stream(&stream_id);
            if let Some(Owner { identity, kind }) = owner
                && is_video(kind)
            {
                inner.slot(&identity, kind).put(frame);
            }
        });
        match pump_video(track, sink) {
            Ok(stop) => *remote.pump.borrow_mut() = Some(stop),
            Err(e) => tracing::error!(reason = ?e, "could not start reading a remote video track"),
        }
    }

    fn start_audio(remote: &RemoteTrack, stream: &MediaStream) {
        let made = || -> Result<HtmlMediaElement, JsValue> {
            let document = web_sys::window()
                .and_then(|w| w.document())
                .ok_or_else(|| JsValue::from_str("no document"))?;
            let element: HtmlMediaElement = document.create_element("audio")?.dyn_into()?;
            element.set_src_object(Some(stream));
            element.set_autoplay(true);
            // A play() the browser refuses (autoplay policy) leaves the call silent.
            let _ = element.play()?;
            Ok(element)
        };
        match made() {
            Ok(element) => *remote.audio.borrow_mut() = Some(element),
            Err(e) => tracing::error!(reason = ?e, "could not play a remote audio track"),
        }
    }

    // ---- signalling ----

    async fn run(weak: Weak<Self>, mut events: mpsc::UnboundedReceiver<SignalEvent>) {
        while let Some(event) = events.next().await {
            let Some(inner) = weak.upgrade() else { break };
            match event {
                SignalEvent::Message(bytes) => inner.on_message(&bytes).await,
                SignalEvent::Closed { code, reason } => {
                    if !inner.closed.get() {
                        tracing::warn!(code, %reason, "the signalling socket closed; the call is over");
                        inner.state.set(CallState::Ended);
                    }
                    break;
                }
            }
        }
        tracing::info!("signalling loop ended");
    }

    async fn on_message(self: &Rc<Self>, bytes: &[u8]) {
        use lk::signal_response::Message;
        let message = match decode_response(bytes) {
            Ok(Some(message)) => message,
            Ok(None) => return,
            Err(e) => {
                tracing::warn!(reason = %e, "dropped an undecodable signalling message");
                return;
            }
        };
        match message {
            Message::Answer(answer) => self.on_answer(&answer.sdp).await,
            Message::Offer(offer) => {
                if let Err(e) = self.on_offer(&offer.sdp).await {
                    tracing::error!(reason = %e, "the subscriber offer could not be answered");
                }
            }
            Message::Trickle(trickle) => match parse_candidate(&trickle.candidate_init) {
                Ok(Some(candidate)) => match Target::from_lk(trickle.target) {
                    Target::Publisher => self.publisher.add_candidate(&candidate).await,
                    Target::Subscriber => self.subscriber.add_candidate(&candidate).await,
                },
                Ok(None) => {}
                Err(e) => tracing::warn!(reason = %e, "ignored a trickled candidate"),
            },
            Message::Update(update) => {
                let changes = self
                    .room
                    .borrow_mut()
                    .apply_participants(&update.participants);
                for change in &changes {
                    match change {
                        ParticipantChange::Joined { identity } => {
                            tracing::info!(%identity, "participant joined");
                        }
                        ParticipantChange::Left { identity } => {
                            tracing::info!(%identity, "participant left");
                        }
                    }
                }
                self.retry_unresolved();
            }
            Message::TrackPublished(published) => {
                let sid = published.track.map(|t| t.sid).unwrap_or_default();
                let kind = self.room.borrow_mut().track_published(&published.cid, &sid);
                tracing::info!(cid = %published.cid, %sid, ?kind, "the SFU confirmed a published track");
                if let Some(tx) = self.confirms.borrow_mut().remove(&published.cid) {
                    // The publisher stopped waiting.
                    let _ = tx.send(sid);
                }
            }
            Message::Leave(leave) => {
                tracing::info!(reason = leave.reason, "the SFU asked this client to leave");
                self.state.set(CallState::Ended);
            }
            _ => {}
        }
    }

    async fn on_offer(&self, sdp: &str) -> Result<(), WebMediaError> {
        self.offer_codecs.borrow_mut().extend(section_codecs(sdp));
        self.subscriber.set_remote(RtcSdpType::Offer, sdp).await?;
        let answer = JsFuture::from(self.subscriber.pc.create_answer())
            .await
            .map_err(|e| js_error("creating the subscriber answer", &e))?;
        let text = sdp_of(&answer)?;
        JsFuture::from(
            self.subscriber
                .pc
                .set_local_description(&answer.unchecked_into()),
        )
        .await
        .map_err(|e| js_error("setting the subscriber local description", &e))?;
        self.send(lk::signal_request::Message::Answer(
            lk::SessionDescription {
                r#type: "answer".to_owned(),
                sdp: text,
                ..Default::default()
            },
        ))
    }

    async fn on_answer(&self, sdp: &str) {
        if let Err(e) = self.publisher.set_remote(RtcSdpType::Answer, sdp).await {
            tracing::error!(reason = %e, "the publisher answer could not be applied");
        }
        let owed = self.room.borrow_mut().offer_answered();
        if owed && let Err(e) = self.send_offer().await {
            tracing::error!(reason = %e, "the owed publisher offer failed");
        }
    }

    async fn send_offer(&self) -> Result<(), WebMediaError> {
        let made = async {
            let offer = JsFuture::from(self.publisher.pc.create_offer())
                .await
                .map_err(|e| js_error("creating the publisher offer", &e))?;
            let text = sdp_of(&offer)?;
            JsFuture::from(
                self.publisher
                    .pc
                    .set_local_description(&offer.unchecked_into()),
            )
            .await
            .map_err(|e| js_error("setting the publisher local description", &e))?;
            self.send(lk::signal_request::Message::Offer(lk::SessionDescription {
                r#type: "offer".to_owned(),
                sdp: text,
                ..Default::default()
            }))
        }
        .await;
        if made.is_err() {
            self.room.borrow_mut().offer_failed();
        }
        made
    }

    async fn negotiate(&self) -> Result<(), WebMediaError> {
        let go = self.room.borrow_mut().request_offer();
        if go { self.send_offer().await } else { Ok(()) }
    }

    // ---- publishing ----

    fn add_sender(
        &self,
        track: &MediaStreamTrack,
        kind: TrackKind,
    ) -> Result<RtcRtpTransceiver, WebMediaError> {
        let init = RtcRtpTransceiverInit::new();
        init.set_direction(RtcRtpTransceiverDirection::Sendonly);
        let stream = MediaStream::new().map_err(|e| js_error("creating a media stream", &e))?;
        stream.add_track(track);
        init.set_streams(&Array::of1(&stream));
        let transceiver = self
            .publisher
            .pc
            .add_transceiver_with_media_stream_track_and_init(track, &init);
        if is_video(kind) {
            prefer_vp8(&transceiver);
        }
        if let Some(e2ee) = &self.e2ee
            && let Err(e) = e2ee.attach_sender(&transceiver.sender(), media_kind_of(kind))
        {
            // Never send media the call expects to be encrypted in the clear.
            self.publisher.pc.remove_track(&transceiver.sender());
            return Err(WebMediaError::E2ee {
                detail: e.to_string(),
            });
        }
        Ok(transceiver)
    }

    async fn publish(&self, kind: TrackKind) -> Result<TrackId, SessionError> {
        self.ensure_open()?;
        let id = local_track_id(kind);
        if self.published.borrow().contains_key(&id) {
            return Ok(id);
        }
        let track = (self.provider)(kind)
            .ok_or_else(|| transport(WebMediaError::NoLocalTrack { track: kind }))?;
        let cid = track.id();
        let size = settings_number(&track, "width").zip(settings_number(&track, "height"));
        let (confirm_tx, confirm_rx) = oneshot::channel();
        self.confirms.borrow_mut().insert(cid.clone(), confirm_tx);
        self.room.borrow_mut().announce(kind, &cid);
        let abandon = |this: &Self| {
            this.confirms.borrow_mut().remove(&cid);
            this.room.borrow_mut().retract(kind);
        };

        let request = add_track_request(kind, &cid, size, self.e2ee.is_some());
        if let Err(e) = self.send(lk::signal_request::Message::AddTrack(request)) {
            abandon(self);
            return Err(transport(e));
        }
        if !matches!(
            with_timeout(PUBLISH_CONFIRM_TIMEOUT_MS, confirm_rx).await,
            Some(Ok(_))
        ) {
            abandon(self);
            return Err(transport(WebMediaError::PublishNotConfirmed { cid }));
        }
        let transceiver = match self.add_sender(&track, kind) {
            Ok(t) => t,
            Err(e) => {
                abandon(self);
                return Err(transport(e));
            }
        };
        self.published
            .borrow_mut()
            .insert(id.clone(), LocalTrack { kind, transceiver });
        self.negotiate().await.map_err(transport)?;
        Ok(id)
    }

    async fn unpublish(&self, track_id: TrackId) -> Result<(), SessionError> {
        self.ensure_open()?;
        let local = self
            .published
            .borrow_mut()
            .remove(&track_id)
            .ok_or(SessionError::TrackNotFound { track_id })?;
        self.publisher.pc.remove_track(&local.transceiver.sender());
        self.room.borrow_mut().retract(local.kind);
        self.negotiate().await.map_err(transport)
    }

    // ---- housekeeping ----

    fn tick(self: &Rc<Self>) {
        if self.closed.get() {
            return;
        }
        let ticks = self.ticks.get().wrapping_add(1);
        self.ticks.set(ticks);
        if ticks.checked_rem(self.ping_every) == Some(0) {
            // Whole milliseconds since the epoch fit an i64 for the next few hundred million
            // years.
            #[allow(clippy::as_conversions, clippy::cast_possible_truncation)]
            let now = js_sys::Date::now() as i64;
            if let Err(e) = self.send(lk::signal_request::Message::Ping(now)) {
                tracing::warn!(reason = %e, "a keepalive ping could not be sent");
            }
        }
        if !self.stats.borrow().busy {
            self.stats.borrow_mut().busy = true;
            let inner = Rc::clone(self);
            spawn_local(async move {
                inner.refresh_stats().await;
                inner.stats.borrow_mut().busy = false;
            });
        }
    }

    async fn snapshot_of(stats: Promise) -> Option<StatsSnapshot> {
        JsFuture::from(stats)
            .await
            .ok()
            .map(|report| read_report(&report))
    }

    async fn refresh_stats(&self) {
        let senders: Vec<(TrackKind, RtcRtpTransceiver)> = self
            .published
            .borrow()
            .values()
            .map(|t| (t.kind, t.transceiver.clone()))
            .collect();
        let receivers: Vec<Rc<RemoteTrack>> = self.remotes.borrow().clone();

        let mut next = TransportStats::default();
        let mut now_out = HashMap::new();
        for (kind, transceiver) in senders {
            let Some(snapshot) = Self::snapshot_of(transceiver.sender().get_stats()).await else {
                continue;
            };
            if is_video(kind) {
                let previous = self.stats.borrow().previous_out.get(&kind).cloned();
                if let Some(health) = outbound_health(&snapshot, previous.as_ref()).first() {
                    let source = if kind == TrackKind::Camera {
                        VideoTrackSource::Camera
                    } else {
                        VideoTrackSource::Screen
                    };
                    next.outbound_video
                        .push(outbound_video_stats(source, health));
                }
            }
            now_out.insert(kind, snapshot);
        }
        let mut now_in = HashMap::new();
        for remote in receivers {
            let owner = self.room.borrow().resolve_stream(&remote.stream_id);
            let Some(Owner { identity, .. }) = owner else {
                continue;
            };
            let Some(participant) = participant_of_identity(&identity) else {
                continue;
            };
            let Some(snapshot) = Self::snapshot_of(remote.receiver.get_stats()).await else {
                continue;
            };
            let previous = self
                .stats
                .borrow()
                .previous_in
                .get(&remote.stream_id)
                .cloned();
            if let Some(health) = inbound_health(&snapshot, previous.as_ref()).first() {
                let decoded = remote
                    .video
                    .then(|| {
                        whole_frames(snapshot.inbound_rtp.first().and_then(|r| r.frames_decoded))
                    })
                    .flatten();
                next.inbound
                    .push(inbound_track_stats(participant, health, decoded));
            }
            now_in.insert(remote.stream_id.clone(), snapshot);
        }
        let mut cache = self.stats.borrow_mut();
        cache.published = next;
        cache.previous_out = now_out;
        cache.previous_in = now_in;
    }

    fn shutdown(&self) {
        if self.closed.replace(true) {
            return;
        }
        let leave = lk::signal_request::Message::Leave(lk::LeaveRequest {
            can_reconnect: false,
            reason: lk::DisconnectReason::ClientInitiated.into(),
            ..Default::default()
        });
        if let Err(e) = self.send(leave) {
            tracing::warn!(reason = %e, "the leave request could not be sent; the SFU will time this client out");
        }
        self.link.close();
        self.publisher.close();
        self.subscriber.close();
        self.timer.borrow_mut().take();
        self.remotes.borrow_mut().clear();
        self.state.set(CallState::Ended);
        tracing::info!("the call media session is closed");
    }
}

/// A joined `LiveKit` room seen as a [`MediaSession`].
pub struct WebMediaSession {
    inner: Rc<Inner>,
}

impl Drop for WebMediaSession {
    fn drop(&mut self) {
        self.inner.shutdown();
    }
}

impl MediaSession for WebMediaSession {
    fn publish(&self, track: TrackKind) -> BoxFuture<'_, Result<TrackId, SessionError>> {
        let inner = Rc::clone(&self.inner);
        Box::pin(async move { inner.publish(track).await })
    }

    fn unpublish(&self, track_id: TrackId) -> BoxFuture<'_, Result<(), SessionError>> {
        let inner = Rc::clone(&self.inner);
        Box::pin(async move { inner.unpublish(track_id).await })
    }

    fn subscribe(
        &self,
        participant: ParticipantId,
        track: TrackKind,
    ) -> BoxFuture<'_, Result<TrackId, SessionError>> {
        let inner = Rc::clone(&self.inner);
        Box::pin(async move {
            inner.ensure_open()?;
            let identity = identity_of(&participant);
            if inner.room.borrow().has_identity(&identity) {
                // The room joins with auto_subscribe, so the SFU already forwards every
                // track; this names the one the caller wants.
                Ok(remote_track_id(&identity, track))
            } else {
                Err(SessionError::ParticipantNotFound { participant })
            }
        })
    }

    fn set_frame_key(
        &self,
        participant: ParticipantId,
        index: u8,
        key: FrameKey,
    ) -> Result<(), SessionError> {
        if key.expose().is_empty() {
            return Err(SessionError::KeyRejected { index });
        }
        if let Some(e2ee) = &self.inner.e2ee {
            e2ee.set_key(&identity_of(&participant), index, key.expose());
        }
        Ok(())
    }

    /// The browser room does not report remote track mutes yet, so every camera stays shown.
    fn camera_senders(&self) -> Option<Vec<ParticipantId>> {
        None
    }

    fn stats(&self) -> TransportStats {
        let mut stats = self.inner.stats.borrow().published.clone();
        stats.call = CallStats {
            state: self.inner.state.get(),
            participants: u32::try_from(self.inner.room.borrow().participant_count())
                .unwrap_or(u32::MAX),
            ..CallStats::default()
        };
        stats
    }

    fn frame_slot(&self, track_id: &TrackId) -> Option<FrameSlot> {
        let (identity, kind) = parse_remote_track_id(track_id)?;
        is_video(kind).then(|| self.inner.slot(identity, kind))
    }

    fn take_unsupported_media(&self) -> Vec<UnsupportedMedia> {
        let remotes = self.inner.remotes.borrow();
        remotes
            .iter()
            .filter(|r| !r.reported.get())
            .filter_map(|r| {
                let codec = r.unsupported.clone()?;
                let owner = self.inner.room.borrow().resolve_stream(&r.stream_id)?;
                let participant = participant_of_identity(&owner.identity)?;
                r.reported.set(true);
                Some(UnsupportedMedia {
                    participant,
                    track: owner.kind,
                    reason: UnsupportedReason::Codec { codec },
                })
            })
            .collect()
    }
}

// ---------------------------------------------------------------------------------------
// The backend
// ---------------------------------------------------------------------------------------

/// Joins an SFU from the browser: `RTCPeerConnection` media, `LiveKit` signalling over a
/// `WebSocket`, frame E2EE through [`E2eeSession`].
pub struct WebCallMedia {
    provider: TrackProvider,
    e2ee: Option<E2eeOptions>,
    dialer: Rc<dyn SignalDialer>,
    connect_timeout_ms: u32,
}

impl WebCallMedia {
    /// A backend that sends the tracks `provider` supplies, encrypted with the frame keys of
    /// `e2ee`.
    #[must_use]
    pub fn new(provider: TrackProvider, e2ee: E2eeOptions) -> Self {
        Self {
            provider,
            e2ee: Some(e2ee),
            dialer: Rc::new(WebSocketDialer),
            connect_timeout_ms: DEFAULT_CONNECT_TIMEOUT_MS,
        }
    }

    /// Reach the SFU through `dialer` instead of a browser `WebSocket`.
    #[must_use]
    pub fn with_dialer(mut self, dialer: Rc<dyn SignalDialer>) -> Self {
        self.dialer = dialer;
        self
    }

    #[must_use]
    pub const fn with_connect_timeout_ms(mut self, ms: u32) -> Self {
        self.connect_timeout_ms = ms;
        self
    }

    /// Send and receive media in the clear, and announce tracks as unencrypted. Only for tests
    /// that drive a scripted peer; a call must never use it.
    #[doc(hidden)]
    #[must_use]
    pub fn without_frame_e2ee_for_tests(mut self) -> Self {
        self.e2ee = None;
        self
    }

    async fn join(&self, sfu: &SfuGrant) -> Result<WebMediaSession, ConnectError> {
        let signalling = |e: WebMediaError| ConnectError::Signalling {
            source: Box::new(e),
        };
        let Dialed { link, mut events } = self.dialer.dial(sfu).await?;
        let join = wait_for_join(&mut events).await.map_err(signalling)?;

        let e2ee = self
            .e2ee
            .clone()
            .map(E2eeSession::new)
            .transpose()
            .map_err(|e| {
                signalling(WebMediaError::E2ee {
                    detail: e.to_string(),
                })
            })?;
        let insertable = e2ee
            .as_ref()
            .is_some_and(|e| e.path() == TransformPath::EncodedStreams);
        let config = rtc_configuration(&join.ice_servers, insertable).map_err(signalling)?;
        let publisher = Peer::new(Target::Publisher, &config).map_err(signalling)?;
        let subscriber = Peer::new(Target::Subscriber, &config).map_err(signalling)?;
        let room = Room::from_join(&join);
        if let Some(e2ee) = &e2ee {
            e2ee.set_local_identity(room.local_identity());
        }
        tracing::info!(
            identity = room.local_identity(),
            participants = room.participant_count(),
            subscriber_primary = join.subscriber_primary,
            ice_servers = join.ice_servers.len(),
            "joined the SFU"
        );
        let ping_every = u32::try_from(join.ping_interval)
            .ok()
            .filter(|s| *s > 0)
            .unwrap_or(DEFAULT_PING_SECONDS);

        let inner = Rc::new(Inner {
            link,
            room: RefCell::new(room),
            publisher,
            subscriber,
            e2ee,
            provider: Rc::clone(&self.provider),
            published: RefCell::new(HashMap::new()),
            confirms: RefCell::new(HashMap::new()),
            slots: RefCell::new(HashMap::new()),
            remotes: RefCell::new(Vec::new()),
            unresolved: RefCell::new(Vec::new()),
            offer_codecs: RefCell::new(HashMap::new()),
            stats: RefCell::new(StatsCache::default()),
            state: Cell::new(CallState::Connected),
            closed: Cell::new(false),
            ticks: Cell::new(0),
            ping_every,
            timer: RefCell::new(None),
        });
        inner.install_handlers();
        let session = WebMediaSession {
            inner: Rc::clone(&inner),
        };
        spawn_local(Inner::run(Rc::downgrade(&inner), events));
        start_timer(&inner).map_err(signalling)?;
        Ok(session)
    }
}

fn start_timer(inner: &Rc<Inner>) -> Result<(), WebMediaError> {
    let window = web_sys::window().ok_or_else(|| WebMediaError::Browser {
        operation: "starting the housekeeping timer",
        detail: "no window".to_owned(),
    })?;
    let weak = Rc::downgrade(inner);
    let callback = Closure::<dyn FnMut()>::new(move || {
        if let Some(inner) = weak.upgrade() {
            inner.tick();
        }
    });
    let handle = window
        .set_interval_with_callback_and_timeout_and_arguments_0(
            callback.as_ref().unchecked_ref(),
            i32::try_from(TICK_MS).unwrap_or(1000),
        )
        .map_err(|e| js_error("starting the housekeeping timer", &e))?;
    *inner.timer.borrow_mut() = Some(Timer {
        handle,
        _callback: callback,
    });
    Ok(())
}

/// The join response, skipping anything the SFU sends first.
async fn wait_for_join(
    events: &mut mpsc::UnboundedReceiver<SignalEvent>,
) -> Result<lk::JoinResponse, WebMediaError> {
    use lk::signal_response::Message;
    loop {
        match events.next().await {
            Some(SignalEvent::Message(bytes)) => match decode_response(&bytes)? {
                Some(Message::Join(join)) => return Ok(join),
                Some(Message::Leave(leave)) => {
                    return Err(WebMediaError::LeftBeforeJoin {
                        reason: leave.reason,
                    });
                }
                _ => {}
            },
            Some(SignalEvent::Closed { code, reason }) => {
                return Err(WebMediaError::ClosedBeforeJoin { code, reason });
            }
            None => {
                return Err(WebMediaError::ClosedBeforeJoin {
                    code: 1006,
                    reason: String::new(),
                });
            }
        }
    }
}

impl CallMediaBackend for WebCallMedia {
    fn capabilities(&self) -> CallMediaCaps {
        CallMediaCaps {
            frame_e2ee: detect_path().is_ok(),
            screen_share: true,
        }
    }

    fn connect(&self, sfu: SfuGrant) -> BoxFuture<'_, Result<Box<dyn MediaSession>, ConnectError>> {
        Box::pin(async move {
            match with_timeout(self.connect_timeout_ms, self.join(&sfu)).await {
                None => Err(ConnectError::TimedOut { url: sfu.url }),
                Some(Err(e)) => Err(e),
                Some(Ok(session)) => {
                    let session: Box<dyn MediaSession> = Box::new(session);
                    Ok(session)
                }
            }
        })
    }
}
