//! The view: draws the panel on a texture-backed quad. Needs the render plugins.

use bevy::prelude::*;
use bevy::ui::UiTargetCamera;

use super::{RoomSelection, row_label};
use crate::client_bridge::{AuthState, RoomsState};
use crate::ui::panel::{Panel, PanelQuad, PanelSpec, ensure_scene_camera, spawn_panel};
const PANEL: PanelSpec = PanelSpec {
    pixels: UVec2::new(720, 960),
    world: Vec2::new(0.9, 1.2),
    transform: Transform::from_xyz(-0.55, 0.0, 0.0),
};

const ROW_FONT: f32 = 28.0;
const SELECTED_BACKGROUND: Color = Color::srgb(0.2, 0.35, 0.75);

#[derive(Component)]
struct RoomRows;

#[derive(Component)]
struct RoomListQuad;

/// The room list's view. Needs the render plugins.
#[derive(Debug, Default, Clone, Copy)]
pub struct RoomListViewPlugin;

impl Plugin for RoomListViewPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, (ensure_scene_camera, spawn_view).chain())
            .add_systems(Update, (rebuild_rows, show_only_when_signed_in));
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
        1,
    );
    commands
        .entity(quad)
        .insert((RoomListQuad, Visibility::Hidden));
    commands.spawn((
        Node {
            width: percent(100),
            height: percent(100),
            flex_direction: FlexDirection::Column,
            padding: px(16).all(),
            row_gap: px(4),
            overflow: Overflow::clip(),
            ..default()
        },
        UiTargetCamera(ui_camera),
        RoomRows,
    ));
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn rebuild_rows(
    mut commands: Commands,
    rooms: Res<RoomsState>,
    selection: Res<RoomSelection>,
    container: Single<Entity, With<RoomRows>>,
) {
    if !rooms.is_changed() && !selection.is_changed() {
        return;
    }
    // Rebuilt whole: the list is a few hundred short rows. Scrolling a long list needs
    // windowing, which comes with the focus work.
    commands.entity(*container).despawn_children();
    commands.entity(*container).with_children(|rows| {
        let text = if rooms.rooms.is_empty() {
            let message = rooms.error.as_ref().map_or_else(
                || {
                    if rooms.loaded {
                        "No rooms yet."
                    } else {
                        "Loading rooms..."
                    }
                    .to_owned()
                },
                ToString::to_string,
            );
            vec![(message, false)]
        } else {
            rooms
                .rooms
                .iter()
                .map(|room| {
                    (
                        row_label(room),
                        selection.room_id.as_deref() == Some(room.room_id.as_str()),
                    )
                })
                .collect()
        };
        for (label, selected) in text {
            rows.spawn((
                Node {
                    padding: px(8).all(),
                    ..default()
                },
                BackgroundColor(if selected {
                    SELECTED_BACKGROUND
                } else {
                    Color::NONE
                }),
                children![(
                    Text::new(label),
                    TextFont {
                        font: FontSource::sans_serif(),
                        font_size: FontSize::Px(ROW_FONT),
                        ..default()
                    },
                )],
            ));
        }
    });
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_only_when_signed_in(
    auth: Res<AuthState>,
    mut quads: Query<&mut Visibility, (With<RoomListQuad>, With<PanelQuad>)>,
) {
    let wanted = if matches!(*auth, AuthState::SignedIn(_)) {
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
