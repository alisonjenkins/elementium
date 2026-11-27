//! Telling the user whose media cannot be shown (spec 009 edge case, US2).
//!
//! The platform reports a track it cannot show as [`UnsupportedMedia`]. [`notice_for`] turns
//! that into a [`UnsupportedNotice`] naming the participant and the reason, and
//! [`UnsupportedNotices`] holds the ones the call UI should render, once each.

use bevy::prelude::*;
use elementium_platform::call_media::{
    ParticipantId, TrackKind, UnsupportedMedia, UnsupportedReason,
};

/// One participant's media the user cannot see or hear, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsupportedNotice {
    pub participant: ParticipantId,
    /// What to call them: their display name, else their user id.
    pub who: String,
    pub track: TrackKind,
    pub reason: UnsupportedReason,
}

impl UnsupportedNotice {
    /// The sentence the UI shows.
    #[must_use]
    pub fn message(&self) -> String {
        let what = match self.track {
            TrackKind::Camera => "video",
            TrackKind::Screen => "screen share",
            TrackKind::Microphone => "audio",
            TrackKind::ScreenAudio => "screen share audio",
        };
        let why = match &self.reason {
            UnsupportedReason::Codec { codec } => {
                format!("it uses the {codec} codec, which Elementium cannot decode")
            }
            UnsupportedReason::Encryption { setting } => {
                format!(
                    "it uses the {setting} encryption setting, which Elementium does not support"
                )
            }
        };
        format!("Cannot show {}'s {what}: {why}.", self.who)
    }
}

/// The notice for `media`. `display_name` is the participant's name when known; an empty one
/// counts as unknown, and the user id stands in.
#[must_use]
pub fn notice_for(media: &UnsupportedMedia, display_name: Option<&str>) -> UnsupportedNotice {
    let who = display_name
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map_or_else(|| media.participant.user_id.clone(), str::to_owned);
    UnsupportedNotice {
        participant: media.participant.clone(),
        who,
        track: media.track,
        reason: media.reason.clone(),
    }
}

/// The notices the call UI shows, oldest first. The same participant, track and reason is
/// kept once however often the platform reports it.
#[derive(Resource, Debug, Default, Clone)]
pub struct UnsupportedNotices(Vec<UnsupportedNotice>);

impl UnsupportedNotices {
    /// Add `notice`; returns whether it was new.
    pub fn record(&mut self, notice: UnsupportedNotice) -> bool {
        let known = self.0.iter().any(|n| {
            n.participant == notice.participant
                && n.track == notice.track
                && n.reason == notice.reason
        });
        if !known {
            self.0.push(notice);
        }
        !known
    }

    #[must_use]
    pub fn notices(&self) -> &[UnsupportedNotice] {
        &self.0
    }

    /// Drop everything for `participant`, for when they leave or change their setup.
    pub fn clear_participant(&mut self, participant: &ParticipantId) {
        self.0.retain(|n| &n.participant != participant);
    }
}
