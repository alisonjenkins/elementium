//! Spike criterion 6 (R1): decoded video frames reach a texture at 30 fps without blocking
//! the render thread.
//!
//! A worker thread builds a synthetic picture, encodes it as VP8 and decodes it again with
//! `elementium-codec`, so the frames are real decoder output in I420. It converts them to
//! RGBA and hands them over a bounded channel. The Bevy side only swaps the newest frame
//! into an image asset, which the renderer uploads. A full channel drops the frame; it never
//! blocks the worker or the app.
//!
//! Run: `cargo run -p elementium-app --example spike_video_texture --release -- --seconds 10`
//! Stdout, once a second: frames uploaded, decode cost on the worker, render fps, and the
//! longest main-loop frame. A long frame while uploads continue would mean uploads block.

use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::thread;
use std::time::{Duration, Instant};

use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use bevy::window::PresentMode;
use bevy::winit::WinitSettings;
use elementium_codec::{Vp8Decoder, Vp8Encoder, i420_to_rgba, rgba_to_i420};

const WIDTH: u32 = 1280;
const HEIGHT: u32 = 720;
const FRAME_RATE: u32 = 30;
const BITRATE_KBPS: u32 = 2_000;

struct Decoded {
    rgba: Vec<u8>,
    worker_cost: Duration,
}

#[derive(Resource)]
struct Inbox(Mutex<Receiver<Decoded>>);

#[derive(Resource)]
struct Screen(Handle<Image>);

#[derive(Resource)]
struct RunFor(Option<f32>);

#[derive(Resource, Default)]
struct Stats {
    uploaded: u32,
    worker_cost_total: Duration,
    worst_frame: Duration,
}

use std::sync::Mutex;

fn seconds_from_args() -> Option<f32> {
    let mut args = std::env::args();
    while let Some(arg) = args.next() {
        if arg == "--seconds" {
            return args.next().and_then(|value| value.parse().ok());
        }
    }
    None
}

/// A moving bar over a gradient, so a stalled texture is visible on screen.
fn synthetic_rgba(tick: u32) -> Vec<u8> {
    let width = usize::try_from(WIDTH).unwrap_or(0);
    let height = usize::try_from(HEIGHT).unwrap_or(0);
    let bar = usize::try_from(tick.wrapping_mul(16) % WIDTH).unwrap_or(0);
    let mut rgba = Vec::with_capacity(width.saturating_mul(height).saturating_mul(4));
    for y in 0..height {
        for x in 0..width {
            let in_bar = x >= bar && x < bar.saturating_add(64);
            let shade =
                u8::try_from(x.saturating_mul(255).checked_div(width).unwrap_or(0)).unwrap_or(255);
            let row =
                u8::try_from(y.saturating_mul(255).checked_div(height).unwrap_or(0)).unwrap_or(255);
            if in_bar {
                rgba.extend_from_slice(&[255, 255, 255, 255]);
            } else {
                rgba.extend_from_slice(&[shade, row, 128, 255]);
            }
        }
    }
    rgba
}

fn spawn_worker(out: &SyncSender<Decoded>) -> Result<(), String> {
    let mut encoder = Vp8Encoder::new(WIDTH, HEIGHT, BITRATE_KBPS, FRAME_RATE)
        .map_err(|error| format!("vp8 encoder: {error}"))?;
    let mut decoder = Vp8Decoder::new().map_err(|error| format!("vp8 decoder: {error}"))?;
    let out = out.clone();
    thread::Builder::new()
        .name("video-worker".into())
        .spawn(move || {
            let period =
                Duration::from_secs_f32(1.0 / f32::from(u8::try_from(FRAME_RATE).unwrap_or(30)));
            let mut next = Instant::now();
            let mut tick = 0_u32;
            loop {
                let started = Instant::now();
                let picture = rgba_to_i420(WIDTH, HEIGHT, &synthetic_rgba(tick));
                let Ok(packets) = encoder.encode(&picture) else {
                    return;
                };
                for packet in packets {
                    let Ok(frames) = decoder.decode(&packet.data) else {
                        return;
                    };
                    for frame in frames {
                        let rgba = i420_to_rgba(&frame).data;
                        let message = Decoded {
                            rgba,
                            worker_cost: started.elapsed(),
                        };
                        match out.try_send(message) {
                            Ok(()) | Err(TrySendError::Full(_)) => {}
                            Err(TrySendError::Disconnected(_)) => return,
                        }
                    }
                }
                tick = tick.wrapping_add(1);
                next = next.checked_add(period).unwrap_or_else(Instant::now);
                thread::sleep(next.saturating_duration_since(Instant::now()));
            }
        })
        .map_err(|error| format!("spawn worker: {error}"))?;
    Ok(())
}

fn main() -> AppExit {
    let (sender, receiver) = mpsc::sync_channel::<Decoded>(2);
    if let Err(error) = spawn_worker(&sender) {
        eprintln!("spike_video_texture: {error}");
        return AppExit::error();
    }
    App::new()
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window {
                title: "spike_video_texture".into(),
                present_mode: PresentMode::AutoNoVsync,
                ..default()
            }),
            ..default()
        }))
        .insert_resource(WinitSettings::continuous())
        .insert_resource(Inbox(Mutex::new(receiver)))
        .insert_resource(RunFor(seconds_from_args()))
        .init_resource::<Stats>()
        .add_systems(Startup, setup)
        .add_systems(Update, (upload, report, stop_after))
        .run()
}

fn setup(mut commands: Commands, mut images: ResMut<Assets<Image>>) {
    let image = Image::new_fill(
        Extent3d {
            width: WIDTH,
            height: HEIGHT,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        &[0, 0, 0, 255],
        TextureFormat::Rgba8UnormSrgb,
        default(),
    );
    let handle = images.add(image);
    commands.spawn(Camera2d);
    commands.spawn(Sprite::from_image(handle.clone()));
    commands.insert_resource(Screen(handle));
}

// Bevy system parameters (Res, Single, Local) are passed by value; the scheduler fixes
// that signature, so this lint cannot be satisfied.
#[allow(clippy::needless_pass_by_value)]
fn upload(
    inbox: Res<Inbox>,
    screen: Res<Screen>,
    mut images: ResMut<Assets<Image>>,
    mut stats: ResMut<Stats>,
    time: Res<Time<Real>>,
) {
    stats.worst_frame = stats.worst_frame.max(time.delta());
    let Ok(receiver) = inbox.0.lock() else {
        return;
    };
    let mut newest = None;
    while let Ok(message) = receiver.try_recv() {
        newest = Some(message);
    }
    drop(receiver);
    let Some(message) = newest else {
        return;
    };
    if let Some(mut image) = images.get_mut(&screen.0) {
        image.data = Some(message.rgba);
        stats.uploaded = stats.uploaded.saturating_add(1);
        stats.worker_cost_total = stats.worker_cost_total.saturating_add(message.worker_cost);
    }
}

// Bevy system parameters (Res, Single, Local) are passed by value; the scheduler fixes
// that signature, so this lint cannot be satisfied.
#[allow(clippy::needless_pass_by_value)]
fn report(
    time: Res<Time<Real>>,
    mut stats: ResMut<Stats>,
    mut frames: Local<u32>,
    mut last: Local<f32>,
) {
    *frames = frames.saturating_add(1);
    let now = time.elapsed_secs();
    if now - *last < 1.0 {
        return;
    }
    let seconds = now - *last;
    *last = now;
    let uploaded = stats.uploaded;
    let mean_cost_ms = if uploaded == 0 {
        0.0
    } else {
        stats.worker_cost_total.as_secs_f32() * 1000.0
            / f32::from(u16::try_from(uploaded).unwrap_or(u16::MAX))
    };
    println!(
        "render_fps={:.1} uploaded={} worker_cost_ms={:.1} worst_main_frame_ms={:.1}",
        f32::from(u16::try_from(*frames).unwrap_or(u16::MAX)) / seconds,
        uploaded,
        mean_cost_ms,
        stats.worst_frame.as_secs_f32() * 1000.0,
    );
    *frames = 0;
    *stats = Stats::default();
}

// Bevy system parameters (Res, Single, Local) are passed by value; the scheduler fixes
// that signature, so this lint cannot be satisfied.
#[allow(clippy::needless_pass_by_value)]
fn stop_after(run_for: Res<RunFor>, time: Res<Time<Real>>, mut exit: MessageWriter<AppExit>) {
    if run_for.0.is_some_and(|limit| time.elapsed_secs() >= limit) {
        exit.write(AppExit::Success);
    }
}
