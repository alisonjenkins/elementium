//! The view: draws the participant list on a texture-backed quad. Needs the render plugins.

use bevy::prelude::*;
use bevy::ui::UiTargetCamera;

use crate::call::CallStatus;
use crate::call::controls::ControlsStatus;
use crate::call::members::CallMembers;
use crate::ui::call_bar::view_model;
use crate::ui::layout;
use crate::ui::panel::{Panel, PanelQuad, PanelSpec, ensure_scene_camera, spawn_panel};

const PANEL: PanelSpec = layout::PARTICIPANTS;

const TITLE_FONT: f32 = 26.0;
const NAME_FONT: f32 = 30.0;
const TITLE: Color = Color::srgb(0.6, 0.72, 1.0);

#[derive(Component)]
struct ParticipantsQuad;

#[derive(Component)]
struct NamesText;

/// The participant list's view. Needs the render plugins.
#[derive(Debug, Default, Clone, Copy)]
pub struct ParticipantsViewPlugin;

impl Plugin for ParticipantsViewPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, (ensure_scene_camera, spawn_view).chain())
            .add_systems(Update, (show_names, show_when_in_call));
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
    let Panel { ui_camera, quad } = spawn_panel(
        &mut commands,
        &mut images,
        &mut meshes,
        &mut materials,
        PANEL,
        6,
    );
    commands
        .entity(quad)
        .insert((ParticipantsQuad, Visibility::Hidden));
    commands.spawn((
        Node {
            width: percent(100),
            height: percent(100),
            flex_direction: FlexDirection::Column,
            padding: px(16).all(),
            row_gap: px(6),
            ..default()
        },
        UiTargetCamera(ui_camera),
        children![
            (
                Text::new("In this call"),
                font(TITLE_FONT),
                TextColor(TITLE)
            ),
            (Text::new(""), font(NAME_FONT), NamesText),
        ],
    ));
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_names(members: Res<CallMembers>, mut names: Single<&mut Text, With<NamesText>>) {
    if members.is_changed() {
        names.0 = members.lines().join("\n");
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_when_in_call(
    call: Res<CallStatus>,
    controls: Res<ControlsStatus>,
    mut quads: Query<&mut Visibility, (With<ParticipantsQuad>, With<PanelQuad>)>,
) {
    let wanted = if view_model(&call, &controls).is_some() {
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
