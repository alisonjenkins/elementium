//! Video tiles: one per participant video track, local preview included (T109).
//!
//! The frame path is the one the T012 spike measured. The decoder, on its own thread, puts
//! each decoded picture (I420, as it decoded it) in the track's [`FrameSlot`], replacing a
//! picture nobody took. A system on the main thread takes the newest one, if any, and moves
//! its buffer into the tile's `Image`, which the renderer uploads; the tile's material
//! converts it to RGB on the GPU (see [`super::picture`]). Nothing queues, so a render thread that falls behind
//! skips frames, and the render thread only ever waits for a pointer swap.
//!
//! [`TileRoster`] says which tracks have a tile; [`sync_tiles`] spawns and despawns tile
//! entities to match, and [`upload_frames`] feeds them. The scene places a tile's mesh and
//! binds [`VideoTile::image`] to its material.

use bevy::prelude::*;
use elementium_matrixrtc::sfu_grant::SfuGrantProvider;
use elementium_platform::call_media::{
    CallMediaBackend, FrameSlot, ParticipantId, TrackId, TrackKind,
};

use super::picture::{self, PictureLayout};
use super::session::{CallSession, MembershipPort};

/// What a tile shows before its first frame arrives.
const PLACEHOLDER_RGBA: [u8; 4] = [0, 0, 0, 255];

/// A video track that should have a tile.
#[derive(Debug, Clone)]
pub struct TileTrack {
    pub track_id: TrackId,
    pub kind: TrackKind,
    /// `None` for the local preview.
    pub participant: Option<ParticipantId>,
    pub slot: FrameSlot,
}

/// The tracks that have a tile, local preview first.
#[derive(Resource, Debug, Default)]
pub struct TileRoster(Vec<TileTrack>);

impl TileRoster {
    /// Replace the roster. Bevy sees the resource as changed only when this runs, so call it
    /// when the session's tracks change, not every frame.
    pub fn set(&mut self, tracks: Vec<TileTrack>) {
        self.0 = tracks;
    }

    #[must_use]
    pub fn tracks(&self) -> &[TileTrack] {
        &self.0
    }

    /// Whether `tracks` is the roster already: same tracks, in order, on the same slots.
    #[must_use]
    pub fn matches(&self, tracks: &[TileTrack]) -> bool {
        self.0.len() == tracks.len()
            && self.0.iter().zip(tracks).all(|(a, b)| {
                a.track_id == b.track_id
                    && a.kind == b.kind
                    && a.participant == b.participant
                    && a.slot.is_same_slot(&b.slot)
            })
    }
}

const fn is_video(kind: TrackKind) -> bool {
    matches!(kind, TrackKind::Camera | TrackKind::Screen)
}

/// The session's video tracks that have a frame slot: published ones first, then subscribed.
///
/// A remote camera turned off is left out, so its owner shows as an avatar rather than as the
/// last frame the camera sent.
#[must_use]
pub fn tracks_of<M, G, S>(session: &CallSession<M, G, S>) -> Vec<TileTrack>
where
    M: CallMediaBackend,
    G: SfuGrantProvider,
    S: MembershipPort,
{
    let local = session
        .published()
        .iter()
        .map(|(kind, id)| (None, *kind, id));
    let cameras_on = session.camera_senders();
    let remote = session
        .subscribed()
        .iter()
        .filter(|(who, kind, _)| {
            *kind != TrackKind::Camera || cameras_on.as_ref().is_none_or(|on| on.contains(who))
        })
        .map(|(who, kind, id)| (Some(who.clone()), *kind, id));
    local
        .chain(remote)
        .filter(|(_, kind, _)| is_video(*kind))
        .filter_map(|(participant, kind, id)| {
            Some(TileTrack {
                track_id: id.clone(),
                kind,
                participant,
                slot: session.frame_slot(id)?,
            })
        })
        .collect()
}

/// One tile. The entity exists exactly as long as its track is in the roster.
#[derive(Component, Debug)]
pub struct VideoTile {
    pub track_id: TrackId,
    pub kind: TrackKind,
    pub participant: Option<ParticipantId>,
    /// The picture's bytes, laid out as [`VideoTile::layout`] says. Draw it with
    /// [`super::picture::TileMaterial`]; it is not an RGB image.
    pub image: Handle<Image>,
    /// How the bytes in `image` are laid out, for the material.
    pub layout: PictureLayout,
    slot: FrameSlot,
    /// Frames put in the image so far.
    pub frames_shown: u64,
}

impl VideoTile {
    /// The picture's size in pixels.
    #[must_use]
    pub const fn size(&self) -> UVec2 {
        UVec2::new(self.layout.width, self.layout.height)
    }

    /// Width over height, or 1 before the first picture.
    #[must_use]
    pub fn aspect(&self) -> f32 {
        let size = self.size().as_vec2();
        if size.x > 0.0 && size.y > 0.0 {
            size.x / size.y
        } else {
            1.0
        }
    }
}

/// Spawn a tile for each roster track without one and despawn tiles whose track left.
// Bevy system parameters are passed by value; the scheduler fixes that signature.
#[allow(clippy::needless_pass_by_value)]
pub fn sync_tiles(
    roster: Res<TileRoster>,
    mut tiles: Query<(Entity, &mut VideoTile)>,
    mut images: ResMut<Assets<Image>>,
    mut commands: Commands,
) {
    if !roster.is_changed() {
        return;
    }
    for (entity, tile) in &tiles {
        if !roster.tracks().iter().any(|t| t.track_id == tile.track_id) {
            tracing::info!(track_id = ?tile.track_id, "video tile removed");
            // A frame left waiting would flash on the tile if the track came back.
            drop(tile.slot.take());
            commands.entity(entity).despawn();
        }
    }
    for track in roster.tracks() {
        // A reconnect can hand out the same track id with a new slot; the old one is dead.
        if let Some((_, mut tile)) = tiles
            .iter_mut()
            .find(|(_, tile)| tile.track_id == track.track_id)
        {
            if !tile.slot.is_same_slot(&track.slot) {
                tile.slot = track.slot.clone();
            }
            continue;
        }
        tracing::info!(
            track_id = ?track.track_id,
            kind = ?track.kind,
            local = track.participant.is_none(),
            "video tile added"
        );
        let shown = picture::solid(PLACEHOLDER_RGBA);
        let layout = shown.layout;
        commands.spawn(VideoTile {
            track_id: track.track_id.clone(),
            kind: track.kind,
            participant: track.participant.clone(),
            image: images.add(picture::image(shown)),
            layout,
            slot: track.slot.clone(),
            frames_shown: 0,
        });
    }
}

/// Put each tile's newest picture in its image. A picture that is malformed or too large is
/// dropped and logged; the tile keeps its last picture.
pub fn upload_frames(mut tiles: Query<&mut VideoTile>, mut images: ResMut<Assets<Image>>) {
    for mut tile in &mut tiles {
        let Some(frame) = tile.slot.take() else {
            continue;
        };
        let (width, height) = (frame.width(), frame.height());
        let upload = match picture::upload(frame) {
            Ok(upload) => upload,
            Err(reason) => {
                tracing::warn!(
                    track_id = ?tile.track_id,
                    width,
                    height,
                    %reason,
                    "dropped a video frame"
                );
                continue;
            }
        };
        let Some(mut image) = images.get_mut(&tile.image) else {
            continue;
        };
        let layout = upload.layout;
        picture::replace(&mut image, upload);
        if tile.layout != layout {
            tile.layout = layout;
        }
        tile.frames_shown = tile.frames_shown.saturating_add(1);
    }
}

/// Tell each tile's decoder whether its pictures can be seen.
///
/// A decoder that only feeds a tile (the sharer's own OBS preview) can then rest while the
/// window is hidden or the tile is not shown. Runs every update; a hidden window still updates now and then, and each picture a
/// resting decoder still puts wakes one.
pub fn report_watched(tiles: Query<(&VideoTile, Option<&InheritedVisibility>)>) {
    let window_shown = bevy::winit::any_window_shown();
    for (tile, visibility) in &tiles {
        tile.slot.set_watched(watched(window_shown, visibility));
    }
}

/// A tile's pictures can be seen when the window is shown and the tile is not hidden. A tile
/// not yet placed in the scene has no visibility of its own and counts as seen.
fn watched(window_shown: bool, visibility: Option<&InheritedVisibility>) -> bool {
    window_shown && visibility.is_none_or(|visibility| visibility.get())
}

/// Keeps tiles in step with [`TileRoster`] and feeds them frames. Needs `Assets<Image>`, so
/// the app adds the asset plugins first.
pub struct TilesPlugin;

impl Plugin for TilesPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<TileRoster>()
            .add_systems(Update, (sync_tiles, upload_frames, report_watched).chain());
    }
}

#[cfg(test)]
mod tests {
    use bevy::prelude::InheritedVisibility;

    use super::watched;

    #[test]
    fn a_tile_is_watched_only_while_the_window_is_shown_and_the_tile_is_visible() {
        assert!(
            watched(true, None),
            "a tile not yet in the scene counts as seen"
        );
        assert!(watched(true, Some(&InheritedVisibility::VISIBLE)));
        assert!(!watched(true, Some(&InheritedVisibility::HIDDEN)));
        assert!(!watched(false, None), "a hidden window shows nothing");
        assert!(!watched(false, Some(&InheritedVisibility::VISIBLE)));
    }
}
