//! Screen sharing over `getDisplayMedia`: [`ScreenCaptureBackend`] and [`ShareAudioBackend`].
//!
//! The browser has one prompt that picks the source and grants it, so `pick` calls
//! `getDisplayMedia` and parks the stream in [`Shares`]; `start` then takes the video track
//! from there and the share-audio backend takes the audio track of the latest pick. What
//! decides something is a pure function here, tested natively; the JS-facing backends are in
//! the wasm32-only `browser` module. Browser "Stop sharing" ends the track, which raises the
//! capture handle's `CaptureEnd`.
//!
//! [`ScreenCaptureBackend`]: elementium_platform::ScreenCaptureBackend
//! [`ShareAudioBackend`]: elementium_platform::ShareAudioBackend

use elementium_platform::{
    AudioScope, BoxError, PickError, PickRequest, ScreenCaptureCaps, ShareAudioCaps, ShareSource,
};

use crate::constraints::{Constraint, StreamRequest};

/// The request for the browser's picker.
///
/// Both kinds allowed leaves the choice to the picker; one kind is passed as the
/// `displaySurface` hint, which a browser may ignore. Audio is always asked for (the user
/// ticks it or not in the picker) with the page's own playback suppressed so the far end does
/// not hear itself.
///
/// # Errors
///
/// [`PickError::Unsupported`] when the request allows neither kind.
pub fn display_request(request: PickRequest) -> Result<StreamRequest, PickError> {
    let video = match (request.monitors, request.windows) {
        (false, false) => return Err(PickError::Unsupported),
        (true, true) => Constraint::Bool(true),
        (true, false) => Constraint::Map(vec![(
            "displaySurface",
            Constraint::Text("monitor".to_owned()),
        )]),
        (false, true) => Constraint::Map(vec![(
            "displaySurface",
            Constraint::Text("window".to_owned()),
        )]),
    };
    Ok(StreamRequest {
        audio: Some(Constraint::Map(vec![(
            "suppressLocalAudioPlayback",
            Constraint::Bool(true),
        )])),
        video: Some(video),
    })
}

/// The [`ShareSource`] for a picked track.
///
/// `display_surface` is the track's `getSettings().displaySurface` (`monitor`, `window` or
/// `browser`), absent in some browsers; `label` is the track label, often empty. An unknown
/// surface is treated as a monitor.
#[must_use]
pub fn source_from_surface(id: &str, display_surface: Option<&str>, label: &str) -> ShareSource {
    let id = id.to_owned();
    match display_surface {
        Some("window" | "browser") => ShareSource::Window {
            id,
            title: if label.is_empty() { "Window" } else { label }.to_owned(),
        },
        _ => ShareSource::Monitor {
            id,
            name: if label.is_empty() { "Screen" } else { label }.to_owned(),
        },
    }
}

/// The pick error a failed `getDisplayMedia` stands for.
///
/// decided overnight, review: a dismissed picker and a permission block both raise
/// `NotAllowedError`. Chromium words the OS-level block as "... by system"; anything else
/// under that name is treated as the user dismissing the picker.
#[must_use]
pub fn pick_error(name: &str, message: &str) -> PickError {
    match name {
        "NotAllowedError" | "PermissionDeniedError"
            if message.to_ascii_lowercase().contains("by system") =>
        {
            PickError::PermissionDenied
        }
        "NotAllowedError" | "PermissionDeniedError" | "AbortError" => PickError::Cancelled,
        "SecurityError" => PickError::PermissionDenied,
        "NotFoundError" => PickError::Unsupported,
        _ => PickError::Picker {
            source: BoxError::from(format!("{name}: {message}")),
        },
    }
}

/// What the share would carry: the whole mix for a monitor, the application for a window or
/// tab, nothing when the picked stream has no audio track.
#[must_use]
pub fn scope_for_source(source: &ShareSource, has_audio: bool) -> AudioScope {
    if !has_audio {
        return AudioScope::NoAudio;
    }
    match source {
        ShareSource::Monitor { .. } => AudioScope::SystemMix,
        ShareSource::Window { title, .. } => AudioScope::Application {
            name: title.clone(),
            stream: None,
        },
    }
}

/// Whether `getDisplayMedia` can supply audio, from the user agent.
///
/// decided overnight, review: user-agent based, because there is no feature test for it.
/// Firefox and Safari supply none; Chromium browsers (which say `Chrome/`, and Edge also says
/// `Edg/`) do. The per-share truth is the audio track itself, see [`scope_for_source`], so a
/// wrong guess here only changes what the UI offers, never what is published.
#[must_use]
pub fn share_audio_caps(user_agent: &str) -> ShareAudioCaps {
    let chromium = user_agent.contains("Chrome/") && !user_agent.contains("Firefox/");
    ShareAudioCaps {
        application: chromium,
        system_mix: chromium,
    }
}

/// Screen capture caps: `has_display_media` is whether `getDisplayMedia` exists.
#[must_use]
pub const fn screen_caps(has_display_media: bool, audio: bool) -> ScreenCaptureCaps {
    ScreenCaptureCaps {
        monitors: has_display_media,
        windows: has_display_media,
        app_audio: has_display_media && audio,
    }
}

/// Picked shares waiting to be started, by the id given in their [`ShareSource`].
#[derive(Debug)]
pub struct Shares<T> {
    next: u64,
    entries: Vec<(String, T)>,
}

impl<T> Default for Shares<T> {
    fn default() -> Self {
        Self {
            next: 0,
            entries: Vec::new(),
        }
    }
}

impl<T: Clone> Shares<T> {
    /// Keep `value` and return the id to refer to it by.
    pub fn insert(&mut self, value: T) -> String {
        self.next = self.next.saturating_add(1);
        let id = format!("display-{}", self.next);
        self.entries.push((id.clone(), value));
        id
    }

    #[must_use]
    pub fn get(&self, id: &str) -> Option<T> {
        self.entries
            .iter()
            .find_map(|(key, value)| (key == id).then(|| value.clone()))
    }

    /// The most recently inserted share still present.
    #[must_use]
    pub fn latest(&self) -> Option<T> {
        self.entries.last().map(|(_, value)| value.clone())
    }

    pub fn remove(&mut self, id: &str) -> Option<T> {
        let index = self.entries.iter().position(|(key, _)| key == id)?;
        Some(self.entries.remove(index).1)
    }
}

#[cfg(target_arch = "wasm32")]
pub use browser::{WebScreenCapture, WebShareAudio, web_screen_backends};

/// The `getDisplayMedia` calls. Wasm32 only; checked by building it, not by running it.
#[cfg(target_arch = "wasm32")]
mod browser {
    // Browser handles are not `Send`, and the platform traits drop that bound on wasm32.
    #![allow(clippy::future_not_send)]

    use std::cell::RefCell;
    use std::rc::Rc;

    use elementium_platform::call_media::TrackKind;
    use elementium_platform::{
        AudioFrameSink, AudioScope, BoxFuture, CaptureHandle, CaptureStartError, PickError,
        PickRequest, ScreenCaptureBackend, ScreenCaptureCaps, ShareAudioBackend, ShareAudioCaps,
        ShareAudioError, ShareSource, VideoFrameSink,
    };
    use js_sys::Reflect;
    use wasm_bindgen::{JsCast, JsValue};
    use wasm_bindgen_futures::JsFuture;
    use web_sys::{DisplayMediaStreamConstraints, MediaDevices, MediaStream, MediaStreamTrack};

    use super::{
        Shares, display_request, pick_error, scope_for_source, screen_caps, share_audio_caps,
        source_from_surface,
    };
    use crate::browser_pump::{
        StopPump, capture_handle, dom_error_parts, pump_audio, pump_video, track_channels,
    };
    use crate::call_media::TrackProvider;
    use crate::constraints::Constraint;

    type SharedStreams = Rc<RefCell<Shares<MediaStream>>>;

    /// A screen-capture and a share-audio backend that share the streams `pick` obtains.
    #[must_use]
    pub fn web_screen_backends() -> (WebScreenCapture, WebShareAudio) {
        let shares = SharedStreams::default();
        (
            WebScreenCapture {
                shares: Rc::clone(&shares),
            },
            WebShareAudio { shares },
        )
    }

    fn media_devices() -> Option<MediaDevices> {
        let navigator = web_sys::window()?.navigator();
        let value = Reflect::get(&navigator, &JsValue::from_str("mediaDevices")).ok()?;
        if value.is_undefined() || value.is_null() {
            return None;
        }
        value.dyn_into().ok()
    }

    fn has_display_media() -> bool {
        media_devices().is_some_and(|devices| {
            Reflect::has(&devices, &JsValue::from_str("getDisplayMedia")).unwrap_or(false)
        })
    }

    fn user_agent() -> String {
        web_sys::window()
            .and_then(|window| window.navigator().user_agent().ok())
            .unwrap_or_default()
    }

    fn tracks_of(stream: &MediaStream, video: bool) -> Vec<MediaStreamTrack> {
        let list = if video {
            stream.get_video_tracks()
        } else {
            stream.get_audio_tracks()
        };
        list.iter()
            .filter_map(|track| track.dyn_into().ok())
            .collect()
    }

    fn display_surface(track: &MediaStreamTrack) -> Option<String> {
        Reflect::get(&track.get_settings(), &JsValue::from_str("displaySurface"))
            .ok()?
            .as_string()
    }

    /// Monitors and windows through the browser's own picker.
    #[derive(Debug)]
    pub struct WebScreenCapture {
        shares: SharedStreams,
    }

    impl WebScreenCapture {
        /// `devices`, with the screen and its audio read from the latest pick, so the media
        /// backend sends the share's own tracks.
        ///
        /// Decided overnight, review: the latest pick, as [`WebShareAudio`] does. The controls
        /// start one share at a time, and a share's tracks leave with it when it stops.
        #[must_use]
        pub fn track_provider(&self, devices: TrackProvider) -> TrackProvider {
            let shares = Rc::clone(&self.shares);
            Rc::new(move |kind| match kind {
                TrackKind::Screen | TrackKind::ScreenAudio => {
                    let stream = shares.borrow().latest()?;
                    tracks_of(&stream, kind == TrackKind::Screen)
                        .into_iter()
                        .next()
                }
                _ => devices(kind),
            })
        }
    }

    impl ScreenCaptureBackend for WebScreenCapture {
        fn capabilities(&self) -> ScreenCaptureCaps {
            screen_caps(
                has_display_media(),
                share_audio_caps(&user_agent()).application,
            )
        }

        fn pick(&self, request: PickRequest) -> BoxFuture<'_, Result<ShareSource, PickError>> {
            Box::pin(async move {
                let wanted = display_request(request)?;
                let devices = media_devices().ok_or(PickError::Unsupported)?;
                let failed = |error: JsValue| {
                    let (name, message) = dom_error_parts(&error);
                    pick_error(&name, &message)
                };
                let constraints = DisplayMediaStreamConstraints::new();
                constraints.set_video(
                    &wanted
                        .video
                        .as_ref()
                        .map_or(JsValue::TRUE, Constraint::to_js),
                );
                constraints.set_audio(
                    &wanted
                        .audio
                        .as_ref()
                        .map_or(JsValue::FALSE, Constraint::to_js),
                );
                let promise = devices
                    .get_display_media_with_constraints(&constraints)
                    .map_err(failed)?;
                let stream: MediaStream = JsFuture::from(promise)
                    .await
                    .map_err(failed)?
                    .dyn_into()
                    .map_err(failed)?;
                let Some(video) = tracks_of(&stream, true).into_iter().next() else {
                    for track in tracks_of(&stream, false) {
                        track.stop();
                    }
                    return Err(PickError::Cancelled);
                };
                let id = self.shares.borrow_mut().insert(stream);
                Ok(source_from_surface(
                    &id,
                    display_surface(&video).as_deref(),
                    &video.label(),
                ))
            })
        }

        fn start(
            &self,
            source: ShareSource,
            sink: VideoFrameSink,
        ) -> BoxFuture<'_, Result<CaptureHandle, CaptureStartError>> {
            Box::pin(async move {
                let id = match &source {
                    ShareSource::Monitor { id, .. } | ShareSource::Window { id, .. } => id.clone(),
                };
                let gone = || CaptureStartError::SourceGone {
                    source_id: id.clone(),
                };
                let stream = self.shares.borrow().get(&id).ok_or_else(gone)?;
                let video = tracks_of(&stream, true)
                    .into_iter()
                    .next()
                    .ok_or_else(gone)?;
                if Reflect::get(&video, &JsValue::from_str("readyState"))
                    .ok()
                    .and_then(|state| state.as_string())
                    .as_deref()
                    == Some("ended")
                {
                    self.shares.borrow_mut().remove(&id);
                    return Err(gone());
                }
                let pump = match pump_video(&video, sink) {
                    Ok(pump) => pump,
                    Err(error) => {
                        let (name, message) = dom_error_parts(&error);
                        return Err(CaptureStartError::Backend {
                            source: format!("{name}: {message}").into(),
                        });
                    }
                };
                let shares = Rc::clone(&self.shares);
                let release: StopPump = Box::new(move || {
                    shares.borrow_mut().remove(&id);
                });
                Ok(capture_handle(vec![video], vec![pump, release]))
            })
        }
    }

    /// The audio the browser's share prompt supplied, where it supplied any.
    #[derive(Debug)]
    pub struct WebShareAudio {
        shares: SharedStreams,
    }

    impl ShareAudioBackend for WebShareAudio {
        fn capabilities(&self) -> ShareAudioCaps {
            share_audio_caps(&user_agent())
        }

        fn scope_for(&self, source: &ShareSource) -> AudioScope {
            let id = match source {
                ShareSource::Monitor { id, .. } | ShareSource::Window { id, .. } => id,
            };
            let has_audio = self
                .shares
                .borrow()
                .get(id)
                .is_some_and(|stream| !tracks_of(&stream, false).is_empty());
            scope_for_source(source, has_audio)
        }

        fn start(
            &self,
            scope: AudioScope,
            sink: AudioFrameSink,
        ) -> BoxFuture<'_, Result<CaptureHandle, ShareAudioError>> {
            Box::pin(async move {
                let unavailable = |scope: AudioScope| ShareAudioError::ScopeUnavailable { scope };
                if scope == AudioScope::NoAudio {
                    return Err(unavailable(scope));
                }
                let Some(track) = self
                    .shares
                    .borrow()
                    .latest()
                    .and_then(|stream| tracks_of(&stream, false).into_iter().next())
                else {
                    return Err(unavailable(scope));
                };
                let channels = track_channels(&track);
                match pump_audio(&track, channels, sink) {
                    Ok(pump) => Ok(capture_handle(vec![track], vec![pump])),
                    Err(error) => {
                        let (name, message) = dom_error_parts(&error);
                        Err(ShareAudioError::Backend {
                            source: format!("{name}: {message}").into(),
                        })
                    }
                }
            })
        }
    }
}
