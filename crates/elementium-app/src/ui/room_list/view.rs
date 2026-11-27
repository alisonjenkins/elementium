//! The view: draws the panel on a texture-backed quad. Needs the render plugins.

use bevy::input::mouse::MouseScrollUnit;
use bevy::picking::events::{PointerClick, PointerScroll};
use bevy::prelude::*;
use bevy::ui::UiTargetCamera;

use super::{RoomSelection, row_label};
use crate::client_bridge::{AuthState, OpenRoomRequested, RoomsState};
use crate::ui::focus::{FocusStop, UiFocus};
use crate::ui::layout;
use crate::ui::panel::{Panel, PanelQuad, PanelSpec, ensure_scene_camera, spawn_panel};
const PANEL: PanelSpec = layout::ROOM_LIST;

const ROW_FONT: f32 = 28.0;
const SELECTED_BACKGROUND: Color = Color::srgb(0.2, 0.35, 0.75);
/// How far one wheel notch moves the list: about one row.
const PIXELS_PER_LINE: f32 = 48.0;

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
    commands
        .spawn((
            Node {
                width: percent(100),
                height: percent(100),
                flex_direction: FlexDirection::Column,
                padding: px(16).all(),
                row_gap: px(4),
                overflow: Overflow::scroll_y(),
                ..default()
            },
            ScrollPosition::default(),
            UiTargetCamera(ui_camera),
            RoomRows,
        ))
        .observe(scroll_rows);
}

/// The wheel over the list scrolls it. Bevy clamps the offset to the content when it lays out.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn scroll_rows(scroll: On<PointerScroll>, mut lists: Query<&mut ScrollPosition, With<RoomRows>>) {
    let Ok(mut position) = lists.get_mut(scroll.entity) else {
        return;
    };
    let lines = match scroll.unit {
        MouseScrollUnit::Line => scroll.y * PIXELS_PER_LINE,
        MouseScrollUnit::Pixel => scroll.y,
    };
    position.0.y = (position.0.y - lines).max(0.0);
}

/// A click on a row opens that room, as Enter on the selected row does.
fn open_clicked_room(
    room_id: String,
) -> impl FnMut(On<PointerClick>, ResMut<RoomSelection>, ResMut<UiFocus>, MessageWriter<OpenRoomRequested>)
{
    move |_, mut selection, mut focus, mut open| {
        focus.stop = FocusStop::RoomList;
        selection.room_id = Some(room_id.clone());
        open.write(OpenRoomRequested {
            room_id: room_id.clone(),
        });
    }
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
            vec![(message, None, false)]
        } else {
            rooms
                .rooms
                .iter()
                .map(|room| {
                    (
                        row_label(room),
                        Some(room.room_id.clone()),
                        selection.room_id.as_deref() == Some(room.room_id.as_str()),
                    )
                })
                .collect()
        };
        for (label, room_id, selected) in text {
            let mut row = rows.spawn((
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
            if let Some(room_id) = room_id {
                row.observe(open_clicked_room(room_id));
            }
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
