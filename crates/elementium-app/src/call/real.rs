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
//! Decided overnight, review: the participants feed is the account's member watch, so a joiner
//! is seen when sync delivers their membership, with no request to the homeserver.
//!
//! Decided overnight, review: the capture sinks feed a [`MediaPipeline`] that encodes (Opus,
//! VP8) and writes to the session's transport; see `media_pipeline`. A test build with
//! synthetic media also swaps the audio output for a null sink, so a call never opens a speaker.
//!
//! Decided overnight, review: the controls also get the pipeline's screen sinks, so a share
//! started with them is encoded and sent. They also get the screen backends of `screen` (the
//! platform's, or the synthetic ones of a test run), so `StartScreenShare` can run the share.
//!
//! Decided, spec 012: when the builder has a stream provider (OBS over WHIP), the controls get it,
//! so `StartStreamShare` can listen for OBS; its pump runs on the call's tokio runtime.
//!
//! Not wired yet: remote audio is decoded and played by the room, not
//! by the call layer, so it has no counters on the app's diagnostics line.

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
use elementium_platform::call_media::{FrameSlot, ParticipantId, TrackKind};
use elementium_platform::capture::AudioFrameSink;
use elementium_platform::{BoxFuture, Traced};
use elementium_types::CorrelationId;
use elementium_webrtc::LiveKitCallMedia;
use futures_channel::mpsc::UnboundedReceiver;

use super::controls::{CallControlRequest, CallControls};
use super::devices::{CallAudio, CallCamera, synthetic_requested};
use super::keys::KeyExchange;
use super::media_pipeline::MediaPipeline;
use super::owner::{CallBuilder, CallParts, SharedStatus, fail_until_left, run_call};
use super::participants::SyncParticipants;
use super::screen;
use super::session::{CallSession, CallSessionConfig, HttpMembership, SentJoin};
use super::state::{CallError, ReconnectPolicy};
use super::stream_share::{SpawnPump, StreamShares};
use crate::client_port::ClientPort;
use elementium_platform::VideoDecoderFactory;
use elementium_platform::encoded_share::EncodedShareProvider;

/// Lifetime of the membership event we send; the contract's captured value (4 h).
const MEMBERSHIP_EXPIRES_MS: u64 = 14_400_000;

/// The `m.call.intent` we announce. Decided overnight, review: always video, as in the capture.
const INTENT: &str = "video";

/// Runs each call over the signed-in client of `port`.
#[derive(Clone)]
pub struct RealCallBuilder {
    port: Arc<dyn ClientPort + Send + Sync>,
    streams: Option<Arc<dyn EncodedShareProvider>>,
}

impl std::fmt::Debug for RealCallBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RealCallBuilder").finish_non_exhaustive()
    }
}

impl RealCallBuilder {
    #[must_use]
    pub fn new(port: Arc<dyn ClientPort + Send + Sync>) -> Self {
        Self {
            port,
            streams: None,
        }
    }

    /// Let calls share the stream `provider` opens (OBS over WHIP).
    #[must_use]
    pub fn with_stream_provider(mut self, provider: Arc<dyn EncodedShareProvider>) -> Self {
        self.streams = Some(provider);
        self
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
        let streams = self.streams.clone();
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
            let parts = assemble(account, &room_id, &service_url.livekit_service_url, streams);
            let Some(parts) = parts else {
                return fail_until_left(
                    room_id,
                    CallError::MembershipNotSent {
                        reason: "the media encoder threads could not start".to_owned(),
                    },
                    requests,
                    status,
                )
                .await;
            };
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
    Traced<CallAudio>,
    Traced<CallCamera>,
    SyncParticipants<elementium_client::CallMemberWatch>,
    elementium_client::ClientToDevice,
>;

/// Everything one call runs on. Opens no device and no socket: the session and controls do that
/// when the call starts.
// One list of the call's parts; splitting it would only move lines between helpers.
#[allow(clippy::too_many_lines)]
fn assemble(
    account: CallAccount,
    room_id: &str,
    livekit_service_url: &str,
    streams: Option<Arc<dyn EncodedShareProvider>>,
) -> Option<Parts> {
    let (incoming, feed_guard) = account.key_feed(room_id).into_parts();
    let members = account.member_watch(room_id);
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
        clock: crate::platform::call_clock(),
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
        port: http,
        homeserver,
        room_id: room_id.to_owned(),
        user_id: user_id.clone(),
        device_id: device_id.clone(),
        livekit_service_url: livekit_service_url.to_owned(),
        livekit_alias: room_id.to_owned(),
        intent: INTENT.to_owned(),
        expires_ms: MEMBERSHIP_EXPIRES_MS,
        sent: SentJoin::default(),
    };
    let participants = SyncParticipants {
        source: members,
        own: ParticipantId {
            user_id,
            device_id: device_id.clone(),
        },
    };
    if synthetic_requested() {
        // First in the process wins; this runs before the room opens its output.
        if !elementium_media::audio_playback::install_null_shared_sink() {
            tracing::debug!("the shared audio output was already chosen by an earlier call");
        }
    }
    // The self-view slots are filled by the encode workers, which hand each picture over
    // once converted rather than copying it on the way in.
    let camera_preview = FrameSlot::default();
    let screen_preview = FrameSlot::default();
    let pipeline = match MediaPipeline::start_with_previews(
        Some(camera_preview.clone()),
        Some(screen_preview.clone()),
    ) {
        Ok(pipeline) => Arc::new(pipeline),
        Err(error) => {
            tracing::error!(%error, "cannot start the call's media pipeline");
            return None;
        }
    };
    let audio_sink: AudioFrameSink = pipeline.audio_sink();
    let video_sink = pipeline.video_sink();
    let screen_sink = pipeline.screen_sink();
    let screen_audio_sink: AudioFrameSink = pipeline.screen_audio_sink();
    let screen_backends = screen::backends(&id);
    let mut controls = CallControls::new(
        Traced::new(CallAudio::from_env(), id.clone()),
        Traced::new(CallCamera::from_env(), id.clone()),
        audio_sink,
        video_sink,
    )
    .with_screen_sinks(screen_sink, screen_audio_sink)
    .with_screen_backends(screen_backends)
    .with_media_tap(pipeline);
    if let Some(provider) = streams {
        let spawn: SpawnPump = Arc::new(|pump| {
            tokio::spawn(pump);
        });
        // The fallback for a call that refuses H.264 decodes through the platform's decoder
        // factory, where the spec 010 sandbox plugs in, and re-encodes with the screen encoder.
        let decoders: Arc<dyn VideoDecoderFactory> =
            Arc::new(Traced::new(elementium_codec::CodecFactory::new(), id.clone()));
        controls = controls.with_stream_shares(
            StreamShares::new(provider)
                .with_spawner(spawn)
                .with_transcoder(decoders)
                .with_self_view(screen_preview.clone()),
        );
    }
    Some(CallParts {
        session: CallSession::new(
            Traced::new(LiveKitCallMedia::default(), id),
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
        )
        .with_local_preview(TrackKind::Camera, camera_preview)
        .with_local_preview(TrackKind::Screen, screen_preview),
        controls,
        participants,
        keys,
    })
}
