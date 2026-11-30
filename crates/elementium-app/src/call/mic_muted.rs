//! Who in the held call has their microphone off, so each tile can say so.
//!
//! The media reports who is sending microphone audio ([`MediaSession::microphone_senders`]);
//! a member it leaves out is muted, however they muted: Element Call keeps the track and
//! flags it muted, Photon unpublishes it, and a client that joins muted never publishes one.
//! This device's own microphone is known from its controls, not from the SFU.
//!
//! [`MediaSession::microphone_senders`]: elementium_platform::call_media::MediaSession::microphone_senders

use bevy::prelude::*;
use elementium_platform::call_media::ParticipantId;

use super::members::CallMembers;

/// The users in the held call with no microphone on, sorted. Kept apart from
/// [`CallMembers`] so a mute restyles the tiles without rebuilding them.
#[derive(Resource, Debug, Default, Clone, PartialEq, Eq)]
pub struct MicMuted(Vec<String>);

impl MicMuted {
    /// Sorted and without repeats, so two readings of the same users compare equal.
    #[must_use]
    pub fn new(mut users: Vec<String>) -> Self {
        users.sort();
        users.dedup();
        Self(users)
    }

    /// Who of `members` is muted: a person is muted when none of their devices in the call
    /// sends a microphone. `own_live` is whether this device's microphone is on. `senders` is
    /// what the media reports for the other devices; `None` when it cannot tell, and then
    /// only this device's own state counts.
    #[must_use]
    pub fn of(members: &CallMembers, senders: Option<&[ParticipantId]>, own_live: bool) -> Self {
        let mut devices: Vec<(&ParticipantId, bool)> = Vec::new();
        if let Some(own) = &members.own {
            devices.push((own, own_live));
        }
        if let Some(senders) = senders {
            devices.extend(
                members
                    .others
                    .iter()
                    .map(|other| (other, senders.contains(other))),
            );
        }
        let users = devices
            .iter()
            .filter(|(device, _)| {
                !devices
                    .iter()
                    .any(|(other, live)| *live && other.user_id == device.user_id)
            })
            .map(|(device, _)| device.user_id.clone())
            .collect();
        Self::new(users)
    }

    #[must_use]
    pub fn users(&self) -> &[String] {
        &self.0
    }

    /// Whether `user_id` is in the call with their microphone off.
    #[must_use]
    pub fn user_is_muted(&self, user_id: &str) -> bool {
        self.0.iter().any(|user| user == user_id)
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

    fn members(others: &[ParticipantId]) -> CallMembers {
        CallMembers {
            own: Some(id("@me:x.test", "OWN")),
            others: others.to_vec(),
        }
    }

    #[test]
    fn a_member_the_media_does_not_hear_is_muted() {
        let (a, b) = (id("@a:x.test", "A1"), id("@b:x.test", "B1"));
        let muted = MicMuted::of(&members(&[a.clone(), b]), Some(&[a]), true);
        assert_eq!(muted.users(), ["@b:x.test"]);
        assert!(muted.user_is_muted("@b:x.test"));
        assert!(!muted.user_is_muted("@a:x.test"));
        assert!(!muted.user_is_muted("@me:x.test"));
    }

    #[test]
    fn this_device_is_muted_from_its_own_controls() {
        let muted = MicMuted::of(&members(&[]), Some(&[]), false);
        assert_eq!(muted.users(), ["@me:x.test"]);
    }

    #[test]
    fn a_person_with_one_device_still_on_is_not_muted() {
        let (a1, a2) = (id("@a:x.test", "A1"), id("@a:x.test", "A2"));
        let muted = MicMuted::of(&members(&[a1.clone(), a2]), Some(&[a1]), true);
        assert!(muted.users().is_empty());

        // This user's other device counts for them too.
        let mine = id("@me:x.test", "PHONE");
        let muted = MicMuted::of(&members(std::slice::from_ref(&mine)), Some(&[mine]), false);
        assert!(muted.users().is_empty());
    }

    #[test]
    fn media_that_cannot_tell_shows_only_this_device() {
        let a = id("@a:x.test", "A1");
        assert!(
            MicMuted::of(&members(std::slice::from_ref(&a)), None, true)
                .users()
                .is_empty()
        );
        assert_eq!(
            MicMuted::of(&members(&[a]), None, false).users(),
            ["@me:x.test"]
        );
    }

    #[test]
    fn no_call_mutes_nobody() {
        assert!(
            MicMuted::of(&CallMembers::default(), Some(&[]), false)
                .users()
                .is_empty()
        );
    }

    #[test]
    fn the_same_users_in_any_order_are_equal() {
        assert_eq!(
            MicMuted::new(vec![
                "@b:x".to_owned(),
                "@a:x".to_owned(),
                "@b:x".to_owned()
            ]),
            MicMuted::new(vec!["@a:x".to_owned(), "@b:x".to_owned()])
        );
    }
}
