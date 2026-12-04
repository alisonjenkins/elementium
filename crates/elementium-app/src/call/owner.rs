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
//! Reconnect: the connected loop wakes every [`TRANSPORT_POLL`] and asks the session whether the
//! media transport reports the SFU connection as ended (`stats().call.state`); if so it feeds the
//! machine `SignallingLost`. While the machine waits out a back-off the loop sleeps until
//! `retry_at` and feeds it a `Tick`. The session's clock is the key exchange's monotonic clock.
//!
//! Decided overnight, review: a reconnect attempt runs inside one call of the loop, so a leave
//! pressed during an attempt takes effect when the attempt ends (the connect has its own timeout).

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use bevy::prelude::*;
use elementium_matrixrtc::sfu_grant::SfuGrantProvider;
use elementium_matrixrtc::to_device::{ReceivedToDevice, ToDevicePort};
use elementium_platform::call_media::{
    CallMediaBackend, ParticipantId, SessionError, TrackKind, TransportStats,
};
use elementium_platform::devices::{AudioDevices, CameraBackend};
use elementium_platform::{BoxFuture, MaybeSend, MaybeSync};
use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures_util::StreamExt as _;
use futures_util::future::{Either, select};

use super::controls::{CallControlRequest, CallControls, ControlsPlugin, ControlsStatus};
use super::diagnostics::DiagnosticsReporter;
use super::keys::{KeyExchange, KeyState};
use super::members::{CallMembers, Speaking};
use super::mic_muted::MicMuted;
use super::remote::{RemoteMedia, visible_tiles};
use super::session::{CallSession, CallSessionError, MembershipPort};
use super::state::{CallError, CallState, JoiningProgress, ReconnectPhase};
use super::tiles::{TileRoster, TileTrack, tracks_of};
use super::{CallJoinRequested, CallPlugin, CallStatus};
use crate::runtime::AsyncBridge;

/// How often the connected call checks whether the media transport lost the SFU. Decided
/// overnight, review: 1 s; the transports expose no push signal, and a poll is one lock and a
/// counter read.
const TRANSPORT_POLL: Duration = Duration::from_secs(1);

/// Remote tracks the owner subscribes to for each participant it learns of. A screen share is
/// subscribed to only once the user chooses to watch it (see [`super::remote`]).
const SUBSCRIBED_TRACKS: [TrackKind; 2] = [TrackKind::Camera, TrackKind::Microphone];

/// What a running call reports to the Bevy side.
#[derive(Debug, Clone, Default)]
pub struct CallSnapshot {
    pub call: CallStatus,
    pub controls: ControlsStatus,
    /// The session's video tracks, for [`TileRoster`]. Empty when there is no session.
    pub tiles: Vec<TileTrack>,
    pub members: CallMembers,
    pub speaking: Speaking,
    /// Who has their microphone off.
    pub mic_muted: MicMuted,
    pub remote: RemoteMedia,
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
        drop(inner);
        elementium_platform::ui_wake::request();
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

/// Which of a device's joins a membership is. A device that leaves and joins again (a reload,
/// a crash) is the same device with a different epoch.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct JoinEpoch {
    /// When this join was made, in Unix milliseconds. 0 when the membership does not say.
    pub created_ts_ms: u64,
    /// The member id this join was announced under, when sent.
    pub member_id: Option<String>,
}

/// One other device in the call, as its membership stands now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Joined {
    pub participant: ParticipantId,
    pub epoch: JoinEpoch,
    /// The SFU identities this join may use. Sorted.
    pub identities: Vec<String>,
}

/// Learns who else is in the call. The real source reads the room's call membership; it is not
/// wired yet (see [`UnwiredCallBuilder`]).
pub trait ParticipantsPort: MaybeSend + MaybeSync {
    /// Resolves with the participants once they differ from `known`: someone joined or left,
    /// a device joined anew, or its SFU identities changed. Stateless, so dropping the future
    /// loses nothing.
    fn changed<'a>(&'a self, known: &'a [Joined]) -> BoxFuture<'a, Vec<Joined>>;

    /// The SFU identities the participants may join under, with whose each is. A client that
    /// joins under a hashed identity (MSC4195) is found only through these. Empty when the
    /// source cannot tell.
    fn identities(&self) -> BoxFuture<'_, Vec<(String, ParticipantId)>> {
        Box::pin(async { Vec::new() })
    }
}

/// Everything one call runs on.
pub struct CallParts<M, G, S, A, C, P, T> {
    pub session: CallSession<M, G, S>,
    pub controls: CallControls<A, C>,
    pub participants: P,
    /// The frame key exchange with the other participants (contract section 4).
    pub keys: KeyExchange<T>,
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
// One loop over what the connected call can hear; splitting it would only move the arms.
#[allow(clippy::too_many_lines)]
pub async fn run_call<M, G, S, A, C, P, T>(
    parts: CallParts<M, G, S, A, C, P, T>,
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
    T: ToDevicePort + MaybeSend,
{
    let CallParts {
        mut session,
        mut controls,
        participants,
        keys,
    } = parts;
    let own = keys.own.clone();
    let (incoming, mut keys) = keys.split();
    let mut incoming = Some(incoming);
    keys.tag(session.call_id().clone());
    // The camera senders the last report drew tiles for, so a tick spots a change since then.
    let shown_cameras = Mutex::new(None);
    let report = |session: &CallSession<M, G, S>, controls: &CallControls<A, C>| {
        *shown_cameras.lock().unwrap_or_else(PoisonError::into_inner) = camera_senders(session);
        let (controls, members) = (controls.status(), members_of(session, &own));
        let mic_muted = MicMuted::of(
            &members,
            session.microphone_senders().as_deref(),
            controls.microphone_live,
        );
        status.set(CallSnapshot {
            call: CallStatus {
                room_id: Some(room_id.clone()),
                state: session.state().clone(),
                participants: distinct_participants(session),
            },
            controls,
            tiles: visible_tiles(tracks_of(session), session.playback()),
            members,
            speaking: Speaking::new(session.active_speakers()),
            mic_muted,
            remote: RemoteMedia::new(others_sharing(session, &own), session.playback()),
        });
    };
    status.set(joining(&room_id));

    join_and_begin(&mut session, &mut controls, &keys, &room_id).await;
    report(&session, &controls);

    let (mut known, mut diagnostics) =
        (Vec::<ParticipantId>::new(), DiagnosticsReporter::default());
    let mut waiting = Vec::<(ParticipantId, TrackKind)>::new();
    // `known` with each device's join, so a device that left and came back is told apart.
    let mut joined = Vec::<Joined>::new();
    let mut speaking = Speaking::default();
    let mut microphones = None;
    let mut sharing = Vec::<String>::new();
    loop {
        let waiting_until = match session.state() {
            CallState::Reconnecting {
                phase: ReconnectPhase::Waiting { retry_at },
                ..
            } => Some(*retry_at),
            _ => None,
        };
        let connected = matches!(session.state(), CallState::Connected);
        retry_resubscribes(&mut session, &known, &mut waiting);
        let request = if let Some(retry_at) = waiting_until {
            if let Some(request) = wait_back_off(&mut requests, &keys, retry_at).await {
                request
            } else {
                if let Err(error) = session.tick(keys.now()).await {
                    tracing::warn!(%error, "reconnect attempt could not start");
                }
                controls.end_share_if_not_restored(&mut session).await;
                report(&session, &controls);
                continue;
            }
        } else if connected {
            let heard = hear(&mut requests, &participants, &joined, &mut incoming, &keys).await;
            match heard {
                Heard::Request(request) => request,
                Heard::Participants(now_joined) => {
                    let now_in_call = forget_rejoined(
                        &mut session,
                        &mut known,
                        &mut waiting,
                        &joined,
                        &now_joined,
                    );
                    joined = now_joined;
                    session.set_participant_identities(participants.identities().await);
                    // Media before keys: the key sends are one homeserver request per device,
                    // and a slow one must not hold back the newcomers' tiles.
                    let before = known.clone();
                    subscribe_new(&mut session, &mut known, &mut waiting, now_in_call).await;
                    report(&session, &controls);
                    keys.participants_changed(&before, &known).await;
                    continue;
                }
                Heard::Key(Some(event)) => {
                    keys.received(&session, &event);
                    continue;
                }
                Heard::Key(None) => {
                    tracing::warn!("the call key feed ended; no more keys will arrive");
                    incoming = None;
                    continue;
                }
                Heard::Tick => {
                    tick_media(&session, &controls, &mut keys, &mut diagnostics);
                    keys.retry_unsent().await;
                    session.renew_membership(keys.now()).await;
                    let mut changed = speakers_changed(&session, &mut speaking);
                    changed |= microphones_changed(&session, &mut microphones);
                    changed |= drop_left_sfu(&mut session, &known, &mut waiting);
                    changed |= retry_waiting(&mut session, &mut waiting).await;
                    changed |= controls.end_share_if_gone(&mut session).await;
                    changed |= controls.start_stream_share_if_ready(&mut session).await;
                    changed |= controls.follow_share_audio(keys.now()).await;
                    changed |= sharers_changed(&mut session, &own, &mut sharing);
                    changed |= cameras_changed(&session, &shown_cameras);
                    if changed {
                        report(&session, &controls);
                    }
                    if reconnect_if_lost(&mut session, keys.now()).await {
                        controls.end_share_if_not_restored(&mut session).await;
                        report(&session, &controls);
                    }
                    continue;
                }
            }
        } else {
            requests.next().await
        };
        let Some(request) = request else {
            // Bevy dropped its end: the app is closing. Release the call properly.
            diagnostics.finish(&call_stats(&session, &controls));
            if let Err(error) = controls.leave(&mut session, keys.now()).await {
                tracing::warn!(%error, "leaving at shutdown failed");
            }
            report(&session, &controls);
            return;
        };
        if request == CallControlRequest::NetworkChanged {
            tracing::info!(state = session.state().name(), "the network changed");
            if let Err(error) = session.network_changed(keys.now()).await {
                tracing::warn!(%error, "reconnecting on the new network could not start");
            }
            controls.end_share_if_not_restored(&mut session).await;
            report(&session, &controls);
            continue;
        }
        let leaving = request == CallControlRequest::Leave;
        if leaving {
            diagnostics.finish(&call_stats(&session, &controls));
        }
        match controls.apply(&mut session, request, keys.now()).await {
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

/// The connected call's periodic work that needs no await: key switch, media binding and
/// the diagnostics line. Not async so the controls are never held across a suspension.
fn tick_media<M, G, S, A, C, T>(
    session: &CallSession<M, G, S>,
    controls: &CallControls<A, C>,
    keys: &mut KeyState<T>,
    diagnostics: &mut DiagnosticsReporter,
) where
    M: CallMediaBackend,
    G: SfuGrantProvider,
    S: MembershipPort,
    A: AudioDevices,
    C: CameraBackend,
    T: ToDevicePort,
{
    keys.switch_if_due(session);
    controls.sync_media(session);
    diagnostics.tick(keys.now(), || call_stats(session, controls));
}

/// What the call's diagnostics line reports: the transport's counters and the media
/// pipeline's own.
/// The other people sharing a screen now, by user id, sorted. Our own device is left out;
/// another device of ours sharing is someone to watch like anyone else.
fn others_sharing<M, G, S>(session: &CallSession<M, G, S>, own: &ParticipantId) -> Vec<String>
where
    M: CallMediaBackend,
    G: SfuGrantProvider,
    S: MembershipPort,
{
    let mut users: Vec<String> = session
        .screen_sharers()
        .into_iter()
        .filter(|sharer| sharer != own)
        .map(|sharer| sharer.user_id)
        .collect();
    users.sort();
    users.dedup();
    users
}

/// Refreshes `last` from the media, forgets watched shares that ended, and says whether who
/// is sharing differs.
fn sharers_changed<M, G, S>(
    session: &mut CallSession<M, G, S>,
    own: &ParticipantId,
    last: &mut Vec<String>,
) -> bool
where
    M: CallMediaBackend,
    G: SfuGrantProvider,
    S: MembershipPort,
{
    let forgot = session.forget_ended_shares();
    let now = others_sharing(session, own);
    if now == *last {
        return forgot;
    }
    tracing::info!(sharing = ?now, "remote screen sharers changed");
    *last = now;
    true
}

/// Whether who sends a camera differs from what the last report drew, so a camera turned off
/// or on changes the tiles.
fn cameras_changed<M, G, S>(
    session: &CallSession<M, G, S>,
    shown: &Mutex<Option<Vec<ParticipantId>>>,
) -> bool
where
    M: CallMediaBackend,
    G: SfuGrantProvider,
    S: MembershipPort,
{
    let now = camera_senders(session);
    if now == *shown.lock().unwrap_or_else(PoisonError::into_inner) {
        return false;
    }
    tracing::info!(cameras = ?now, "remote camera senders changed");
    true
}

/// Who is sending an unmuted camera, in a stable order so two readings compare equal.
fn camera_senders<M, G, S>(session: &CallSession<M, G, S>) -> Option<Vec<ParticipantId>>
where
    M: CallMediaBackend,
    G: SfuGrantProvider,
    S: MembershipPort,
{
    let mut now = session.camera_senders();
    if let Some(senders) = now.as_mut() {
        senders.sort_by(|a, b| (&a.user_id, &a.device_id).cmp(&(&b.user_id, &b.device_id)));
    }
    now
}

/// Refreshes `last` from who the media hears sending a microphone, and says whether it
/// differs: someone muted or unmuted. The SFU pushes each mute to the media as it happens;
/// this picks it up on the connected loop's next wake.
fn microphones_changed<M, G, S>(
    session: &CallSession<M, G, S>,
    last: &mut Option<Vec<ParticipantId>>,
) -> bool
where
    M: CallMediaBackend,
    G: SfuGrantProvider,
    S: MembershipPort,
{
    let mut now = session.microphone_senders();
    if let Some(senders) = now.as_mut() {
        senders.sort_by(|a, b| (&a.user_id, &a.device_id).cmp(&(&b.user_id, &b.device_id)));
    }
    if now == *last {
        return false;
    }
    tracing::debug!(
        senders = now.as_ref().map(Vec::len),
        "remote microphone senders changed"
    );
    *last = now;
    true
}

/// Refreshes `last` from the media and says whether it differs, logging each change once.
fn speakers_changed<M, G, S>(session: &CallSession<M, G, S>, last: &mut Speaking) -> bool
where
    M: CallMediaBackend,
    G: SfuGrantProvider,
    S: MembershipPort,
{
    let now = Speaking::new(session.active_speakers());
    if now == *last {
        return false;
    }
    let users: Vec<&str> = now
        .participants()
        .iter()
        .map(|speaker| speaker.user_id.as_str())
        .collect();
    tracing::debug!(count = users.len(), ?users, "active speakers changed");
    *last = now;
    true
}

fn call_stats<M, G, S, A, C>(
    session: &CallSession<M, G, S>,
    controls: &CallControls<A, C>,
) -> TransportStats
where
    M: CallMediaBackend,
    G: SfuGrantProvider,
    S: MembershipPort,
    A: AudioDevices,
    C: CameraBackend,
{
    let mut stats = session.transport_stats();
    controls.add_media_stats(&mut stats);
    stats
}

/// Joins, then starts local capture. A failed join leaves the session `Failed`; the user leaves
/// to clean up and try again.
async fn join_and_begin<M, G, S, A, C, T>(
    session: &mut CallSession<M, G, S>,
    controls: &mut CallControls<A, C>,
    keys: &KeyState<T>,
    room_id: &str,
) where
    M: CallMediaBackend,
    G: SfuGrantProvider,
    S: MembershipPort,
    A: AudioDevices,
    C: CameraBackend,
    T: ToDevicePort,
{
    // Our key goes on the media session between the SFU connect and the first publish.
    keys.seed_own(session);
    match session.join(keys.now()).await {
        Ok(joined) => {
            for (track, error) in &joined.publish_failed {
                tracing::warn!(?track, %error, "call continues without a local track");
            }
            if let Err(error) = controls.begin(session).await {
                tracing::warn!(%error, "starting local capture failed; call continues");
            }
        }
        Err(error) => tracing::warn!(%error, %room_id, "joining the call failed"),
    }
}

/// Waits for a control request or for the reconnect back-off to end. `Some(request)` is a
/// request (`None` inside: Bevy hung up); `None` is the end of the back-off.
async fn wait_back_off<T: ToDevicePort>(
    requests: &mut UnboundedReceiver<CallControlRequest>,
    keys: &KeyState<T>,
    retry_at: Duration,
) -> Option<Option<CallControlRequest>> {
    let back_off = keys.wait(retry_at.saturating_sub(keys.now()));
    match select(Box::pin(requests.next()), back_off).await {
        Either::Left((request, _)) => Some(request),
        Either::Right(((), _)) => None,
    }
}

/// Starts a reconnect when the media transport reports the SFU as gone. `true` when it did.
async fn reconnect_if_lost<M, G, S>(session: &mut CallSession<M, G, S>, now: Duration) -> bool
where
    M: CallMediaBackend,
    G: SfuGrantProvider,
    S: MembershipPort,
{
    if !session.transport_ended() {
        return false;
    }
    tracing::warn!("the media transport lost the SFU; reconnecting");
    if let Err(error) = session.signalling_lost(now).await {
        tracing::warn!(%error, "reconnecting could not start");
    }
    true
}

/// What the connected call heard first.
enum Heard {
    Request(Option<CallControlRequest>),
    Participants(Vec<Joined>),
    Key(Option<ReceivedToDevice>),
    Tick,
}

/// Waits for whatever the connected call hears first.
async fn hear<P: ParticipantsPort, T: ToDevicePort>(
    requests: &mut UnboundedReceiver<CallControlRequest>,
    participants: &P,
    known: &[Joined],
    incoming: &mut Option<UnboundedReceiver<ReceivedToDevice>>,
    keys: &KeyState<T>,
) -> Heard {
    let next = Box::pin(requests.next());
    let changed = participants.changed(known);
    let key = Box::pin(next_key(incoming));
    let wait = keys
        .timer_wait()
        .map_or(TRANSPORT_POLL, |wait| wait.min(TRANSPORT_POLL));
    let tick = keys.wait(wait);
    match select(select(next, changed), select(key, tick)).await {
        Either::Left((Either::Left((request, _)), _)) => Heard::Request(request),
        Either::Left((Either::Right((now_in_call, _)), _)) => Heard::Participants(now_in_call),
        Either::Right((Either::Left((event, _)), _)) => Heard::Key(event),
        Either::Right((Either::Right(((), _)), _)) => Heard::Tick,
    }
}

/// The next key event; waits forever once the feed has ended.
async fn next_key(
    incoming: &mut Option<UnboundedReceiver<ReceivedToDevice>>,
) -> Option<ReceivedToDevice> {
    match incoming {
        Some(feed) => feed.next().await,
        None => std::future::pending().await,
    }
}

fn joining(room_id: &str) -> CallSnapshot {
    CallSnapshot {
        call: CallStatus {
            room_id: Some(room_id.to_owned()),
            state: CallState::Joining(JoiningProgress::default()),
            participants: 0,
        },
        controls: ControlsStatus::default(),
        tiles: Vec::new(),
        members: CallMembers::default(),
        speaking: Speaking::default(),
        mic_muted: MicMuted::default(),
        remote: RemoteMedia::default(),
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

/// This device and the remote participants with a subscribed track, each once.
fn members_of<M, G, S>(session: &CallSession<M, G, S>, own: &ParticipantId) -> CallMembers
where
    M: CallMediaBackend,
    G: SfuGrantProvider,
    S: MembershipPort,
{
    if matches!(session.state(), CallState::Idle) {
        return CallMembers::default();
    }
    let mut others: Vec<ParticipantId> = Vec::new();
    for (participant, _, _) in session.subscribed() {
        if !others.contains(participant) {
            others.push(participant.clone());
        }
    }
    CallMembers {
        own: Some(own.clone()),
        others,
    }
}

/// Makes every device whose join differs from the one in `before` a stranger again: a peer
/// who reloaded or crashed and came back between two reads never showed as gone, but holds
/// none of our keys and may be on the SFU under a new identity. Their tracks are dropped and
/// they leave `known`, so the caller sends them our key and subscribes to them as to any
/// joiner. Returns who is in the call now.
fn forget_rejoined<M, G, S>(
    session: &mut CallSession<M, G, S>,
    known: &mut Vec<ParticipantId>,
    waiting: &mut Vec<(ParticipantId, TrackKind)>,
    before: &[Joined],
    now: &[Joined],
) -> Vec<ParticipantId>
where
    M: CallMediaBackend,
    G: SfuGrantProvider,
    S: MembershipPort,
{
    for member in now {
        let rejoined = before
            .iter()
            .any(|old| old.participant == member.participant && old.epoch != member.epoch);
        if !rejoined {
            continue;
        }
        tracing::info!(participant = ?member.participant, "participant joined the call anew");
        session.forget(&member.participant);
        known.retain(|participant| *participant != member.participant);
        waiting.retain(|(participant, _)| *participant != member.participant);
    }
    now.iter()
        .map(|member| member.participant.clone())
        .collect()
}

/// Subscribes to every participant in `now_in_call` not yet in `known`. A Matrix membership
/// often lands before that device has joined the SFU; those tracks go to `waiting` and
/// [`retry_waiting`] tries them again. Any other failure is logged and not retried, so it
/// cannot loop. A participant missing from `now_in_call` has left: their tracks are dropped, so
/// their tiles go.
async fn subscribe_new<M, G, S>(
    session: &mut CallSession<M, G, S>,
    known: &mut Vec<ParticipantId>,
    waiting: &mut Vec<(ParticipantId, TrackKind)>,
    now_in_call: Vec<ParticipantId>,
) where
    M: CallMediaBackend,
    G: SfuGrantProvider,
    S: MembershipPort,
{
    waiting.retain(|(participant, _)| now_in_call.contains(participant));
    for participant in known.iter().filter(|p| !now_in_call.contains(p)) {
        session.forget(participant);
    }
    for participant in &now_in_call {
        if known.contains(participant) {
            continue;
        }
        for track in SUBSCRIBED_TRACKS {
            subscribe_or_wait(session, waiting, participant.clone(), track).await;
        }
    }
    *known = now_in_call;
}

/// Drops the tracks of every subscribed participant the SFU reports gone, while their Matrix
/// membership may linger until it expires. Those still in `known` go back to `waiting`, so
/// they get their tiles again if they return. Returns whether anything was dropped.
fn drop_left_sfu<M, G, S>(
    session: &mut CallSession<M, G, S>,
    known: &[ParticipantId],
    waiting: &mut Vec<(ParticipantId, TrackKind)>,
) -> bool
where
    M: CallMediaBackend,
    G: SfuGrantProvider,
    S: MembershipPort,
{
    let gone = session.left_sfu();
    for participant in &gone {
        tracing::info!(
            ?participant,
            "participant left the SFU; dropping their tiles"
        );
        session.forget(participant);
        if !known.contains(participant) {
            continue;
        }
        for track in SUBSCRIBED_TRACKS {
            let entry = (participant.clone(), track);
            if !waiting.contains(&entry) {
                waiting.push(entry);
            }
        }
    }
    !gone.is_empty()
}

/// Puts the tracks a reconnect could not subscribe to again into `waiting`, for those still in
/// `known`. Without it a peer who is not back on the SFU when Photon is stays heard but has no
/// tile: `subscribe_new` skips them as known, and [`drop_left_sfu`] only sees what is
/// subscribed.
fn retry_resubscribes<M, G, S>(
    session: &mut CallSession<M, G, S>,
    known: &[ParticipantId],
    waiting: &mut Vec<(ParticipantId, TrackKind)>,
) where
    M: CallMediaBackend,
    G: SfuGrantProvider,
    S: MembershipPort,
{
    for entry in session.take_resubscribe_failed() {
        if known.contains(&entry.0) && !waiting.contains(&entry) {
            waiting.push(entry);
        }
    }
}

/// Tries every track in `waiting` again. Returns whether any subscription went through, so
/// the caller knows a new tile may be up.
async fn retry_waiting<M, G, S>(
    session: &mut CallSession<M, G, S>,
    waiting: &mut Vec<(ParticipantId, TrackKind)>,
) -> bool
where
    M: CallMediaBackend,
    G: SfuGrantProvider,
    S: MembershipPort,
{
    let before = waiting.len();
    for (participant, track) in std::mem::take(waiting) {
        subscribe_or_wait(session, waiting, participant, track).await;
    }
    waiting.len() < before
}

/// Subscribes to one track. A participant not on the SFU yet goes to `waiting`; any other
/// failure is logged once and dropped.
async fn subscribe_or_wait<M, G, S>(
    session: &mut CallSession<M, G, S>,
    waiting: &mut Vec<(ParticipantId, TrackKind)>,
    participant: ParticipantId,
    track: TrackKind,
) where
    M: CallMediaBackend,
    G: SfuGrantProvider,
    S: MembershipPort,
{
    match session.subscribe(participant.clone(), track).await {
        Ok(_) => {
            tracing::debug!(?participant, ?track, "subscribed to a remote track");
        }
        Err(CallSessionError::Subscribe {
            source: SessionError::ParticipantNotFound { .. },
            ..
        }) => {
            tracing::debug!(
                ?participant,
                ?track,
                "participant not on the SFU yet; will retry"
            );
            waiting.push((participant, track));
        }
        Err(error) => {
            tracing::warn!(?participant, ?track, %error, "subscribing to a remote track failed");
        }
    }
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
        tiles: Vec::new(),
        members: CallMembers::default(),
        speaking: Speaking::default(),
        mic_muted: MicMuted::default(),
        remote: RemoteMedia::default(),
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
        tiles: Vec::new(),
        members: CallMembers::default(),
        speaking: Speaking::default(),
        mic_muted: MicMuted::default(),
        remote: RemoteMedia::default(),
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
        app.init_resource::<TileRoster>()
            .init_resource::<CallMembers>()
            .init_resource::<Speaking>()
            .init_resource::<MicMuted>()
            .init_resource::<RemoteMedia>()
            .insert_resource(CallOwner::new(Arc::clone(&self.builder)))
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

#[allow(clippy::needless_pass_by_value, clippy::too_many_arguments)]
fn publish_status(
    owner: Res<CallOwner>,
    mut call: ResMut<CallStatus>,
    mut controls: ResMut<ControlsStatus>,
    mut roster: ResMut<TileRoster>,
    mut members: ResMut<CallMembers>,
    mut speaking: ResMut<Speaking>,
    mut mic_muted: ResMut<MicMuted>,
    mut remote: ResMut<RemoteMedia>,
    mut seen: Local<u64>,
) {
    let (revision, snapshot) = owner.status.read();
    if revision == *seen {
        return;
    }
    *seen = revision;
    *call = snapshot.call;
    *controls = snapshot.controls;
    if *members != snapshot.members {
        *members = snapshot.members;
    }
    if *speaking != snapshot.speaking {
        *speaking = snapshot.speaking;
    }
    mic_muted.set_if_neq(snapshot.mic_muted);
    if *remote != snapshot.remote {
        *remote = snapshot.remote;
    }
    // `set` marks the roster changed, so it runs only when the tracks differ.
    if !roster.matches(&snapshot.tiles) {
        roster.set(snapshot.tiles);
    }
}

/// The call builder over the platform fakes, for headless tests and a build with no network.
#[cfg(feature = "fake")]
pub mod fake {
    use elementium_matrixrtc::membership_send::SendError;
    use elementium_matrixrtc::sfu_grant::{
        GrantRequest, Jwt, SfuGrant as GrantReply, SfuGrantError,
    };
    use elementium_platform::capture::{AudioFrameSink, VideoFrameSink};
    use std::sync::{Arc, Mutex, PoisonError};

    use elementium_matrixrtc::keys::{CallKeyRing, KeySource, OsKeySource};
    use elementium_matrixrtc::to_device::{ToDeviceError, ToDeviceMessage, ToDevicePort};
    use elementium_platform::call_media::{
        CallMediaBackend, CallMediaCaps, CallState, ConnectError, FrameKey, FrameSlot,
        MediaSession, SessionError, SfuGrant, TrackId, TransportStats,
    };
    use elementium_platform::fake::{FakeAudioDevices, FakeCallMedia, FakeCamera, PlaybackChange};
    use futures_channel::mpsc::{UnboundedSender, unbounded};

    use super::{
        BoxFuture, CallBuilder, CallControlRequest, CallControls, CallParts, CallSession,
        JoinEpoch, Joined, KeyExchange, MembershipPort, ParticipantId, ParticipantsPort,
        ReceivedToDevice, SfuGrantProvider, SharedStatus, TrackKind, UnboundedReceiver, run_call,
    };
    use crate::call::keys::KeyClock;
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

    /// How long a fake call's membership stays live, as the real builders send it.
    const FAKE_MEMBERSHIP_LIFETIME_MS: u64 = 14_400_000;

    /// [`MembershipPort`] that counts the renewals it is asked for.
    struct FakeMembership(Arc<Mutex<HarnessState>>);

    impl MembershipPort for FakeMembership {
        async fn send_join(&self) -> Result<(), SendError> {
            Ok(())
        }

        async fn send_leave(&self) -> Result<(), SendError> {
            Ok(())
        }

        fn lifetime(&self) -> Option<std::time::Duration> {
            Some(std::time::Duration::from_millis(
                FAKE_MEMBERSHIP_LIFETIME_MS,
            ))
        }

        async fn send_renewal(&self) -> Result<(), SendError> {
            let renewals = &mut lock(&self.0).renewals;
            *renewals = renewals.saturating_add(1);
            Ok(())
        }
    }

    /// A frame key the media session was given. The bytes are here so a test can compare keys;
    /// this type has no `Debug` that shows them.
    #[derive(Clone, PartialEq, Eq)]
    pub struct InstalledKey {
        pub participant: ParticipantId,
        pub index: u8,
        pub bytes: Vec<u8>,
    }

    impl std::fmt::Debug for InstalledKey {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("InstalledKey")
                .field("participant", &self.participant)
                .field("index", &self.index)
                .field("bytes", &format_args!("<{} bytes>", self.bytes.len()))
                .finish()
        }
    }

    #[derive(Default)]
    struct HarnessState {
        /// How many times the membership was renewed.
        renewals: u32,
        /// How far a test moved the call's clock past real time, in milliseconds.
        clock_skip_ms: u64,
        peers: Vec<ParticipantId>,
        /// How many times each peer has joined anew since it was first listed.
        rejoins: Vec<(ParticipantId, u64)>,
        sent: Vec<ToDeviceMessage>,
        installed: Vec<InstalledKey>,
        /// Every track kind a media session was asked to publish, across reconnects.
        published: Vec<TrackKind>,
        /// How many media sessions were connected, the first join included.
        connects: u32,
        /// Bumped by [`FakeCallHarness::drop_transport`]; sessions from an older epoch report
        /// their connection as ended.
        epoch: u64,
        /// The next this-many connects are refused.
        refuse_connects: u32,
        /// The next this-many to-device sends fail.
        refuse_sends: u32,
        /// To-device sends never return.
        hang_sends: bool,
        /// Who the next media session's SFU does not have yet, set as it connects.
        off_sfu_after_connect: Option<Vec<ParticipantId>>,
        /// Who the media sessions report as speaking.
        speakers: Vec<ParticipantId>,
        /// Who the media sessions report as sharing a screen.
        sharers: Vec<ParticipantId>,
        /// Every volume and share-audio change a media session was asked for, in order.
        playback: Vec<PlaybackChange>,
        /// Every remote track a media session was asked to subscribe to, in order.
        subscribed: Vec<(ParticipantId, TrackKind)>,
        /// Participants the SFU does not have yet: subscribing to them is refused.
        off_sfu: Vec<ParticipantId>,
        /// Participants whose camera is turned off: the media leaves them out of the camera
        /// senders.
        cameras_off: Vec<ParticipantId>,
        /// Participants whose microphone is off: the media leaves them out of the microphone
        /// senders.
        microphones_off: Vec<ParticipantId>,
        feed: Option<UnboundedSender<ReceivedToDevice>>,
    }

    fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
        mutex.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// [`ParticipantsPort`] over the harness's participants, which a test can change.
    struct HarnessPeers(Arc<Mutex<HarnessState>>);

    impl ParticipantsPort for HarnessPeers {
        fn changed<'a>(&'a self, known: &'a [Joined]) -> BoxFuture<'a, Vec<Joined>> {
            Box::pin(async move {
                loop {
                    let now = joined_now(&lock(&self.0));
                    if now != known {
                        return now;
                    }
                    fake_clock().sleep(FAKE_POLL_MS).await;
                }
            })
        }
    }

    /// The harness's participants, each with the join it is on.
    fn joined_now(state: &HarnessState) -> Vec<Joined> {
        state
            .peers
            .iter()
            .map(|peer| Joined {
                participant: peer.clone(),
                epoch: JoinEpoch {
                    created_ts_ms: state
                        .rejoins
                        .iter()
                        .find(|(who, _)| who == peer)
                        .map_or(0, |(_, count)| *count),
                    member_id: None,
                },
                identities: Vec::new(),
            })
            .collect()
    }

    /// [`ToDevicePort`] that records what the exchange sends.
    struct HarnessToDevice(Arc<Mutex<HarnessState>>);

    impl ToDevicePort for HarnessToDevice {
        async fn send(&self, message: ToDeviceMessage) -> Result<(), ToDeviceError> {
            if lock(&self.0).hang_sends {
                return std::future::pending().await;
            }
            let mut state = lock(&self.0);
            if let Some(left) = state.refuse_sends.checked_sub(1) {
                state.refuse_sends = left;
                drop(state);
                return Err(ToDeviceError {
                    reason: "refused by the test".to_owned(),
                });
            }
            state.sent.push(message);
            drop(state);
            Ok(())
        }
    }

    /// [`FakeCallMedia`] that also remembers the bytes of every frame key it is given.
    struct RecordingMedia {
        inner: FakeCallMedia,
        state: Arc<Mutex<HarnessState>>,
    }

    impl CallMediaBackend for RecordingMedia {
        fn capabilities(&self) -> CallMediaCaps {
            self.inner.capabilities()
        }

        fn connect(
            &self,
            sfu: SfuGrant,
        ) -> BoxFuture<'_, Result<Box<dyn MediaSession>, ConnectError>> {
            let connecting = self.inner.connect(sfu);
            let state = Arc::clone(&self.state);
            Box::pin(async move {
                let epoch = {
                    let mut held = lock(&state);
                    if held.refuse_connects > 0 {
                        held.refuse_connects = held.refuse_connects.saturating_sub(1);
                        return Err(ConnectError::TimedOut {
                            url: "wss://sfu.example.test".to_owned(),
                        });
                    }
                    held.connects = held.connects.saturating_add(1);
                    if let Some(off_sfu) = held.off_sfu_after_connect.take() {
                        held.off_sfu = off_sfu;
                    }
                    held.epoch
                };
                let inner = connecting.await?;
                let session: Box<dyn MediaSession> = Box::new(RecordingSession {
                    inner,
                    state,
                    epoch,
                });
                Ok(session)
            })
        }
    }

    struct RecordingSession {
        inner: Box<dyn MediaSession>,
        state: Arc<Mutex<HarnessState>>,
        epoch: u64,
    }

    impl MediaSession for RecordingSession {
        fn publish(&self, track: TrackKind) -> BoxFuture<'_, Result<TrackId, SessionError>> {
            lock(&self.state).published.push(track);
            self.inner.publish(track)
        }

        fn unpublish(&self, track_id: TrackId) -> BoxFuture<'_, Result<(), SessionError>> {
            self.inner.unpublish(track_id)
        }

        fn subscribe(
            &self,
            participant: ParticipantId,
            track: TrackKind,
        ) -> BoxFuture<'_, Result<TrackId, SessionError>> {
            let mut state = lock(&self.state);
            state.subscribed.push((participant.clone(), track));
            if state.off_sfu.contains(&participant) {
                return Box::pin(std::future::ready(Err(SessionError::ParticipantNotFound {
                    participant,
                })));
            }
            drop(state);
            self.inner.subscribe(participant, track)
        }

        fn set_frame_key(
            &self,
            participant: ParticipantId,
            index: u8,
            key: FrameKey,
        ) -> Result<(), SessionError> {
            let bytes = key.expose().to_vec();
            self.inner.set_frame_key(participant.clone(), index, key)?;
            lock(&self.state).installed.push(InstalledKey {
                participant,
                index,
                bytes,
            });
            Ok(())
        }

        fn stats(&self) -> TransportStats {
            let mut stats = self.inner.stats();
            if lock(&self.state).epoch != self.epoch {
                stats.call.state = CallState::Ended;
            }
            stats
        }

        fn frame_slot(&self, track_id: &TrackId) -> Option<FrameSlot> {
            self.inner.frame_slot(track_id)
        }

        fn active_speakers(&self) -> Vec<ParticipantId> {
            lock(&self.state).speakers.clone()
        }

        fn screen_sharers(&self) -> Vec<ParticipantId> {
            lock(&self.state).sharers.clone()
        }

        fn on_sfu(&self, participant: &ParticipantId) -> Option<bool> {
            Some(!lock(&self.state).off_sfu.contains(participant))
        }

        fn camera_senders(&self) -> Option<Vec<ParticipantId>> {
            let state = lock(&self.state);
            Some(
                state
                    .peers
                    .iter()
                    .filter(|peer| !state.cameras_off.contains(peer))
                    .cloned()
                    .collect(),
            )
        }

        fn microphone_senders(&self) -> Option<Vec<ParticipantId>> {
            let state = lock(&self.state);
            Some(
                state
                    .peers
                    .iter()
                    .filter(|peer| !state.microphones_off.contains(peer))
                    .cloned()
                    .collect(),
            )
        }

        fn set_volume(&self, user_id: &str, gain: f32) {
            lock(&self.state).playback.push(PlaybackChange::Volume {
                user_id: user_id.to_owned(),
                gain,
            });
            self.inner.set_volume(user_id, gain);
        }

        fn set_share_audio_heard(&self, user_id: &str, heard: bool) {
            lock(&self.state)
                .playback
                .push(PlaybackChange::ShareAudioHeard {
                    user_id: user_id.to_owned(),
                    heard,
                });
            self.inner.set_share_audio_heard(user_id, heard);
        }

        fn set_share_volume(&self, user_id: &str, gain: f32) {
            lock(&self.state)
                .playback
                .push(PlaybackChange::ShareVolume {
                    user_id: user_id.to_owned(),
                    gain,
                });
            self.inner.set_share_volume(user_id, gain);
        }
    }

    const FAKE_POLL_MS: u64 = 5;

    /// Time for a fake call: the target's own timer, so the browser build runs it too.
    fn fake_clock() -> Arc<dyn KeyClock> {
        crate::platform::call_clock()
    }

    /// The call's clock: [`fake_clock`] moved on by what a test skipped with
    /// [`FakeCallHarness::advance_clock`]. A sleep still takes real time.
    struct HarnessClock {
        inner: Arc<dyn KeyClock>,
        state: Arc<Mutex<HarnessState>>,
    }

    impl KeyClock for HarnessClock {
        fn now_ms(&self) -> u64 {
            let skipped = lock(&self.state).clock_skip_ms;
            self.inner.now_ms().saturating_add(skipped)
        }

        fn sleep(&self, ms: u64) -> BoxFuture<'static, ()> {
            self.inner.sleep(ms)
        }
    }

    const OWN_USER: &str = "@me:example.test";
    const OWN_DEVICE: &str = "FAKEDEVICE";

    /// Delay before a rotated key is used in a fake call.
    ///
    /// Decided overnight, review: short, so a test sees a rotation switch in milliseconds; the
    /// real builder uses the contract's delay.
    /// Decided overnight, review: millisecond back-off so a test sees a reconnect and a
    /// give-up in well under a second; the real builder keeps the policy default.
    const FAKE_RECONNECT: ReconnectPolicy = ReconnectPolicy {
        base_delay: std::time::Duration::from_millis(10),
        max_delay: std::time::Duration::from_millis(40),
        max_attempts: 3,
    };

    const FAKE_SWITCH_DELAY_MS: u64 = 100;

    /// A fake call a test can watch and steer.
    ///
    /// It shows who is in the call, what key traffic it sent and which frame keys its media
    /// session holds, and it can deliver keys from peers. Cloning shares the state; use the same
    /// harness for the builder and the test.
    #[derive(Clone, Default)]
    pub struct FakeCallHarness {
        state: Arc<Mutex<HarnessState>>,
    }

    impl std::fmt::Debug for FakeCallHarness {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("FakeCallHarness").finish_non_exhaustive()
        }
    }

    impl FakeCallHarness {
        /// A harness whose call starts with `participants` already in it.
        #[must_use]
        pub fn new(participants: Vec<ParticipantId>) -> Self {
            let harness = Self::default();
            lock(&harness.state).peers = participants;
            harness
        }

        /// The local fake device, whose own frame key shows up in [`Self::frame_keys`].
        #[must_use]
        pub fn own(&self) -> ParticipantId {
            ParticipantId {
                user_id: OWN_USER.to_owned(),
                device_id: OWN_DEVICE.to_owned(),
            }
        }

        /// Replaces who else is in the call.
        pub fn set_participants(&self, participants: Vec<ParticipantId>) {
            lock(&self.state).peers = participants;
        }

        /// Makes `participant` leave and join again between two reads of the membership, as a
        /// peer who reloads does: still listed, under a new join.
        pub fn rejoin(&self, participant: &ParticipantId) {
            let mut state = lock(&self.state);
            if let Some((_, count)) = state.rejoins.iter_mut().find(|(who, _)| who == participant) {
                *count = count.wrapping_add(1);
            } else {
                state.rejoins.push((participant.clone(), 1));
            }
        }

        /// Replaces who is in the call but not on the SFU yet, as when a Matrix membership
        /// arrives before that device's SFU join.
        pub fn set_off_sfu(&self, participants: Vec<ParticipantId>) {
            lock(&self.state).off_sfu = participants;
        }

        /// Replaces whose camera is turned off, as when they mute or unpublish it.
        pub fn set_cameras_off(&self, participants: Vec<ParticipantId>) {
            lock(&self.state).cameras_off = participants;
        }

        /// Replaces whose microphone is off, as when they mute it or never publish one.
        pub fn set_microphones_off(&self, participants: Vec<ParticipantId>) {
            lock(&self.state).microphones_off = participants;
        }

        /// Replaces who the call's media reports as speaking.
        pub fn set_speakers(&self, speakers: Vec<ParticipantId>) {
            lock(&self.state).speakers = speakers;
        }

        /// Replaces who the call's media reports as sharing a screen.
        pub fn set_sharers(&self, sharers: Vec<ParticipantId>) {
            lock(&self.state).sharers = sharers;
        }

        /// Every volume and share-audio change the call's media was asked for, in order.
        #[must_use]
        pub fn playback_changes(&self) -> Vec<PlaybackChange> {
            lock(&self.state).playback.clone()
        }

        /// Every remote track the call's media was asked to subscribe to, in order.
        #[must_use]
        pub fn subscribed(&self) -> Vec<(ParticipantId, TrackKind)> {
            lock(&self.state).subscribed.clone()
        }

        /// Every key message the call sent, in order.
        #[must_use]
        pub fn sent(&self) -> Vec<ToDeviceMessage> {
            lock(&self.state).sent.clone()
        }

        /// Every frame key the media session was given, in order.
        #[must_use]
        pub fn frame_keys(&self) -> Vec<InstalledKey> {
            lock(&self.state).installed.clone()
        }

        /// Every track kind a media session was asked to publish, in order, across reconnects.
        #[must_use]
        pub fn published(&self) -> Vec<TrackKind> {
            lock(&self.state).published.clone()
        }

        /// How many times the call renewed its membership.
        #[must_use]
        pub fn renewals(&self) -> u32 {
            lock(&self.state).renewals
        }

        /// Moves the call's clock on by `skip` at once, as hours of a call would.
        pub fn advance_clock(&self, skip: std::time::Duration) {
            let skip_ms = u64::try_from(skip.as_millis()).unwrap_or(u64::MAX);
            let mut state = lock(&self.state);
            state.clock_skip_ms = state.clock_skip_ms.saturating_add(skip_ms);
        }

        /// How many media sessions the call connected, the first join included.
        #[must_use]
        pub fn connects(&self) -> u32 {
            lock(&self.state).connects
        }

        /// Makes the current media session report its SFU connection as ended, as a dropped
        /// transport does.
        pub fn drop_transport(&self) {
            let mut state = lock(&self.state);
            state.epoch = state.epoch.wrapping_add(1);
        }

        /// Refuses the next `count` connects, to fail reconnect attempts.
        pub fn refuse_connects(&self, count: u32) {
            lock(&self.state).refuse_connects = count;
        }

        /// Makes the next `count` to-device sends fail, as a device the SDK has not learned
        /// yet or a transport error does. A failed send is not in [`Self::sent`].
        pub fn refuse_sends(&self, count: u32) {
            lock(&self.state).refuse_sends = count;
        }

        /// Makes every to-device send from now on never return, as a homeserver that accepts
        /// the request and does not answer does.
        pub fn hang_sends(&self) {
            lock(&self.state).hang_sends = true;
        }

        /// Drops the transport, as [`Self::drop_transport`], and makes the SFU the call
        /// reconnects to lack `participants` until [`Self::set_off_sfu`] says otherwise: an SFU
        /// that restarted, which Photon reaches before those peers do.
        pub fn restart_sfu_without(&self, participants: Vec<ParticipantId>) {
            let mut state = lock(&self.state);
            state.off_sfu_after_connect = Some(participants);
            state.epoch = state.epoch.wrapping_add(1);
        }

        /// Hands the running call a key event as if a peer had sent it. `false` when no call is
        /// running.
        #[must_use]
        pub fn deliver(&self, event: ReceivedToDevice) -> bool {
            lock(&self.state)
                .feed
                .as_ref()
                .is_some_and(|feed| feed.unbounded_send(event).is_ok())
        }
    }

    impl CallBuilder for FakeCallHarness {
        fn run(
            &self,
            room_id: String,
            requests: UnboundedReceiver<CallControlRequest>,
            status: SharedStatus,
        ) -> BoxFuture<'static, ()> {
            let audio_sink: AudioFrameSink = std::sync::Arc::new(|_frame| {});
            let video_sink: VideoFrameSink = std::sync::Arc::new(|_frame| {});
            let (feed, incoming) = unbounded();
            lock(&self.state).feed = Some(feed);
            let own = self.own();
            let source: Box<dyn KeySource> = Box::new(OsKeySource);
            let ring = CallKeyRing::new(
                &room_id,
                &own.user_id,
                &own.device_id,
                source,
                FAKE_SWITCH_DELAY_MS,
            );
            let parts = CallParts {
                session: CallSession::new(
                    RecordingMedia {
                        inner: FakeCallMedia::default(),
                        state: Arc::clone(&self.state),
                    },
                    FakeGrants,
                    FakeMembership(Arc::clone(&self.state)),
                    CallSessionConfig {
                        grant_request: GrantRequest {
                            room_id: room_id.clone(),
                            device_id: OWN_DEVICE.to_owned(),
                        },
                        publish: vec![TrackKind::Camera, TrackKind::Microphone],
                        reconnect: FAKE_RECONNECT,
                    },
                ),
                controls: CallControls::new(
                    FakeAudioDevices::default(),
                    FakeCamera::default(),
                    audio_sink,
                    video_sink,
                ),
                participants: HarnessPeers(Arc::clone(&self.state)),
                keys: KeyExchange {
                    port: HarnessToDevice(Arc::clone(&self.state)),
                    incoming,
                    ring,
                    own,
                    clock: Arc::new(HarnessClock {
                        inner: fake_clock(),
                        state: Arc::clone(&self.state),
                    }),
                    hold: None,
                },
            };
            Box::pin(run_call(parts, room_id, requests, status))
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
            FakeCallHarness::new(vec![ParticipantId {
                user_id: "@peer:example.test".to_owned(),
                device_id: "PEERDEVICE".to_owned(),
            }])
            .run(room_id, requests, status)
        }
    }
}
