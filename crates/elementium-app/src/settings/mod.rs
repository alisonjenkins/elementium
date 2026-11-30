//! Settings: what the user chose, kept between launches, and the pages of the settings screen
//! that show and change it.
//!
//! The framework knows no feature. Each feature brings its own pieces, in its own files:
//!
//! - **What it keeps**: a resource implementing [`Setting`], registered with
//!   [`AppSettingsExt::register_setting`]. It is read from its own file when the app starts and
//!   written back whenever the resource changes ([`store`]). Readers watch the resource like
//!   any other (`Res<T>` and `is_changed`), so a change takes effect the frame it is made.
//! - **Its page**: [`AppSettingsExt::add_settings_page`] names it, and a system of the feature's
//!   publishes its rows with [`publish_rows`] whenever what they show changes ([`pages`]).
//! - **Its edits**: the screen turns a click or a key on a row into a [`SettingEdited`]
//!   message naming the page and row. The feature reads those for its page and updates its
//!   resource; the row follows from that.
//!
//! The screen itself is [`crate::ui::settings`]. The first pages are in [`sections`].

pub mod pages;
pub mod sections;
pub mod store;

use bevy::prelude::*;

pub use pages::{
    Control, Edit, Page, PageInfo, Row, RowAction, SettingEdited, SettingsPages, publish_rows,
};
pub use store::{Setting, SettingsDir, SettingsError};

/// The settings framework's logic: the page list and the edit messages. No rendering.
#[derive(Debug, Default, Clone, Copy)]
pub struct SettingsPlugin;

impl Plugin for SettingsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<SettingsDir>()
            .init_resource::<SettingsPages>()
            .add_message::<SettingEdited>();
    }
}

/// Registering settings and pages on an [`App`].
pub trait AppSettingsExt {
    /// Keep `T` between launches: read it from its file before start-up and write it back
    /// whenever it changes. Also adds `T` as a resource, at its default until read.
    fn register_setting<T: Setting>(&mut self) -> &mut Self;

    /// Add a page to the settings screen. Its rows stay empty until the feature publishes
    /// them with [`publish_rows`].
    fn add_settings_page(&mut self, info: PageInfo) -> &mut Self;
}

impl AppSettingsExt for App {
    fn register_setting<T: Setting>(&mut self) -> &mut Self {
        self.init_resource::<SettingsDir>()
            .init_resource::<T>()
            .add_systems(PreStartup, store::load::<T>)
            .add_systems(Last, store::save::<T>)
    }

    fn add_settings_page(&mut self, info: PageInfo) -> &mut Self {
        self.init_resource::<SettingsPages>();
        self.world_mut().resource_mut::<SettingsPages>().add(info);
        self
    }
}
