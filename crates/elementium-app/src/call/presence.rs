//! Whether the open room already has a call going, and who is in it.
//!
//! [`CallPresence`] is the UI's copy of that answer. It is written by the feed in
//! [`super::presence_feed`] and read by the join hint. This file has no I/O so it builds on every
//! target; a target without a feed keeps the default, which says nobody is in a call.

use bevy::prelude::*;
use elementium_platform::call_media::ParticipantId;

/// The people in the call of `room_id`, other than this device.
#[derive(Resource, Debug, Default, Clone, PartialEq, Eq)]
pub struct CallPresence {
    pub room_id: Option<String>,
    pub people: usize,
}

impl CallPresence {
    /// How many people are in a call in `room_id`. Zero for any other room, so a reading that
    /// arrives after the user switched rooms is never shown against the wrong one.
    #[must_use]
    pub fn people_in(&self, room_id: &str) -> usize {
        if self.room_id.as_deref() == Some(room_id) {
            self.people
        } else {
            0
        }
    }
}

/// Distinct people among `devices`. Decided overnight, review: a person with two devices in the
/// call counts once; the hint says "people", not "devices".
#[must_use]
pub fn people(devices: &[ParticipantId]) -> usize {
    let mut users: Vec<&str> = devices.iter().map(|d| d.user_id.as_str()).collect();
    users.sort_unstable();
    users.dedup();
    users.len()
}

/// What the join hint says for a room with `people` in its call, naming the chord `keys` that
/// joins; with no chord bound it says only whether a call is going.
#[must_use]
pub fn hint_text(people: usize, keys: Option<&str>) -> String {
    let going = match people {
        0 => None,
        1 => Some("Call in progress \u{b7} 1 person".to_owned()),
        n => Some(format!("Call in progress \u{b7} {n} people")),
    };
    match (going, keys) {
        (None, Some(keys)) => format!("{keys} to start a call"),
        (None, None) => "No call yet".to_owned(),
        (Some(going), Some(keys)) => format!("{going} \u{2014} {keys} to join"),
        (Some(going), None) => going,
    }
}
