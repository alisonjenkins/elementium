//! Looking at a message's picture larger, in a viewer over the whole window.
//!
//! A click on a picture in the timeline asks for an [`OpenImageRequested`]. The viewer opens at
//! once on the timeline's thumbnail while the uploaded file is fetched and decoded off the main
//! thread, then shows that instead. It holds the keyboard ([`FocusStop::ImageViewer`]): Left
//! and Right step through the pictures of the timeline shown, `+`, `−` and `0` zoom (Ctrl+wheel
//! too, as on a watched share), Ctrl+S saves the file, and Escape closes it. Moving to another
//! room, signing out, or the picture leaving the timeline closes it too.
//!
//! Only one full-size picture is held, and only while the viewer is open: closing it, or
//! stepping to another picture, drops the texture and abandons any fetch or decode in flight.

mod view;

use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task, futures::check_ready};
use elementium_client::{Media, MediaSize};

use crate::call::zoom::{ShareZoom, ZOOM_STEP};
use crate::client_bridge::{AuthState, BridgeSet, ClientHandle, RoomOpenState};
use crate::runtime::AsyncBridge;
use crate::ui::files::SaveFileRequested;
use crate::ui::focus::{FocusSet, FocusStop, GateStops, OpenPanels, UiFocus};
use crate::ui::media::{DecodeError, MediaState, decode_bounded};
use crate::ui::timeline::{Attachment, TimelineView};

pub use view::ImageViewerViewPlugin;

/// The longest side a picture in the viewer keeps: enough to zoom into a phone photo, and
/// inside every GPU's texture limit.
pub const VIEWER_MAX_SIDE: u32 = 4096;

/// The most memory decoding one picture for the viewer may take. A 48-megapixel photo fits.
pub const VIEWER_MAX_DECODE_BYTES: u64 = 256 * 1024 * 1024;

/// Ask to look at the picture `key` (its `mxc://` URI) of the timeline shown.
#[derive(Message, Debug, Clone, PartialEq, Eq)]
pub struct OpenImageRequested {
    pub key: String,
}

/// Ask for the viewer to close.
#[derive(Message, Debug, Clone, Copy, Default)]
pub struct CloseImageViewer;

/// Which way to step through the timeline's pictures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageStep {
    /// The picture sent before this one.
    Previous,
    /// The picture sent after this one.
    Next,
}

/// Ask for the viewer to show the timeline's picture before or after the one it shows.
#[derive(Message, Debug, Clone, Copy, PartialEq, Eq)]
pub struct StepImage(pub ImageStep);

/// Ask to save the picture the viewer shows to the downloads folder.
#[derive(Message, Debug, Clone, Copy, Default)]
pub struct SaveViewedImage;

/// One picture of the timeline, as the viewer needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    pub media: Media,
    /// Its file name, or the sender's caption.
    pub name: String,
    /// Its size as the sender gave it, when they did.
    pub size: Option<UVec2>,
}

/// The pictures of the timeline shown, oldest first.
#[must_use]
pub fn pictures(view: &TimelineView) -> Vec<Picture> {
    view.rows
        .iter()
        .filter_map(|row| match &row.attachment {
            Some(Attachment::Image {
                media,
                name,
                width,
                height,
            }) => Some(Picture {
                media: media.clone(),
                name: name.clone(),
                size: width.zip(*height).map(|(w, h)| UVec2::new(w, h)),
            }),
            _ => None,
        })
        .collect()
}

/// Where the picture `key` is among the timeline's pictures: its place counting from 1, and
/// how many there are. `None` when the timeline does not show it.
#[must_use]
pub fn place(view: &TimelineView, key: &str) -> Option<(usize, usize)> {
    let all = pictures(view);
    let index = all.iter().position(|picture| picture.media.key() == key)?;
    Some((index.saturating_add(1), all.len()))
}

/// The picture one `step` from `key`, or `None` at either end or when `key` is not shown.
#[must_use]
pub fn neighbour(view: &TimelineView, key: &str, step: ImageStep) -> Option<Picture> {
    let all = pictures(view);
    let index = all.iter().position(|picture| picture.media.key() == key)?;
    let wanted = match step {
        ImageStep::Previous => index.checked_sub(1)?,
        ImageStep::Next => index.checked_add(1)?,
    };
    all.get(wanted).cloned()
}

/// The size a picture `natural` pixels large is drawn at inside `area`: its own shape, scaled
/// down to fit, never up, so a small picture stays sharp.
#[must_use]
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
pub fn fit_within(natural: Vec2, area: Vec2) -> Vec2 {
    if natural.x <= 0.0 || natural.y <= 0.0 {
        return Vec2::ZERO;
    }
    let scale = (area.x / natural.x).min(area.y / natural.y).clamp(0.0, 1.0);
    (natural * scale).round()
}

/// The picture the viewer shows.
#[derive(Debug, Clone, PartialEq)]
pub struct Viewed {
    /// The room it was opened in.
    pub room_id: String,
    pub picture: Picture,
    /// How far in, and where.
    pub zoom: ShareZoom,
    /// The uploaded file, decoded. Until it is ready the viewer shows the timeline's thumbnail.
    pub full: MediaState,
}

/// The viewer: open on one picture, or closed.
#[derive(Resource, Default)]
pub struct ImageViewer {
    viewed: Option<Viewed>,
    /// Bumped for each picture asked for, so a late fetch for an earlier one is dropped.
    generation: u64,
    decoding: Option<(u64, Task<Result<Image, DecodeError>>)>,
}

impl ImageViewer {
    /// The picture shown, or `None` while the viewer is closed.
    #[must_use]
    pub const fn viewed(&self) -> Option<&Viewed> {
        self.viewed.as_ref()
    }

    /// Whether the viewer is open.
    #[must_use]
    pub const fn is_open(&self) -> bool {
        self.viewed.is_some()
    }

    /// Show the picture at `zoom`. Does nothing while closed.
    pub fn set_zoom(&mut self, zoom: ShareZoom) {
        if let Some(shown) = self.viewed.as_mut()
            && shown.zoom != zoom
        {
            shown.zoom = zoom;
        }
    }

    fn close(&mut self) {
        self.viewed = None;
        self.decoding = None;
        self.generation = self.generation.wrapping_add(1);
    }
}

/// The viewer's logic. No rendering.
#[derive(Debug, Default, Clone, Copy)]
pub struct ImageViewerPlugin;

impl Plugin for ImageViewerPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<OpenImageRequested>()
            .add_message::<CloseImageViewer>()
            .add_message::<StepImage>()
            .add_message::<SaveViewedImage>()
            .add_message::<SaveFileRequested>()
            .init_resource::<ImageViewer>()
            .add_systems(
                Update,
                (
                    (escape_closes, close_viewer, open_viewer)
                        .chain()
                        .after(BridgeSet)
                        .before(FocusSet),
                    (viewer_keys, step_viewer, save_viewed)
                        .chain()
                        .after(FocusSet),
                    finish_decoding.run_if(resource_exists::<Assets<Image>>),
                ),
            );
    }
}

fn release_focus(panels: &mut OpenPanels, focus: &mut UiFocus, input: &mut InputFocus) {
    panels.image_viewer = false;
    if focus.stop == FocusStop::ImageViewer {
        focus.stop = FocusStop::Timeline;
        input.clear();
    }
}

/// Escape closes the viewer. It takes the key so the focus model does not also act on it.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn escape_closes(
    keys: Option<ResMut<ButtonInput<KeyCode>>>,
    viewer: Res<ImageViewer>,
    mut close: MessageWriter<CloseImageViewer>,
) {
    let Some(mut keys) = keys else {
        return;
    };
    if viewer.is_open() && keys.clear_just_pressed(KeyCode::Escape) {
        close.write(CloseImageViewer);
    }
}

/// A close, the session ending, another room, or the picture leaving the timeline each close
/// the viewer.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value, clippy::too_many_arguments)]
#[tracing::instrument(name = "image_viewer.close", skip_all)]
fn close_viewer(
    mut closes: MessageReader<CloseImageViewer>,
    auth: Res<AuthState>,
    open: Res<RoomOpenState>,
    view: Res<TimelineView>,
    mut viewer: ResMut<ImageViewer>,
    mut panels: ResMut<OpenPanels>,
    mut focus: ResMut<UiFocus>,
    mut input: ResMut<InputFocus>,
) {
    let asked = closes.read().count() > 0;
    let Some(shown) = viewer.viewed() else {
        if panels.image_viewer {
            release_focus(&mut panels, &mut focus, &mut input);
        }
        return;
    };
    let signed_in = matches!(*auth, AuthState::SignedIn(_));
    let same_room = matches!(&*open, RoomOpenState::Open(room) if room.room_id == shown.room_id);
    let still_shown = place(&view, shown.picture.media.key()).is_some();
    if asked || !signed_in || !same_room || !still_shown {
        tracing::debug!(
            asked,
            signed_in,
            same_room,
            still_shown,
            "closing the image viewer"
        );
        viewer.close();
        release_focus(&mut panels, &mut focus, &mut input);
    }
}

/// Fetch and decode the uploaded file behind the picture shown, dropping any earlier one.
fn load(viewer: &mut ImageViewer, client: &ClientHandle, bridge: &AsyncBridge) {
    let Some(shown) = viewer.viewed.as_mut() else {
        return;
    };
    viewer.generation = viewer.generation.wrapping_add(1);
    viewer.decoding = None;
    shown.full = MediaState::Loading;
    let generation = viewer.generation;
    let key = shown.picture.media.key().to_owned();
    let fetch = client
        .port()
        .fetch_media(shown.picture.media.clone(), MediaSize::Full);
    bridge.spawn(fetch, move |result, world: &mut World| {
        let mut viewer = world.resource_mut::<ImageViewer>();
        if viewer.generation != generation || viewer.viewed.is_none() {
            return;
        }
        match result {
            Ok(bytes) => {
                let task = AsyncComputeTaskPool::get().spawn(async move {
                    let decoded = decode_bounded(&bytes, VIEWER_MAX_SIDE, VIEWER_MAX_DECODE_BYTES);
                    // The pool is off the UI thread; wake it to show the result.
                    elementium_platform::ui_wake::request();
                    decoded
                });
                viewer.decoding = Some((generation, task));
            }
            Err(error) => {
                tracing::warn!(%key, %error, cause = ?std::error::Error::source(&error), "full-size picture not fetched");
                if let Some(shown) = viewer.viewed.as_mut() {
                    shown.full = MediaState::Failed;
                }
            }
        }
    });
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value, clippy::too_many_arguments)]
#[tracing::instrument(name = "image_viewer.open", skip_all)]
fn open_viewer(
    mut requests: MessageReader<OpenImageRequested>,
    open: Res<RoomOpenState>,
    view: Res<TimelineView>,
    client: Res<ClientHandle>,
    bridge: Res<AsyncBridge>,
    mut viewer: ResMut<ImageViewer>,
    mut panels: ResMut<OpenPanels>,
    mut focus: ResMut<UiFocus>,
    mut input: ResMut<InputFocus>,
) {
    let Some(request) = requests.read().last() else {
        return;
    };
    let RoomOpenState::Open(room) = &*open else {
        return;
    };
    if panels.gate != GateStops::Open
        || panels.create_room
        || panels.start_dm
        || panels.room_switcher
        || panels.device_picker
        || panels.sign_out
        || panels.delete_confirm
        || panels.emoji_picker
    {
        return;
    }
    let Some(picture) = pictures(&view)
        .into_iter()
        .find(|picture| picture.media.key() == request.key)
    else {
        tracing::warn!("asked to view a picture the timeline does not show");
        return;
    };
    viewer.viewed = Some(Viewed {
        room_id: room.room_id.clone(),
        picture,
        zoom: ShareZoom::FIT,
        full: MediaState::Loading,
    });
    load(&mut viewer, &client, &bridge);
    panels.image_viewer = true;
    focus.stop = FocusStop::ImageViewer;
    input.clear();
}

fn ctrl(keys: &ButtonInput<KeyCode>) -> bool {
    keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight])
}

/// The viewer's keys, while it has the keyboard.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn viewer_keys(
    keys: Option<Res<ButtonInput<KeyCode>>>,
    focus: Res<UiFocus>,
    mut viewer: ResMut<ImageViewer>,
    mut steps: MessageWriter<StepImage>,
    mut saves: MessageWriter<SaveViewedImage>,
) {
    let Some(keys) = keys else {
        return;
    };
    if focus.stop != FocusStop::ImageViewer {
        return;
    }
    let Some(zoom) = viewer.viewed().map(|shown| shown.zoom) else {
        return;
    };
    if keys.just_pressed(KeyCode::ArrowLeft) {
        steps.write(StepImage(ImageStep::Previous));
    }
    if keys.just_pressed(KeyCode::ArrowRight) {
        steps.write(StepImage(ImageStep::Next));
    }
    if ctrl(&keys) && keys.just_pressed(KeyCode::KeyS) {
        saves.write(SaveViewedImage);
    }
    let middle = Vec2::splat(0.5);
    if keys.any_just_pressed([KeyCode::Digit0, KeyCode::Numpad0]) {
        viewer.set_zoom(ShareZoom::FIT);
    } else if keys.any_just_pressed([KeyCode::Equal, KeyCode::NumpadAdd]) {
        viewer.set_zoom(zoom.zoomed(ZOOM_STEP, middle));
    } else if keys.any_just_pressed([KeyCode::Minus, KeyCode::NumpadSubtract]) {
        viewer.set_zoom(zoom.zoomed(ZOOM_STEP.recip(), middle));
    }
}

/// Moves to the picture before or after, starting fitted and fetching its full size.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn step_viewer(
    mut steps: MessageReader<StepImage>,
    view: Res<TimelineView>,
    client: Res<ClientHandle>,
    bridge: Res<AsyncBridge>,
    mut viewer: ResMut<ImageViewer>,
) {
    for StepImage(step) in steps.read() {
        let Some(shown) = viewer.viewed.as_mut() else {
            return;
        };
        let Some(next) = neighbour(&view, shown.picture.media.key(), *step) else {
            continue;
        };
        shown.picture = next;
        shown.zoom = ShareZoom::FIT;
        load(&mut viewer, &client, &bridge);
    }
}

/// Saves the shown picture as the hover bar's Save does.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn save_viewed(
    mut asks: MessageReader<SaveViewedImage>,
    viewer: Res<ImageViewer>,
    mut saves: MessageWriter<SaveFileRequested>,
) {
    if asks.read().count() == 0 {
        return;
    }
    if let Some(shown) = viewer.viewed() {
        saves.write(SaveFileRequested {
            media: shown.picture.media.clone(),
            name: shown.picture.name.clone(),
            open: false,
        });
    }
}

fn finish_decoding(mut viewer: ResMut<ImageViewer>, mut images: ResMut<Assets<Image>>) {
    let Some((generation, task)) = viewer.bypass_change_detection().decoding.as_mut() else {
        return;
    };
    let generation = *generation;
    let Some(result) = check_ready(task) else {
        return;
    };
    viewer.decoding = None;
    if viewer.generation != generation {
        return;
    }
    let state = match result {
        Ok(image) => MediaState::Ready(images.add(image)),
        Err(error) => {
            tracing::warn!(%error, "full-size picture not decoded");
            MediaState::Failed
        }
    };
    if let Some(shown) = viewer.viewed.as_mut() {
        shown.full = state;
    }
}
