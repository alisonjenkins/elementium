//! The call stage: each [`VideoTile`] gets a quad in the 3D scene, laid out in a grid over
//! [`layout::STAGE`].
//!
//! The quad is part of the tile's entity, so it goes when the tile does. The local camera
//! preview is mirrored, as a mirror would show it; the local screen share is not, so its text
//! reads the right way round.
//!
//! A person with no camera in the call still gets a cell: [`StageSlots`] lists the video tiles
//! first, then one avatar per such person, and the UI draws the avatars in their cells.

use bevy::prelude::*;
use elementium_platform::call_media::{ParticipantId, TrackId, TrackKind};

use super::focused::{Focused, focused};
use super::members::{CallMembers, Speaking};
use super::picture::{PictureLayout, TileMaterial, TilePicture, WHOLE_PICTURE, view_of};
use super::pop_out::{PoppedShares, stage_screens};
use super::tiles::{TileRoster, TileTrack, VideoTile};
use super::zoom::{ShareZoom, ZoomedShare};
use crate::ui::fit::PlacedChat;
use crate::ui::layout;

/// Space left between two tiles, in world units.
pub(super) const GAP: f32 = 0.02;
/// How far in front of a watched screen the faces floating over it sit, in world units:
/// enough to win the depth test, and behind the avatar cards and the chrome.
pub const FLOATING_FACE: f32 = 0.0002;

/// The shape the grid is chosen for: a camera's usual 16:9.
pub(super) const TILE_SHAPE: f32 = 16.0 / 9.0;
/// How much larger another grid must show the tiles to beat the squarest one.
const CLEARLY_LARGER: f32 = 1.15;

/// The grid for `count` tiles over `area`: each cell's rectangle, centred on the origin with y
/// up, row by row from the top left.
///
/// The grid is as square as the count allows, unless another number of columns shows a 16:9
/// tile clearly larger, so a very tall stage stacks the tiles and a very wide one lines them
/// up. A short last row is centred.
#[must_use]
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
pub fn cells(count: usize, area: Vec2) -> Vec<Rect> {
    let count = u16::try_from(count).unwrap_or(u16::MAX);
    if count == 0 {
        return Vec::new();
    }
    let cell_for = |columns: u16| {
        let rows = count.div_ceil(columns);
        Vec2::new(area.x / f32::from(columns), area.y / f32::from(rows))
    };
    let tile_width = |columns: u16| {
        let cell = cell_for(columns);
        cell.x.min(cell.y * TILE_SHAPE)
    };
    // A squarer grid wins unless another shows the tiles clearly larger: a single column of
    // three is barely larger than two over one, and looks thin.
    let squarest = (1..=count)
        .find(|columns| columns.saturating_mul(*columns) >= count)
        .unwrap_or(count);
    let columns = (1..=count).fold(squarest, |best, columns| {
        if tile_width(columns) > tile_width(best) * CLEARLY_LARGER {
            columns
        } else {
            best
        }
    });
    // Each cell hugs a 16:9 tile, and the grid is centred, so rows and columns do not drift
    // apart with empty space between them.
    let rows = count.div_ceil(columns);
    let tile = tile_width(columns);
    // One tile keeps the whole area, whatever its picture's shape.
    let size = if count == 1 {
        area
    } else {
        cell_for(columns).min(Vec2::new(tile, tile / TILE_SHAPE) + GAP)
    };
    let grid = size * Vec2::new(f32::from(columns), f32::from(rows));
    let last_row = (count - 1) / columns;
    let in_last_row = count - last_row * columns;
    (0..count)
        .map(|index| {
            let (row, column) = (index / columns, index % columns);
            // A short last row is moved right by half of each cell it lacks.
            let shift = if row == last_row {
                f32::from(columns - in_last_row) * size.x / 2.0
            } else {
                0.0
            };
            let centre = Vec2::new(
                (f32::from(column) + 0.5).mul_add(size.x, shift - grid.x / 2.0),
                (f32::from(row) + 0.5).mul_add(-size.y, grid.y / 2.0),
            );
            Rect::from_center_size(centre, size)
        })
        .collect()
}

/// The tile the user clicked to see large, if any.
#[derive(Resource, Debug, Default, Clone, PartialEq, Eq)]
pub struct StageFocus(pub Option<StageSlot>);

impl StageFocus {
    /// The focus after a click on `slot`: that tile, or none when it was already the one.
    #[must_use]
    pub fn toggled(&self, slot: &StageSlot) -> Self {
        if self.0.as_ref() == Some(slot) {
            Self(None)
        } else {
            Self(Some(slot.clone()))
        }
    }
}

/// How the stage is laid out: the tile shown large, if any, and whether it is a screen being
/// watched. See [`shown_focus`].
#[derive(Resource, Debug, Default, Clone, PartialEq, Eq)]
pub struct ShownFocus {
    /// The tile the user clicked, the screen they are watching, or in a call with many videos
    /// the one who is speaking.
    pub focus: StageFocus,
    /// The focus is a screen someone shares, so it fills the stage with the faces floating
    /// over its corner: a watch party.
    pub watch: bool,
}

impl From<StageFocus> for ShownFocus {
    fn from(focus: StageFocus) -> Self {
        Self {
            focus,
            watch: false,
        }
    }
}

/// More videos than this, and the stage follows whoever speaks: their video large, the rest in
/// the filmstrip, until someone else speaks.
pub const SPEAKER_VIEW_FROM: usize = 9;

/// The video to show large for whoever is speaking: `last` while its person still speaks or
/// no one does, else the camera (or, without one, the screen) of someone speaking.
#[must_use]
pub fn speaker_slot(
    tracks: &[TileTrack],
    own_user: Option<&str>,
    speaking: &Speaking,
    last: Option<&StageSlot>,
) -> Option<StageSlot> {
    let user_of = |track: &TileTrack| track_user(track, own_user).map(str::to_owned);
    let last_track = last.and_then(|slot| match slot {
        StageSlot::Video(id) => tracks.iter().find(|track| &track.track_id == id),
        StageSlot::Avatar(_) => None,
    });
    let still_speaking = last_track
        .is_some_and(|track| user_of(track).is_some_and(|user| speaking.user_is_speaking(&user)));
    if still_speaking || (last_track.is_some() && speaking.participants().is_empty()) {
        return last.cloned();
    }
    let speakers_video = |kind: TrackKind| {
        tracks.iter().find(|track| {
            track.kind == kind
                && user_of(track).is_some_and(|user| speaking.user_is_speaking(&user))
        })
    };
    speakers_video(TrackKind::Camera)
        .or_else(|| speakers_video(TrackKind::Screen))
        .or(last_track)
        .map(|track| StageSlot::Video(track.track_id.clone()))
}

/// Whose a tile is: its participant's, or this user's for the local preview.
fn track_user<'a>(track: &'a TileTrack, own_user: Option<&'a str>) -> Option<&'a str> {
    track
        .participant
        .as_ref()
        .map(|who| who.user_id.as_str())
        .or(own_user)
}

/// The screens other people share that are on the stage, which this user chose to watch, in
/// the roster's order. This user's own share is a preview, not something to watch.
#[must_use]
pub fn watched_screens(tracks: &[TileTrack]) -> Vec<StageSlot> {
    tracks
        .iter()
        .filter(|track| track.kind == TrackKind::Screen && track.participant.is_some())
        .map(|track| StageSlot::Video(track.track_id.clone()))
        .collect()
}

/// How to lay the stage out.
///
/// The user's own pick when they made one, watched as a party when it is one of `screens`;
/// else the first screen being watched; else, past [`SPEAKER_VIEW_FROM`] videos, the
/// speaker's video, or the first video until anyone speaks.
#[must_use]
pub fn shown_focus(
    pin: &StageFocus,
    slots: &StageSlots,
    speaker: Option<&StageSlot>,
    screens: &[StageSlot],
) -> ShownFocus {
    if let Some(pinned) = &pin.0 {
        return ShownFocus {
            focus: pin.clone(),
            watch: screens.contains(pinned),
        };
    }
    if let Some(screen) = screens.iter().find(|screen| slots.0.contains(screen)) {
        return ShownFocus {
            focus: StageFocus(Some(screen.clone())),
            watch: true,
        };
    }
    let mut videos = slots
        .0
        .iter()
        .filter(|slot| matches!(slot, StageSlot::Video(_)));
    let first = videos.next();
    if videos.count() < SPEAKER_VIEW_FROM {
        return ShownFocus::default();
    }
    StageFocus(speaker.or(first).cloned()).into()
}

/// Each tile's cell in `area`: the grid of [`cells`], or while a tile is focused that tile as
/// large as the area lets it be with the others in a filmstrip beside or under it, in their
/// order. See [`focused`].
#[must_use]
#[allow(
    clippy::arithmetic_side_effects,
    reason = "a filmstrip holds one tile fewer than the stage"
)]
fn tile_cells(slots: &[StageSlot], focus: &StageFocus, area: Vec2) -> Vec<Rect> {
    let count = slots.len();
    let focused_at = focus
        .0
        .as_ref()
        .and_then(|focused| slots.iter().position(|slot| slot == focused));
    let Some(focused_at) = focused_at.filter(|_| count > 1) else {
        return cells(count, area);
    };
    let Focused { main, strip, .. } = focused(count - 1, area);
    let mut strip = strip.into_iter();
    (0..count)
        .map(|index| {
            if index == focused_at {
                main
            } else {
                strip.next().unwrap_or(main)
            }
        })
        .collect()
}

/// How a stage cell is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CellKind {
    /// A tile at a video's shape: a picture, or an avatar card standing in for one.
    Tile,
    /// A small pill for a person with no camera, in a strip under the tiles of a bigger call.
    Chip,
}

/// More people than this in a call with a video, and those with no camera become chips.
pub const CHIPS_FROM: usize = 4;
/// More people than this with no camera and no video at all, and they become chips too.
pub const AVATAR_TILES_MAX: usize = 12;
/// A chip's height as a share of the stage's.
const CHIP_HEIGHT_SHARE: f32 = 0.07;
/// A chip's width over its height.
const CHIP_SHAPE: f32 = 3.6;
/// The most of the stage's height the chips take under videos.
const CHIP_STRIP_MAX_SHARE: f32 = 0.4;

/// Whether a call with `videos` video tiles and `avatars` people with no camera shows those
/// people as chips: once the tiles would crowd the stage, a camera-off person is not worth a
/// tile's room.
#[must_use]
pub const fn chips_shown(videos: usize, avatars: usize) -> bool {
    avatars > 0
        && ((videos > 0 && videos.saturating_add(avatars) > CHIPS_FROM)
            || avatars > AVATAR_TILES_MAX)
}

/// `count` chips in centred rows across `width`, the rows starting `top` down from the top of
/// an area `height` high, centred on the origin with y up. Returns the chips and the height
/// of their rows. The chips shrink, if they must, to keep the rows within `max_height`.
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
fn chip_rows(count: usize, width: f32, height: f32, max_height: f32) -> (Vec<Rect>, f32) {
    let count = u16::try_from(count).unwrap_or(u16::MAX);
    if count == 0 {
        return (Vec::new(), 0.0);
    }
    let mut chip = Vec2::new(
        height * CHIP_HEIGHT_SHARE * CHIP_SHAPE,
        height * CHIP_HEIGHT_SHARE,
    );
    let layout = |chip: Vec2| {
        let columns = (1..=count)
            .rev()
            .find(|columns| f32::from(*columns) * chip.x <= width)
            .unwrap_or(1);
        (columns, count.div_ceil(columns))
    };
    let (mut columns, mut rows) = layout(chip);
    if f32::from(rows) * chip.y > max_height {
        // Shrink until the rows fit: smaller chips also fit more to a row.
        chip *= (max_height / (f32::from(rows) * chip.y)).sqrt();
        (columns, rows) = layout(chip);
        if f32::from(rows) * chip.y > max_height {
            chip *= max_height / (f32::from(rows) * chip.y);
            (columns, rows) = layout(chip);
        }
    }
    let strip = f32::from(rows) * chip.y;
    let last_row = (count - 1) / columns;
    let in_last_row = count - last_row * columns;
    let chips = (0..count)
        .map(|index| {
            let (row, column) = (index / columns, index % columns);
            let in_row = if row == last_row {
                in_last_row
            } else {
                columns
            };
            let row_width = f32::from(in_row) * chip.x;
            let centre = Vec2::new(
                (f32::from(column) + 0.5).mul_add(chip.x, -row_width / 2.0),
                height / 2.0 - (f32::from(row) + 0.5).mul_add(chip.y, height - strip),
            );
            Rect::from_center_size(centre, chip)
        })
        .collect();
    (chips, strip)
}

/// Each slot's cell on the stage and how it is drawn, in the slots' order.
///
/// A small call is all tiles: the grid of [`cells`], or while a tile is focused that tile over
/// most of the stage with the others in a filmstrip beside or under it. Once [`chips_shown`],
/// the people with no camera become chips in rows at the foot of the stage and the videos
/// share the rest.
#[must_use]
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
pub fn stage_layout(slots: &StageSlots, focus: &StageFocus, area: Vec2) -> Vec<(Rect, CellKind)> {
    let avatars = slots.avatars().count();
    let videos = slots.0.len() - avatars;
    if !chips_shown(videos, avatars) {
        return tile_cells(&slots.0, focus, area)
            .into_iter()
            .map(|cell| (cell, CellKind::Tile))
            .collect();
    }
    let max_strip = if videos == 0 {
        area.y
    } else {
        area.y * CHIP_STRIP_MAX_SHARE
    };
    let (mut chips, strip) = chip_rows(avatars, area.x, area.y, max_strip);
    if videos == 0 {
        // Only chips: their rows sit in the middle of the stage, not at its foot.
        let lift = (area.y - strip) / 2.0;
        for chip in &mut chips {
            *chip = Rect::from_center_size(chip.center() + Vec2::Y * lift, chip.size());
        }
    }
    let tiles: Vec<StageSlot> = slots
        .0
        .iter()
        .filter(|slot| matches!(slot, StageSlot::Video(_)))
        .cloned()
        .collect();
    let above = Vec2::new(area.x, area.y - strip);
    let mut tiles = tile_cells(&tiles, focus, above)
        .into_iter()
        .map(|cell| Rect::from_center_size(cell.center() + Vec2::Y * strip / 2.0, cell.size()));
    let mut chips = chips.into_iter();
    slots
        .0
        .iter()
        .map(|slot| match slot {
            StageSlot::Video(_) => (tiles.next().unwrap_or_default(), CellKind::Tile),
            StageSlot::Avatar(_) => (chips.next().unwrap_or_default(), CellKind::Chip),
        })
        .collect()
}

/// A floating face's width while watching, as a share of the stage's.
const FACE_WIDTH_SHARE: f32 = 0.09;
/// The narrowest a floating face gets, in world units, so a small stage keeps its faces
/// readable; never more than a fifth of the picture.
const FACE_MIN_WIDTH: f32 = 0.15;
/// The most of the stage's height one column of floating faces takes before the next column
/// starts to its left.
const FACE_COLUMN_SHARE: f32 = 0.8;

/// Each cell while the slot at `watched` fills `area`: that slot over all of it, and the others
/// as small tiles in a column at the top right, more columns to its left when one is full.
///
/// The column starts at the top right of a 16:9 picture fitted to the area, as most shared
/// games and screens are, so the faces sit over the picture rather than the bars beside it.
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
fn watch_cells(count: usize, watched: usize, area: Vec2) -> Vec<Rect> {
    let picture = Vec2::new(
        area.x.min(area.y * TILE_SHAPE),
        area.y.min(area.x / TILE_SHAPE),
    );
    let width = (picture.x * FACE_WIDTH_SHARE)
        .max(FACE_MIN_WIDTH)
        .min(picture.x / 5.0);
    let face = Vec2::new(width, width / TILE_SHAPE) + GAP;
    let per_column = (1..=u16::MAX)
        .take_while(|rows| f32::from(*rows) * face.y <= picture.y * FACE_COLUMN_SHARE)
        .last()
        .unwrap_or(1);
    let others = u16::try_from(count.saturating_sub(1)).unwrap_or(u16::MAX);
    let columns = others.div_ceil(per_column).max(1);
    // So many faces that their columns would cross half the stage: they shrink to fit.
    let shrink = (picture.x / 2.0 / (f32::from(columns) * face.x)).min(1.0);
    let face = face * shrink;
    let corner = picture / 2.0 - Vec2::splat(GAP);
    let mut faces = (0..others).map(|index| {
        let (column, row) = (index / per_column, index % per_column);
        let centre = corner
            - Vec2::new(
                (f32::from(column) + 0.5) * face.x,
                (f32::from(row) + 0.5) * face.y,
            );
        Rect::from_center_size(centre, face)
    });
    let whole = Rect::from_center_size(Vec2::ZERO, area);
    (0..count)
        .map(|index| {
            if index == watched {
                whole
            } else {
                faces.next().unwrap_or(whole)
            }
        })
        .collect()
}

/// Each slot's cell on the stage and how it is drawn, for the stage as `view` shows it.
///
/// While a screen is watched it fills the stage, and everyone else floats over its top right
/// as a small tile, whatever the size of the call. Otherwise the stage is [`stage_layout`].
#[must_use]
pub fn view_layout(slots: &StageSlots, view: &ShownFocus, area: Vec2) -> Vec<(Rect, CellKind)> {
    let watched = view
        .focus
        .0
        .as_ref()
        .filter(|_| view.watch)
        .and_then(|focus| slots.0.iter().position(|slot| slot == focus));
    match watched {
        Some(watched) => watch_cells(slots.0.len(), watched, area)
            .into_iter()
            .map(|cell| (cell, CellKind::Tile))
            .collect(),
        None if view.watch => stage_layout(slots, &StageFocus(None), area),
        None => stage_layout(slots, &view.focus, area),
    }
}

/// Each slot's cell on the stage, as [`stage_layout`] places it.
#[must_use]
pub fn stage_cells(slots: &StageSlots, focus: &StageFocus, area: Vec2) -> Vec<Rect> {
    stage_layout(slots, focus, area)
        .into_iter()
        .map(|(cell, _)| cell)
        .collect()
}

/// Where a chip is drawn in its cell: the whole cell less the gap.
#[must_use]
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
pub fn chip_in(cell: Rect) -> Rect {
    Rect::from_center_size(
        cell.center(),
        (cell.size() - Vec2::splat(GAP)).max(Vec2::ZERO),
    )
}

/// The largest size with `aspect` (width over height) that fits in `cell` less the gap.
#[must_use]
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
pub fn fit(aspect: f32, cell: Vec2) -> Vec2 {
    let room = (cell - Vec2::splat(GAP)).max(Vec2::ZERO);
    let width = room.x.min(room.y * aspect);
    Vec2::new(width, width / aspect)
}

/// What fills one cell of the stage grid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StageSlot {
    Video(TrackId),
    /// A person with no camera in the call, by user id.
    Avatar(String),
}

/// The stage's cells in order: every video tile as the roster lists it, then the avatars.
///
/// An avatar goes to each person in the call without a camera track, this user first. A person
/// sharing their screen
/// with the camera off gets both the screen tile and an avatar.
#[must_use]
pub fn slots(tracks: &[TileTrack], members: &CallMembers) -> Vec<StageSlot> {
    let own_user = members.own.as_ref().map(|own| own.user_id.as_str());
    let has_camera = |user: &str| {
        tracks.iter().any(|track| {
            track.kind == TrackKind::Camera
                && track
                    .participant
                    .as_ref()
                    .map_or(own_user, |who| Some(who.user_id.as_str()))
                    == Some(user)
        })
    };
    let mut people: Vec<&str> = own_user.into_iter().collect();
    for other in &members.others {
        if !people.contains(&other.user_id.as_str()) {
            people.push(&other.user_id);
        }
    }
    let videos = tracks
        .iter()
        .map(|track| StageSlot::Video(track.track_id.clone()));
    let avatars = people
        .into_iter()
        .filter(|user| !has_camera(user))
        .map(|user| StageSlot::Avatar(user.to_owned()));
    videos.chain(avatars).collect()
}

/// The stage's cells now, as [`slots`] gives them. Empty while there is no call.
#[derive(Resource, Debug, Default, Clone, PartialEq, Eq)]
pub struct StageSlots(pub Vec<StageSlot>);

impl StageSlots {
    /// The cell index of a video track, if it has one.
    #[must_use]
    pub fn video_index(&self, track_id: &TrackId) -> Option<usize> {
        self.0
            .iter()
            .position(|slot| matches!(slot, StageSlot::Video(id) if id == track_id))
    }

    /// The people shown as avatars, with each one's cell index.
    pub fn avatars(&self) -> impl Iterator<Item = (usize, &str)> {
        self.0
            .iter()
            .enumerate()
            .filter_map(|(index, slot)| match slot {
                StageSlot::Avatar(user) => Some((index, user.as_str())),
                StageSlot::Video(_) => None,
            })
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn update_slots(
    roster: Res<TileRoster>,
    members: Res<CallMembers>,
    mut current: ResMut<StageSlots>,
) {
    if !roster.is_changed() && !members.is_changed() {
        return;
    }
    let wanted = slots(roster.tracks(), &members);
    if current.0 != wanted {
        tracing::debug!(
            cells = wanted.len(),
            avatars = wanted
                .iter()
                .filter(|slot| matches!(slot, StageSlot::Avatar(_)))
                .count(),
            "stage cells changed"
        );
        current.0 = wanted;
    }
}

/// Where a stage cell sits on the stage's UI image: `cell` is in world units centred on the
/// stage with y up, as [`cells`] gives it, and the result is in pixels from the top left.
#[must_use]
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
pub fn cell_in_pixels(cell: Rect, world: Vec2, pixels: UVec2) -> Rect {
    let per_unit = pixels.as_vec2() / world;
    let flip = |point: Vec2| Vec2::new(point.x + world.x / 2.0, world.y / 2.0 - point.y) * per_unit;
    Rect::from_corners(flip(cell.min), flip(cell.max))
}

/// Whether a tile is drawn flipped left to right: only this user's own camera.
#[must_use]
pub fn mirrored(kind: TrackKind, participant: Option<&ParticipantId>) -> bool {
    participant.is_none() && kind == TrackKind::Camera
}

/// Gives each tile without a quad one: a unit rectangle, scaled to its place by [`lay_out`].
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn add_quads(
    tiles: Query<(Entity, &VideoTile), Without<Mesh3d>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<TileMaterial>>,
    mut unit: Local<Option<Handle<Mesh>>>,
    mut commands: Commands,
) {
    for (entity, tile) in &tiles {
        let mesh = unit
            .get_or_insert_with(|| meshes.add(Rectangle::new(1.0, 1.0)))
            .clone();
        let material = materials.add(TileMaterial {
            base: StandardMaterial {
                unlit: true,
                ..default()
            },
            extension: TilePicture {
                layout: shown_layout(tile),
                pixels: tile.image.clone(),
                view: WHOLE_PICTURE,
            },
        });
        commands.entity(entity).insert((
            Mesh3d(mesh),
            MeshMaterial3d(material),
            Transform::default(),
            Visibility::default(),
            ShownSize::default(),
        ));
    }
}

/// The layout a tile's material draws with: the picture's, mirrored for the local camera.
fn shown_layout(tile: &VideoTile) -> PictureLayout {
    tile.layout
        .mirrored(mirrored(tile.kind, tile.participant.as_ref()))
}

/// Puts each tile's quad in its cell, at the shape of its picture.
// Bevy systems take their parameters by value.
#[allow(
    clippy::needless_pass_by_value,
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
fn lay_out(
    slots: Res<StageSlots>,
    focus: Res<ShownFocus>,
    placed: Option<Res<PlacedChat>>,
    mut tiles: Query<(&VideoTile, &mut Transform), With<Mesh3d>>,
) {
    let chat = placed.map_or_else(layout::ChatLayout::design, |placed| placed.0);
    let stage = chat.stage;
    let centre = layout::fitted(&stage, chat.scale).translation;
    let cells = view_layout(&slots, &focus, stage.world);
    let watched = focus.watch.then_some(focus.focus.0.as_ref()).flatten();
    for (tile, mut transform) in &mut tiles {
        let Some(index) = slots.video_index(&tile.track_id) else {
            continue;
        };
        let Some((cell, _)) = cells.get(index) else {
            continue;
        };
        // While watching, the faces float in front of the screen they overlap.
        let floating = watched.is_some_and(|watched| slots.0.get(index) != Some(watched));
        let nearer = if floating { FLOATING_FACE } else { 0.0 };
        let size = fit(tile.aspect(), cell.size()) * chat.scale;
        let wanted = Transform {
            translation: centre + (cell.center() * chat.scale).extend(nearer),
            scale: size.extend(1.0),
            ..default()
        };
        if *transform != wanted {
            *transform = wanted;
        }
    }
}

/// The picture layout and texture size a tile's material was last refreshed for, and
/// whether it owes one more refresh.
#[derive(Component, Debug, Default)]
struct ShownSize {
    layout: PictureLayout,
    texture: UVec2,
    again: bool,
}

/// Updates a tile's material when its picture changes shape.
///
/// A resized image gets a new GPU texture, but a material's bind group keeps the texture it was
/// built with until the material itself changes, so the quad would stay on the black
/// placeholder. The render world may prepare the material before the image in the same frame,
/// so the material is touched again the frame after. A new layout (size, strides, RGBA or
/// I420) is written into the material at the same time, so the shader reads the new picture
/// the way it is laid out.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn refresh_resized(
    mut next: Option<ResMut<crate::redraw::NextFrame>>,
    images: Res<Assets<Image>>,
    mut materials: ResMut<Assets<TileMaterial>>,
    mut tiles: Query<(&VideoTile, &MeshMaterial3d<TileMaterial>, &mut ShownSize)>,
) {
    for (tile, material, mut shown) in &mut tiles {
        let texture = images.get(&tile.image).map_or(UVec2::ZERO, Image::size);
        let layout = shown_layout(tile);
        let changed = shown.texture != texture || shown.layout != layout;
        if changed || shown.again {
            // Only a mutable borrow of the asset counts as a change.
            if let Some(mut touched) = materials.get_mut(&material.0) {
                if touched.extension.layout != layout {
                    touched.extension.layout = layout;
                }
                touched.into_inner();
            }
        }
        if changed {
            shown.texture = texture;
            shown.layout = layout;
        }
        shown.again = changed;
        if changed && let Some(next) = next.as_mut() {
            // The material is touched again next frame, so there must be one.
            next.asap();
        }
    }
}

/// Lets go of a focused tile once it has left the stage, so it is not focused again if it
/// comes back.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn drop_stale_focus(slots: Res<StageSlots>, mut focus: ResMut<StageFocus>) {
    let stale = focus
        .0
        .as_ref()
        .is_some_and(|focused| !slots.0.contains(focused));
    if stale {
        tracing::debug!("focused tile left the stage");
        focus.0 = None;
    }
}

/// Keeps [`ShownFocus`] current: on a click, a change of tiles, or a change of speaker.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn update_shown_focus(
    (slots, pin): (Res<StageSlots>, Res<StageFocus>),
    (roster, members, speaking): (Res<TileRoster>, Res<CallMembers>, Res<Speaking>),
    popped: Res<PoppedShares>,
    mut speaker: Local<Option<StageSlot>>,
    mut shown: ResMut<ShownFocus>,
) {
    if !(slots.is_changed()
        || pin.is_changed()
        || speaking.is_changed()
        || roster.is_changed()
        || popped.is_changed())
    {
        return;
    }
    let own = members.own.as_ref().map(|own| own.user_id.as_str());
    *speaker = speaker_slot(roster.tracks(), own, &speaking, speaker.as_ref())
        .filter(|slot| slots.0.contains(slot));
    // A screen in a window of its own is no watch party here.
    let screens = stage_screens(watched_screens(roster.tracks()), &popped);
    let wanted = shown_focus(&pin, &slots, speaker.as_ref(), &screens);
    if *shown != wanted {
        tracing::debug!(
            pinned = pin.0.is_some(),
            focused = wanted.focus.0.is_some(),
            watching = wanted.watch,
            "stage focus shown"
        );
        *shown = wanted;
    }
}

/// The share a zoom applies to: the screen being watched, if one is.
#[must_use]
pub fn zoomable(view: &ShownFocus) -> Option<TrackId> {
    match view.focus.0.as_ref().filter(|_| view.watch) {
        Some(StageSlot::Video(track_id)) => Some(track_id.clone()),
        _ => None,
    }
}

/// Starts the zoom again at fitted whenever another share, or none, is watched.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn follow_watched_share(
    view: Res<ShownFocus>,
    mut share: ResMut<ZoomedShare>,
    mut zoom: ResMut<ShareZoom>,
) {
    if !view.is_changed() {
        return;
    }
    let wanted = zoomable(&view);
    if share.0 != wanted {
        share.0 = wanted;
        *zoom = ShareZoom::FIT;
    }
}

/// Shows the zoomed part of the watched share on its quad, and all of every other picture.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn apply_zoom(
    (zoom, share): (Res<ShareZoom>, Res<ZoomedShare>),
    added: Query<(), Added<MeshMaterial3d<TileMaterial>>>,
    tiles: Query<(&VideoTile, &MeshMaterial3d<TileMaterial>)>,
    mut materials: ResMut<Assets<TileMaterial>>,
) {
    if !zoom.is_changed() && !share.is_changed() && added.is_empty() {
        return;
    }
    for (tile, material) in &tiles {
        let wanted = if share.0.as_ref() == Some(&tile.track_id) {
            view_of(zoom.view())
        } else {
            WHOLE_PICTURE
        };
        // Only a mutable borrow of the asset counts as a change, so look first.
        if materials
            .get(&material.0)
            .is_some_and(|shown| shown.extension.view != wanted)
            && let Some(mut shown) = materials.get_mut(&material.0)
        {
            shown.extension.view = wanted;
        }
    }
}

/// Shows the tiles in the scene. Needs `Assets<Mesh>`; registers the tile material.
#[derive(Debug, Default, Clone, Copy)]
pub struct StagePlugin;

impl Plugin for StagePlugin {
    fn build(&self, app: &mut App) {
        super::picture::add_material(app);
        app.init_resource::<CallMembers>()
            .init_resource::<StageSlots>()
            .init_resource::<StageFocus>()
            .init_resource::<ShownFocus>()
            .init_resource::<Speaking>()
            .init_resource::<ShareZoom>()
            .init_resource::<ZoomedShare>()
            .init_resource::<PoppedShares>()
            .add_systems(
                Update,
                (
                    update_slots,
                    drop_stale_focus,
                    update_shown_focus,
                    add_quads,
                    lay_out,
                    refresh_resized,
                    follow_watched_share,
                    apply_zoom,
                )
                    .chain()
                    .after(super::tiles::upload_frames),
            );
    }
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    reason = "tests index fixed-length grids they just built"
)]
mod tests {
    use elementium_platform::call_media::FrameSlot;

    use super::*;

    const AREA: Vec2 = Vec2::new(2.0, 1.0);

    fn cam(id: &str) -> StageSlot {
        StageSlot::Video(TrackId(id.to_owned()))
    }

    #[test]
    fn without_a_focus_the_stage_is_the_grid() {
        let slots = StageSlots(vec![cam("a"), cam("b"), cam("c")]);
        assert_eq!(stage_cells(&slots, &StageFocus(None), AREA), cells(3, AREA));
        // A focus on someone who has gone counts as none.
        let gone = StageFocus(Some(cam("z")));
        assert_eq!(stage_cells(&slots, &gone, AREA), cells(3, AREA));
    }

    #[test]
    fn a_focused_tile_takes_the_stage_over_a_filmstrip_of_the_others() {
        let slots = StageSlots(vec![cam("a"), cam("b"), cam("c")]);
        // A tall stage: the filmstrip goes under the focus.
        let tall = Vec2::new(1.0, 1.2);
        let shown = stage_cells(&slots, &StageFocus(Some(cam("b"))), tall);
        assert_eq!(shown.len(), 3);
        let (main, strip) = (shown[1], [shown[0], shown[2]]);
        assert!((main.width() - tall.x).abs() < 1e-5, "{main:?}");
        for small in strip {
            assert!(
                small.max.y <= main.min.y + 1e-5,
                "below the focus: {small:?}"
            );
            assert!(small.width() < 0.7 * main.width());
            assert!(small.min.y >= -tall.y / 2.0 - 1e-5);
        }
        // The strip is centred and keeps its order.
        assert!(shown[0].center().x < shown[2].center().x);
        assert!((shown[0].center().x + shown[2].center().x).abs() < 1e-5);
    }

    #[test]
    fn a_wide_stage_puts_the_filmstrip_beside_the_focused_tile() {
        let slots = StageSlots(vec![cam("a"), cam("b"), cam("c")]);
        let shown = stage_cells(&slots, &StageFocus(Some(cam("b"))), AREA);
        let (main, strip) = (shown[1], [shown[0], shown[2]]);
        assert!((main.height() - AREA.y).abs() < 1e-5, "{main:?}");
        for small in strip {
            assert!(
                small.min.x >= main.max.x - 1e-5,
                "right of the focus: {small:?}"
            );
        }
        assert!(shown[0].center().y > shown[2].center().y);
    }

    #[test]
    fn a_lone_tile_in_focus_keeps_the_whole_stage() {
        let slots = StageSlots(vec![cam("a")]);
        assert_eq!(
            stage_cells(&slots, &StageFocus(Some(cam("a"))), AREA),
            cells(1, AREA)
        );
    }

    #[test]
    fn clicking_a_tile_focuses_it_and_clicking_it_again_lets_go() {
        let none = StageFocus(None);
        let on_a = none.toggled(&cam("a"));
        assert_eq!(on_a, StageFocus(Some(cam("a"))));
        assert_eq!(on_a.toggled(&cam("b")), StageFocus(Some(cam("b"))));
        assert_eq!(on_a.toggled(&cam("a")), none);
    }

    #[test]
    fn no_tiles_no_cells() {
        assert!(cells(0, AREA).is_empty());
    }

    #[test]
    fn one_tile_takes_the_whole_area() {
        assert_eq!(cells(1, AREA), [Rect::from_center_size(Vec2::ZERO, AREA)]);
    }

    #[test]
    fn two_tiles_sit_side_by_side_and_four_make_two_by_two() {
        let two = cells(2, AREA);
        assert_eq!(two[0].center(), Vec2::new(-0.5, 0.0));
        assert_eq!(two[1].center(), Vec2::new(0.5, 0.0));
        let four = cells(4, AREA);
        assert!(four[0].center().x < 0.0 && four[0].center().y > 0.0);
        assert!(
            four[3].center().abs_diff_eq(-four[0].center(), 1e-5),
            "{four:?}"
        );
        assert!((four[0].center().y - 0.25).abs() < 1e-5);
    }

    #[test]
    fn rows_hug_their_tiles_and_the_grid_is_centred() {
        // Two by two in a square area: each 16:9 tile leaves its cell short, so the rows
        // close up round the middle instead of keeping to the top and the foot.
        let four = cells(4, Vec2::new(1.0, 1.0));
        let gap = four[0].min.y - four[2].max.y;
        assert!(gap.abs() < 1e-5, "rows touch: {four:?}");
        assert!(
            (four[0].max.y + four[2].min.y).abs() < 1e-5,
            "centred: {four:?}"
        );
        assert!(four[0].height() < 0.5 - 0.1);
    }

    #[test]
    fn three_tiles_in_a_wide_area_centre_the_odd_one_under_the_others() {
        let three = cells(3, AREA);
        assert_eq!(three.len(), 3);
        assert!(three[0].center().x < 0.0);
        assert!((three[1].center().x + three[0].center().x).abs() < 1e-5);
        assert!(
            three[2].center().abs_diff_eq(Vec2::new(0.0, -0.25), 1e-5),
            "{three:?}"
        );
    }

    #[test]
    fn the_grid_takes_the_shape_that_shows_the_tiles_largest() {
        // A tall stage, as a narrow window's call has: three 16:9 tiles are much larger in
        // one column than in a two by two grid.
        let tall = Vec2::new(1.0, 1.4);
        let three = cells(3, tall);
        assert!(
            three.iter().all(|cell| cell.center().x.abs() < 1e-5),
            "{three:?}"
        );
        // A very wide one puts them in a row.
        let row = cells(3, Vec2::new(3.0, 0.5));
        assert!(
            row.iter().all(|cell| cell.center().y.abs() < 1e-5),
            "{row:?}"
        );
        // Close to square, the squarer grid stays.
        let near_square = cells(3, Vec2::new(1.0, 0.92));
        assert!((near_square[0].center().y - near_square[1].center().y).abs() < 1e-5);
    }

    #[test]
    fn cells_stay_inside_the_area_and_never_overlap() {
        for count in 1..=12 {
            let all = cells(count, AREA);
            for (i, a) in all.iter().enumerate() {
                assert!(a.min.x >= -1.0 - 1e-5 && a.max.x <= 1.0 + 1e-5, "{count}");
                assert!(a.min.y >= -0.5 - 1e-5 && a.max.y <= 0.5 + 1e-5, "{count}");
                for b in all.iter().skip(i + 1) {
                    let shared = a.intersect(*b);
                    assert!(
                        shared.is_empty() || shared.size().min_element() < 1e-5,
                        "{count}"
                    );
                }
            }
        }
    }

    #[test]
    fn fit_keeps_the_aspect_and_stays_in_the_cell() {
        let cell = Vec2::new(1.0, 1.0);
        let wide = fit(2.0, cell);
        assert!((wide.x / wide.y - 2.0).abs() < 1e-5);
        assert!(wide.x <= cell.x && wide.y <= cell.y);
        let tall = fit(0.5, cell);
        assert!((tall.x / tall.y - 0.5).abs() < 1e-5);
        assert!(tall.x <= cell.x && tall.y <= cell.y);
    }

    #[test]
    fn a_cell_smaller_than_the_gap_gives_an_empty_quad_not_a_negative_one() {
        assert_eq!(fit(1.0, Vec2::splat(GAP / 2.0)), Vec2::ZERO);
    }

    fn person(user: &str, device: &str) -> ParticipantId {
        ParticipantId {
            user_id: user.to_owned(),
            device_id: device.to_owned(),
        }
    }

    fn track(id: &str, kind: TrackKind, participant: Option<ParticipantId>) -> TileTrack {
        TileTrack {
            track_id: TrackId(id.to_owned()),
            kind,
            participant,
            slot: FrameSlot::default(),
        }
    }

    fn members() -> CallMembers {
        CallMembers {
            own: Some(person("@me:x", "A")),
            others: vec![
                person("@cam:x", "B"),
                person("@off:x", "C"),
                person("@off:x", "D"),
            ],
        }
    }

    fn avatar(user: &str) -> StageSlot {
        StageSlot::Avatar(user.to_owned())
    }

    fn video(id: &str) -> StageSlot {
        StageSlot::Video(TrackId(id.to_owned()))
    }

    #[test]
    fn no_call_has_no_slots() {
        assert!(slots(&[], &CallMembers::default()).is_empty());
    }

    #[test]
    fn everyone_without_a_camera_gets_one_avatar_after_the_videos() {
        let tracks = [track("cam", TrackKind::Camera, Some(person("@cam:x", "B")))];
        assert_eq!(
            slots(&tracks, &members()),
            [video("cam"), avatar("@me:x"), avatar("@off:x")]
        );
    }

    #[test]
    fn the_local_camera_counts_as_this_users_camera() {
        let tracks = [
            track("mine", TrackKind::Camera, None),
            track("cam", TrackKind::Camera, Some(person("@cam:x", "B"))),
        ];
        assert_eq!(
            slots(&tracks, &members()),
            [video("mine"), video("cam"), avatar("@off:x")]
        );
    }

    #[test]
    fn only_the_own_camera_is_mirrored() {
        assert!(mirrored(TrackKind::Camera, None));
        assert!(!mirrored(TrackKind::Screen, None));
        assert!(!mirrored(TrackKind::Camera, Some(&person("@cam:x", "B"))));
        assert!(!mirrored(TrackKind::Screen, Some(&person("@cam:x", "B"))));
    }

    #[test]
    fn a_screen_share_is_not_a_camera() {
        let tracks = [track(
            "screen",
            TrackKind::Screen,
            Some(person("@off:x", "C")),
        )];
        let shown = slots(&tracks, &members());
        assert_eq!(shown[0], video("screen"));
        assert!(shown.contains(&avatar("@off:x")));
    }

    #[test]
    fn slot_indices_follow_the_order() {
        let shown = StageSlots(vec![video("cam"), avatar("@me:x"), avatar("@off:x")]);
        assert_eq!(shown.video_index(&TrackId("cam".to_owned())), Some(0));
        assert_eq!(shown.video_index(&TrackId("gone".to_owned())), None);
        assert_eq!(
            shown.avatars().collect::<Vec<_>>(),
            [(1, "@me:x"), (2, "@off:x")]
        );
    }

    #[test]
    fn camera_off_people_become_chips_once_a_call_with_video_grows() {
        assert!(!chips_shown(2, 2), "four fit as tiles");
        assert!(chips_shown(2, 3));
        assert!(!chips_shown(5, 0), "no one to make a chip of");
        assert!(!chips_shown(0, 12), "an audio call keeps its avatar tiles");
        assert!(chips_shown(0, 13));
    }

    fn big_call(videos: usize, avatars: usize) -> StageSlots {
        StageSlots(
            (0..videos)
                .map(|n| video(&format!("v{n}")))
                .chain((0..avatars).map(|n| avatar(&format!("@a{n}:x"))))
                .collect(),
        )
    }

    #[test]
    fn chips_sit_in_rows_at_the_foot_of_the_stage_under_the_videos() {
        let area = Vec2::new(1.6, 0.9);
        let layout = stage_layout(&big_call(3, 4), &StageFocus(None), area);
        let stage = Rect::from_center_size(Vec2::ZERO, area);
        let (videos, chips): (Vec<_>, Vec<_>) =
            layout.iter().partition(|(_, kind)| *kind == CellKind::Tile);
        assert_eq!((videos.len(), chips.len()), (3, 4));
        let chips_top = chips.iter().map(|(c, _)| c.max.y).fold(f32::MIN, f32::max);
        let videos_bottom = videos.iter().map(|(c, _)| c.min.y).fold(f32::MAX, f32::min);
        assert!(
            videos_bottom >= chips_top - 1e-4,
            "{videos_bottom} {chips_top}"
        );
        for (cell, _) in &layout {
            assert!(
                stage.contains(cell.min) && stage.contains(cell.max),
                "{cell:?}"
            );
        }
        let chip = chips[0].0;
        assert!(
            chip.width() > chip.height() * 3.0,
            "a pill, not a tile: {chip:?}"
        );
        assert!(
            (chips_top - (-area.y / 2.0 + chip.height())).abs() < 1e-4,
            "one row"
        );
    }

    #[test]
    fn many_chips_wrap_and_shrink_to_leave_the_videos_room() {
        let area = Vec2::new(1.6, 0.9);
        let layout = stage_layout(&big_call(2, 60), &StageFocus(None), area);
        let chips: Vec<Rect> = layout
            .iter()
            .filter(|(_, kind)| *kind == CellKind::Chip)
            .map(|(cell, _)| *cell)
            .collect();
        let top = chips.iter().map(|c| c.max.y).fold(f32::MIN, f32::max);
        assert!(top - (-area.y / 2.0) <= area.y.mul_add(CHIP_STRIP_MAX_SHARE, 1e-4));
        for (n, a) in chips.iter().enumerate() {
            for b in &chips[n + 1..] {
                assert!(a.intersect(*b).is_empty() || a.intersect(*b).size().min_element() < 1e-5);
            }
        }
    }

    #[test]
    fn a_big_audio_call_is_all_chips_in_the_middle() {
        let area = Vec2::new(1.6, 0.9);
        let layout = stage_layout(&big_call(0, 20), &StageFocus(None), area);
        assert!(layout.iter().all(|(_, kind)| *kind == CellKind::Chip));
        let top = layout.iter().map(|(c, _)| c.max.y).fold(f32::MIN, f32::max);
        let bottom = layout.iter().map(|(c, _)| c.min.y).fold(f32::MAX, f32::min);
        assert!((top + bottom).abs() < 1e-4, "centred: {top} {bottom}");
    }

    #[test]
    fn a_focused_video_with_chips_keeps_the_chips_under_its_filmstrip() {
        let area = Vec2::new(1.6, 0.9);
        let slots = big_call(3, 3);
        let focus = StageFocus(Some(video("v1")));
        let layout = stage_layout(&slots, &focus, area);
        let focused = layout[1].0;
        let others = layout[0].0;
        assert!(
            focused.width() > others.width() * 2.0,
            "{focused:?} {others:?}"
        );
        assert_eq!(layout[3].1, CellKind::Chip);
        assert!(layout[3].0.max.y <= others.min.y + 1e-4);
    }

    fn speaking(users: &[&str]) -> Speaking {
        Speaking::new(users.iter().map(|user| person(user, "D")).collect())
    }

    fn calls() -> Vec<TileTrack> {
        vec![
            track("mine", TrackKind::Camera, None),
            track("a-cam", TrackKind::Camera, Some(person("@a:x", "D"))),
            track("b-screen", TrackKind::Screen, Some(person("@b:x", "D"))),
            track("b-cam", TrackKind::Camera, Some(person("@b:x", "D"))),
        ]
    }

    #[test]
    fn the_speakers_camera_is_shown_and_kept_until_someone_else_speaks() {
        let tracks = calls();
        let own = Some("@me:x");
        let first = speaker_slot(&tracks, own, &speaking(&["@b:x"]), None);
        assert_eq!(first, Some(video("b-cam")), "the camera, not the screen");
        let quiet = speaker_slot(&tracks, own, &speaking(&[]), first.as_ref());
        assert_eq!(quiet, first, "a pause keeps them");
        let both = speaker_slot(&tracks, own, &speaking(&["@a:x", "@b:x"]), first.as_ref());
        assert_eq!(both, first, "still speaking, still shown");
        let next = speaker_slot(&tracks, own, &speaking(&["@me:x"]), first.as_ref());
        assert_eq!(
            next,
            Some(video("mine")),
            "this user's own camera has no participant"
        );
    }

    #[test]
    fn a_speaker_with_only_a_screen_shows_the_screen() {
        let tracks = vec![track(
            "b-screen",
            TrackKind::Screen,
            Some(person("@b:x", "D")),
        )];
        assert_eq!(
            speaker_slot(&tracks, None, &speaking(&["@b:x"]), None),
            Some(video("b-screen"))
        );
    }

    #[test]
    fn the_stage_follows_the_speaker_only_in_a_call_with_many_videos() {
        let few = big_call(SPEAKER_VIEW_FROM, 2);
        let speaker = video("v3");
        let shown = |pin: &StageFocus, slots: &StageSlots, speaker: Option<&StageSlot>| {
            shown_focus(pin, slots, speaker, &[]).focus
        };
        assert_eq!(
            shown(&StageFocus(None), &few, Some(&speaker)),
            StageFocus(None)
        );
        let many = big_call(SPEAKER_VIEW_FROM + 1, 2);
        assert_eq!(
            shown(&StageFocus(None), &many, Some(&speaker)),
            StageFocus(Some(speaker.clone()))
        );
        assert_eq!(
            shown(&StageFocus(None), &many, None),
            StageFocus(Some(video("v0"))),
            "the first video until anyone speaks"
        );
        let pin = StageFocus(Some(video("v7")));
        assert_eq!(shown(&pin, &many, Some(&speaker)), pin, "a click wins");
        assert_eq!(shown(&pin, &few, None), pin);
        assert!(!shown_focus(&pin, &many, Some(&speaker), &[]).watch);
    }

    #[test]
    fn a_watched_screen_takes_the_stage_unless_a_camera_is_pinned() {
        let slots = big_call(3, 1);
        let screen = video("v2");
        let screens = [screen.clone()];
        let watching = shown_focus(&StageFocus(None), &slots, None, &screens);
        assert_eq!(
            watching,
            ShownFocus {
                focus: StageFocus(Some(screen.clone())),
                watch: true
            }
        );
        let pinned_screen = StageFocus(Some(screen));
        assert_eq!(
            shown_focus(&pinned_screen, &slots, None, &screens),
            watching,
            "a click on the screen keeps it watched"
        );
        let camera = StageFocus(Some(video("v0")));
        assert_eq!(
            shown_focus(&camera, &slots, None, &screens),
            ShownFocus::from(camera.clone()),
            "a pinned camera shows over the filmstrip"
        );
    }

    #[test]
    fn while_watching_the_screen_fills_the_stage_and_faces_float_top_right() {
        let area = Vec2::new(1.6, 1.1);
        let slots = big_call(3, 2);
        let view = ShownFocus {
            focus: StageFocus(Some(video("v1"))),
            watch: true,
        };
        let layout = view_layout(&slots, &view, area);
        assert_eq!(layout.len(), 5);
        assert_eq!(
            layout[1],
            (Rect::from_center_size(Vec2::ZERO, area), CellKind::Tile)
        );
        let faces: Vec<Rect> = [0, 2, 3, 4].iter().map(|&index| layout[index].0).collect();
        for (index, face) in faces.iter().enumerate() {
            assert_eq!(layout[[0, 2, 3, 4][index]].1, CellKind::Tile, "no chips");
            assert!(face.width() < area.x * 0.15, "small: {face:?}");
            assert!(face.min.x > area.x * 0.3, "at the right: {face:?}");
            assert!(face.max.x <= area.x / 2.0 + 1e-5);
            assert!(face.max.y <= area.y / 2.0 + 1e-5);
        }
        // One column, top down, in the slots' order.
        for pair in faces.windows(2) {
            assert!((pair[0].center().x - pair[1].center().x).abs() < 1e-5);
            assert!(pair[0].min.y >= pair[1].max.y - 1e-5, "{pair:?}");
        }
        // The top of a 16:9 picture fitted to the stage, not of the bars above it.
        let picture_top = area.x / (16.0 / 9.0) / 2.0;
        assert!(faces[0].max.y <= picture_top + 1e-5, "{:?}", faces[0]);
        assert!(faces[0].max.y > picture_top - 0.05, "starts at the top");
    }

    #[test]
    fn many_faces_while_watching_spill_into_more_columns_leftwards() {
        let area = Vec2::new(1.6, 1.1);
        let slots = big_call(2, 30);
        let view = ShownFocus {
            focus: StageFocus(Some(video("v0"))),
            watch: true,
        };
        let layout = view_layout(&slots, &view, area);
        let faces: Vec<Rect> = layout[1..].iter().map(|(cell, _)| *cell).collect();
        for face in &faces {
            assert!(face.min.y >= -area.y / 2.0 - 1e-5, "on the stage: {face:?}");
            assert!(face.min.x >= -area.x / 2.0 - 1e-5, "on the stage: {face:?}");
        }
        let first_column = faces[0].center().x;
        let last = faces.last().map(|face| face.center().x).unwrap_or_default();
        assert!(last < first_column, "{last} {first_column}");
    }

    #[test]
    fn watching_needs_the_watched_slot_on_the_stage() {
        let area = Vec2::new(1.6, 1.1);
        let slots = big_call(2, 0);
        let view = ShownFocus {
            focus: StageFocus(Some(video("gone"))),
            watch: true,
        };
        assert_eq!(
            view_layout(&slots, &view, area),
            stage_layout(&slots, &StageFocus(None), area)
        );
    }

    #[test]
    fn remote_screens_are_the_ones_watched_not_this_users_own_share() {
        let mut tracks = calls();
        tracks.push(track("own-screen", TrackKind::Screen, None));
        assert_eq!(watched_screens(&tracks), [video("b-screen")]);
    }

    #[test]
    fn a_cell_maps_to_pixels_from_the_top_left() {
        let pixels = UVec2::new(200, 100);
        let whole = cell_in_pixels(Rect::from_center_size(Vec2::ZERO, AREA), AREA, pixels);
        assert_eq!(whole, Rect::new(0.0, 0.0, 200.0, 100.0));
        let top_left = Rect::new(-1.0, 0.0, 0.0, 0.5);
        let shown = cell_in_pixels(top_left, AREA, pixels);
        assert!(shown.min.abs_diff_eq(Vec2::ZERO, 1e-4), "{shown:?}");
        assert!(
            shown.max.abs_diff_eq(Vec2::new(100.0, 50.0), 1e-4),
            "{shown:?}"
        );
    }
}
