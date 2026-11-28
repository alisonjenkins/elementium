//! How the other people in the call play: each one's volume, and whose screen share is
//! watched.
//!
//! A remote screen share is opt in. Its tile stays hidden and its audio silent until the user
//! asks to watch it, and a share that ends is forgotten, so the next one is opt in again.
//! Volume is per Matrix user, so every device of theirs follows it, and lasts for the call.
//! A share's audio has a volume of its own, apart from the sharer's voice.

use std::collections::{BTreeMap, BTreeSet};

use bevy::prelude::*;
use elementium_platform::call_media::TrackKind;

use super::tiles::TileTrack;

/// The volume a user plays at until changed, as a percentage.
pub const FULL_VOLUME_PERCENT: u16 = 100;

/// The loudest a user can be set to. Gain is applied before the mixer clamps each sample to
/// full scale, so a loud voice past 100% clips; twice as loud is where that stays tolerable.
pub const MAX_VOLUME_PERCENT: u16 = 200;

/// One step of the volume buttons.
pub const VOLUME_STEP_PERCENT: u16 = 25;

/// What the call's remote playback is set to, kept across media sessions so a reconnect puts
/// it back.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemotePlayback {
    /// User id -> volume percent, for users not at [`FULL_VOLUME_PERCENT`].
    volumes: BTreeMap<String, u16>,
    /// User ids whose screen share is watched.
    watching: BTreeSet<String>,
    /// User id -> screen-share audio volume percent, for users not at
    /// [`FULL_VOLUME_PERCENT`].
    share_volumes: BTreeMap<String, u16>,
}

impl RemotePlayback {
    /// Sets `user_id`'s volume, clamped to [`MAX_VOLUME_PERCENT`], and returns what it was set
    /// to.
    pub fn set_volume(&mut self, user_id: &str, percent: u16) -> u16 {
        set_percent(&mut self.volumes, user_id, percent)
    }

    /// `user_id`'s volume percent.
    #[must_use]
    pub fn volume(&self, user_id: &str) -> u16 {
        percent_of(&self.volumes, user_id)
    }

    /// Every user not at full volume, with their percent.
    pub fn volumes(&self) -> impl Iterator<Item = (&str, u16)> {
        entries(&self.volumes)
    }

    /// Sets the volume of `user_id`'s screen-share audio, clamped to [`MAX_VOLUME_PERCENT`],
    /// and returns what it was set to.
    pub fn set_share_volume(&mut self, user_id: &str, percent: u16) -> u16 {
        set_percent(&mut self.share_volumes, user_id, percent)
    }

    /// `user_id`'s screen-share audio volume percent.
    #[must_use]
    pub fn share_volume(&self, user_id: &str) -> u16 {
        percent_of(&self.share_volumes, user_id)
    }

    /// Every user whose share audio is not at full volume, with its percent.
    pub fn share_volumes(&self) -> impl Iterator<Item = (&str, u16)> {
        entries(&self.share_volumes)
    }

    /// Records whether `user_id`'s share is watched; `false` when that changed nothing.
    pub fn set_watching(&mut self, user_id: &str, watched: bool) -> bool {
        if watched {
            self.watching.insert(user_id.to_owned())
        } else {
            self.watching.remove(user_id)
        }
    }

    #[must_use]
    pub fn is_watching(&self, user_id: &str) -> bool {
        self.watching.contains(user_id)
    }

    /// User ids whose share is watched, sorted.
    pub fn watching(&self) -> impl Iterator<Item = &str> {
        self.watching.iter().map(String::as_str)
    }

    /// Stops watching every user not in `sharing`, and returns who that was.
    pub fn forget_ended(&mut self, sharing: &[String]) -> Vec<String> {
        let ended: Vec<String> = self
            .watching
            .iter()
            .filter(|user| !sharing.contains(user))
            .cloned()
            .collect();
        for user in &ended {
            self.watching.remove(user);
        }
        ended
    }
}

fn set_percent(percents: &mut BTreeMap<String, u16>, user_id: &str, percent: u16) -> u16 {
    let percent = percent.min(MAX_VOLUME_PERCENT);
    if percent == FULL_VOLUME_PERCENT {
        percents.remove(user_id);
    } else {
        percents.insert(user_id.to_owned(), percent);
    }
    percent
}

fn percent_of(percents: &BTreeMap<String, u16>, user_id: &str) -> u16 {
    percents
        .get(user_id)
        .copied()
        .unwrap_or(FULL_VOLUME_PERCENT)
}

fn entries(percents: &BTreeMap<String, u16>) -> impl Iterator<Item = (&str, u16)> {
    percents
        .iter()
        .map(|(user, percent)| (user.as_str(), *percent))
}

/// The gain a media session plays `percent` at.
#[must_use]
pub fn gain_of(percent: u16) -> f32 {
    f32::from(percent) / f32::from(FULL_VOLUME_PERCENT)
}

/// What the Bevy side shows of remote playback.
#[derive(Resource, Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoteMedia {
    /// User ids of the other people sharing a screen now, sorted.
    pub sharing: Vec<String>,
    /// User ids whose share is watched, sorted.
    pub watching: Vec<String>,
    /// User id -> volume percent, for users not at [`FULL_VOLUME_PERCENT`], sorted.
    pub volumes: Vec<(String, u16)>,
    /// User id -> screen-share audio volume percent, for users not at
    /// [`FULL_VOLUME_PERCENT`], sorted.
    pub share_volumes: Vec<(String, u16)>,
}

impl RemoteMedia {
    #[must_use]
    pub fn new(sharing: Vec<String>, playback: &RemotePlayback) -> Self {
        Self {
            sharing,
            watching: playback.watching().map(str::to_owned).collect(),
            volumes: owned(playback.volumes()),
            share_volumes: owned(playback.share_volumes()),
        }
    }

    #[must_use]
    pub fn is_sharing(&self, user_id: &str) -> bool {
        self.sharing.iter().any(|user| user == user_id)
    }

    #[must_use]
    pub fn is_watching(&self, user_id: &str) -> bool {
        self.watching.iter().any(|user| user == user_id)
    }

    /// `user_id`'s volume percent.
    #[must_use]
    pub fn volume(&self, user_id: &str) -> u16 {
        listed_percent(&self.volumes, user_id)
    }

    /// `user_id`'s screen-share audio volume percent.
    #[must_use]
    pub fn share_volume(&self, user_id: &str) -> u16 {
        listed_percent(&self.share_volumes, user_id)
    }
}

fn owned<'a>(entries: impl Iterator<Item = (&'a str, u16)>) -> Vec<(String, u16)> {
    entries
        .map(|(user, percent)| (user.to_owned(), percent))
        .collect()
}

fn listed_percent(percents: &[(String, u16)], user_id: &str) -> u16 {
    percents
        .iter()
        .find(|(user, _)| user == user_id)
        .map_or(FULL_VOLUME_PERCENT, |(_, percent)| *percent)
}

/// `tracks` without the remote screen shares nobody chose to watch. Our own share's preview
/// always shows.
#[must_use]
pub fn visible_tiles(tracks: Vec<TileTrack>, playback: &RemotePlayback) -> Vec<TileTrack> {
    tracks
        .into_iter()
        .filter(|track| match (&track.participant, track.kind) {
            (Some(who), TrackKind::Screen) => playback.is_watching(&who.user_id),
            _ => true,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{
        FULL_VOLUME_PERCENT, MAX_VOLUME_PERCENT, RemoteMedia, RemotePlayback, gain_of,
        visible_tiles,
    };
    use crate::call::tiles::TileTrack;
    use elementium_platform::call_media::{FrameSlot, ParticipantId, TrackId, TrackKind};

    fn track(id: &str, kind: TrackKind, user: Option<&str>) -> TileTrack {
        TileTrack {
            track_id: TrackId(id.to_owned()),
            kind,
            participant: user.map(|user| ParticipantId {
                user_id: user.to_owned(),
                device_id: "D".to_owned(),
            }),
            slot: FrameSlot::default(),
        }
    }

    fn ids(tracks: &[TileTrack]) -> Vec<&str> {
        tracks.iter().map(|t| t.track_id.0.as_str()).collect()
    }

    #[test]
    fn a_remote_share_shows_only_once_watched() {
        let tracks = vec![
            track("own-screen", TrackKind::Screen, None),
            track("b-camera", TrackKind::Camera, Some("@b:x")),
            track("b-screen", TrackKind::Screen, Some("@b:x")),
            track("c-screen", TrackKind::Screen, Some("@c:x")),
        ];
        let mut playback = RemotePlayback::default();
        assert_eq!(
            ids(&visible_tiles(tracks.clone(), &playback)),
            ["own-screen", "b-camera"]
        );

        playback.set_watching("@b:x", true);
        assert_eq!(
            ids(&visible_tiles(tracks, &playback)),
            ["own-screen", "b-camera", "b-screen"]
        );
    }

    #[test]
    fn an_ended_share_is_opt_in_again() {
        let mut playback = RemotePlayback::default();
        playback.set_watching("@b:x", true);
        playback.set_watching("@c:x", true);

        let ended = playback.forget_ended(&["@c:x".to_owned()]);

        assert_eq!(ended, ["@b:x"]);
        assert!(!playback.is_watching("@b:x"));
        assert!(playback.is_watching("@c:x"));
    }

    #[test]
    fn volume_clamps_and_full_volume_is_not_stored() {
        let mut playback = RemotePlayback::default();
        assert_eq!(playback.set_volume("@b:x", 500), MAX_VOLUME_PERCENT);
        assert_eq!(playback.set_volume("@c:x", 50), 50);
        assert_eq!(playback.volume("@d:x"), FULL_VOLUME_PERCENT);

        playback.set_volume("@b:x", FULL_VOLUME_PERCENT);

        let media = RemoteMedia::new(Vec::new(), &playback);
        assert_eq!(media.volumes, [("@c:x".to_owned(), 50)]);
        assert_eq!(media.volume("@b:x"), FULL_VOLUME_PERCENT);
    }

    #[test]
    fn share_volume_is_apart_from_the_voice() {
        let mut playback = RemotePlayback::default();
        playback.set_volume("@b:x", 50);
        assert_eq!(playback.set_share_volume("@b:x", 500), MAX_VOLUME_PERCENT);

        let media = RemoteMedia::new(Vec::new(), &playback);
        assert_eq!(media.volume("@b:x"), 50);
        assert_eq!(media.share_volume("@b:x"), MAX_VOLUME_PERCENT);
        assert_eq!(media.share_volume("@c:x"), FULL_VOLUME_PERCENT);

        playback.set_share_volume("@b:x", FULL_VOLUME_PERCENT);
        assert_eq!(playback.share_volumes().count(), 0);
    }

    #[test]
    fn percent_maps_to_gain() {
        assert!((gain_of(150) - 1.5).abs() < f32::EPSILON);
        assert!(gain_of(0).abs() < f32::EPSILON);
    }
}
