//! Who is in the call this device holds: this device first, then everyone else subscribed to.
//!
//! [`CallMembers`] is the UI's copy, written by the call owner with the rest of the call's
//! status. Only the user id is known for a person, so that is what the lines show.

use bevy::prelude::*;
use elementium_platform::call_media::ParticipantId;

/// The people in the held call. Empty while there is no call.
#[derive(Resource, Debug, Default, Clone, PartialEq, Eq)]
pub struct CallMembers {
    pub own: Option<ParticipantId>,
    /// The other devices, in the order they were subscribed to.
    pub others: Vec<ParticipantId>,
}

impl CallMembers {
    /// One line per person, this user first and marked "(you)". A person with two devices in
    /// the call gets one line, as the join hint counts them.
    #[must_use]
    pub fn lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        let own_user = self.own.as_ref().map(|own| own.user_id.as_str());
        if let Some(user) = own_user {
            lines.push(format!("{user} (you)"));
        }
        let mut seen: Vec<&str> = Vec::new();
        for other in &self.others {
            let user = other.user_id.as_str();
            if Some(user) != own_user && !seen.contains(&user) {
                seen.push(user);
                lines.push(user.to_owned());
            }
        }
        lines
    }
}

/// Who in the held call is speaking now, as the media reports it. Kept apart from
/// [`CallMembers`] so a speaker change restyles the chips without rebuilding them.
#[derive(Resource, Debug, Default, Clone, PartialEq, Eq)]
pub struct Speaking(Vec<ParticipantId>);

impl Speaking {
    /// Sorted and without repeats, so two reports of the same speakers compare equal.
    #[must_use]
    pub fn new(mut speakers: Vec<ParticipantId>) -> Self {
        speakers.sort_by(|a, b| (&a.user_id, &a.device_id).cmp(&(&b.user_id, &b.device_id)));
        speakers.dedup();
        Self(speakers)
    }

    #[must_use]
    pub fn participants(&self) -> &[ParticipantId] {
        &self.0
    }

    /// Whether any device of this user is speaking: the chips are one per person.
    #[must_use]
    pub fn user_is_speaking(&self, user_id: &str) -> bool {
        self.0.iter().any(|speaker| speaker.user_id == user_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(user: &str, device: &str) -> ParticipantId {
        ParticipantId {
            user_id: user.to_owned(),
            device_id: device.to_owned(),
        }
    }

    #[test]
    fn no_call_has_no_lines() {
        assert!(CallMembers::default().lines().is_empty());
    }

    #[test]
    fn this_user_comes_first_marked_you_even_alone() {
        let members = CallMembers {
            own: Some(id("@me:x.test", "D1")),
            others: vec![],
        };
        assert_eq!(members.lines(), ["@me:x.test (you)"]);
    }

    #[test]
    fn a_person_with_two_devices_is_one_line_and_own_other_device_is_not_repeated() {
        let members = CallMembers {
            own: Some(id("@me:x.test", "D1")),
            others: vec![
                id("@a:x.test", "A1"),
                id("@a:x.test", "A2"),
                id("@me:x.test", "D2"),
                id("@b:x.test", "B1"),
            ],
        };
        assert_eq!(
            members.lines(),
            ["@me:x.test (you)", "@a:x.test", "@b:x.test"]
        );
    }

    #[test]
    fn the_same_speakers_in_any_order_are_equal() {
        let one = Speaking::new(vec![id("@b:x.test", "B1"), id("@a:x.test", "A1")]);
        let two = Speaking::new(vec![
            id("@a:x.test", "A1"),
            id("@b:x.test", "B1"),
            id("@a:x.test", "A1"),
        ]);
        assert_eq!(one, two);
        assert_eq!(one.participants().len(), 2);
    }

    #[test]
    fn a_user_speaks_when_any_of_their_devices_does() {
        let speaking = Speaking::new(vec![id("@a:x.test", "A2")]);
        assert!(speaking.user_is_speaking("@a:x.test"));
        assert!(!speaking.user_is_speaking("@b:x.test"));
        assert!(!Speaking::default().user_is_speaking("@a:x.test"));
    }
}
