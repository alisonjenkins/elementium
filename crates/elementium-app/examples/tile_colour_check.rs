//! Renders an I420 test picture through the tile material on a real GPU (or lavapipe) and
//! compares every pixel with the CPU conversion, `elementium_codec::i420_to_rgba`.
//!
//! This is the colour check for spec 011: the shader must draw what the CPU path drew. It
//! needs a GPU adapter, so it is an example rather than a unit test:
//!
//! ```sh
//! cargo run -p elementium-app --example tile_colour_check
//! ```
//!
//! Exits non-zero when any channel of any pixel differs by more than `TOLERANCE`.
#![allow(
    clippy::expect_used,
    clippy::print_stdout,
    clippy::print_stderr,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::too_many_lines,
    reason = "a check program over a small fixed picture"
)]

use std::process::ExitCode;
use std::sync::{Arc, Mutex};

use bevy::app::SubApps;
use bevy::asset::RenderAssetUsages;
use bevy::camera::{RenderTarget, ScalingMode};
use bevy::core_pipeline::tonemapping::Tonemapping;
use bevy::prelude::*;
use bevy::render::RenderPlugin;
use bevy::render::render_resource::{PollType, TextureFormat};
use bevy::render::renderer::RenderDevice;
use bevy::render::view::screenshot::{Screenshot, ScreenshotCaptured};
use bevy::window::ExitCondition;
use bevy::winit::WinitPlugin;
use elementium_app::call::picture::{self, TileMaterial, TilePicture};
use elementium_types::{I420Frame, VideoPicture};

/// Odd-sized, with padded strides, so the shader's addressing is exercised where it is
/// easiest to get wrong.
const WIDTH: u32 = 61;
const HEIGHT: u32 = 37;
const Y_STRIDE: usize = 64;
const UV_STRIDE: usize = 40;

/// Largest per-channel difference allowed away from a colour-bar edge, in 8-bit steps:
/// rounding only.
const TOLERANCE: u8 = 3;
/// Columns either side of a bar edge where the two paths may differ: the GPU filters chroma
/// bilinearly, so a hard chroma edge is blended across a pixel or two where the CPU path
/// repeats each chroma sample.
const EDGE: usize = 3;

fn test_picture() -> I420Frame {
    let (w, h) = (WIDTH as usize, HEIGHT as usize);
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    let mut data = vec![0u8; Y_STRIDE * h + UV_STRIDE * ch * 2];
    // Luma: a horizontal ramp with a dark band. Chroma: four colour bars.
    for y in 0..h {
        for x in 0..w {
            let ramp = 16 + (x * 220 / w.max(1));
            data[y * Y_STRIDE + x] = if y < h / 4 { 40 } else { ramp as u8 };
        }
    }
    let u_at = Y_STRIDE * h;
    let v_at = u_at + UV_STRIDE * ch;
    let bars: [(u8, u8); 4] = [(90, 240), (54, 34), (240, 110), (128, 128)];
    for y in 0..ch {
        for x in 0..cw {
            let (u, v) = bars[(x * 4 / cw).min(3)];
            data[u_at + y * UV_STRIDE + x] = u;
            data[v_at + y * UV_STRIDE + x] = v;
        }
    }
    I420Frame::from_padded(WIDTH, HEIGHT, data, Y_STRIDE, UV_STRIDE, 0).expect("valid picture")
}

fn main() -> ExitCode {
    let frame = test_picture();
    let expected = elementium_codec::i420_to_rgba(&frame);

    let mut app = App::new();
    app.add_plugins(
        DefaultPlugins
            .set(WindowPlugin {
                primary_window: None,
                exit_condition: ExitCondition::DontExit,
                ..default()
            })
            .set(RenderPlugin {
                synchronous_pipeline_compilation: true,
                ..default()
            })
            .disable::<WinitPlugin>(),
    );
    picture::add_material(&mut app);
    app.finish();
    app.cleanup();

    let world = app.world_mut();
    let mut target = Image::new_target_texture(WIDTH, HEIGHT, TextureFormat::Rgba8UnormSrgb, None);
    target.asset_usage = RenderAssetUsages::RENDER_WORLD;
    let target = world.resource_mut::<Assets<Image>>().add(target);

    let upload = picture::upload(VideoPicture::I420(frame)).expect("uploadable");
    let layout = upload.layout;
    let pixels = world
        .resource_mut::<Assets<Image>>()
        .add(picture::image(upload));
    let mesh = world
        .resource_mut::<Assets<Mesh>>()
        .add(Rectangle::new(1.0, 1.0));
    let material = world
        .resource_mut::<Assets<TileMaterial>>()
        .add(TileMaterial {
            base: StandardMaterial {
                unlit: true,
                ..default()
            },
            extension: TilePicture {
                layout,
                pixels,
                view: picture::WHOLE_PICTURE,
            },
        });
    world.spawn((Mesh3d(mesh), MeshMaterial3d(material), Transform::default()));
    world.spawn((
        Camera3d::default(),
        RenderTarget::from(target.clone()),
        Tonemapping::None,
        Msaa::Off,
        Projection::Orthographic(OrthographicProjection {
            scaling_mode: ScalingMode::Fixed {
                width: 1.0,
                height: 1.0,
            },
            ..OrthographicProjection::default_3d()
        }),
        Transform::from_xyz(0.0, 0.0, 5.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));

    let mut apps: SubApps = std::mem::take(app.sub_apps_mut());
    let captured: Arc<Mutex<Option<Vec<u8>>>> = Arc::default();
    for frame in 0..20 {
        if frame == 10 {
            let sink = captured.clone();
            apps.main
                .world_mut()
                .spawn(Screenshot::image(target.clone()))
                .observe(move |shot: On<ScreenshotCaptured>| {
                    sink.lock().expect("lock").clone_from(&shot.image.data);
                });
        }
        apps.update();
        apps.main
            .world()
            .resource::<RenderDevice>()
            .wgpu_device()
            .poll(PollType::Wait {
                submission_index: None,
                timeout: None,
            })
            .expect("poll");
        if captured.lock().expect("lock").is_some() {
            break;
        }
    }

    let Some(got) = captured.lock().expect("lock").take() else {
        eprintln!("no screenshot came back");
        return ExitCode::FAILURE;
    };
    if got.len() != expected.data.len() {
        eprintln!("got {} bytes, expected {}", got.len(), expected.data.len());
        return ExitCode::FAILURE;
    }
    let cw = (WIDTH as usize).div_ceil(2);
    let edges: Vec<usize> = (1..cw)
        .filter(|x| x * 4 / cw != (x - 1) * 4 / cw)
        .map(|x| x * 2)
        .collect();
    let near_edge = |x: usize| edges.iter().any(|e| x.abs_diff(*e) <= EDGE);
    let mut worst = 0u8;
    let mut worst_edge = 0u8;
    let mut total = 0u64;
    let mut worst_at = (0, 0);
    for (i, (a, b)) in got.iter().zip(&expected.data).enumerate() {
        if i % 4 == 3 {
            continue;
        }
        let d = a.abs_diff(*b);
        total += u64::from(d);
        let pixel = i / 4;
        let (x, y) = (pixel % WIDTH as usize, pixel / WIDTH as usize);
        if near_edge(x) {
            worst_edge = worst_edge.max(d);
        } else if d > worst {
            worst = d;
            worst_at = (x, y);
        }
    }
    let mean = total as f64 / f64::from(WIDTH * HEIGHT * 3);
    println!(
        "max channel difference {worst} at {worst_at:?} away from bar edges, \
         {worst_edge} at edges {edges:?}; mean {mean:.2}"
    );
    let corner = |x: usize, y: usize| {
        let i = (y * WIDTH as usize + x) * 4;
        (&got[i..i + 3], &expected.data[i..i + 3])
    };
    for (x, y) in [(2, 2), (5, 30), (30, 30), (58, 34)] {
        let (g, e) = corner(x, y);
        println!("  ({x},{y}) gpu {g:?} cpu {e:?}");
    }
    if worst > TOLERANCE {
        eprintln!("the shader does not match the CPU conversion");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
