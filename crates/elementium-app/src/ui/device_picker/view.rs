//! The view: a solid card in front of the chat while the picker is open, listing a window of
//! devices around the highlight. Needs the render plugins.

use bevy::prelude::*;
use bevy::ui::UiTargetCamera;

use super::{DeviceChoice, DevicePicker, choice_label, choices};
use crate::call::controls::ControlsStatus;
use crate::client_bridge::AuthState;
use crate::ui::fit::FitToView;
use crate::ui::focus::OpenPanels;
use crate::ui::layout::OVERLAY_Z;
use crate::ui::panel::{Panel, PanelLook, PanelQuad, PanelSpec, spawn_panel_with};
use crate::ui::room_switcher::window_start;
use crate::ui::style::{MUTED_TEXT, SELECTED_GLOW, SELECTED_ROW, card, rounded};

/// Centred, at the room switcher's depth: the two never show together.
const PANEL: PanelSpec = PanelSpec {
    pixels: UVec2::new(960, 720),
    world: Vec2::new(1.2, 0.9),
    transform: Transform::from_xyz(0.0, 0.0, OVERLAY_Z + 0.06),
};

/// After the room switcher's camera, so its texture is drawn last.
const CAMERA_ORDER: isize = 12;

/// Rows on the card at once; the window follows the highlight through longer lists.
const ROWS: usize = 9;

const TITLE_FONT: f32 = 40.0;
const ROW_FONT: f32 = 30.0;
const HINT_FONT: f32 = 24.0;
/// Solid: the card sits over the busy call, which would otherwise read through it.
const CARD_FILL: Color = Color::srgb(0.03, 0.05, 0.14);

#[derive(Component)]
struct PickerQuad;

/// One row slot, by its place on the card.
#[derive(Component)]
struct Row(usize);

/// A row's text on the card: listed devices say what kind they are, the defaults already do.
#[must_use]
pub fn row_text(choice: &DeviceChoice, controls: &ControlsStatus) -> String {
    let label = choice_label(choice, controls);
    match choice {
        DeviceChoice::Microphone(Some(_)) => format!("Microphone: {label}"),
        DeviceChoice::Camera(Some(_)) => format!("Camera: {label}"),
        DeviceChoice::Microphone(None) | DeviceChoice::Camera(None) => label,
    }
}

/// The picker's view. Needs the render plugins.
#[derive(Debug, Default, Clone, Copy)]
pub struct DevicePickerViewPlugin;

impl Plugin for DevicePickerViewPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, spawn_view)
            .add_systems(Update, (show_rows, show_when_open));
    }
}

fn font(size: f32) -> TextFont {
    TextFont {
        font: FontSource::sans_serif(),
        font_size: FontSize::Px(size),
        ..default()
    }
}

fn spawn_view(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let Panel { ui_camera, quad } = spawn_panel_with(
        &mut commands,
        &mut images,
        &mut meshes,
        &mut materials,
        PANEL,
        CAMERA_ORDER,
        PanelLook::Glass,
    );
    commands
        .entity(quad)
        .insert((PickerQuad, FitToView(PANEL), Visibility::Hidden));
    let root = commands
        .spawn((
            card(Node {
                width: percent(100),
                height: percent(100),
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Center,
                padding: px(28).all(),
                row_gap: px(8),
                ..default()
            }),
            UiTargetCamera(ui_camera),
        ))
        .insert(BackgroundColor(CARD_FILL))
        .id();
    commands.entity(root).with_children(|root| {
        root.spawn((Text::new("Microphone and camera"), font(TITLE_FONT)));
        for slot in 0..ROWS {
            root.spawn((
                rounded(
                    Node {
                        width: px(880),
                        padding: UiRect::axes(px(18), px(8)),
                        border: px(2).all(),
                        ..default()
                    },
                    12.0,
                ),
                BackgroundColor(Color::NONE),
                BorderColor::all(Color::NONE),
                Row(slot),
                children![(Text::new(""), TextLayout::no_wrap(), font(ROW_FONT))],
            ));
        }
        root.spawn((
            Text::new("Up and Down move, Enter switches, Escape closes."),
            font(HINT_FONT),
            TextColor(MUTED_TEXT),
        ));
    });
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_rows(
    controls: Res<ControlsStatus>,
    picker: Res<DevicePicker>,
    mut rows: Query<(&Row, &Children, &mut BackgroundColor, &mut BorderColor)>,
    mut texts: Query<&mut Text>,
) {
    if !(controls.is_changed() || picker.is_changed()) {
        return;
    }
    let choices = choices(&controls);
    let selected = picker
        .selected
        .as_ref()
        .and_then(|choice| choices.iter().position(|row| row == choice));
    let start = window_start(choices.len(), selected, ROWS);
    for (Row(slot), children, mut fill, mut border) in &mut rows {
        let index = start.saturating_add(*slot);
        let choice = choices.get(index);
        let label = choice.map_or_else(String::new, |choice| row_text(choice, &controls));
        let highlighted = choice.is_some() && selected == Some(index);
        fill.0 = if highlighted {
            SELECTED_ROW
        } else {
            Color::NONE
        };
        *border = BorderColor::all(if highlighted {
            SELECTED_GLOW
        } else {
            Color::NONE
        });
        for child in children {
            if let Ok(mut text) = texts.get_mut(*child)
                && text.0 != label
            {
                text.0.clone_from(&label);
            }
        }
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_when_open(
    auth: Res<AuthState>,
    panels: Res<OpenPanels>,
    mut quads: Query<&mut Visibility, (With<PickerQuad>, With<PanelQuad>)>,
) {
    let shown = panels.device_picker && matches!(*auth, AuthState::SignedIn(_));
    let wanted = if shown {
        Visibility::Inherited
    } else {
        Visibility::Hidden
    };
    for mut visibility in &mut quads {
        if *visibility != wanted {
            *visibility = wanted;
        }
    }
}

#[cfg(test)]
mod tests {
    use elementium_types::{MediaDevice, MediaDeviceKind};

    use super::*;

    #[test]
    fn listed_devices_say_their_kind() {
        let controls = ControlsStatus {
            microphones: vec![MediaDevice {
                id: "mic".into(),
                label: "Desk mic".into(),
                kind: MediaDeviceKind::AudioInput,
            }],
            ..ControlsStatus::default()
        };
        assert_eq!(
            row_text(&DeviceChoice::Microphone(Some("mic".into())), &controls),
            "Microphone: Desk mic"
        );
        assert_eq!(
            row_text(&DeviceChoice::Camera(None), &controls),
            "Default camera  (in use)"
        );
    }
}
