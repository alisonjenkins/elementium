//! The sounds page: which sound effects play, and how loud.

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

use super::{PlaySound, Sound};
use crate::settings::{
    AppSettingsExt, Edit, PageInfo, Row, Setting, SettingEdited, SettingsPages, publish_rows,
};

/// The page's place in the list: after notifications.
pub const PAGE: PageInfo = PageInfo {
    id: "sounds",
    title: "Sounds",
    order: 45,
};

/// What the sounds page keeps.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SoundPrefs {
    /// Every sound at once.
    pub enabled: bool,
    /// Someone joining or leaving the call.
    pub calls: bool,
    /// Someone mentioning you.
    pub mentions: bool,
    /// Loudness, 0 to 100 percent of the sound as made.
    pub volume: u8,
}

impl Default for SoundPrefs {
    fn default() -> Self {
        Self {
            enabled: true,
            calls: true,
            mentions: true,
            volume: 60,
        }
    }
}

impl SoundPrefs {
    /// The volume as a factor, 0.0 to 1.0.
    #[must_use]
    pub fn gain(self) -> f32 {
        f32::from(self.volume.min(100)) / 100.0
    }
}

impl Setting for SoundPrefs {
    const KEY: &'static str = "sounds";
}

/// The rows for `prefs`.
#[must_use]
pub fn rows(prefs: SoundPrefs) -> Vec<Row> {
    vec![
        Row::toggle("enabled", "Sound effects", prefs.enabled)
            .hint("Turns every sound below on or off.")
            .action("test", "Play"),
        Row::toggle("calls", "People joining and leaving calls", prefs.calls)
            .hint("Also when you join or leave a call yourself."),
        Row::toggle("mentions", "Mentions", prefs.mentions)
            .hint("When someone mentions you in a room you are not reading."),
        Row::number("volume", "Volume (%)", i64::from(prefs.volume), 0..=100),
    ]
}

/// The sounds page. Added by [`super::SoundsPlugin`].
#[derive(Debug, Default, Clone, Copy)]
pub struct SoundsPagePlugin;

impl Plugin for SoundsPagePlugin {
    fn build(&self, app: &mut App) {
        app.register_setting::<SoundPrefs>()
            .add_settings_page(PAGE)
            .add_message::<PlaySound>()
            .add_systems(Update, (act, publish).chain());
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn publish(prefs: Res<SoundPrefs>, mut pages: ResMut<SettingsPages>) {
    if prefs.is_changed() || pages.is_added() {
        publish_rows(&mut pages, PAGE.id, rows(*prefs));
    }
}

fn act(
    mut edits: MessageReader<SettingEdited>,
    mut prefs: ResMut<SoundPrefs>,
    mut sounds: MessageWriter<PlaySound>,
) {
    for edit in edits.read().filter(|edit| edit.page == PAGE.id) {
        let mut next = *prefs;
        match (edit.row, &edit.edit) {
            ("enabled", Edit::Toggle(on)) => next.enabled = *on,
            ("calls", Edit::Toggle(on)) => next.calls = *on,
            ("mentions", Edit::Toggle(on)) => next.mentions = *on,
            ("volume", Edit::Number(value)) => {
                next.volume = u8::try_from((*value).clamp(0, 100)).unwrap_or(100);
            }
            ("enabled", Edit::Action("test")) => {
                sounds.write(PlaySound(Sound::Mention));
            }
            _ => {}
        }
        prefs.set_if_neq(next);
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
mod tests {
    use super::*;

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins((crate::settings::SettingsPlugin, SoundsPagePlugin));
        app.update();
        app
    }

    fn edit(app: &mut App, row: &'static str, edit: Edit) {
        app.world_mut().write_message(SettingEdited {
            page: PAGE.id,
            row,
            edit,
        });
        app.update();
    }

    #[test]
    fn every_sound_is_on_at_a_moderate_volume_by_default() {
        let prefs = SoundPrefs::default();
        assert!(prefs.enabled && prefs.calls && prefs.mentions);
        assert!((prefs.gain() - 0.6).abs() < 1e-6);
    }

    #[test]
    fn edits_change_the_prefs_and_the_page_shows_them() {
        let mut app = app();
        edit(&mut app, "calls", Edit::Toggle(false));
        edit(&mut app, "volume", Edit::Number(30));
        let prefs = *app.world().resource::<SoundPrefs>();
        assert_eq!(
            prefs,
            SoundPrefs {
                calls: false,
                volume: 30,
                ..SoundPrefs::default()
            }
        );
        let page = app
            .world()
            .resource::<SettingsPages>()
            .page(PAGE.id)
            .cloned();
        assert_eq!(page.map(|page| page.rows), Some(rows(prefs)));
    }

    #[test]
    fn the_play_button_asks_for_a_sound() {
        let mut app = app();
        edit(&mut app, "enabled", Edit::Action("test"));
        let sounds = app.world().resource::<Messages<PlaySound>>();
        let mut cursor = sounds.get_cursor();
        assert_eq!(
            cursor.read(sounds).copied().collect::<Vec<_>>(),
            [PlaySound(Sound::Mention)]
        );
    }

    #[test]
    fn a_saved_file_missing_fields_keeps_their_defaults() {
        let prefs: SoundPrefs = serde_json::from_str(r#"{"mentions":false}"#).unwrap();
        assert_eq!(
            prefs,
            SoundPrefs {
                mentions: false,
                ..SoundPrefs::default()
            }
        );
    }

    #[test]
    fn volume_past_full_is_full() {
        let prefs = SoundPrefs {
            volume: 250,
            ..SoundPrefs::default()
        };
        assert!((prefs.gain() - 1.0).abs() < 1e-6);
    }
}
