//! The owner of the call session in the running app (US1, T107 driver).
//!
//! [`CallOwnerPlugin`] reads [`CallJoinRequested`] and [`CallControlRequest`] and runs each call
//! as one task on the [`AsyncBridge`] executor. The task owns the [`CallSession`], its
//! [`CallControls`] and a [`ParticipantsPort`]; Bevy talks to it by message passing only: an
//! unbounded channel carries control requests in, and a [`SharedStatus`] snapshot carries
//! [`CallStatus`] and [`ControlsStatus`] out. The snapshot is only ever replaced whole.
//!
//! What each call is built from is a [`CallBuilder`]. The real one needs a homeserver HTTP
//! adapter and a room-membership feed that the client does not expose yet, so the app runs
//! [`UnwiredCallBuilder`], which fails the call with a logged reason; under the `fake` feature
//! [`fake::FakeCallBuilder`] runs the same task over the platform fakes.
//!
//! Decided overnight, review: one call at a time. A join request while a call (even a failed
//! one) is still held is ignored with a warning; the user leaves first. A second join would
//! need a second session and two sets of captures, which no spec task asks for.
//!
//! Decided overnight, review: the session's clock is `Duration::ZERO` throughout. The clock only
//! drives reconnect back-off, and reconnect is a separate gap that will thread real time in.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use bevy::prelude::*;
use elementium_matrixrtc::sfu_grant::SfuGrantProvider;
use elementium_platform::call_media::{CallMediaBackend, ParticipantId, TrackKind};
use elementium_platform::devices::{AudioDevices, CameraBackend};
use elementium_platform::{BoxFuture, MaybeSend, MaybeSync};
use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures_util::StreamExt as _;
use futures_util::future::{Either, select};

use super::controls::{CallControlRequest, CallControls, ControlsPlugin, ControlsStatus};
use super::session::{CallSession, MembershipPort};
use super::state::{CallError, CallState, JoiningProgress};
use super::{CallJoinRequested, CallPlugin, CallStatus};
use crate::runtime::AsyncBridge;

/// The session clock; see the module docs.
const NOW: Duration = Duration::ZERO;

/// Remote tracks the owner subscribes to for each participant it learns of. Decided overnight,
/// review: screen shares are not subscribed to until the share receive path exists.
const SUBSCRIBED_TRACKS: [TrackKind; 2] = [TrackKind::Camera, TrackKind::Microphone];

/// What a running call reports to the Bevy side.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CallSnapshot {
    pub call: CallStatus,
    pub controls: ControlsStatus,
}

#[derive(Debug, Default)]
struct SharedInner {
    snapshot: CallSnapshot,
    /// Bumped on every write, so the reader copies only what changed.
    revision: u64,
}

/// The one place a call task writes and the Bevy side reads.
#[derive(Debug, Clone, Default)]
pub struct SharedStatus(Arc<Mutex<SharedInner>>);

impl SharedStatus {
    fn set(&self, snapshot: CallSnapshot) {
        // A panic elsewhere cannot leave the snapshot half-written: it is replaced whole.
        let mut inner = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        inner.snapshot = snapshot;
        inner.revision = inner.revision.wrapping_add(1);
    }

    fn read(&self) -> (u64, CallSnapshot) {
        let inner = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        (inner.revision, inner.snapshot.clone())
    }

    /// The latest snapshot.
    #[must_use]
    pub fn snapshot(&self) -> CallSnapshot {
        self.read().1
    }
}

/// Learns who else is in the call. The real source reads the room's call membership; it is not
/// wired yet (see [`UnwiredCallBuilder`]).
pub trait ParticipantsPort: MaybeSend + MaybeSync {
    /// Resolves with the participants once they differ from `known`. Stateless, so dropping the
    /// future loses nothing.
    fn changed<'a>(&'a self, known: &'a [ParticipantId]) -> BoxFuture<'a, Vec<ParticipantId>>;
}

/// Everything one call runs on.
pub struct CallParts<M, G, S, A, C, P> {
    pub session: CallSession<M, G, S>,
    pub controls: CallControls<A, C>,
    pub participants: P,
}

/// Builds and runs the task of one call. Object safe, so the app picks the implementation once.
pub trait CallBuilder: Send + Sync + 'static {
    /// The call in `room_id`, until it is left. `requests` carries the user's controls and
    /// `status` receives what the call reports.
    fn run(
        &self,
        room_id: String,
        requests: UnboundedReceiver<CallControlRequest>,
        status: SharedStatus,
    ) -> BoxFuture<'static, ()>;
}

/// Runs a call: join, start capture, subscribe to participants as they appear, apply controls
/// until the call is left.
pub async fn run_call<M, G, S, A, C, P>(
    parts: CallParts<M, G, S, A, C, P>,
    room_id: String,
    mut requests: UnboundedReceiver<CallControlRequest>,
    status: SharedStatus,
) where
    M: CallMediaBackend,
    G: SfuGrantProvider,
    S: MembershipPort,
    A: AudioDevices,
    C: CameraBackend,
    P: ParticipantsPort,
{
    let CallParts {
        mut session,
        mut controls,
        participants,
    } = parts;
    let report = |session: &CallSession<M, G, S>, controls: &CallControls<A, C>| {
        status.set(CallSnapshot {
            call: CallStatus {
                room_id: Some(room_id.clone()),
                state: session.state().clone(),
                participants: distinct_participants(session),
            },
            controls: controls.status(),
        });
    };
    status.set(joining(&room_id));

    match session.join(NOW).await {
        Ok(joined) => {
            for (track, error) in &joined.publish_failed {
                tracing::warn!(?track, %error, "call continues without a local track");
            }
            if let Err(error) = controls.begin(&mut session).await {
                tracing::warn!(%error, "starting local capture failed; call continues");
            }
        }
        // The session is `Failed`; the user leaves to clean up and try again.
        Err(error) => tracing::warn!(%error, %room_id, "joining the call failed"),
    }
    report(&session, &controls);

    let mut known: Vec<ParticipantId> = Vec::new();
    loop {
        let connected = matches!(session.state(), CallState::Connected);
        let request = if connected {
            let heard = {
                let next = Box::pin(requests.next());
                let changed = participants.changed(&known);
                match select(next, changed).await {
                    Either::Left((request, _)) => Heard::Request(request),
                    Either::Right((now_in_call, _)) => Heard::Participants(now_in_call),
                }
            };
            match heard {
                Heard::Request(request) => request,
                Heard::Participants(now_in_call) => {
                    subscribe_new(&mut session, &mut known, now_in_call).await;
                    report(&session, &controls);
                    continue;
                }
            }
        } else {
            requests.next().await
        };
        let Some(request) = request else {
            // Bevy dropped its end: the app is closing. Release the call properly.
            if let Err(error) = controls.leave(&mut session, NOW).await {
                tracing::warn!(%error, "leaving at shutdown failed");
            }
            report(&session, &controls);
            return;
        };
        let leaving = request == CallControlRequest::Leave;
        match controls.apply(&mut session, request, NOW).await {
            Ok(Some(left)) => {
                for failure in &left.failures {
                    tracing::warn!(step = ?failure.step, reason = %failure.reason, "leave cleanup failed");
                }
            }
            Ok(None) => {}
            Err(error) => tracing::warn!(%error, "call control failed"),
        }
        report(&session, &controls);
        if leaving {
            return;
        }
    }
}

/// What the connected call heard first.
enum Heard {
    Request(Option<CallControlRequest>),
    Participants(Vec<ParticipantId>),
}

fn joining(room_id: &str) -> CallSnapshot {
    CallSnapshot {
        call: CallStatus {
            room_id: Some(room_id.to_owned()),
            state: CallState::Joining(JoiningProgress::default()),
            participants: 0,
        },
        controls: ControlsStatus::default(),
    }
}

/// Remote participants with at least one subscribed track. A peer with two tracks counts once.
fn distinct_participants<M, G, S>(session: &CallSession<M, G, S>) -> usize
where
    M: CallMediaBackend,
    G: SfuGrantProvider,
    S: MembershipPort,
{
    let mut seen: Vec<&ParticipantId> = Vec::new();
    for (participant, _, _) in session.subscribed() {
        if !seen.contains(&participant) {
            seen.push(participant);
        }
    }
    seen.len()
}

/// Subscribes to every participant in `now_in_call` not yet in `known`. A failed subscription
/// is logged and not retried; the participant counts as known so it is not retried in a loop.
/// Participants who leave are not unsubscribed yet: the session has no unsubscribe.
async fn subscribe_new<M, G, S>(
    session: &mut CallSession<M, G, S>,
    known: &mut Vec<ParticipantId>,
    now_in_call: Vec<ParticipantId>,
) where
    M: CallMediaBackend,
    G: SfuGrantProvider,
    S: MembershipPort,
{
    for participant in &now_in_call {
        if known.contains(participant) {
            continue;
        }
        for track in SUBSCRIBED_TRACKS {
            if let Err(error) = session.subscribe(participant.clone(), track).await {
                tracing::warn!(?participant, ?track, %error, "subscribing to a remote track failed");
            }
        }
    }
    *known = now_in_call;
}

/// The call builder for a build that has no homeserver adapter for calls yet. The call fails
/// at once with that reason, and waits to be left like any failed call.
///
/// Decided overnight, review: the real builder needs an `HttpPort` over the signed-in client
/// (none exists; `HttpMembership`, `LegacyGrant` and `DelegatedGrant` all need one) and a
/// room-membership feed for [`ParticipantsPort`]. Writing a new transport is outside the gap
/// this owner closes, so the real path reports the missing piece instead.
#[derive(Debug, Clone, Copy, Default)]
pub struct UnwiredCallBuilder;

impl CallBuilder for UnwiredCallBuilder {
    fn run(
        &self,
        room_id: String,
        requests: UnboundedReceiver<CallControlRequest>,
        status: SharedStatus,
    ) -> BoxFuture<'static, ()> {
        Box::pin(fail_until_left(
            room_id,
            CallError::MembershipNotSent {
                reason: "the app has no homeserver HTTP adapter for calls yet".to_owned(),
            },
            requests,
            status,
        ))
    }
}

/// Reports a call that could not start as `Failed(error)`, then waits for the user to leave and
/// returns to `Idle`, as any failed call does.
pub(crate) async fn fail_until_left(
    room_id: String,
    error: CallError,
    mut requests: UnboundedReceiver<CallControlRequest>,
    status: SharedStatus,
) {
    tracing::error!(%room_id, %error, "cannot join the call");
    let failed = CallStatus {
        room_id: Some(room_id),
        state: CallState::Failed(error),
        participants: 0,
    };
    status.set(CallSnapshot {
        call: failed.clone(),
        controls: ControlsStatus::default(),
    });
    while let Some(request) = requests.next().await {
        if request == CallControlRequest::Leave {
            break;
        }
    }
    status.set(CallSnapshot {
        call: CallStatus {
            state: CallState::Idle,
            ..failed
        },
        controls: ControlsStatus::default(),
    });
}

struct ActiveCall {
    /// Tells the completion callback which call ended.
    generation: u64,
    requests: UnboundedSender<CallControlRequest>,
}

/// The Bevy side of the call owner.
#[derive(Resource)]
pub struct CallOwner {
    builder: Arc<dyn CallBuilder>,
    status: SharedStatus,
    active: Option<ActiveCall>,
    generation: u64,
}

impl CallOwner {
    #[must_use]
    pub fn new(builder: Arc<dyn CallBuilder>) -> Self {
        Self {
            builder,
            status: SharedStatus::default(),
            active: None,
            generation: 0,
        }
    }
}

/// Registers [`CallOwner`] and the systems that feed it. Add [`crate::runtime::RuntimePlugin`]
/// too: without the async bridge a join request is refused with a warning.
pub struct CallOwnerPlugin {
    builder: Arc<dyn CallBuilder>,
}

impl CallOwnerPlugin {
    #[must_use]
    pub fn new(builder: impl CallBuilder) -> Self {
        Self {
            builder: Arc::new(builder),
        }
    }
}

impl Plugin for CallOwnerPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<CallPlugin>() {
            app.add_plugins(CallPlugin);
        }
        if !app.is_plugin_added::<ControlsPlugin>() {
            app.add_plugins(ControlsPlugin);
        }
        app.insert_resource(CallOwner::new(Arc::clone(&self.builder)))
            .add_systems(
                Update,
                (start_calls, forward_requests, publish_status).chain(),
            );
    }
}

#[allow(clippy::needless_pass_by_value)]
fn start_calls(
    mut joins: MessageReader<CallJoinRequested>,
    mut owner: ResMut<CallOwner>,
    bridge: Option<Res<AsyncBridge>>,
) {
    for join in joins.read() {
        if owner.active.is_some() {
            tracing::warn!(room_id = %join.room_id, "ignoring join: a call is already held; leave it first");
            continue;
        }
        let Some(bridge) = bridge.as_deref() else {
            tracing::warn!(room_id = %join.room_id, "ignoring join: the async bridge is not running");
            continue;
        };
        owner.generation = owner.generation.wrapping_add(1);
        let generation = owner.generation;
        let (sender, receiver) = unbounded();
        owner.status.set(joining(&join.room_id));
        let call = owner
            .builder
            .run(join.room_id.clone(), receiver, owner.status.clone());
        owner.active = Some(ActiveCall {
            generation,
            requests: sender,
        });
        bridge.spawn(call, move |(), world| {
            if let Some(mut owner) = world.get_resource_mut::<CallOwner>()
                && owner
                    .active
                    .as_ref()
                    .is_some_and(|active| active.generation == generation)
            {
                owner.active = None;
            }
        });
    }
}

#[allow(clippy::needless_pass_by_value)]
fn forward_requests(mut requests: MessageReader<CallControlRequest>, owner: Res<CallOwner>) {
    for request in requests.read() {
        let Some(active) = &owner.active else {
            tracing::debug!(?request, "no call to apply the control to");
            continue;
        };
        if active.requests.unbounded_send(request.clone()).is_err() {
            tracing::debug!(?request, "the call ended before the control reached it");
        }
    }
}

#[allow(clippy::needless_pass_by_value)]
fn publish_status(
    owner: Res<CallOwner>,
    mut call: ResMut<CallStatus>,
    mut controls: ResMut<ControlsStatus>,
    mut seen: Local<u64>,
) {
    let (revision, snapshot) = owner.status.read();
    if revision == *seen {
        return;
    }
    *seen = revision;
    *call = snapshot.call;
    *controls = snapshot.controls;
}

/// The call builder over the platform fakes, for headless tests and a build with no network.
#[cfg(feature = "fake")]
pub mod fake {
    use elementium_matrixrtc::membership_send::SendError;
    use elementium_matrixrtc::sfu_grant::{
        GrantRequest, Jwt, SfuGrant as GrantReply, SfuGrantError,
    };
    use elementium_platform::capture::{AudioFrameSink, VideoFrameSink};
    use elementium_platform::fake::{FakeAudioDevices, FakeCallMedia, FakeCamera};

    use super::{
        BoxFuture, CallBuilder, CallControlRequest, CallControls, CallParts, CallSession,
        MembershipPort, ParticipantId, ParticipantsPort, SfuGrantProvider, SharedStatus, TrackKind,
        UnboundedReceiver, run_call,
    };
    use crate::call::session::CallSessionConfig;
    use crate::call::state::ReconnectPolicy;

    struct FakeGrants;

    impl SfuGrantProvider for FakeGrants {
        async fn grant(&self, _request: &GrantRequest) -> Result<GrantReply, SfuGrantError> {
            Ok(GrantReply {
                url: "wss://sfu.example.test".to_owned(),
                jwt: Jwt::new("fake-jwt".to_owned()),
            })
        }
    }

    struct FakeMembership;

    impl MembershipPort for FakeMembership {
        async fn send_join(&self) -> Result<(), SendError> {
            Ok(())
        }

        async fn send_leave(&self) -> Result<(), SendError> {
            Ok(())
        }
    }

    /// One invented remote participant, present from the start.
    struct FakePeers(Vec<ParticipantId>);

    impl ParticipantsPort for FakePeers {
        fn changed<'a>(&'a self, known: &'a [ParticipantId]) -> BoxFuture<'a, Vec<ParticipantId>> {
            Box::pin(async move {
                if self.0 == known {
                    std::future::pending().await
                } else {
                    self.0.clone()
                }
            })
        }
    }

    /// Runs each call over [`FakeCallMedia`] and the fake devices, with one fake remote
    /// participant. Opens no device and no socket.
    #[derive(Debug, Clone, Copy, Default)]
    pub struct FakeCallBuilder;

    impl CallBuilder for FakeCallBuilder {
        fn run(
            &self,
            room_id: String,
            requests: UnboundedReceiver<CallControlRequest>,
            status: SharedStatus,
        ) -> BoxFuture<'static, ()> {
            let audio_sink: AudioFrameSink = std::sync::Arc::new(|_frame| {});
            let video_sink: VideoFrameSink = std::sync::Arc::new(|_frame| {});
            let parts = CallParts {
                session: CallSession::new(
                    FakeCallMedia::default(),
                    FakeGrants,
                    FakeMembership,
                    CallSessionConfig {
                        grant_request: GrantRequest {
                            room_id: room_id.clone(),
                            device_id: "FAKEDEVICE".to_owned(),
                        },
                        publish: vec![TrackKind::Camera, TrackKind::Microphone],
                        reconnect: ReconnectPolicy::default(),
                    },
                ),
                controls: CallControls::new(
                    FakeAudioDevices::default(),
                    FakeCamera::default(),
                    audio_sink,
                    video_sink,
                ),
                participants: FakePeers(vec![ParticipantId {
                    user_id: "@peer:example.test".to_owned(),
                    device_id: "PEERDEVICE".to_owned(),
                }]),
            };
            Box::pin(run_call(parts, room_id, requests, status))
        }
    }
}
