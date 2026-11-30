//! Video tiles (T109) against `FakeCallMedia`, headless: no window, no GPU, no camera. A tile
//! appears for each video track the session holds, goes when the track goes, and shows the
//! newest decoded frame.
#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::unwrap_used
)]

use std::sync::Arc;
use std::time::Duration;

use bevy::asset::{AssetPlugin, RenderAssetUsages};
use bevy::prelude::*;
use bevy::render::render_resource::TextureFormat;
use elementium_app::call::session::{CallSession, CallSessionConfig, MembershipPort};
use elementium_app::call::state::ReconnectPolicy;
use elementium_app::call::tiles::{TileRoster, TilesPlugin, VideoTile, tracks_of};
use elementium_matrixrtc::membership_send::SendError;
use elementium_matrixrtc::sfu_grant::{
    GrantRequest, Jwt, SfuGrant as GrantReply, SfuGrantError, SfuGrantProvider,
};
use elementium_platform::BoxFuture;
use elementium_platform::call_media::{
    CallMediaBackend, CallMediaCaps, ConnectError, MediaSession, ParticipantId, SfuGrant, TrackId,
    TrackKind,
};
use elementium_platform::fake::FakeCallMedia;
use elementium_types::VideoFrame;

const NOW: Duration = Duration::ZERO;

struct Grants;

impl SfuGrantProvider for Grants {
    async fn grant(&self, _request: &GrantRequest) -> Result<GrantReply, SfuGrantError> {
        Ok(GrantReply {
            url: "wss://sfu.example.test".to_owned(),
            jwt: Jwt::new("jwt".to_owned()),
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

/// The fake backend, shared so the test can push frames after the session owns it.
#[derive(Clone)]
struct Shared(Arc<FakeCallMedia>);

impl CallMediaBackend for Shared {
    fn capabilities(&self) -> CallMediaCaps {
        self.0.capabilities()
    }

    fn connect(&self, sfu: SfuGrant) -> BoxFuture<'_, Result<Box<dyn MediaSession>, ConnectError>> {
        self.0.connect(sfu)
    }
}

type Session = CallSession<Shared, Grants, Membership>;

fn session(fake: &Arc<FakeCallMedia>) -> Session {
    CallSession::new(
        Shared(Arc::clone(fake)),
        Grants,
        Membership,
        CallSessionConfig {
            grant_request: GrantRequest {
                room_id: "!room:example.test".to_owned(),
                device_id: "DEVICE".to_owned(),
            },
            publish: vec![TrackKind::Camera, TrackKind::Microphone],
            reconnect: ReconnectPolicy::default(),
        },
    )
}

fn bob() -> ParticipantId {
    ParticipantId {
        user_id: "@bob:example.test".to_owned(),
        device_id: "BOBDEV".to_owned(),
    }
}

fn app() -> App {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default(), TilesPlugin))
        .init_asset::<Image>();
    app
}

/// Point the roster at the session's tracks and run a frame.
fn show(app: &mut App, session: &Session) {
    app.world_mut()
        .resource_mut::<TileRoster>()
        .set(tracks_of(session));
    app.update();
}

fn tiles(app: &mut App) -> Vec<(TrackId, Option<ParticipantId>, TrackKind)> {
    app.world_mut()
        .query::<&VideoTile>()
        .iter(app.world())
        .map(|tile| (tile.track_id.clone(), tile.participant.clone(), tile.kind))
        .collect()
}

fn tile_image(app: &mut App, track: &TrackId) -> (u32, u32, Vec<u8>) {
    let handle = app
        .world_mut()
        .query::<&VideoTile>()
        .iter(app.world())
        .find(|tile| tile.track_id == *track)
        .expect("a tile for the track")
        .image
        .clone();
    let image = app
        .world()
        .resource::<Assets<Image>>()
        .get(&handle)
        .expect("the tile's image is alive");
    (
        image.width(),
        image.height(),
        image.data.clone().unwrap_or_default(),
    )
}

fn frames_shown(app: &mut App, track: &TrackId) -> u64 {
    app.world_mut()
        .query::<&VideoTile>()
        .iter(app.world())
        .find(|tile| tile.track_id == *track)
        .expect("a tile for the track")
        .frames_shown
}

fn frame(width: u32, height: u32, shade: u8) -> VideoFrame {
    VideoFrame {
        width,
        height,
        data: vec![shade; usize::try_from(width * height * 4).unwrap()],
        timestamp_us: 0,
    }
}

async fn joined(fake: &Arc<FakeCallMedia>) -> (Session, TrackId) {
    let mut session = session(fake);
    let report = session.join(NOW).await.unwrap();
    let camera = report
        .published
        .iter()
        .find(|(kind, _)| *kind == TrackKind::Camera)
        .map(|(_, id)| id.clone())
        .expect("the camera was published");
    (session, camera)
}

#[tokio::test]
async fn the_local_camera_gets_a_tile_and_the_microphone_does_not() {
    let fake = Arc::new(FakeCallMedia::default());
    let (session, camera) = joined(&fake).await;
    let mut app = app();

    show(&mut app, &session);

    assert_eq!(tiles(&mut app), vec![(camera, None, TrackKind::Camera)]);
}

#[tokio::test]
async fn a_remote_video_track_gets_a_tile_and_remote_audio_does_not() {
    let fake = Arc::new(FakeCallMedia::default());
    let (mut session, camera) = joined(&fake).await;
    let remote_camera = session.subscribe(bob(), TrackKind::Camera).await.unwrap();
    let remote_screen = session.subscribe(bob(), TrackKind::Screen).await.unwrap();
    session
        .subscribe(bob(), TrackKind::Microphone)
        .await
        .unwrap();
    let mut app = app();

    show(&mut app, &session);

    assert_eq!(
        tiles(&mut app),
        vec![
            (camera, None, TrackKind::Camera),
            (remote_camera, Some(bob()), TrackKind::Camera),
            (remote_screen, Some(bob()), TrackKind::Screen),
        ]
    );
}

#[tokio::test]
async fn a_tile_goes_when_its_track_leaves_the_roster_and_the_others_stay() {
    let fake = Arc::new(FakeCallMedia::default());
    let (mut session, camera) = joined(&fake).await;
    let remote = session.subscribe(bob(), TrackKind::Camera).await.unwrap();
    let mut app = app();
    show(&mut app, &session);
    assert_eq!(tiles(&mut app).len(), 2);

    let mut roster = tracks_of(&session);
    roster.retain(|track| track.track_id != remote);
    app.world_mut().resource_mut::<TileRoster>().set(roster);
    app.update();

    assert_eq!(tiles(&mut app), vec![(camera, None, TrackKind::Camera)]);
}

/// A camera turned off can leave its last frame waiting in the slot; turned back on, its tile
/// starts from the placeholder rather than flashing that stale frame.
#[tokio::test]
async fn a_tile_that_comes_back_does_not_show_the_frame_left_when_it_went() {
    let fake = Arc::new(FakeCallMedia::default());
    let (mut session, _camera) = joined(&fake).await;
    let remote = session.subscribe(bob(), TrackKind::Camera).await.unwrap();
    let mut app = app();
    show(&mut app, &session);

    assert!(fake.push_frame(&remote, frame(4, 2, 0x40)));
    let mut roster = tracks_of(&session);
    roster.retain(|track| track.track_id != remote);
    app.world_mut().resource_mut::<TileRoster>().set(roster);
    app.update();
    show(&mut app, &session);

    let (width, height, _) = tile_image(&mut app, &remote);
    assert_eq!((width, height), (1, 1), "the stale frame was shown");
    assert_eq!(frames_shown(&mut app, &remote), 0);
}

#[tokio::test]
async fn leaving_the_call_removes_every_tile_and_frees_the_images() {
    let fake = Arc::new(FakeCallMedia::default());
    let (mut session, _camera) = joined(&fake).await;
    session.subscribe(bob(), TrackKind::Camera).await.unwrap();
    let mut app = app();
    show(&mut app, &session);
    assert_eq!(tiles(&mut app).len(), 2);

    session.leave(NOW).await.unwrap();
    show(&mut app, &session);
    app.update();

    assert!(tiles(&mut app).is_empty());
    assert_eq!(app.world().resource::<Assets<Image>>().len(), 0);
}

#[tokio::test]
async fn a_roster_that_did_not_change_keeps_its_tiles() {
    let fake = Arc::new(FakeCallMedia::default());
    let (session, _camera) = joined(&fake).await;
    let mut app = app();
    show(&mut app, &session);
    let before: Vec<Entity> = app
        .world_mut()
        .query_filtered::<Entity, With<VideoTile>>()
        .iter(app.world())
        .collect();

    app.update();
    app.update();

    let after: Vec<Entity> = app
        .world_mut()
        .query_filtered::<Entity, With<VideoTile>>()
        .iter(app.world())
        .collect();
    assert_eq!(before, after);
}

#[tokio::test]
async fn a_frame_replaces_the_tiles_image_data_and_size() {
    let fake = Arc::new(FakeCallMedia::default());
    let (session, camera) = joined(&fake).await;
    let mut app = app();
    show(&mut app, &session);
    let (width, height, _) = tile_image(&mut app, &camera);
    assert_eq!(
        (width, height),
        (1, 1),
        "a placeholder until a frame arrives"
    );

    assert!(fake.push_frame(&camera, frame(4, 2, 0x40)));
    app.update();
    let (width, height, data) = tile_image(&mut app, &camera);
    assert_eq!((width, height), (4, 2));
    assert_eq!(data, vec![0x40; 32]);

    assert!(fake.push_frame(&camera, frame(4, 2, 0x90)));
    app.update();
    let (width, height, data) = tile_image(&mut app, &camera);
    assert_eq!((width, height), (4, 2));
    assert_eq!(data, vec![0x90; 32]);

    assert!(fake.push_frame(&camera, frame(2, 2, 0x10)));
    app.update();
    let (width, height, data) = tile_image(&mut app, &camera);
    assert_eq!(
        (width, height),
        (2, 2),
        "a new picture size resizes the image"
    );
    assert_eq!(data, vec![0x10; 16]);
}

/// A decoded I420 picture reaches the tile as the decoder made it: the tile's image holds
/// the planes themselves (a single-channel texture as wide as the luma stride), and the
/// layout tells the material where the chroma planes are. No RGBA conversion on the way.
#[tokio::test]
async fn an_i420_picture_is_shown_without_converting_it() {
    let fake = Arc::new(FakeCallMedia::default());
    let (session, camera) = joined(&fake).await;
    let mut app = app();
    show(&mut app, &session);

    let (w, h, stride, uv_stride) = (6_u32, 4_u32, 8_usize, 4_usize);
    let len = stride * 4 + uv_stride * 2 * 2;
    let planes: Vec<u8> = (0..len).map(|i| u8::try_from(i).unwrap()).collect();
    let picture =
        elementium_types::I420Frame::from_padded(w, h, planes.clone(), stride, uv_stride, 5)
            .unwrap();
    assert!(fake.push_frame(&camera, picture));
    app.update();

    let world = app.world_mut();
    let tile = world
        .query::<&VideoTile>()
        .iter(world)
        .find(|tile| tile.track_id == camera)
        .unwrap();
    assert_eq!(tile.size(), UVec2::new(w, h));
    assert!(tile.layout.is_i420());
    assert_eq!(tile.layout.u_offset, 8 * 4);
    assert_eq!(tile.layout.v_offset, 8 * 4 + 4 * 2);
    let image = world.resource::<Assets<Image>>().get(&tile.image).unwrap();
    assert_eq!(image.texture_descriptor.format, TextureFormat::R8Unorm);
    assert_eq!((image.width(), image.height()), (8, 6));
    assert_eq!(image.data.as_deref(), Some(planes.as_slice()));
}

/// A tile's picture is handed to the renderer, not kept in the main world as well. With the
/// default usage Bevy clones the whole frame on every extract, a full RGBA copy per frame
/// per tile; with render-world-only usage it moves the bytes and writes them into the
/// texture it already has.
#[tokio::test]
async fn tile_pictures_are_moved_to_the_renderer_not_copied() {
    let fake = Arc::new(FakeCallMedia::default());
    let (session, camera) = joined(&fake).await;
    let mut app = app();
    show(&mut app, &session);
    let usage = |app: &mut App| {
        let handle = app
            .world_mut()
            .query::<&VideoTile>()
            .iter(app.world())
            .find(|tile| tile.track_id == camera)
            .expect("a tile for the track")
            .image
            .clone();
        app.world()
            .resource::<Assets<Image>>()
            .get(&handle)
            .expect("the tile's image is alive")
            .asset_usage
    };
    assert_eq!(
        usage(&mut app),
        RenderAssetUsages::RENDER_WORLD,
        "the placeholder"
    );

    assert!(fake.push_frame(&camera, frame(4, 2, 0x40)));
    app.update();
    assert_eq!(
        usage(&mut app),
        RenderAssetUsages::RENDER_WORLD,
        "a resized picture"
    );
}

#[tokio::test]
async fn frames_that_pile_up_between_updates_show_only_the_newest() {
    let fake = Arc::new(FakeCallMedia::default());
    let (session, camera) = joined(&fake).await;
    let mut app = app();
    show(&mut app, &session);

    for shade in 1..=5 {
        assert!(fake.push_frame(&camera, frame(2, 2, shade)));
    }
    app.update();

    assert_eq!(tile_image(&mut app, &camera).2, vec![5; 16]);
    assert_eq!(
        frames_shown(&mut app, &camera),
        1,
        "stale frames are dropped"
    );
    app.update();
    assert_eq!(frames_shown(&mut app, &camera), 1, "a frame is shown once");
}

#[tokio::test]
async fn a_frame_reaches_only_its_own_tile() {
    let fake = Arc::new(FakeCallMedia::default());
    let (mut session, camera) = joined(&fake).await;
    let remote = session.subscribe(bob(), TrackKind::Camera).await.unwrap();
    let mut app = app();
    show(&mut app, &session);

    assert!(fake.push_frame(&remote, frame(2, 2, 0x77)));
    app.update();

    assert_eq!(tile_image(&mut app, &remote).2, vec![0x77; 16]);
    assert_eq!(
        tile_image(&mut app, &camera).0,
        1,
        "the local tile is untouched"
    );
    assert_eq!(frames_shown(&mut app, &camera), 0);
}

#[tokio::test]
async fn a_malformed_frame_is_dropped_and_the_tile_keeps_its_picture() {
    let fake = Arc::new(FakeCallMedia::default());
    let (session, camera) = joined(&fake).await;
    let mut app = app();
    show(&mut app, &session);
    assert!(fake.push_frame(&camera, frame(2, 2, 0x33)));
    app.update();

    let mut short = frame(2, 2, 0x99);
    short.data.truncate(15);
    assert!(fake.push_frame(&camera, short));
    app.update();
    let mut empty = frame(2, 2, 0x99);
    empty.width = 0;
    assert!(fake.push_frame(&camera, empty));
    app.update();

    assert_eq!(tile_image(&mut app, &camera).2, vec![0x33; 16]);
    assert_eq!(frames_shown(&mut app, &camera), 1);
}

#[tokio::test]
async fn frames_pushed_from_another_thread_reach_the_tile() {
    let fake = Arc::new(FakeCallMedia::default());
    let (session, camera) = joined(&fake).await;
    let mut app = app();
    show(&mut app, &session);

    let producer = {
        let fake = Arc::clone(&fake);
        let camera = camera.clone();
        std::thread::spawn(move || {
            for shade in 1..=200_u8 {
                fake.push_frame(&camera, frame(2, 2, shade));
                std::thread::sleep(Duration::from_millis(1));
            }
        })
    };
    let mut last_seen = 0;
    while !producer.is_finished() {
        app.update();
        let shown = frames_shown(&mut app, &camera);
        assert!(shown >= last_seen);
        last_seen = shown;
    }
    producer.join().unwrap();
    app.update();

    assert_eq!(tile_image(&mut app, &camera).2, vec![200; 16]);
    assert!(last_seen > 0, "frames arrived while the app kept updating");
}

#[tokio::test]
async fn a_tile_follows_its_track_to_a_new_frame_slot() {
    let fake = Arc::new(FakeCallMedia::default());
    let (session, camera) = joined(&fake).await;
    let mut app = app();
    show(&mut app, &session);

    let fresh = elementium_platform::FrameSlot::default();
    let mut roster = tracks_of(&session);
    for track in &mut roster {
        track.slot = fresh.clone();
    }
    app.world_mut().resource_mut::<TileRoster>().set(roster);
    app.update();
    fresh.put(frame(2, 2, 0x55));
    app.update();

    assert_eq!(tile_image(&mut app, &camera).2, vec![0x55; 16]);
}
