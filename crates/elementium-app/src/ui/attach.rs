//! Attaching a file to the open room.
//!
//! The composer's "Attach" button or Ctrl+Shift+U opens the desktop's file chooser. The
//! chosen file is read and handed to the bridge as a [`SendFileRequested`]; the composer's
//! notice shows "Sending..." and any failure. Closing the chooser without a file does nothing.
//! The browser build has no chooser yet and says so.

use bevy::prelude::*;

use crate::client_bridge::{OutgoingState, RoomOpenState, SendFileRequested, ThreadState};
use crate::client_port::ClientPortError;
use crate::runtime::AsyncBridge;
use crate::ui::keymap::{Keymap, Shortcut};

/// The largest file the chooser will attach. Matrix servers commonly refuse uploads past
/// 50 to 100 MiB, and the whole file is held in memory while it is sent.
pub const MAX_ATTACH_BYTES: u64 = 100 * 1024 * 1024;

/// Ask for the file chooser to open for the room that is open now.
#[derive(Message, Debug, Clone, Copy, Default)]
pub struct OpenAttachRequested;

/// Whether the file chooser is open. A second request while it is open is ignored.
#[derive(Resource, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct AttachState {
    pub choosing: bool,
}

/// A chosen file, read into memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChosenFile {
    pub filename: String,
    pub bytes: Vec<u8>,
}

/// The attach shortcut and the file chooser. No rendering.
#[derive(Debug, Default, Clone, Copy)]
pub struct AttachPlugin;

impl Plugin for AttachPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<OpenAttachRequested>()
            .init_resource::<AttachState>()
            .init_resource::<Keymap>()
            .add_systems(Update, (shortcut, open_chooser).chain());
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn shortcut(
    keys: Option<Res<ButtonInput<KeyCode>>>,
    keymap: Res<Keymap>,
    mut open: MessageWriter<OpenAttachRequested>,
) {
    let Some(keys) = keys else {
        return;
    };
    if keymap.just_pressed(Shortcut::Upload, &keys) {
        open.write(OpenAttachRequested);
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
#[tracing::instrument(name = "attach.open_chooser", skip_all)]
fn open_chooser(
    mut requests: MessageReader<OpenAttachRequested>,
    room: Res<RoomOpenState>,
    thread: Res<ThreadState>,
    mut state: ResMut<AttachState>,
    mut outgoing: ResMut<OutgoingState>,
    bridge: Res<AsyncBridge>,
) {
    if requests.read().count() == 0 || state.choosing || outgoing.in_flight {
        return;
    }
    let RoomOpenState::Open(room) = &*room else {
        return;
    };
    let room_id = room.room_id.clone();
    // Chosen while a thread is open, the file is a reply in it, as typed text would be.
    let thread_root = thread.root_in(&room_id);
    state.choosing = true;
    outgoing.error = None;
    bridge.spawn(choose_file(), move |result, world: &mut World| {
        world.resource_mut::<AttachState>().choosing = false;
        match result {
            Ok(Some(file)) => {
                world.write_message(SendFileRequested {
                    room_id,
                    thread_root,
                    filename: file.filename,
                    bytes: file.bytes,
                });
            }
            Ok(None) => tracing::debug!("file chooser closed without a file"),
            Err(error) => {
                tracing::warn!(%error, cause = ?std::error::Error::source(&error), "no file attached");
                world.resource_mut::<OutgoingState>().error = Some(error);
            }
        }
    });
}

/// The path a `file://` URI names, or `None` for any other kind of URI.
#[cfg(target_os = "linux")]
#[must_use]
pub fn path_from_uri(uri: &str) -> Option<std::path::PathBuf> {
    let url = url::Url::parse(uri).ok()?;
    if url.scheme() != "file" {
        return None;
    }
    url.to_file_path().ok()
}

#[cfg(target_os = "linux")]
fn failed(error: impl std::error::Error + Send + Sync + 'static) -> ClientPortError {
    ClientPortError::Failed {
        operation: "Attaching a file",
        source: Box::new(error),
    }
}

/// Ask the desktop portal for one file and read it. `Ok(None)` when the chooser is closed
/// without a file.
#[cfg(target_os = "linux")]
async fn choose_file() -> Result<Option<ChosenFile>, ClientPortError> {
    use ashpd::desktop::ResponseError;
    use ashpd::desktop::file_chooser::SelectedFiles;

    let request = SelectedFiles::open_file()
        .title("Attach a file")
        .accept_label("Attach")
        .modal(true)
        .multiple(false)
        .send()
        .await
        .map_err(failed)?;
    let files = match request.response() {
        Ok(files) => files,
        Err(ashpd::Error::Response(ResponseError::Cancelled)) => return Ok(None),
        Err(error) => return Err(failed(error)),
    };
    let Some(uri) = files.uris().first() else {
        return Ok(None);
    };
    let path = path_from_uri(uri.as_str()).ok_or_else(|| {
        failed(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("the chooser returned {uri}, which is not a local file"),
        ))
    })?;
    let filename = path.file_name().map_or_else(
        || "file".to_owned(),
        |name| name.to_string_lossy().into_owned(),
    );
    let size = tokio::fs::metadata(&path).await.map_err(failed)?.len();
    if size > MAX_ATTACH_BYTES {
        return Err(ClientPortError::FileTooLarge {
            filename,
            limit_mib: MAX_ATTACH_BYTES / (1024 * 1024),
        });
    }
    let bytes = tokio::fs::read(&path).await.map_err(failed)?;
    Ok(Some(ChosenFile { filename, bytes }))
}

#[cfg(not(target_os = "linux"))]
#[allow(clippy::unused_async, reason = "same shape as the portal chooser")]
async fn choose_file() -> Result<Option<ChosenFile>, ClientPortError> {
    Err(ClientPortError::Unsupported {
        operation: "Attaching a file",
    })
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn a_file_uri_decodes_to_its_path() {
        assert_eq!(
            path_from_uri("file:///tmp/two%20words.png"),
            Some(std::path::PathBuf::from("/tmp/two words.png"))
        );
        assert_eq!(path_from_uri("https://example.org/a.png"), None);
        assert_eq!(path_from_uri("not a uri"), None);
    }
}
