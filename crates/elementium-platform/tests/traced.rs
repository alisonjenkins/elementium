//! Wrapping a backend in `Traced` makes every trait call open a span named for the operation,
//! carrying the caller's correlation id, and records failures by variant (constitution II, VI).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use common::block_on;
use elementium_platform::call_media::{FrameKey, ParticipantId, TrackKind};
use elementium_platform::codec::{DecoderConfig, EncodedFrame, EncoderConfig, VideoCodec};
use elementium_platform::fake::{
    FakeAudioDevices, FakeCallMedia, FakeCamera, FakeScreenCapture, FakeSecretStore,
    FakeShareAudio, FakeVideoDecoderFactory, FakeVideoEncoderFactory, FakeXr,
};
use elementium_platform::*;
use elementium_types::{CorrelationId, VideoFrame};
use tracing::field::{Field, Visit};
use tracing::span::Attributes;
use tracing::{Event, Id, Subscriber};
use tracing_subscriber::layer::{Context, Layer};
use tracing_subscriber::prelude::*;
use tracing_subscriber::registry::LookupSpan;

type Fields = HashMap<String, String>;

#[derive(Debug, Clone)]
struct SpanRecord {
    name: &'static str,
    fields: Fields,
}

/// A `WARN` event and the name of the span it fired inside.
#[derive(Debug, Clone)]
struct EventRecord {
    span: Option<&'static str>,
    fields: Fields,
}

#[derive(Default, Clone)]
struct Recorder {
    spans: Arc<Mutex<Vec<SpanRecord>>>,
    events: Arc<Mutex<Vec<EventRecord>>>,
}

struct Collect<'a>(&'a mut Fields);

impl Visit for Collect<'_> {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.0.insert(field.name().to_owned(), format!("{value:?}"));
    }
}

impl<S: Subscriber + for<'a> LookupSpan<'a>> Layer<S> for Recorder {
    fn on_new_span(&self, attrs: &Attributes<'_>, _id: &Id, _ctx: Context<'_, S>) {
        let mut fields = Fields::new();
        attrs.record(&mut Collect(&mut fields));
        self.spans.lock().unwrap().push(SpanRecord {
            name: attrs.metadata().name(),
            fields,
        });
    }

    fn on_event(&self, event: &Event<'_>, ctx: Context<'_, S>) {
        let mut fields = Fields::new();
        event.record(&mut Collect(&mut fields));
        let span = ctx.event_span(event).map(|span| span.name());
        self.events
            .lock()
            .unwrap()
            .push(EventRecord { span, fields });
    }
}

struct Captured {
    spans: Vec<SpanRecord>,
    events: Vec<EventRecord>,
}

fn capture(body: impl FnOnce()) -> Captured {
    let recorder = Recorder::default();
    let subscriber = tracing_subscriber::registry().with(recorder.clone());
    tracing::subscriber::with_default(subscriber, body);
    let spans = recorder.spans.lock().unwrap().clone();
    let events = recorder.events.lock().unwrap().clone();
    Captured { spans, events }
}

impl Captured {
    /// Every named span exists and carries this correlation id.
    fn assert_spans(&self, names: &[&str], id: &CorrelationId) {
        for name in names {
            let span = self
                .spans
                .iter()
                .find(|span| span.name == *name)
                .unwrap_or_else(|| panic!("no span named {name}; saw {:?}", self.span_names()));
            assert_eq!(
                span.fields.get("correlation_id").map(String::as_str),
                Some(id.as_str()),
                "span {name} lacks the caller's correlation id: {:?}",
                span.fields
            );
        }
    }

    fn span_names(&self) -> Vec<&'static str> {
        self.spans.iter().map(|span| span.name).collect()
    }

    /// A failure event inside `span` recorded this variant.
    fn assert_failure(&self, span: &str, variant: &str) {
        let found = self.events.iter().any(|event| {
            event.span == Some(span)
                && event.fields.get("variant").map(String::as_str) == Some(variant)
        });
        assert!(
            found,
            "no failure event for variant {variant} inside {span}; saw {:?}",
            self.events
        );
    }

    fn assert_no_failure(&self) {
        assert!(
            self.events
                .iter()
                .all(|event| !event.fields.contains_key("variant")),
            "a call that succeeded recorded a failure: {:?}",
            self.events
        );
    }
}

fn sink_v() -> VideoFrameSink {
    Arc::new(|_frame| {})
}

fn sink_a() -> AudioFrameSink {
    Arc::new(|_frame| {})
}

const fn pick_any() -> PickRequest {
    PickRequest {
        monitors: true,
        windows: true,
    }
}

fn frame() -> VideoFrame {
    VideoFrame {
        width: 2,
        height: 2,
        data: vec![0; 16],
        timestamp_us: 0,
    }
}

fn participant() -> ParticipantId {
    ParticipantId {
        user_id: "@a:example".to_owned(),
        device_id: "DEV".to_owned(),
    }
}

fn grant() -> SfuGrant {
    SfuGrant {
        url: "wss://sfu.example".to_owned(),
        token: "t".to_owned(),
    }
}

#[test]
fn screen_capture_spans_and_failures() {
    let id = CorrelationId::new();
    let fake = FakeScreenCapture::default();
    fake.pick.set(PickError::Cancelled);
    fake.start.set(CaptureStartError::PermissionDenied);
    let traced = Traced::new(fake, id.clone());

    let seen = capture(|| {
        traced.capabilities();
        assert!(block_on(traced.pick(pick_any())).is_err());
        let source = block_on(traced.pick(pick_any())).unwrap();
        assert!(block_on(traced.start(source.clone(), sink_v())).is_err());
        block_on(traced.start(source, sink_v())).unwrap();
    });

    seen.assert_spans(&["screen.capabilities", "screen.pick", "screen.start"], &id);
    seen.assert_failure("screen.pick", "Cancelled");
    seen.assert_failure("screen.start", "PermissionDenied");
}

#[test]
fn share_audio_spans_and_failures() {
    let id = CorrelationId::new();
    let fake = FakeShareAudio::default();
    fake.start.set(ShareAudioError::PermissionDenied);
    let traced = Traced::new(fake, id.clone());

    let seen = capture(|| {
        traced.capabilities();
        let scope = traced.scope_for(&ShareSource::Monitor {
            id: "m".to_owned(),
            name: "m".to_owned(),
        });
        assert!(block_on(traced.start(scope.clone(), sink_a())).is_err());
        block_on(traced.start(scope, sink_a())).unwrap();
    });

    seen.assert_spans(
        &[
            "share_audio.capabilities",
            "share_audio.scope_for",
            "share_audio.start",
        ],
        &id,
    );
    seen.assert_failure("share_audio.start", "PermissionDenied");
}

#[test]
fn audio_devices_spans_and_failures() {
    let id = CorrelationId::new();
    let fake = FakeAudioDevices::default();
    fake.list.set(AudioDeviceError::PermissionDenied);
    fake.capture.set(AudioDeviceError::Busy {
        device_id: "d".to_owned(),
    });
    fake.playback.set(AudioDeviceError::Unsupported {
        direction: "output",
    });
    let traced = Traced::new(fake, id.clone());

    let seen = capture(|| {
        traced.capabilities();
        assert!(block_on(traced.list_inputs()).is_err());
        block_on(traced.list_outputs()).unwrap();
        assert!(block_on(traced.start_capture(None, sink_a())).is_err());
        assert!(block_on(traced.start_playback(None)).is_err());
    });

    seen.assert_spans(
        &[
            "audio_devices.capabilities",
            "audio_devices.list_inputs",
            "audio_devices.list_outputs",
            "audio_devices.start_capture",
            "audio_devices.start_playback",
        ],
        &id,
    );
    seen.assert_failure("audio_devices.list_inputs", "PermissionDenied");
    seen.assert_failure("audio_devices.start_capture", "Busy");
    seen.assert_failure("audio_devices.start_playback", "Unsupported");
}

#[test]
fn camera_spans_and_failures() {
    let id = CorrelationId::new();
    let fake = FakeCamera::default();
    fake.start.set(CameraError::PermissionDenied);
    let traced = Traced::new(fake, id.clone());

    let seen = capture(|| {
        traced.capabilities();
        block_on(traced.list()).unwrap();
        assert!(block_on(traced.start(None, sink_v())).is_err());
    });

    seen.assert_spans(&["camera.capabilities", "camera.list", "camera.start"], &id);
    seen.assert_failure("camera.start", "PermissionDenied");
}

#[test]
fn encoder_spans_and_failures() {
    let id = CorrelationId::new();
    let fake = FakeVideoEncoderFactory::default();
    fake.encode.set(EncoderError::Encode {
        source: "boom".into(),
    });
    let traced = Traced::new(fake, id.clone());
    let config = EncoderConfig {
        codec: VideoCodec::Vp8,
        width: 2,
        height: 2,
        bitrate_kbps: 100,
    };

    let seen = capture(|| {
        VideoEncoderFactory::capabilities(&traced);
        assert!(
            traced
                .create_encoder(EncoderConfig {
                    codec: VideoCodec::Av1,
                    ..config
                })
                .is_err()
        );
        let mut encoder = traced.create_encoder(config).unwrap();
        encoder.implementation();
        assert!(encoder.encode(&frame(), false).is_err());
        encoder.encode(&frame(), false).unwrap();
    });

    seen.assert_spans(
        &[
            "encoder_factory.capabilities",
            "encoder_factory.create_encoder",
            "video_encoder.implementation",
            "video_encoder.encode",
        ],
        &id,
    );
    seen.assert_failure("encoder_factory.create_encoder", "UnsupportedCodec");
    seen.assert_failure("video_encoder.encode", "Encode");
}

#[test]
fn decoder_spans_and_failures() {
    let id = CorrelationId::new();
    let fake = FakeVideoDecoderFactory::default();
    fake.decode.set(DecoderError::Decode {
        source: "corrupt".into(),
    });
    let traced = Traced::new(fake, id.clone());
    let config = DecoderConfig {
        codec: VideoCodec::H264,
    };
    let input = EncodedFrame {
        data: vec![1],
        keyframe: true,
        timestamp_us: 0,
    };

    let seen = capture(|| {
        VideoDecoderFactory::capabilities(&traced);
        assert!(
            traced
                .create_decoder(DecoderConfig {
                    codec: VideoCodec::Av1,
                })
                .is_err()
        );
        let mut decoder = traced.create_decoder(config).unwrap();
        decoder.implementation();
        assert!(decoder.decode(&input).is_err());
        decoder.decode(&input).unwrap();
    });

    seen.assert_spans(
        &[
            "decoder_factory.capabilities",
            "decoder_factory.create_decoder",
            "video_decoder.implementation",
            "video_decoder.decode",
        ],
        &id,
    );
    seen.assert_failure("decoder_factory.create_decoder", "UnsupportedCodec");
    seen.assert_failure("video_decoder.decode", "Decode");
}

#[test]
fn call_media_spans_and_failures() {
    let id = CorrelationId::new();
    let fake = FakeCallMedia::default();
    fake.connect.set(ConnectError::Unauthorized);
    let traced = Traced::new(fake, id.clone());
    let session_fail = Arc::clone(&traced.inner().session);

    let seen = capture(|| {
        CallMediaBackend::capabilities(&traced);
        assert!(block_on(traced.connect(grant())).is_err());
        let session = block_on(traced.connect(grant())).ok().unwrap();
        session_fail.set(SessionError::Unsupported {
            track: TrackKind::Screen,
        });
        assert!(block_on(session.publish(TrackKind::Screen)).is_err());
        let track = block_on(session.publish(TrackKind::Camera)).unwrap();
        block_on(session.subscribe(participant(), TrackKind::Camera)).unwrap();
        block_on(session.unpublish(track)).unwrap();
        session_fail.set(SessionError::KeyRejected { index: 1 });
        assert!(
            session
                .set_frame_key(participant(), 1, FrameKey::new(vec![0; 16]))
                .is_err()
        );
        session.stats();
    });

    seen.assert_spans(
        &[
            "call_media.capabilities",
            "call_media.connect",
            "media_session.publish",
            "media_session.subscribe",
            "media_session.unpublish",
            "media_session.set_frame_key",
            "media_session.stats",
        ],
        &id,
    );
    seen.assert_failure("call_media.connect", "Unauthorized");
    seen.assert_failure("media_session.publish", "Unsupported");
    seen.assert_failure("media_session.set_frame_key", "KeyRejected");
}

#[test]
fn secret_store_spans_and_failures() {
    let id = CorrelationId::new();
    let fake = FakeSecretStore::default();
    let traced = Traced::new(fake, id.clone());

    let seen = capture(|| {
        SecretStore::capabilities(&traced);
        traced.kind();
        block_on(traced.set("k", SecretValue::new(vec![1]))).unwrap();
        block_on(traced.get("k")).unwrap();
        assert!(block_on(traced.get("missing")).is_err());
        block_on(traced.delete("k")).unwrap();
        assert!(block_on(traced.delete("k")).is_err());
    });

    seen.assert_spans(
        &[
            "secret.capabilities",
            "secret.kind",
            "secret.get",
            "secret.set",
            "secret.delete",
        ],
        &id,
    );
    seen.assert_failure("secret.get", "NotFound");
    seen.assert_failure("secret.delete", "NotFound");
}

#[test]
fn xr_spans_and_failures() {
    let id = CorrelationId::new();
    let fake = FakeXr::default();
    fake.begin.set(XrError::Declined);
    let traced = Traced::new(fake, id.clone());

    let seen = capture(|| {
        XrRuntime::capabilities(&traced);
        traced.subscribe(Arc::new(|_event| {})).unwrap();
        assert!(block_on(traced.begin_session()).is_err());
        block_on(traced.begin_session()).unwrap();
        block_on(traced.end_session()).unwrap();
    });

    seen.assert_spans(
        &[
            "xr.capabilities",
            "xr.subscribe",
            "xr.begin_session",
            "xr.end_session",
        ],
        &id,
    );
    seen.assert_failure("xr.begin_session", "Declined");
}

#[test]
fn successful_calls_record_no_failure() {
    let id = CorrelationId::new();
    let traced = Traced::new(FakeCamera::default(), id);
    let seen = capture(|| {
        block_on(traced.list()).unwrap();
    });
    seen.assert_no_failure();
}

#[test]
fn spans_carry_each_wrappers_own_correlation_id() {
    let first = CorrelationId::new();
    let second = CorrelationId::new();
    let one = Traced::new(FakeCamera::default(), first.clone());
    let two = Traced::new(FakeCamera::default(), second.clone());
    let seen = capture(|| {
        block_on(one.list()).unwrap();
        block_on(two.list()).unwrap();
    });
    let ids: Vec<_> = seen
        .spans
        .iter()
        .filter(|span| span.name == "camera.list")
        .map(|span| {
            span.fields
                .get("correlation_id")
                .cloned()
                .unwrap_or_default()
        })
        .collect();
    assert_eq!(ids, [first.to_string(), second.to_string()]);
}

#[test]
fn speakers_pass_through_the_traced_and_boxed_session() {
    let fake = FakeCallMedia::default();
    fake.set_speakers(vec![participant()]);
    let traced = Traced::new(fake, CorrelationId::new());
    let session = block_on(traced.connect(grant())).ok().unwrap();

    assert_eq!(session.active_speakers(), vec![participant()]);
    traced.inner().set_speakers(Vec::new());
    assert!(session.active_speakers().is_empty());
}
