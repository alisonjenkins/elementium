//! Video tiles: one per participant video track, local preview included (T109).
//!
//! The frame path is the one the T012 spike measured. The decoder, on its own thread, puts
//! each decoded RGBA frame in the track's [`FrameSlot`], replacing a frame nobody took. A
//! system on the main thread takes the newest frame, if any, and swaps it into the tile's
//! `Image`, which the renderer uploads. Nothing queues, so a render thread that falls behind
//! skips frames, and the render thread only ever waits for a pointer swap.
//!
//! [`TileRoster`] says which tracks have a tile; [`sync_tiles`] spawns and despawns tile
//! entities to match, and [`upload_frames`] feeds them. The scene places a tile's mesh and
//! binds [`VideoTile::image`] to its material.

use bevy::asset::RenderAssetUsages;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use elementium_matrixrtc::sfu_grant::SfuGrantProvider;
use elementium_platform::call_media::{
    CallMediaBackend, FrameSlot, ParticipantId, TrackId, TrackKind,
};
use elementium_types::VideoFrame;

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
    let remote = session
        .subscribed()
        .iter()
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
    pub image: Handle<Image>,
    slot: FrameSlot,
    /// Frames put in the image so far.
    pub frames_shown: u64,
}

fn rgba_image(width: u32, height: u32, data: Vec<u8>) -> Image {
    Image::new(
        Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        data,
        TextureFormat::Rgba8UnormSrgb,
        // Render world only: Bevy then moves each frame's bytes into the texture it
        // already has. With the default (main world too) it clones the whole frame on every
        // extract, a full RGBA copy per frame per tile, and keeps a second copy resident.
        // Nothing reads a tile's pixels on the CPU; its size stays readable either way.
        RenderAssetUsages::RENDER_WORLD,
    )
}

fn placeholder() -> Image {
    rgba_image(1, 1, PLACEHOLDER_RGBA.to_vec())
}

/// Whether `frame` is a picture an RGBA image can hold: no empty side, and a buffer of
/// exactly width x height x 4 bytes.
fn well_formed(frame: &VideoFrame) -> bool {
    let bytes = u64::from(frame.width)
        .checked_mul(u64::from(frame.height))
        .and_then(|pixels| pixels.checked_mul(4));
    frame.width > 0
        && frame.height > 0
        && bytes.is_some_and(|bytes| u64::try_from(frame.data.len()) == Ok(bytes))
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
        commands.spawn(VideoTile {
            track_id: track.track_id.clone(),
            kind: track.kind,
            participant: track.participant.clone(),
            image: images.add(placeholder()),
            slot: track.slot.clone(),
            frames_shown: 0,
        });
    }
}

/// Put each tile's newest frame in its image. A frame that is not a well-formed RGBA picture
/// is dropped and logged; the tile keeps its last picture.
pub fn upload_frames(mut tiles: Query<&mut VideoTile>, mut images: ResMut<Assets<Image>>) {
    for mut tile in &mut tiles {
        let Some(frame) = tile.slot.take() else {
            continue;
        };
        if !well_formed(&frame) {
            tracing::warn!(
                track_id = ?tile.track_id,
                width = frame.width,
                height = frame.height,
                len = frame.data.len(),
                "dropped a malformed video frame"
            );
            continue;
        }
        let Some(mut image) = images.get_mut(&tile.image) else {
            continue;
        };
        let (width, height) = (frame.width, frame.height);
        if image.width() == width && image.height() == height {
            image.data = Some(frame.data);
        } else {
            *image = rgba_image(width, height, frame.data);
        }
        tile.frames_shown = tile.frames_shown.saturating_add(1);
    }
}

/// Keeps tiles in step with [`TileRoster`] and feeds them frames. Needs `Assets<Image>`, so
/// the app adds the asset plugins first.
pub struct TilesPlugin;

impl Plugin for TilesPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<TileRoster>()
            .add_systems(Update, (sync_tiles, upload_frames).chain());
    }
}
