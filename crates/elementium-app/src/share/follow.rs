//! "Follow active tab": move share audio to whichever stream of the shared application is
//! playing (decided, review: off by default).
//!
//! The policy only reads what the backend reports ([`StreamActivity`]) and the time, so it is
//! tested without a sound server. It never leaves the application the share started on, and it
//! only picks streams the backend listed, so the backend's echo rules (never our own playback,
//! never a virtual or effect output) hold here too.
//!
//! "Playing" is the backend's word for it; `PipeWire` reports a corked or paused stream as not
//! running. A stream that runs but is silent (a muted video) still counts as playing: telling
//! those apart would mean capturing tabs nobody picked.

use std::collections::HashMap;
use std::time::Duration;

use elementium_platform::{AudioScope, StreamActivity};

/// How long the followed stream may be stopped before the share moves on. Long enough to ride
/// out the gap between two tracks of a playlist.
pub const STOPPED_HOLD: Duration = Duration::from_secs(2);

/// How long a newly playing stream must keep playing before the share moves to it. About two
/// polls of the call loop, so one blip of a notification sound does not take the share.
pub const STARTED_HOLD: Duration = Duration::from_secs(1);

/// Why the share moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwitchReason {
    /// Another stream of the application started playing after the followed one.
    Started,
    /// The followed stream stopped, or went away, and another is playing.
    Stopped,
}

/// A move the policy asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Switch {
    pub to: AudioScope,
    pub reason: SwitchReason,
}

/// What the policy remembers between polls.
#[derive(Debug, Default)]
pub struct Follower {
    /// Stream key -> when it was first seen playing in this run of playing.
    playing_since: HashMap<String, Duration>,
    /// Since when the followed stream has not been playing.
    stopped_since: Option<Duration>,
    /// The application the followed stream belongs to, kept for when that stream is gone.
    application: Option<String>,
}

impl Follower {
    /// Forget everything, for a new share or a new pick.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// One poll: `current` is what the share carries, `streams` what the backend reports now.
    /// Returns the stream to move to, if any.
    pub fn observe(
        &mut self,
        current: &AudioScope,
        streams: &[StreamActivity],
        now: Duration,
    ) -> Option<Switch> {
        let AudioScope::Application {
            stream: Some(current_key),
            ..
        } = current
        else {
            self.reset();
            return None;
        };
        self.playing_since.retain(|key, _| {
            streams
                .iter()
                .any(|s| s.playing && key_of(&s.scope) == Some(key))
        });
        for stream in streams.iter().filter(|s| s.playing) {
            if let Some(key) = key_of(&stream.scope) {
                self.playing_since.entry(key.to_owned()).or_insert(now);
            }
        }
        let followed = streams
            .iter()
            .find(|s| key_of(&s.scope) == Some(current_key));
        if let Some(followed) = followed {
            self.application = Some(followed.application.clone());
        }
        let application = self.application.as_deref()?;
        let since = |scope: &AudioScope| self.playing_since.get(key_of(scope)?).copied();
        let siblings = streams.iter().filter(|s| {
            s.playing
                && s.application == application
                && key_of(&s.scope).is_some_and(|key| key != current_key)
        });

        let (candidates, reason): (Vec<_>, _) = if followed.is_some_and(|s| s.playing) {
            self.stopped_since = None;
            let current_since = self.playing_since.get(current_key).copied()?;
            let newer = siblings.filter(|s| since(&s.scope).is_some_and(|t| t > current_since));
            (newer.collect(), SwitchReason::Started)
        } else {
            let stopped_since = *self.stopped_since.get_or_insert(now);
            if now.saturating_sub(stopped_since) < STOPPED_HOLD {
                return None;
            }
            (siblings.collect(), SwitchReason::Stopped)
        };
        let to = candidates
            .into_iter()
            .filter_map(|s| Some((since(&s.scope)?, s)))
            .filter(|(t, _)| now.saturating_sub(*t) >= STARTED_HOLD)
            .max_by_key(|(t, _)| *t)
            .map(|(_, s)| s.scope.clone())?;
        self.stopped_since = None;
        Some(Switch { to, reason })
    }
}

/// The backend's key for one stream, when the scope names one.
#[must_use]
pub fn key_of(scope: &AudioScope) -> Option<&str> {
    match scope {
        AudioScope::Application {
            stream: Some(key), ..
        } => Some(key),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BROWSER: &str = "pid-7";

    fn scope(key: &str) -> AudioScope {
        AudioScope::Application {
            name: format!("Browser: tab {key}"),
            stream: Some(key.to_owned()),
        }
    }

    fn stream(key: &str, playing: bool) -> StreamActivity {
        StreamActivity {
            scope: scope(key),
            application: BROWSER.to_owned(),
            playing,
        }
    }

    fn other_app(key: &str, playing: bool) -> StreamActivity {
        StreamActivity {
            application: "pid-8".to_owned(),
            ..stream(key, playing)
        }
    }

    const fn secs(s: u64) -> Duration {
        Duration::from_secs(s)
    }

    /// Polls once a second from `from` to `to` inclusive and returns the first switch.
    fn poll(
        follower: &mut Follower,
        current: &AudioScope,
        streams: &[StreamActivity],
        from: u64,
        to: u64,
    ) -> Option<(u64, Switch)> {
        (from..=to).find_map(|t| {
            follower
                .observe(current, streams, secs(t))
                .map(|switch| (t, switch))
        })
    }

    #[test]
    fn the_followed_stream_playing_alone_stays() {
        let mut f = Follower::default();
        let streams = [stream("1", true), stream("2", false)];
        assert_eq!(poll(&mut f, &scope("1"), &streams, 0, 10), None);
    }

    #[test]
    fn streams_already_playing_when_follow_starts_do_not_take_the_share() {
        let mut f = Follower::default();
        let streams = [stream("1", true), stream("2", true)];
        assert_eq!(poll(&mut f, &scope("1"), &streams, 0, 10), None);
    }

    #[test]
    fn a_tab_that_starts_playing_takes_the_share_after_the_start_hold() {
        let mut f = Follower::default();
        let current = scope("1");
        assert_eq!(
            poll(
                &mut f,
                &current,
                &[stream("1", true), stream("2", false)],
                0,
                3
            ),
            None
        );
        let both = [stream("1", true), stream("2", true)];
        assert_eq!(
            f.observe(&current, &both, secs(4)),
            None,
            "one poll is not enough"
        );
        assert_eq!(
            f.observe(&current, &both, secs(5)),
            Some(Switch {
                to: scope("2"),
                reason: SwitchReason::Started
            })
        );
    }

    #[test]
    fn a_blip_shorter_than_the_start_hold_is_ignored() {
        let mut f = Follower::default();
        let current = scope("1");
        f.observe(&current, &[stream("1", true)], secs(0));
        f.observe(&current, &[stream("1", true), stream("2", true)], secs(1));
        assert_eq!(
            poll(
                &mut f,
                &current,
                &[stream("1", true), stream("2", false)],
                2,
                10
            ),
            None
        );
    }

    #[test]
    fn a_stopped_stream_hands_over_to_a_playing_one_after_the_stopped_hold() {
        let mut f = Follower::default();
        let current = scope("1");
        f.observe(&current, &[stream("1", true), stream("2", true)], secs(0));
        let stopped = [stream("1", false), stream("2", true)];
        assert_eq!(
            poll(&mut f, &current, &stopped, 1, 10),
            Some((
                3,
                Switch {
                    to: scope("2"),
                    reason: SwitchReason::Stopped
                }
            ))
        );
    }

    #[test]
    fn a_gap_shorter_than_the_stopped_hold_keeps_the_stream() {
        let mut f = Follower::default();
        let current = scope("1");
        f.observe(&current, &[stream("1", true), stream("2", true)], secs(0));
        f.observe(&current, &[stream("1", false), stream("2", true)], secs(1));
        assert_eq!(
            poll(
                &mut f,
                &current,
                &[stream("1", true), stream("2", true)],
                2,
                10
            ),
            None
        );
    }

    #[test]
    fn a_stream_that_went_away_hands_over_too() {
        let mut f = Follower::default();
        let current = scope("1");
        f.observe(&current, &[stream("1", true), stream("2", true)], secs(0));
        assert_eq!(
            poll(&mut f, &current, &[stream("2", true)], 1, 10).map(|(t, s)| (t, s.reason)),
            Some((3, SwitchReason::Stopped))
        );
    }

    #[test]
    fn a_stopped_stream_with_nothing_else_playing_stays() {
        let mut f = Follower::default();
        let current = scope("1");
        f.observe(&current, &[stream("1", true)], secs(0));
        assert_eq!(
            poll(
                &mut f,
                &current,
                &[stream("1", false), stream("2", false)],
                1,
                10
            ),
            None
        );
    }

    #[test]
    fn another_applications_stream_is_never_followed() {
        let mut f = Follower::default();
        let current = scope("1");
        f.observe(&current, &[stream("1", true)], secs(0));
        assert_eq!(
            poll(
                &mut f,
                &current,
                &[stream("1", true), other_app("9", true)],
                1,
                10
            ),
            None
        );
        assert_eq!(
            poll(
                &mut f,
                &current,
                &[stream("1", false), other_app("9", true)],
                11,
                20
            ),
            None
        );
    }

    #[test]
    fn of_several_new_tabs_that_have_held_the_newest_wins() {
        let mut f = Follower::default();
        let current = scope("1");
        let ms = Duration::from_millis;
        f.observe(&current, &[stream("1", true)], ms(0));
        f.observe(&current, &[stream("1", true), stream("2", true)], ms(1000));
        let all = [stream("1", true), stream("2", true), stream("3", true)];
        assert_eq!(f.observe(&current, &all, ms(1500)), None);
        assert_eq!(
            f.observe(&current, &all, ms(2500)).map(|s| s.to),
            Some(scope("3"))
        );
    }

    #[test]
    fn a_new_tab_still_inside_its_start_hold_does_not_block_one_that_has_held() {
        let mut f = Follower::default();
        let current = scope("1");
        f.observe(&current, &[stream("1", true)], secs(0));
        f.observe(&current, &[stream("1", true), stream("2", true)], secs(1));
        let all = [stream("1", true), stream("2", true), stream("3", true)];
        assert_eq!(
            f.observe(&current, &all, secs(2)).map(|s| s.to),
            Some(scope("2"))
        );
    }

    #[test]
    fn after_a_switch_the_old_stream_does_not_pull_the_share_back() {
        let mut f = Follower::default();
        f.observe(&scope("1"), &[stream("1", true)], secs(0));
        let both = [stream("1", true), stream("2", true)];
        let switched = poll(&mut f, &scope("1"), &both, 1, 10);
        assert!(switched.is_some(), "the new tab never took the share");
        let Some((t, switch)) = switched else { return };
        assert_eq!(poll(&mut f, &switch.to, &both, t + 1, t + 20), None);
    }

    #[test]
    fn a_reloaded_tab_is_a_new_stream() {
        let mut f = Follower::default();
        f.observe(
            &scope("1"),
            &[stream("1", true), stream("2", true)],
            secs(0),
        );
        f.observe(&scope("1"), &[stream("1", true)], secs(1));
        assert_eq!(
            poll(
                &mut f,
                &scope("1"),
                &[stream("1", true), stream("3", true)],
                2,
                10
            )
            .map(|(_, s)| s.to),
            Some(scope("3"))
        );
    }

    #[test]
    fn no_audio_or_a_scope_without_a_stream_key_is_left_alone() {
        let mut f = Follower::default();
        let streams = [stream("1", false), stream("2", true)];
        assert_eq!(poll(&mut f, &AudioScope::NoAudio, &streams, 0, 10), None);
        let by_name = AudioScope::Application {
            name: "Browser".into(),
            stream: None,
        };
        assert_eq!(poll(&mut f, &by_name, &streams, 0, 10), None);
    }
}
