//! Sharing a stream another app sends already encoded (spec 012, OBS over WHIP), from the call
//! controls: the start opens the provider and shows what will go out, the share goes live on
//! the call's tick once the source knows its picture size, its frames reach the call
//! unchanged, and every way it can end leaves nothing published or listening. Headless over the
//! platform fakes.
#![cfg(not(target_arch = "wasm32"))]
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use elementium_app::call::controls::{CallControlRequest, CallControls, ControlsError};
use elementium_app::call::session::{CallSession, CallSessionConfig, MembershipPort};
use elementium_app::call::state::ReconnectPolicy;
use elementium_app::call::stream_share::{SpawnPump, StreamShares};
use elementium_app::share::indicator::ShareIndicator;
use elementium_matrixrtc::membership_send::SendError;
use elementium_matrixrtc::sfu_grant::{
    GrantRequest, Jwt, SfuGrant as GrantReply, SfuGrantError, SfuGrantProvider,
};
use elementium_platform::BoxFuture;
use elementium_platform::call_media::{
    CallMediaBackend, CallMediaCaps, ConnectError, FrameSlot, MediaSession, PublishSpec, SfuGrant,
    TrackKind,
};
use elementium_platform::capture::{AudioFrameSink, VideoFrameSink};
use elementium_platform::codec::VideoCodec;
use elementium_platform::encoded_share::{
    EncodedMedia, EncodedShareEnd, EncodedShareOpenError, EncodedShareSource as _,
};
use elementium_platform::fake::{
    FakeAudioDevices, FakeCallMedia, FakeCamera, FakeEncodedShareProvider, FakeEncodedShareSource,
    FakeVideoDecoderFactory,
};
use elementium_types::PlaintextMedia;

/// The fake transport, shared so the test can read what was published and written.
struct SharedFake(Arc<FakeCallMedia>);

impl CallMediaBackend for SharedFake {
    fn capabilities(&self) -> CallMediaCaps {
        self.0.capabilities()
    }

    fn connect(&self, sfu: SfuGrant) -> BoxFuture<'_, Result<Box<dyn MediaSession>, ConnectError>> {
        self.0.connect(sfu)
    }
}

struct Grants;

impl SfuGrantProvider for Grants {
    async fn grant(&self, _request: &GrantRequest) -> Result<GrantReply, SfuGrantError> {
        Ok(GrantReply {
            url: "wss://sfu.example.test".to_owned(),
            jwt: Jwt::new("jwt-for-tests".to_owned()),
        })
    }
}

struct Membership;

impl MembershipPort for Membership {
    async fn send_join(&self) -> Result<(), SendError> {
        Ok(())
    }

    async fn send_leave(&self) -> Result<(), SendError> {
        Ok(())
    }
}

type Session = CallSession<SharedFake, Grants, Membership>;
type Controls = CallControls<FakeAudioDevices, FakeCamera>;

/// Pumps handed to the spawner, run by the test when it chooses.
#[derive(Clone, Default)]
struct Pumps(Arc<Mutex<Vec<BoxFuture<'static, ()>>>>);

impl Pumps {
    fn spawner(&self) -> SpawnPump {
        let pumps = Arc::clone(&self.0);
        Arc::new(move |pump| pumps.lock().unwrap().push(pump))
    }

    fn count(&self) -> usize {
        self.0.lock().unwrap().len()
    }

    /// Poll every spawned pump once, as an executor does when it is spawned or woken, and
    /// keep the ones still waiting.
    fn poll(&self) {
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        self.0
            .lock()
            .unwrap()
            .retain_mut(|pump| pump.as_mut().poll(&mut cx).is_pending());
    }

    /// Run every spawned pump to its end.
    fn run(&self) {
        let pumps: Vec<_> = self.0.lock().unwrap().drain(..).collect();
        for pump in pumps {
            bevy::tasks::block_on(pump);
        }
    }
}

struct Harness {
    fake: Arc<FakeCallMedia>,
    session: Session,
    controls: Controls,
    source: Arc<FakeEncodedShareSource>,
    provider: Arc<FakeEncodedShareProvider>,
    pumps: Pumps,
}

async fn joined_with(
    provider: Arc<FakeEncodedShareProvider>,
    source: Arc<FakeEncodedShareSource>,
) -> Harness {
    joined_full(provider, source, None, None).await
}

/// Pictures the screen encoder was handed.
type Pictures = Arc<Mutex<usize>>;

async fn joined_full(
    provider: Arc<FakeEncodedShareProvider>,
    source: Arc<FakeEncodedShareSource>,
    transcode: Option<Pictures>,
    self_view: Option<FrameSlot>,
) -> Harness {
    let fake = Arc::new(FakeCallMedia::default());
    let mut session = CallSession::new(
        SharedFake(Arc::clone(&fake)),
        Grants,
        Membership,
        CallSessionConfig {
            grant_request: GrantRequest {
                room_id: "!room:example.test".to_owned(),
                device_id: "DEVICE".to_owned(),
            },
            publish: vec![],
            reconnect: ReconnectPolicy::default(),
        },
    );
    let pumps = Pumps::default();
    let audio_sink: AudioFrameSink = Arc::new(|_frame| {});
    let video_sink: VideoFrameSink = Arc::new(|_frame| {});
    let mut streams = StreamShares::new(Arc::<FakeEncodedShareProvider>::clone(&provider))
        .with_spawner(pumps.spawner());
    let mut controls = CallControls::new(
        FakeAudioDevices::default(),
        FakeCamera::default(),
        Arc::clone(&audio_sink),
        Arc::clone(&video_sink),
    );
    if let Some(pictures) = transcode {
        streams = streams.with_transcoder(Arc::new(FakeVideoDecoderFactory::default()));
        let screen: VideoFrameSink = Arc::new(move |_picture| {
            let mut seen = pictures.lock().unwrap();
            *seen = seen.saturating_add(1);
        });
        controls = controls.with_screen_sinks(screen, audio_sink);
    }
    if let Some(slot) = self_view {
        streams = streams
            .with_transcoder(Arc::new(FakeVideoDecoderFactory::default()))
            .with_self_view(slot);
    }
    let controls = controls.with_stream_shares(streams);
    session.join(Duration::ZERO).await.unwrap();
    Harness {
        fake,
        session,
        controls,
        source,
        provider,
        pumps,
    }
}

/// Joined, with OBS's source not yet showing a picture.
async fn joined() -> Harness {
    let source = Arc::new(FakeEncodedShareSource::open().with_size(None));
    let provider = Arc::new(FakeEncodedShareProvider::new(Arc::clone(&source)));
    joined_with(provider, source).await
}

impl Harness {
    async fn ask(&mut self, request: CallControlRequest) -> Result<(), ControlsError> {
        self.controls
            .apply(&mut self.session, request, Duration::ZERO)
            .await
            .map(|_| ())
    }

    async fn tick(&mut self) -> bool {
        self.controls
            .start_stream_share_if_ready(&mut self.session)
            .await
    }

    fn published(&self, track: TrackKind) -> bool {
        self.session
            .published()
            .iter()
            .any(|(kind, _)| *kind == track)
    }

    /// Asked for the share, and OBS has started sending pictures.
    async fn live(&mut self) {
        self.ask(CallControlRequest::StartStreamShare)
            .await
            .unwrap();
        self.source.set_size((1920, 1080));
        assert!(self.tick().await, "the tick reports the share going live");
    }
}

fn frame(track: TrackKind, keyframe: bool, len: usize) -> EncodedMedia {
    EncodedMedia {
        track,
        keyframe,
        data: PlaintextMedia::from_encoder(vec![1; len]),
    }
}

/// The user is told what goes out as soon as they ask, but nothing is published until OBS
/// sends a picture: a track with no size and no frames would show receivers a blank tile.
#[tokio::test]
async fn asking_shows_the_stream_and_waits_for_a_picture() {
    let mut h = joined().await;
    h.ask(CallControlRequest::StartStreamShare).await.unwrap();

    let status = h.controls.status();
    assert_eq!(
        status.screen_indicator,
        Some(ShareIndicator::for_stream("OBS"))
    );
    assert!(status.stream_waiting);
    assert!(!status.screen_live);
    assert!(!h.published(TrackKind::Screen));
    assert_eq!(h.provider.opened(), 1);
    assert!(!h.tick().await, "still no picture, nothing changes");
    assert!(!h.published(TrackKind::Screen));
}

/// Once the source knows its size the share goes live: the screen track in H.264 at that
/// size, the share audio beside it, and a pump that writes OBS's frames to the call as they
/// are.
#[tokio::test]
async fn the_first_picture_publishes_the_share_and_frames_flow() {
    let mut h = joined().await;
    h.live().await;

    let status = h.controls.status();
    assert!(status.screen_live);
    assert!(!status.stream_waiting);
    assert!(
        status.screen_audio_choices.is_empty(),
        "OBS mixes its own audio"
    );
    assert!(h.published(TrackKind::Screen));
    assert!(h.published(TrackKind::ScreenAudio));
    let screen_specs: Vec<PublishSpec> = h
        .fake
        .publish_specs()
        .into_iter()
        .filter(|(kind, _)| *kind == TrackKind::Screen)
        .map(|(_, spec)| spec)
        .collect();
    assert_eq!(
        screen_specs,
        vec![PublishSpec {
            codec: Some(VideoCodec::H264),
            size: Some((1920, 1080)),
        }]
    );
    assert_eq!(h.pumps.count(), 1);

    h.source.push(frame(TrackKind::Screen, true, 900));
    h.source.push(frame(TrackKind::ScreenAudio, false, 60));
    h.source.finish(EncodedShareEnd::SourceStopped);
    h.pumps.run();
    assert_eq!(
        h.fake.written(),
        vec![(TrackKind::Screen, 900), (TrackKind::ScreenAudio, 60)]
    );
}

/// OBS stopping its stream ends the share on the next tick, and the call stays up.
#[tokio::test]
async fn obs_stopping_ends_the_share() {
    let mut h = joined().await;
    h.live().await;
    h.source.end(EncodedShareEnd::SourceStopped);
    h.pumps.run();

    assert!(h.controls.end_share_if_gone(&mut h.session).await);
    let status = h.controls.status();
    assert!(!status.screen_live);
    assert_eq!(status.screen_error, None, "OBS stopping needs no explaining");
    assert_eq!(status.screen_indicator, None);
    assert!(!h.published(TrackKind::Screen));
    assert!(!h.published(TrackKind::ScreenAudio));
}

/// A live share that ends because OBS began sending something a call cannot carry tells the
/// user why, in words they can act on. OBS simply stopping says nothing.
#[tokio::test]
async fn a_share_that_becomes_unshareable_says_why() {
    let mut h = joined().await;
    h.live().await;
    h.source.end(EncodedShareEnd::Unsupported {
        reason: "B-frames are on in OBS; set B-frames to 0 in its output settings".to_owned(),
    });
    h.pumps.run();

    assert!(h.controls.end_share_if_gone(&mut h.session).await);
    let status = h.controls.status();
    assert!(!status.screen_live);
    assert_eq!(
        status.screen_error.as_deref(),
        Some(
            "the share ended: the source's stream cannot be shared: B-frames are on in OBS; \
             set B-frames to 0 in its output settings"
        )
    );
}

/// The user stopping a live stream share unpublishes both tracks and stops the source, so
/// the endpoint stops listening.
#[tokio::test]
async fn stopping_a_live_stream_share_stops_the_source() {
    let mut h = joined().await;
    h.live().await;
    h.ask(CallControlRequest::StopScreenShare).await.unwrap();

    assert!(!h.controls.status().screen_live);
    assert!(!h.published(TrackKind::Screen));
    assert!(!h.published(TrackKind::ScreenAudio));
    assert_eq!(h.source.end_reason(), Some(EncodedShareEnd::Stopped));
}

/// Stopping while still waiting for OBS takes the indicator down; the source stays open on
/// standby and sends nothing, even once OBS's picture arrives.
#[tokio::test]
async fn stopping_while_waiting_goes_back_to_standby() {
    let mut h = joined().await;
    h.ask(CallControlRequest::StartStreamShare).await.unwrap();
    h.ask(CallControlRequest::StopScreenShare).await.unwrap();

    let status = h.controls.status();
    assert!(!status.stream_waiting);
    assert_eq!(status.screen_indicator, None);
    assert_eq!(h.source.end_reason(), None, "still listening");
    h.source.set_size((1920, 1080));
    assert!(!h.tick().await, "a withdrawn wait never goes live");
    assert!(!h.published(TrackKind::Screen));
    assert_eq!(h.provider.opened(), 1);
}

/// In a call with nothing shared, the tick listens for OBS without sharing it: nothing is
/// shown or published, and what OBS sends is drained.
#[tokio::test]
async fn the_call_listens_for_obs_before_anyone_asks() {
    let mut h = joined().await;
    h.source.set_size((1920, 1080));
    assert!(!h.tick().await);
    assert!(!h.tick().await);

    assert_eq!(h.provider.opened(), 1);
    let status = h.controls.status();
    assert!(!status.stream_waiting);
    assert_eq!(status.screen_indicator, None);
    assert!(!h.published(TrackKind::Screen));
    assert_eq!(h.pumps.count(), 1, "a drain keeps OBS's queue empty");
}

/// The order the UI tells the user to use: Share OBS, then Start Streaming. The standby drain
/// is waiting inside the source when the ask comes, and must not be what takes OBS's first
/// frame: that frame is the keyframe, and OBS may not send another for seconds.
#[tokio::test]
async fn the_first_frame_after_the_ask_reaches_the_call() {
    let mut h = joined().await;
    assert!(!h.tick().await, "standby");
    h.pumps.poll();
    assert_eq!(h.pumps.count(), 1, "the drain waits for OBS");

    h.ask(CallControlRequest::StartStreamShare).await.unwrap();
    h.source.push(frame(TrackKind::Screen, true, 900));
    h.source.set_size((1920, 1080));
    // OBS's frame wakes whoever waits on the source; the executor polls it.
    h.pumps.poll();
    assert!(h.tick().await, "the share goes live");

    h.source.push(frame(TrackKind::Screen, false, 30));
    h.source.finish(EncodedShareEnd::SourceStopped);
    h.pumps.run();
    assert_eq!(
        h.fake.written(),
        vec![(TrackKind::Screen, 900), (TrackKind::Screen, 30)],
        "the keyframe OBS sent first is the first frame the call gets"
    );
}

/// Taking the ask back puts the drain back: what OBS sends is thrown away again, and a later
/// ask still gets every frame sent after it.
#[tokio::test]
async fn a_withdrawn_ask_drains_again_until_the_next_ask() {
    let mut h = joined().await;
    assert!(!h.tick().await, "standby");
    h.ask(CallControlRequest::StartStreamShare).await.unwrap();
    h.ask(CallControlRequest::StopScreenShare).await.unwrap();
    h.source.push(frame(TrackKind::Screen, true, 700));
    h.pumps.poll();

    h.ask(CallControlRequest::StartStreamShare).await.unwrap();
    h.source.push(frame(TrackKind::Screen, true, 900));
    h.source.set_size((1920, 1080));
    h.pumps.poll();
    assert!(h.tick().await, "the share goes live");
    h.source.finish(EncodedShareEnd::SourceStopped);
    h.pumps.run();
    assert_eq!(h.fake.written(), vec![(TrackKind::Screen, 900)]);
}

/// OBS streaming before the ask: the ask shares it at once, without waiting for a tick.
#[tokio::test]
async fn obs_streaming_first_goes_live_on_the_ask() {
    let mut h = joined().await;
    h.tick().await;
    h.source.set_size((1920, 1080));
    h.ask(CallControlRequest::StartStreamShare).await.unwrap();

    assert!(h.published(TrackKind::Screen));
    assert!(h.controls.status().screen_live);
    assert_eq!(h.provider.opened(), 1);
}

/// A provider turned off is not an error until the user asks: standby stays quiet.
#[tokio::test]
async fn standby_on_a_provider_turned_off_says_nothing() {
    let source = Arc::new(FakeEncodedShareSource::open());
    let provider = Arc::new(FakeEncodedShareProvider::refusing(
        EncodedShareOpenError::Disabled,
    ));
    let mut h = joined_with(provider, source).await;
    assert!(!h.tick().await);
    assert_eq!(h.controls.status().screen_error, None);
}

/// Leaving the call stops a source on standby, so nothing listens after the call.
#[tokio::test]
async fn leaving_stops_standby() {
    let mut h = joined().await;
    h.tick().await;
    h.ask(CallControlRequest::Leave).await.unwrap();
    assert_eq!(h.source.end_reason(), Some(EncodedShareEnd::Stopped));
}

/// Leaving the call while waiting stops listening too.
#[tokio::test]
async fn leaving_while_waiting_stops_listening() {
    let mut h = joined().await;
    h.ask(CallControlRequest::StartStreamShare).await.unwrap();
    h.ask(CallControlRequest::Leave).await.unwrap();
    assert_eq!(h.source.end_reason(), Some(EncodedShareEnd::Stopped));
}

/// A source that gives up before sending a picture (OBS connected and went quiet) is
/// reported, naming why, and nothing is left shown.
#[tokio::test]
async fn a_source_that_ends_while_waiting_is_reported() {
    let mut h = joined().await;
    h.ask(CallControlRequest::StartStreamShare).await.unwrap();
    h.source.end(EncodedShareEnd::NoMedia { seconds: 10 });

    assert!(h.tick().await);
    let status = h.controls.status();
    assert!(!status.stream_waiting);
    assert_eq!(status.screen_indicator, None);
    let error = status.screen_error.unwrap();
    assert!(error.contains("OBS"), "{error}");
    assert!(
        error.contains(&EncodedShareEnd::NoMedia { seconds: 10 }.to_string()),
        "{error}"
    );
}

/// A provider that is turned off says so, and nothing is shown.
#[tokio::test]
async fn a_provider_turned_off_is_reported() {
    let source = Arc::new(FakeEncodedShareSource::open());
    let provider = Arc::new(FakeEncodedShareProvider::refusing(
        EncodedShareOpenError::Disabled,
    ));
    let mut h = joined_with(provider, source).await;
    let asked = h.ask(CallControlRequest::StartStreamShare).await;

    assert!(matches!(
        asked,
        Err(ControlsError::StreamOpen(EncodedShareOpenError::Disabled))
    ));
    let status = h.controls.status();
    assert_eq!(status.screen_indicator, None);
    assert!(!status.stream_waiting);
    assert!(status.screen_error.unwrap().contains("turned off"));
}

/// Without a stream provider (the browser build) the ask is refused plainly.
#[tokio::test]
async fn no_provider_refuses_the_ask() {
    let source = Arc::new(FakeEncodedShareSource::open());
    let provider = Arc::new(FakeEncodedShareProvider::new(Arc::clone(&source)));
    let mut h = joined_with(provider, source).await;
    h.controls = CallControls::new(
        FakeAudioDevices::default(),
        FakeCamera::default(),
        Arc::new(|_frame| {}),
        Arc::new(|_frame| {}),
    );
    let asked = h.ask(CallControlRequest::StartStreamShare).await;
    assert!(matches!(asked, Err(ControlsError::StreamUnavailable)));
}

/// Without a decoder to fall back on, a call whose SFU will not take H.264 refuses the track:
/// that is reported, nothing stays published, and OBS's endpoint is closed.
#[tokio::test]
async fn a_call_that_refuses_h264_is_reported_and_stops_the_source() {
    let mut h = joined().await;
    h.fake.allow_codecs(vec![VideoCodec::Vp8]);
    h.ask(CallControlRequest::StartStreamShare).await.unwrap();
    h.source.set_size((1280, 720));

    assert!(h.tick().await);
    let status = h.controls.status();
    assert!(!status.screen_live);
    assert_eq!(status.screen_indicator, None);
    assert!(status.screen_error.is_some());
    assert!(!h.published(TrackKind::Screen));
    assert!(!h.published(TrackKind::ScreenAudio));
    assert_eq!(h.source.end_reason(), Some(EncodedShareEnd::Stopped));
    assert_eq!(h.pumps.count(), 0);
}

/// Asking again while a stream share waits or is live opens nothing more.
#[tokio::test]
async fn asking_twice_opens_once() {
    let mut h = joined().await;
    h.ask(CallControlRequest::StartStreamShare).await.unwrap();
    h.ask(CallControlRequest::StartStreamShare).await.unwrap();
    assert_eq!(h.provider.opened(), 1);
    h.source.set_size((1920, 1080));
    h.tick().await;
    h.ask(CallControlRequest::StartStreamShare).await.unwrap();
    assert_eq!(h.provider.opened(), 1);
}

/// A screen share asked for while OBS is awaited changes nothing: one share at a time.
#[tokio::test]
async fn a_screen_share_waits_its_turn_behind_obs() {
    let mut h = joined().await;
    assert!(h.controls.status().stream_offered);
    h.ask(CallControlRequest::StartStreamShare).await.unwrap();
    h.ask(CallControlRequest::StartScreenShare).await.unwrap();
    let status = h.controls.status();
    assert!(status.stream_waiting);
    assert_eq!(
        status.screen_indicator,
        Some(ShareIndicator::for_stream("OBS"))
    );
}

/// A call that will not take H.264 gets the stream decoded and re-encoded: the screen track is
/// published in the call's own codec at OBS's size, OBS's pictures reach the screen encoder,
/// its audio still goes out as it is, and the status says the share is transcoded.
#[tokio::test]
async fn a_call_that_refuses_h264_gets_the_stream_transcoded() {
    let source = Arc::new(FakeEncodedShareSource::open().with_size(None));
    let provider = Arc::new(FakeEncodedShareProvider::new(Arc::clone(&source)));
    let pictures: Pictures = Arc::default();
    let mut h = joined_full(provider, source, Some(Arc::clone(&pictures)), None).await;
    h.fake.allow_codecs(vec![VideoCodec::Vp8]);
    h.ask(CallControlRequest::StartStreamShare).await.unwrap();
    h.source.set_size((1280, 720));

    assert!(h.tick().await);
    let status = h.controls.status();
    assert!(status.screen_live, "{:?}", status.screen_error);
    assert!(status.stream_transcoded);
    assert!(h.published(TrackKind::Screen));
    assert!(h.published(TrackKind::ScreenAudio));
    let screen_specs: Vec<PublishSpec> = h
        .fake
        .publish_specs()
        .into_iter()
        .filter(|(kind, _)| *kind == TrackKind::Screen)
        .map(|(_, spec)| spec)
        .collect();
    assert_eq!(
        screen_specs.last(),
        Some(&PublishSpec {
            codec: None,
            size: Some((1280, 720)),
        }),
        "the second try leaves the codec to the call"
    );
    assert_eq!(
        h.pumps.count(),
        0,
        "the transcode pump runs on its own thread"
    );

    h.source.push(frame(TrackKind::Screen, true, 900));
    h.source.push(frame(TrackKind::ScreenAudio, false, 60));
    h.source.push(frame(TrackKind::Screen, false, 200));
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while (*pictures.lock().unwrap() < 2 || h.fake.written().is_empty())
        && std::time::Instant::now() < deadline
    {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(*pictures.lock().unwrap(), 2);
    assert_eq!(h.fake.written(), vec![(TrackKind::ScreenAudio, 60)]);

    h.ask(CallControlRequest::StopScreenShare).await.unwrap();
    assert!(!h.controls.status().stream_transcoded);
    assert_eq!(h.source.end_reason(), Some(EncodedShareEnd::Stopped));
}

/// A passthrough share is decoded for the sharer's own tile (Alison chose a full live preview,
/// 2026-12-01), while the call still gets OBS's frames as they are.
#[tokio::test]
async fn a_passthrough_share_shows_in_the_sharers_own_tile() {
    let source = Arc::new(FakeEncodedShareSource::open().with_size(None));
    let provider = Arc::new(FakeEncodedShareProvider::new(Arc::clone(&source)));
    let slot = FrameSlot::default();
    let mut h = joined_full(provider, source, None, Some(slot.clone())).await;
    h.live().await;

    h.source.push(frame(TrackKind::Screen, true, 900));
    h.source.push(frame(TrackKind::Screen, false, 300));
    h.source.finish(EncodedShareEnd::SourceStopped);
    h.pumps.run();
    assert_eq!(
        h.fake.written(),
        vec![(TrackKind::Screen, 900), (TrackKind::Screen, 300)],
        "the call gets the frames untouched"
    );

    // Up to five seconds for the decoder thread.
    let mut shown = false;
    for _ in 0..1000 {
        shown = slot.take().is_some();
        if shown {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(shown, "the sharer's own tile got a decoded picture");
}
