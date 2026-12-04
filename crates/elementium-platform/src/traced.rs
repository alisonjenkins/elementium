//! `Traced<B>`: wraps any backend so every trait call runs in a span named for the operation
//! and carrying the caller's correlation id, and failures are recorded by variant
//! (constitution II, VI).
//!
//! Span names are `<surface>.<operation>`, for example `screen.pick`. A failure is one
//! `WARN` event inside that span with the error's variant name in the `variant` field, so a
//! log reader can count refusals (`Cancelled` against `PermissionDenied`) without parsing
//! messages.

use std::fmt::{Debug, Display};

use elementium_types::{CorrelationId, MediaDevice, VideoFrame};
use tracing::{Instrument, Span};

use crate::BoxFuture;
use crate::call_media::{
    CallMediaBackend, CallMediaCaps, ConnectError, FrameKey, FrameSlot, MediaSession,
    ParticipantId, PublishSpec, SessionError, SfuGrant, TrackId, TrackKind, TransportStats,
    UnsupportedMedia,
};
use crate::capture::{AudioFrameSink, CaptureHandle, VideoFrameSink};
use crate::codec::{
    CodecCaps, CodecImpl, DecoderConfig, DecoderError, EncodedFrame, EncoderConfig, EncoderError,
    VideoDecoder, VideoDecoderFactory, VideoEncoder, VideoEncoderFactory,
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
use crate::share_audio::{
    AudioScope, ShareAudioBackend, ShareAudioCaps, ShareAudioError, StreamActivity,
};
use crate::sound::{SoundClip, SoundError, SoundOutput};
use crate::xr::{XrCaps, XrError, XrEventSink, XrRuntime};

/// A backend wrapped so each call is traced.
#[derive(Debug)]
pub struct Traced<B> {
    inner: B,
    correlation: CorrelationId,
}

impl<B> Traced<B> {
    /// Wrap `inner`; every span carries `correlation`.
    pub const fn new(inner: B, correlation: CorrelationId) -> Self {
        Self { inner, correlation }
    }

    pub const fn inner(&self) -> &B {
        &self.inner
    }
}

macro_rules! op_span {
    ($self:expr, $name:literal) => {
        tracing::info_span!($name, correlation_id = %$self.correlation)
    };
}

/// The leading identifier of an error's `Debug` output: its variant name.
fn variant_of(error: &dyn Debug) -> String {
    format!("{error:?}")
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect()
}

fn record_failure<T, E: Debug + Display>(span: &Span, result: Result<T, E>) -> Result<T, E> {
    if let Err(error) = &result {
        span.in_scope(|| {
            tracing::warn!(variant = %variant_of(error), error = %error, "platform call failed");
        });
    }
    result
}

fn traced_future<'a, T: 'a, E: Debug + Display + 'a>(
    span: Span,
    future: BoxFuture<'a, Result<T, E>>,
) -> BoxFuture<'a, Result<T, E>> {
    Box::pin(async move {
        let result = future.instrument(span.clone()).await;
        record_failure(&span, result)
    })
}

fn traced_call<T, E: Debug + Display>(
    span: &Span,
    call: impl FnOnce() -> Result<T, E>,
) -> Result<T, E> {
    let result = span.in_scope(call);
    record_failure(span, result)
}

impl<B: ScreenCaptureBackend> ScreenCaptureBackend for Traced<B> {
    fn capabilities(&self) -> ScreenCaptureCaps {
        op_span!(self, "screen.capabilities").in_scope(|| self.inner.capabilities())
    }

    fn pick(&self, request: PickRequest) -> BoxFuture<'_, Result<ShareSource, PickError>> {
        traced_future(op_span!(self, "screen.pick"), self.inner.pick(request))
    }

    fn start(
        &self,
        source: ShareSource,
        sink: VideoFrameSink,
    ) -> BoxFuture<'_, Result<CaptureHandle, CaptureStartError>> {
        traced_future(
            op_span!(self, "screen.start"),
            self.inner.start(source, sink),
        )
    }
}

impl<B: ShareAudioBackend> ShareAudioBackend for Traced<B> {
    fn capabilities(&self) -> ShareAudioCaps {
        op_span!(self, "share_audio.capabilities").in_scope(|| self.inner.capabilities())
    }

    fn scope_for(&self, source: &ShareSource) -> AudioScope {
        op_span!(self, "share_audio.scope_for").in_scope(|| self.inner.scope_for(source))
    }

    fn choices(&self, source: &ShareSource) -> Vec<AudioScope> {
        op_span!(self, "share_audio.choices").in_scope(|| self.inner.choices(source))
    }

    fn stream_activity(&self, source: &ShareSource) -> Vec<StreamActivity> {
        op_span!(self, "share_audio.stream_activity")
            .in_scope(|| self.inner.stream_activity(source))
    }

    fn start(
        &self,
        scope: AudioScope,
        sink: AudioFrameSink,
    ) -> BoxFuture<'_, Result<CaptureHandle, ShareAudioError>> {
        traced_future(
            op_span!(self, "share_audio.start"),
            self.inner.start(scope, sink),
        )
    }
}

impl<B: AudioDevices> AudioDevices for Traced<B> {
    fn capabilities(&self) -> AudioDevicesCaps {
        op_span!(self, "audio_devices.capabilities").in_scope(|| self.inner.capabilities())
    }

    fn list_inputs(&self) -> BoxFuture<'_, Result<Vec<MediaDevice>, AudioDeviceError>> {
        traced_future(
            op_span!(self, "audio_devices.list_inputs"),
            self.inner.list_inputs(),
        )
    }

    fn list_outputs(&self) -> BoxFuture<'_, Result<Vec<MediaDevice>, AudioDeviceError>> {
        traced_future(
            op_span!(self, "audio_devices.list_outputs"),
            self.inner.list_outputs(),
        )
    }

    fn start_capture(
        &self,
        device_id: Option<String>,
        sink: AudioFrameSink,
    ) -> BoxFuture<'_, Result<CaptureHandle, AudioDeviceError>> {
        traced_future(
            op_span!(self, "audio_devices.start_capture"),
            self.inner.start_capture(device_id, sink),
        )
    }

    fn start_playback(
        &self,
        device_id: Option<String>,
    ) -> BoxFuture<'_, Result<AudioPlayback, AudioDeviceError>> {
        traced_future(
            op_span!(self, "audio_devices.start_playback"),
            self.inner.start_playback(device_id),
        )
    }
}

impl<B: CameraBackend> CameraBackend for Traced<B> {
    fn capabilities(&self) -> CameraCaps {
        op_span!(self, "camera.capabilities").in_scope(|| self.inner.capabilities())
    }

    fn list(&self) -> BoxFuture<'_, Result<Vec<MediaDevice>, CameraError>> {
        traced_future(op_span!(self, "camera.list"), self.inner.list())
    }

    fn start(
        &self,
        device_id: Option<String>,
        sink: VideoFrameSink,
    ) -> BoxFuture<'_, Result<CaptureHandle, CameraError>> {
        traced_future(
            op_span!(self, "camera.start"),
            self.inner.start(device_id, sink),
        )
    }
}

impl<B: VideoEncoder> VideoEncoder for Traced<B> {
    fn implementation(&self) -> CodecImpl {
        op_span!(self, "video_encoder.implementation").in_scope(|| self.inner.implementation())
    }

    fn encode(
        &mut self,
        frame: &VideoFrame,
        force_keyframe: bool,
    ) -> Result<EncodedFrame, EncoderError> {
        let span = op_span!(self, "video_encoder.encode");
        let inner = &mut self.inner;
        traced_call(&span, || inner.encode(frame, force_keyframe))
    }
}

impl<B: VideoEncoderFactory> VideoEncoderFactory for Traced<B> {
    fn capabilities(&self) -> CodecCaps {
        op_span!(self, "encoder_factory.capabilities").in_scope(|| self.inner.capabilities())
    }

    fn create_encoder(&self, config: EncoderConfig) -> Result<Box<dyn VideoEncoder>, EncoderError> {
        let span = op_span!(self, "encoder_factory.create_encoder");
        let encoder = traced_call(&span, || self.inner.create_encoder(config))?;
        Ok(Box::new(Traced::new(encoder, self.correlation.clone())))
    }
}

impl<B: VideoDecoder> VideoDecoder for Traced<B> {
    fn implementation(&self) -> CodecImpl {
        op_span!(self, "video_decoder.implementation").in_scope(|| self.inner.implementation())
    }

    fn decode(&mut self, frame: &EncodedFrame) -> Result<VideoFrame, DecoderError> {
        let span = op_span!(self, "video_decoder.decode");
        let inner = &mut self.inner;
        traced_call(&span, || inner.decode(frame))
    }
}

impl<B: VideoDecoderFactory> VideoDecoderFactory for Traced<B> {
    fn capabilities(&self) -> CodecCaps {
        op_span!(self, "decoder_factory.capabilities").in_scope(|| self.inner.capabilities())
    }

    fn create_decoder(&self, config: DecoderConfig) -> Result<Box<dyn VideoDecoder>, DecoderError> {
        let span = op_span!(self, "decoder_factory.create_decoder");
        let decoder = traced_call(&span, || self.inner.create_decoder(config))?;
        Ok(Box::new(Traced::new(decoder, self.correlation.clone())))
    }
}

impl<B: MediaSession> MediaSession for Traced<B> {
    fn publish(&self, track: TrackKind) -> BoxFuture<'_, Result<TrackId, SessionError>> {
        traced_future(
            op_span!(self, "media_session.publish"),
            self.inner.publish(track),
        )
    }

    fn publish_with(
        &self,
        track: TrackKind,
        spec: PublishSpec,
    ) -> BoxFuture<'_, Result<TrackId, SessionError>> {
        traced_future(
            op_span!(self, "media_session.publish_with"),
            self.inner.publish_with(track, spec),
        )
    }

    fn unpublish(&self, track_id: TrackId) -> BoxFuture<'_, Result<(), SessionError>> {
        traced_future(
            op_span!(self, "media_session.unpublish"),
            self.inner.unpublish(track_id),
        )
    }

    fn subscribe(
        &self,
        participant: ParticipantId,
        track: TrackKind,
    ) -> BoxFuture<'_, Result<TrackId, SessionError>> {
        traced_future(
            op_span!(self, "media_session.subscribe"),
            self.inner.subscribe(participant, track),
        )
    }

    fn set_frame_key(
        &self,
        participant: ParticipantId,
        index: u8,
        key: FrameKey,
    ) -> Result<(), SessionError> {
        let span = op_span!(self, "media_session.set_frame_key");
        traced_call(&span, || self.inner.set_frame_key(participant, index, key))
    }

    fn stats(&self) -> TransportStats {
        op_span!(self, "media_session.stats").in_scope(|| self.inner.stats())
    }

    fn frame_slot(&self, track_id: &TrackId) -> Option<FrameSlot> {
        self.inner.frame_slot(track_id)
    }

    fn take_unsupported_media(&self) -> Vec<UnsupportedMedia> {
        self.inner.take_unsupported_media()
    }

    fn media_writer(&self) -> Option<std::sync::Arc<dyn crate::call_media::MediaWriter>> {
        self.inner.media_writer()
    }

    fn active_speakers(&self) -> Vec<crate::call_media::ParticipantId> {
        self.inner.active_speakers()
    }

    fn screen_sharers(&self) -> Vec<crate::call_media::ParticipantId> {
        self.inner.screen_sharers()
    }

    fn camera_senders(&self) -> Option<Vec<ParticipantId>> {
        self.inner.camera_senders()
    }

    fn microphone_senders(&self) -> Option<Vec<ParticipantId>> {
        self.inner.microphone_senders()
    }

    fn set_volume(&self, user_id: &str, gain: f32) {
        tracing::debug!(user_id, gain, "call.set_volume");
        self.inner.set_volume(user_id, gain);
    }

    fn set_share_audio_heard(&self, user_id: &str, heard: bool) {
        tracing::debug!(user_id, heard, "call.set_share_audio_heard");
        self.inner.set_share_audio_heard(user_id, heard);
    }

    fn set_share_volume(&self, user_id: &str, gain: f32) {
        tracing::debug!(user_id, gain, "call.set_share_volume");
        self.inner.set_share_volume(user_id, gain);
    }

    fn on_sfu(&self, participant: &ParticipantId) -> Option<bool> {
        self.inner.on_sfu(participant)
    }

    fn set_participant_identities(&self, identities: Vec<(String, ParticipantId)>) {
        tracing::debug!(count = identities.len(), "call.set_participant_identities");
        self.inner.set_participant_identities(identities);
    }
}

impl<B: CallMediaBackend> CallMediaBackend for Traced<B> {
    fn capabilities(&self) -> CallMediaCaps {
        op_span!(self, "call_media.capabilities").in_scope(|| self.inner.capabilities())
    }

    fn connect(&self, sfu: SfuGrant) -> BoxFuture<'_, Result<Box<dyn MediaSession>, ConnectError>> {
        let connecting = traced_future(
            op_span!(self, "call_media.connect"),
            self.inner.connect(sfu),
        );
        let correlation = self.correlation.clone();
        Box::pin(async move {
            let session = connecting.await?;
            let traced: Box<dyn MediaSession> = Box::new(Traced::new(session, correlation));
            Ok(traced)
        })
    }
}

impl<B: SecretStore> SecretStore for Traced<B> {
    fn capabilities(&self) -> SecretStoreCaps {
        op_span!(self, "secret.capabilities").in_scope(|| self.inner.capabilities())
    }

    fn kind(&self) -> SecretStoreKind {
        op_span!(self, "secret.kind").in_scope(|| self.inner.kind())
    }

    fn get<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<SecretValue, SecretGetError>> {
        traced_future(op_span!(self, "secret.get"), self.inner.get(key))
    }

    fn set<'a>(
        &'a self,
        key: &'a str,
        value: SecretValue,
    ) -> BoxFuture<'a, Result<(), SecretSetError>> {
        traced_future(op_span!(self, "secret.set"), self.inner.set(key, value))
    }

    fn delete<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<(), SecretDeleteError>> {
        traced_future(op_span!(self, "secret.delete"), self.inner.delete(key))
    }
}

impl<B: SoundOutput> SoundOutput for Traced<B> {
    fn play(&self, clip: SoundClip, volume: f32) -> Result<(), SoundError> {
        let span = op_span!(self, "sound.play");
        traced_call(&span, || self.inner.play(clip, volume))
    }
}

impl<B: XrRuntime> XrRuntime for Traced<B> {
    fn capabilities(&self) -> XrCaps {
        op_span!(self, "xr.capabilities").in_scope(|| self.inner.capabilities())
    }

    fn begin_session(&self) -> BoxFuture<'_, Result<(), XrError>> {
        traced_future(
            op_span!(self, "xr.begin_session"),
            self.inner.begin_session(),
        )
    }

    fn end_session(&self) -> BoxFuture<'_, Result<(), XrError>> {
        traced_future(op_span!(self, "xr.end_session"), self.inner.end_session())
    }

    fn subscribe(&self, sink: XrEventSink) -> Result<(), XrError> {
        let span = op_span!(self, "xr.subscribe");
        traced_call(&span, || self.inner.subscribe(sink))
    }
}

#[cfg(test)]
mod share_audio_tests {
    use super::*;

    struct Listed;

    fn stream(key: &str) -> AudioScope {
        AudioScope::Application {
            name: format!("App {key}"),
            stream: Some(key.to_owned()),
        }
    }

    impl ShareAudioBackend for Listed {
        fn capabilities(&self) -> ShareAudioCaps {
            ShareAudioCaps::default()
        }

        fn scope_for(&self, _source: &ShareSource) -> AudioScope {
            stream("1")
        }

        fn choices(&self, _source: &ShareSource) -> Vec<AudioScope> {
            vec![stream("1"), stream("2")]
        }

        fn stream_activity(&self, _source: &ShareSource) -> Vec<StreamActivity> {
            vec![StreamActivity {
                scope: stream("2"),
                application: "app".into(),
                playing: true,
            }]
        }

        fn start(
            &self,
            scope: AudioScope,
            _sink: AudioFrameSink,
        ) -> BoxFuture<'_, Result<CaptureHandle, ShareAudioError>> {
            Box::pin(async move { Err(ShareAudioError::ScopeUnavailable { scope }) })
        }
    }

    fn window() -> ShareSource {
        ShareSource::Window {
            id: "w".into(),
            title: "App".into(),
        }
    }

    #[test]
    fn the_wrapper_passes_the_choices_through() {
        let traced = Traced::new(Listed, CorrelationId::new());
        assert_eq!(traced.choices(&window()), [stream("1"), stream("2")]);
    }

    #[test]
    fn the_wrapper_passes_the_stream_activity_through() {
        let traced = Traced::new(Listed, CorrelationId::new());
        let activity = traced.stream_activity(&window());
        assert_eq!(
            activity.iter().map(|a| &a.scope).collect::<Vec<_>>(),
            [&stream("2")]
        );
    }
}

#[cfg(test)]
mod media_session_tests {
    use super::*;

    /// A session whose SFU has seen everyone leave.
    struct Emptied;

    impl MediaSession for Emptied {
        fn publish(&self, _track: TrackKind) -> BoxFuture<'_, Result<TrackId, SessionError>> {
            Box::pin(async { Err(SessionError::Closed) })
        }

        fn unpublish(&self, _track_id: TrackId) -> BoxFuture<'_, Result<(), SessionError>> {
            Box::pin(async { Err(SessionError::Closed) })
        }

        fn subscribe(
            &self,
            _participant: ParticipantId,
            _track: TrackKind,
        ) -> BoxFuture<'_, Result<TrackId, SessionError>> {
            Box::pin(async { Err(SessionError::Closed) })
        }

        fn set_frame_key(
            &self,
            _participant: ParticipantId,
            _index: u8,
            _key: FrameKey,
        ) -> Result<(), SessionError> {
            Ok(())
        }

        fn stats(&self) -> TransportStats {
            TransportStats::default()
        }

        fn on_sfu(&self, _participant: &ParticipantId) -> Option<bool> {
            Some(false)
        }

        fn camera_senders(&self) -> Option<Vec<ParticipantId>> {
            None
        }

        fn microphone_senders(&self) -> Option<Vec<ParticipantId>> {
            Some(Vec::new())
        }
    }

    #[test]
    fn the_wrapper_passes_presence_on_the_sfu_through() {
        let traced = Traced::new(Emptied, CorrelationId::new());
        let someone = ParticipantId {
            user_id: "@someone:example.test".to_owned(),
            device_id: "DEVICE".to_owned(),
        };
        assert_eq!(traced.on_sfu(&someone), Some(false));
    }

    #[test]
    fn the_wrapper_passes_who_sends_a_microphone_through() {
        let traced = Traced::new(Emptied, CorrelationId::new());
        assert_eq!(traced.microphone_senders(), Some(Vec::new()));
    }
}
