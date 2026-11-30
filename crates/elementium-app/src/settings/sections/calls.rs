//! The calls page: how a tile shows who is speaking, and the way to the device picker.

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

use crate::call::CallStatus;
use crate::settings::{
    AppSettingsExt, Edit, PageInfo, Row, Setting, SettingEdited, SettingsPages, publish_rows,
};
use crate::ui::call_bar::held_call_room;
use crate::ui::device_picker::OpenDevicePickerRequested;

/// The page's place in the list.
pub const PAGE: PageInfo = PageInfo {
    id: "calls",
    title: "Calls",
    order: 30,
};

/// How a call tile shows that its person is speaking.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SpeakingLook {
    /// The edge lights in the accent with a soft glow outside it.
    #[default]
    Glow,
    /// The edge lights, with no glow.
    Edge,
    /// Only the dot in the name pill lights.
    Off,
}

impl SpeakingLook {
    /// Every look, in the order the page offers them.
    pub const ALL: [Self; 3] = [Self::Glow, Self::Edge, Self::Off];

    /// The look's name on the page.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Glow => "Glow",
            Self::Edge => "Edge",
            Self::Off => "Dot only",
        }
    }

    /// Whether the tile's edge lights.
    #[must_use]
    pub const fn lights_edge(self) -> bool {
        matches!(self, Self::Glow | Self::Edge)
    }

    /// Whether the glow outside the edge shows.
    #[must_use]
    pub const fn glows(self) -> bool {
        matches!(self, Self::Glow)
    }
}

/// What the calls page keeps.
#[derive(Resource, Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CallLook {
    pub speaking: SpeakingLook,
}

impl Setting for CallLook {
    const KEY: &'static str = "call_look";
}

/// The rows for `look`, offering the device picker while a call is held.
#[must_use]
pub fn rows(look: CallLook, in_call: bool) -> Vec<Row> {
    let selected = SpeakingLook::ALL
        .iter()
        .position(|candidate| *candidate == look.speaking)
        .unwrap_or_default();
    let devices = Row::note("devices", "Microphone and camera");
    let devices = if in_call {
        devices
            .hint("Switch what this call uses. Ctrl+Shift+G.")
            .action("devices", "Choose…")
    } else {
        devices.hint("Join a call to switch devices. Ctrl+Shift+G in a call.")
    };
    vec![
        Row::choice(
            "speaking",
            "Speaking indicator",
            SpeakingLook::ALL.map(SpeakingLook::label),
            selected,
        )
        .hint("How a call tile shows that its person is talking."),
        devices,
    ]
}

/// The calls page.
#[derive(Debug, Default, Clone, Copy)]
pub struct CallsPagePlugin;

impl Plugin for CallsPagePlugin {
    fn build(&self, app: &mut App) {
        app.register_setting::<CallLook>()
            .add_settings_page(PAGE)
            .init_resource::<CallStatus>()
            .add_message::<OpenDevicePickerRequested>()
            .add_systems(Update, (act, publish).chain());
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn publish(look: Res<CallLook>, call: Res<CallStatus>, mut pages: ResMut<SettingsPages>) {
    if !(look.is_changed() || call.is_changed() || pages.is_added()) {
        return;
    }
    publish_rows(
        &mut pages,
        PAGE.id,
        rows(*look, held_call_room(&call).is_some()),
    );
}

fn act(
    mut edits: MessageReader<SettingEdited>,
    mut look: ResMut<CallLook>,
    mut picker: MessageWriter<OpenDevicePickerRequested>,
) {
    for edit in edits.read().filter(|edit| edit.page == PAGE.id) {
        match (edit.row, &edit.edit) {
            ("speaking", Edit::Choose(index)) => {
                if let Some(speaking) = SpeakingLook::ALL.get(*index).copied() {
                    look.set_if_neq(CallLook { speaking });
                }
            }
            ("devices", Edit::Action("devices")) => {
                picker.write(OpenDevicePickerRequested);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, reason = "tests index lists they just built")]
mod tests {
    use super::*;
    use crate::settings::Control;

    #[test]
    fn the_look_reads_from_its_saved_name() {
        let read = crate::settings::store::parse::<CallLook>(br#"{"speaking": "edge"}"#);
        assert_eq!(
            read.ok().map(|look| look.speaking),
            Some(SpeakingLook::Edge)
        );
        assert!(SpeakingLook::Glow.glows() && SpeakingLook::Glow.lights_edge());
        assert!(!SpeakingLook::Edge.glows() && SpeakingLook::Edge.lights_edge());
        assert!(!SpeakingLook::Off.lights_edge());
    }

    #[test]
    fn the_page_lights_the_chosen_look_and_offers_devices_only_in_a_call() {
        let rows_out = rows(
            CallLook {
                speaking: SpeakingLook::Off,
            },
            false,
        );
        assert_eq!(
            rows_out[0].control,
            Control::Choice {
                options: vec!["Glow".to_owned(), "Edge".to_owned(), "Dot only".to_owned()],
                selected: 2
            }
        );
        assert!(rows_out[1].actions.is_empty());
        assert_eq!(rows(CallLook::default(), true)[1].actions[0].id, "devices");
    }

    #[test]
    fn choosing_a_look_keeps_it() {
        let mut app = App::new();
        app.add_plugins((crate::settings::SettingsPlugin, CallsPagePlugin));
        app.update();
        app.world_mut().write_message(SettingEdited {
            page: PAGE.id,
            row: "speaking",
            edit: Edit::Choose(1),
        });
        app.update();
        assert_eq!(
            app.world().resource::<CallLook>().speaking,
            SpeakingLook::Edge
        );
        let page = app
            .world()
            .resource::<SettingsPages>()
            .page(PAGE.id)
            .cloned();
        assert!(matches!(
            page.map(|page| page.rows[0].control.clone()),
            Some(Control::Choice { selected: 1, .. })
        ));
    }
}
