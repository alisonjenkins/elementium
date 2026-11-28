//! The view: draws the panel on a texture-backed quad, as a glass card over the backdrop.
//! The spaces rail runs down the left edge; the rooms of the chosen entry fill the rest.
//! Needs the render plugins.

use bevy::picking::events::PointerClick;
use bevy::prelude::*;
use bevy::ui::UiTargetCamera;

use elementium_client::RoomSummary;

use super::RoomSelection;
use super::rail::{RailEntry, RailSelection, rail_entries, rail_title, rail_unread, visible_rooms};
use crate::call::CallStatus;
use crate::call::controls::ControlsStatus;
use crate::client_bridge::{AuthState, OpenRoomRequested, RoomsState};
use crate::ui::call_bar::view_model;
use crate::ui::create_room::OpenCreateRoomRequested;
use crate::ui::fit::FitChat;
use crate::ui::focus::{FocusStop, UiFocus};
use crate::ui::layout::{self, ChatPanel};
use crate::ui::panel::{
    Panel, PanelLook, PanelQuad, PanelSpec, ensure_scene_camera, spawn_panel_with,
};
use crate::ui::sign_out::OpenSignOutRequested;
use crate::ui::start_dm::OpenStartDmRequested;
use crate::ui::style::{
    BADGE, EDGE_COLOR, MENTION_BADGE, MUTED_TEXT, SECONDARY_BUTTON, SELECTED_GLOW, SELECTED_ROW,
    avatar_color, badge_text, card, initial, rounded,
};
use crate::ui::wheel_scroll::scroll_with_wheel;
const PANEL: PanelSpec = layout::ROOM_LIST;

const TITLE_FONT: f32 = 38.0;
const ROW_FONT: f32 = 28.0;
const BADGE_FONT: f32 = 22.0;
const AVATAR_SIZE: f32 = 52.0;
const PADDING: f32 = 24.0;
const RAIL_ICON: f32 = 64.0;
const RAIL_FONT: f32 = 28.0;
const RAIL_BADGE_FONT: f32 = 16.0;

#[derive(Component)]
struct RoomListRoot;

#[derive(Component)]
struct RoomRows;

#[derive(Component)]
struct RoomListQuad;

#[derive(Component)]
struct RailIcons;

#[derive(Component)]
struct ListTitle;

/// The room list's view. Needs the render plugins.
#[derive(Debug, Default, Clone, Copy)]
pub struct RoomListViewPlugin;

impl Plugin for RoomListViewPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, (ensure_scene_camera, spawn_view).chain())
            .add_systems(
                Update,
                (
                    rebuild_rail,
                    retitle,
                    rebuild_rows,
                    show_when_signed_in_out_of_a_call,
                ),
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
                flex_direction: FlexDirection::Row,
                padding: px(PADDING).all(),
                column_gap: px(18),
                ..default()
            }),
            UiTargetCamera(ui_camera),
            RoomListRoot,
        ))
        .with_children(|root| {
            root.spawn((
                Node {
                    width: px(RAIL_ICON + 16.0),
                    flex_shrink: 0.0,
                    flex_direction: FlexDirection::Column,
                    align_items: AlignItems::Center,
                    row_gap: px(14),
                    padding: UiRect {
                        top: px(4),
                        right: px(12),
                        ..default()
                    },
                    border: UiRect::right(px(1)),
                    overflow: Overflow::scroll_y(),
                    ..default()
                },
                BorderColor::all(EDGE_COLOR.with_alpha(0.2)),
                ScrollPosition::default(),
                RailIcons,
            ))
            .observe(scroll_with_wheel);
            root.spawn(Node {
                flex_grow: 1.0,
                min_width: px(0),
                // Without this the column is at least as tall as all its rows, so a long list
                // pushes the card past the foot of its panel instead of scrolling.
                min_height: px(0),
                flex_direction: FlexDirection::Column,
                row_gap: px(14),
                ..default()
            })
            .with_children(|list| {
                list.spawn((
                    Text::new("Home"),
                    font(TITLE_FONT),
                    TextLayout::no_wrap(),
                    Node {
                        margin: UiRect::left(px(8)),
                        overflow: Overflow::clip(),
                        ..default()
                    },
                    ListTitle,
                ));
                list.spawn((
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

/// What a rail icon shows: a symbol for People and Home, the space's initial otherwise.
fn rail_glyph(rooms: &[RoomSummary], entry: &RailEntry) -> (String, Color) {
    match entry {
        RailEntry::People => ("@".to_owned(), SECONDARY_BUTTON),
        RailEntry::Home => ("#".to_owned(), SECONDARY_BUTTON),
        RailEntry::Space(id) => (initial(&rail_title(rooms, entry)), avatar_color(id)),
    }
}

/// One rail icon: a rounded square, ringed and marked with a bar when chosen, with the
/// entry's unread total in its corner.
fn spawn_rail_icon(
    rail: &mut ChildSpawnerCommands,
    rooms: &[RoomSummary],
    entry: &RailEntry,
    selected: bool,
) {
    let (glyph, colour) = rail_glyph(rooms, entry);
    let unread = rail_unread(rooms, entry);
    let mut icon = rail.spawn((
        Node {
            width: px(RAIL_ICON),
            height: px(RAIL_ICON),
            flex_shrink: 0.0,
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
            border: px(2).all(),
            border_radius: BorderRadius::all(px(if selected { 20.0 } else { 26.0 })),
            ..default()
        },
        BackgroundColor(colour),
    ));
    if selected {
        icon.insert((
            BorderColor::all(SELECTED_GLOW),
            BoxShadow::new(SELECTED_GLOW.with_alpha(0.3), px(0), px(0), px(0), px(12)),
        ));
    } else {
        icon.insert(BorderColor::all(Color::NONE));
    }
    icon.with_children(|icon| {
        icon.spawn((Text::new(glyph), font(RAIL_FONT)));
        if selected {
            // The bar left of the chosen icon, as a server rail marks the open server.
            icon.spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: px(-12),
                    width: px(5),
                    height: px(36),
                    border_radius: BorderRadius::all(px(3)),
                    ..default()
                },
                BackgroundColor(SELECTED_GLOW.with_alpha(1.0)),
            ));
        }
        if let Some(count) = badge_text(unread.notifications) {
            icon.spawn((
                Node {
                    position_type: PositionType::Absolute,
                    right: px(-8),
                    bottom: px(-6),
                    min_width: px(24),
                    padding: UiRect::axes(px(6), px(1)),
                    justify_content: JustifyContent::Center,
                    border_radius: BorderRadius::all(px(12)),
                    ..default()
                },
                BackgroundColor(if unread.highlights > 0 {
                    MENTION_BADGE
                } else {
                    BADGE
                }),
                children![(Text::new(count), font(RAIL_BADGE_FONT))],
            ));
        }
    });
    icon.observe(show_clicked_entry(entry.clone()));
}

/// A click on a rail icon shows that entry's rooms.
fn show_clicked_entry(
    entry: RailEntry,
) -> impl FnMut(On<PointerClick>, ResMut<RailSelection>, ResMut<UiFocus>) {
    move |_, mut rail, mut focus| {
        focus.stop = FocusStop::RoomList;
        rail.set_if_neq(RailSelection {
            entry: entry.clone(),
        });
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn rebuild_rail(
    mut commands: Commands,
    auth: Res<AuthState>,
    rooms: Res<RoomsState>,
    rail: Res<RailSelection>,
    container: Single<Entity, With<RailIcons>>,
) {
    if !auth.is_changed() && !rooms.is_changed() && !rail.is_changed() {
        return;
    }
    commands.entity(*container).despawn_children();
    commands.entity(*container).with_children(|icons| {
        for entry in rail_entries(&rooms.rooms) {
            spawn_rail_icon(icons, &rooms.rooms, &entry, entry == rail.entry);
        }
        spawn_create_room_icon(icons);
        if let AuthState::SignedIn(info) = &*auth {
            spawn_account_icon(icons, &info.user_id);
        }
    });
}

/// The account's own initial at the foot of the rail opens the sign-out card, as Ctrl+Shift+O
/// does.
fn spawn_account_icon(rail: &mut ChildSpawnerCommands, user_id: &str) {
    rail.spawn((
        Node {
            width: px(RAIL_ICON),
            height: px(RAIL_ICON),
            flex_shrink: 0.0,
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
            border: px(2).all(),
            border_radius: BorderRadius::all(px(RAIL_ICON / 2.0)),
            ..default()
        },
        BackgroundColor(avatar_color(user_id)),
        BorderColor::all(EDGE_COLOR.with_alpha(0.25)),
        children![(Text::new(initial(user_id)), font(RAIL_FONT))],
    ))
    .observe(
        |_: On<PointerClick>, mut opens: MessageWriter<OpenSignOutRequested>| {
            opens.write(OpenSignOutRequested);
        },
    );
}

/// The "+" at the foot of the rail opens the start-chat dialog under People, as Ctrl+Shift+P
/// does, and the create-room dialog elsewhere, as Ctrl+Shift+N does.
fn spawn_create_room_icon(rail: &mut ChildSpawnerCommands) {
    rail.spawn((
        Node {
            width: px(RAIL_ICON),
            height: px(RAIL_ICON),
            flex_shrink: 0.0,
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
            border: px(2).all(),
            border_radius: BorderRadius::all(px(26.0)),
            ..default()
        },
        BackgroundColor(SECONDARY_BUTTON),
        BorderColor::all(EDGE_COLOR.with_alpha(0.25)),
        children![(Text::new("+"), font(RAIL_FONT))],
    ))
    .observe(open_create_room);
}

/// A click on the rail's "+" asks for the start-chat dialog under People, else the create-room
/// dialog.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn open_create_room(
    _: On<PointerClick>,
    rail: Res<RailSelection>,
    mut start_dm: MessageWriter<OpenStartDmRequested>,
    mut create_room: MessageWriter<OpenCreateRoomRequested>,
) {
    if rail.entry == RailEntry::People {
        start_dm.write(OpenStartDmRequested);
    } else {
        create_room.write(OpenCreateRoomRequested);
    }
}

/// The heading names the rail entry: People, Home, or the space.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn retitle(
    rooms: Res<RoomsState>,
    rail: Res<RailSelection>,
    mut title: Single<&mut Text, With<ListTitle>>,
) {
    if !rooms.is_changed() && !rail.is_changed() {
        return;
    }
    let wanted = rail_title(&rooms.rooms, &rail.entry);
    if title.0 != wanted {
        title.0 = wanted;
    }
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
    rail: Res<RailSelection>,
    container: Single<Entity, With<RoomRows>>,
) {
    if !rooms.is_changed() && !selection.is_changed() && !rail.is_changed() {
        return;
    }
    // Rebuilt whole: the list is a few hundred short rows. Scrolling a long list needs
    // windowing, which comes with the focus work.
    commands.entity(*container).despawn_children();
    let visible = visible_rooms(&rooms.rooms, &rail.entry);
    commands.entity(*container).with_children(|rows| {
        if visible.is_empty() {
            let message = rooms.error.as_ref().map_or_else(
                || {
                    if rooms.loaded {
                        match rail.entry {
                            RailEntry::People => "No direct messages yet.",
                            RailEntry::Home if rooms.rooms.is_empty() => "No rooms yet.",
                            RailEntry::Home => "Every room is in a space.",
                            RailEntry::Space(_) => "No rooms you have joined in this space.",
                        }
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
        for room in visible {
            let selected = selection.room_id.as_deref() == Some(room.room_id.as_str());
            spawn_room_row(rows, room, selected);
        }
    });
}

/// Shown while signed in, except during a call, whose stage takes the room list's place.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_when_signed_in_out_of_a_call(
    auth: Res<AuthState>,
    call: Res<CallStatus>,
    controls: Res<ControlsStatus>,
    mut quads: Query<&mut Visibility, (With<RoomListQuad>, With<PanelQuad>)>,
) {
    let signed_in = matches!(*auth, AuthState::SignedIn(_));
    let wanted = if signed_in && view_model(&call, &controls).is_none() {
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
