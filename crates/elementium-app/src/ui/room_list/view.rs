//! The view: draws the panel on a texture-backed quad, as a glass card over the backdrop.
//! The spaces rail runs down the left edge; the rooms of the chosen entry fill the rest.
//! Needs the render plugins.

use bevy::picking::events::PointerClick;
use bevy::prelude::*;
use bevy::ui::UiTargetCamera;

use elementium_client::RoomSummary;

use super::rail::{RailEntry, RailSelection, rail_entries, rail_title, rail_unread, visible_rooms};
use super::{RoomSelection, call_names, room_list_shown};
use crate::call::CallStatus;
use crate::call::controls::ControlsStatus;
use crate::client_bridge::{AuthState, OpenRoomRequested, RoomsState};
use crate::ui::avatars::picture_layer;
use crate::ui::call_bar::view_model;
use crate::ui::create_room::OpenCreateRoomRequested;
use crate::ui::fit::{FitChat, PlacedChat};
use crate::ui::focus::{FocusStop, UiFocus};
use crate::ui::layout::{self, ChatPanel};
use crate::ui::panel::{
    Panel, PanelLook, PanelQuad, PanelSpec, ensure_scene_camera, spawn_panel_with,
};
use crate::ui::settings::OpenSettingsRequested;
use crate::ui::sign_out::OpenSignOutRequested;
use crate::ui::start_dm::OpenStartDmRequested;
use crate::ui::style::{
    BADGE, CARD_BACKGROUND, LINE, LINE_2, LIVE, MENTION_BADGE, SECONDARY_BUTTON, SELECTED_GLOW,
    SELECTED_ROW, TEXT, TEXT_2, TEXT_3, accent_gradient, avatar_color, badge_text, initial, radius,
    size, text_font,
};
use crate::ui::wheel_scroll::scroll_with_wheel;
use bevy::text::FontWeight;
const PANEL: PanelSpec = layout::ROOM_LIST;

/// The rail's width, the gap after it, and its icons.
const RAIL_WIDTH: f32 = 60.0;
const RAIL_GAP: f32 = 10.0;
const RAIL_ICON: f32 = 38.0;
const ROW_HEIGHT: f32 = 30.0;
const AVATAR_SIZE: f32 = 20.0;
const HEADER_HEIGHT: f32 = 48.0;
const CALL_MEMBER_HEIGHT: f32 = 22.0;
const CALL_MEMBER_AVATAR: f32 = 16.0;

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
        app.add_message::<OpenSettingsRequested>()
            .add_systems(Startup, (ensure_scene_camera, spawn_view, decode_gear).chain())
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
    // The rail floats on its own; the rooms sit on a glass card beside it.
    commands
        .spawn((
            Node {
                width: percent(100),
                height: percent(100),
                min_width: px(0),
                min_height: px(0),
                flex_direction: FlexDirection::Row,
                column_gap: px(RAIL_GAP),
                ..default()
            },
            UiTargetCamera(ui_camera),
            RoomListRoot,
        ))
        .with_children(|root| {
            root.spawn((
                Node {
                    width: px(RAIL_WIDTH),
                    flex_shrink: 0.0,
                    min_height: px(0),
                    flex_direction: FlexDirection::Column,
                    align_items: AlignItems::Center,
                    row_gap: px(8),
                    padding: UiRect::vertical(px(12)),
                    overflow: Overflow::scroll_y(),
                    ..default()
                },
                ScrollPosition::default(),
                RailIcons,
            ))
            .observe(scroll_with_wheel);
            root.spawn((
                Node {
                    flex_grow: 1.0,
                    min_width: px(0),
                    // Without this the column is at least as tall as all its rows, so a long
                    // list pushes the card past the foot of its panel instead of scrolling.
                    min_height: px(0),
                    flex_direction: FlexDirection::Column,
                    border: px(1).all(),
                    border_radius: BorderRadius::all(px(radius::CARD)),
                    ..default()
                },
                BackgroundColor(CARD_BACKGROUND),
                BorderColor::all(LINE_2),
            ))
            .with_children(|list| {
                list.spawn((
                    Node {
                        height: px(HEADER_HEIGHT),
                        flex_shrink: 0.0,
                        align_items: AlignItems::Center,
                        padding: UiRect::horizontal(px(14)),
                        border: UiRect::bottom(px(1)),
                        ..default()
                    },
                    BorderColor::all(LINE),
                ))
                .with_children(|header| {
                    header.spawn((
                        Text::new("Home"),
                        text_font(size::TITLE - 1.0, FontWeight::SEMIBOLD),
                        TextColor(TEXT),
                        TextLayout::no_wrap(),
                        Node {
                            overflow: Overflow::clip(),
                            ..default()
                        },
                        ListTitle,
                    ));
                });
                list.spawn((
                    Node {
                        flex_grow: 1.0,
                        min_height: px(0),
                        flex_direction: FlexDirection::Column,
                        row_gap: px(1),
                        padding: UiRect::all(px(8)),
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

fn font(px: f32) -> TextFont {
    text_font(px, FontWeight::NORMAL)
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
        children![
            (
                Text::new(initial(&room.display_name)),
                text_font(size::CAPTION, FontWeight::SEMIBOLD),
                TextColor(Color::WHITE),
            ),
            picture_layer(room.avatar.as_ref(), BorderRadius::all(percent(50))),
        ],
    )
}

/// The unread pill, pink when the user is mentioned.
fn badge(count: String, mentioned: bool) -> impl Bundle {
    (
        Node {
            min_width: px(18),
            height: px(17),
            padding: UiRect::horizontal(px(5)),
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
            flex_shrink: 0.0,
            border_radius: BorderRadius::all(px(9)),
            ..default()
        },
        BackgroundColor(if mentioned { MENTION_BADGE } else { BADGE }),
        children![(
            Text::new(count),
            text_font(size::CAPTION, FontWeight::SEMIBOLD),
            TextColor(Color::WHITE),
        )],
    )
}

fn spawn_room_row(rows: &mut ChildSpawnerCommands, room: &RoomSummary, selected: bool) {
    // Bold for anything unread, Slack style, even in a room that only notifies on mentions;
    // the badge counts only what notifies.
    let unread = room.unread.is_unread();
    let mut row = rows.spawn((
        Node {
            height: px(ROW_HEIGHT),
            flex_shrink: 0.0,
            padding: UiRect::horizontal(px(8)),
            align_items: AlignItems::Center,
            column_gap: px(8),
            border: px(1).all(),
            border_radius: BorderRadius::all(px(radius::ROW)),
            ..default()
        },
        BackgroundColor(if selected { SELECTED_ROW } else { Color::NONE }),
        BorderColor::all(if selected { SELECTED_GLOW } else { Color::NONE }),
    ));
    row.with_children(|row| {
        row.spawn(avatar(room));
        row.spawn((
            Text::new(room.display_name.clone()),
            text_font(
                size::BODY,
                if unread || selected {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                },
            ),
            TextColor(if unread || selected { TEXT } else { TEXT_2 }),
            TextLayout::no_wrap(),
            Node {
                flex_grow: 1.0,
                min_width: px(0),
                overflow: Overflow::clip(),
                ..default()
            },
        ));
        if !room.call.is_empty() {
            // A call is going: a small live dot, with who is in it listed under the row.
            row.spawn((
                Node {
                    width: px(7),
                    height: px(7),
                    flex_shrink: 0.0,
                    border_radius: BorderRadius::all(percent(50)),
                    ..default()
                },
                BackgroundColor(LIVE),
                BoxShadow::new(LIVE.with_alpha(0.25), px(0), px(0), px(3), px(0)),
            ));
        }
        if let Some(count) = badge_text(room.unread.notifications.max(room.unread.highlights)) {
            row.spawn(badge(count, room.unread.highlights > 0));
        }
    });
    row.observe(open_clicked_room(room.room_id.clone()));
    if !room.call.is_empty() {
        spawn_call_members(rows, room);
    }
}

/// Who is in a room's call, one short line each under the room's row, so the user sees who
/// they would join before joining.
fn spawn_call_members(rows: &mut ChildSpawnerCommands, room: &RoomSummary) {
    rows.spawn(Node {
        flex_direction: FlexDirection::Column,
        flex_shrink: 0.0,
        row_gap: px(1),
        padding: UiRect {
            left: px(8.0 + AVATAR_SIZE + 8.0),
            bottom: px(4),
            ..default()
        },
        ..default()
    })
    .with_children(|list| {
        for (member, name) in room.call.iter().zip(call_names(room)) {
            list.spawn(Node {
                height: px(CALL_MEMBER_HEIGHT),
                flex_shrink: 0.0,
                align_items: AlignItems::Center,
                column_gap: px(7),
                ..default()
            })
            .with_children(|line| {
                line.spawn((
                    Node {
                        width: px(CALL_MEMBER_AVATAR),
                        height: px(CALL_MEMBER_AVATAR),
                        flex_shrink: 0.0,
                        justify_content: JustifyContent::Center,
                        align_items: AlignItems::Center,
                        border_radius: BorderRadius::all(percent(50)),
                        ..default()
                    },
                    BackgroundColor(avatar_color(&member.user_id)),
                    children![
                        (
                            Text::new(initial(&name)),
                            text_font(9.0, FontWeight::SEMIBOLD),
                            TextColor(Color::WHITE),
                        ),
                        picture_layer(member.avatar.as_ref(), BorderRadius::all(percent(50))),
                    ],
                ));
                line.spawn((
                    Text::new(name),
                    text_font(size::SMALL + 0.5, FontWeight::NORMAL),
                    TextColor(TEXT_2),
                    TextLayout::no_wrap(),
                    Node {
                        min_width: px(0),
                        overflow: Overflow::clip(),
                        ..default()
                    },
                ));
            });
        }
    });
}

/// What a rail icon shows: a symbol for People and Home, the space's initial otherwise, on a
/// quiet fill; the chosen one is lit with the accent instead.
fn rail_glyph(rooms: &[RoomSummary], entry: &RailEntry) -> (String, Color) {
    match entry {
        RailEntry::People => ("@".to_owned(), SECONDARY_BUTTON),
        RailEntry::Home => ("#".to_owned(), SECONDARY_BUTTON),
        RailEntry::Space(_) => (initial(&rail_title(rooms, entry)), SECONDARY_BUTTON),
    }
}

/// The dot on a rail icon whose rooms have unread messages but nothing that notifies.
#[derive(Component, Debug)]
struct RailUnreadDot;

/// One rail icon: a rounded square, lit with the accent and marked with a bar when chosen,
/// with the entry's unread total in its corner.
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
            border: px(1).all(),
            border_radius: BorderRadius::all(px(11)),
            ..default()
        },
        BackgroundColor(colour),
        BorderColor::all(if selected {
            Color::srgba(1.0, 1.0, 1.0, 0.15)
        } else {
            Color::NONE
        }),
    ));
    if selected {
        icon.insert((
            accent_gradient(),
            BoxShadow::new(SELECTED_GLOW, px(0), px(6), px(-6), px(18)),
        ));
    }
    icon.with_children(|icon| {
        icon.spawn((
            Text::new(glyph),
            text_font(size::BODY + 0.5, FontWeight::SEMIBOLD),
            TextColor(if selected { Color::WHITE } else { TEXT_2 }),
        ));
        if let RailEntry::Space(id) = entry {
            let space = rooms.iter().find(|room| &room.room_id == id);
            icon.spawn(picture_layer(
                space.and_then(|space| space.avatar.as_ref()),
                BorderRadius::all(px(10)),
            ));
        }
        if selected {
            // The bar left of the chosen icon, as a server rail marks the open server.
            icon.spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: px(-11),
                    width: px(3),
                    height: px(20),
                    border_radius: BorderRadius::right(px(3)),
                    ..default()
                },
                BackgroundColor(Color::WHITE),
            ));
        }
        let count = badge_text(unread.notifications.max(unread.highlights));
        if count.is_none() && unread.is_unread() {
            // Unread, but nothing that notifies: a quiet dot, as Slack marks a workspace.
            icon.spawn((
                Node {
                    position_type: PositionType::Absolute,
                    right: px(-3),
                    top: px(-3),
                    width: px(9),
                    height: px(9),
                    border_radius: BorderRadius::all(percent(50)),
                    border: px(2).all(),
                    ..default()
                },
                BackgroundColor(Color::WHITE),
                BorderColor::all(Color::srgb(0.02, 0.03, 0.05)),
                RailUnreadDot,
            ));
        }
        if let Some(count) = count {
            icon.spawn((
                Node {
                    position_type: PositionType::Absolute,
                    right: px(-5),
                    bottom: px(-4),
                    min_width: px(16),
                    height: px(15),
                    padding: UiRect::horizontal(px(4)),
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    border_radius: BorderRadius::all(px(8)),
                    border: px(2).all(),
                    ..default()
                },
                BackgroundColor(if unread.highlights > 0 {
                    MENTION_BADGE
                } else {
                    Color::srgb(0.25, 0.47, 0.95)
                }),
                BorderColor::all(Color::srgb(0.02, 0.03, 0.05)),
                children![(
                    Text::new(count),
                    text_font(9.5, FontWeight::BOLD),
                    TextColor(Color::WHITE),
                )],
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
    gear: Option<Res<GearIcon>>,
    container: Single<Entity, With<RailIcons>>,
) {
    let gear_changed = gear.as_ref().is_some_and(Res::is_changed);
    if !auth.is_changed() && !rooms.is_changed() && !rail.is_changed() && !gear_changed {
        return;
    }
    commands.entity(*container).despawn_children();
    commands.entity(*container).with_children(|icons| {
        for entry in rail_entries(&rooms.rooms) {
            spawn_rail_icon(icons, &rooms.rooms, &entry, entry == rail.entry);
        }
        spawn_create_room_icon(icons);
        if let AuthState::SignedIn(info) = &*auth {
            spawn_settings_icon(icons, gear.as_deref());
            spawn_account_icon(icons, &info.user_id);
        }
    });
}

/// The account's own initial at the foot of the rail opens the sign-out card, as Ctrl+Alt+Shift+O
/// does.
fn spawn_account_icon(rail: &mut ChildSpawnerCommands, user_id: &str) {
    rail.spawn((
        Node {
            width: px(30),
            height: px(30),
            flex_shrink: 0.0,
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
            border_radius: BorderRadius::all(percent(50)),
            ..default()
        },
        BackgroundColor(avatar_color(user_id)),
        children![(
            Text::new(initial(user_id)),
            text_font(size::SMALL, FontWeight::SEMIBOLD),
            TextColor(Color::WHITE),
        )],
    ))
    .observe(
        |_: On<PointerClick>, mut opens: MessageWriter<OpenSignOutRequested>| {
            opens.write(OpenSignOutRequested);
        },
    );
}

/// The gear on the rail: Lucide's `settings` (ISC licence, see `assets/icons/LICENSE-lucide`),
/// white at 48 px so it can be tinted.
#[derive(Resource, Debug, Clone)]
struct GearIcon(Handle<Image>);

fn decode_gear(mut commands: Commands, mut images: ResMut<Assets<Image>>) {
    use bevy::asset::RenderAssetUsages;
    use bevy::image::{CompressedImageFormats, ImageSampler, ImageType};
    match Image::from_buffer(
        include_bytes!("../../../assets/icons/settings.png"),
        ImageType::Extension("png"),
        CompressedImageFormats::NONE,
        true,
        ImageSampler::linear(),
        RenderAssetUsages::RENDER_WORLD,
    ) {
        Ok(image) => commands.insert_resource(GearIcon(images.add(image))),
        Err(error) => tracing::warn!(%error, "settings icon did not decode"),
    }
}

/// The gear above the account's initial, pushed to the rail's foot, opens the settings screen
/// as Ctrl+, does.
fn spawn_settings_icon(rail: &mut ChildSpawnerCommands, gear: Option<&GearIcon>) {
    let mut icon = rail.spawn((
        Node {
            width: px(30),
            height: px(30),
            // Pushed to the rail's foot, with the account under it.
            margin: UiRect::top(Val::Auto),
            flex_shrink: 0.0,
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
            border_radius: BorderRadius::all(px(radius::CONTROL)),
            ..default()
        },
        BackgroundColor(Color::NONE),
    ));
    match gear {
        Some(GearIcon(image)) => icon.with_child((
            ImageNode {
                image: image.clone(),
                color: TEXT_2,
                ..default()
            },
            Node {
                width: px(18),
                height: px(18),
                ..default()
            },
            bevy::picking::Pickable::IGNORE,
        )),
        None => icon.with_child((
            Text::new("⚙"),
            text_font(size::TITLE, FontWeight::NORMAL),
            TextColor(TEXT_2),
            bevy::picking::Pickable::IGNORE,
        )),
    };
    icon.observe(
        |_: On<PointerClick>, mut opens: MessageWriter<OpenSettingsRequested>| {
            opens.write(OpenSettingsRequested);
        },
    );
}

/// The "+" under the rail's icons opens the start-chat dialog under People, as Ctrl+Shift+K
/// does, and the create-room dialog elsewhere, as Ctrl+Shift+N does.
fn spawn_create_room_icon(rail: &mut ChildSpawnerCommands) {
    rail.spawn((
        Node {
            width: px(RAIL_ICON),
            height: px(RAIL_ICON),
            flex_shrink: 0.0,
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
            border: px(1).all(),
            border_radius: BorderRadius::all(px(11)),
            ..default()
        },
        BorderColor::all(LINE_2),
        children![(
            Text::new("+"),
            text_font(size::TITLE + 1.0, FontWeight::NORMAL),
            TextColor(TEXT_3),
        )],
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
                font(size::BODY),
                TextColor(TEXT_3),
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

/// Shown while signed in, except where the layout has no room for it: hidden by the user, or
/// during a call in a window too narrow to keep it beside the stage.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_when_signed_in_out_of_a_call(
    auth: Res<AuthState>,
    call: Res<CallStatus>,
    controls: Res<ControlsStatus>,
    placed: Option<Res<PlacedChat>>,
    mut quads: Query<&mut Visibility, (With<RoomListQuad>, With<PanelQuad>)>,
) {
    let signed_in = matches!(*auth, AuthState::SignedIn(_));
    let in_call = view_model(&call, &controls).is_some();
    let room_for_it = placed.map_or(!in_call, |placed| placed.0.rooms_shown);
    // The layout also drops it where the user hid it, out of a call too.
    let wanted = if room_list_shown(signed_in, in_call, room_for_it) && room_for_it {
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
