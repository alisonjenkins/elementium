//! Sound effects: a sound when someone joins or leaves the call, and when someone mentions you.
//!
//! Any feature asks for a sound by writing [`PlaySound`]. [`SoundsPlugin`] checks it against the
//! user's [`SoundPrefs`], drops a repeat that comes too soon after the same sound, and hands the
//! clip to the platform's [`SoundOutput`] through [`SoundBackend`]. Without a back-end (the
//! browser build today, and headless tests) nothing plays.
//!
//! What triggers a sound lives here too, as plain readers of other features' state:
//! - [`CallMembers`] changing: this device joining or leaving a call, or another person doing
//!   so while this device is in it.
//! - [`Mentioned`], written by the notification watcher when a room's mention count rises in a
//!   room the user is not reading.
//!
//! Everything runs on change only: no timer, no frame is asked for.

pub mod page;
pub mod synth;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use bevy::platform::time::Instant;
use bevy::prelude::*;
use elementium_platform::sound::{SoundClip, SoundOutput};

use crate::call::members::CallMembers;
use crate::notifications::Mentioned;
pub use page::{SoundPrefs, SoundsPagePlugin};

/// Every sound the app plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Sound {
    /// Someone joined the call, or this device did.
    CallJoin,
    /// Someone left the call, or this device did.
    CallLeave,
    /// Someone mentioned the user.
    Mention,
}

impl Sound {
    /// Which of the user's switches covers this sound.
    const fn kind(self) -> Kind {
        match self {
            Self::CallJoin | Self::CallLeave => Kind::Call,
            Self::Mention => Kind::Mention,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Call,
    Mention,
}

/// Play `0`, if the user's settings allow it.
#[derive(Message, Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlaySound(pub Sound);

/// Where sounds are played. Inserted by `main` from the platform's back-ends.
#[derive(Resource, Clone)]
pub struct SoundBackend(pub Arc<dyn SoundOutput + Send + Sync>);

impl std::fmt::Debug for SoundBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SoundBackend").finish_non_exhaustive()
    }
}

/// The rendered sounds, made once when the plugin is built.
#[derive(Resource, Debug)]
struct Clips(HashMap<Sound, SoundClip>);

impl Default for Clips {
    fn default() -> Self {
        Self(
            [Sound::CallJoin, Sound::CallLeave, Sound::Mention]
                .into_iter()
                .map(|sound| (sound, synth::clip(sound)))
                .collect(),
        )
    }
}

/// A sound played again sooner than this after itself is dropped: a burst of mentions as sync
/// catches up, or a member whose tracks drop and come straight back, is one sound.
pub const REPEAT_GAP: Duration = Duration::from_millis(800);

/// When each sound last played.
#[derive(Resource, Debug, Default)]
pub struct Throttle {
    last: HashMap<Sound, Instant>,
}

impl Throttle {
    /// Whether `sound` may play at `now`; if so, `now` is when it last played.
    pub fn allow(&mut self, sound: Sound, now: Instant) -> bool {
        let recent = self
            .last
            .get(&sound)
            .is_some_and(|then| now.saturating_duration_since(*then) < REPEAT_GAP);
        if recent {
            return false;
        }
        self.last.insert(sound, now);
        true
    }
}

/// The sound for the held call going from `before` to `after`, if any.
///
/// This device joining or leaving is the sound on its own; the people already in the call it
/// joined are not each announced. While the call is held, a person (counted once, however many
/// devices they have, and never this user's own other devices) arriving plays the join sound
/// and one going plays the leave sound. Arrivals win when both happen in one change.
#[must_use]
pub fn call_change(before: &CallMembers, after: &CallMembers) -> Option<Sound> {
    match (&before.own, &after.own) {
        (None, None) => None,
        (None, Some(_)) => Some(Sound::CallJoin),
        (Some(_), None) => Some(Sound::CallLeave),
        (Some(_), Some(own)) => {
            let people = |members: &CallMembers| -> Vec<String> {
                let mut users: Vec<String> = members
                    .others
                    .iter()
                    .filter(|other| other.user_id != own.user_id)
                    .map(|other| other.user_id.clone())
                    .collect();
                users.sort_unstable();
                users.dedup();
                users
            };
            let was = people(before);
            let now = people(after);
            if now.iter().any(|user| !was.contains(user)) {
                Some(Sound::CallJoin)
            } else if was.iter().any(|user| !now.contains(user)) {
                Some(Sound::CallLeave)
            } else {
                None
            }
        }
    }
}

/// The call members as last seen, to tell who came and went.
#[derive(Resource, Debug, Default)]
struct LastMembers(CallMembers);

/// Sound effects: the triggers, the settings page, and playing through [`SoundBackend`].
#[derive(Debug, Default, Clone, Copy)]
pub struct SoundsPlugin;

/// Orders the triggers before the player, so a sound plays in the frame that caused it.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct SoundTriggers;

impl Plugin for SoundsPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(SoundsPagePlugin)
            .add_message::<PlaySound>()
            .add_message::<Mentioned>()
            .init_resource::<CallMembers>()
            .init_resource::<LastMembers>()
            .init_resource::<Throttle>()
            .init_resource::<Clips>()
            .add_systems(
                Update,
                (
                    (call_sounds, mention_sounds).in_set(SoundTriggers),
                    play.after(SoundTriggers),
                ),
            );
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn call_sounds(
    members: Res<CallMembers>,
    mut last: ResMut<LastMembers>,
    mut sounds: MessageWriter<PlaySound>,
) {
    if !members.is_changed() || last.0 == *members {
        return;
    }
    if let Some(sound) = call_change(&last.0, &members) {
        sounds.write(PlaySound(sound));
    }
    last.0.clone_from(&members);
}

fn mention_sounds(mut mentions: MessageReader<Mentioned>, mut sounds: MessageWriter<PlaySound>) {
    // However many came in at once, one sound.
    if mentions.read().count() > 0 {
        sounds.write(PlaySound(Sound::Mention));
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn play(
    mut requests: MessageReader<PlaySound>,
    prefs: Res<SoundPrefs>,
    backend: Option<Res<SoundBackend>>,
    clips: Res<Clips>,
    mut throttle: ResMut<Throttle>,
) {
    for PlaySound(sound) in requests.read().copied() {
        let wanted = prefs.enabled
            && match sound.kind() {
                Kind::Call => prefs.calls,
                Kind::Mention => prefs.mentions,
            };
        if !wanted || !throttle.allow(sound, Instant::now()) {
            continue;
        }
        let (Some(backend), Some(clip)) = (backend.as_ref(), clips.0.get(&sound)) else {
            continue;
        };
        tracing::debug!(?sound, "playing sound");
        if let Err(error) = backend.0.play(clip.clone(), prefs.gain()) {
            tracing::warn!(%error, ?sound, "could not play a sound");
        }
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
mod tests {
    use std::sync::Mutex;

    use elementium_platform::call_media::ParticipantId;
    use elementium_platform::sound::SoundError;

    use super::*;
    use crate::settings::{Edit, SettingEdited};

    fn id(user: &str, device: &str) -> ParticipantId {
        ParticipantId {
            user_id: user.to_owned(),
            device_id: device.to_owned(),
        }
    }

    fn held(others: &[ParticipantId]) -> CallMembers {
        CallMembers {
            own: Some(id("@me:x", "ME")),
            others: others.to_vec(),
        }
    }

    #[test]
    fn joining_a_call_is_one_join_sound_and_leaving_one_leave_sound() {
        let full = held(&[id("@a:x", "A"), id("@b:x", "B")]);
        assert_eq!(
            call_change(&CallMembers::default(), &full),
            Some(Sound::CallJoin)
        );
        assert_eq!(
            call_change(&full, &CallMembers::default()),
            Some(Sound::CallLeave)
        );
        assert_eq!(
            call_change(&CallMembers::default(), &CallMembers::default()),
            None
        );
    }

    #[test]
    fn someone_arriving_or_going_while_in_the_call_is_heard() {
        let one = held(&[id("@a:x", "A")]);
        let two = held(&[id("@a:x", "A"), id("@b:x", "B")]);
        assert_eq!(call_change(&one, &two), Some(Sound::CallJoin));
        assert_eq!(call_change(&two, &one), Some(Sound::CallLeave));
        assert_eq!(call_change(&two, &two), None);
    }

    #[test]
    fn a_second_device_of_someone_already_in_or_of_this_user_is_silent() {
        let one = held(&[id("@a:x", "A")]);
        let a_twice = held(&[id("@a:x", "A"), id("@a:x", "A2")]);
        let own_other = held(&[id("@a:x", "A"), id("@me:x", "PHONE")]);
        assert_eq!(call_change(&one, &a_twice), None);
        assert_eq!(call_change(&a_twice, &one), None);
        assert_eq!(call_change(&one, &own_other), None);
    }

    #[test]
    fn a_swap_in_one_change_plays_the_join() {
        let a = held(&[id("@a:x", "A")]);
        let b = held(&[id("@b:x", "B")]);
        assert_eq!(call_change(&a, &b), Some(Sound::CallJoin));
    }

    #[test]
    fn a_repeat_too_soon_is_dropped_but_other_sounds_are_not() {
        let mut throttle = Throttle::default();
        let start = Instant::now();
        assert!(throttle.allow(Sound::Mention, start));
        assert!(!throttle.allow(Sound::Mention, start + REPEAT_GAP / 2));
        assert!(throttle.allow(Sound::CallJoin, start + REPEAT_GAP / 2));
        assert!(throttle.allow(Sound::Mention, start + REPEAT_GAP));
    }

    /// Keeps what it was asked to play.
    #[derive(Default)]
    struct Recorder(Mutex<Vec<(usize, f32)>>);

    impl SoundOutput for Recorder {
        fn play(&self, clip: SoundClip, volume: f32) -> Result<(), SoundError> {
            self.0.lock().unwrap().push((clip.samples.len(), volume));
            Ok(())
        }
    }

    fn app() -> (App, Arc<Recorder>) {
        let recorder = Arc::new(Recorder::default());
        let mut app = App::new();
        app.add_plugins((crate::settings::SettingsPlugin, SoundsPlugin))
            .insert_resource(SoundBackend(recorder.clone()));
        app.update();
        (app, recorder)
    }

    fn played(recorder: &Recorder) -> Vec<(usize, f32)> {
        recorder.0.lock().unwrap().clone()
    }

    fn mention_len() -> usize {
        synth::clip(Sound::Mention).samples.len()
    }

    #[test]
    fn a_mention_plays_the_mention_sound_once_per_burst() {
        let (mut app, recorder) = app();
        app.world_mut().write_message(Mentioned {
            room_id: "!a:x".to_owned(),
        });
        app.world_mut().write_message(Mentioned {
            room_id: "!b:x".to_owned(),
        });
        app.update();
        let played = played(&recorder);
        assert_eq!(played.len(), 1);
        assert_eq!(played[0].0, mention_len());
        assert!((played[0].1 - SoundPrefs::default().gain()).abs() < 1e-6);
    }

    #[test]
    fn joining_a_call_plays_a_sound_and_an_unchanged_call_does_not() {
        let (mut app, recorder) = app();
        app.insert_resource(held(&[id("@a:x", "A")]));
        app.update();
        app.update();
        assert_eq!(played(&recorder).len(), 1);
        assert_eq!(
            played(&recorder)[0].0,
            synth::clip(Sound::CallJoin).samples.len()
        );
    }

    #[test]
    fn switched_off_sounds_stay_quiet() {
        let (mut app, recorder) = app();
        app.world_mut().write_message(SettingEdited {
            page: page::PAGE.id,
            row: "mentions",
            edit: Edit::Toggle(false),
        });
        app.update();
        app.world_mut().write_message(Mentioned {
            room_id: "!a:x".to_owned(),
        });
        app.update();
        assert!(played(&recorder).is_empty(), "mention sound is off");

        app.world_mut().write_message(SettingEdited {
            page: page::PAGE.id,
            row: "enabled",
            edit: Edit::Toggle(false),
        });
        app.update();
        app.insert_resource(held(&[]));
        app.update();
        assert!(played(&recorder).is_empty(), "all sounds are off");
    }

    #[test]
    fn the_volume_setting_scales_what_plays() {
        let (mut app, recorder) = app();
        app.world_mut().write_message(SettingEdited {
            page: page::PAGE.id,
            row: "volume",
            edit: Edit::Number(25),
        });
        app.update();
        app.world_mut().write_message(PlaySound(Sound::CallLeave));
        app.update();
        let played = played(&recorder);
        assert_eq!(played.len(), 1);
        assert!((played[0].1 - 0.25).abs() < 1e-6);
    }

    #[test]
    fn without_a_back_end_nothing_breaks() {
        let mut app = App::new();
        app.add_plugins((crate::settings::SettingsPlugin, SoundsPlugin));
        app.world_mut().write_message(PlaySound(Sound::Mention));
        app.update();
    }
}
