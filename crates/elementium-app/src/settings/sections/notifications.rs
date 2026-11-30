//! The notifications page: whether new messages show desktop notifications.

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

use crate::settings::{
    AppSettingsExt, Edit, PageInfo, Row, Setting, SettingEdited, SettingsPages, publish_rows,
};

/// The page's place in the list.
pub const PAGE: PageInfo = PageInfo {
    id: "notifications",
    title: "Notifications",
    order: 40,
};

/// What the notifications page keeps.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NotificationPrefs {
    /// Show a desktop notification for new messages in rooms the user is not reading.
    pub desktop: bool,
}

impl Default for NotificationPrefs {
    fn default() -> Self {
        Self { desktop: true }
    }
}

impl Setting for NotificationPrefs {
    const KEY: &'static str = "notifications";
}

/// The rows for `prefs`.
#[must_use]
pub fn rows(prefs: NotificationPrefs) -> Vec<Row> {
    vec![
        Row::toggle("desktop", "Desktop notifications", prefs.desktop).hint(
            "New messages, mentions and invites in rooms you are not reading. Your homeserver's \
             push rules decide which messages count.",
        ),
    ]
}

/// The notifications page.
#[derive(Debug, Default, Clone, Copy)]
pub struct NotificationsPagePlugin;

impl Plugin for NotificationsPagePlugin {
    fn build(&self, app: &mut App) {
        app.register_setting::<NotificationPrefs>()
            .add_settings_page(PAGE)
            .add_systems(Update, (act, publish).chain());
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn publish(prefs: Res<NotificationPrefs>, mut pages: ResMut<SettingsPages>) {
    if prefs.is_changed() || pages.is_added() {
        publish_rows(&mut pages, PAGE.id, rows(*prefs));
    }
}

fn act(mut edits: MessageReader<SettingEdited>, mut prefs: ResMut<NotificationPrefs>) {
    for edit in edits.read().filter(|edit| edit.page == PAGE.id) {
        if let ("desktop", Edit::Toggle(on)) = (edit.row, &edit.edit) {
            prefs.set_if_neq(NotificationPrefs { desktop: *on });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turning_desktop_notifications_off_keeps_it_off() {
        let mut app = App::new();
        app.add_plugins((crate::settings::SettingsPlugin, NotificationsPagePlugin));
        app.update();
        assert!(app.world().resource::<NotificationPrefs>().desktop);
        app.world_mut().write_message(SettingEdited {
            page: PAGE.id,
            row: "desktop",
            edit: Edit::Toggle(false),
        });
        app.update();
        assert!(!app.world().resource::<NotificationPrefs>().desktop);
        let page = app
            .world()
            .resource::<SettingsPages>()
            .page(PAGE.id)
            .cloned();
        assert_eq!(
            page.map(|page| page.rows),
            Some(rows(NotificationPrefs { desktop: false }))
        );
    }
}
