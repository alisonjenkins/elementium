//! Pasting a picture into the composer, as Discord and Slack do.
//!
//! Ctrl+V (Cmd+V, or Shift+Insert) in the composer reads the clipboard through
//! [`ClipboardImages`]. When it holds a picture, such as a screenshot, the picture becomes the
//! [`PendingAttachment`]: a preview above the field, with its name and size. Enter sends it
//! through the same upload as the Attach button, then sends whatever was typed as its own
//! message. Escape, or the preview's close button, drops it, and so does opening another room.
//! A clipboard holding only text attaches nothing, and the field pastes the text as usual.
//!
//! The desktop reads the clipboard with `arboard` (pure Rust: the Wayland data-control
//! protocol, or X11) on a blocking thread, since a large screenshot takes a moment to decode
//! and re-encode as PNG. The browser asks the page's async Clipboard API for an image.

use std::sync::Arc;

use bevy::asset::RenderAssetUsages;
use bevy::prelude::*;
use elementium_platform::BoxFuture;

use crate::client_bridge::{BridgeSet, OutgoingState, RoomOpenState};
use crate::client_port::ClientPortError;
use crate::runtime::AsyncBridge;
use crate::ui::attach::MAX_ATTACH_BYTES;
use crate::ui::composer::{ComposerInput, SubmitComposer, compose};
use crate::ui::edit::EditDraft;
use crate::ui::focus::{FocusSet, FocusStop, UiFocus};
use crate::ui::reply::ReplyDraft;
use crate::ui::timeline::format_size;

/// The preview's longest side, in pixels. Small, so a pasted 4K screenshot does not keep a
/// full-size texture around while it waits to be sent.
pub const PREVIEW_SIDE: u32 = 240;

/// What a picture read from the clipboard is called: Discord's and Slack's name for it.
const DEFAULT_NAME: &str = "image.png";

/// A picture taken off the clipboard, ready to upload.
#[derive(Clone)]
pub struct PastedImage {
    pub filename: String,
    /// The file to upload: PNG for the desktop's clipboard pixels, the original file in the
    /// browser.
    pub bytes: Vec<u8>,
    /// A small copy to show before sending; `None` when the bytes do not decode here.
    pub preview: Option<Image>,
}

impl std::fmt::Debug for PastedImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PastedImage")
            .field("filename", &self.filename)
            .field("bytes", &self.bytes.len())
            .field("preview", &self.preview.as_ref().map(Image::size))
            .finish()
    }
}

/// A pasted picture waiting above the composer for Enter.
#[derive(Debug, Clone)]
pub struct Attachment {
    /// The room it was pasted in; it goes nowhere else.
    pub room_id: String,
    pub image: PastedImage,
    /// Handed to the client and not yet accepted or refused.
    pub sending: bool,
}

/// The picture the composer's next send carries, if any.
#[derive(Resource, Debug, Default)]
pub struct PendingAttachment(pub Option<Attachment>);

/// A paste that found a picture, or why the picture cannot be attached.
#[derive(Message, Debug)]
pub struct ImagePasted(pub Result<PastedImage, ClientPortError>);

/// Ask to drop the pasted picture: the preview's close button.
#[derive(Message, Debug, Clone, Copy, Default)]
pub struct RemoveAttachment;

/// Reads a picture off the clipboard: `Ok(None)` when it holds none. Tests swap in a
/// stand-in.
type ReadClipboard =
    dyn Fn() -> BoxFuture<'static, Result<Option<PastedImage>, ClientPortError>> + Send + Sync;

/// Where pasted pictures come from: the system clipboard unless a test says otherwise.
#[derive(Resource, Clone)]
pub struct ClipboardImages(Arc<ReadClipboard>);

impl ClipboardImages {
    pub fn new(
        read: impl Fn() -> BoxFuture<'static, Result<Option<PastedImage>, ClientPortError>>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self(Arc::new(read))
    }

    fn read(&self) -> BoxFuture<'static, Result<Option<PastedImage>, ClientPortError>> {
        (self.0)()
    }
}

impl Default for ClipboardImages {
    fn default() -> Self {
        Self::new(|| Box::pin(read_clipboard()))
    }
}

/// Whether a clipboard read is under way; a second Ctrl+V meanwhile is ignored.
#[derive(Resource, Debug, Default)]
struct Reading(bool);

fn failed(error: impl std::error::Error + Send + Sync + 'static) -> ClientPortError {
    ClientPortError::Failed {
        operation: "Pasting a picture",
        source: Box::new(error),
    }
}

fn too_large(filename: &str, limit: u64) -> ClientPortError {
    ClientPortError::FileTooLarge {
        filename: filename.to_owned(),
        limit_mib: limit / (1024 * 1024),
    }
}

/// Clipboard pixels (packed RGBA, row by row) as a PNG to upload, with a preview.
///
/// # Errors
/// [`ClientPortError::Failed`] when `rgba` does not fill `width` by `height`, or the PNG
/// cannot be written; [`ClientPortError::FileTooLarge`] when the PNG is over `limit` bytes.
pub fn from_rgba(
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    limit: u64,
) -> Result<PastedImage, ClientPortError> {
    use image::ImageEncoder;
    use image::codecs::png::{CompressionType, FilterType, PngEncoder};

    let pixels = image::RgbaImage::from_raw(width, height, rgba).ok_or_else(|| {
        failed(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "the clipboard's pixels do not fill the picture",
        ))
    })?;
    let mut bytes = Vec::new();
    // Fast: a screenshot is mostly flat colour and still packs well, and the user is waiting.
    PngEncoder::new_with_quality(&mut bytes, CompressionType::Fast, FilterType::Adaptive)
        .write_image(&pixels, width, height, image::ExtendedColorType::Rgba8)
        .map_err(failed)?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > limit {
        return Err(too_large(DEFAULT_NAME, limit));
    }
    let preview = image::DynamicImage::ImageRgba8(pixels).thumbnail(PREVIEW_SIDE, PREVIEW_SIDE);
    Ok(PastedImage {
        filename: DEFAULT_NAME.to_owned(),
        bytes,
        preview: Some(Image::from_dynamic(
            preview,
            true,
            RenderAssetUsages::RENDER_WORLD,
        )),
    })
}

/// A picture file pasted in the browser, as it is, with a preview when it decodes.
///
/// # Errors
/// [`ClientPortError::FileTooLarge`] when `bytes` is over `limit`.
pub fn from_file(name: &str, bytes: Vec<u8>, limit: u64) -> Result<PastedImage, ClientPortError> {
    let filename = if name.is_empty() { DEFAULT_NAME } else { name };
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > limit {
        return Err(too_large(filename, limit));
    }
    let preview = crate::ui::media::decode_within(&bytes, PREVIEW_SIDE).ok();
    Ok(PastedImage {
        filename: filename.to_owned(),
        bytes,
        preview,
    })
}

/// The preview's line: the file's name, its size, and the keys that act on it.
#[must_use]
pub fn attachment_label(image: &PastedImage) -> String {
    let size = u64::try_from(image.bytes.len()).unwrap_or(u64::MAX);
    format!(
        "{} \u{b7} {} \u{b7} Enter to send, Esc to remove",
        image.filename,
        format_size(size)
    )
}

/// The system clipboard's picture, read on a blocking thread.
#[cfg(not(target_arch = "wasm32"))]
async fn read_clipboard() -> Result<Option<PastedImage>, ClientPortError> {
    tokio::task::spawn_blocking(read_system_clipboard)
        .await
        .map_err(failed)?
}

#[cfg(not(target_arch = "wasm32"))]
#[tracing::instrument(name = "paste.read_clipboard", skip_all)]
fn read_system_clipboard() -> Result<Option<PastedImage>, ClientPortError> {
    let mut clipboard = arboard::Clipboard::new().map_err(failed)?;
    let image = match clipboard.get_image() {
        Ok(image) => image,
        // Text, files, or nothing: not a picture.
        Err(arboard::Error::ContentNotAvailable) => return Ok(None),
        Err(error) => return Err(failed(error)),
    };
    let width = u32::try_from(image.width).map_err(failed)?;
    let height = u32::try_from(image.height).map_err(failed)?;
    tracing::debug!(width, height, "picture on the clipboard");
    from_rgba(width, height, image.bytes.into_owned(), MAX_ATTACH_BYTES).map(Some)
}

/// The page's clipboard picture, through the async Clipboard API. The browser may ask the
/// user first; a refusal attaches nothing.
#[cfg(target_arch = "wasm32")]
async fn read_clipboard() -> Result<Option<PastedImage>, ClientPortError> {
    use wasm_bindgen::JsCast;
    use wasm_bindgen_futures::JsFuture;

    #[allow(clippy::needless_pass_by_value, reason = "used with map_err")]
    fn js_failed(value: wasm_bindgen::JsValue) -> ClientPortError {
        failed(std::io::Error::other(format!("{value:?}")))
    }

    let Some(window) = web_sys::window() else {
        return Ok(None);
    };
    let Ok(items) = JsFuture::from(window.navigator().clipboard().read()).await else {
        tracing::debug!("the page may not read the clipboard");
        return Ok(None);
    };
    let Ok(items) = items.dyn_into::<js_sys::Array>() else {
        return Ok(None);
    };
    for item in items.iter() {
        let Ok(item) = item.dyn_into::<web_sys::ClipboardItem>() else {
            continue;
        };
        let Some(kind) = item
            .types()
            .iter()
            .filter_map(|kind| kind.as_string())
            .find(|kind| kind.starts_with("image/"))
        else {
            continue;
        };
        let blob = JsFuture::from(item.get_type(&kind))
            .await
            .map_err(js_failed)?
            .dyn_into::<web_sys::Blob>()
            .map_err(js_failed)?;
        let name = format!("image.{}", extension(&kind));
        if blob.size() > 104_857_600.0 {
            return Err(too_large(&name, MAX_ATTACH_BYTES));
        }
        let buffer = JsFuture::from(blob.array_buffer())
            .await
            .map_err(js_failed)?;
        let bytes = js_sys::Uint8Array::new(&buffer).to_vec();
        return from_file(&name, bytes, MAX_ATTACH_BYTES).map(Some);
    }
    Ok(None)
}

/// The file extension for a picture's media type, such as "png" for `image/png`.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
fn extension(kind: &str) -> &str {
    match kind {
        "image/jpeg" => "jpg",
        "image/svg+xml" => "svg",
        other => other.strip_prefix("image/").unwrap_or("png"),
    }
}

/// Reading pasted pictures and carrying them to the send. No rendering.
#[derive(Debug, Default, Clone, Copy)]
pub struct PastePlugin;

impl Plugin for PastePlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<ImagePasted>()
            .add_message::<RemoveAttachment>()
            .add_message::<SubmitComposer>()
            .init_resource::<PendingAttachment>()
            .init_resource::<ClipboardImages>()
            .init_resource::<Reading>()
            .add_systems(
                Update,
                (
                    paste_keys.run_if(resource_exists::<ButtonInput<KeyCode>>),
                    take_pasted,
                    escape_removes.run_if(resource_exists::<ButtonInput<KeyCode>>),
                    remove_requested,
                    drop_in_another_room,
                    follow_the_send,
                )
                    .chain()
                    .after(BridgeSet)
                    .before(FocusSet),
            );
    }
}

/// Ctrl+V, Cmd+V or Shift+Insert. Alt is left out: Ctrl+Alt+Shift+V verifies the device.
fn paste_chord(keys: &ButtonInput<KeyCode>) -> bool {
    let held = |left, right| keys.pressed(left) || keys.pressed(right);
    if held(KeyCode::AltLeft, KeyCode::AltRight) {
        return false;
    }
    let command = held(KeyCode::ControlLeft, KeyCode::ControlRight)
        || held(KeyCode::SuperLeft, KeyCode::SuperRight);
    (command && keys.just_pressed(KeyCode::KeyV))
        || (held(KeyCode::ShiftLeft, KeyCode::ShiftRight) && keys.just_pressed(KeyCode::Insert))
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
#[tracing::instrument(name = "paste.keys", skip_all)]
fn paste_keys(
    keys: Res<ButtonInput<KeyCode>>,
    focus: Res<UiFocus>,
    room: Res<RoomOpenState>,
    source: Res<ClipboardImages>,
    mut reading: ResMut<Reading>,
    bridge: Res<AsyncBridge>,
) {
    if focus.stop != FocusStop::Composer
        || reading.0
        || !matches!(*room, RoomOpenState::Open(_))
        || !paste_chord(&keys)
    {
        return;
    }
    reading.0 = true;
    bridge.spawn(source.read(), |result, world: &mut World| {
        world.resource_mut::<Reading>().0 = false;
        match result {
            Ok(Some(image)) => {
                world.write_message(ImagePasted(Ok(image)));
            }
            Ok(None) => tracing::debug!("no picture on the clipboard"),
            // Said under the field: the user pasted a picture and it will not go.
            Err(error @ ClientPortError::FileTooLarge { .. }) => {
                world.write_message(ImagePasted(Err(error)));
            }
            // Every text paste reads the clipboard too, so a clipboard that cannot be read
            // is logged, not shown.
            Err(error) => {
                tracing::warn!(%error, cause = ?std::error::Error::source(&error), "clipboard not read");
            }
        }
    });
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn take_pasted(
    mut pasted: MessageReader<ImagePasted>,
    room: Res<RoomOpenState>,
    mut pending: ResMut<PendingAttachment>,
    mut outgoing: ResMut<OutgoingState>,
) {
    for ImagePasted(result) in pasted.read() {
        let RoomOpenState::Open(room) = &*room else {
            continue;
        };
        // A picture being sent stays until the server answers.
        if pending
            .0
            .as_ref()
            .is_some_and(|attachment| attachment.sending)
        {
            continue;
        }
        match result {
            Ok(image) => {
                tracing::debug!(bytes = image.bytes.len(), "picture attached");
                outgoing.error = None;
                pending.0 = Some(Attachment {
                    room_id: room.room_id.clone(),
                    image: image.clone(),
                    sending: false,
                });
            }
            Err(error) => {
                tracing::warn!(%error, "picture not attached");
                outgoing.error = Some(clone_error(error));
            }
        }
    }
}

/// `ClientPortError` holds a boxed source and is not `Clone`; keep what the user is shown.
fn clone_error(error: &ClientPortError) -> ClientPortError {
    match error {
        ClientPortError::FileTooLarge {
            filename,
            limit_mib,
        } => ClientPortError::FileTooLarge {
            filename: filename.clone(),
            limit_mib: *limit_mib,
        },
        other => failed(std::io::Error::other(other.to_string())),
    }
}

/// Escape in the composer drops the picture and stays in the composer. A reply or an edit
/// being written goes first, so Escape undoes the latest thing on top of the field.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn escape_removes(
    mut keys: ResMut<ButtonInput<KeyCode>>,
    focus: Res<UiFocus>,
    reply: Option<Res<ReplyDraft>>,
    edit: Option<Res<EditDraft>>,
    mut pending: ResMut<PendingAttachment>,
) {
    let removable = pending
        .0
        .as_ref()
        .is_some_and(|attachment| !attachment.sending);
    let drafting =
        reply.is_some_and(|draft| draft.0.is_some()) || edit.is_some_and(|draft| draft.0.is_some());
    if removable
        && !drafting
        && focus.stop == FocusStop::Composer
        && keys.clear_just_pressed(KeyCode::Escape)
    {
        pending.0 = None;
    }
}

fn remove_requested(
    mut removes: MessageReader<RemoveAttachment>,
    mut pending: ResMut<PendingAttachment>,
) {
    if removes.read().count() > 0
        && pending
            .0
            .as_ref()
            .is_some_and(|attachment| !attachment.sending)
    {
        pending.0 = None;
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn drop_in_another_room(room: Res<RoomOpenState>, mut pending: ResMut<PendingAttachment>) {
    let Some(attachment) = &pending.0 else {
        return;
    };
    let same = matches!(&*room, RoomOpenState::Open(open) if open.room_id == attachment.room_id);
    if !same {
        pending.0 = None;
    }
}

/// Once the server takes the picture, drop it and send the typed text after it. A refusal
/// keeps both, to try again.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn follow_the_send(
    outgoing: Res<OutgoingState>,
    mut pending: ResMut<PendingAttachment>,
    mut seen: Local<u64>,
    inputs: Query<&bevy::text::EditableText, With<ComposerInput>>,
    mut submit: MessageWriter<SubmitComposer>,
) {
    let sending = pending
        .0
        .as_ref()
        .is_some_and(|attachment| attachment.sending);
    if outgoing.files_sent != *seen {
        *seen = outgoing.files_sent;
        if sending {
            pending.0 = None;
            let typed = inputs
                .iter()
                .next()
                .and_then(|input| compose(&input.value().to_string()));
            if typed.is_some() {
                submit.write(SubmitComposer);
            }
        }
        return;
    }
    if sending
        && !outgoing.in_flight
        && outgoing.error.is_some()
        && let Some(attachment) = pending.0.as_mut()
    {
        attachment.sending = false;
    }
}

/// Marks the preview card above the composer.
#[derive(Component, Debug, Default)]
pub struct AttachmentPreview;

/// Marks the preview's picture.
#[derive(Component, Debug, Default)]
pub struct AttachmentThumbnail;

/// Marks the preview's line of text.
#[derive(Component, Debug, Default)]
pub struct AttachmentText;

/// Marks the preview's close button.
#[derive(Component, Debug, Default)]
pub struct AttachmentClose;

/// The preview's largest box on screen, in logical pixels.
const PREVIEW_BOX: Vec2 = Vec2::new(200.0, 120.0);

/// The size to draw a preview of `size` pixels: as large as fits [`PREVIEW_BOX`], never
/// enlarged.
#[must_use]
#[allow(
    clippy::arithmetic_side_effects,
    reason = "floats: the box only shrinks a picture, and cannot overflow"
)]
pub fn preview_box(size: UVec2) -> Vec2 {
    let size = size.as_vec2().max(Vec2::ONE);
    let scale = (PREVIEW_BOX.x / size.x)
        .min(PREVIEW_BOX.y / size.y)
        .min(1.0);
    size * scale
}

/// The card for the timeline view to spawn above the composer: hidden until a picture is
/// pasted.
#[must_use]
pub fn attachment_preview(font: TextFont) -> impl Bundle {
    use crate::ui::style::{MUTED_TEXT, SECONDARY_BUTTON, radius, rounded};
    (
        rounded(
            Node {
                display: Display::None,
                align_self: AlignSelf::FlexStart,
                align_items: AlignItems::Center,
                column_gap: px(12),
                padding: UiRect::all(px(8)),
                max_width: percent(100),
                ..default()
            },
            radius::CARD,
        ),
        BackgroundColor(SECONDARY_BUTTON),
        AttachmentPreview,
        children![
            (
                Node::default(),
                ImageNode::default(),
                Pickable::IGNORE,
                AttachmentThumbnail,
            ),
            (
                Node {
                    min_width: px(0),
                    overflow: Overflow::clip_x(),
                    ..default()
                },
                Pickable::IGNORE,
                children![(
                    Text::new(""),
                    font.clone(),
                    TextColor(MUTED_TEXT),
                    TextLayout::no_wrap(),
                    Pickable::IGNORE,
                    AttachmentText,
                )],
            ),
            (
                Node {
                    padding: UiRect::horizontal(px(6)),
                    ..default()
                },
                children![(Text::new("\u{2715}"), font, Pickable::IGNORE)],
                AttachmentClose,
            ),
        ],
    )
}

/// Draws the preview card. Needs `Assets<Image>`.
#[derive(Debug, Default, Clone, Copy)]
pub struct PasteViewPlugin;

impl Plugin for PasteViewPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Update, (show_preview, remove_from_the_preview));
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_preview(
    pending: Res<PendingAttachment>,
    mut images: ResMut<Assets<Image>>,
    mut card: Query<&mut Node, (With<AttachmentPreview>, Without<AttachmentThumbnail>)>,
    mut thumbnail: Query<(&mut Node, &mut ImageNode), With<AttachmentThumbnail>>,
    mut text: Query<&mut Text, With<AttachmentText>>,
) {
    if !pending.is_changed() {
        return;
    }
    let attachment = pending.0.as_ref();
    for mut node in &mut card {
        node.display = if attachment.is_some() {
            Display::Flex
        } else {
            Display::None
        };
    }
    let preview = attachment.and_then(|attachment| attachment.image.preview.clone());
    for (mut node, mut image) in &mut thumbnail {
        // The old handle drops here, which frees the previous preview's texture.
        if let Some(preview) = &preview {
            let size = preview_box(preview.size());
            node.display = Display::Flex;
            node.width = px(size.x);
            node.height = px(size.y);
            image.image = images.add(preview.clone());
        } else {
            node.display = Display::None;
            image.image = Handle::default();
        }
    }
    let label = attachment.map_or_else(String::new, |attachment| {
        attachment_label(&attachment.image)
    });
    for mut text in &mut text {
        text.0.clone_from(&label);
    }
}

/// The button is spawned inside `children!`, where it cannot be given an observer.
fn remove_from_the_preview(mut commands: Commands, added: Query<Entity, Added<AttachmentClose>>) {
    for button in &added {
        commands.entity(button).observe(
            |_: On<bevy::picking::events::PointerClick>,
             mut removes: MessageWriter<RemoveAttachment>| {
                removes.write(RemoveAttachment);
            },
        );
    }
}
