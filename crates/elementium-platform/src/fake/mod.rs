//! Test doubles for every platform trait (contract rule 6).
//!
//! A fake is no more permissive than the real thing: wherever the real one can refuse, the
//! fake can be told to. Each fallible operation has a [`Script`]; set a refusal on it and the
//! next call to that operation returns it. With nothing scripted the fake succeeds with
//! plausible, non-empty data, so a test that forgot to script a refusal cannot pass by
//! accident on an empty `Ok`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use elementium_types::{AudioFrame, MediaDevice, MediaDeviceKind, VideoFrame, VideoPicture};

use crate::BoxFuture;
use crate::call_media::{
    CallMediaBackend, CallMediaCaps, CallState, CallStats, ConnectError, FrameKey, FrameSlot,
    KeyframeRequests, MediaSession, MediaWriter, ParticipantId, SessionError, SfuGrant, TrackId,
    TrackKind, TransportStats, UnsupportedMedia, WriteError,
};
use crate::capture::{AudioFrameSink, CaptureEnd, CaptureHandle, VideoFrameSink};
use crate::codec::{
    CodecCaps, CodecImpl, DecoderConfig, DecoderError, EncodedFrame, EncoderConfig, EncoderError,
    VideoCodec, VideoDecoder, VideoDecoderFactory, VideoEncoder, VideoEncoderFactory,
};
use crate::devices::{
    AudioDeviceError, AudioDevices, AudioDevicesCaps, AudioPlayback, CameraBackend, CameraCaps,
    CameraError,
};
use crate::screen::{
    CaptureStartError, PickError, PickRequest, ScreenCaptureBackend, ScreenCaptureCaps, ShareSource,
};
use crate::secret::{
    SecretDeleteError, SecretGetError, SecretSetError, SecretStore, SecretStoreCaps,
    SecretStoreKind, SecretValue,
};
use crate::share_audio::{AudioScope, ShareAudioBackend, ShareAudioCaps, ShareAudioError};
use crate::xr::{XrCaps, XrError, XrEvent, XrEventSink, XrRuntime};

mod encoded_share;
pub use encoded_share::{FakeEncodedShareProvider, FakeEncodedShareSource};

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One scripted refusal for one operation.
#[derive(Debug)]
pub struct Script<E>(Mutex<Option<E>>);

impl<E> Default for Script<E> {
    fn default() -> Self {
        Self(Mutex::new(None))
    }
}

impl<E> Script<E> {
    /// Make the next call to the operation fail with `error`.
    pub fn set(&self, error: E) {
        *lock(&self.0) = Some(error);
    }

    /// Consume the scripted refusal, if any.
    fn take(&self) -> Option<E> {
        lock(&self.0).take()
    }
}

fn video_frame() -> VideoFrame {
    VideoFrame {
        width: 2,
        height: 2,
        data: vec![0x80; 16],
        timestamp_us: 0,
    }
}

fn audio_frame() -> AudioFrame {
    AudioFrame {
        sample_rate: 48_000,
        channels: 1,
        data: vec![0.25; 480],
        timestamp_us: 0,
    }
}

fn device(id: &str, label: &str, kind: MediaDeviceKind) -> MediaDevice {
    MediaDevice {
        id: id.to_owned(),
        label: label.to_owned(),
        kind,
    }
}

fn running_handle() -> CaptureHandle {
    CaptureHandle::new(|| Ok(()))
}

/// Screen capture. Picks a monitor, delivers one frame on start.
#[derive(Debug)]
pub struct FakeScreenCapture {
    pub caps: ScreenCaptureCaps,
    pub pick: Script<PickError>,
    pub start: Script<CaptureStartError>,
    /// Shared by every capture this backend starts; signal it to play the shared window
    /// closing.
    pub source_end: CaptureEnd,
}

impl Default for FakeScreenCapture {
    fn default() -> Self {
        Self {
            caps: ScreenCaptureCaps {
                monitors: true,
                windows: true,
                app_audio: true,
            },
            pick: Script::default(),
            start: Script::default(),
            source_end: CaptureEnd::default(),
        }
    }
}

impl ScreenCaptureBackend for FakeScreenCapture {
    fn capabilities(&self) -> ScreenCaptureCaps {
        self.caps
    }

    fn pick(&self, request: PickRequest) -> BoxFuture<'_, Result<ShareSource, PickError>> {
        let refusal = self.pick.take();
        let caps = self.caps;
        Box::pin(async move {
            if let Some(error) = refusal {
                return Err(error);
            }
            if request.windows && caps.windows {
                Ok(ShareSource::Window {
                    id: "fake-window".to_owned(),
                    title: "Fake window".to_owned(),
                })
            } else if request.monitors && caps.monitors {
                Ok(ShareSource::Monitor {
                    id: "fake-monitor".to_owned(),
                    name: "Fake monitor".to_owned(),
                })
            } else {
                Err(PickError::Unsupported)
            }
        })
    }

    fn start(
        &self,
        _source: ShareSource,
        sink: VideoFrameSink,
    ) -> BoxFuture<'_, Result<CaptureHandle, CaptureStartError>> {
        let refusal = self.start.take();
        let end = self.source_end.clone();
        Box::pin(async move {
            if let Some(error) = refusal {
                return Err(error);
            }
            sink(video_frame().into());
            Ok(running_handle().with_end(end))
        })
    }
}

/// Share audio. Application scope for a window, the desktop mix for a monitor.
#[derive(Debug)]
pub struct FakeShareAudio {
    pub caps: ShareAudioCaps,
    pub start: Script<ShareAudioError>,
}

impl Default for FakeShareAudio {
    fn default() -> Self {
        Self {
            caps: ShareAudioCaps {
                application: true,
                system_mix: true,
            },
            start: Script::default(),
        }
    }
}

impl ShareAudioBackend for FakeShareAudio {
    fn capabilities(&self) -> ShareAudioCaps {
        self.caps
    }

    fn scope_for(&self, source: &ShareSource) -> AudioScope {
        match source {
            ShareSource::Window { title, .. } if self.caps.application => AudioScope::Application {
                name: title.clone(),
                stream: None,
            },
            ShareSource::Monitor { .. } if self.caps.system_mix => AudioScope::SystemMix,
            ShareSource::Window { .. } | ShareSource::Monitor { .. } => AudioScope::NoAudio,
        }
    }

    fn start(
        &self,
        scope: AudioScope,
        sink: AudioFrameSink,
    ) -> BoxFuture<'_, Result<CaptureHandle, ShareAudioError>> {
        let refusal = self.start.take();
        Box::pin(async move {
            if let Some(error) = refusal {
                return Err(error);
            }
            if scope == AudioScope::NoAudio {
                return Err(ShareAudioError::ScopeUnavailable { scope });
            }
            sink(audio_frame());
            Ok(running_handle())
        })
    }
}

/// Microphone and speaker.
#[derive(Debug)]
pub struct FakeAudioDevices {
    pub caps: AudioDevicesCaps,
    pub list: Script<AudioDeviceError>,
    pub capture: Script<AudioDeviceError>,
    pub playback: Script<AudioDeviceError>,
}

impl Default for FakeAudioDevices {
    fn default() -> Self {
        Self {
            caps: AudioDevicesCaps {
                input: true,
                output: true,
                select_output: true,
            },
            list: Script::default(),
            capture: Script::default(),
            playback: Script::default(),
        }
    }
}

impl AudioDevices for FakeAudioDevices {
    fn capabilities(&self) -> AudioDevicesCaps {
        self.caps
    }

    fn list_inputs(&self) -> BoxFuture<'_, Result<Vec<MediaDevice>, AudioDeviceError>> {
        let refusal = self.list.take();
        Box::pin(async move {
            refusal.map_or_else(
                || {
                    Ok(vec![device(
                        "fake-mic",
                        "Fake microphone",
                        MediaDeviceKind::AudioInput,
                    )])
                },
                Err,
            )
        })
    }

    fn list_outputs(&self) -> BoxFuture<'_, Result<Vec<MediaDevice>, AudioDeviceError>> {
        let refusal = self.list.take();
        Box::pin(async move {
            refusal.map_or_else(
                || {
                    Ok(vec![device(
                        "fake-out",
                        "Fake speaker",
                        MediaDeviceKind::AudioOutput,
                    )])
                },
                Err,
            )
        })
    }

    fn start_capture(
        &self,
        _device_id: Option<String>,
        sink: AudioFrameSink,
    ) -> BoxFuture<'_, Result<CaptureHandle, AudioDeviceError>> {
        let refusal = self.capture.take();
        Box::pin(async move {
            if let Some(error) = refusal {
                return Err(error);
            }
            sink(audio_frame());
            Ok(running_handle())
        })
    }

    fn start_playback(
        &self,
        _device_id: Option<String>,
    ) -> BoxFuture<'_, Result<AudioPlayback, AudioDeviceError>> {
        let refusal = self.playback.take();
        Box::pin(async move {
            refusal.map_or_else(
                || {
                    Ok(AudioPlayback {
                        sink: Arc::new(|_frame| {}),
                        handle: running_handle(),
                    })
                },
                Err,
            )
        })
    }
}

/// Camera.
#[derive(Debug)]
pub struct FakeCamera {
    pub caps: CameraCaps,
    pub list: Script<CameraError>,
    pub start: Script<CameraError>,
}

impl Default for FakeCamera {
    fn default() -> Self {
        Self {
            caps: CameraCaps { available: true },
            list: Script::default(),
            start: Script::default(),
        }
    }
}

impl CameraBackend for FakeCamera {
    fn capabilities(&self) -> CameraCaps {
        self.caps
    }

    fn list(&self) -> BoxFuture<'_, Result<Vec<MediaDevice>, CameraError>> {
        let refusal = self.list.take();
        Box::pin(async move {
            refusal.map_or_else(
                || {
                    Ok(vec![device(
                        "fake-cam",
                        "Fake camera",
                        MediaDeviceKind::VideoInput,
                    )])
                },
                Err,
            )
        })
    }

    fn start(
        &self,
        _device_id: Option<String>,
        sink: VideoFrameSink,
    ) -> BoxFuture<'_, Result<CaptureHandle, CameraError>> {
        let refusal = self.start.take();
        Box::pin(async move {
            if let Some(error) = refusal {
                return Err(error);
            }
            sink(video_frame().into());
            Ok(running_handle())
        })
    }
}

const FAKE_CODECS: [VideoCodec; 2] = [VideoCodec::Vp8, VideoCodec::H264];

fn fake_codec_caps() -> CodecCaps {
    CodecCaps {
        hardware: Vec::new(),
        software: FAKE_CODECS.to_vec(),
    }
}

fn fake_impl() -> CodecImpl {
    CodecImpl::Software {
        codec: "fake".to_owned(),
    }
}

/// Video encoder factory. Software only, VP8 and H.264.
#[derive(Debug, Default)]
pub struct FakeVideoEncoderFactory {
    pub create: Script<EncoderError>,
    pub encode: Arc<Script<EncoderError>>,
}

impl VideoEncoderFactory for FakeVideoEncoderFactory {
    fn capabilities(&self) -> CodecCaps {
        fake_codec_caps()
    }

    fn create_encoder(&self, config: EncoderConfig) -> Result<Box<dyn VideoEncoder>, EncoderError> {
        if let Some(error) = self.create.take() {
            return Err(error);
        }
        if !FAKE_CODECS.contains(&config.codec) {
            return Err(EncoderError::UnsupportedCodec {
                codec: config.codec,
            });
        }
        Ok(Box::new(FakeVideoEncoder {
            fail: Arc::clone(&self.encode),
            first: true,
        }))
    }
}

#[derive(Debug)]
struct FakeVideoEncoder {
    fail: Arc<Script<EncoderError>>,
    first: bool,
}

impl VideoEncoder for FakeVideoEncoder {
    fn implementation(&self) -> CodecImpl {
        fake_impl()
    }

    fn encode(
        &mut self,
        frame: &VideoFrame,
        force_keyframe: bool,
    ) -> Result<EncodedFrame, EncoderError> {
        if let Some(error) = self.fail.take() {
            return Err(error);
        }
        let keyframe = force_keyframe || self.first;
        self.first = false;
        Ok(EncodedFrame {
            data: vec![u8::from(keyframe), 0xAB],
            keyframe,
            timestamp_us: frame.timestamp_us,
        })
    }
}

/// Video decoder factory. Software only, VP8 and H.264.
#[derive(Debug, Default)]
pub struct FakeVideoDecoderFactory {
    pub create: Script<DecoderError>,
    pub decode: Arc<Script<DecoderError>>,
}

impl VideoDecoderFactory for FakeVideoDecoderFactory {
    fn capabilities(&self) -> CodecCaps {
        fake_codec_caps()
    }

    fn create_decoder(&self, config: DecoderConfig) -> Result<Box<dyn VideoDecoder>, DecoderError> {
        if let Some(error) = self.create.take() {
            return Err(error);
        }
        if !FAKE_CODECS.contains(&config.codec) {
            return Err(DecoderError::UnsupportedCodec {
                codec: config.codec,
            });
        }
        Ok(Box::new(FakeVideoDecoder {
            fail: Arc::clone(&self.decode),
        }))
    }
}

#[derive(Debug)]
struct FakeVideoDecoder {
    fail: Arc<Script<DecoderError>>,
}

impl VideoDecoder for FakeVideoDecoder {
    fn implementation(&self) -> CodecImpl {
        fake_impl()
    }

    fn decode(&mut self, frame: &EncodedFrame) -> Result<VideoFrame, DecoderError> {
        if let Some(error) = self.fail.take() {
            return Err(error);
        }
        Ok(VideoFrame {
            timestamp_us: frame.timestamp_us,
            ..video_frame()
        })
    }
}

/// Call media. Joins any grant, tracks what is published, keeps the keys it is given.
#[derive(Debug, Default)]
pub struct FakeCallMedia {
    pub connect: Script<ConnectError>,
    /// Consumed by the next fallible call on any session this backend created.
    pub session: Arc<Script<SessionError>>,
    /// One slot per track id a session handed out, shared with every session this backend
    /// created.
    frames: Arc<Mutex<HashMap<TrackId, FrameSlot>>>,
    /// Reports waiting for a session to hand them out, shared with every session.
    unsupported: Arc<Mutex<Vec<UnsupportedMedia>>>,
    /// Every encoded frame written through a session's writer, shared with every session.
    written: Arc<Mutex<Vec<(TrackKind, usize)>>>,
    /// Keyframe asks from [`FakeCallMedia::request_keyframe`], shared with every session.
    keyframes: Arc<KeyframeRequests>,
    /// The last size announced for each video track, shared with every session.
    sizes: Arc<Mutex<HashMap<TrackKind, (u32, u32)>>>,
    /// How many more screen frames come by before the screen track can be sent, from
    /// [`FakeCallMedia::screen_not_ready_for`], shared with every session.
    screen_not_ready: Arc<AtomicU64>,
    /// Who every session says is speaking, from [`FakeCallMedia::set_speakers`].
    speakers: Arc<Mutex<Vec<ParticipantId>>>,
    /// Who every session says is sharing, from [`FakeCallMedia::set_sharers`].
    sharers: Arc<Mutex<Vec<ParticipantId>>>,
    /// Every volume and share-audio change any session was asked for, in order.
    playback: Arc<Mutex<Vec<PlaybackChange>>>,
    /// Which dictated codecs sessions accept, and what each publish asked for.
    publish_rules: Arc<PublishRules>,
}

/// How sessions answer [`MediaSession::publish_with`], and what they were asked.
#[derive(Debug, Default)]
struct PublishRules {
    /// `None`: any dictated codec is allowed, as when the SFU names none.
    allowed: Mutex<Option<Vec<crate::codec::VideoCodec>>>,
    asked: Mutex<Vec<(TrackKind, crate::call_media::PublishSpec)>>,
}

/// A change to how remote audio plays, as a session was asked for it.
#[derive(Debug, Clone, PartialEq)]
pub enum PlaybackChange {
    Volume { user_id: String, gain: f32 },
    ShareAudioHeard { user_id: String, heard: bool },
    ShareVolume { user_id: String, gain: f32 },
}

/// Records what is written, as (track, byte count).
#[derive(Debug)]
struct FakeWriter {
    written: Arc<Mutex<Vec<(TrackKind, usize)>>>,
    keyframes: Arc<KeyframeRequests>,
    sizes: Arc<Mutex<HashMap<TrackKind, (u32, u32)>>>,
    screen_not_ready: Arc<AtomicU64>,
}

impl FakeWriter {
    /// Count one screen frame coming by; `true` while the screen track cannot be sent yet.
    fn screen_frame_finds_it_not_ready(&self) -> bool {
        self.screen_not_ready
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |left| {
                left.checked_sub(1)
            })
            .is_ok()
    }
}

impl MediaWriter for FakeWriter {
    fn write(
        &self,
        track: TrackKind,
        media: elementium_types::PlaintextMedia,
    ) -> Result<(), WriteError> {
        if track == TrackKind::Screen && self.screen_frame_finds_it_not_ready() {
            // As the real transport: taken, then lost where the caller cannot see.
            return Ok(());
        }
        lock(&self.written).push((track, media.len()));
        Ok(())
    }

    fn video_ready(&self, track: TrackKind) -> bool {
        track != TrackKind::Screen || !self.screen_frame_finds_it_not_ready()
    }

    fn take_keyframe_request(&self, track: TrackKind) -> bool {
        self.keyframes.take(track)
    }

    fn announce_video_size(&self, track: TrackKind, width: u32, height: u32) {
        lock(&self.sizes).insert(track, (width, height));
    }
}

impl FakeCallMedia {
    /// The size last announced for `track` through any session's writer, if any.
    #[must_use]
    pub fn announced_size(&self, track: TrackKind) -> Option<(u32, u32)> {
        lock(&self.sizes).get(&track).copied()
    }

    /// Leave the screen track unable to send until `frames` screen frames have come by, as
    /// a real one is between its offer and the answer: a frame written meanwhile is taken
    /// and lost, and [`MediaWriter::video_ready`] says `false`.
    pub fn screen_not_ready_for(&self, frames: u64) {
        self.screen_not_ready.store(frames, Ordering::Release);
    }

    /// Play a receiver asking for a keyframe of `track`, as the SFU's PLI would.
    pub fn request_keyframe(&self, track: TrackKind) {
        self.keyframes.request(track);
    }

    /// Each encoded frame written through any session's writer so far: the track and its size
    /// in bytes.
    #[must_use]
    pub fn written(&self) -> Vec<(TrackKind, usize)> {
        lock(&self.written).clone()
    }

    /// Queue a report that `media` cannot be shown; a session returns it once.
    pub fn report_unsupported(&self, media: UnsupportedMedia) {
        lock(&self.unsupported).push(media);
    }

    /// Play the SFU reporting `speakers` as the devices speaking now, on every session.
    pub fn set_speakers(&self, speakers: Vec<ParticipantId>) {
        *lock(&self.speakers) = speakers;
    }

    /// Play the SFU reporting `sharers` as the devices sharing a screen now, on every session.
    pub fn set_sharers(&self, sharers: Vec<ParticipantId>) {
        *lock(&self.sharers) = sharers;
    }

    /// Every volume and share-audio change any session was asked for so far, in order.
    #[must_use]
    pub fn playback_changes(&self) -> Vec<PlaybackChange> {
        lock(&self.playback).clone()
    }

    /// Play an SFU that lets this client publish only `codecs`: a dictated codec outside them
    /// is refused with [`SessionError::CodecNotAllowed`].
    pub fn allow_codecs(&self, codecs: Vec<crate::codec::VideoCodec>) {
        *lock(&self.publish_rules.allowed) = Some(codecs);
    }

    /// Every `publish_with` any session was asked for, in order; plain `publish` calls are
    /// not listed.
    #[must_use]
    pub fn publish_specs(&self) -> Vec<(TrackKind, crate::call_media::PublishSpec)> {
        lock(&self.publish_rules.asked).clone()
    }

    /// Deliver `frame` as the newest decoded frame of `track_id`, replacing one nobody took.
    /// Returns `false` when no session handed out that track id.
    pub fn push_frame(&self, track_id: &TrackId, frame: impl Into<VideoPicture>) -> bool {
        lock(&self.frames).get(track_id).is_some_and(|slot| {
            slot.put(frame);
            true
        })
    }
}

impl CallMediaBackend for FakeCallMedia {
    fn capabilities(&self) -> CallMediaCaps {
        CallMediaCaps {
            frame_e2ee: true,
            screen_share: true,
        }
    }

    fn connect(
        &self,
        _sfu: SfuGrant,
    ) -> BoxFuture<'_, Result<Box<dyn MediaSession>, ConnectError>> {
        let refusal = self.connect.take();
        let fail = Arc::clone(&self.session);
        let frames = Arc::clone(&self.frames);
        let unsupported = Arc::clone(&self.unsupported);
        let written = Arc::clone(&self.written);
        let keyframes = Arc::clone(&self.keyframes);
        let sizes = Arc::clone(&self.sizes);
        let screen_not_ready = Arc::clone(&self.screen_not_ready);
        let speakers = Arc::clone(&self.speakers);
        let sharers = Arc::clone(&self.sharers);
        let playback = Arc::clone(&self.playback);
        let publish_rules = Arc::clone(&self.publish_rules);
        Box::pin(async move {
            if let Some(error) = refusal {
                return Err(error);
            }
            let session: Box<dyn MediaSession> = Box::new(FakeMediaSession {
                publish_rules,
                fail,
                frames,
                unsupported,
                writer: Arc::new(FakeWriter {
                    written,
                    keyframes,
                    sizes,
                    screen_not_ready,
                }),
                published: Mutex::new(Vec::new()),
                keys: Mutex::new(Vec::new()),
                next_id: AtomicU64::new(1),
                speakers,
                sharers,
                playback,
            });
            Ok(session)
        })
    }
}

#[derive(Debug)]
struct FakeMediaSession {
    publish_rules: Arc<PublishRules>,
    fail: Arc<Script<SessionError>>,
    frames: Arc<Mutex<HashMap<TrackId, FrameSlot>>>,
    unsupported: Arc<Mutex<Vec<UnsupportedMedia>>>,
    writer: Arc<FakeWriter>,
    published: Mutex<Vec<TrackId>>,
    keys: Mutex<Vec<(ParticipantId, u8)>>,
    next_id: AtomicU64,
    speakers: Arc<Mutex<Vec<ParticipantId>>>,
    sharers: Arc<Mutex<Vec<ParticipantId>>>,
    playback: Arc<Mutex<Vec<PlaybackChange>>>,
}

impl FakeMediaSession {
    fn new_track_id(&self) -> TrackId {
        let id = TrackId(format!(
            "fake-track-{}",
            self.next_id.fetch_add(1, Ordering::Relaxed)
        ));
        lock(&self.frames).insert(id.clone(), FrameSlot::default());
        id
    }
}

impl MediaSession for FakeMediaSession {
    fn publish_with(
        &self,
        track: TrackKind,
        spec: crate::call_media::PublishSpec,
    ) -> BoxFuture<'_, Result<TrackId, SessionError>> {
        lock(&self.publish_rules.asked).push((track, spec));
        let refused = spec.codec.filter(|codec| {
            lock(&self.publish_rules.allowed)
                .as_ref()
                .is_some_and(|allowed| !allowed.contains(codec))
        });
        match refused {
            Some(codec) => Box::pin(async move { Err(SessionError::CodecNotAllowed { codec }) }),
            None => self.publish(track),
        }
    }

    fn publish(&self, _track: TrackKind) -> BoxFuture<'_, Result<TrackId, SessionError>> {
        let refusal = self.fail.take();
        Box::pin(async move {
            if let Some(error) = refusal {
                return Err(error);
            }
            let id = self.new_track_id();
            lock(&self.published).push(id.clone());
            Ok(id)
        })
    }

    fn unpublish(&self, track_id: TrackId) -> BoxFuture<'_, Result<(), SessionError>> {
        let refusal = self.fail.take();
        Box::pin(async move {
            if let Some(error) = refusal {
                return Err(error);
            }
            let mut published = lock(&self.published);
            let removed = published
                .iter()
                .position(|id| *id == track_id)
                .map(|position| published.remove(position));
            drop(published);
            removed
                .map(|_| ())
                .ok_or(SessionError::TrackNotFound { track_id })
        })
    }

    fn subscribe(
        &self,
        _participant: ParticipantId,
        _track: TrackKind,
    ) -> BoxFuture<'_, Result<TrackId, SessionError>> {
        let refusal = self.fail.take();
        Box::pin(async move { refusal.map_or_else(|| Ok(self.new_track_id()), Err) })
    }

    fn set_frame_key(
        &self,
        participant: ParticipantId,
        index: u8,
        _key: FrameKey,
    ) -> Result<(), SessionError> {
        if let Some(error) = self.fail.take() {
            return Err(error);
        }
        lock(&self.keys).push((participant, index));
        Ok(())
    }

    fn frame_slot(&self, track_id: &TrackId) -> Option<FrameSlot> {
        lock(&self.frames).get(track_id).cloned()
    }

    fn take_unsupported_media(&self) -> Vec<UnsupportedMedia> {
        std::mem::take(&mut *lock(&self.unsupported))
    }

    fn active_speakers(&self) -> Vec<ParticipantId> {
        lock(&self.speakers).clone()
    }

    fn screen_sharers(&self) -> Vec<ParticipantId> {
        lock(&self.sharers).clone()
    }

    fn camera_senders(&self) -> Option<Vec<ParticipantId>> {
        None
    }

    fn set_volume(&self, user_id: &str, gain: f32) {
        lock(&self.playback).push(PlaybackChange::Volume {
            user_id: user_id.to_owned(),
            gain,
        });
    }

    fn set_share_audio_heard(&self, user_id: &str, heard: bool) {
        lock(&self.playback).push(PlaybackChange::ShareAudioHeard {
            user_id: user_id.to_owned(),
            heard,
        });
    }

    fn set_share_volume(&self, user_id: &str, gain: f32) {
        lock(&self.playback).push(PlaybackChange::ShareVolume {
            user_id: user_id.to_owned(),
            gain,
        });
    }

    fn media_writer(&self) -> Option<Arc<dyn MediaWriter>> {
        let writer: Arc<dyn MediaWriter> = self.writer.clone();
        Some(writer)
    }

    fn stats(&self) -> TransportStats {
        TransportStats {
            call: CallStats {
                state: CallState::Connected,
                keys_received: u64::try_from(lock(&self.keys).len()).unwrap_or(u64::MAX),
                ..CallStats::default()
            },
            ..TransportStats::default()
        }
    }
}

/// In-memory secret store.
#[derive(Debug)]
pub struct FakeSecretStore {
    pub kind: SecretStoreKind,
    pub get: Script<SecretGetError>,
    pub set: Script<SecretSetError>,
    pub delete: Script<SecretDeleteError>,
    entries: Mutex<HashMap<String, SecretValue>>,
}

impl Default for FakeSecretStore {
    fn default() -> Self {
        Self {
            kind: SecretStoreKind::Memory,
            get: Script::default(),
            set: Script::default(),
            delete: Script::default(),
            entries: Mutex::new(HashMap::new()),
        }
    }
}

impl SecretStore for FakeSecretStore {
    fn capabilities(&self) -> SecretStoreCaps {
        SecretStoreCaps { persistent: false }
    }

    fn kind(&self) -> SecretStoreKind {
        self.kind
    }

    fn get<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<SecretValue, SecretGetError>> {
        let refusal = self.get.take();
        Box::pin(async move {
            if let Some(error) = refusal {
                return Err(error);
            }
            lock(&self.entries)
                .get(key)
                .cloned()
                .ok_or_else(|| SecretGetError::NotFound {
                    key: key.to_owned(),
                })
        })
    }

    fn set<'a>(
        &'a self,
        key: &'a str,
        value: SecretValue,
    ) -> BoxFuture<'a, Result<(), SecretSetError>> {
        let refusal = self.set.take();
        Box::pin(async move {
            if let Some(error) = refusal {
                return Err(error);
            }
            lock(&self.entries).insert(key.to_owned(), value);
            Ok(())
        })
    }

    fn delete<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<(), SecretDeleteError>> {
        let refusal = self.delete.take();
        Box::pin(async move {
            if let Some(error) = refusal {
                return Err(error);
            }
            lock(&self.entries)
                .remove(key)
                .map(|_| ())
                .ok_or_else(|| SecretDeleteError::NotFound {
                    key: key.to_owned(),
                })
        })
    }
}

/// Headset runtime. Tests push events with [`FakeXr::emit`].
pub struct FakeXr {
    pub caps: XrCaps,
    pub begin: Script<XrError>,
    pub subscribe: Script<XrError>,
    running: AtomicBool,
    sinks: Mutex<Vec<XrEventSink>>,
}

impl Default for FakeXr {
    fn default() -> Self {
        Self {
            caps: XrCaps { immersive: true },
            begin: Script::default(),
            subscribe: Script::default(),
            running: AtomicBool::new(false),
            sinks: Mutex::new(Vec::new()),
        }
    }
}

impl std::fmt::Debug for FakeXr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FakeXr")
            .field("caps", &self.caps)
            .field("running", &self.running)
            .finish_non_exhaustive()
    }
}

impl FakeXr {
    /// Deliver `event` to every subscriber, as the runtime would.
    pub fn emit(&self, event: XrEvent) {
        for sink in lock(&self.sinks).iter() {
            sink(event);
        }
    }
}

impl XrRuntime for FakeXr {
    fn capabilities(&self) -> XrCaps {
        self.caps
    }

    fn begin_session(&self) -> BoxFuture<'_, Result<(), XrError>> {
        let refusal = self.begin.take();
        Box::pin(async move {
            if let Some(error) = refusal {
                return Err(error);
            }
            if !self.caps.immersive {
                return Err(XrError::NotAvailable);
            }
            if self.running.swap(true, Ordering::SeqCst) {
                return Err(XrError::AlreadyRunning);
            }
            self.emit(XrEvent::SessionStarted);
            Ok(())
        })
    }

    fn end_session(&self) -> BoxFuture<'_, Result<(), XrError>> {
        Box::pin(async move {
            if !self.running.swap(false, Ordering::SeqCst) {
                return Err(XrError::NotRunning);
            }
            self.emit(XrEvent::SessionEnded);
            Ok(())
        })
    }

    fn subscribe(&self, sink: XrEventSink) -> Result<(), XrError> {
        if let Some(error) = self.subscribe.take() {
            return Err(error);
        }
        if !self.caps.immersive {
            return Err(XrError::NotAvailable);
        }
        lock(&self.sinks).push(sink);
        Ok(())
    }
}

/// A network watch a test drives: [`FakeNetworkWatch::change`] reports a change to every live
/// watch, and [`FakeNetworkWatch::refuse`] makes the next `watch` fail as a sandbox would.
#[derive(Default, Clone)]
pub struct FakeNetworkWatch {
    sinks: Arc<Mutex<Vec<std::sync::Weak<crate::NetworkChangeSink>>>>,
    refuse: Arc<AtomicBool>,
}

impl std::fmt::Debug for FakeNetworkWatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FakeNetworkWatch")
            .field("watching", &self.watching())
            .finish_non_exhaustive()
    }
}

impl FakeNetworkWatch {
    /// Reports one network change to every watch whose guard is still alive.
    pub fn change(&self) {
        let sinks: Vec<_> = lock(&self.sinks)
            .iter()
            .filter_map(std::sync::Weak::upgrade)
            .collect();
        for sink in sinks {
            sink();
        }
    }

    /// How many watches are live (their guards not dropped).
    #[must_use]
    pub fn watching(&self) -> usize {
        lock(&self.sinks)
            .iter()
            .filter(|sink| sink.strong_count() > 0)
            .count()
    }

    /// The next `watch` fails with [`crate::NetworkWatchError::Unavailable`].
    pub fn refuse(&self) {
        self.refuse.store(true, Ordering::Release);
    }
}

impl crate::NetworkWatch for FakeNetworkWatch {
    fn watch(
        &self,
        on_change: crate::NetworkChangeSink,
    ) -> Result<crate::BoxAny, crate::NetworkWatchError> {
        if self.refuse.swap(false, Ordering::AcqRel) {
            return Err(crate::NetworkWatchError::Unavailable(
                "scripted refusal".into(),
            ));
        }
        // The guard owns the sink; the fake only keeps a weak handle, so dropping the guard
        // ends the watch exactly as the real one does.
        let guard = Arc::new(on_change);
        lock(&self.sinks).push(Arc::downgrade(&guard));
        Ok(Box::new(guard))
    }
}
