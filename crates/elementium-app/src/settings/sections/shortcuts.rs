//! The keyboard shortcuts page: a list to read, nothing to change.

use bevy::prelude::*;

use crate::settings::{AppSettingsExt, PageInfo, Row, SettingsPages, publish_rows};

/// The page's place in the list: last.
pub const PAGE: PageInfo = PageInfo {
    id: "shortcuts",
    title: "Keyboard shortcuts",
    order: 90,
};

/// Each shortcut: its row id, what it does, and its keys.
pub const SHORTCUTS: [(&str, &str, &str); 18] = [
    ("settings", "Settings", "Ctrl+,"),
    ("switch-room", "Switch room", "Ctrl+Shift+R"),
    ("rooms", "Hide or show the room list", "Ctrl+Shift+B"),
    ("new-room", "New room", "Ctrl+Shift+N"),
    ("new-chat", "New direct chat", "Ctrl+Shift+P"),
    ("attach", "Attach a file", "Ctrl+Shift+U"),
    (
        "join",
        "Join the room's call, or go back to it",
        "Ctrl+Shift+J",
    ),
    ("mute", "Mute or unmute", "Ctrl+Shift+M"),
    ("camera", "Camera on or off", "Ctrl+Shift+C"),
    ("share", "Share a screen", "Ctrl+Shift+S"),
    ("share-audio", "Share the screen's audio", "Ctrl+Shift+A"),
    ("leave", "Leave the call", "Ctrl+Shift+L"),
    ("devices", "Switch microphone or camera", "Ctrl+Shift+G"),
    ("fold", "Fold the chat while watching", "Ctrl+Shift+H"),
    ("fullscreen", "Full screen", "F11"),
    ("verify", "Verify this device", "Ctrl+Shift+E"),
    ("recovery", "Recovery key", "Ctrl+Shift+K"),
    ("diagnostics", "Save diagnostics", "Ctrl+Shift+D"),
];

/// The rows: one per shortcut.
#[must_use]
pub fn rows() -> Vec<Row> {
    SHORTCUTS
        .iter()
        .map(|&(id, what, keys)| Row::value(id, what, keys))
        .collect()
}

/// The keyboard shortcuts page.
#[derive(Debug, Default, Clone, Copy)]
pub struct ShortcutsPagePlugin;

impl Plugin for ShortcutsPagePlugin {
    fn build(&self, app: &mut App) {
        app.add_settings_page(PAGE).add_systems(Update, publish);
    }
}

fn publish(mut pages: ResMut<SettingsPages>) {
    if pages.is_added() {
        publish_rows(&mut pages, PAGE.id, rows());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_shortcut_has_its_own_row() {
        let rows = rows();
        let mut ids: Vec<_> = rows.iter().map(|row| row.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), SHORTCUTS.len());
    }
}
