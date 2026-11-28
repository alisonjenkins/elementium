//! The call stage: each [`VideoTile`] gets a quad in the 3D scene, laid out in a grid over
//! [`layout::STAGE`].
//!
//! The quad is part of the tile's entity, so it goes when the tile does. The local camera
//! preview is mirrored, as a mirror would show it; the local screen share is not, so its text
//! reads the right way round.
//!
//! A person with no camera in the call still gets a cell: [`StageSlots`] lists the video tiles
//! first, then one avatar per such person, and the UI draws the avatars in their cells.

use bevy::math::Affine2;
use bevy::prelude::*;
use elementium_platform::call_media::{ParticipantId, TrackId, TrackKind};

use super::members::CallMembers;
use super::tiles::{TileRoster, TileTrack, VideoTile};
use crate::ui::fit::PlacedChat;
use crate::ui::layout;

/// Space left between two tiles, in world units.
const GAP: f32 = 0.02;

/// The grid for `count` tiles over `area`: each cell's rectangle, centred on the origin with y
/// up, row by row from the top left. As square as the count allows.
#[must_use]
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
pub fn cells(count: usize, area: Vec2) -> Vec<Rect> {
    let mut columns: u16 = 1;
    while usize::from(columns).saturating_mul(usize::from(columns)) < count && columns < u16::MAX {
        columns = columns.saturating_add(1);
    }
    let rows = count.div_ceil(usize::from(columns));
    let (columns_f, rows_f) = (
        f32::from(columns),
        f32::from(u16::try_from(rows).unwrap_or(u16::MAX)),
    );
    let size = Vec2::new(area.x / columns_f, area.y / rows_f);
    (0..count)
        .map(|index| {
            let column = f32::from(u16::try_from(index % usize::from(columns)).unwrap_or(u16::MAX));
            let row = f32::from(u16::try_from(index / usize::from(columns)).unwrap_or(u16::MAX));
            let centre = Vec2::new(
                (column + 0.5).mul_add(size.x, -area.x / 2.0),
                (row + 0.5).mul_add(-size.y, area.y / 2.0),
            );
            Rect::from_center_size(centre, size)
        })
        .collect()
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

/// The material transform that flips a texture left to right.
const MIRROR: Affine2 = Affine2 {
    matrix2: bevy::math::Mat2::from_cols(Vec2::new(-1.0, 0.0), Vec2::new(0.0, 1.0)),
    translation: Vec2::new(1.0, 0.0),
};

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
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut unit: Local<Option<Handle<Mesh>>>,
    mut commands: Commands,
) {
    for (entity, tile) in &tiles {
        let mesh = unit
            .get_or_insert_with(|| meshes.add(Rectangle::new(1.0, 1.0)))
            .clone();
        let material = materials.add(StandardMaterial {
            base_color_texture: Some(tile.image.clone()),
            unlit: true,
            uv_transform: if mirrored(tile.kind, tile.participant.as_ref()) {
                MIRROR
            } else {
                Affine2::IDENTITY
            },
            ..default()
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

/// Puts each tile's quad in its cell, at the shape of its picture.
// Bevy systems take their parameters by value.
#[allow(
    clippy::needless_pass_by_value,
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
fn lay_out(
    slots: Res<StageSlots>,
    images: Res<Assets<Image>>,
    placed: Option<Res<PlacedChat>>,
    mut tiles: Query<(&VideoTile, &mut Transform), With<Mesh3d>>,
) {
    let chat = placed.map_or_else(layout::ChatLayout::design, |placed| placed.0);
    let stage = chat.stage;
    let centre = layout::fitted(&stage, chat.scale).translation;
    let cells = cells(slots.0.len(), stage.world);
    for (tile, mut transform) in &mut tiles {
        let Some(cell) = slots
            .video_index(&tile.track_id)
            .and_then(|index| cells.get(index))
        else {
            continue;
        };
        let aspect = images
            .get(&tile.image)
            .map(Image::size_f32)
            .filter(|size| size.x > 0.0 && size.y > 0.0)
            .map_or(1.0, |size| size.x / size.y);
        let size = fit(aspect, cell.size()) * chat.scale;
        let wanted = Transform {
            translation: centre + (cell.center() * chat.scale).extend(0.0),
            scale: size.extend(1.0),
            ..default()
        };
        if *transform != wanted {
            *transform = wanted;
        }
    }
}

/// The picture size a tile's material was last refreshed for, and whether it owes one more
/// refresh.
#[derive(Component, Debug, Default)]
struct ShownSize {
    size: UVec2,
    again: bool,
}

/// Marks a tile's material changed when its picture changes size.
///
/// A resized image gets a new GPU texture, but a material's bind group keeps the texture it was
/// built with until the material itself changes, so the quad would stay on the black
/// placeholder. The render world may prepare the material before the image in the same frame,
/// so the material is touched again the frame after.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn refresh_resized(
    images: Res<Assets<Image>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut tiles: Query<(
        &VideoTile,
        &MeshMaterial3d<StandardMaterial>,
        &mut ShownSize,
    )>,
) {
    for (tile, material, mut shown) in &mut tiles {
        let size = images.get(&tile.image).map_or(UVec2::ZERO, Image::size);
        let resized = shown.size != size;
        if resized || shown.again {
            // Only a mutable borrow of the asset counts as a change.
            if let Some(touched) = materials.get_mut(&material.0) {
                touched.into_inner();
            }
        }
        if resized {
            shown.size = size;
        }
        shown.again = resized;
    }
}

/// Shows the tiles in the scene. Needs `Assets<Mesh>` and `Assets<StandardMaterial>`.
#[derive(Debug, Default, Clone, Copy)]
pub struct StagePlugin;

impl Plugin for StagePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<CallMembers>()
            .init_resource::<StageSlots>()
            .add_systems(
                Update,
                (update_slots, add_quads, lay_out, refresh_resized)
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
        assert_eq!(four[0].center(), Vec2::new(-0.5, 0.25));
        assert_eq!(four[3].center(), Vec2::new(0.5, -0.25));
    }

    #[test]
    fn three_tiles_fill_a_two_by_two_grid_from_the_top_left() {
        let three = cells(3, AREA);
        assert_eq!(three.len(), 3);
        assert_eq!(three[2].center(), Vec2::new(-0.5, -0.25));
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
    fn a_cell_maps_to_pixels_from_the_top_left() {
        let pixels = UVec2::new(200, 100);
        let whole = cell_in_pixels(Rect::from_center_size(Vec2::ZERO, AREA), AREA, pixels);
        assert_eq!(whole, Rect::new(0.0, 0.0, 200.0, 100.0));
        let top_left = cells(4, AREA)[0];
        let shown = cell_in_pixels(top_left, AREA, pixels);
        assert!(shown.min.abs_diff_eq(Vec2::ZERO, 1e-4), "{shown:?}");
        assert!(
            shown.max.abs_diff_eq(Vec2::new(100.0, 50.0), 1e-4),
            "{shown:?}"
        );
    }
}
