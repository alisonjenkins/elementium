//! The call builder for the running app: the signed-in client's HTTP adapter, the real membership
//! and grant senders, `LiveKit` media and the platform's microphone and camera.
//!
//! Decided overnight, review: each call builds its own media backend, devices, grant providers
//! and participants feed, so nothing outlives the call. The account (homeserver, user, device and
//! the adapter) is read when the join starts, not when the app starts, so a join before sign-in
//! fails that call with a reason instead of the app at launch.
//!
//! Decided overnight, review: the homeserver advertises the `LiveKit` service
//! (`transports::discover`) and the first one is used. The delegated grant is tried first and the
//! legacy one is the fallback (`SelectingGrant`), as the contract's R15 says.
//!
//! Decided overnight, review: the call key exchange runs over the account's Olm to-device port and
//! its feed of decrypted key events. The feed starts when the call is assembled, before the
//! membership event goes out, so a key a peer sends in reply is not missed.
//!
//! Not wired yet: the capture and playback frame sinks drop their frames (the slots that carry
//! frames to the 3D scene are a separate task), and there is no reconnect.

use std::sync::Arc;

use elementium_client::CallAccount;
use elementium_matrixrtc::keys::{
    CallKeyRing, DEFAULT_KEY_SWITCH_DELAY_MS, KeySource, OsKeySource,
};
use elementium_matrixrtc::sfu_grant::GrantRequest;
use elementium_matrixrtc::sfu_grant::delegated::DelegatedGrant;
use elementium_matrixrtc::sfu_grant::legacy::LegacyGrant;
use elementium_matrixrtc::sfu_grant::select::SelectingGrant;
use elementium_matrixrtc::transports;
use elementium_media::camera::PipewireCameraBackend;
use elementium_media::device_enumeration::CpalAudioDevices;
use elementium_platform::call_media::{ParticipantId, TrackKind};
use elementium_platform::capture::{AudioFrameSink, VideoFrameSink};
use elementium_platform::{BoxFuture, Traced};
use elementium_types::CorrelationId;
use elementium_webrtc::LiveKitCallMedia;
use futures_channel::mpsc::UnboundedReceiver;

use super::controls::{CallControlRequest, CallControls};
use super::keys::{KeyExchange, TokioClock};
use super::owner::{CallBuilder, CallParts, SharedStatus, fail_until_left, run_call};
use super::participants::{POLL_INTERVAL, RoomStateParticipants};
use super::session::{CallSession, CallSessionConfig, HttpMembership};
use super::state::{CallError, ReconnectPolicy};
use crate::client_port::ClientPort;

/// Lifetime of the membership event we send; the contract's captured value (4 h).
const MEMBERSHIP_EXPIRES_MS: u64 = 14_400_000;

/// The `m.call.intent` we announce. Decided overnight, review: always video, as in the capture.
const INTENT: &str = "video";

/// Runs each call over the signed-in client of `port`.
#[derive(Clone)]
pub struct RealCallBuilder {
    port: Arc<dyn ClientPort + Send + Sync>,
}

impl std::fmt::Debug for RealCallBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RealCallBuilder").finish_non_exhaustive()
    }
}

impl RealCallBuilder {
    #[must_use]
    pub fn new(port: Arc<dyn ClientPort + Send + Sync>) -> Self {
        Self { port }
    }
}

impl CallBuilder for RealCallBuilder {
    fn run(
        &self,
        room_id: String,
        requests: UnboundedReceiver<CallControlRequest>,
        status: SharedStatus,
    ) -> BoxFuture<'static, ()> {
        let port = Arc::clone(&self.port);
        Box::pin(async move {
            let account = match port.call_account() {
                Ok(account) => account,
                Err(error) => {
                    let reason = error.to_string();
                    return fail_until_left(
                        room_id,
                        CallError::MembershipNotSent { reason },
                        requests,
                        status,
                    )
                    .await;
                }
            };
            let service_url = match transports::discover(&account.http, &account.homeserver).await {
                Ok(found) => found.transports.into_iter().next(),
                Err(error) => {
                    let reason = error.to_string();
                    return fail_until_left(
                        room_id,
                        CallError::SfuUnreachable { reason },
                        requests,
                        status,
                    )
                    .await;
                }
            };
            let Some(service_url) = service_url else {
                // `discover` never returns an empty list; fail the call if it ever does.
                let reason = "the homeserver advertised no LiveKit service".to_owned();
                return fail_until_left(
                    room_id,
                    CallError::SfuUnreachable { reason },
                    requests,
                    status,
                )
                .await;
            };
            let parts = assemble(account, &room_id, &service_url.livekit_service_url);
            run_call(parts, room_id, requests, status).await;
        })
    }
}

type Grants = SelectingGrant<
    DelegatedGrant<elementium_client::ClientHttp>,
    LegacyGrant<elementium_client::ClientHttp>,
>;

type Parts = CallParts<
    Traced<LiveKitCallMedia>,
    Grants,
    HttpMembership<elementium_client::ClientHttp>,
    Traced<CpalAudioDevices>,
    Traced<PipewireCameraBackend>,
    RoomStateParticipants<elementium_client::ClientHttp>,
    elementium_client::ClientToDevice,
>;

/// Everything one call runs on. Opens no device and no socket: the session and controls do that
/// when the call starts.
fn assemble(account: CallAccount, room_id: &str, livekit_service_url: &str) -> Parts {
    let (incoming, feed_guard) = account.key_feed().into_parts();
    let CallAccount {
        homeserver,
        user_id,
        device_id,
        http,
        to_device,
        ..
    } = account;
    let id = CorrelationId::default();
    let own = ParticipantId {
        user_id: user_id.clone(),
        device_id: device_id.clone(),
    };
    let source: Box<dyn KeySource> = Box::new(OsKeySource);
    let keys = KeyExchange {
        port: to_device,
        incoming,
        ring: CallKeyRing::new(
            room_id,
            &user_id,
            &device_id,
            source,
            DEFAULT_KEY_SWITCH_DELAY_MS,
        ),
        own,
        clock: Arc::new(TokioClock::new()),
        hold: Some(Box::new(feed_guard)),
    };
    let grants = SelectingGrant::new(
        DelegatedGrant::new(http.clone(), homeserver.clone()),
        LegacyGrant::new(
            http.clone(),
            homeserver.clone(),
            user_id.clone(),
            livekit_service_url,
        ),
    );
    let membership = HttpMembership {
        port: http.clone(),
        homeserver: homeserver.clone(),
        room_id: room_id.to_owned(),
        user_id: user_id.clone(),
        device_id: device_id.clone(),
        livekit_service_url: livekit_service_url.to_owned(),
        livekit_alias: room_id.to_owned(),
        intent: INTENT.to_owned(),
        expires_ms: MEMBERSHIP_EXPIRES_MS,
    };
    let participants = RoomStateParticipants {
        port: http,
        homeserver,
        room_id: room_id.to_owned(),
        own: ParticipantId {
            user_id,
            device_id: device_id.clone(),
        },
        poll_interval: POLL_INTERVAL,
    };
    // Not wired yet: frames go nowhere until the 3D scene's frame slots exist.
    let audio_sink: AudioFrameSink = Arc::new(|_frame| {});
    let video_sink: VideoFrameSink = Arc::new(|_frame| {});
    CallParts {
        session: CallSession::new(
            Traced::new(LiveKitCallMedia::default(), id.clone()),
            grants,
            membership,
            CallSessionConfig {
                grant_request: GrantRequest {
                    room_id: room_id.to_owned(),
                    device_id,
                },
                publish: vec![TrackKind::Camera, TrackKind::Microphone],
                reconnect: ReconnectPolicy::default(),
            },
        ),
        controls: CallControls::new(
            Traced::new(CpalAudioDevices, id.clone()),
            Traced::new(PipewireCameraBackend, id),
            audio_sink,
            video_sink,
        ),
        participants,
        keys,
    }
}
