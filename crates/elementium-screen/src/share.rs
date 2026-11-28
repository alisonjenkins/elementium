//! One user's act of sharing a screen, window or application.
//!
//! Owns everything that has to be torn down when the share ends: the portal session, and
//! the identity of the `PipeWire` node the compositor granted. Nothing here decodes or
//! encodes -- the node id is handed to the media pipeline, which opens it exactly as it
//! opens a camera, because a portal-granted node delivers frames the same way.
//!
//! Two things this module exists to fix, both real:
//!
//! 1. **The portal session was never closed.** The previous code asked the portal for a
//!    node id and dropped every handle to the session on the way out of the function. The
//!    node kept working, which is why it went unnoticed, but nothing ever told the portal
//!    the share had ended.
//! 2. **The portal call ran on a nested runtime.** It built a `current_thread` runtime and
//!    `block_on`ed inside it. Called from an async Tauri command -- which is where it would
//!    be called from -- that panics outright. It never fired only because the Wayland path
//!    was unreachable: source enumeration fell back to the portal while starting a capture
//!    always constructed the X11 capturer. Everything here is `async` and awaited on the
//!    caller's runtime instead.

use elementium_types::CaptureSourceKind;

/// Why a share could not be started.
///
/// `Cancelled` is separated from the rest because it is not a fault: it is a person
/// deciding not to share, which is an ordinary outcome that must not be logged, reported or
/// counted as a failure.
///
/// `NoBackend` and `Portal` are `#[cfg(target_os = "linux")]`-split between a real
/// [`ashpd::Error`] (Linux, where a portal is expected to exist and the failure has a cause
/// worth preserving) and a fixed fact (every other platform, which has no capture
/// implementation at all and so nothing to wrap -- see the non-Linux `start_share`/
/// `start_x11_share` stubs below). The old single `NoBackend(String)` folded both into one
/// stringified message, which lost the Linux case's cause entirely.
#[derive(Debug, thiserror::Error)]
pub enum ShareError {
    /// The user dismissed the system picker without choosing a source.
    #[error("{PICKER_CANCELLED}: the screen-share picker was dismissed without a selection")]
    Cancelled,
    /// No portal could be reached, on the one platform (Linux) where this crate expects one.
    ///
    /// Distinct from "the portal refused" ([`Self::Portal`]): this is a misconfigured or
    /// missing desktop, not the portal itself objecting to the request.
    #[cfg(target_os = "linux")]
    #[error("no screen capture backend available: {0}")]
    NoBackend(#[source] ashpd::Error),
    /// This platform has no screen capture implementation at all.
    ///
    /// macOS and Windows capture are out of scope for this feature; this is what stops the
    /// frontend showing a black rectangle instead of a named error. Not `ashpd::Error`-backed
    /// like the Linux [`Self::NoBackend`]: `ashpd` is a Linux-only dependency, so there is
    /// nothing here to wrap, only the fact that this platform was never implemented.
    #[cfg(not(target_os = "linux"))]
    #[error("no screen capture backend available: screen sharing is implemented for Linux only")]
    NoBackend,
    /// The portal was reachable but the exchange failed.
    #[cfg(target_os = "linux")]
    #[error("screen capture portal error: {0}")]
    Portal(#[source] ashpd::Error),
    /// The granted source could not be opened.
    ///
    /// Currently only reached by the X11 path's missing-source-id check (see
    /// [`start_x11_share`]), which has no underlying error to wrap -- the caller simply never
    /// supplied the id `get_capture_sources` requires. `reason` is that whole fact.
    #[error("could not open the granted capture source: {reason}")]
    Capture { reason: String },
}

/// Marker the frontend matches to tell a declined share from a broken one.
///
/// An agreed sentinel rather than prose, so the distinction survives somebody rewording the
/// message. Kept in step with `PICKER_CANCELLED` in `frontend/src/shim/media-devices.ts`.
pub const PICKER_CANCELLED: &str = "picker_cancelled";

/// Codes for [`ShareError`], read by the frontend's `getDisplayMedia` shim to decide what
/// to do -- not merely to log. `Cancelled` maps to `picker_cancelled`
/// ([`PICKER_CANCELLED`], the same sentinel this crate already used for it) because the
/// page must not report a declined share as a fault; every other variant is a real failure
/// with no DOM exception the shipped bundle is known to branch on, so it reaches the page
/// as a generic rejection instead of a fabricated `NotAllowedError` -- which is what it was
/// tagged before this existed, indistinguishable from an actual decline.
impl elementium_types::IpcErrorCode for ShareError {
    fn ipc_code(&self) -> &'static str {
        match self {
            Self::Cancelled => PICKER_CANCELLED,
            #[cfg(target_os = "linux")]
            Self::NoBackend(_) => "no_capture_backend",
            #[cfg(not(target_os = "linux"))]
            Self::NoBackend => "no_capture_backend",
            #[cfg(target_os = "linux")]
            Self::Portal(_) => "portal_error",
            Self::Capture { .. } => "capture_failed",
        }
    }
}

/// Which mechanism a share is using to capture.
///
/// Chosen once when the session starts and then held, because the alternative -- deciding
/// per call -- is what let source enumeration answer from the portal while starting a
/// capture went to X11, so the two halves of one share disagreed about what was being
/// captured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShareBackend {
    /// The XDG desktop portal, which grants a `PipeWire` node.
    WaylandPortal,
    /// X11 via xcap, which polls a monitor or window directly.
    X11,
}

/// Where a running share's frames come from.
///
/// The two backends hand off to the media layer in opposite directions -- see `x11.rs`'s
/// module doc -- and this is what lets `ShareSession` carry either without pretending one is
/// the other: the portal grants a `PipeWire` node the media layer *pulls* from, while X11 has
/// no node at all, only the source id the caller chose from `get_capture_sources`, which
/// `elementium-media`'s push adapter (`video_source::VideoSource::start_push`) is driven by
/// instead.
#[derive(Debug, Clone)]
pub enum ShareSource {
    /// The `PipeWire` node the compositor granted, for the portal backend.
    Wayland { node_id: u32 },
    /// The source id chosen from `get_capture_sources`, for the X11 backend.
    X11 { source_id: String },
}

/// A running share.
///
/// Dropping this ends the share. The portal session is closed explicitly by
/// [`ShareSession::close`] where there is a runtime to await on; [`Drop`] is the backstop
/// for the paths that cannot.
pub struct ShareSession {
    backend: ShareBackend,
    /// Which node or source to capture, and how -- see [`ShareSource`].
    source: ShareSource,
    /// Whether the user picked a whole monitor or a single window.
    ///
    /// Reported by the portal rather than requested by us. It decides how share audio is
    /// scoped, and it is worth logging on its own: "the user shared a window" and "the user
    /// shared their desktop" are different events with different privacy weight.
    source_kind: Option<CaptureSourceKind>,
    /// The portal session, kept so it can be closed. `None` once closed, or for backends
    /// that have no session.
    #[cfg(target_os = "linux")]
    portal: Option<PortalSession>,
}

/// The portal handles that have to outlive the call that created them.
#[cfg(target_os = "linux")]
struct PortalSession {
    proxy: ashpd::desktop::screencast::Screencast,
    session: ashpd::desktop::Session<ashpd::desktop::screencast::Screencast>,
}

impl ShareSession {
    #[must_use]
    pub const fn backend(&self) -> ShareBackend {
        self.backend
    }

    /// Where this share's frames come from -- a `PipeWire` node to pull, or an X11 source id
    /// to push from. See [`ShareSource`].
    #[must_use]
    pub const fn source(&self) -> &ShareSource {
        &self.source
    }

    #[must_use]
    pub const fn source_kind(&self) -> Option<CaptureSourceKind> {
        self.source_kind
    }

    /// End the share, closing the portal session.
    ///
    /// Takes `self` so a closed session cannot be used afterwards. A no-op for a backend with
    /// no portal (X11): there is nothing there to close.
    pub async fn close(mut self) {
        #[cfg(target_os = "linux")]
        if let Some(portal) = self.portal.take() {
            match portal.session.close().await {
                Ok(()) => tracing::info!(source = ?self.source, "screencast portal session closed"),
                Err(e) => tracing::warn!(
                    source = ?self.source,
                    reason = %e,
                    "screencast portal session could not be closed; it will be dropped instead"
                ),
            }
            drop(portal.proxy);
        }
    }
}

impl ShareSession {
    /// Hold the session until the share ends, raising `closed` if the portal ends it first.
    ///
    /// Returns when the portal's `Closed` signal arrives (the user chose "stop sharing"), or
    /// when `stop` fires or its sender is dropped, in which case the session is closed the
    /// usual way. A backend with no portal session just waits for `stop`.
    pub async fn watch_for_close(
        mut self,
        closed: std::sync::Arc<std::sync::atomic::AtomicBool>,
        stop: tokio::sync::oneshot::Receiver<()>,
    ) {
        #[cfg(target_os = "linux")]
        if self.watch_portal_closed(&closed, stop).await {
            return;
        }
        #[cfg(not(target_os = "linux"))]
        let _ = (&closed, stop);
        self.close().await;
    }

    /// Wait for the portal's `Closed` signal or for `stop`. `true` when the portal closed the
    /// session (nothing left to close), `false` when `stop` ended the wait.
    #[cfg(target_os = "linux")]
    async fn watch_portal_closed(
        &mut self,
        closed: &std::sync::atomic::AtomicBool,
        stop: tokio::sync::oneshot::Receiver<()>,
    ) -> bool {
        use futures_util::StreamExt as _;
        use futures_util::future::{Either, select};

        let Some(portal) = self.portal.as_ref() else {
            // The result carries no information: the sender firing or dropping both mean stop.
            let _ = stop.await;
            return false;
        };
        let stream = match portal.session.receive_closed().await {
            Ok(stream) => stream,
            Err(e) => {
                tracing::warn!(
                    source = ?self.source,
                    reason = %e,
                    "could not subscribe to the portal session's Closed signal; a stop-sharing \
                     click will not be noticed"
                );
                let _ = stop.await;
                return false;
            }
        };
        let portal_closed = {
            let mut stream = std::pin::pin!(stream);
            let signal = std::pin::pin!(stream.next());
            match select(signal, stop).await {
                Either::Left((Some(_), _)) => true,
                // Decided overnight, review: a stream that ends without a signal (the bus
                // connection went away) is not read as the portal closing the share.
                Either::Left((None, stop)) => {
                    let _ = stop.await;
                    false
                }
                Either::Right(_) => false,
            }
        };
        if portal_closed {
            tracing::info!(source = ?self.source, "screencast portal session closed by the portal");
            closed.store(true, std::sync::atomic::Ordering::Release);
            // The portal already ended it; closing again would only log a failure.
            self.portal = None;
        }
        portal_closed
    }
}

#[cfg(target_os = "linux")]
impl Drop for ShareSession {
    fn drop(&mut self) {
        let Some(portal) = self.portal.take() else {
            return;
        };
        // Reached when a share is torn down without an await point -- an error path, or a
        // panic. Best effort: hand the close to the runtime if there is one, and say so if
        // there is not, rather than silently leaving a session open on the portal.
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let source = self.source.clone();
            handle.spawn(async move {
                // Same call as the sibling `close()` above, but reached without an await
                // point to return through -- Drop, an error path, or a panic unwind. It must
                // log both outcomes exactly as `close()` does: an unlogged `let _ =` here
                // left a leaked portal session and a failed session close indistinguishable
                // from each other and from success, with nothing in the log to tell them
                // apart after the fact.
                match portal.session.close().await {
                    Ok(()) => {
                        tracing::info!(source = ?source, "screencast portal session closed (via Drop)");
                    }
                    Err(e) => tracing::warn!(
                        source = ?source,
                        reason = %e,
                        "screencast portal session could not be closed on Drop; it will be \
                         dropped instead"
                    ),
                }
            });
        } else {
            tracing::warn!(
                source = ?self.source,
                "share dropped outside a runtime; the portal session is left for the \
                 compositor to reap"
            );
        }
    }
}

/// Ask the user to choose something to share, and open a session for it.
///
/// Blocks for as long as the person takes to decide. That wait is deliberately unbounded:
/// a timeout here would cancel a dialog somebody was still reading.
///
/// # Errors
///
/// [`ShareError::Cancelled`] if the picker was dismissed, which is not a fault. Otherwise
/// the specific stage that failed -- see [`ShareError`].
#[cfg(target_os = "linux")]
pub async fn start_share() -> Result<ShareSession, ShareError> {
    start_share_for(true, true).await
}

/// The portal source types for the kinds of source asked for: monitors, windows, both or neither.
#[cfg(target_os = "linux")]
fn source_types_for(
    monitors: bool,
    windows: bool,
) -> ashpd::enumflags2::BitFlags<ashpd::desktop::screencast::SourceType> {
    use ashpd::desktop::screencast::SourceType;

    let mut source_types = ashpd::enumflags2::BitFlags::<SourceType>::empty();
    if monitors {
        source_types |= SourceType::Monitor;
    }
    if windows {
        source_types |= SourceType::Window;
    }
    source_types
}

/// [`start_share`], offering only the kinds of source asked for.
///
/// With neither `monitors` nor `windows` the portal would be asked for nothing, so that is
/// refused as [`ShareError::Capture`] before the portal is contacted.
///
/// # Errors
///
/// As [`start_share`].
#[cfg(target_os = "linux")]
pub async fn start_share_for(monitors: bool, windows: bool) -> Result<ShareSession, ShareError> {
    use ashpd::desktop::screencast::{
        CursorMode, Screencast, SelectSourcesOptions, SourceType, StartCastOptions,
    };
    use ashpd::desktop::CreateSessionOptions;

    let source_types = source_types_for(monitors, windows);
    if source_types.is_empty() {
        return Err(ShareError::Capture {
            reason: "neither monitors nor windows were asked for".to_owned(),
        });
    }

    tracing::info!("requesting a screencast session from the XDG desktop portal");

    // Each portal step is timed and logged separately because the three of them are
    // indistinguishable from outside, and the difference matters: exactly one of them is
    // supposed to put a picker in front of the user. A `SelectSources` that returns in a
    // millisecond and a `Start` that returns in a millisecond together mean nobody was ever
    // asked what to share -- which is the report we could not investigate from a log that
    // said only "requesting" and then "granted". A step that takes seconds is a person
    // reading a dialog. No source name, window title or pixel is recorded here; the timings
    // and the step names are the whole of it.
    let mut step = std::time::Instant::now();

    let proxy = Screencast::new()
        .await
        .map_err(ShareError::NoBackend)?;
    let session = proxy
        .create_session(CreateSessionOptions::default())
        .await
        .map_err(ShareError::Portal)?;
    tracing::info!(
        elapsed_ms = %step.elapsed().as_millis(),
        "portal screencast session created"
    );
    step = std::time::Instant::now();

    proxy
        .select_sources(
            &session,
            SelectSourcesOptions::default()
                .set_cursor_mode(CursorMode::Embedded)
                // Both, so the compositor's picker can offer window selection where it has it.
                // Which of the two the user actually chose comes back on the stream.
                .set_sources(source_types)
                // Single source: the rest of the pipeline publishes one video track.
                .set_multiple(false)
                // Not persisted. A restore token would let a later share reuse this grant
                // without asking, and silently re-sharing a screen on the strength of a
                // decision made in an earlier session is not a default worth having.
                .set_persist_mode(ashpd::desktop::PersistMode::DoNot),
        )
        .await
        .map_err(ShareError::Portal)?;
    tracing::info!(
        elapsed_ms = %step.elapsed().as_millis(),
        "portal accepted the source selection request"
    );
    step = std::time::Instant::now();

    let response = proxy
        .start(&session, None, StartCastOptions::default())
        .await
        .map_err(ShareError::Portal)?
        .response()
        .map_err(|_| ShareError::Cancelled)?;
    tracing::info!(
        elapsed_ms = %step.elapsed().as_millis(),
        "portal returned from the picker"
    );

    let stream = response.streams().first().ok_or(ShareError::Cancelled)?;

    let source_kind = stream.source_type().and_then(|t| match t {
        SourceType::Monitor => Some(CaptureSourceKind::Monitor),
        SourceType::Window => Some(CaptureSourceKind::Window),
        SourceType::Virtual => None,
    });
    let node_id = stream.pipe_wire_node_id();

    tracing::info!(
        node_id,
        source_kind = ?source_kind,
        "portal granted a screencast stream"
    );

    Ok(ShareSession {
        backend: ShareBackend::WaylandPortal,
        source: ShareSource::Wayland { node_id },
        source_kind,
        portal: Some(PortalSession { proxy, session }),
    })
}

/// No screen capture backend is implemented for this platform yet.
///
/// # Errors
///
/// Always [`ShareError::NoBackend`]. macOS and Windows capture are out of scope for this
/// feature, and returning a named error is what stops the frontend showing the black
/// rectangle this whole feature exists to remove.
#[cfg(not(target_os = "linux"))]
pub async fn start_share() -> Result<ShareSession, ShareError> {
    Err(ShareError::NoBackend)
}

/// Recover the kind a `get_capture_sources`-issued X11 id encodes, from its prefix.
///
/// Best-effort, not a validation: an id that does not parse is left for
/// [`crate::x11::X11Capturer::start`] to reject with one of its four specific messages when
/// the share is actually opened, rather than being checked twice against two copies of the
/// same rule.
fn x11_source_kind(source_id: &str) -> Option<CaptureSourceKind> {
    if source_id.starts_with("monitor-") {
        Some(CaptureSourceKind::Monitor)
    } else if source_id.starts_with("window-") {
        Some(CaptureSourceKind::Window)
    } else {
        None
    }
}

/// Start a share of one specific X11 source, chosen from
/// [`crate::x11::X11Capturer::sources`] (what `get_capture_sources` calls).
///
/// Unlike [`start_share`], there is no picker behind this: X11 has no compositor dialog to
/// hand the choice to, so `source_id` *is* the whole selection. Its absence is refused here,
/// synchronously and by name, rather than being allowed through to become a session that
/// starts and never captures anything -- the exact silent failure T042 removed from
/// `X11Capturer::start` itself.
///
/// Not `async`: unlike the portal path there is no dialog to await and no D-Bus round trip.
///
/// # Errors
///
/// [`ShareError::Capture`] if no source id was given.
#[cfg(target_os = "linux")]
pub fn start_x11_share(source_id: Option<&str>) -> Result<ShareSession, ShareError> {
    let source_id = source_id.ok_or_else(|| ShareError::Capture {
        reason: "an X11 share needs a source id from get_capture_sources; there is no picker \
                 to fall back on"
            .to_owned(),
    })?;

    let source_kind = x11_source_kind(source_id);
    tracing::info!(source_id, source_kind = ?source_kind, "starting an X11 screen share");

    Ok(ShareSession {
        backend: ShareBackend::X11,
        source: ShareSource::X11 {
            source_id: source_id.to_owned(),
        },
        source_kind,
        portal: None,
    })
}

/// No X11 capture backend exists off Linux, matching [`start_share`]'s non-Linux stub.
///
/// # Errors
///
/// Always [`ShareError::NoBackend`].
#[cfg(not(target_os = "linux"))]
pub fn start_x11_share(_source_id: Option<&str>) -> Result<ShareSession, ShareError> {
    Err(ShareError::NoBackend)
}

/// Share audio over `PipeWire`: one application's playback stream, never the desktop mix.
///
/// # What is and is not offered
///
/// `application` is `true`: [`list_audio_sources`] finds each application's own
/// `Stream/Output/Audio` node and [`PipewireAudioCapture`] connects to it alone.
///
/// `system_mix` is `false`, deliberately. The only desktop mix `PipeWire` hands out is a sink's
/// monitor, and a sink monitor carries everything routed to that sink, Elementium's own
/// playback of the far end included. Capturing it would send the call back to the people in
/// it, which the [`ShareAudioBackend`] contract forbids, and nothing in `elementium-media`
/// can leave one stream out of a monitor. So a monitor share, or a window whose application
/// cannot be told apart, carries [`AudioScope::NoAudio`] and the user is told that before
/// anything is published, instead of being sent more audio than they chose.
///
/// # Matching a window to an application
///
/// The portal names no process for a window, so the compositor is asked through a
/// [`elementium_platform::WindowOwnerResolver`]. With an owner, the share takes that process's stream whose
/// `media.name` (a browser's tab title) appears in the window title, or its only stream when it
/// has one; several streams and no title match is `NoAudio` until the user picks one.
///
/// Without an owner, a window is matched to the application whose stream name or description
/// appears in the window's title, ignoring case, the longest name winning. That is a
/// heuristic: when it finds nothing the answer is `NoAudio`, never a guess.
///
/// [`elementium_platform::ShareAudioBackend::choices`] lists every other application's stream, the owner's first, so
/// the user can pick when the guess is wrong or absent.
#[cfg(target_os = "linux")]
pub struct PipewireShareAudio {
    lister: AudioLister,
    own_pid: u32,
    owner: std::sync::Arc<dyn elementium_platform::WindowOwnerResolver + Send + Sync>,
}

#[cfg(target_os = "linux")]
type AudioLister = std::sync::Arc<
    dyn Fn() -> Result<
            Vec<elementium_media::pipewire_nodes::PipewireAudioSource>,
            elementium_media::pipewire_nodes::PipewireError,
        > + Send
        + Sync,
>;

#[cfg(target_os = "linux")]
impl PipewireShareAudio {
    /// Share audio from the live `PipeWire` graph, leaving out this process's own streams.
    #[must_use]
    pub fn new() -> Self {
        Self::with_lister(
            std::sync::Arc::new(elementium_media::pipewire_nodes::list_audio_sources),
            std::process::id(),
        )
    }

    /// Share audio from nodes found by `lister`, leaving out streams owned by `own_pid`.
    /// For tests, which have no `PipeWire` graph.
    #[must_use]
    pub fn with_lister(lister: AudioLister, own_pid: u32) -> Self {
        Self {
            lister,
            own_pid,
            owner: std::sync::Arc::new(elementium_platform::NoWindowOwner),
        }
    }

    /// Ask `owner` which process a shared window belongs to.
    #[must_use]
    pub fn with_window_owner(
        self,
        owner: std::sync::Arc<dyn elementium_platform::WindowOwnerResolver + Send + Sync>,
    ) -> Self {
        Self { owner, ..self }
    }

    fn nodes(&self) -> Vec<elementium_media::pipewire_nodes::PipewireAudioSource> {
        // Not knowing the graph is not a reason to send audio nobody chose: no audio.
        (self.lister)().unwrap_or_else(|error| {
            tracing::warn!(%error, "could not list PipeWire audio nodes; the share carries no audio");
            Vec::new()
        })
    }
}

#[cfg(target_os = "linux")]
impl Default for PipewireShareAudio {
    fn default() -> Self {
        Self::new()
    }
}

/// The scope sharing `source` would carry, given the audio nodes that exist and, when the
/// compositor said, the process that owns the window.
#[cfg(target_os = "linux")]
#[must_use]
pub fn scope_for_source(
    source: &elementium_platform::ShareSource,
    nodes: &[elementium_media::pipewire_nodes::PipewireAudioSource],
    own_pid: u32,
    owner: Option<&elementium_platform::WindowOwner>,
) -> elementium_platform::AudioScope {
    use elementium_platform::{AudioScope, ShareSource};

    let ShareSource::Window { title, .. } = source else {
        // A monitor would take the desktop mix, which includes our own playback.
        return AudioScope::NoAudio;
    };
    if let Some(owner) = owner {
        return owner_stream(owner, nodes, own_pid).map_or(AudioScope::NoAudio, stream_scope);
    }
    let title = title.to_lowercase();
    application_streams(nodes, own_pid)
        .filter(|node| {
            [&node.name, &node.description]
                .iter()
                .any(|label| !label.is_empty() && title.contains(&label.to_lowercase()))
        })
        .max_by_key(|node| node.name.len())
        .map_or(AudioScope::NoAudio, |node| AudioScope::Application {
            name: node.name.clone(),
            stream: None,
        })
}

/// The stream of `owner` the share should carry: the one whose `media.name` is in the window
/// title (the longest when several are), else its only stream. `None` when it has several and
/// the title names none, so the user picks rather than hearing the wrong tab.
#[cfg(target_os = "linux")]
fn owner_stream<'a>(
    owner: &elementium_platform::WindowOwner,
    nodes: &'a [elementium_media::pipewire_nodes::PipewireAudioSource],
    own_pid: u32,
) -> Option<&'a elementium_media::pipewire_nodes::PipewireAudioSource> {
    let streams: Vec<_> = owned_streams(nodes, own_pid, owner.pid).collect();
    let title = owner.title.as_deref().unwrap_or_default().to_lowercase();
    let named = streams
        .iter()
        .filter(|node| !node.media_name.is_empty() && title.contains(&node.media_name.to_lowercase()))
        .max_by_key(|node| node.media_name.len());
    match (named, streams.as_slice()) {
        (Some(node), _) => Some(node),
        (None, [only]) => Some(only),
        (None, _) => None,
    }
}

/// The streams of process `pid`, by the pid the stream reports or the one its client connected
/// with.
#[cfg(target_os = "linux")]
fn owned_streams(
    nodes: &[elementium_media::pipewire_nodes::PipewireAudioSource],
    own_pid: u32,
    pid: u32,
) -> impl Iterator<Item = &elementium_media::pipewire_nodes::PipewireAudioSource> {
    application_streams(nodes, own_pid)
        .filter(move |node| node.application_pid == Some(pid) || node.client_pid == Some(pid))
}

/// The key [`AudioScope::Application::stream`] carries for `node`: its serial, which is never
/// reused, or its node id when it reported none.
#[cfg(target_os = "linux")]
fn stream_key(node: &elementium_media::pipewire_nodes::PipewireAudioSource) -> String {
    if node.serial == 0 {
        format!("node-{}", node.node_id)
    } else {
        node.serial.to_string()
    }
}

/// What the user is told a stream is: the application, then what it is playing.
#[cfg(target_os = "linux")]
fn stream_label(node: &elementium_media::pipewire_nodes::PipewireAudioSource) -> String {
    let app = [&node.application_name, &node.description, &node.name]
        .into_iter()
        .find(|label| !label.is_empty())
        .map_or("", String::as_str);
    match (app.is_empty(), node.media_name.is_empty()) {
        (_, true) => app.to_owned(),
        (true, false) => node.media_name.clone(),
        (false, false) => format!("{app}: {}", node.media_name),
    }
}

/// The scope that captures exactly `node`.
#[cfg(target_os = "linux")]
fn stream_scope(
    node: &elementium_media::pipewire_nodes::PipewireAudioSource,
) -> elementium_platform::AudioScope {
    elementium_platform::AudioScope::Application {
        name: stream_label(node),
        stream: Some(stream_key(node)),
    }
}

/// Every stream the user may switch the share to: other applications' playback, those of
/// `owner` first.
#[cfg(target_os = "linux")]
#[must_use]
pub fn share_audio_choices(
    nodes: &[elementium_media::pipewire_nodes::PipewireAudioSource],
    own_pid: u32,
    owner: Option<&elementium_platform::WindowOwner>,
) -> Vec<elementium_platform::AudioScope> {
    let is_owners = |node: &&elementium_media::pipewire_nodes::PipewireAudioSource| {
        owner.is_some_and(|owner| {
            node.application_pid == Some(owner.pid) || node.client_pid == Some(owner.pid)
        })
    };
    let (mut first, rest): (Vec<_>, Vec<_>) = application_streams(nodes, own_pid).partition(is_owners);
    first.extend(rest);
    first.into_iter().map(stream_scope).collect()
}

/// The streams [`share_audio_choices`] offers, with whether each plays now and which
/// application it belongs to: its process when it reports one, else its application or node
/// name.
#[cfg(target_os = "linux")]
#[must_use]
pub fn share_audio_activity(
    nodes: &[elementium_media::pipewire_nodes::PipewireAudioSource],
    own_pid: u32,
) -> Vec<elementium_platform::StreamActivity> {
    application_streams(nodes, own_pid)
        .map(|node| elementium_platform::StreamActivity {
            scope: stream_scope(node),
            application: application_of(node),
            playing: node.running,
        })
        .collect()
}

/// The application a stream belongs to, for grouping a browser's tabs.
#[cfg(target_os = "linux")]
fn application_of(node: &elementium_media::pipewire_nodes::PipewireAudioSource) -> String {
    match node.application_pid.or(node.client_pid) {
        Some(pid) => format!("pid-{pid}"),
        None if !node.application_name.is_empty() => format!("name-{}", node.application_name),
        None => format!("name-{}", node.name),
    }
}

/// Playback streams of other applications: never a sink, never one of ours, by either pid, and
/// never a virtual or effect output, which carries our own playback too.
#[cfg(target_os = "linux")]
fn application_streams(
    nodes: &[elementium_media::pipewire_nodes::PipewireAudioSource],
    own_pid: u32,
) -> impl Iterator<Item = &elementium_media::pipewire_nodes::PipewireAudioSource> {
    use elementium_media::pipewire_nodes::AudioSourceClass;

    nodes.iter().filter(move |node| {
        node.class == AudioSourceClass::AppStream
            && node.application_pid != Some(own_pid)
            && node.client_pid != Some(own_pid)
            && !node.virtual_output
    })
}

/// The node that carries `scope`.
///
/// # Errors
///
/// [`elementium_platform::ShareAudioError::ScopeUnavailable`] for a scope this backend cannot
/// capture, or an application with no stream of its own.
#[cfg(target_os = "linux")]
pub fn select_node<'a>(
    scope: &elementium_platform::AudioScope,
    nodes: &'a [elementium_media::pipewire_nodes::PipewireAudioSource],
    own_pid: u32,
) -> Result<
    &'a elementium_media::pipewire_nodes::PipewireAudioSource,
    elementium_platform::ShareAudioError,
> {
    use elementium_platform::{AudioScope, ShareAudioError};

    let AudioScope::Application { name, stream } = scope else {
        return Err(ShareAudioError::ScopeUnavailable {
            scope: scope.clone(),
        });
    };
    application_streams(nodes, own_pid)
        .find(|node| {
            stream
                .as_ref()
                .map_or_else(|| &node.name == name, |key| stream_key(node) == *key)
        })
        .ok_or_else(|| ShareAudioError::ScopeUnavailable {
            scope: scope.clone(),
        })
}

#[cfg(target_os = "linux")]
impl elementium_platform::ShareAudioBackend for PipewireShareAudio {
    fn capabilities(&self) -> elementium_platform::ShareAudioCaps {
        elementium_platform::ShareAudioCaps {
            application: true,
            system_mix: false,
        }
    }

    fn scope_for(
        &self,
        source: &elementium_platform::ShareSource,
    ) -> elementium_platform::AudioScope {
        let owner = self.owner.owner_of(source);
        tracing::info!(
            owner_pid = owner.as_ref().map(|owner| owner.pid),
            owner_app_id = owner.as_ref().and_then(|owner| owner.app_id.as_deref()),
            "share audio window owner"
        );
        scope_for_source(source, &self.nodes(), self.own_pid, owner.as_ref())
    }

    fn choices(
        &self,
        source: &elementium_platform::ShareSource,
    ) -> Vec<elementium_platform::AudioScope> {
        if !matches!(source, elementium_platform::ShareSource::Window { .. }) {
            // The same echo rule as `scope_for`: a monitor share carries no audio.
            return Vec::new();
        }
        let owner = self.owner.owner_of(source);
        share_audio_choices(&self.nodes(), self.own_pid, owner.as_ref())
    }

    fn stream_activity(
        &self,
        source: &elementium_platform::ShareSource,
    ) -> Vec<elementium_platform::StreamActivity> {
        if !matches!(source, elementium_platform::ShareSource::Window { .. }) {
            return Vec::new();
        }
        share_audio_activity(&self.nodes(), self.own_pid)
    }

    fn start(
        &self,
        scope: elementium_platform::AudioScope,
        sink: elementium_platform::AudioFrameSink,
    ) -> elementium_platform::BoxFuture<
        '_,
        Result<elementium_platform::CaptureHandle, elementium_platform::ShareAudioError>,
    > {
        use elementium_media::pipewire_audio::{AudioSourceKind, PipewireAudioCapture};
        use elementium_platform::{CaptureHandle, ShareAudioError};
        use std::sync::atomic::{AtomicBool, Ordering};

        let backend_error = |source: Box<dyn std::error::Error + Send + Sync>| {
            ShareAudioError::Backend { source }
        };
        Box::pin(async move {
            // Listing waits for the graph to settle, so it must not hold an async worker.
            let lister = std::sync::Arc::clone(&self.lister);
            let nodes = tokio::task::spawn_blocking(move || lister())
                .await
                .map_err(|e| backend_error(Box::new(e)))?
                .map_err(|e| backend_error(Box::new(e)))?;
            let node = select_node(&scope, &nodes, self.own_pid)?;
            let node_id = node.node_id;

            let capture = PipewireAudioCapture::start(node_id, AudioSourceKind::AppStream)
                .map_err(|e| backend_error(Box::new(e)))?;
            let running = std::sync::Arc::new(AtomicBool::new(true));
            let pump_running = std::sync::Arc::clone(&running);
            std::thread::Builder::new()
                .name("share-audio".to_owned())
                .spawn(move || {
                    while pump_running.load(Ordering::SeqCst) {
                        if let Some(frame) = capture.try_recv() {
                            sink(frame);
                        } else {
                            std::thread::sleep(std::time::Duration::from_millis(2));
                        }
                    }
                    capture.stop();
                    tracing::info!(node_id, "share audio capture stopped");
                })
                .map_err(|e| backend_error(Box::new(e)))?;
            Ok(CaptureHandle::new(move || {
                running.store(false, Ordering::SeqCst);
                Ok(())
            }))
        })
    }
}

#[cfg(all(test, target_os = "linux"))]
#[path = "share_audio_tests.rs"]
mod audio_tests;

#[cfg(all(test, target_os = "linux"))]
mod source_type_tests {
    use super::source_types_for;
    use ashpd::desktop::screencast::SourceType;

    #[test]
    fn each_kind_asked_for_is_offered_and_only_that_kind() {
        assert!(source_types_for(true, false).contains(SourceType::Monitor));
        assert!(!source_types_for(true, false).contains(SourceType::Window));
        assert!(source_types_for(false, true).contains(SourceType::Window));
        assert!(!source_types_for(false, true).contains(SourceType::Monitor));
    }

    #[test]
    fn both_kinds_are_offered_together_and_neither_offers_nothing() {
        let both = source_types_for(true, true);
        assert!(both.contains(SourceType::Monitor));
        assert!(both.contains(SourceType::Window));
        assert!(source_types_for(false, false).is_empty());
    }
}

#[cfg(test)]
mod tests {
    use super::{PICKER_CANCELLED, ShareError, start_x11_share};

    /// The whole point of [`start_x11_share`]'s `Option` parameter: X11 has no picker to
    /// fall back on, so a missing source id has to be refused here rather than producing a
    /// session that silently never captures anything.
    #[test]
    fn an_x11_share_with_no_source_id_is_refused() {
        let result = start_x11_share(None);
        assert!(
            result.is_err(),
            "an X11 share started without a source id must not succeed"
        );
    }

    /// The seam this task exists to close: an X11-chosen source id has to survive into the
    /// session exactly as given, since it is what the media layer will hand to
    /// `X11Capturer::start` to open the real capture. Linux-only because
    /// `start_x11_share`'s real implementation -- as opposed to its `NoBackend` stub -- only
    /// exists there.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_x11_share_carries_its_source_id_and_kind_through() {
        use elementium_types::CaptureSourceKind;

        use super::{ShareBackend, ShareSource};

        let result = start_x11_share(Some("monitor-3"));
        assert!(result.is_ok(), "a valid id must be accepted");
        if let Ok(session) = result {
            assert_eq!(session.backend(), ShareBackend::X11);
            assert_eq!(session.source_kind(), Some(CaptureSourceKind::Monitor));
            let mut carried_x11_source = false;
            if let ShareSource::X11 { source_id } = session.source() {
                carried_x11_source = true;
                assert_eq!(source_id, "monitor-3");
            }
            assert!(carried_x11_source, "an X11 share must carry an X11 source");
        }
    }

    /// The frontend decides whether to report a failure by matching this prefix, so the
    /// message has to start with it. A reworded error that drops the marker turns every
    /// cancelled picker into a logged failure, with nothing to say the reporting changed.
    #[test]
    fn a_cancelled_picker_is_recognisable_by_its_agreed_prefix() {
        assert!(
            ShareError::Cancelled.to_string().starts_with(PICKER_CANCELLED),
            "cancellation must be identifiable without parsing prose"
        );
    }

    /// Cancellation must not be confusable with a real failure, in either direction.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_genuine_failure_does_not_look_like_a_cancellation() {
        for err in [
            ShareError::NoBackend(ashpd::Error::NoResponse),
            ShareError::Portal(ashpd::Error::NoResponse),
            ShareError::Capture {
                reason: "node gone".to_owned(),
            },
        ] {
            assert!(
                !err.to_string().starts_with(PICKER_CANCELLED),
                "{err} must not be mistaken for the user declining"
            );
        }
    }

    /// Non-Linux counterpart of the above: `NoBackend` here has no `ashpd::Error` to carry
    /// (see the type's doc comment), so it is exercised separately from the Linux case.
    #[cfg(not(target_os = "linux"))]
    #[test]
    fn a_genuine_failure_does_not_look_like_a_cancellation() {
        for err in [
            ShareError::NoBackend,
            ShareError::Capture {
                reason: "node gone".to_owned(),
            },
        ] {
            assert!(
                !err.to_string().starts_with(PICKER_CANCELLED),
                "{err} must not be mistaken for the user declining"
            );
        }
    }

    /// Pins the split of the old single `NoBackend(String)`/`Portal(String)`: on Linux, both
    /// must preserve the real `ashpd::Error` as a walkable source rather than only its
    /// rendered message.
    #[cfg(target_os = "linux")]
    #[test]
    fn linux_backend_and_portal_failures_carry_the_ashpd_error_as_their_source() {
        let no_backend = ShareError::NoBackend(ashpd::Error::NoResponse);
        assert!(std::error::Error::source(&no_backend).is_some());

        let portal = ShareError::Portal(ashpd::Error::NoResponse);
        assert!(std::error::Error::source(&portal).is_some());
    }

    /// The non-Linux stub has nothing to wrap -- `ashpd` is a Linux-only dependency -- so its
    /// `NoBackend` must have no source at all, matching `CameraError::ThreadDied`'s reasoning
    /// for the same shape of "no cause exists to preserve".
    #[cfg(not(target_os = "linux"))]
    #[test]
    fn non_linux_no_backend_has_no_underlying_source() {
        assert!(std::error::Error::source(&ShareError::NoBackend).is_none());
    }

    /// `Capture`'s only real construction site (`start_x11_share`'s missing-source-id check)
    /// has no underlying error either: the caller simply never supplied a required value.
    #[test]
    fn capture_failure_has_no_underlying_source_and_names_the_reason() {
        let err = ShareError::Capture {
            reason: "node gone".to_owned(),
        };
        assert!(std::error::Error::source(&err).is_none());
        assert!(err.to_string().contains("node gone"));
    }
}
