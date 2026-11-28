//! The view: draws the panel on a texture-backed quad, as a glass card over the backdrop.
//! Needs the render plugins.

use bevy::picking::events::PointerClick;
use bevy::prelude::*;
use bevy::ui::UiTargetCamera;

use elementium_client::RoomSummary;

use super::RoomSelection;
use crate::call::CallStatus;
use crate::call::controls::ControlsStatus;
use crate::client_bridge::{AuthState, OpenRoomRequested, RoomsState};
use crate::ui::call_bar::view_model;
use crate::ui::fit::{FitChat, PlacedChat};
use crate::ui::focus::{FocusStop, UiFocus};
use crate::ui::layout::{self, ChatPanel};
use crate::ui::panel::{
    Panel, PanelLook, PanelQuad, PanelSpec, ensure_scene_camera, spawn_panel_with,
};
use crate::ui::style::{
    BADGE, MENTION_BADGE, MUTED_TEXT, SELECTED_GLOW, SELECTED_ROW, avatar_color, badge_text, card,
    initial, rounded,
};
use crate::ui::wheel_scroll::scroll_with_wheel;
const PANEL: PanelSpec = layout::ROOM_LIST;

const TITLE_FONT: f32 = 38.0;
const ROW_FONT: f32 = 28.0;
const BADGE_FONT: f32 = 22.0;
const AVATAR_SIZE: f32 = 52.0;
const PADDING: f32 = 24.0;

#[derive(Component)]
struct RoomListRoot;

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
            .add_systems(
                Update,
                (rebuild_rows, show_only_when_signed_in, clear_the_call_card),
            );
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
        1,
        PanelLook::Glass,
    );
    commands.entity(quad).insert((
        RoomListQuad,
        FitChat(ChatPanel::RoomList),
        Visibility::Hidden,
    ));
    commands
        .spawn((
            card(Node {
                width: percent(100),
                height: percent(100),
                flex_direction: FlexDirection::Column,
                padding: px(PADDING).all(),
                row_gap: px(14),
                ..default()
            }),
            UiTargetCamera(ui_camera),
            RoomListRoot,
        ))
        .with_children(|root| {
            root.spawn((
                Text::new("Rooms"),
                font(TITLE_FONT),
                Node {
                    margin: UiRect::left(px(8)),
                    ..default()
                },
            ));
            root.spawn((
                Node {
                    flex_grow: 1.0,
                    min_height: px(0),
                    flex_direction: FlexDirection::Column,
                    row_gap: px(6),
                    overflow: Overflow::scroll_y(),
                    ..default()
                },
                ScrollPosition::default(),
                RoomRows,
            ))
            .observe(scroll_with_wheel);
        });
}

fn font(size: f32) -> TextFont {
    TextFont {
        font: FontSource::sans_serif(),
        font_size: FontSize::Px(size),
        ..default()
    }
}

/// A circle with the room's initial, in the room's colour.
fn avatar(room: &RoomSummary) -> impl Bundle {
    (
        Node {
            width: px(AVATAR_SIZE),
            height: px(AVATAR_SIZE),
            flex_shrink: 0.0,
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
            border_radius: BorderRadius::all(percent(50)),
            ..default()
        },
        BackgroundColor(avatar_color(&room.room_id)),
        children![(Text::new(initial(&room.display_name)), font(26.0))],
    )
}

/// The unread pill, pink when the user is mentioned.
fn badge(count: String, mentioned: bool) -> impl Bundle {
    (
        Node {
            min_width: px(36),
            padding: UiRect::axes(px(12), px(3)),
            justify_content: JustifyContent::Center,
            flex_shrink: 0.0,
            border_radius: BorderRadius::all(px(16)),
            ..default()
        },
        BackgroundColor(if mentioned { MENTION_BADGE } else { BADGE }),
        children![(Text::new(count), font(BADGE_FONT))],
    )
}

fn spawn_room_row(rows: &mut ChildSpawnerCommands, room: &RoomSummary, selected: bool) {
    let mut row = rows.spawn((
        rounded(
            Node {
                padding: UiRect::axes(px(12), px(10)),
                align_items: AlignItems::Center,
                column_gap: px(16),
                flex_shrink: 0.0,
                ..default()
            },
            18.0,
        ),
        BackgroundColor(if selected { SELECTED_ROW } else { Color::NONE }),
    ));
    if selected {
        row.insert((
            BorderColor::all(SELECTED_GLOW),
            BoxShadow::new(SELECTED_GLOW.with_alpha(0.18), px(0), px(0), px(0), px(10)),
        ));
    } else {
        row.insert(BorderColor::all(Color::NONE));
    }
    row.with_children(|row| {
        row.spawn(avatar(room));
        row.spawn((
            Text::new(room.display_name.clone()),
            font(ROW_FONT),
            TextLayout::no_wrap(),
            Node {
                flex_grow: 1.0,
                overflow: Overflow::clip(),
                ..default()
            },
        ));
        if let Some(count) = badge_text(room.unread.notifications) {
            row.spawn(badge(count, room.unread.highlights > 0));
        }
    });
    row.observe(open_clicked_room(room.room_id.clone()));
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
        if rooms.rooms.is_empty() {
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
            rows.spawn((
                Text::new(message),
                font(ROW_FONT),
                TextColor(MUTED_TEXT),
                Node {
                    margin: UiRect::left(px(8)),
                    ..default()
                },
            ));
            return;
        }
        for room in &rooms.rooms {
            let selected = selection.room_id.as_deref() == Some(room.room_id.as_str());
            spawn_room_row(rows, room, selected);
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

/// While a call is held its participants card sits over the foot of the room list, so the
/// rows end above it.
// Bevy systems take their parameters by value.
#[allow(
    clippy::needless_pass_by_value,
    clippy::arithmetic_side_effects,
    reason = "f32 layout has no overflow to guard"
)]
fn clear_the_call_card(
    call: Res<CallStatus>,
    controls: Res<ControlsStatus>,
    placed: Option<Res<PlacedChat>>,
    mut root: Single<&mut Node, With<RoomListRoot>>,
) {
    let hidden = if view_model(&call, &controls).is_some() {
        let chat = placed.map_or_else(layout::ChatLayout::design, |placed| placed.0);
        // Both specs are at full size; scaling them alike leaves the share covered unchanged.
        layout::covered_from_bottom(&chat.room_list, &chat.participants)
            * f32::from(u16::try_from(PANEL.pixels.y).unwrap_or(u16::MAX))
    } else {
        0.0
    };
    let wanted = px(PADDING + hidden);
    if root.padding.bottom != wanted {
        root.padding.bottom = wanted;
    }
}
