//! Spike criterion 1 (R1): 500 text items scrolling in a 3D scene, with an fps counter.
//!
//! Bevy 0.20 has no world-space text for a 3D camera: `Text2d` draws in the 2D phase only.
//! So this takes the texture-backed panel approach: every item is a `Text2d` on its own
//! render layer, a `Camera2d` renders that layer into an image, and a tilted 3D quad shows
//! the image. Scrolling moves the offscreen camera.
//!
//! Run: `cargo run -p elementium-app --example spike_timeline --release -- --seconds 10`
//! The fps is printed to stdout once a second, uncapped (no vsync).

use bevy::camera::{RenderTarget, visibility::RenderLayers};
use bevy::diagnostic::{DiagnosticsStore, FrameTimeDiagnosticsPlugin};
use bevy::prelude::*;
use bevy::render::render_resource::TextureFormat;
use bevy::render::view::screenshot::{Screenshot, save_to_disk};
use bevy::window::PresentMode;
use bevy::winit::WinitSettings;

const ITEMS: u16 = 500;
const LINE_HEIGHT: f32 = 36.0;
const PANEL_WIDTH: u32 = 1280;
const PANEL_HEIGHT: u32 = 720;
/// Scroll speed in texture pixels per second: about three lines a second.
const SCROLL_SPEED: f32 = 108.0;
const PANEL_LAYER: usize = 1;

#[derive(Resource)]
struct RunFor(Option<f32>);

#[derive(Component)]
struct ScrollCamera;

#[derive(Component)]
struct Panel;

#[derive(Component)]
struct FpsText;

/// The value after `flag` on the command line, if any.
fn arg_value(flag: &str) -> Option<String> {
    let mut args = std::env::args();
    while let Some(arg) = args.next() {
        if arg == flag {
            return args.next();
        }
    }
    None
}

fn seconds_from_args() -> Option<f32> {
    arg_value("--seconds").and_then(|value| value.parse().ok())
}

/// `--screenshot <path>` saves the window once, after two seconds, for a legibility check.
#[derive(Resource)]
struct ShotPath(Option<String>);

/// The system sans-serif on desktop, which has CJK fallbacks. A browser has no system font
/// discovery, so there it is Bevy's bundled font, which lacks CJK.
fn item_font() -> FontSource {
    if cfg!(target_arch = "wasm32") {
        FontSource::default()
    } else {
        FontSource::sans_serif()
    }
}

fn main() -> AppExit {
    App::new()
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window {
                title: "spike_timeline".into(),
                present_mode: PresentMode::AutoNoVsync,
                ..default()
            }),
            ..default()
        }))
        .add_plugins(FrameTimeDiagnosticsPlugin::default())
        .insert_resource(WinitSettings::continuous())
        .insert_resource(RunFor(seconds_from_args()))
        .insert_resource(ShotPath(arg_value("--screenshot")))
        .add_systems(Startup, setup)
        .add_systems(Update, (scroll, sway, report_fps, stop_after, screenshot))
        .run()
}

fn setup(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut images: ResMut<Assets<Image>>,
) {
    let image = images.add(Image::new_target_texture(
        PANEL_WIDTH,
        PANEL_HEIGHT,
        TextureFormat::Rgba8Unorm,
        Some(TextureFormat::Rgba8UnormSrgb),
    ));
    let layer = RenderLayers::layer(PANEL_LAYER);

    commands.spawn((
        Camera2d,
        Camera {
            order: -1,
            clear_color: Color::srgb(0.07, 0.07, 0.10).into(),
            ..default()
        },
        RenderTarget::Image(image.clone().into()),
        layer.clone(),
        ScrollCamera,
    ));

    for index in 0..ITEMS {
        let y = -f32::from(index) * LINE_HEIGHT;
        commands.spawn((
            Text2d(format!(
                "{index:03}  @user{index}: message body number {index}, with unicode 日本語 ünï",
            )),
            TextFont {
                font: item_font(),
                font_size: FontSize::Px(26.0),
                ..default()
            },
            TextColor(Color::srgb(0.9, 0.9, 0.95)),
            Transform::from_xyz(0.0, y, 0.0),
            layer.clone(),
        ));
    }

    commands.spawn((
        Mesh3d(meshes.add(Rectangle::new(1.6, 0.9))),
        MeshMaterial3d(materials.add(StandardMaterial {
            base_color_texture: Some(image),
            unlit: true,
            ..default()
        })),
        Panel,
    ));

    commands.spawn((
        Camera3d::default(),
        Transform::from_xyz(0.0, 0.0, 1.3).looking_at(Vec3::ZERO, Vec3::Y),
    ));

    commands.spawn((
        Text::new("fps"),
        Node {
            position_type: PositionType::Absolute,
            top: px(8),
            left: px(8),
            ..default()
        },
        FpsText,
    ));
}

// Bevy system parameters (Res, Single, Local) are passed by value; the scheduler fixes
// that signature, so this lint cannot be satisfied.
#[allow(clippy::needless_pass_by_value)]
fn scroll(time: Res<Time>, mut camera: Single<&mut Transform, With<ScrollCamera>>) {
    let total = f32::from(ITEMS) * LINE_HEIGHT;
    camera.translation.y = -((time.elapsed_secs() * SCROLL_SPEED) % total);
}

// Bevy system parameters (Res, Single, Local) are passed by value; the scheduler fixes
// that signature, so this lint cannot be satisfied.
#[allow(clippy::needless_pass_by_value)]
fn sway(time: Res<Time>, mut panel: Single<&mut Transform, With<Panel>>) {
    panel.rotation = Quat::from_rotation_y((time.elapsed_secs() * 0.5).sin() * 0.35);
}

fn fps(diagnostics: &DiagnosticsStore) -> Option<f64> {
    diagnostics
        .get(&FrameTimeDiagnosticsPlugin::FPS)
        .and_then(bevy::diagnostic::Diagnostic::smoothed)
}

// Bevy system parameters (Res, Single, Local) are passed by value; the scheduler fixes
// that signature, so this lint cannot be satisfied.
#[allow(clippy::needless_pass_by_value)]
fn report_fps(
    time: Res<Time<Real>>,
    diagnostics: Res<DiagnosticsStore>,
    mut text: Single<&mut Text, With<FpsText>>,
    mut last_print: Local<f32>,
) {
    let Some(value) = fps(&diagnostics) else {
        return;
    };
    text.0 = format!("{value:.0} fps");
    if time.elapsed_secs() - *last_print >= 1.0 {
        *last_print = time.elapsed_secs();
        println!("fps={value:.1}");
    }
}

// Bevy system parameters (Res, Single, Local) are passed by value; the scheduler fixes
// that signature, so this lint cannot be satisfied.
#[allow(clippy::needless_pass_by_value)]
fn stop_after(run_for: Res<RunFor>, time: Res<Time<Real>>, mut exit: MessageWriter<AppExit>) {
    if run_for.0.is_some_and(|limit| time.elapsed_secs() >= limit) {
        exit.write(AppExit::Success);
    }
}

// Bevy system parameters (Res, Single, Local) are passed by value; the scheduler fixes
// that signature, so this lint cannot be satisfied.
#[allow(clippy::needless_pass_by_value)]
fn screenshot(
    mut commands: Commands,
    path: Res<ShotPath>,
    time: Res<Time<Real>>,
    mut taken: Local<bool>,
) {
    if *taken || time.elapsed_secs() < 2.0 {
        return;
    }
    if let Some(path) = &path.0 {
        commands
            .spawn(Screenshot::primary_window())
            .observe(save_to_disk(path.clone()));
    }
    *taken = true;
}
