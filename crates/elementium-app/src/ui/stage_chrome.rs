//! Tile chrome: what each call tile wears over its picture. That is a small pill bottom left with
//! the person's name, and an edge that lights up while they speak.
//!
//! Every stage cell gets one, video or avatar, drawn on one texture-backed quad over the whole
//! stage a hair in front of the video quads. Only the pill and the edge are drawn; the rest of
//! the image is clear, so the picture shows through untouched.

use std::collections::HashMap;
use std::hash::BuildHasher;

use bevy::picking::Pickable;
use bevy::picking::events::PointerClick;
use bevy::picking::pointer::PointerButton;
use bevy::prelude::*;
use bevy::text::FontWeight;
use bevy::ui::UiTargetCamera;
use elementium_platform::call_media::{TrackId, TrackKind};

use crate::call::CallStatus;
use crate::call::controls::{CallControlRequest, ControlsStatus};
use crate::call::members::{CallMembers, Speaking};
use crate::call::remote::RemoteMedia;
use crate::call::stage::{
    CellKind, ShownFocus, StageFocus, StageSlot, StageSlots, cell_in_pixels, chip_in, fit,
    view_layout,
};
use crate::call::tiles::VideoTile;
use crate::client_bridge::RoomsState;
use crate::settings::sections::calls::{CallLook, SpeakingLook};
use crate::ui::call_bar::view_model;
use crate::ui::chat_cards::{CardColumn, column_place, spawn_card_column};
use crate::ui::chat_fold::spawn_fold_pill;
use crate::ui::fit::PlacedChat;
use crate::ui::fit::{FitChat, FitInFront};
use crate::ui::layout;
use crate::ui::layout::ChatPanel;
use crate::ui::panel::{
    Panel, PanelLook, PanelQuad, PanelSpec, ensure_scene_camera, spawn_panel_with,
};
use crate::ui::participants::{ChipAction, chip_request};
use crate::ui::share_window::spawn_window_pills;
use crate::ui::share_zoom::{spawn_zoom_bar, zoom_on_wheel};
use crate::ui::stage_avatars::{AVATAR_CARD_RADIUS, TILE_ASPECT};
use crate::ui::style::{ACCENT, LINE_2, LIVE, TEXT, TEXT_3, text_font};
use crate::ui::tile_menu::{
    MutedForMe, OpenMenu, TileMenu, TileMenuPlugin, VOLUME_STEPS, clamp_menu, lit_steps,
    menu_model, step_percent, toggle_mute,
};
use crate::ui::watch_idle::WatchCalm;

/// How far in front of the video quads the chrome sits, in world units: enough to win the
/// depth test, too little to see.
const BEFORE_VIDEO: f32 = 0.001;
/// A video quad has square corners, so its edge does too, near enough.
const VIDEO_RADIUS: f32 = 4.0;
// The stage image has a pixel for each window pixel it covers.
const PILL_HEIGHT: f32 = 28.0;
const PILL_INSET: f32 = 10.0;
const PILL_FONT: f32 = 13.5;
const PILL_DOT: f32 = 7.0;
const SPEAKING_EDGE: f32 = 3.0;
const MENU_WIDTH: f32 = 290.0;
const MENU_ROW: f32 = 36.0;
const MENU_PADDING: f32 = 6.0;
const MENU_RADIUS: f32 = 10.0;
const MENU_FONT: f32 = 13.5;
/// The glow round a speaker's tile: rings outside the edge, each wider and fainter. A box
/// shadow would also fill under the tile and tint the picture.
const GLOW_RINGS: [(f32, f32); 3] = [(3.0, 0.40), (6.0, 0.18), (10.0, 0.07)];

/// What one tile shows: whose it is, the pill's words, and where it is on the stage image.
#[derive(Debug, Clone, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each is an independent part of one tile's look"
)]
pub struct TileChrome {
    /// The stage cell it is for; a click focuses it.
    pub slot: StageSlot,
    /// The user whose speaking lights the edge.
    pub user: String,
    pub label: String,
    /// In the stage image's pixels, from the top left.
    pub rect: Rect,
    /// Avatar cards are rounder than videos.
    pub avatar: bool,
    /// A chip in a big call: fully round, its name beside the picture rather than in a pill.
    pub chip: bool,
    /// The screen being watched: its pill steps aside while the mouse rests.
    pub watched: bool,
    /// Its person shares a screen this user is not watching: the tile offers it. An unwatched
    /// share draws nothing, so this is the only sign of it on the stage.
    pub offer_watch: bool,
}

/// A video tile as the chrome needs it.
#[derive(Debug, Clone, PartialEq)]
pub struct ShownVideo {
    pub track_id: TrackId,
    pub user: String,
    pub kind: TrackKind,
    /// Width over height of its picture.
    pub aspect: f32,
}

/// The name a pill shows for `user`: their name in the room when known, else their id's local
/// part.
#[must_use]
pub fn display_name<S: BuildHasher>(user: &str, names: &HashMap<String, String, S>) -> String {
    names.get(user).cloned().unwrap_or_else(|| {
        let id = user.trim_start_matches('@');
        id.split_once(':').map_or(id, |(local, _)| local).to_owned()
    })
}

/// The chrome for every stage cell: each video at the shape of its picture, each avatar at
/// [`TILE_ASPECT`], as the stage and the avatar cards place them.
///
/// While a screen is watched its chrome comes first, so the faces floating over it are drawn,
/// and clicked, on top of it.
#[must_use]
pub fn tile_chrome<S: BuildHasher>(
    stage: &PanelSpec,
    slots: &StageSlots,
    view: &ShownFocus,
    videos: &[ShownVideo],
    names: &HashMap<String, String, S>,
) -> Vec<TileChrome> {
    let grid = view_layout(slots, view, stage.world);
    let watched = view.focus.0.as_ref().filter(|_| view.watch);
    let mut chrome: Vec<TileChrome> = slots
        .0
        .iter()
        .zip(&grid)
        .filter_map(|(slot, &(cell, kind))| {
            let (user, label, aspect, avatar) = match slot {
                StageSlot::Video(track_id) => {
                    let video = videos.iter().find(|video| &video.track_id == track_id)?;
                    let name = display_name(&video.user, names);
                    let label = if video.kind == TrackKind::Screen {
                        format!("{name} \u{b7} screen")
                    } else {
                        name
                    };
                    (video.user.clone(), label, video.aspect, false)
                }
                StageSlot::Avatar(user) => {
                    (user.clone(), display_name(user, names), TILE_ASPECT, true)
                }
            };
            let chip = kind == CellKind::Chip;
            let tile = if chip {
                chip_in(cell)
            } else {
                Rect::from_center_size(cell.center(), fit(aspect, cell.size()))
            };
            Some(TileChrome {
                slot: slot.clone(),
                user,
                label,
                rect: cell_in_pixels(tile, stage.world, stage.pixels),
                avatar,
                chip,
                watched: Some(slot) == watched,
                offer_watch: false,
            })
        })
        .collect();
    chrome.sort_by_key(|tile| Some(&tile.slot) != watched);
    chrome
}

/// Marks the tiles of everyone sharing a screen this user is not watching, so each offers it.
/// [`RemoteMedia::sharing`] holds only other people, so this user's own tile never does.
pub fn offer_watch(chrome: &mut [TileChrome], remote: &RemoteMedia) {
    for tile in chrome {
        tile.offer_watch = remote.is_sharing(&tile.user) && !remote.is_watching(&tile.user);
    }
}

/// Every call member's name in the room, from the room list's view of each room's call.
#[must_use]
pub fn call_names(rooms: &RoomsState) -> HashMap<String, String> {
    rooms
        .rooms
        .iter()
        .flat_map(|room| &room.call)
        .filter_map(|member| {
            member
                .display_name
                .clone()
                .map(|name| (member.user_id.clone(), name))
        })
        .collect()
}

#[derive(Component)]
struct ChromeQuad;

/// The node the chrome is rebuilt into.
#[derive(Component)]
struct ChromeRoot;

/// One tile's edge, for the user whose speaking lights it.
#[derive(Component)]
struct TileEdge(String);

/// One ring of a tile's glow, shown while its user speaks.
#[derive(Component)]
struct GlowRing(String);

/// The dot in a tile's pill, lit while its user speaks. The muted badge
/// ([`super::mic_badge`]) sits beside it.
#[derive(Component)]
pub struct PillDot(pub String);

/// The watched screen's name pill and stop button, which step aside while the mouse rests.
#[derive(Component)]
struct WatchedPill;

/// The tile chrome's view. Needs the render plugins.
#[derive(Debug, Default, Clone, Copy)]
pub struct StageChromeViewPlugin;

impl Plugin for StageChromeViewPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<StageSlots>()
            .init_resource::<ShownFocus>()
            .init_resource::<Speaking>()
            .init_resource::<PlacedChat>()
            .init_resource::<CallMembers>()
            .init_resource::<RemoteMedia>()
            .init_resource::<WatchCalm>()
            .add_plugins(TileMenuPlugin)
            .add_systems(Startup, (ensure_scene_camera, spawn_view).chain())
            .add_systems(
                Update,
                (
                    rebuild_chrome,
                    light_speakers.after(rebuild_chrome),
                    rest_the_pill.after(rebuild_chrome),
                    show_menu,
                    close_menu_out_of_a_call,
                    show_in_a_call,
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
        layout::STAGE,
        8,
        PanelLook::Glass,
    );
    commands.entity(quad).insert((
        ChromeQuad,
        FitChat(ChatPanel::Stage),
        FitInFront(BEFORE_VIDEO),
        Visibility::Hidden,
    ));
    commands
        .spawn((
            Node {
                width: percent(100),
                height: percent(100),
                ..default()
            },
            ChromeRoot,
            UiTargetCamera(ui_camera),
        ))
        .observe(close_menu_on_click);
    spawn_zoom_bar(&mut commands, ui_camera);
    let pills = spawn_fold_pill(&mut commands, ui_camera);
    spawn_window_pills(&mut commands, pills);
    spawn_card_column(&mut commands, ui_camera);
    // The menu has a root of its own, drawn over the tiles, that lets clicks through to them.
    commands.spawn((
        Node {
            position_type: PositionType::Absolute,
            width: percent(100),
            height: percent(100),
            ..default()
        },
        Pickable::IGNORE,
        MenuRoot,
        UiTargetCamera(ui_camera),
    ));
}

/// The node the open tile menu is rebuilt into.
#[derive(Component)]
struct MenuRoot;

/// A click on a tile or between them, not on the menu, closes the menu.
fn close_menu_on_click(_: On<PointerClick>, mut menu: ResMut<TileMenu>) {
    if menu.open.is_some() {
        menu.open = None;
    }
}

/// A right-click on someone else's tile opens their menu where the pointer is.
fn open_menu_on_right_click(
    user: String,
) -> impl FnMut(On<PointerClick>, Res<CallMembers>, ResMut<TileMenu>) {
    move |mut click, members, mut menu| {
        if click.button != PointerButton::Secondary {
            return;
        }
        click.propagate(false);
        let own = members.own.as_ref().is_some_and(|own| own.user_id == user);
        menu.open = (!own).then(|| OpenMenu {
            user: user.clone(),
            at: click.pointer.position,
        });
    }
}

/// A left click on a tile focuses it, or lets go when it is already focused. With the menu
/// open the click only closes the menu, as a click anywhere else does.
fn focus_on_click(
    slot: StageSlot,
) -> impl FnMut(On<PointerClick>, Res<TileMenu>, ResMut<StageFocus>) {
    move |click, menu, mut focus| {
        if click.button != PointerButton::Primary || menu.open.is_some() {
            return;
        }
        let toggled = focus.toggled(&slot);
        tracing::debug!(focused = toggled.0.is_some(), "stage focus changed");
        *focus = toggled;
    }
}

/// A tile's clicks: the menu, the focus, and over the watched screen the wheel's zoom.
fn observe_tile(edge: &mut EntityCommands, chrome: &TileChrome) {
    edge.observe(open_menu_on_right_click(chrome.user.clone()))
        .observe(focus_on_click(chrome.slot.clone()));
    if chrome.watched {
        edge.observe(zoom_on_wheel(chrome.rect));
    }
}

#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
fn spawn_tile(root: &mut ChildSpawnerCommands, chrome: &TileChrome) {
    let size = chrome.rect.size();
    let radius = if chrome.chip {
        size.y / 2.0
    } else if chrome.avatar {
        AVATAR_CARD_RADIUS
    } else {
        VIDEO_RADIUS
    };
    let mut edge = root.spawn((
        TileEdge(chrome.user.clone()),
        Node {
            position_type: PositionType::Absolute,
            left: px(chrome.rect.min.x),
            top: px(chrome.rect.min.y),
            width: px(size.x),
            height: px(size.y),
            border: px(1).all(),
            border_radius: BorderRadius::all(px(radius)),
            ..default()
        },
        BorderColor::all(LINE_2),
    ));
    observe_tile(&mut edge, chrome);
    edge.with_children(|tile| {
        spawn_glow(tile, &chrome.user, radius);
        let mut pill = tile.spawn(if chrome.chip {
            // Beside the chip's picture, across the rest of it, with no pill of its own.
            (
                Node {
                    position_type: PositionType::Absolute,
                    left: px(size.y),
                    right: px(size.y / 4.0),
                    top: px(0),
                    bottom: px(0),
                    column_gap: px(7),
                    align_items: AlignItems::Center,
                    overflow: Overflow::clip(),
                    ..default()
                },
                BackgroundColor(Color::NONE),
            )
        } else {
            (
                Node {
                    position_type: PositionType::Absolute,
                    left: px(PILL_INSET),
                    bottom: px(PILL_INSET),
                    height: px(PILL_HEIGHT),
                    max_width: px(2.0f32.mul_add(-PILL_INSET, size.x).max(0.0)),
                    padding: UiRect::horizontal(px(10)),
                    column_gap: px(7),
                    align_items: AlignItems::Center,
                    border_radius: BorderRadius::all(px(PILL_HEIGHT / 2.0)),
                    overflow: Overflow::clip(),
                    ..default()
                },
                BackgroundColor(Color::srgba(0.02, 0.03, 0.06, 0.55)),
            )
        });
        if chrome.watched {
            pill.insert(WatchedPill);
        }
        pill.with_children(|pill| {
            pill.spawn((
                PillDot(chrome.user.clone()),
                Node {
                    width: px(PILL_DOT),
                    height: px(PILL_DOT),
                    flex_shrink: 0.0,
                    border_radius: BorderRadius::all(percent(50)),
                    ..default()
                },
                BackgroundColor(TEXT_3),
            ));
            pill.spawn((
                Text::new(chrome.label.clone()),
                text_font(PILL_FONT, FontWeight::SEMIBOLD),
                TextColor(Color::WHITE),
                TextLayout::no_wrap(),
            ));
            if let Some(label) = watch_button(chrome).filter(|_| chrome.chip) {
                spawn_watch_button(pill, &chrome.user, label, ButtonPlace::InPill);
            }
        });
        if let Some(label) = watch_button(chrome).filter(|_| !chrome.chip) {
            if chrome.watched {
                // Top left, clear of the faces floating at the top right, and out of the
                // picture's way with the name while the mouse rests.
                spawn_watch_button(tile, &chrome.user, label, ButtonPlace::TopLeft)
                    .insert(WatchedPill);
            } else {
                spawn_watch_button(tile, &chrome.user, label, ButtonPlace::TopRight);
            }
        }
    });
}

/// The label of the button that watches a tile's screen or stops watching it, if it has one.
/// The watched screen holds the stage, so it always offers the way back to the call.
#[must_use]
pub const fn watch_button(chrome: &TileChrome) -> Option<&'static str> {
    if chrome.watched {
        Some("Stop watching")
    } else if chrome.offer_watch {
        Some("Watch screen")
    } else {
        None
    }
}

/// The rings round a tile with corners of `radius`, lit while `user` speaks.
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
fn spawn_glow(tile: &mut ChildSpawnerCommands, user: &str, radius: f32) {
    let mut inner = 0.0;
    for (outset, alpha) in GLOW_RINGS {
        tile.spawn((
            GlowRing(user.to_owned()),
            Node {
                position_type: PositionType::Absolute,
                left: px(-outset),
                right: px(-outset),
                top: px(-outset),
                bottom: px(-outset),
                border: px(outset - inner).all(),
                border_radius: BorderRadius::all(px(radius + outset)),
                ..default()
            },
            BorderColor::all(ACCENT.with_alpha(alpha)),
            Visibility::Hidden,
        ));
        inner = outset;
    }
}

/// Where a [`watch_button`] sits on its tile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ButtonPlace {
    /// In line with a chip's name.
    InPill,
    /// [`PILL_INSET`] in from the tile's top left corner.
    TopLeft,
    /// [`PILL_INSET`] in from the tile's top right corner.
    TopRight,
}

/// The [`watch_button`] on a sharer's tile, showing `label` at `place`. Its click toggles
/// watching, and stops there rather than also focusing the tile.
fn spawn_watch_button<'a>(
    parent: &'a mut ChildSpawnerCommands,
    user: &str,
    label: &'static str,
    place: ButtonPlace,
) -> EntityCommands<'a> {
    let mut node = Node {
        height: px(PILL_HEIGHT),
        padding: UiRect::horizontal(px(12)),
        column_gap: px(6),
        flex_shrink: 0.0,
        align_items: AlignItems::Center,
        border_radius: BorderRadius::all(px(PILL_HEIGHT / 2.0)),
        ..default()
    };
    if place != ButtonPlace::InPill {
        node.position_type = PositionType::Absolute;
        node.top = px(PILL_INSET);
    }
    match place {
        ButtonPlace::InPill => {}
        ButtonPlace::TopLeft => node.left = px(PILL_INSET),
        ButtonPlace::TopRight => node.right = px(PILL_INSET),
    }
    let user = user.to_owned();
    let mut button = parent.spawn((
        node,
        BackgroundColor(ACCENT),
        children![(
            Text::new(label),
            text_font(PILL_FONT, FontWeight::SEMIBOLD),
            TextColor(Color::WHITE),
            TextLayout::no_wrap(),
            Pickable::IGNORE,
        )],
    ));
    button.observe(
        move |mut click: On<PointerClick>,
              remote: Res<RemoteMedia>,
              mut requests: MessageWriter<CallControlRequest>| {
            click.propagate(false);
            if click.button == PointerButton::Primary {
                requests.write(chip_request(&remote, &user, ChipAction::ToggleWatch));
            }
        },
    );
    button
}

/// The column that holds a watch party's message cards.
type CardColumns<'w, 's> = Query<'w, 's, &'static mut Node, With<CardColumn>>;

/// Rebuilds the chrome when the cells, the pictures' shapes, the names or who shares change.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn rebuild_chrome(
    mut commands: Commands,
    (slots, focus): (Res<StageSlots>, Res<ShownFocus>),
    (members, rooms): (Res<CallMembers>, Res<RoomsState>),
    (tiles, remote): (Query<&VideoTile>, Res<RemoteMedia>),
    placed: Res<PlacedChat>,
    (root, mut columns): (Single<Entity, With<ChromeRoot>>, CardColumns),
    mut shown: Local<Vec<TileChrome>>,
) {
    let own = members.own.as_ref().map(|own| own.user_id.clone());
    let videos: Vec<ShownVideo> = tiles
        .iter()
        .filter_map(|tile| {
            let user = tile
                .participant
                .as_ref()
                .map(|who| who.user_id.clone())
                .or_else(|| own.clone())?;
            let aspect = tile.aspect();
            Some(ShownVideo {
                track_id: tile.track_id.clone(),
                user,
                kind: tile.kind,
                aspect,
            })
        })
        .collect();
    let mut wanted = tile_chrome(
        &placed.0.stage,
        &slots,
        &focus,
        &videos,
        &call_names(&rooms),
    );
    offer_watch(&mut wanted, &remote);
    if *shown == wanted {
        return;
    }
    tracing::debug!(tiles = wanted.len(), "tile chrome rebuilt");
    // The watch party's message cards follow the watched picture's corner.
    if let Some(watched) = wanted.iter().find(|chrome| chrome.watched) {
        let (left, bottom) = column_place(watched.rect, placed.0.stage.pixels.as_vec2().y);
        for mut column in &mut columns {
            column.left = px(left);
            column.bottom = px(bottom);
        }
    }
    commands.entity(*root).despawn_children();
    commands.entity(*root).with_children(|root| {
        for chrome in &wanted {
            spawn_tile(root, chrome);
        }
    });
    *shown = wanted;
}

/// A tile's edge: its width and colour, and whether the glow shows outside it, for whether its
/// person is speaking and the look chosen in settings.
#[must_use]
pub const fn edge_look(speaking: bool, look: SpeakingLook) -> (f32, Color, bool) {
    if speaking && look.lights_edge() {
        (SPEAKING_EDGE, ACCENT, look.glows())
    } else {
        (1.0, LINE_2, false)
    }
}

/// Lights the edge and the pill dot of whoever is speaking, in the look chosen in settings.
/// Runs on a speaker change, a change of look, and on chrome just rebuilt, which starts unlit.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn light_speakers(
    speaking: Res<Speaking>,
    look: Option<Res<CallLook>>,
    added: Query<(), Added<TileEdge>>,
    mut edges: Query<(&TileEdge, &mut Node, &mut BorderColor)>,
    mut rings: Query<(&GlowRing, &mut Visibility)>,
    mut dots: Query<(&PillDot, &mut BackgroundColor)>,
) {
    let look_changed = look.as_ref().is_some_and(Res::is_changed);
    if !speaking.is_changed() && !look_changed && added.is_empty() {
        return;
    }
    let look = look.map_or_else(SpeakingLook::default, |look| look.speaking);
    for (TileEdge(user), mut node, mut border) in &mut edges {
        let (width, colour, _) = edge_look(speaking.user_is_speaking(user), look);
        if node.border != px(width).all() {
            node.border = px(width).all();
        }
        border.set_if_neq(BorderColor::all(colour));
    }
    for (GlowRing(user), mut visibility) in &mut rings {
        visibility.set_if_neq(if edge_look(speaking.user_is_speaking(user), look).2 {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        });
    }
    for (PillDot(user), mut dot) in &mut dots {
        let colour = if speaking.user_is_speaking(user) {
            LIVE
        } else {
            TEXT_3
        };
        dot.set_if_neq(BackgroundColor(colour));
    }
}

/// The menu closes with the call.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn close_menu_out_of_a_call(
    call: Res<CallStatus>,
    controls: Res<ControlsStatus>,
    mut menu: ResMut<TileMenu>,
) {
    if menu.open.is_some() && view_model(&call, &controls).is_none() {
        menu.open = None;
    }
}

/// Rebuilds the open menu when it opens, closes or what it shows changes.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_menu(
    mut commands: Commands,
    menu: Res<TileMenu>,
    remote: Res<RemoteMedia>,
    muted: Res<MutedForMe>,
    rooms: Res<RoomsState>,
    placed: Res<PlacedChat>,
    root: Single<Entity, With<MenuRoot>>,
) {
    if !menu.is_changed() && !remote.is_changed() && !muted.is_changed() {
        return;
    }
    commands.entity(*root).despawn_children();
    let Some(open) = &menu.open else {
        return;
    };
    let model = menu_model(&remote, &muted, &open.user);
    let name = display_name(&open.user, &call_names(&rooms));
    let rows = [
        true,
        true,
        true,
        model.share_volume.is_some(),
        model.watch.is_some(),
    ]
    .into_iter()
    .filter(|shown| *shown)
    .map(|_| MENU_ROW)
    .sum::<f32>();
    let size = Vec2::new(MENU_WIDTH, MENU_PADDING.mul_add(2.0, rows));
    let at = clamp_menu(open.at, size, placed.0.stage.pixels.as_vec2());
    let user = open.user.clone();
    commands.entity(*root).with_children(|root| {
        root.spawn((
            Node {
                position_type: PositionType::Absolute,
                left: px(at.x),
                top: px(at.y),
                width: px(size.x),
                flex_direction: FlexDirection::Column,
                padding: UiRect::all(px(MENU_PADDING)),
                border: px(1).all(),
                border_radius: BorderRadius::all(px(MENU_RADIUS)),
                ..default()
            },
            BackgroundColor(Color::srgba(0.05, 0.06, 0.10, 0.96)),
            BorderColor::all(LINE_2),
            BoxShadow::new(
                Color::srgba(0.0, 0.0, 0.0, 0.5),
                px(0),
                px(8),
                px(0),
                px(24),
            ),
        ))
        .observe(|mut click: On<PointerClick>| click.propagate(false))
        .with_children(|card| {
            card.spawn((
                Node {
                    height: px(MENU_ROW),
                    align_items: AlignItems::Center,
                    padding: UiRect::horizontal(px(8)),
                    ..default()
                },
                children![(
                    Text::new(name),
                    text_font(MENU_FONT - 1.5, FontWeight::SEMIBOLD),
                    TextColor(TEXT_3),
                    TextLayout::no_wrap(),
                )],
            ));
            menu_row(card, "Mute for me", |row| {
                row.spawn(toggle(model.muted));
            })
            .observe(mute_clicked(user.clone()));
            menu_row(card, "Volume", |row| {
                volume_bar(row, model.volume, &user, VolumeOf::Voice);
            });
            if let Some(share) = model.share_volume {
                menu_row(card, "Screen audio", |row| {
                    volume_bar(row, share, &user, VolumeOf::Screen);
                });
            }
            if let Some(watch) = model.watch {
                menu_row(card, watch, |_| {}).observe(watch_clicked(user.clone()));
            }
        });
    });
}

/// One line of the menu: its label, then whatever `rest` adds on the right.
fn menu_row<'a>(
    card: &'a mut ChildSpawnerCommands,
    label: &str,
    rest: impl FnOnce(&mut ChildSpawnerCommands),
) -> EntityCommands<'a> {
    let mut row = card.spawn((
        Node {
            height: px(MENU_ROW),
            align_items: AlignItems::Center,
            column_gap: px(10),
            padding: UiRect::horizontal(px(8)),
            border_radius: BorderRadius::all(px(6)),
            ..default()
        },
        BackgroundColor(Color::NONE),
    ));
    row.with_children(|row| {
        row.spawn((
            Text::new(label),
            text_font(MENU_FONT, FontWeight::NORMAL),
            TextColor(TEXT),
            TextLayout::no_wrap(),
            Node {
                flex_grow: 1.0,
                ..default()
            },
        ));
        rest(row);
    });
    row
}

/// The on/off switch at the end of "Mute for me".
fn toggle(on: bool) -> impl Bundle {
    (
        Node {
            width: px(34),
            height: px(20),
            padding: UiRect::all(px(3)),
            justify_content: if on {
                JustifyContent::FlexEnd
            } else {
                JustifyContent::FlexStart
            },
            border_radius: BorderRadius::all(px(10)),
            ..default()
        },
        BackgroundColor(if on { ACCENT } else { LINE_2 }),
        children![(
            Node {
                width: px(14),
                height: px(14),
                border_radius: BorderRadius::all(percent(50)),
                ..default()
            },
            BackgroundColor(Color::WHITE),
        )],
    )
}

/// Which volume a bar sets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VolumeOf {
    Voice,
    Screen,
}

/// A bar of [`VOLUME_STEPS`] steps, lit up to `percent`, then the percentage. A click on a step
/// sets the volume to it.
fn volume_bar(row: &mut ChildSpawnerCommands, percent: u16, user: &str, of: VolumeOf) {
    let lit = lit_steps(percent);
    row.spawn(Node {
        column_gap: px(2),
        align_items: AlignItems::Center,
        ..default()
    })
    .with_children(|bar| {
        for step in 0..VOLUME_STEPS {
            let user = user.to_owned();
            bar.spawn((
                Node {
                    width: px(11),
                    height: px(18),
                    padding: UiRect::vertical(px(5)),
                    ..default()
                },
                children![(
                    Node {
                        width: percent_of_parent(),
                        height: percent_of_parent(),
                        border_radius: BorderRadius::all(px(2)),
                        ..default()
                    },
                    BackgroundColor(if step < lit { ACCENT } else { LINE_2 }),
                )],
            ))
            .observe(
                move |_: On<PointerClick>, mut requests: MessageWriter<CallControlRequest>| {
                    let percent = step_percent(step);
                    requests.write(match of {
                        VolumeOf::Voice => CallControlRequest::SetVolume {
                            user_id: user.clone(),
                            percent,
                        },
                        VolumeOf::Screen => CallControlRequest::SetShareVolume {
                            user_id: user.clone(),
                            percent,
                        },
                    });
                },
            );
        }
    });
    row.spawn((
        Text::new(format!("{percent}%")),
        text_font(MENU_FONT - 1.5, FontWeight::NORMAL),
        TextColor(TEXT_3),
        Node {
            width: px(40),
            ..default()
        },
    ));
}

const fn percent_of_parent() -> Val {
    Val::Percent(100.0)
}

fn mute_clicked(
    user: String,
) -> impl FnMut(On<PointerClick>, Res<RemoteMedia>, ResMut<MutedForMe>, MessageWriter<CallControlRequest>)
{
    move |_, remote, mut muted, mut requests| {
        requests.write(toggle_mute(&remote, &mut muted, &user));
    }
}

fn watch_clicked(
    user: String,
) -> impl FnMut(On<PointerClick>, Res<RemoteMedia>, MessageWriter<CallControlRequest>) {
    move |_, remote, mut requests| {
        requests.write(chip_request(&remote, &user, ChipAction::ToggleWatch));
    }
}

/// Hides the watched screen's pill while the mouse rests, and shows it again on input.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn rest_the_pill(
    calm: Res<WatchCalm>,
    added: Query<(), Added<WatchedPill>>,
    mut pills: Query<&mut Visibility, With<WatchedPill>>,
) {
    if !calm.is_changed() && added.is_empty() {
        return;
    }
    let wanted = if calm.0 {
        Visibility::Hidden
    } else {
        Visibility::Inherited
    };
    for mut visibility in &mut pills {
        visibility.set_if_neq(wanted);
    }
}

/// Shows the quad only in a call. [`FitChat`] keeps it on the stage.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_in_a_call(
    call: Res<CallStatus>,
    controls: Res<ControlsStatus>,
    slots: Res<StageSlots>,
    mut quads: Query<&mut Visibility, (With<ChromeQuad>, With<PanelQuad>)>,
) {
    let shown = if view_model(&call, &controls).is_some() && !slots.0.is_empty() {
        Visibility::Inherited
    } else {
        Visibility::Hidden
    };
    for mut visibility in &mut quads {
        visibility.set_if_neq(shown);
    }
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, reason = "tests index lists they just built")]
mod tests {
    use elementium_client::{CallMember, Membership, RoomKind, RoomSummary, UnreadCounts};

    use super::*;

    #[test]
    fn the_speaking_edge_follows_the_look_chosen_in_settings() {
        assert_eq!(edge_look(true, SpeakingLook::Glow), (SPEAKING_EDGE, ACCENT, true));
        assert_eq!(edge_look(true, SpeakingLook::Edge), (SPEAKING_EDGE, ACCENT, false));
        assert_eq!(edge_look(true, SpeakingLook::Off), (1.0, LINE_2, false));
        assert_eq!(edge_look(false, SpeakingLook::Glow), (1.0, LINE_2, false));
    }

    fn video(id: &str, user: &str, kind: TrackKind, aspect: f32) -> ShownVideo {
        ShownVideo {
            track_id: TrackId(id.to_owned()),
            user: user.to_owned(),
            kind,
            aspect,
        }
    }

    #[test]
    fn a_pill_names_the_person_or_falls_back_to_their_handle() {
        let names = HashMap::from([("@ada:x".to_owned(), "Ada".to_owned())]);
        assert_eq!(display_name("@ada:x", &names), "Ada");
        assert_eq!(display_name("@grace:x", &names), "grace");
    }

    #[test]
    fn every_cell_gets_chrome_and_a_screen_says_so() {
        let slots = StageSlots(vec![
            StageSlot::Video(TrackId("cam".to_owned())),
            StageSlot::Video(TrackId("screen".to_owned())),
            StageSlot::Avatar("@b:x".to_owned()),
        ]);
        let videos = [
            video("cam", "@a:x", TrackKind::Camera, 16.0 / 9.0),
            video("screen", "@a:x", TrackKind::Screen, 4.0 / 3.0),
        ];
        let chrome = tile_chrome(
            &layout::STAGE,
            &slots,
            &ShownFocus::default(),
            &videos,
            &HashMap::new(),
        );
        let labels: Vec<&str> = chrome.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(labels, ["a", "a \u{b7} screen", "b"]);
        assert_eq!(
            chrome.iter().map(|c| c.avatar).collect::<Vec<_>>(),
            [false, false, true]
        );
        let screen = chrome[1].rect.size();
        assert!((screen.x / screen.y - 4.0 / 3.0).abs() < 1e-2, "{screen:?}");
        for (i, a) in chrome.iter().enumerate() {
            for b in &chrome[i + 1..] {
                let shared = a.rect.intersect(b.rect);
                assert!(shared.is_empty() || shared.size().min_element() < 1e-3);
            }
        }
    }

    #[test]
    fn a_watched_screen_comes_first_so_the_faces_over_it_are_on_top() {
        let slots = StageSlots(vec![
            StageSlot::Video(TrackId("cam".to_owned())),
            StageSlot::Video(TrackId("screen".to_owned())),
            StageSlot::Avatar("@b:x".to_owned()),
        ]);
        let videos = [
            video("cam", "@a:x", TrackKind::Camera, 16.0 / 9.0),
            video("screen", "@c:x", TrackKind::Screen, 16.0 / 9.0),
        ];
        let view = ShownFocus {
            focus: StageFocus(Some(StageSlot::Video(TrackId("screen".to_owned())))),
            watch: true,
        };
        let chrome = tile_chrome(&layout::STAGE, &slots, &view, &videos, &HashMap::new());
        let labels: Vec<&str> = chrome.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(labels, ["c \u{b7} screen", "a", "b"]);
        assert_eq!(
            chrome.iter().map(|c| c.watched).collect::<Vec<_>>(),
            [true, false, false],
            "only the screen's pill steps aside"
        );
        let stage = layout::STAGE.pixels.as_vec2();
        for face in &chrome[1..] {
            assert!(!face.chip, "faces are tiles, not chips");
            let centre = face.rect.center();
            assert!(
                centre.x > stage.x * 0.8 && centre.y < stage.y / 2.0,
                "{face:?}"
            );
            assert!(face.rect.width() < stage.x / 5.0);
        }
    }

    #[test]
    fn a_sharer_s_tile_offers_their_screen_until_it_is_watched() {
        use crate::call::remote::RemotePlayback;

        let slots = StageSlots(vec![
            StageSlot::Video(TrackId("cam".to_owned())),
            StageSlot::Avatar("@b:x".to_owned()),
            StageSlot::Avatar("@c:x".to_owned()),
        ]);
        let videos = [video("cam", "@a:x", TrackKind::Camera, 16.0 / 9.0)];
        let mut playback = RemotePlayback::default();
        let sharing = vec!["@a:x".to_owned(), "@b:x".to_owned()];
        let mut chrome = tile_chrome(
            &layout::STAGE,
            &slots,
            &ShownFocus::default(),
            &videos,
            &HashMap::new(),
        );
        offer_watch(&mut chrome, &RemoteMedia::new(sharing.clone(), &playback));
        assert_eq!(
            chrome.iter().map(|c| c.offer_watch).collect::<Vec<_>>(),
            [true, true, false],
            "a camera or an avatar of someone sharing offers it; nobody else's does"
        );

        playback.set_watching("@a:x", true);
        offer_watch(&mut chrome, &RemoteMedia::new(sharing, &playback));
        assert_eq!(
            chrome.iter().map(|c| c.offer_watch).collect::<Vec<_>>(),
            [false, true, false],
            "a watched screen is on the stage already"
        );
    }

    #[test]
    fn the_watched_screen_offers_a_way_back_and_a_sharer_offers_their_screen() {
        let tile = |watched, offer_watch| TileChrome {
            slot: StageSlot::Avatar("@a:x".to_owned()),
            user: "@a:x".to_owned(),
            label: "A".to_owned(),
            rect: Rect::default(),
            avatar: false,
            chip: false,
            watched,
            offer_watch,
        };
        assert_eq!(watch_button(&tile(true, false)), Some("Stop watching"));
        assert_eq!(watch_button(&tile(false, true)), Some("Watch screen"));
        assert_eq!(watch_button(&tile(false, false)), None);
    }

    #[test]
    fn a_video_with_no_tile_yet_gets_no_chrome() {
        let slots = StageSlots(vec![StageSlot::Video(TrackId("cam".to_owned()))]);
        assert!(
            tile_chrome(
                &layout::STAGE,
                &slots,
                &ShownFocus::default(),
                &[],
                &HashMap::new()
            )
            .is_empty()
        );
    }

    #[test]
    fn names_come_from_the_rooms_calls() {
        let rooms = RoomsState {
            rooms: vec![RoomSummary {
                avatar: None,
                call: vec![
                    CallMember {
                        user_id: "@ada:x".to_owned(),
                        display_name: Some("Ada".to_owned()),
                        avatar: None,
                    },
                    CallMember {
                        user_id: "@anon:x".to_owned(),
                        display_name: None,
                        avatar: None,
                    },
                ],
                room_id: "!r:x".to_owned(),
                display_name: "Room".to_owned(),
                encrypted: false,
                unread: UnreadCounts::default(),
                membership: Membership::Joined,
                kind: RoomKind::Room,
            }],
            ..RoomsState::default()
        };
        let names = call_names(&rooms);
        assert_eq!(names.get("@ada:x").map(String::as_str), Some("Ada"));
        assert!(!names.contains_key("@anon:x"));
    }
}
