//! Saving a message's file or picture to the Downloads folder, and opening it from there.
//!
//! [`SaveFileRequested`] fetches the whole file, writes it under a name that never replaces an
//! existing file, and, when asked, opens it with the desktop's default app. Only kinds of file
//! that cannot run code are opened; anything else is saved and the notice says why it was not
//! opened. [`FileNotice`] holds the line the composer shows about the latest save.

use std::fs::OpenOptions;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use bevy::prelude::*;
use bevy::tasks::{IoTaskPool, Task, futures::check_ready};
use elementium_client::{Media, MediaSize};

use crate::client_bridge::{BridgeSet, ClientHandle};
use crate::runtime::AsyncBridge;

/// What a file is called when its sender gave no usable name.
const FALLBACK_NAME: &str = "file";

/// How many "name (n).ext" variants are tried before giving up on a free name.
const MAX_VARIANTS: u32 = 999;

/// How long the composer shows a notice about a save, in seconds.
const NOTICE_SECONDS: f64 = 8.0;

/// File kinds Photon opens with the desktop's default app: documents, pictures, sound and
/// video. Everything else, scripts and programs above all, is only saved.
const OPENABLE: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "avif", "bmp", "heic", "svg", "pdf", "txt", "md", "csv",
    "odt", "ods", "odp", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "rtf", "epub", "mp3", "ogg",
    "oga", "opus", "flac", "wav", "m4a", "aac", "mp4", "m4v", "mkv", "webm", "mov", "avi",
];

/// Ask for a message's file to be saved, and opened too when `open` is set.
#[derive(Message, Debug, Clone, PartialEq, Eq)]
pub struct SaveFileRequested {
    pub media: Media,
    /// The name the sender gave. Cleaned by [`safe_name`] before use.
    pub name: String,
    pub open: bool,
}

/// The folder files are saved in. `None` where there is none, such as in a browser.
#[derive(Resource, Debug, Clone, PartialEq, Eq)]
pub struct Downloads {
    pub dir: Option<PathBuf>,
}

impl Default for Downloads {
    fn default() -> Self {
        #[cfg(not(target_arch = "wasm32"))]
        let dir =
            dirs::download_dir().or_else(|| dirs::home_dir().map(|home| home.join("Downloads")));
        #[cfg(target_arch = "wasm32")]
        let dir = None;
        Self { dir }
    }
}

/// Opens one saved file.
pub type OpenFile = dyn Fn(&Path) -> io::Result<()> + Send + Sync;

/// Opens a saved file with the desktop's default app. Tests swap in one that only records.
#[derive(Resource, Clone)]
pub struct FileOpener(pub Arc<OpenFile>);

impl Default for FileOpener {
    fn default() -> Self {
        Self(Arc::new(open_with_desktop))
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn open_with_desktop(path: &Path) -> io::Result<()> {
    open::that_detached(path)
}

#[cfg(target_arch = "wasm32")]
fn open_with_desktop(_path: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "opening files is not available in the browser",
    ))
}

/// The line the composer shows about the latest save, such as "Saved notes.pdf to
/// Downloads." Empty when there is nothing to say.
#[derive(Resource, Debug, Default, Clone, PartialEq)]
pub struct FileNotice {
    pub text: String,
    /// The save failed, so the line reads as a problem.
    pub failed: bool,
    shown_at: f64,
}

impl FileNotice {
    /// Show `text` from `now` (seconds since start) for the usual time. Other actions on a
    /// message, such as copying its link, say how they went here too.
    pub fn show(&mut self, text: String, failed: bool, now: f64) {
        self.text = text;
        self.failed = failed;
        self.shown_at = now;
    }
}

/// Saves being written to disk.
#[derive(Resource, Default)]
struct Writing(Vec<(Pending, Task<io::Result<PathBuf>>)>);

#[derive(Debug, Clone)]
struct Pending {
    name: String,
    open: bool,
}

/// A remote file name made safe to create in the Downloads folder: only its last path part,
/// with control characters gone. Empty, `.` and `..` become "file".
#[must_use]
pub fn safe_name(remote: &str) -> String {
    let last = remote.rsplit(['/', '\\']).next().unwrap_or_default();
    let cleaned: String = last.chars().filter(|c| !c.is_control()).collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        FALLBACK_NAME.to_owned()
    } else {
        cleaned.to_owned()
    }
}

/// The `n`th name to try for `name`: the name itself, then "stem (1).ext", "stem (2).ext"...
#[must_use]
pub fn variant(name: &str, n: u32) -> String {
    if n == 0 {
        return name.to_owned();
    }
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => format!("{stem} ({n}).{ext}"),
        _ => format!("{name} ({n})"),
    }
}

/// Whether Photon opens a file called `name`, by its extension. See [`OPENABLE`].
#[must_use]
pub fn may_open(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(stem, ext)| {
        !stem.is_empty() && OPENABLE.contains(&ext.to_ascii_lowercase().as_str())
    })
}

/// Write `bytes` into `dir` under `name`, or the first free variant of it. Never replaces a
/// file, and creates the file without the permission to run it.
///
/// # Errors
/// The folder cannot be made or written, or every variant up to "(999)" is taken.
pub fn write_new(dir: &Path, name: &str, bytes: &[u8]) -> io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    for n in 0..=MAX_VARIANTS {
        let path = dir.join(variant(name, n));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o644);
        }
        match options.open(&path) {
            Ok(mut file) => {
                file.write_all(bytes)?;
                return Ok(path);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!("no free name for {name}"),
    ))
}

/// Saving and opening files. No rendering.
#[derive(Debug, Default, Clone, Copy)]
pub struct FilesPlugin;

impl Plugin for FilesPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<SaveFileRequested>()
            .init_resource::<Downloads>()
            .init_resource::<FileOpener>()
            .init_resource::<FileNotice>()
            .init_resource::<Writing>()
            .add_systems(
                Update,
                (start_saves, finish_saves, expire_notice)
                    .chain()
                    .after(BridgeSet),
            );
    }
}

fn say(notice: &mut FileNotice, time: &Time, text: String, failed: bool) {
    notice.text = text;
    notice.failed = failed;
    notice.shown_at = time.elapsed_secs_f64();
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
#[tracing::instrument(name = "files.save", skip_all)]
fn start_saves(
    mut requests: MessageReader<SaveFileRequested>,
    downloads: Res<Downloads>,
    client: Res<ClientHandle>,
    bridge: Res<AsyncBridge>,
    time: Res<Time>,
    mut notice: ResMut<FileNotice>,
) {
    for request in requests.read() {
        let name = safe_name(&request.name);
        let Some(dir) = downloads.dir.clone() else {
            say(
                &mut notice,
                &time,
                "Saving files isn't available here yet.".to_owned(),
                true,
            );
            continue;
        };
        say(&mut notice, &time, format!("Saving {name}…"), false);
        let pending = Pending {
            name: name.clone(),
            open: request.open,
        };
        let fetch = client
            .port()
            .fetch_media(request.media.clone(), MediaSize::Full);
        bridge.spawn(fetch, move |result, world: &mut World| match result {
            Ok(bytes) => {
                let task = IoTaskPool::get().spawn(write_off_thread(dir, name, bytes));
                world.resource_mut::<Writing>().0.push((pending, task));
            }
            Err(error) => {
                tracing::warn!(%error, cause = ?std::error::Error::source(&error), "file not fetched");
                let elapsed = world.resource::<Time>().elapsed_secs_f64();
                let mut notice = world.resource_mut::<FileNotice>();
                notice.text = format!("Couldn't download {}: {error}", pending.name);
                notice.failed = true;
                notice.shown_at = elapsed;
            }
        });
    }
}

/// What the write task runs: write, then wake the UI, which may be idle, so that "Saving…"
/// gives way to the outcome now and not with the next unrelated frame.
// Async so that the task pool can run it as is.
#[allow(clippy::unused_async)]
async fn write_off_thread(dir: PathBuf, name: String, bytes: Vec<u8>) -> io::Result<PathBuf> {
    let written = write_new(&dir, &name, &bytes);
    elementium_platform::ui_wake::request();
    written
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn finish_saves(
    mut writing: ResMut<Writing>,
    opener: Res<FileOpener>,
    time: Res<Time>,
    mut notice: ResMut<FileNotice>,
) {
    if writing.0.is_empty() {
        return;
    }
    let mut finished = Vec::new();
    writing.0.retain_mut(|(pending, task)| {
        check_ready(task).is_none_or(|result| {
            finished.push((pending.clone(), result));
            false
        })
    });
    for (pending, result) in finished {
        match result {
            Err(error) => {
                tracing::warn!(%error, "file not saved");
                let text = format!("Couldn't save {}: {error}", pending.name);
                say(&mut notice, &time, text, true);
            }
            Ok(path) => {
                let text = saved_text(&pending, &path, &opener);
                say(&mut notice, &time, text, false);
            }
        }
    }
}

fn saved_text(pending: &Pending, path: &Path, opener: &FileOpener) -> String {
    let saved = path.file_name().map_or_else(
        || pending.name.clone(),
        |name| name.to_string_lossy().into_owned(),
    );
    if !pending.open {
        return format!("Saved {saved} to Downloads.");
    }
    if !may_open(&saved) {
        return format!("Saved {saved} to Downloads. Photon doesn't open this kind of file.");
    }
    match (opener.0)(path) {
        Ok(()) => format!("Opened {saved}."),
        Err(error) => {
            tracing::warn!(%error, "saved file not opened");
            format!("Saved {saved} to Downloads, but couldn't open it: {error}")
        }
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn expire_notice(
    time: Res<Time>,
    mut notice: ResMut<FileNotice>,
    next: Option<ResMut<crate::redraw::NextFrame>>,
) {
    if notice.text.is_empty() {
        return;
    }
    let shown_for = time.elapsed_secs_f64() - notice.shown_at;
    if shown_for > NOTICE_SECONDS {
        notice.text.clear();
    } else if let Some(mut next) = next {
        // Wake to take the notice down even if nothing else happens.
        next.within(Duration::from_secs_f64(NOTICE_SECONDS - shown_for));
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]

    use super::*;

    #[test]
    fn safe_name_keeps_only_the_last_part() {
        assert_eq!(safe_name("../../.bashrc"), ".bashrc");
        assert_eq!(safe_name("C:\\Users\\a\\notes.pdf"), "notes.pdf");
        assert_eq!(safe_name("a/b/"), FALLBACK_NAME);
        assert_eq!(safe_name(".."), FALLBACK_NAME);
        assert_eq!(safe_name("  "), FALLBACK_NAME);
        assert_eq!(safe_name("bad\u{7}\nname.txt"), "badname.txt");
    }

    #[test]
    fn variants_number_before_the_extension() {
        assert_eq!(variant("notes.pdf", 0), "notes.pdf");
        assert_eq!(variant("notes.pdf", 2), "notes (2).pdf");
        assert_eq!(variant("README", 1), "README (1)");
        assert_eq!(variant(".bashrc", 1), ".bashrc (1)");
    }

    #[test]
    fn only_harmless_kinds_open() {
        assert!(may_open("photo.JPG"));
        assert!(may_open("notes.pdf"));
        assert!(!may_open("run.sh"));
        assert!(!may_open("app.desktop"));
        assert!(!may_open("tool.AppImage"));
        assert!(!may_open("setup.exe"));
        assert!(!may_open("pdf"));
        assert!(!may_open(".pdf"));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn writing_never_replaces_a_file() {
        let dir = tempfile::tempdir().expect("temp dir");
        let first = write_new(dir.path(), "a.txt", b"one").expect("first");
        let second = write_new(dir.path(), "a.txt", b"two").expect("second");
        assert_eq!(first, dir.path().join("a.txt"));
        assert_eq!(second, dir.path().join("a (1).txt"));
        assert_eq!(std::fs::read(&first).expect("read"), b"one");
        assert_eq!(std::fs::read(&second).expect("read"), b"two");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_finished_write_wakes_the_idle_ui() {
        use elementium_platform::ui_wake;
        let dir = tempfile::tempdir().expect("temp dir");
        // The hook is process-wide; a no-op one makes `wakes` count the requests that reach it.
        ui_wake::install(|| {});
        let before = ui_wake::wakes();
        ui_wake::frame_started();

        let written = bevy::tasks::block_on(write_off_thread(
            dir.path().to_owned(),
            "a.txt".to_owned(),
            b"one".to_vec(),
        ))
        .expect("written");

        assert_eq!(written, dir.path().join("a.txt"));
        assert!(ui_wake::wakes() > before, "\"Saving…\" stays until a frame is drawn");
    }
}
