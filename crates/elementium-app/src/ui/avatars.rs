//! Room and space pictures: each fetched once as a small square, decoded off the main thread,
//! and drawn into any avatar circle that names it.
//!
//! The [`AvatarCache`] follows the room list: it asks for the avatar of every listed room it
//! has not seen and lets go of those no longer listed. A view puts a [`picture_layer`] over
//! an avatar's initial; once the picture is ready the layer shows it, covering the initial. A
//! picture that cannot be fetched or read stays [`MediaState::Failed`], so the initial stays
//! and it is not asked for again while its room is listed.

use std::collections::{HashMap, HashSet};

use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task, futures::check_ready};
use elementium_client::{Media, MediaSize};

use crate::client_bridge::{BridgeSet, ClientHandle, RoomsState};
use crate::runtime::AsyncBridge;
use crate::ui::media::{DecodeError, MediaState, decode_within};

/// The side of the square kept for an avatar: twice the largest circle one is drawn in.
pub const AVATAR_SIDE: u32 = 96;

/// Every listed room's picture, by its `mxc://` URI.
#[derive(Resource, Default)]
pub struct AvatarCache {
    entries: HashMap<String, MediaState>,
    decoding: Vec<(String, Task<Result<Image, DecodeError>>)>,
}

impl AvatarCache {
    /// Where the picture `key` is, or `None` when it has not been asked for.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&MediaState> {
        self.entries.get(key)
    }

    /// How many pictures are held or on their way.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether no picture is held or on its way.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The picture `key` when it is ready to draw.
    #[must_use]
    pub fn ready(&self, key: &str) -> Option<&Handle<Image>> {
        match self.entries.get(key) {
            Some(MediaState::Ready(handle)) => Some(handle),
            _ => None,
        }
    }
}

/// Marks a layer that shows the picture `0` (an `mxc://` URI, or empty for none) once it is
/// ready. Changing the key swaps the picture, or clears it until the new one is ready.
#[derive(Component, Debug, Clone, Default, PartialEq, Eq)]
pub struct AvatarImage(pub String);

/// A layer filling its avatar, over the initial, that shows `media` once it is ready. Put it
/// last among the avatar's children so it draws on top.
#[must_use]
pub fn picture_layer(media: Option<&Media>, radius: BorderRadius) -> impl Bundle {
    (
        Node {
            position_type: PositionType::Absolute,
            left: px(0),
            right: px(0),
            top: px(0),
            bottom: px(0),
            border_radius: radius,
            ..default()
        },
        AvatarImage(
            media
                .map(|media| media.key().to_owned())
                .unwrap_or_default(),
        ),
    )
}

/// Fetching and decoding room pictures. Needs `Assets<Image>` to finish them.
#[derive(Debug, Default, Clone, Copy)]
pub struct AvatarsPlugin;

impl Plugin for AvatarsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<AvatarCache>().add_systems(
            Update,
            (
                request_listed,
                finish_decoding.run_if(resource_exists::<Assets<Image>>),
                show_ready,
            )
                .chain()
                .after(BridgeSet),
        );
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn request_listed(
    rooms: Res<RoomsState>,
    mut cache: ResMut<AvatarCache>,
    client: Res<ClientHandle>,
    bridge: Res<AsyncBridge>,
) {
    if !rooms.is_changed() {
        return;
    }
    let listed: Vec<&Media> = rooms
        .rooms
        .iter()
        .filter_map(|room| room.avatar.as_ref())
        .collect();
    let keys: HashSet<&str> = listed.iter().map(|media| media.key()).collect();
    if cache.entries.keys().any(|key| !keys.contains(key.as_str())) {
        cache.entries.retain(|key, _| keys.contains(key.as_str()));
        cache
            .decoding
            .retain(|(key, _)| keys.contains(key.as_str()));
    }
    for media in listed {
        if cache.entries.contains_key(media.key()) {
            continue;
        }
        let key = media.key().to_owned();
        cache.entries.insert(key.clone(), MediaState::Loading);
        let fetch = client
            .port()
            .fetch_media(media.clone(), MediaSize::Square { side: AVATAR_SIDE });
        bridge.spawn(fetch, move |result, world: &mut World| {
            let mut cache = world.resource_mut::<AvatarCache>();
            if cache.entries.get(&key) != Some(&MediaState::Loading) {
                return;
            }
            match result {
                Ok(bytes) => {
                    let task = AsyncComputeTaskPool::get()
                        .spawn(async move { decode_within(&bytes, AVATAR_SIDE) });
                    cache.decoding.push((key, task));
                }
                Err(error) => {
                    tracing::warn!(%key, %error, "avatar not fetched");
                    cache.entries.insert(key, MediaState::Failed);
                }
            }
        });
    }
}

fn finish_decoding(mut cache: ResMut<AvatarCache>, mut images: ResMut<Assets<Image>>) {
    if cache.decoding.is_empty() {
        return;
    }
    let mut finished = Vec::new();
    cache
        .bypass_change_detection()
        .decoding
        .retain_mut(|(key, task)| {
            check_ready(task).is_none_or(|result| {
                finished.push((key.clone(), result));
                false
            })
        });
    for (key, result) in finished {
        let state = match result {
            Ok(image) => MediaState::Ready(images.add(image)),
            Err(error) => {
                tracing::warn!(%key, %error, "avatar not decoded");
                MediaState::Failed
            }
        };
        cache.entries.insert(key, state);
    }
}

/// Shows each layer's picture once it is ready, and clears a layer whose key changed.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_ready(
    mut commands: Commands,
    cache: Res<AvatarCache>,
    changed: Query<(), Changed<AvatarImage>>,
    layers: Query<(Entity, &AvatarImage, Option<&ImageNode>)>,
) {
    if !cache.is_changed() && changed.is_empty() {
        return;
    }
    for (layer, AvatarImage(key), shown) in &layers {
        match (cache.ready(key), shown) {
            (Some(handle), Some(shown)) if shown.image == *handle => {}
            (Some(handle), _) => {
                commands
                    .entity(layer)
                    .insert(ImageNode::new(handle.clone()));
            }
            (None, Some(_)) => {
                commands.entity(layer).remove::<ImageNode>();
            }
            (None, None) => {}
        }
    }
}
