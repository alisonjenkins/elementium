//! Runs the call state machine against the real ports (T107).
//!
//! [`CallSession`] owns a [`CallMachine`] and carries out each [`CallAction`] it returns:
//! membership through [`MembershipPort`], the SFU grant through [`SfuGrantProvider`], the media
//! connection through [`CallMediaBackend`]. Every outcome goes back to the machine as an event.
//! A plain async driver: no Bevy, and time is passed in by the caller.

use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use elementium_matrixrtc::http::HttpPort;
use elementium_matrixrtc::membership_send::{self, JoinParams, SendError};
use elementium_matrixrtc::sfu_grant::{GrantRequest, SfuGrantProvider};
use elementium_platform::call_media::{
    CallMediaBackend, CallState as MediaCallState, FrameKey, FrameSlot, MediaSession, MediaWriter,
    ParticipantId, PublishSpec, SessionError, SfuGrant, TrackId, TrackKind, TransportStats,
};
use elementium_platform::{MaybeSend, MaybeSync};
use elementium_types::CorrelationId;
use thiserror::Error;
use tracing::Instrument as _;

use super::remote::{RemotePlayback, gain_of};
use super::state::{
    CallAction, CallError, CallEvent, CallMachine, CallState, InvalidTransition, JoinStep,
    LeaveStep, ReconnectPolicy,
};

/// Sends and removes our call membership event.
pub trait MembershipPort: MaybeSync {
    /// # Errors
    /// [`SendError`] when the join event did not reach the room.
    fn send_join(&self) -> impl Future<Output = Result<(), SendError>> + MaybeSend;

    /// # Errors
    /// [`SendError`] when the leave event did not reach the room.
    fn send_leave(&self) -> impl Future<Output = Result<(), SendError>> + MaybeSend;

    /// How long a sent join stays live before the others count this device gone. `None` for
    /// a membership that does not lapse: nothing renews it.
    fn lifetime(&self) -> Option<Duration> {
        None
    }

    /// Sends the join again as the same join, live for one more [`Self::lifetime`]. Only
    /// called after a join was sent and while it is live.
    ///
    /// # Errors
    /// [`SendError`] when the renewal did not reach the room.
    fn send_renewal(&self) -> impl Future<Output = Result<(), SendError>> + MaybeSend {
        std::future::ready(Ok(()))
    }
}

/// How long before our membership lapses the call renews it.
///
/// Decided: ten minutes, as a margin for a slow homeserver, a failed attempt and clock skew
/// between the others and the homeserver that stamped our join.
const RENEW_AHEAD: Duration = Duration::from_mins(10);

/// How long the call waits to renew again after a renewal failed.
const RENEW_RETRY: Duration = Duration::from_secs(30);

/// Our join as last sent, which a renewal builds on. Clones share it.
#[derive(Debug, Clone, Default)]
pub struct SentJoin(Arc<Mutex<Option<SentRecord>>>);

#[derive(Debug, Clone)]
struct SentRecord {
    event_id: String,
    /// When the join was made, as the others count it. Read once, at the first renewal.
    created_ts_ms: Option<u64>,
    /// The `expires` last sent, counted from `created_ts_ms`.
    expires_ms: u64,
}

impl SentJoin {
    fn get(&self) -> Option<SentRecord> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn set(&self, record: SentRecord) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(record);
    }
}

/// [`MembershipPort`] over the homeserver HTTP port, using `elementium-matrixrtc`'s senders.
#[derive(Debug, Clone)]
pub struct HttpMembership<P> {
    pub port: P,
    pub homeserver: String,
    pub room_id: String,
    pub user_id: String,
    pub device_id: String,
    pub livekit_service_url: String,
    pub livekit_alias: String,
    pub intent: String,
    pub expires_ms: u64,
    /// The join this sent last; start with the default.
    pub sent: SentJoin,
}

impl<P> HttpMembership<P> {
    fn params(&self, expires_ms: u64) -> JoinParams<'_> {
        JoinParams {
            user_id: &self.user_id,
            device_id: &self.device_id,
            livekit_service_url: &self.livekit_service_url,
            livekit_alias: &self.livekit_alias,
            intent: &self.intent,
            expires_ms,
        }
    }
}

impl<P: HttpPort> MembershipPort for HttpMembership<P> {
    async fn send_join(&self) -> Result<(), SendError> {
        if let Err(error) = membership_send::leave_leftover(
            &self.port,
            &self.homeserver,
            &self.room_id,
            &self.user_id,
            &self.device_id,
        )
        .await
        {
            // Joining still works; only peers' keys may not come until we rejoin.
            tracing::warn!(%error, "could not clear a membership an earlier run left live");
        }
        let params = self.params(self.expires_ms);
        let event_id =
            membership_send::send_join(&self.port, &self.homeserver, &self.room_id, &params)
                .await?;
        self.sent.set(SentRecord {
            event_id,
            created_ts_ms: None,
            expires_ms: self.expires_ms,
        });
        Ok(())
    }

    fn lifetime(&self) -> Option<Duration> {
        Some(Duration::from_millis(self.expires_ms))
    }

    /// Sends the join again with its `created_ts` and `expires` one lifetime later.
    ///
    /// `created_ts` is the time the homeserver stamped on the join, read once. The same content
    /// again would be deduplicated by the homeserver, and a new `created_ts` would read as a
    /// new join.
    async fn send_renewal(&self) -> Result<(), SendError> {
        let Some(sent) = self.sent.get() else {
            tracing::warn!("no join was sent; nothing to renew");
            return Ok(());
        };
        let created_ts_ms = match sent.created_ts_ms {
            Some(created_ts_ms) => created_ts_ms,
            None => {
                membership_send::join_created_ts(
                    &self.port,
                    &self.homeserver,
                    &self.room_id,
                    &sent.event_id,
                )
                .await?
            }
        };
        let expires_ms = sent.expires_ms.saturating_add(self.expires_ms);
        let event_id = membership_send::send_renewal(
            &self.port,
            &self.homeserver,
            &self.room_id,
            &self.params(expires_ms),
            created_ts_ms,
        )
        .await?;
        self.sent.set(SentRecord {
            event_id,
            created_ts_ms: Some(created_ts_ms),
            expires_ms,
        });
        Ok(())
    }

    async fn send_leave(&self) -> Result<(), SendError> {
        membership_send::send_leave(
            &self.port,
            &self.homeserver,
            &self.room_id,
            &self.user_id,
            &self.device_id,
        )
        .await
        .map(|_event_id| ())
    }
}

/// What a session needs to know about the call it joins.
#[derive(Debug, Clone)]
pub struct CallSessionConfig {
    pub grant_request: GrantRequest,
    /// Local tracks to publish once the SFU is connected.
    pub publish: Vec<TrackKind>,
    pub reconnect: ReconnectPolicy,
}

/// Why a [`CallSession`] operation failed. One variant per failure site.
#[derive(Debug, Error)]
pub enum CallSessionError {
    #[error("joining failed")]
    JoinFailed(#[source] CallError),
    #[error("cannot {operation} in this call state")]
    InvalidState {
        operation: &'static str,
        #[source]
        source: InvalidTransition,
    },
    #[error("cannot subscribe to {track:?} from {participant:?}: not connected to the SFU")]
    NotConnected {
        participant: ParticipantId,
        track: TrackKind,
    },
    #[error("subscribing to {track:?} from {participant:?} failed")]
    Subscribe {
        participant: ParticipantId,
        track: TrackKind,
        #[source]
        source: SessionError,
    },
    #[error("cannot {operation} {track:?}: not connected to the SFU")]
    NoMedia {
        operation: &'static str,
        track: TrackKind,
    },
    #[error("publishing {track:?} failed")]
    Publish {
        track: TrackKind,
        #[source]
        source: SessionError,
    },
    #[error("unpublishing {track:?} failed")]
    Unpublish {
        track: TrackKind,
        #[source]
        source: SessionError,
    },
    #[error(
        "cannot set the frame key of {participant:?} at index {index}: not connected to the SFU"
    )]
    KeyNotConnected {
        participant: ParticipantId,
        index: u8,
    },
    #[error("the transport refused the frame key of {participant:?} at index {index}")]
    FrameKey {
        participant: ParticipantId,
        index: u8,
        #[source]
        source: SessionError,
    },
}

/// Outcome of a join that reached `Connected`.
#[derive(Debug, Default)]
pub struct JoinReport {
    pub published: Vec<(TrackKind, TrackId)>,
    /// Tracks the transport refused. The call stays up without them.
    pub publish_failed: Vec<(TrackKind, SessionError)>,
}

/// A leave cleanup that failed. The call still ended.
#[derive(Debug, PartialEq, Eq)]
pub struct LeaveFailure {
    pub step: LeaveStep,
    pub reason: String,
}

/// Outcome of a leave. The session is `Idle` again whatever `failures` holds.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct LeaveReport {
    pub failures: Vec<LeaveFailure>,
}

/// A frame key the session installs on every media session it connects.
struct StoredKey {
    participant: ParticipantId,
    index: u8,
    key: FrameKey,
}

pub struct CallSession<M, G, S> {
    call_id: CorrelationId,
    machine: CallMachine,
    backend: M,
    grants: G,
    membership: S,
    config: CallSessionConfig,
    grant: Option<SfuGrant>,
    media: Option<Box<dyn MediaSession>>,
    published: Vec<(TrackKind, TrackId)>,
    /// The codec and size a caller dictated per kind, kept so a reconnect publishes the
    /// track as it was: frames that arrive encoded (OBS) exist in one codec only.
    publish_specs: Vec<(TrackKind, PublishSpec)>,
    publish_failed: Vec<(TrackKind, SessionError)>,
    subscribed: Vec<(ParticipantId, TrackKind, TrackId)>,
    /// What a reconnect still has to put back. Filled from the live lists when an attempt
    /// starts and kept across failed attempts, so a retry restores the same tracks; emptied
    /// by the attempt that succeeds.
    to_republish: Vec<TrackKind>,
    to_resubscribe: Vec<(ParticipantId, TrackKind)>,
    /// Tracks the last successful reconnect could not publish again, until taken.
    republish_failed: Vec<TrackKind>,
    /// Remote tracks the last successful reconnect could not subscribe to again, until taken.
    resubscribe_failed: Vec<(ParticipantId, TrackKind)>,
    /// Latest key per participant and index, kept so a later media session can be given them.
    frame_keys: Mutex<Vec<StoredKey>>,
    leave_failures: Vec<LeaveFailure>,
    /// Where our own captured pictures are shown, per published kind. The transport only has
    /// slots for what it decodes, so without one our tracks have no picture.
    local_previews: Vec<(TrackKind, FrameSlot)>,
    /// How the others play, kept so a later media session can be given it.
    playback: RemotePlayback,
    /// The SFU identities the members may join under, kept so a later media session can be
    /// given them.
    identities: Vec<(String, ParticipantId)>,
    /// Our membership's renewal while it is live: when it lapses and when to try next.
    renewal: Option<Renewal>,
}

/// When our live membership lapses and when the call next tries to renew it, on the call's
/// clock.
#[derive(Debug, Clone, Copy)]
struct Renewal {
    lapses_at: Duration,
    next_try: Duration,
}

impl<M, G, S> CallSession<M, G, S>
where
    M: CallMediaBackend,
    G: SfuGrantProvider,
    S: MembershipPort,
{
    #[must_use]
    pub fn new(backend: M, grants: G, membership: S, config: CallSessionConfig) -> Self {
        Self {
            call_id: CorrelationId::new(),
            machine: CallMachine::new(config.reconnect),
            backend,
            grants,
            membership,
            config,
            grant: None,
            media: None,
            published: Vec::new(),
            publish_specs: Vec::new(),
            publish_failed: Vec::new(),
            subscribed: Vec::new(),
            to_republish: Vec::new(),
            to_resubscribe: Vec::new(),
            republish_failed: Vec::new(),
            resubscribe_failed: Vec::new(),
            frame_keys: Mutex::new(Vec::new()),
            leave_failures: Vec::new(),
            local_previews: Vec::new(),
            playback: RemotePlayback::default(),
            identities: Vec::new(),
            renewal: None,
        }
    }

    /// Show our published `kind` track from `slot`, which the capture side fills.
    #[must_use]
    pub fn with_local_preview(mut self, kind: TrackKind, slot: FrameSlot) -> Self {
        self.local_previews.retain(|(k, _)| *k != kind);
        self.local_previews.push((kind, slot));
        self
    }

    /// The correlation id every span and event of this call carries.
    #[must_use]
    pub const fn call_id(&self) -> &CorrelationId {
        &self.call_id
    }

    #[must_use]
    pub const fn state(&self) -> &CallState {
        self.machine.state()
    }

    /// Tracks published to the SFU right now.
    #[must_use]
    pub fn published(&self) -> &[(TrackKind, TrackId)] {
        &self.published
    }

    /// The tracks the last reconnect could not publish again, so the owner of a track can end
    /// what depended on it. Empty once taken.
    pub fn take_republish_failed(&mut self) -> Vec<TrackKind> {
        std::mem::take(&mut self.republish_failed)
    }

    /// The remote tracks the last reconnect could not subscribe to again: a peer the SFU does
    /// not have back yet is refused. The owner tries them again, as it does a peer whose
    /// membership arrives before they reach the SFU. Empty once taken.
    pub fn take_resubscribe_failed(&mut self) -> Vec<(ParticipantId, TrackKind)> {
        std::mem::take(&mut self.resubscribe_failed)
    }

    /// Remote tracks subscribed to right now.
    #[must_use]
    pub fn subscribed(&self) -> &[(ParticipantId, TrackKind, TrackId)] {
        &self.subscribed
    }

    /// Where the frames of video track `track_id` arrive: the local preview for one of our
    /// published tracks that has one, else the transport's decoded frames. `None` without a
    /// media session or when neither shows frames for that track.
    #[must_use]
    pub fn frame_slot(&self, track_id: &TrackId) -> Option<FrameSlot> {
        let media = self.media.as_ref()?;
        let preview = self
            .published
            .iter()
            .find(|(_, id)| id == track_id)
            .and_then(|(kind, _)| self.local_previews.iter().find(|(k, _)| k == kind))
            .map(|(_, slot)| slot.clone());
        preview.or_else(|| media.frame_slot(track_id))
    }

    /// Where encoded frames of our tracks are written; `None` without a media session.
    #[must_use]
    pub fn media_writer(&self) -> Option<Arc<dyn MediaWriter>> {
        self.media.as_ref()?.media_writer()
    }

    /// The media transport's counters; empty without a media session.
    #[must_use]
    pub fn transport_stats(&self) -> TransportStats {
        let Some(media) = self.media.as_ref() else {
            return TransportStats::default();
        };
        media.stats()
    }

    /// Who the media reports as speaking now; empty without a media session.
    #[must_use]
    pub fn active_speakers(&self) -> Vec<ParticipantId> {
        let Some(media) = self.media.as_ref() else {
            return Vec::new();
        };
        media.active_speakers()
    }

    /// How the others are set to play.
    #[must_use]
    pub const fn playback(&self) -> &RemotePlayback {
        &self.playback
    }

    /// The devices sharing a screen now, as the media reports them; empty without a media
    /// session. May include our own.
    #[must_use]
    pub fn screen_sharers(&self) -> Vec<ParticipantId> {
        let Some(media) = self.media.as_ref() else {
            return Vec::new();
        };
        media.screen_sharers()
    }

    /// The other devices sending camera video now; `None` when the media cannot tell or the
    /// call has no media yet.
    #[must_use]
    pub fn camera_senders(&self) -> Option<Vec<ParticipantId>> {
        self.media.as_ref()?.camera_senders()
    }

    /// The other devices sending microphone audio now; `None` when the media cannot tell or
    /// the call has no media yet.
    #[must_use]
    pub fn microphone_senders(&self) -> Option<Vec<ParticipantId>> {
        self.media.as_ref()?.microphone_senders()
    }

    /// The SFU identities each member may join under, from their memberships.
    pub fn set_participant_identities(&mut self, identities: Vec<(String, ParticipantId)>) {
        if identities == self.identities {
            return;
        }
        self.identities = identities;
        if let Some(media) = self.media.as_ref() {
            media.set_participant_identities(self.identities.clone());
        }
    }

    /// Plays `user_id` at `percent` of their level, up to
    /// [`super::remote::MAX_VOLUME_PERCENT`].
    pub fn set_volume(&mut self, user_id: &str, percent: u16) {
        let percent = self.playback.set_volume(user_id, percent);
        tracing::info!(call_id = %self.call_id, user_id, percent, "remote volume set");
        if let Some(media) = self.media.as_ref() {
            media.set_volume(user_id, gain_of(percent));
        }
    }

    /// Plays `user_id`'s screen-share audio at `percent` of its level, apart from their
    /// voice, up to [`super::remote::MAX_VOLUME_PERCENT`].
    pub fn set_share_volume(&mut self, user_id: &str, percent: u16) {
        let percent = self.playback.set_share_volume(user_id, percent);
        tracing::info!(call_id = %self.call_id, user_id, percent, "remote share volume set");
        if let Some(media) = self.media.as_ref() {
            media.set_share_volume(user_id, gain_of(percent));
        }
    }

    /// Starts or stops watching `user_id`'s screen share: its tile and its audio. Watching
    /// subscribes to the share of each of their devices sharing now.
    pub async fn watch_share(&mut self, user_id: &str, watched: bool) {
        if !self.playback.set_watching(user_id, watched) {
            return;
        }
        tracing::info!(call_id = %self.call_id, user_id, watched, "remote share watch changed");
        let Some(media) = self.media.as_ref() else {
            return;
        };
        media.set_share_audio_heard(user_id, watched);
        if !watched {
            return;
        }
        let devices: Vec<ParticipantId> = media
            .screen_sharers()
            .into_iter()
            .filter(|sharer| sharer.user_id == user_id)
            .filter(|sharer| {
                !self
                    .subscribed
                    .iter()
                    .any(|(who, kind, _)| who == sharer && *kind == TrackKind::Screen)
            })
            .collect();
        for device in devices {
            if let Err(error) = self.subscribe(device.clone(), TrackKind::Screen).await {
                tracing::warn!(participant = ?device, %error, "subscribing to a screen share failed");
            }
        }
    }

    /// Stops watching the shares that ended, so the next share of theirs is opt in again.
    /// Returns whether anything was forgotten.
    pub fn forget_ended_shares(&mut self) -> bool {
        let sharing: Vec<String> = self
            .screen_sharers()
            .into_iter()
            .map(|sharer| sharer.user_id)
            .collect();
        let ended = self.playback.forget_ended(&sharing);
        for user_id in &ended {
            tracing::info!(call_id = %self.call_id, user_id, "watched remote share ended");
            if let Some(media) = self.media.as_ref() {
                media.set_share_audio_heard(user_id, false);
            }
        }
        !ended.is_empty()
    }

    /// Drops the tracks held for `participant` after they left the call, so their tiles and
    /// place in the count go. Their playback settings stay: those are kept per user, and
    /// another device of the same user may still be in the call. Returns whether anything
    /// was dropped.
    pub fn forget(&mut self, participant: &ParticipantId) -> bool {
        let before = self.subscribed.len();
        self.subscribed.retain(|(who, _, _)| who != participant);
        self.to_resubscribe.retain(|(who, _)| who != participant);
        let dropped = self.subscribed.len() < before;
        if dropped {
            tracing::info!(call_id = %self.call_id, ?participant, "participant left the call");
        }
        dropped
    }

    /// The subscribed participants the SFU reports gone. Empty while there is no media session
    /// or the transport does not say who is present.
    #[must_use]
    pub fn left_sfu(&self) -> Vec<ParticipantId> {
        let Some(media) = self.media.as_ref() else {
            return Vec::new();
        };
        let mut gone: Vec<ParticipantId> = Vec::new();
        for (participant, _, _) in &self.subscribed {
            if !gone.contains(participant) && media.on_sfu(participant) == Some(false) {
                gone.push(participant.clone());
            }
        }
        gone
    }

    /// Gives the current media session the stored playback settings.
    fn restore_playback(&self) {
        let Some(media) = self.media.as_ref() else {
            return;
        };
        for (user_id, percent) in self.playback.volumes() {
            media.set_volume(user_id, gain_of(percent));
        }
        for (user_id, percent) in self.playback.share_volumes() {
            media.set_share_volume(user_id, gain_of(percent));
        }
        for user_id in self.playback.watching() {
            media.set_share_audio_heard(user_id, true);
        }
        if !self.identities.is_empty() {
            media.set_participant_identities(self.identities.clone());
        }
    }

    /// Joins: sends membership, gets a grant, connects, then publishes the configured tracks.
    ///
    /// # Errors
    /// [`CallSessionError::JoinFailed`] when a join step failed; the machine is then `Failed`
    /// and [`Self::leave`] cleans up. [`CallSessionError::InvalidState`] when not `Idle`.
    pub async fn join(&mut self, now: Duration) -> Result<JoinReport, CallSessionError> {
        let span = tracing::info_span!("call.join", call_id = %self.call_id);
        self.join_inner(now).instrument(span).await
    }

    async fn join_inner(&mut self, now: Duration) -> Result<JoinReport, CallSessionError> {
        self.publish_failed.clear();
        self.feed(now, CallEvent::JoinRequested, "join").await?;
        if let CallState::Failed(error) = self.machine.state() {
            return Err(CallSessionError::JoinFailed(error.clone()));
        }
        // Frames must never leave unkeyed: the keys go on before the first track is published.
        self.install_stored_keys();
        self.publish_local_tracks().await;
        Ok(JoinReport {
            published: self.published.clone(),
            publish_failed: std::mem::take(&mut self.publish_failed),
        })
    }

    /// Whether the media transport reports the SFU connection as over: the call is `Connected`
    /// but the media session says `Ended`. The transport's own `Reconnecting` is not over; it
    /// is recovering by itself.
    #[must_use]
    pub fn transport_ended(&self) -> bool {
        matches!(self.machine.state(), CallState::Connected)
            && self
                .media
                .as_ref()
                .is_some_and(|media| media.stats().call.state == MediaCallState::Ended)
    }

    /// Tells the machine the SFU connection dropped, which starts reconnect attempt 1 and runs
    /// it before returning.
    ///
    /// # Errors
    /// [`CallSessionError::InvalidState`] when the call is not `Connected`.
    pub async fn signalling_lost(&mut self, now: Duration) -> Result<(), CallSessionError> {
        let span = tracing::info_span!("call.reconnect", call_id = %self.call_id);
        self.feed(now, CallEvent::SignallingLost, "report a lost connection")
            .instrument(span)
            .await
    }

    /// The host's network changed. A reconnect waiting out its back-off, or one that gave
    /// up, tries again now and runs before this returns; any other state is left alone.
    ///
    /// # Errors
    /// Never in practice: a network change is valid in every state.
    pub async fn network_changed(&mut self, now: Duration) -> Result<(), CallSessionError> {
        let span = tracing::info_span!("call.reconnect", call_id = %self.call_id, cause = "network_changed");
        self.feed(now, CallEvent::NetworkChanged, "report a network change")
            .instrument(span)
            .await
    }

    /// Time passed. Starts the next reconnect attempt once its back-off is over; does nothing
    /// in any other state.
    ///
    /// # Errors
    /// Never in practice: a tick is valid in every state.
    pub async fn tick(&mut self, now: Duration) -> Result<(), CallSessionError> {
        let span = tracing::info_span!("call.reconnect", call_id = %self.call_id);
        self.feed(now, CallEvent::Tick, "tick")
            .instrument(span)
            .await
    }

    /// Starts receiving `track` from `participant`.
    ///
    /// # Errors
    /// [`CallSessionError::NotConnected`] without a media session, or
    /// [`CallSessionError::Subscribe`] when the transport refuses.
    pub async fn subscribe(
        &mut self,
        participant: ParticipantId,
        track: TrackKind,
    ) -> Result<TrackId, CallSessionError> {
        if let Some((_, _, track_id)) = self
            .subscribed
            .iter()
            .find(|(who, kind, _)| *who == participant && *kind == track)
        {
            return Ok(track_id.clone());
        }
        let Some(media) = self.media.as_ref() else {
            return Err(CallSessionError::NotConnected { participant, track });
        };
        let span = tracing::info_span!(
            "call.subscribe",
            call_id = %self.call_id,
            track_id = %CorrelationId::new(),
            kind = ?track,
            transport_track_id = tracing::field::Empty,
        );
        let result = media
            .subscribe(participant.clone(), track)
            .instrument(span.clone())
            .await;
        match result {
            Ok(track_id) => {
                span.record("transport_track_id", track_id.0.as_str());
                let _entered = span.enter();
                tracing::info!(
                    ?participant,
                    ?track,
                    ?track_id,
                    "subscribed to remote track"
                );
                self.subscribed.push((participant, track, track_id.clone()));
                Ok(track_id)
            }
            Err(source) => Err(CallSessionError::Subscribe {
                participant,
                track,
                source,
            }),
        }
    }

    /// Sets the key `participant` uses at `index` for the next [`Self::join`], which installs it
    /// after the SFU connects and before any track is published. Without a call to this, the
    /// join publishes with whatever keys were set; with E2EE off none are, and nothing changes.
    pub fn set_initial_frame_key(&self, participant: ParticipantId, index: u8, key: FrameKey) {
        self.remember_key(participant, index, key);
    }

    fn remember_key(&self, participant: ParticipantId, index: u8, key: FrameKey) {
        let mut keys = self
            .frame_keys
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        keys.retain(|stored| !(stored.participant == participant && stored.index == index));
        keys.push(StoredKey {
            participant,
            index,
            key,
        });
    }

    /// Gives the current media session every key the session holds. A refusal is logged, never
    /// with key bytes, and the other keys are still installed.
    fn install_stored_keys(&self) {
        let Some(media) = self.media.as_ref() else {
            return;
        };
        let keys = self
            .frame_keys
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        for stored in keys.iter() {
            if let Err(error) =
                media.set_frame_key(stored.participant.clone(), stored.index, stored.key.clone())
            {
                tracing::warn!(
                    call_id = %self.call_id,
                    participant = ?stored.participant,
                    index = stored.index,
                    %error,
                    "installing a stored frame key failed"
                );
            }
        }
    }

    /// Installs the frame key `participant` uses at `index` on the media session.
    ///
    /// # Errors
    /// [`CallSessionError::KeyNotConnected`] without a media session, or
    /// [`CallSessionError::FrameKey`] when the transport refuses the key. Neither carries key
    /// bytes.
    pub fn set_frame_key(
        &self,
        participant: ParticipantId,
        index: u8,
        key: FrameKey,
    ) -> Result<(), CallSessionError> {
        let Some(media) = self.media.as_ref() else {
            return Err(CallSessionError::KeyNotConnected { participant, index });
        };
        media
            .set_frame_key(participant.clone(), index, key.clone())
            .map_err(|source| CallSessionError::FrameKey {
                participant: participant.clone(),
                index,
                source,
            })?;
        self.remember_key(participant, index, key);
        Ok(())
    }

    /// Starts sending `track` mid-call. Publishing a kind that is already published returns its
    /// existing id. While the call is reconnecting there is no media session: the kind is queued
    /// for the attempt that connects and a placeholder id (`pending-<kind>`) is returned.
    ///
    /// # Errors
    /// [`CallSessionError::NoMedia`] without a media session outside a reconnect, or
    /// [`CallSessionError::Publish`] when the transport refuses.
    pub async fn publish(&mut self, track: TrackKind) -> Result<TrackId, CallSessionError> {
        let spec = self
            .publish_specs
            .iter()
            .find(|(kind, _)| *kind == track)
            .map(|(_, spec)| *spec)
            .unwrap_or_default();
        self.publish_inner(track, spec).await
    }

    /// [`Self::publish`] with the codec and size `spec` dictates, remembered for reconnects
    /// until the track is unpublished.
    ///
    /// # Errors
    /// As [`Self::publish`]; a codec the call does not allow is
    /// [`CallSessionError::Publish`] carrying [`SessionError::CodecNotAllowed`].
    pub async fn publish_with(
        &mut self,
        track: TrackKind,
        spec: PublishSpec,
    ) -> Result<TrackId, CallSessionError> {
        self.publish_specs.retain(|(kind, _)| *kind != track);
        if !spec.is_transport_choice() {
            self.publish_specs.push((track, spec));
        }
        self.publish_inner(track, spec).await
    }

    async fn publish_inner(
        &mut self,
        track: TrackKind,
        spec: PublishSpec,
    ) -> Result<TrackId, CallSessionError> {
        if let Some((_, id)) = self.published.iter().find(|(kind, _)| *kind == track) {
            return Ok(id.clone());
        }
        let Some(media) = self.media.as_ref() else {
            if matches!(self.machine.state(), CallState::Reconnecting { .. }) {
                if !self.to_republish.contains(&track) {
                    self.to_republish.push(track);
                }
                tracing::info!(call_id = %self.call_id, ?track, "publish deferred until the reconnect succeeds");
                return Ok(TrackId(format!("pending-{track:?}")));
            }
            return Err(CallSessionError::NoMedia {
                operation: "publish",
                track,
            });
        };
        let id = media
            .publish_with(track, spec)
            .instrument(tracing::info_span!("call.publish", call_id = %self.call_id, kind = ?track))
            .await
            .map_err(|source| CallSessionError::Publish { track, source })?;
        tracing::info!(call_id = %self.call_id, ?track, track_id = ?id, "published local track");
        self.published.push((track, id.clone()));
        Ok(id)
    }

    /// Stops sending `track` mid-call; the call stays up. Unpublishing a kind that is not
    /// published does nothing, except that a reconnect no longer puts it back: while the call is
    /// reconnecting nothing is published, and the kinds waiting to be restored are dropped here.
    ///
    /// # Errors
    /// [`CallSessionError::NoMedia`] without a media session, or
    /// [`CallSessionError::Unpublish`] when the transport refuses; the track then stays listed.
    pub async fn unpublish(&mut self, track: TrackKind) -> Result<(), CallSessionError> {
        self.to_republish.retain(|kind| *kind != track);
        self.publish_specs.retain(|(kind, _)| *kind != track);
        let Some(position) = self.published.iter().position(|(kind, _)| *kind == track) else {
            return Ok(());
        };
        let Some(media) = self.media.as_ref() else {
            return Err(CallSessionError::NoMedia {
                operation: "unpublish",
                track,
            });
        };
        let Some((_, id)) = self.published.get(position) else {
            return Ok(());
        };
        media
            .unpublish(id.clone())
            .instrument(
                tracing::info_span!("call.unpublish", call_id = %self.call_id, kind = ?track),
            )
            .await
            .map_err(|source| CallSessionError::Unpublish { track, source })?;
        tracing::info!(call_id = %self.call_id, ?track, "unpublished local track");
        self.published.remove(position);
        Ok(())
    }

    /// Renews our membership once it is due, [`RENEW_AHEAD`] before it lapses, so the others
    /// do not count this device gone in a long call.
    ///
    /// Does nothing before then, without a live join, or for a membership that does not
    /// lapse. A failed renewal is tried again after [`RENEW_RETRY`].
    pub async fn renew_membership(&mut self, now: Duration) {
        let (Some(renewal), Some(lifetime)) = (self.renewal, self.membership.lifetime()) else {
            return;
        };
        let live = matches!(
            self.machine.state(),
            CallState::Connected | CallState::Reconnecting { .. }
        );
        if now < renewal.next_try || !live {
            return;
        }
        let span = tracing::info_span!("call.membership.renew", call_id = %self.call_id);
        match self.membership.send_renewal().instrument(span).await {
            Ok(()) => {
                let lapses_at = renewal.lapses_at.saturating_add(lifetime);
                self.renewal = Some(Renewal {
                    lapses_at,
                    next_try: lapses_at.saturating_sub(RENEW_AHEAD),
                });
                tracing::info!(call_id = %self.call_id, "renewed the call membership");
            }
            Err(error) => {
                tracing::warn!(call_id = %self.call_id, %error, "renewing the call membership failed; will retry");
                self.renewal = Some(Renewal {
                    next_try: now.saturating_add(RENEW_RETRY),
                    ..renewal
                });
            }
        }
    }

    /// Starts the renewal clock when a join is sent and stops it when the membership is
    /// removed.
    fn track_membership(&mut self, now: Duration, outcome: &CallEvent) {
        match outcome {
            CallEvent::StepDone(JoinStep::Membership) => {
                self.renewal = self.membership.lifetime().map(|lifetime| {
                    let lapses_at = now.saturating_add(lifetime);
                    Renewal {
                        lapses_at,
                        next_try: lapses_at.saturating_sub(RENEW_AHEAD),
                    }
                });
            }
            CallEvent::MembershipRemoved => self.renewal = None,
            _ => {}
        }
    }

    /// Leaves: removes membership, unpublishes every track and drops the media session, which
    /// releases camera and microphone. A failed cleanup is reported, not retried.
    ///
    /// # Errors
    /// [`CallSessionError::InvalidState`] when there is nothing to leave (`Idle` or `Leaving`).
    pub async fn leave(&mut self, now: Duration) -> Result<LeaveReport, CallSessionError> {
        self.leave_failures.clear();
        self.feed(now, CallEvent::LeaveRequested, "leave").await?;
        Ok(LeaveReport {
            failures: std::mem::take(&mut self.leave_failures),
        })
    }

    /// Applies `event`, then runs the resulting actions and feeds back their outcomes until the
    /// machine has nothing left to do.
    async fn feed(
        &mut self,
        now: Duration,
        event: CallEvent,
        operation: &'static str,
    ) -> Result<(), CallSessionError> {
        let mut pending = self
            .machine
            .handle(now, event)
            .map_err(|source| CallSessionError::InvalidState { operation, source })?;
        pending.reverse();
        while let Some(action) = pending.pop() {
            let outcome = self.run(action).await?;
            self.track_membership(now, &outcome);
            let mut next = self.machine.handle(now, outcome).map_err(|source| {
                CallSessionError::InvalidState {
                    operation: "report an action outcome",
                    source,
                }
            })?;
            if matches!(self.machine.state(), CallState::Failed(_)) {
                // The remaining join steps are moot once one has failed.
                pending.clear();
            }
            next.reverse();
            pending.extend(next);
        }
        Ok(())
    }

    async fn run(&mut self, action: CallAction) -> Result<CallEvent, CallSessionError> {
        Ok(match action {
            CallAction::SendMembership => match self
                .membership
                .send_join()
                .instrument(tracing::info_span!("call.join.membership", call_id = %self.call_id))
                .await
            {
                Ok(()) => CallEvent::StepDone(JoinStep::Membership),
                Err(error) => step_failed(JoinStep::Membership, &error),
            },
            CallAction::FetchJwt => match self
                .grants
                .grant(&self.config.grant_request)
                .instrument(tracing::info_span!("call.join.jwt", call_id = %self.call_id))
                .await
            {
                Ok(grant) => {
                    self.grant = Some(SfuGrant {
                        url: grant.url,
                        token: grant.jwt.expose().to_owned(),
                    });
                    CallEvent::StepDone(JoinStep::Jwt)
                }
                Err(error) => step_failed(JoinStep::Jwt, &error),
            },
            CallAction::ConnectSfu => self.connect_sfu().await,
            CallAction::Reconnect { attempt } => self.reconnect(attempt).await,
            CallAction::RemoveMembership => match self.membership.send_leave().await {
                Ok(()) => CallEvent::MembershipRemoved,
                Err(error) => self.leave_step_failed(LeaveStep::Membership, error.to_string()),
            },
            CallAction::ReleaseMedia => self.release_media().await,
        })
    }

    async fn connect_sfu(&mut self) -> CallEvent {
        let Some(grant) = self.grant.take() else {
            return CallEvent::StepFailed {
                step: JoinStep::Sfu,
                reason: "no SFU grant to connect with".to_owned(),
            };
        };
        let span = tracing::info_span!("call.join.sfu", call_id = %self.call_id);
        match self.backend.connect(grant).instrument(span).await {
            Ok(session) => {
                self.media = Some(session);
                self.restore_playback();
                CallEvent::StepDone(JoinStep::Sfu)
            }
            Err(error) => step_failed(JoinStep::Sfu, &error),
        }
    }

    /// One reconnect attempt: drops the dead media session, gets a fresh grant (the old one was
    /// used up, and its token may have expired), connects, installs every stored key, then
    /// publishes and subscribes again what the call had. A track that cannot be restored is
    /// logged and dropped from the lists; the call carries on without it.
    async fn reconnect(&mut self, attempt: u32) -> CallEvent {
        tracing::info!(call_id = %self.call_id, attempt, "reconnecting to the SFU");
        for (kind, _) in self.published.drain(..) {
            if !self.to_republish.contains(&kind) {
                self.to_republish.push(kind);
            }
        }
        for (participant, kind, _) in self.subscribed.drain(..) {
            if !self
                .to_resubscribe
                .iter()
                .any(|(p, k)| *p == participant && *k == kind)
            {
                self.to_resubscribe.push((participant, kind));
            }
        }
        self.media = None;
        self.grant = None;

        match self
            .grants
            .grant(&self.config.grant_request)
            .instrument(tracing::info_span!("call.reconnect.jwt", call_id = %self.call_id))
            .await
        {
            Ok(grant) => {
                self.grant = Some(SfuGrant {
                    url: grant.url,
                    token: grant.jwt.expose().to_owned(),
                });
            }
            Err(error) => {
                tracing::warn!(call_id = %self.call_id, attempt, %error, "reconnect: no SFU grant");
                return CallEvent::ReconnectFailed;
            }
        }
        if let CallEvent::StepFailed { reason, .. } = self.connect_sfu().await {
            tracing::warn!(call_id = %self.call_id, attempt, %reason, "reconnect: SFU connect failed");
            return CallEvent::ReconnectFailed;
        }
        self.install_stored_keys();
        self.republish_failed.clear();
        for kind in std::mem::take(&mut self.to_republish) {
            if let Err(error) = self.publish(kind).await {
                tracing::warn!(call_id = %self.call_id, ?kind, %error, "reconnect: republishing failed; call continues without it");
                self.republish_failed.push(kind);
            }
        }
        self.resubscribe_failed.clear();
        for (participant, kind) in std::mem::take(&mut self.to_resubscribe) {
            if let Err(error) = self.subscribe(participant.clone(), kind).await {
                tracing::warn!(call_id = %self.call_id, %error, "reconnect: resubscribing failed; the owner tries again");
                self.resubscribe_failed.push((participant, kind));
            }
        }
        CallEvent::Restored
    }

    async fn publish_local_tracks(&mut self) {
        let Some(media) = self.media.as_ref() else {
            return;
        };
        for &kind in &self.config.publish {
            let span = tracing::info_span!(
                "call.publish",
                call_id = %self.call_id,
                track_id = %CorrelationId::new(),
                kind = ?kind,
                transport_track_id = tracing::field::Empty,
            );
            match media.publish(kind).instrument(span.clone()).await {
                Ok(track_id) => {
                    span.record("transport_track_id", track_id.0.as_str());
                    let _entered = span.enter();
                    tracing::info!(?kind, ?track_id, "published local track");
                    self.published.push((kind, track_id));
                }
                Err(error) => {
                    let _entered = span.enter();
                    tracing::warn!(?kind, %error, "publishing local track failed; call continues without it");
                    self.publish_failed.push((kind, error));
                }
            }
        }
    }

    /// Unpublishes every track, then drops the media session whether or not that worked: the
    /// capture devices belong to it, so dropping is what releases them.
    async fn release_media(&mut self) -> CallEvent {
        let mut failed = Vec::new();
        if let Some(media) = self.media.as_ref() {
            for (kind, track_id) in std::mem::take(&mut self.published) {
                if let Err(error) = media.unpublish(track_id.clone()).await {
                    failed.push(format!("unpublish {kind:?} {track_id:?}: {error}"));
                }
            }
        }
        self.subscribed.clear();
        self.to_republish.clear();
        self.to_resubscribe.clear();
        self.grant = None;
        self.media = None;
        if failed.is_empty() {
            CallEvent::MediaReleased
        } else {
            self.leave_step_failed(LeaveStep::Media, failed.join("; "))
        }
    }

    fn leave_step_failed(&mut self, step: LeaveStep, reason: String) -> CallEvent {
        self.leave_failures.push(LeaveFailure {
            step,
            reason: reason.clone(),
        });
        CallEvent::LeaveStepFailed { step, reason }
    }
}

fn step_failed(step: JoinStep, error: &dyn std::error::Error) -> CallEvent {
    CallEvent::StepFailed {
        step,
        reason: error_chain(error),
    }
}

/// The error and its sources on one line, so the machine's reason names the root cause.
fn error_chain(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}
