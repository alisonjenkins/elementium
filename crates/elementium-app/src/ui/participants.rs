//! What the controls on another person's call tile ask for: their voice and screen volume and
//! whether their screen is watched. The tile menu ([`super::tile_menu`]) offers them.

use crate::call::controls::CallControlRequest;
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

#[cfg(test)]
mod tests {
    use super::{ChipAction, chip_request};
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
    fn the_watch_control_toggles_watching_a_share() {
        let mut playback = RemotePlayback::default();
        let offered = RemoteMedia::new(vec![PEER.to_owned()], &playback);
        assert_eq!(
            chip_request(&offered, PEER, ChipAction::ToggleWatch),
            CallControlRequest::WatchShare {
                user_id: PEER.to_owned(),
                watched: true,
            }
        );

        playback.set_watching(PEER, true);
        let watched = RemoteMedia::new(vec![PEER.to_owned()], &playback);
        assert_eq!(
            chip_request(&watched, PEER, ChipAction::ToggleWatch),
            CallControlRequest::WatchShare {
                user_id: PEER.to_owned(),
                watched: false,
            }
        );
    }
}
