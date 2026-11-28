//! The participant list: who is in the call.
//!
//! Drawn on a texture-backed quad while a call is held. The names come from [`crate::call::members::CallMembers`]; this device is always first,
//! marked "(you)", whether or not its camera is on.

mod view;

pub use view::ParticipantsViewPlugin;

use crate::call::controls::{CallControlRequest, ControlsStatus};
use crate::call::remote::{MAX_VOLUME_PERCENT, RemoteMedia, VOLUME_STEP_PERCENT};

/// What a control on another person's chip asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChipAction {
    Quieter,
    Louder,
    ShareQuieter,
    ShareLouder,
    ToggleWatch,
}

/// The request a chip control sends for `user_id`, from what is known now.
#[must_use]
pub fn chip_request(remote: &RemoteMedia, user_id: &str, action: ChipAction) -> CallControlRequest {
    let user_id = user_id.to_owned();
    match action {
        ChipAction::Quieter => CallControlRequest::SetVolume {
            percent: quieter(remote.volume(&user_id)),
            user_id,
        },
        ChipAction::Louder => CallControlRequest::SetVolume {
            percent: louder(remote.volume(&user_id)),
            user_id,
        },
        ChipAction::ShareQuieter => CallControlRequest::SetShareVolume {
            percent: quieter(remote.share_volume(&user_id)),
            user_id,
        },
        ChipAction::ShareLouder => CallControlRequest::SetShareVolume {
            percent: louder(remote.share_volume(&user_id)),
            user_id,
        },
        ChipAction::ToggleWatch => CallControlRequest::WatchShare {
            watched: !remote.is_watching(&user_id),
            user_id,
        },
    }
}

const fn quieter(percent: u16) -> u16 {
    percent.saturating_sub(VOLUME_STEP_PERCENT)
}

fn louder(percent: u16) -> u16 {
    percent
        .saturating_add(VOLUME_STEP_PERCENT)
        .min(MAX_VOLUME_PERCENT)
}

/// The label of the watch control, when `user_id` is sharing.
#[must_use]
pub fn watch_label(remote: &RemoteMedia, user_id: &str) -> Option<&'static str> {
    if !remote.is_sharing(user_id) {
        return None;
    }
    Some(if remote.is_watching(user_id) {
        "Hide screen"
    } else {
        "Watch screen"
    })
}

/// The user id a member line names: its first word, so "(you)" is not part of it.
#[must_use]
pub fn line_user(line: &str) -> &str {
    line.split(' ').next().unwrap_or(line)
}

/// The small marks on this user's own chip: muted while the microphone is off, and what
/// else this device is sending. Only this device's state is known, so others get none.
#[must_use]
pub fn own_marks(controls: &ControlsStatus) -> Vec<&'static str> {
    let mut marks = Vec::new();
    if !controls.microphone_live {
        marks.push("Muted");
    }
    if controls.camera_live {
        marks.push("Camera");
    }
    if controls.screen_live {
        marks.push("Sharing");
    }
    marks
}

#[cfg(test)]
mod tests {
    use super::{ChipAction, chip_request, line_user, watch_label};
    use crate::call::controls::CallControlRequest;
    use crate::call::remote::{RemoteMedia, RemotePlayback};

    const PEER: &str = "@a:x.test";

    fn volume_sent(request: &CallControlRequest) -> Option<u16> {
        match request {
            CallControlRequest::SetVolume { percent, .. } => Some(*percent),
            _ => None,
        }
    }

    #[test]
    fn volume_steps_from_the_current_level_and_stops_at_the_ends() {
        let mut playback = RemotePlayback::default();
        let remote = RemoteMedia::new(Vec::new(), &playback);
        assert_eq!(
            volume_sent(&chip_request(&remote, PEER, ChipAction::Louder)),
            Some(125)
        );
        assert_eq!(
            volume_sent(&chip_request(&remote, PEER, ChipAction::Quieter)),
            Some(75)
        );

        playback.set_volume(PEER, 200);
        let remote = RemoteMedia::new(Vec::new(), &playback);
        assert_eq!(
            volume_sent(&chip_request(&remote, PEER, ChipAction::Louder)),
            Some(200)
        );

        playback.set_volume(PEER, 0);
        let remote = RemoteMedia::new(Vec::new(), &playback);
        assert_eq!(
            volume_sent(&chip_request(&remote, PEER, ChipAction::Quieter)),
            Some(0)
        );
    }

    #[test]
    fn share_volume_steps_apart_from_the_voice() {
        let mut playback = RemotePlayback::default();
        playback.set_volume(PEER, 50);
        playback.set_share_volume(PEER, 175);
        let remote = RemoteMedia::new(Vec::new(), &playback);

        assert_eq!(
            chip_request(&remote, PEER, ChipAction::ShareLouder),
            CallControlRequest::SetShareVolume {
                user_id: PEER.to_owned(),
                percent: 200,
            }
        );
        assert_eq!(
            chip_request(&remote, PEER, ChipAction::ShareQuieter),
            CallControlRequest::SetShareVolume {
                user_id: PEER.to_owned(),
                percent: 150,
            }
        );
    }

    #[test]
    fn the_watch_control_shows_only_for_a_share_and_toggles_it() {
        let mut playback = RemotePlayback::default();
        let quiet = RemoteMedia::new(Vec::new(), &playback);
        assert_eq!(watch_label(&quiet, PEER), None);

        let offered = RemoteMedia::new(vec![PEER.to_owned()], &playback);
        assert_eq!(watch_label(&offered, PEER), Some("Watch screen"));
        assert_eq!(
            chip_request(&offered, PEER, ChipAction::ToggleWatch),
            CallControlRequest::WatchShare {
                user_id: PEER.to_owned(),
                watched: true,
            }
        );

        playback.set_watching(PEER, true);
        let watched = RemoteMedia::new(vec![PEER.to_owned()], &playback);
        assert_eq!(watch_label(&watched, PEER), Some("Hide screen"));
        assert_eq!(
            chip_request(&watched, PEER, ChipAction::ToggleWatch),
            CallControlRequest::WatchShare {
                user_id: PEER.to_owned(),
                watched: false,
            }
        );
    }

    #[test]
    fn a_line_names_its_user_without_the_you_mark() {
        assert_eq!(line_user("@me:x.test (you)"), "@me:x.test");
        assert_eq!(line_user("@a:x.test"), "@a:x.test");
        assert_eq!(line_user(""), "");
    }
}
