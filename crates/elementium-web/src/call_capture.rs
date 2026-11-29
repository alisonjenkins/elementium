//! The browser call's microphone and camera, shared by the media backend and the call controls.
//!
//! The browser sends a `MediaStreamTrack` itself, so `WebCallMedia` needs the track when it
//! publishes. The call publishes on join, before the controls open any capture, so the tracks
//! are opened first ([`browser::CallCapture::prepare`]) and the controls' capture then takes the
//! same track instead of asking for a second one. [`TrackStore`] holds that hand-over.

use std::collections::HashMap;

use elementium_platform::call_media::TrackKind;

/// One held track: its browser id, the device it came from, and whether a capture owns it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Held<T> {
    track: T,
    track_id: String,
    device_id: String,
    claimed: bool,
}

/// The one live track per kind that a call publishes.
///
/// A track is either prepared (opened before join, owned by nobody) or claimed (owned by a
/// capture handle). Generic over the track so its rules are tested without a browser.
#[derive(Debug)]
pub struct TrackStore<T> {
    held: HashMap<TrackKind, Held<T>>,
}

impl<T> Default for TrackStore<T> {
    fn default() -> Self {
        Self {
            held: HashMap::new(),
        }
    }
}

impl<T: Clone> TrackStore<T> {
    /// Keep `track`, opened before join, until a capture claims it. Returns a prepared track it
    /// replaces, for the caller to stop; a claimed one is never replaced.
    pub fn prepare(
        &mut self,
        kind: TrackKind,
        track: T,
        track_id: String,
        device_id: String,
    ) -> Option<T> {
        if self.held.get(&kind).is_some_and(|held| held.claimed) {
            return Some(track);
        }
        let held = Held {
            track,
            track_id,
            device_id,
            claimed: false,
        };
        self.held.insert(kind, held).map(|old| old.track)
    }

    /// The prepared track of `kind` for a capture of `device_id` (`None`: any device), now
    /// owned by that capture. `None` when there is none, it is claimed, or it is another device.
    pub fn claim(&mut self, kind: TrackKind, device_id: Option<&str>) -> Option<T> {
        let held = self.held.get_mut(&kind)?;
        let device_matches = device_id
            .filter(|id| !id.is_empty())
            .is_none_or(|id| id == held.device_id);
        if held.claimed || !device_matches {
            return None;
        }
        held.claimed = true;
        Some(held.track.clone())
    }

    /// `track`, just opened by a capture, is now the one of `kind`. Returns a prepared track it
    /// replaces, for the caller to stop. A claimed one is left to its own handle.
    pub fn open(
        &mut self,
        kind: TrackKind,
        track: T,
        track_id: String,
        device_id: String,
    ) -> Option<T> {
        let held = Held {
            track,
            track_id,
            device_id,
            claimed: true,
        };
        self.held
            .insert(kind, held)
            .filter(|old| !old.claimed)
            .map(|old| old.track)
    }

    /// Forget the track `track_id` of `kind`, whose capture stopped. A newer track of the same
    /// kind stays: a device switch opens the new capture before the old one stops.
    pub fn release(&mut self, kind: TrackKind, track_id: &str) {
        if self
            .held
            .get(&kind)
            .is_some_and(|held| held.track_id == track_id)
        {
            self.held.remove(&kind);
        }
    }

    /// The track of `kind` to publish, prepared or claimed.
    #[must_use]
    pub fn current(&self, kind: TrackKind) -> Option<T> {
        self.held.get(&kind).map(|held| held.track.clone())
    }

    /// Every prepared track, removed, for the caller to stop. Claimed ones stay with their handle.
    pub fn take_unclaimed(&mut self) -> Vec<T> {
        let kinds: Vec<TrackKind> = self
            .held
            .iter()
            .filter(|(_, held)| !held.claimed)
            .map(|(kind, _)| *kind)
            .collect();
        kinds
            .into_iter()
            .filter_map(|kind| self.held.remove(&kind))
            .map(|held| held.track)
            .collect()
    }
}

#[cfg(target_arch = "wasm32")]
pub use browser::CallCapture;

/// The `getUserMedia` side. Wasm32 only; the rules it follows are [`TrackStore`]'s.
#[cfg(target_arch = "wasm32")]
mod browser {
    #![allow(clippy::future_not_send)]

    use std::cell::RefCell;
    use std::rc::Rc;

    use elementium_platform::call_media::TrackKind;
    use elementium_platform::{
        AudioDeviceError, AudioDevices, AudioDevicesCaps, AudioFrameSink, AudioPlayback, BoxFuture,
        CameraBackend, CameraCaps, CameraError, CaptureHandle, VideoFrameSink,
    };
    use elementium_types::MediaDevice;
    use js_sys::Reflect;
    use wasm_bindgen::{JsCast, JsValue};
    use web_sys::{MediaStream, MediaStreamTrack};

    use super::TrackStore;
    use crate::browser_pump::{StopPump, capture_handle, dom_error_parts, pump_video};
    use crate::call_media::TrackProvider;
    use crate::constraints::StreamRequest;
    use crate::devices::{
        WebAudioDevices, WebCamera, audio_error, camera_constraints, camera_error, get_user_media,
        media_devices, microphone_constraints,
    };

    type Store = Rc<Tracks>;

    /// The call's tracks. Dropped with the last capture handle, provider or [`CallCapture`].
    #[derive(Default)]
    struct Tracks(RefCell<TrackStore<MediaStreamTrack>>);

    impl std::ops::Deref for Tracks {
        type Target = RefCell<TrackStore<MediaStreamTrack>>;

        fn deref(&self) -> &Self::Target {
            &self.0
        }
    }

    impl Drop for Tracks {
        fn drop(&mut self) {
            // Stop what no capture took, so no device stays on after the call.
            for track in self.0.get_mut().take_unclaimed() {
                track.stop();
            }
        }
    }

    /// The browser device a track reads from; empty when the browser does not say.
    fn track_device(track: &MediaStreamTrack) -> String {
        Reflect::get(&track.get_settings(), &JsValue::from_str("deviceId"))
            .ok()
            .and_then(|value| value.as_string())
            .unwrap_or_default()
    }

    fn first_track(stream: &MediaStream, kind: TrackKind) -> Option<MediaStreamTrack> {
        let tracks = if kind == TrackKind::Microphone {
            stream.get_audio_tracks()
        } else {
            stream.get_video_tracks()
        };
        tracks.get(0).dyn_into().ok()
    }

    /// Microphone and camera for one browser call; see the module docs.
    ///
    /// Decided overnight, review: the browser sends the tracks itself, so no frame is read to be
    /// sent. The microphone's sink gets nothing. The camera's sink gets the track's frames,
    /// because they are this user's own tile; a camera with no tile costs one frame copy each
    /// animation frame.
    #[derive(Clone, Default)]
    pub struct CallCapture {
        store: Store,
        audio: WebAudioDevices,
        camera: WebCamera,
    }

    impl std::fmt::Debug for CallCapture {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("CallCapture").finish_non_exhaustive()
        }
    }

    impl CallCapture {
        /// Opens the default microphone and camera before join, so the join can publish them.
        /// One prompt for both; if that fails (no camera, say), each is asked for alone, so one
        /// missing device does not cost the other. A device that will not open is logged and
        /// left out: the call joins without it.
        pub async fn prepare(&self) {
            let Some(devices) = media_devices() else {
                tracing::warn!("this page has no media devices; the call joins without them");
                return;
            };
            let both = StreamRequest {
                audio: microphone_constraints(None).audio,
                video: camera_constraints(None).video,
            };
            if let Ok(stream) = get_user_media(&devices, &both).await {
                self.keep(&stream, TrackKind::Microphone);
                self.keep(&stream, TrackKind::Camera);
                return;
            }
            for (kind, request) in [
                (TrackKind::Microphone, microphone_constraints(None)),
                (TrackKind::Camera, camera_constraints(None)),
            ] {
                match get_user_media(&devices, &request).await {
                    Ok(stream) => self.keep(&stream, kind),
                    Err(error) => {
                        let (name, message) = dom_error_parts(&error);
                        tracing::warn!(?kind, %name, %message, "the call joins without this device");
                    }
                }
            }
        }

        fn keep(&self, stream: &MediaStream, kind: TrackKind) {
            let Some(track) = first_track(stream, kind) else {
                return;
            };
            let replaced = self.store.borrow_mut().prepare(
                kind,
                track.clone(),
                track.id(),
                track_device(&track),
            );
            if let Some(old) = replaced {
                old.stop();
            }
        }

        /// What the media backend publishes: the current track of each kind.
        #[must_use]
        pub fn track_provider(&self) -> TrackProvider {
            let store = Rc::clone(&self.store);
            Rc::new(move |kind| store.borrow().current(kind))
        }

        /// A new track from `request`, kept as the one of `kind`.
        async fn open(
            &self,
            kind: TrackKind,
            request: &StreamRequest,
        ) -> Result<MediaStreamTrack, JsValue> {
            let devices = media_devices()
                .ok_or_else(|| JsValue::from_str("this page has no media devices"))?;
            let stream = get_user_media(&devices, request).await?;
            let track = first_track(&stream, kind)
                .ok_or_else(|| JsValue::from_str("the browser returned no track"))?;
            let replaced =
                self.store
                    .borrow_mut()
                    .open(kind, track.clone(), track.id(), track_device(&track));
            if let Some(old) = replaced {
                old.stop();
            }
            Ok(track)
        }

        /// The prepared track for `device_id`, or a new one from `request`, now owned by the
        /// returned handle. With a `preview`, the track's frames go there too.
        async fn capture(
            &self,
            kind: TrackKind,
            device_id: Option<&str>,
            request: StreamRequest,
            preview: Option<VideoFrameSink>,
        ) -> Result<CaptureHandle, JsValue> {
            let claimed = self.store.borrow_mut().claim(kind, device_id);
            let track = if let Some(track) = claimed {
                track
            } else {
                self.open(kind, &request).await?
            };
            let store = Rc::clone(&self.store);
            let track_id = track.id();
            let release: StopPump = Box::new(move || store.borrow_mut().release(kind, &track_id));
            let mut stops = vec![release];
            if let Some(sink) = preview {
                // The call still sends the track; only this user's own tile stays empty.
                match pump_video(&track, sink) {
                    Ok(stop) => stops.push(stop),
                    Err(error) => {
                        let (name, message) = dom_error_parts(&error);
                        tracing::warn!(?kind, %name, %message, "no preview of this track");
                    }
                }
            }
            Ok(capture_handle(vec![track], stops))
        }
    }

    impl AudioDevices for CallCapture {
        fn capabilities(&self) -> AudioDevicesCaps {
            self.audio.capabilities()
        }

        fn list_inputs(&self) -> BoxFuture<'_, Result<Vec<MediaDevice>, AudioDeviceError>> {
            self.audio.list_inputs()
        }

        fn list_outputs(&self) -> BoxFuture<'_, Result<Vec<MediaDevice>, AudioDeviceError>> {
            self.audio.list_outputs()
        }

        fn start_capture(
            &self,
            device_id: Option<String>,
            _sink: AudioFrameSink,
        ) -> BoxFuture<'_, Result<CaptureHandle, AudioDeviceError>> {
            Box::pin(async move {
                let request = microphone_constraints(device_id.as_deref());
                self.capture(TrackKind::Microphone, device_id.as_deref(), request, None)
                    .await
                    .map_err(|error| {
                        let (name, message) = dom_error_parts(&error);
                        audio_error(&name, &message, device_id.as_deref())
                    })
            })
        }

        fn start_playback(
            &self,
            device_id: Option<String>,
        ) -> BoxFuture<'_, Result<AudioPlayback, AudioDeviceError>> {
            self.audio.start_playback(device_id)
        }
    }

    impl CameraBackend for CallCapture {
        fn capabilities(&self) -> CameraCaps {
            self.camera.capabilities()
        }

        fn list(&self) -> BoxFuture<'_, Result<Vec<MediaDevice>, CameraError>> {
            self.camera.list()
        }

        fn start(
            &self,
            device_id: Option<String>,
            sink: VideoFrameSink,
        ) -> BoxFuture<'_, Result<CaptureHandle, CameraError>> {
            Box::pin(async move {
                let request = camera_constraints(device_id.as_deref());
                self.capture(TrackKind::Camera, device_id.as_deref(), request, Some(sink))
                    .await
                    .map_err(|error| {
                        let (name, message) = dom_error_parts(&error);
                        camera_error(&name, &message, device_id.as_deref())
                    })
            })
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const MIC: TrackKind = TrackKind::Microphone;

    fn prepared(device: &str) -> TrackStore<&'static str> {
        let mut store = TrackStore::default();
        assert_eq!(
            store.prepare(MIC, "pre", "pre-id".into(), device.into()),
            None
        );
        store
    }

    #[test]
    fn a_capture_takes_the_prepared_track_once() {
        let mut store = prepared("mic-1");
        assert_eq!(store.current(MIC), Some("pre"));
        assert_eq!(store.claim(MIC, None), Some("pre"));
        assert_eq!(
            store.claim(MIC, None),
            None,
            "a second capture opens its own"
        );
        assert_eq!(store.current(MIC), Some("pre"));
    }

    #[test]
    fn a_capture_of_another_device_does_not_take_it() {
        let mut store = prepared("mic-1");
        assert_eq!(store.claim(MIC, Some("mic-2")), None);
        assert_eq!(store.claim(MIC, Some("mic-1")), Some("pre"));
    }

    #[test]
    fn an_empty_device_id_means_the_default() {
        let mut store = prepared("mic-1");
        assert_eq!(store.claim(MIC, Some("")), Some("pre"));
    }

    #[test]
    fn opening_another_device_replaces_a_prepared_track_for_stopping() {
        let mut store = prepared("mic-1");
        assert_eq!(
            store.open(MIC, "new", "new-id".into(), "mic-2".into()),
            Some("pre")
        );
        assert_eq!(store.current(MIC), Some("new"));
    }

    #[test]
    fn a_device_switch_keeps_the_new_track_when_the_old_capture_stops() {
        let mut store = prepared("mic-1");
        store.claim(MIC, None);
        assert_eq!(
            store.open(MIC, "new", "new-id".into(), "mic-2".into()),
            None,
            "the old capture's handle stops its own track"
        );
        store.release(MIC, "pre-id");
        assert_eq!(store.current(MIC), Some("new"));
        store.release(MIC, "new-id");
        assert_eq!(store.current(MIC), None);
    }

    #[test]
    fn hanging_up_stops_only_what_no_capture_took() {
        let mut store = prepared("mic-1");
        store.prepare(TrackKind::Camera, "cam", "cam-id".into(), "cam-1".into());
        store.claim(MIC, None);
        assert_eq!(store.take_unclaimed(), ["cam"]);
        assert_eq!(store.current(TrackKind::Camera), None);
        assert_eq!(store.current(MIC), Some("pre"));
    }

    #[test]
    fn preparing_over_a_claimed_track_hands_the_new_one_back() {
        let mut store = prepared("mic-1");
        store.claim(MIC, None);
        assert_eq!(
            store.prepare(MIC, "late", "late-id".into(), "mic-1".into()),
            Some("late")
        );
        assert_eq!(store.current(MIC), Some("pre"));
    }
}
