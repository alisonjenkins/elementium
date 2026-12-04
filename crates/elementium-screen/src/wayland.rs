//! Wayland screen capture via the XDG desktop portal and `PipeWire`.
//!
//! There is no way to read the screen directly on Wayland: the compositor does not expose
//! one, by design. The supported route is the `org.freedesktop.portal.ScreenCast` portal,
//! which shows the user a picker and hands back a `PipeWire` node id for whatever they
//! chose. Frames then arrive over `PipeWire` exactly as camera frames do, so this reuses
//! the same capture path rather than growing a second one.
//!
//! The portal call is asynchronous and shows UI; [`ScreenCapturer::start`] is synchronous,
//! so the portal exchange runs on a short-lived runtime and blocks until the user has
//! chosen. That wait is unbounded on purpose -- it is a person deciding, and a timeout
//! would cancel a dialog they were still reading.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use elementium_media::captured_frame::CapturedFrame;
use elementium_platform::{CaptureStartError, CaptureStopError, PickError};
use elementium_types::{CaptureSource, I420Frame};

use crate::source_end::EndReason;
use crate::traits::ScreenCapturer;

/// Wayland screen capturer.
pub struct WaylandCapturer {
    /// Cleared to stop the pump thread, which owns the capture and closes it on the way out.
    running: Arc<AtomicBool>,
}

impl Default for WaylandCapturer {
    fn default() -> Self {
        Self::new()
    }
}

impl WaylandCapturer {
    #[must_use]
    pub fn new() -> Self {
        Self { running: Arc::new(AtomicBool::new(false)) }
    }
}

/// Ask the portal for a screencast node id.
///
/// Returns the `PipeWire` node id of the first stream the user selected. Multiple streams
/// are possible when several outputs are picked; the first is used, because everything
/// above this expects a single video track.
#[cfg(target_os = "linux")]
async fn request_screencast_node() -> Result<u32, CaptureStartError> {
    use ashpd::desktop::screencast::{
        CursorMode, Screencast, SelectSourcesOptions, SourceType, StartCastOptions,
    };
    use ashpd::desktop::CreateSessionOptions;

    // Every `ashpd::Error` is mapped by `portal::start_error`: a cancel or denial gets its own
    // variant, anything else keeps the real error as its source.
    let backend = crate::portal::start_error;

    let proxy = Screencast::new().await.map_err(backend)?;
    let session = proxy
        .create_session(CreateSessionOptions::default())
        .await
        .map_err(backend)?;

    proxy
        .select_sources(
            &session,
            SelectSourcesOptions::default()
                .set_cursor_mode(CursorMode::EMBEDDED)
                .set_sources(SourceType::MONITOR | SourceType::WINDOW)
                // Single source: the rest of the pipeline publishes one video track.
                .set_multiple(false)
                .set_persist_mode(ashpd::desktop::PersistMode::DoNot),
        )
        .await
        .map_err(backend)?;

    let response = proxy
        .start(&session, None, StartCastOptions::default())
        .await
        .map_err(backend)?
        .response()
        .map_err(backend)?;

    // No stream selected means the picker was closed without a choice.
    response
        .streams()
        .first()
        .map(ashpd::desktop::screencast::Stream::pipe_wire_node_id)
        .ok_or(CaptureStartError::Cancelled)
}

impl ScreenCapturer for WaylandCapturer {
    fn sources(&self) -> Result<Vec<CaptureSource>, PickError> {
        // Source selection is the portal's job, not ours: the compositor will not tell an
        // application what windows exist, and showing our own list would either be empty or
        // a lie. An empty list here means "ask the portal", which `start` does.
        Ok(vec![])
    }

    fn start(
        &mut self,
        _source_id: &str,
        callback: Box<dyn Fn(I420Frame) + Send>,
    ) -> Result<(), CaptureStartError> {
        tracing::info!("Requesting a screencast session from the XDG desktop portal");

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| CaptureStartError::Backend { source: Box::new(e) })?;

        let node_id = runtime
            .block_on(request_screencast_node())
            .inspect_err(|e| tracing::warn!(reason = %e, "Screencast portal request failed"))?;

        tracing::info!(node_id, "Portal granted a screencast stream");

        let capture = start_screencast_capture(node_id, None)
            .map_err(|e| CaptureStartError::Backend { source: Box::new(e) })?;

        self.running.store(true, Ordering::SeqCst);
        let running = Arc::clone(&self.running);

        // Frames are pumped on a thread so `start` returns once capture is live, matching
        // the trait's callback contract.
        std::thread::Builder::new()
            .name("wayland-screencast".to_owned())
            .spawn(move || {
                while running.load(Ordering::SeqCst) {
                    // Screen capture is always pixels: the portal hands back raw buffers,
                    // never MJPEG, so the compressed variant cannot arise here. Decoding
                    // rather than asserting keeps that true even if it ever changes.
                    if let Some(frame) = capture.try_recv().and_then(CapturedFrame::into_planar) {
                        callback(frame);
                    } else {
                        std::thread::sleep(std::time::Duration::from_millis(2));
                    }
                }
                capture.stop();
                tracing::info!("Wayland screencast pump stopped");
            })
            .map_err(|e| CaptureStartError::Backend { source: Box::new(e) })?;

        Ok(())
    }

    fn stop(&mut self) -> Result<(), CaptureStopError> {
        self.running.store(false, Ordering::SeqCst);
        Ok(())
    }
}

/// Screen capture through the `XDG` `ScreenCast` portal, as a platform backend.
///
/// `pick` shows the portal's own picker and keeps the granted portal session until `start`
/// claims it by the `PipeWire` node id the returned source carries. The portal does not name
/// what was chosen, so the source's name is generic. It carries no application audio:
/// the portal has none, and which application a window belongs to is not something it says
/// (share audio is [`crate::share::PipewireShareAudio`]'s job), so `app_audio` is `false`.
#[derive(Default)]
pub struct WaylandScreenBackend {
    /// Granted sessions waiting for `start`, by `PipeWire` node id.
    pending: std::sync::Mutex<std::collections::HashMap<u32, crate::share::ShareSession>>,
    /// The largest picture the sink has a use for, when whoever built this said.
    max_useful_size: Option<(u32, u32)>,
}

impl WaylandScreenBackend {
    /// A backend whose sink has no use for a picture larger than `width`x`height`: what a
    /// share is sent at, at most.
    ///
    /// A portal node has one size, the monitor's, so this cannot be negotiated. A monitor
    /// at least twice this size is instead averaged down by a whole factor as each frame is
    /// read, never below this size, which is far cheaper than converting 5120x1440 and
    /// scaling it afterwards. The default backend delivers every picture at the monitor's
    /// size.
    #[must_use]
    pub fn with_max_useful_size(width: u32, height: u32) -> Self {
        Self {
            pending: std::sync::Mutex::default(),
            max_useful_size: Some((width, height)),
        }
    }
}

/// Whether the capture ended by itself, and why.
///
/// `stream_failed` covers the `PipeWire` stream erroring or dropping to `Unconnected`;
/// `portal_closed` is the portal session's `Closed` signal. A stop we asked for ends both the
/// stream and the session, so once `stop_requested` is set nothing counts as the source
/// ending. Decided overnight, review: the stream is checked first, so when both are set the
/// reason is `StreamFailed`.
#[must_use]
const fn end_reason(
    stream_failed: bool,
    portal_closed: bool,
    stop_requested: bool,
) -> Option<EndReason> {
    if stop_requested {
        None
    } else if stream_failed {
        Some(EndReason::StreamFailed)
    } else if portal_closed {
        Some(EndReason::PortalSessionClosed)
    } else {
        None
    }
}

/// What the portal backend can capture.
pub const CAPS: elementium_platform::ScreenCaptureCaps = elementium_platform::ScreenCaptureCaps {
    monitors: true,
    windows: true,
    app_audio: false,
};

/// Whether a pick asks for neither monitors nor windows. Such a pick is refused before the
/// portal is contacted.
const fn asks_for_nothing(request: elementium_platform::PickRequest) -> bool {
    !request.monitors && !request.windows
}

/// Connect to a portal-granted node with the screencast parameters.
///
/// The camera parameters cap size at 4096 and need a fixed rate, so a large monitor or a
/// compositor's variable `0/1` rate fails with `no more input formats`.
fn start_screencast_capture(
    node_id: u32,
    max_useful_size: Option<(u32, u32)>,
) -> Result<
    elementium_media::pipewire_capture::PipewireCapturer,
    elementium_media::pipewire_nodes::PipewireError,
> {
    use elementium_media::pipewire_capture::{
        CaptureRequest, DEFAULT_CAPTURE_FPS, DEFAULT_CAPTURE_SIZE, PipewireCapturer, SourceProfile,
    };
    PipewireCapturer::start_with(
        node_id,
        CaptureRequest {
            target_fps: DEFAULT_CAPTURE_FPS,
            target_size: DEFAULT_CAPTURE_SIZE,
            target: elementium_codec::EncodeTarget::software(),
            profile: SourceProfile::Screencast,
            deliver_mjpeg: false,
            max_useful_size,
        },
    )
}

/// The share source the picker reports for a granted portal stream.
///
/// The portal does not name what was chosen, so the name is generic: a window is
/// `Shared window`, and a monitor, or anything the portal did not classify, is `Shared screen`.
fn share_source_for(
    node_id: u32,
    kind: Option<elementium_types::CaptureSourceKind>,
) -> elementium_platform::ShareSource {
    let id = node_id.to_string();
    match kind {
        Some(elementium_types::CaptureSourceKind::Window) => {
            elementium_platform::ShareSource::Window {
                id,
                title: "Shared window".to_owned(),
            }
        }
        _ => elementium_platform::ShareSource::Monitor {
            id,
            name: "Shared screen".to_owned(),
        },
    }
}

fn pick_error_from_share(error: crate::share::ShareError) -> PickError {
    match error {
        crate::share::ShareError::Cancelled => PickError::Cancelled,
        crate::share::ShareError::NoBackend(e) | crate::share::ShareError::Portal(e) => {
            crate::portal::pick_error(e)
        }
        crate::share::ShareError::Capture { reason } => PickError::Picker {
            source: reason.into(),
        },
    }
}

impl elementium_platform::ScreenCaptureBackend for WaylandScreenBackend {
    fn capabilities(&self) -> elementium_platform::ScreenCaptureCaps {
        CAPS
    }

    fn pick(
        &self,
        request: elementium_platform::PickRequest,
    ) -> elementium_platform::BoxFuture<'_, Result<elementium_platform::ShareSource, PickError>>
    {
        Box::pin(async move {
            if asks_for_nothing(request) {
                return Err(PickError::Unsupported);
            }
            let session = crate::share::start_share_for(request.monitors, request.windows)
                .await
                .map_err(pick_error_from_share)?;
            let crate::share::ShareSource::Wayland { node_id } = *session.source() else {
                return Err(PickError::Picker {
                    source: "the portal session carries no PipeWire node".into(),
                });
            };
            let source = share_source_for(node_id, session.source_kind());
            self.pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(node_id, session);
            Ok(source)
        })
    }

    fn start(
        &self,
        source: elementium_platform::ShareSource,
        sink: elementium_platform::VideoFrameSink,
    ) -> elementium_platform::BoxFuture<
        '_,
        Result<elementium_platform::CaptureHandle, CaptureStartError>,
    > {
        Box::pin(async move {
            let (elementium_platform::ShareSource::Monitor { id, .. }
            | elementium_platform::ShareSource::Window { id, .. }) = &source;
            let gone = || CaptureStartError::SourceGone {
                source_id: id.clone(),
            };
            let node_id: u32 = id.parse().map_err(|_| gone())?;
            let session = self
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&node_id)
                .ok_or_else(gone)?;

            // On failure `session` drops here, which closes the portal session.
            let capture = start_screencast_capture(node_id, self.max_useful_size).map_err(|e| {
                CaptureStartError::Backend {
                    source: Box::new(e),
                }
            })?;

            let running = Arc::new(AtomicBool::new(true));
            let pump_running = Arc::clone(&running);
            let end = elementium_platform::CaptureEnd::default();
            let pump_end = end.clone();

            // The watcher notices the portal's `Closed` and closes the session on stop; the
            // pump below turns the flag into the end signal, so one place decides.
            let portal_closed = Arc::new(AtomicBool::new(false));
            let pump_portal_closed = Arc::clone(&portal_closed);
            let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
            // Closing the portal session is async; hand it to the runtime `start` ran on.
            let watcher = match tokio::runtime::Handle::try_current() {
                Ok(runtime) => {
                    runtime.spawn(session.watch_for_close(portal_closed, stop_rx));
                    None
                }
                // No runtime to await on: `ShareSession`'s `Drop` logs that it cannot, and
                // the portal's `Closed` signal goes unobserved (the stream still reports).
                Err(_) => Some(session),
            };

            std::thread::Builder::new()
                .name("wayland-screencast".to_owned())
                .spawn(move || {
                    while pump_running.load(Ordering::SeqCst) {
                        let reason = end_reason(
                            capture.failed(),
                            pump_portal_closed.load(Ordering::Acquire),
                            // Re-read so a stop that raced the loop check is not reported
                            // as the source ending.
                            !pump_running.load(Ordering::SeqCst),
                        );
                        if let Some(reason) = reason {
                            crate::source_end::signal(&pump_end, reason);
                            break;
                        }
                        if let Some(frame) = capture.try_recv().and_then(CapturedFrame::into_planar)
                        {
                            sink(frame.into());
                        } else {
                            std::thread::sleep(std::time::Duration::from_millis(2));
                        }
                    }
                    capture.stop();
                    tracing::info!("Wayland screencast pump stopped");
                })
                .map_err(|e| CaptureStartError::Backend {
                    source: Box::new(e),
                })?;

            Ok(elementium_platform::CaptureHandle::new(move || {
                running.store(false, Ordering::SeqCst);
                // A send error means the watcher already ended because the portal closed.
                let _ = stop_tx.send(());
                drop(watcher);
                Ok(())
            })
            .with_end(end))
        })
    }
}

#[cfg(test)]
#[allow(clippy::panic, reason = "tests fail by panicking")]
mod tests {
    use super::{asks_for_nothing, end_reason, share_source_for};
    use crate::source_end::EndReason;
    use elementium_platform::{PickRequest, ShareSource};
    use elementium_types::CaptureSourceKind;

    fn request(monitors: bool, windows: bool) -> PickRequest {
        PickRequest { monitors, windows }
    }

    #[test]
    fn a_failed_stream_or_closed_portal_session_ends_the_source() {
        assert_eq!(end_reason(false, false, false), None);
        assert_eq!(
            end_reason(true, false, false),
            Some(EndReason::StreamFailed)
        );
        assert_eq!(
            end_reason(false, true, false),
            Some(EndReason::PortalSessionClosed)
        );
        assert_eq!(end_reason(true, true, false), Some(EndReason::StreamFailed));
    }

    #[test]
    fn a_stop_we_requested_never_reads_as_the_source_ending() {
        assert_eq!(end_reason(true, false, true), None);
        assert_eq!(end_reason(false, true, true), None);
        assert_eq!(end_reason(true, true, true), None);
    }

    #[test]
    fn only_a_pick_for_neither_kind_asks_for_nothing() {
        assert!(asks_for_nothing(request(false, false)));
        assert!(!asks_for_nothing(request(true, false)));
        assert!(!asks_for_nothing(request(false, true)));
        assert!(!asks_for_nothing(request(true, true)));
    }

    #[test]
    fn a_granted_window_is_reported_as_a_window() {
        assert_eq!(
            share_source_for(5, Some(CaptureSourceKind::Window)),
            ShareSource::Window {
                id: "5".to_owned(),
                title: "Shared window".to_owned(),
            }
        );
    }

    #[test]
    fn a_granted_monitor_or_unclassified_stream_is_reported_as_a_screen() {
        let screen = ShareSource::Monitor {
            id: "5".to_owned(),
            name: "Shared screen".to_owned(),
        };
        assert_eq!(share_source_for(5, Some(CaptureSourceKind::Monitor)), screen);
        assert_eq!(share_source_for(5, None), screen);
    }
}
