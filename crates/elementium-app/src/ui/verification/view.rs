//! The view: draws the verification panel on a texture-backed quad. Needs the render plugins.

use bevy::prelude::*;
use bevy::ui::UiTargetCamera;

use super::{VerificationSelection, direct_person, view_model_with};
use crate::client_bridge::{AuthState, RoomOpenState, RoomsState, VerificationFlow};
use crate::ui::focus::OpenPanels;
use crate::ui::layout;
use crate::ui::panel::{Panel, PanelQuad, PanelSpec, ensure_scene_camera, spawn_panel};

const PANEL: PanelSpec = layout::VERIFICATION;

const TITLE_FONT: f32 = 34.0;
const BODY_FONT: f32 = 26.0;
const HINT_FONT: f32 = 20.0;
const HINT_COLOR: Color = Color::srgb(0.6, 0.72, 1.0);

#[derive(Component)]
struct BodyText;

#[derive(Component)]
struct ActionsText;

#[derive(Component)]
struct VerificationQuad;

/// The verification panel's view. Needs the render plugins.
#[derive(Debug, Default, Clone, Copy)]
pub struct VerificationViewPlugin;

impl Plugin for VerificationViewPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, (ensure_scene_camera, spawn_view).chain())
            .add_systems(Update, (show_text, show_when_open));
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
        3,
    );
    commands
        .entity(quad)
        .insert((VerificationQuad, Visibility::Hidden));
    commands.spawn((
        Node {
            width: percent(100),
            height: percent(100),
            flex_direction: FlexDirection::Column,
            padding: px(20).all(),
            row_gap: px(16),
            ..default()
        },
        UiTargetCamera(ui_camera),
        children![
            (Text::new("Verify"), font(TITLE_FONT)),
            (Text::new(""), font(BODY_FONT), BodyText),
            (Text::new(""), font(BODY_FONT), ActionsText),
            (
                Text::new("Up and Down choose, Enter picks, Tab moves to the next panel."),
                font(HINT_FONT),
                TextColor(HINT_COLOR)
            ),
        ],
    ));
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_text(
    flow: Res<VerificationFlow>,
    selection: Res<VerificationSelection>,
    open: Res<RoomOpenState>,
    rooms: Res<RoomsState>,
    mut body: Single<&mut Text, (With<BodyText>, Without<ActionsText>)>,
    mut actions: Single<&mut Text, (With<ActionsText>, Without<BodyText>)>,
) {
    if !(flow.is_changed() || selection.is_changed() || open.is_changed() || rooms.is_changed()) {
        return;
    }
    let view = view_model_with(&flow, direct_person(&open, &rooms).as_ref());
    body.0 = view.lines.join("\n");
    actions.0 = view
        .actions
        .iter()
        .enumerate()
        .map(|(index, action)| {
            let marker = if index == selection.0 { ">" } else { " " };
            format!("{marker} {}", action.label())
        })
        .collect::<Vec<_>>()
        .join("\n");
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_when_open(
    auth: Res<AuthState>,
    panels: Res<OpenPanels>,
    mut quads: Query<&mut Visibility, (With<VerificationQuad>, With<PanelQuad>)>,
) {
    let shown = panels.verification && matches!(*auth, AuthState::SignedIn(_));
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
