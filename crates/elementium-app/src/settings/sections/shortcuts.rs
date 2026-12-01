//! The keyboard shortcuts page: what the [`Keymap`] binds, to read; nothing to change yet.

use bevy::prelude::*;

use crate::settings::{AppSettingsExt, PageInfo, Row, SettingsPages, publish_rows};
use crate::ui::keymap::Keymap;
use crate::ui::keymap::shortcuts_help::sections;

/// The page's place in the list: last.
pub const PAGE: PageInfo = PageInfo {
    id: "shortcuts",
    title: "Keyboard shortcuts",
    order: 90,
};

/// The rows: one per bound shortcut, then the keys that act in one place, as the shortcuts
/// card lists them. A row's id is its description, which is unique across the keymap.
#[must_use]
pub fn rows(keymap: &Keymap) -> Vec<Row> {
    sections(keymap)
        .into_iter()
        .flat_map(|(_, rows)| rows)
        .map(|row| Row::value(row.description, row.description, row.keys))
        .collect()
}

/// The keyboard shortcuts page.
#[derive(Debug, Default, Clone, Copy)]
pub struct ShortcutsPagePlugin;

impl Plugin for ShortcutsPagePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Keymap>()
            .add_settings_page(PAGE)
            .add_systems(Update, publish);
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn publish(keymap: Res<Keymap>, mut pages: ResMut<SettingsPages>) {
    if pages.is_added() || keymap.is_changed() {
        publish_rows(&mut pages, PAGE.id, rows(&keymap));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Control;
    use crate::ui::keymap::{CONTEXT_KEYS, ModifierStyle, Shortcut};

    #[test]
    fn every_shortcut_has_its_own_row_with_the_keymaps_keys() {
        let keymap = Keymap::with_style(ModifierStyle::Pc);
        let rows = rows(&keymap);
        let ids: std::collections::HashSet<_> = rows.iter().map(|row| row.id).collect();
        assert_eq!(ids.len(), rows.len());
        assert_eq!(rows.len(), Shortcut::ALL.len() + CONTEXT_KEYS.len());
        let settings = rows.iter().find(|row| row.id == "Settings");
        assert_eq!(
            settings.map(|row| row.control.clone()),
            Some(Control::Value("Ctrl+,".to_owned()))
        );
    }
}
