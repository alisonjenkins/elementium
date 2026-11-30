//! Which participant a decoded remote video frame belongs to.
//!
//! `LiveKit` multiplexes every remote participant's video onto the one subscriber
//! connection, so the decoder only knows a `mid`. The picture has to reach the tile of
//! the participant who sent it, and a `mid` says nothing about that on its own. Three
//! facts, learned at different times, join up to answer it:
//!
//! - `mid` -> (participant sid, track sid), from the `msid` of the remote offer
//!   ([`PcEvent::RemoteTrackAdded`](crate::peer_connection::PcEvent)),
//! - participant sid -> identity, and
//! - track sid -> its source, both from `ParticipantInfo` in the join response and
//!   later participant updates.
//!
//! Resolution happens when a frame arrives, not when the track is added, because the
//! three facts can arrive in any order.
//!
//! The same resolution says whose an audio `mid` is, so the router also holds how loud each
//! user plays ([`RemoteVideoRouter::audio_gain`]) and who is sharing a screen.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, MutexGuard, PoisonError};

use elementium_platform::FrameSlot;
use elementium_types::{TrackSource, VideoPicture};
use livekit_protocol::{ParticipantInfo, UpdateSubscription};

/// Routes decoded remote frames into one [`FrameSlot`] per (identity, camera or screen).
#[derive(Debug, Default)]
pub struct RemoteVideoRouter {
    inner: Mutex<Inner>,
}

#[derive(Debug, Default)]
struct Inner {
    /// Participant sid -> `LiveKit` identity.
    identities: HashMap<String, String>,
    /// Track sid -> what the SFU says of it.
    tracks: HashMap<String, KnownTrack>,
    /// `mid` -> (participant sid, track sid).
    mids: HashMap<String, (String, String)>,
    slots: HashMap<(String, TrackSource), FrameSlot>,
    /// Frames that had no known owner and were discarded.
    unrouted: u64,
    /// Per `mid`: what has arrived and what decoded.
    inbound: HashMap<String, InboundCount>,
    /// Matrix user id -> gain, for users set to other than 1.
    volumes: HashMap<String, f32>,
    /// Matrix user ids whose screen-share audio is heard.
    share_audio_heard: HashSet<String>,
    /// Matrix user id -> screen-share audio gain, for users set to other than 1.
    share_volumes: HashMap<String, f32>,
    /// Screen-share track sid -> whether the SFU was last told to send it. The room joins
    /// with `auto_subscribe`, so a track missing here is being sent.
    share_subscribed: HashMap<String, bool>,
    /// `LiveKit` identity -> Matrix user id, for identities that are not `user:device`
    /// (MSC4195 hashes), as the call memberships give them.
    identity_users: HashMap<String, String>,
}

/// One remote track, as the latest participant update describes it.
#[derive(Debug, Clone)]
struct KnownTrack {
    /// Sid of the participant who publishes it.
    participant: String,
    source: TrackSource,
    muted: bool,
}

/// What one inbound track (one `mid`) has been through, as counted by the subscriber loop.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InboundCount {
    pub is_video: bool,
    pub received: u64,
    pub decoded: u64,
}

/// One inbound track with its owner, when the offer has named one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboundTrack {
    pub mid: String,
    /// The `LiveKit` identity, `None` until the offer and roster name the owner.
    pub identity: Option<String>,
    pub count: InboundCount,
}

/// Whether `source` is one this router carries frames for.
#[must_use]
pub const fn is_video_source(source: TrackSource) -> bool {
    matches!(source, TrackSource::Camera | TrackSource::ScreenShare)
}

/// Split an `msid` stream id, `PA_xxx|TR_yyy`, into participant sid and track sid.
fn split_stream_id(stream_id: &str) -> Option<(&str, &str)> {
    let (participant, track) = stream_id.split_once('|')?;
    (!participant.is_empty() && !track.is_empty()).then_some((participant, track))
}

fn source_of(raw: i32) -> Option<TrackSource> {
    match livekit_protocol::TrackSource::try_from(raw).ok()? {
        livekit_protocol::TrackSource::Camera => Some(TrackSource::Camera),
        livekit_protocol::TrackSource::ScreenShare => Some(TrackSource::ScreenShare),
        livekit_protocol::TrackSource::Microphone => Some(TrackSource::Microphone),
        livekit_protocol::TrackSource::ScreenShareAudio => Some(TrackSource::ScreenShareAudio),
        livekit_protocol::TrackSource::Unknown => None,
    }
}

/// The Matrix user a `LiveKit` identity belongs to: the one `identity_users` names, else the
/// `user` of `user:device`. A user id holds a `:` itself, so the device is what follows the
/// last one.
fn user_of<'a>(identity_users: &'a HashMap<String, String>, identity: &'a str) -> &'a str {
    identity_users.get(identity).map_or_else(
        || identity.rsplit_once(':').map_or(identity, |(user, _)| user),
        String::as_str,
    )
}

impl RemoteVideoRouter {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The slot that receives `identity`'s `source` frames. The same slot every time, whether
    /// or not a frame has arrived yet.
    #[must_use]
    pub fn slot(&self, identity: &str, source: TrackSource) -> FrameSlot {
        self.lock()
            .slots
            .entry((identity.to_owned(), source))
            .or_default()
            .clone()
    }

    /// Learn a participant's sid, identity and tracks from the SFU. An update lists every
    /// track the participant publishes, so a track it no longer lists is forgotten.
    pub fn note_participant(&self, info: &ParticipantInfo) {
        let mut inner = self.lock();
        inner
            .identities
            .insert(info.sid.clone(), info.identity.clone());
        inner
            .tracks
            .retain(|_, known| known.participant != info.sid);
        for track in &info.tracks {
            if let Some(source) = source_of(track.source) {
                inner.tracks.insert(
                    track.sid.clone(),
                    KnownTrack {
                        participant: info.sid.clone(),
                        source,
                        muted: track.muted,
                    },
                );
            }
        }
    }

    /// Forget a participant who left. Their slots stay, so a tile still holding one is not
    /// orphaned; frames for their `mid`s have no owner any more and are counted.
    pub fn forget_participant(&self, info: &ParticipantInfo) {
        let mut inner = self.lock();
        inner.identities.remove(&info.sid);
        inner
            .tracks
            .retain(|_, known| known.participant != info.sid);
    }

    /// The identities of the participants publishing an unmuted screen share, sorted.
    #[must_use]
    pub fn screen_sharers(&self) -> Vec<String> {
        self.sending(TrackSource::ScreenShare)
    }

    /// The identities of the participants publishing an unmuted camera, sorted. A camera
    /// turned off, muted or unpublished, is not in the list.
    #[must_use]
    pub fn camera_senders(&self) -> Vec<String> {
        self.sending(TrackSource::Camera)
    }

    /// The identities of the participants publishing an unmuted microphone, sorted. A
    /// microphone muted or unpublished, or never published, is not in the list.
    #[must_use]
    pub fn microphone_senders(&self) -> Vec<String> {
        self.sending(TrackSource::Microphone)
    }

    /// The identities of the participants publishing an unmuted `source` track, sorted.
    fn sending(&self, source: TrackSource) -> Vec<String> {
        let inner = self.lock();
        let mut senders: Vec<String> = inner
            .tracks
            .values()
            .filter(|known| known.source == source && !known.muted)
            .filter_map(|known| inner.identities.get(&known.participant).cloned())
            .collect();
        drop(inner);
        senders.sort();
        senders.dedup();
        senders
    }

    /// Which Matrix user each `LiveKit` identity that is not `user:device` belongs to,
    /// replacing what was set before.
    pub fn set_identity_users(&self, identity_users: HashMap<String, String>) {
        self.lock().identity_users = identity_users;
    }

    /// Play `user_id`'s audio at `gain` times its volume. Takes a Matrix user id, so every
    /// device of that user follows it.
    pub fn set_volume(&self, user_id: &str, gain: f32) {
        set_gain(&mut self.lock().volumes, user_id, gain);
    }

    /// Play `user_id`'s screen-share audio at `gain`, apart from their voice volume.
    pub fn set_share_volume(&self, user_id: &str, gain: f32) {
        set_gain(&mut self.lock().share_volumes, user_id, gain);
    }

    /// Whether `user_id`'s screen-share audio is heard. It is not until asked for.
    pub fn set_share_audio_heard(&self, user_id: &str, heard: bool) {
        let mut inner = self.lock();
        if heard {
            inner.share_audio_heard.insert(user_id.to_owned());
        } else {
            inner.share_audio_heard.remove(user_id);
        }
    }

    /// The gain to play audio `mid` at. A `mid` whose owner is not known yet plays at 1, so
    /// a voice is never lost to a late participant update; screen-share audio is the
    /// exception once known, silent until its user's share is watched.
    #[must_use]
    pub fn audio_gain(&self, mid: &str) -> f32 {
        let inner = self.lock();
        let Some((participant, track)) = inner.mids.get(mid) else {
            return 1.0;
        };
        let Some(identity) = inner.identities.get(participant) else {
            return 1.0;
        };
        let user = user_of(&inner.identity_users, identity);
        let gain_of = |gains: &HashMap<String, f32>| gains.get(user).copied().unwrap_or(1.0);
        match inner.tracks.get(track).map(|known| known.source) {
            Some(TrackSource::ScreenShareAudio) if inner.share_audio_heard.contains(user) => {
                gain_of(&inner.share_volumes)
            }
            Some(TrackSource::ScreenShareAudio) => 0.0,
            _ => gain_of(&inner.volumes),
        }
    }

    /// Record the owner the remote offer names for `mid`. A `stream_id` that does not parse
    /// leaves the `mid` unowned.
    pub fn note_mid(&self, mid: &str, stream_id: Option<&str>) {
        let Some((participant, track)) = stream_id.and_then(split_stream_id) else {
            return;
        };
        self.lock()
            .mids
            .insert(mid.to_owned(), (participant.to_owned(), track.to_owned()));
    }

    /// Put `frame` in the slot of the participant that owns `mid`.
    ///
    /// Decided overnight, review: a frame whose owner is not yet known is dropped and
    /// counted, never guessed at and never held. The owner is resolved per frame, so the
    /// first frame after the participant update arrives routes normally; a video stream
    /// sends a new picture within a frame interval, and holding frames would mean an
    /// unbounded buffer keyed by an id nothing vouches for.
    ///
    /// Returns whether the frame reached a slot.
    pub fn route(&self, mid: &str, frame: impl Into<VideoPicture>) -> bool {
        let mut inner = self.lock();
        let owner = inner.mids.get(mid).and_then(|(participant, track)| {
            let identity = inner.identities.get(participant)?;
            let source = inner.tracks.get(track)?.source;
            is_video_source(source).then(|| (identity.clone(), source))
        });
        let slot = if let Some(key) = owner {
            Some(inner.slots.entry(key).or_default().clone())
        } else {
            inner.unrouted = inner.unrouted.saturating_add(1);
            None
        };
        drop(inner);
        slot.is_some_and(|slot| {
            slot.put(frame);
            true
        })
    }

    /// Count one inbound frame of `mid`, decoded or not. Decided overnight, review: counted
    /// here, beside the owner map, because the subscriber loop already holds this router and
    /// the counters need the same mid-to-identity resolution.
    pub fn count_inbound(&self, mid: &str, is_video: bool, decoded: bool) {
        let one = InboundCount {
            is_video,
            received: 1,
            decoded: u64::from(decoded),
        };
        self.lock()
            .inbound
            .entry(mid.to_owned())
            .and_modify(|c| {
                c.received = c.received.saturating_add(one.received);
                c.decoded = c.decoded.saturating_add(one.decoded);
            })
            .or_insert(one);
    }

    /// Every inbound track counted so far, with its owner where known.
    #[must_use]
    pub fn inbound_tracks(&self) -> Vec<InboundTrack> {
        let inner = self.lock();
        inner
            .inbound
            .iter()
            .map(|(mid, count)| InboundTrack {
                mid: mid.clone(),
                identity: inner
                    .mids
                    .get(mid)
                    .and_then(|(participant, _)| inner.identities.get(participant))
                    .cloned(),
                count: *count,
            })
            .collect()
    }

    /// The subscription changes that make the SFU send a screen share, video and audio, only
    /// while its user's share is watched ([`Self::set_share_audio_heard`]). Each change is
    /// returned once: the caller sends it, and the next call reports only what moved since.
    /// At most two updates, unsubscribe first, each with its track sids sorted.
    pub fn share_subscription_changes(&self) -> Vec<UpdateSubscription> {
        let (drop_sids, add_sids) = share_changes(&mut self.lock());
        [(false, drop_sids), (true, add_sids)]
            .into_iter()
            .filter(|(_, sids)| !sids.is_empty())
            .map(|(subscribe, mut track_sids)| {
                track_sids.sort();
                UpdateSubscription {
                    track_sids,
                    subscribe,
                    participant_tracks: Vec::new(),
                }
            })
            .collect()
    }

    /// How many frames were dropped for want of a known owner.
    #[must_use]
    pub fn unrouted_frames(&self) -> u64 {
        self.lock().unrouted
    }
}

/// The share track sids whose SFU subscription must change, `(unsubscribe, subscribe)`,
/// recorded in `inner` as told.
fn share_changes(inner: &mut Inner) -> (Vec<String>, Vec<String>) {
    let shares: HashMap<&str, bool> = inner
        .tracks
        .iter()
        .filter(|(_, known)| {
            matches!(
                known.source,
                TrackSource::ScreenShare | TrackSource::ScreenShareAudio
            )
        })
        .filter_map(|(sid, known)| {
            let identity = inner.identities.get(&known.participant)?;
            let watched = inner
                .share_audio_heard
                .contains(user_of(&inner.identity_users, identity));
            Some((sid.as_str(), watched))
        })
        .collect();
    inner
        .share_subscribed
        .retain(|sid, _| shares.contains_key(sid.as_str()));
    let mut drop_sids = Vec::new();
    let mut add_sids = Vec::new();
    for (sid, watched) in shares {
        let told = inner.share_subscribed.get(sid).copied().unwrap_or(true);
        if told != watched {
            inner.share_subscribed.insert(sid.to_owned(), watched);
            if watched {
                add_sids.push(sid.to_owned());
            } else {
                drop_sids.push(sid.to_owned());
            }
        }
    }
    (drop_sids, add_sids)
}

/// Store `gain` for `user_id`, dropping the entry at 1. A gain that is not a number resets
/// to 1; a negative one is silent.
fn set_gain(gains: &mut HashMap<String, f32>, user_id: &str, gain: f32) {
    let gain = if gain.is_finite() { gain.max(0.0) } else { 1.0 };
    if (gain - 1.0).abs() < f32::EPSILON {
        gains.remove(user_id);
    } else {
        gains.insert(user_id.to_owned(), gain);
    }
}

#[cfg(test)]
mod tests {
    use super::RemoteVideoRouter;
    use elementium_types::{TrackSource, VideoFrame};
    use livekit_protocol::{ParticipantInfo, TrackInfo};

    fn frame(tag: u64) -> VideoFrame {
        VideoFrame {
            width: 1,
            height: 1,
            data: vec![0; 4],
            timestamp_us: tag,
        }
    }

    fn participant(sid: &str, identity: &str, tracks: &[(&str, i32)]) -> ParticipantInfo {
        ParticipantInfo {
            sid: sid.to_owned(),
            identity: identity.to_owned(),
            tracks: tracks
                .iter()
                .map(|(sid, source)| TrackInfo {
                    sid: (*sid).to_owned(),
                    source: *source,
                    ..TrackInfo::default()
                })
                .collect(),
            ..ParticipantInfo::default()
        }
    }

    fn camera() -> i32 {
        i32::from(livekit_protocol::TrackSource::Camera)
    }

    fn screen() -> i32 {
        i32::from(livekit_protocol::TrackSource::ScreenShare)
    }

    #[test]
    fn two_participants_land_in_two_slots() {
        let router = RemoteVideoRouter::default();
        router.note_participant(&participant("PA_a", "@a:x:A", &[("TR_a", camera())]));
        router.note_participant(&participant("PA_b", "@b:x:B", &[("TR_b", camera())]));
        router.note_mid("0", Some("PA_a|TR_a"));
        router.note_mid("1", Some("PA_b|TR_b"));

        assert!(router.route("0", frame(10)));
        assert!(router.route("1", frame(20)));

        let a = router.slot("@a:x:A", TrackSource::Camera);
        let b = router.slot("@b:x:B", TrackSource::Camera);
        assert!(!a.is_same_slot(&b));
        assert_eq!(a.take().map(|f| f.timestamp_us()), Some(10));
        assert_eq!(b.take().map(|f| f.timestamp_us()), Some(20));
    }

    #[test]
    fn camera_and_screen_of_one_participant_stay_apart() {
        let router = RemoteVideoRouter::default();
        router.note_participant(&participant(
            "PA_a",
            "@a:x:A",
            &[("TR_cam", camera()), ("TR_scr", screen())],
        ));
        router.note_mid("0", Some("PA_a|TR_cam"));
        router.note_mid("1", Some("PA_a|TR_scr"));

        assert!(router.route("1", frame(7)));

        assert!(router.slot("@a:x:A", TrackSource::Camera).take().is_none());
        assert_eq!(
            router
                .slot("@a:x:A", TrackSource::ScreenShare)
                .take()
                .map(|f| f.timestamp_us()),
            Some(7)
        );
    }

    #[test]
    fn the_same_identity_gets_the_same_slot_before_and_after_frames() {
        let router = RemoteVideoRouter::default();
        let before = router.slot("@a:x:A", TrackSource::Camera);

        router.note_participant(&participant("PA_a", "@a:x:A", &[("TR_a", camera())]));
        router.note_mid("0", Some("PA_a|TR_a"));
        assert!(router.route("0", frame(1)));

        let after = router.slot("@a:x:A", TrackSource::Camera);
        assert!(before.is_same_slot(&after));
        assert_eq!(before.take().map(|f| f.timestamp_us()), Some(1));
    }

    #[test]
    fn a_mid_with_no_owner_writes_nowhere_and_is_counted() {
        let router = RemoteVideoRouter::default();
        let slot = router.slot("@a:x:A", TrackSource::Camera);
        router.note_participant(&participant("PA_a", "@a:x:A", &[("TR_a", camera())]));

        // Never announced, announced with an unparsable stream id, and announced for a
        // track the SFU has not described.
        router.note_mid("1", Some("garbage"));
        router.note_mid("2", Some("PA_a|TR_unknown"));
        router.note_mid("3", None);
        for mid in ["0", "1", "2", "3"] {
            assert!(!router.route(mid, frame(5)));
        }

        assert!(slot.take().is_none());
        assert_eq!(router.unrouted_frames(), 4);
    }

    #[test]
    fn frames_route_once_the_participant_update_arrives_after_the_track() {
        let router = RemoteVideoRouter::default();
        router.note_mid("0", Some("PA_a|TR_a"));
        assert!(!router.route("0", frame(1)));

        router.note_participant(&participant("PA_a", "@a:x:A", &[("TR_a", camera())]));
        assert!(router.route("0", frame(2)));
        assert_eq!(
            router
                .slot("@a:x:A", TrackSource::Camera)
                .take()
                .map(|f| f.timestamp_us()),
            Some(2)
        );
    }

    #[test]
    fn inbound_counts_name_their_owner_once_the_roster_resolves_it() {
        let router = RemoteVideoRouter::default();
        router.count_inbound("0", true, false);
        router.count_inbound("0", true, true);
        let before = router.inbound_tracks();
        assert_eq!(before.len(), 1);
        assert_eq!(before.first().and_then(|t| t.identity.clone()), None);

        router.note_mid("0", Some("PA_a|TR_a"));
        router.note_participant(&participant("PA_a", "@a:x:A", &[("TR_a", camera())]));
        let after = router.inbound_tracks();
        let seen: Vec<_> = after
            .iter()
            .map(|t| {
                (
                    t.identity.clone(),
                    t.count.received,
                    t.count.decoded,
                    t.count.is_video,
                )
            })
            .collect();
        assert_eq!(seen, vec![(Some("@a:x:A".to_owned()), 2, 1, true)]);
    }

    fn mic() -> i32 {
        i32::from(livekit_protocol::TrackSource::Microphone)
    }

    fn share_audio() -> i32 {
        i32::from(livekit_protocol::TrackSource::ScreenShareAudio)
    }

    fn muted(mut info: ParticipantInfo, track_sid: &str) -> ParticipantInfo {
        for track in &mut info.tracks {
            if track.sid == track_sid {
                track.muted = true;
            }
        }
        info
    }

    #[test]
    fn a_users_volume_scales_their_microphone_on_every_device() {
        let router = RemoteVideoRouter::default();
        router.note_participant(&participant("PA_a", "@a:x:A", &[("TR_a", mic())]));
        router.note_participant(&participant("PA_b", "@a:x:B", &[("TR_b", mic())]));
        router.note_participant(&participant("PA_c", "@c:x:C", &[("TR_c", mic())]));
        router.note_mid("0", Some("PA_a|TR_a"));
        router.note_mid("1", Some("PA_b|TR_b"));
        router.note_mid("2", Some("PA_c|TR_c"));

        router.set_volume("@a:x", 1.5);

        assert!((router.audio_gain("0") - 1.5).abs() < f32::EPSILON);
        assert!((router.audio_gain("1") - 1.5).abs() < f32::EPSILON);
        assert!((router.audio_gain("2") - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn a_hashed_identity_follows_its_users_volume_once_named() {
        let router = RemoteVideoRouter::default();
        router.note_participant(&participant("PA_t", "aGFzaGVk", &[("TR_t", mic())]));
        router.note_mid("0", Some("PA_t|TR_t"));
        router.set_volume("@t:x", 0.5);
        assert!((router.audio_gain("0") - 1.0).abs() < f32::EPSILON);

        router.set_identity_users([("aGFzaGVk".to_owned(), "@t:x".to_owned())].into());

        assert!((router.audio_gain("0") - 0.5).abs() < f32::EPSILON);
    }

    #[test]
    fn a_hashed_identitys_share_audio_is_heard_when_its_user_is_watched() {
        let router = RemoteVideoRouter::default();
        router.set_identity_users([("aGFzaGVk".to_owned(), "@t:x".to_owned())].into());
        router.note_participant(&participant(
            "PA_t",
            "aGFzaGVk",
            &[("TR_s", screen()), ("TR_sa", share_audio())],
        ));
        router.note_mid("0", Some("PA_t|TR_sa"));

        router.set_share_audio_heard("@t:x", true);

        assert!((router.audio_gain("0") - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn audio_of_an_unknown_owner_plays_at_full_volume() {
        let router = RemoteVideoRouter::default();
        router.set_volume("@a:x", 0.0);
        router.note_mid("0", Some("PA_a|TR_a"));

        assert!((router.audio_gain("0") - 1.0).abs() < f32::EPSILON);
        assert!((router.audio_gain("9") - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn share_audio_is_silent_until_its_share_is_watched() {
        let router = RemoteVideoRouter::default();
        router.note_participant(&participant(
            "PA_a",
            "@a:x:A",
            &[("TR_s", screen()), ("TR_sa", share_audio())],
        ));
        router.note_mid("0", Some("PA_a|TR_sa"));
        assert!(router.audio_gain("0").abs() < f32::EPSILON);

        router.set_share_audio_heard("@a:x", true);
        assert!((router.audio_gain("0") - 1.0).abs() < f32::EPSILON);

        router.set_share_audio_heard("@a:x", false);
        assert!(router.audio_gain("0").abs() < f32::EPSILON);
    }

    #[test]
    fn share_audio_follows_its_own_volume_not_the_voice() {
        let router = RemoteVideoRouter::default();
        router.note_participant(&participant(
            "PA_a",
            "@a:x:A",
            &[("TR_a", mic()), ("TR_sa", share_audio())],
        ));
        router.note_mid("0", Some("PA_a|TR_a"));
        router.note_mid("1", Some("PA_a|TR_sa"));
        router.set_share_audio_heard("@a:x", true);

        router.set_volume("@a:x", 0.5);
        router.set_share_volume("@a:x", 1.5);

        assert!((router.audio_gain("0") - 0.5).abs() < f32::EPSILON);
        assert!((router.audio_gain("1") - 1.5).abs() < f32::EPSILON);
    }

    #[test]
    fn a_volume_that_is_not_a_number_resets_to_full() {
        let router = RemoteVideoRouter::default();
        router.note_participant(&participant("PA_a", "@a:x:A", &[("TR_a", mic())]));
        router.note_mid("0", Some("PA_a|TR_a"));

        router.set_volume("@a:x", f32::NAN);
        assert!((router.audio_gain("0") - 1.0).abs() < f32::EPSILON);
        router.set_volume("@a:x", -2.0);
        assert!(router.audio_gain("0").abs() < f32::EPSILON);
    }

    #[test]
    fn sharers_are_participants_with_an_unmuted_screen_track() {
        let router = RemoteVideoRouter::default();
        let a = participant(
            "PA_a",
            "@a:x:A",
            &[("TR_ac", camera()), ("TR_as", screen())],
        );
        router.note_participant(&a);
        router.note_participant(&participant("PA_b", "@b:x:B", &[("TR_bc", camera())]));
        assert_eq!(router.screen_sharers(), vec!["@a:x:A".to_owned()]);

        router.note_participant(&muted(a.clone(), "TR_as"));
        assert!(router.screen_sharers().is_empty());

        router.note_participant(&a);
        assert_eq!(router.screen_sharers(), vec!["@a:x:A".to_owned()]);
        router.note_participant(&participant("PA_a", "@a:x:A", &[("TR_ac", camera())]));
        assert!(router.screen_sharers().is_empty());

        router.note_participant(&a);
        router.forget_participant(&a);
        assert!(router.screen_sharers().is_empty());
    }

    #[test]
    fn camera_senders_are_participants_with_an_unmuted_camera_track() {
        let router = RemoteVideoRouter::default();
        let a = participant("PA_a", "@a:x:A", &[("TR_ac", camera()), ("TR_am", mic())]);
        router.note_participant(&a);
        router.note_participant(&participant("PA_b", "@b:x:B", &[("TR_bs", screen())]));
        assert_eq!(router.camera_senders(), vec!["@a:x:A".to_owned()]);

        // Turned off by muting the track, as Element Call does.
        router.note_participant(&muted(a.clone(), "TR_ac"));
        assert!(router.camera_senders().is_empty());

        router.note_participant(&a);
        assert_eq!(router.camera_senders(), vec!["@a:x:A".to_owned()]);

        // Turned off by unpublishing the track.
        router.note_participant(&participant("PA_a", "@a:x:A", &[("TR_am", mic())]));
        assert!(router.camera_senders().is_empty());

        // Back on as a new track.
        router.note_participant(&participant("PA_a", "@a:x:A", &[("TR_ac2", camera())]));
        assert_eq!(router.camera_senders(), vec!["@a:x:A".to_owned()]);

        router.forget_participant(&a);
        assert!(router.camera_senders().is_empty());
    }

    #[test]
    fn microphone_senders_are_participants_with_an_unmuted_microphone_track() {
        let router = RemoteVideoRouter::default();
        let a = participant("PA_a", "@a:x:A", &[("TR_ac", camera()), ("TR_am", mic())]);
        router.note_participant(&a);
        // Joined without ever publishing a microphone, as Element Call does when it joins muted.
        router.note_participant(&participant("PA_b", "@b:x:B", &[("TR_bc", camera())]));
        assert_eq!(router.microphone_senders(), vec!["@a:x:A".to_owned()]);

        // Muted the way Element Call mutes: the track stays, flagged muted.
        router.note_participant(&muted(a.clone(), "TR_am"));
        assert!(router.microphone_senders().is_empty());

        router.note_participant(&a);
        assert_eq!(router.microphone_senders(), vec!["@a:x:A".to_owned()]);

        // Muted the way Photon mutes: the track is unpublished.
        router.note_participant(&participant("PA_a", "@a:x:A", &[("TR_ac", camera())]));
        assert!(router.microphone_senders().is_empty());

        router.note_participant(&participant("PA_b", "@b:x:B", &[("TR_bm", mic())]));
        assert_eq!(router.microphone_senders(), vec!["@b:x:B".to_owned()]);
        router.forget_participant(&participant("PA_b", "@b:x:B", &[]));
        assert!(router.microphone_senders().is_empty());
    }

    #[test]
    fn audio_frames_never_reach_a_video_slot() {
        let router = RemoteVideoRouter::default();
        router.note_participant(&participant("PA_a", "@a:x:A", &[("TR_a", mic())]));
        router.note_mid("0", Some("PA_a|TR_a"));

        assert!(!router.route("0", frame(1)));
    }

    fn changes(router: &RemoteVideoRouter) -> Vec<(bool, Vec<String>)> {
        router
            .share_subscription_changes()
            .into_iter()
            .map(|update| (update.subscribe, update.track_sids))
            .collect()
    }

    fn sids(sids: &[&str]) -> Vec<String> {
        sids.iter().map(|sid| (*sid).to_owned()).collect()
    }

    #[test]
    fn an_unwatched_share_is_unsubscribed_once_and_voice_stays() {
        let router = RemoteVideoRouter::default();
        router.note_participant(&participant(
            "PA_a",
            "@a:x:A",
            &[
                ("TR_c", camera()),
                ("TR_m", mic()),
                ("TR_s", screen()),
                ("TR_sa", share_audio()),
            ],
        ));

        assert_eq!(changes(&router), vec![(false, sids(&["TR_s", "TR_sa"]))]);
        assert!(changes(&router).is_empty());
    }

    #[test]
    fn watching_a_share_subscribes_to_it_and_unwatching_drops_it_again() {
        let router = RemoteVideoRouter::default();
        router.note_participant(&participant(
            "PA_a",
            "@a:x:A",
            &[("TR_s", screen()), ("TR_sa", share_audio())],
        ));
        let _ = changes(&router);

        router.set_share_audio_heard("@a:x", true);
        assert_eq!(changes(&router), vec![(true, sids(&["TR_s", "TR_sa"]))]);
        assert!(changes(&router).is_empty());

        router.set_share_audio_heard("@a:x", false);
        assert_eq!(changes(&router), vec![(false, sids(&["TR_s", "TR_sa"]))]);
    }

    #[test]
    fn a_share_watched_before_it_starts_is_never_unsubscribed() {
        let router = RemoteVideoRouter::default();
        router.set_share_audio_heard("@a:x", true);
        router.note_participant(&participant("PA_a", "@a:x:A", &[("TR_s", screen())]));

        assert!(changes(&router).is_empty());
    }

    #[test]
    fn each_new_share_track_is_unsubscribed_and_ended_ones_are_forgotten() {
        let router = RemoteVideoRouter::default();
        router.note_participant(&participant("PA_a", "@a:x:A", &[("TR_s1", screen())]));
        router.note_participant(&participant("PA_b", "@b:x:B", &[("TR_b", screen())]));
        assert_eq!(changes(&router), vec![(false, sids(&["TR_b", "TR_s1"]))]);

        router.note_participant(&participant("PA_a", "@a:x:A", &[]));
        router.forget_participant(&participant("PA_b", "@b:x:B", &[]));
        assert!(changes(&router).is_empty());

        router.note_participant(&participant("PA_a", "@a:x:A", &[("TR_s2", screen())]));
        assert_eq!(changes(&router), vec![(false, sids(&["TR_s2"]))]);
    }
}
