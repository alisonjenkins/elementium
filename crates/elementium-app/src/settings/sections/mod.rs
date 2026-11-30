//! The first settings pages.
//!
//! Each is its own plugin in its own file: it owns what it keeps, publishes its rows and acts
//! on edits to them. A feature with settings of its own adds its
//! page the same way from its own module.

pub mod account;
pub mod calls;
pub mod notifications;
pub mod shortcuts;
pub mod telemetry;

use bevy::prelude::*;

/// Every page in this folder.
#[derive(Debug, Default, Clone, Copy)]
pub struct SettingsSectionsPlugin;

impl Plugin for SettingsSectionsPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins((
            account::AccountPagePlugin,
            calls::CallsPagePlugin,
            notifications::NotificationsPagePlugin,
            telemetry::TelemetryPagePlugin,
            shortcuts::ShortcutsPagePlugin,
        ));
    }
}
