//! Spike criterion 4 (R1): an `OpenXR` session renders a cube in a world-space panel.
//!
//! The plugin is `bevy_mod_openxr` from `bevy_oxr` PR #212, the only one that builds on Bevy
//! 0.20. The app needs an `OpenXR` runtime; with no headset that is Monado's simulated driver
//! (`scripts/spike-openxr-monado.sh` starts it and runs this example).
//!
//! The example logs every `OpenXR` session state change, counts frames rendered while the Bevy
//! side reports a running session, and exits 0 once the session has been `VISIBLE` or `FOCUSED`
//! and at least `--frames` frames (default 120) were rendered. After `--timeout` seconds
//! (default 60) it exits 2 and names the furthest state reached.

use std::time::{Duration, Instant};

use bevy::app::ScheduleRunnerPlugin;
use bevy::log::info;
use bevy::prelude::*;
use bevy::render::pipelined_rendering::PipelinedRenderingPlugin;
use bevy::window::ExitCondition;
use bevy::winit::WinitPlugin;
use bevy_mod_openxr::add_xr_plugins;
use bevy_mod_openxr::poll_events::{OxrEventHandlerExt as _, OxrEventIn};
use bevy_mod_xr::session::XrState;
use openxr::{Event, SessionState};

const DEFAULT_FRAMES: u32 = 120;
const DEFAULT_TIMEOUT_SECS: u64 = 60;
/// Exit code when the session never got far enough in time.
const EXIT_TIMEOUT: u8 = 2;
/// Panel centre, in metres in front of and above the tracking origin.
const PANEL_CENTRE: Vec3 = Vec3::new(0.0, 1.5, -1.5);

#[derive(Resource)]
struct Goal {
    frames: u32,
    deadline: Instant,
}

#[derive(Resource, Default)]
struct Progress {
    frames: u32,
    reached_visible: bool,
    furthest: Option<SessionState>,
}

#[derive(Component)]
struct Spinner;

fn main() -> AppExit {
    let (frames, timeout) = parse_args();
    App::new()
        .add_plugins(add_xr_plugins(
            DefaultPlugins
                .build()
                .disable::<PipelinedRenderingPlugin>()
                .disable::<WinitPlugin>()
                .set(WindowPlugin {
                    primary_window: None,
                    exit_condition: ExitCondition::DontExit,
                    ..default()
                }),
        ))
        .add_plugins(ScheduleRunnerPlugin::run_loop(Duration::from_millis(1)))
        .insert_resource(Goal {
            frames,
            deadline: Instant::now()
                .checked_add(timeout)
                .unwrap_or_else(Instant::now),
        })
        .init_resource::<Progress>()
        .add_oxr_event_handler(log_session_state)
        .add_systems(Startup, setup)
        .add_systems(Update, (spin, count_frames, finish))
        .run()
}

fn parse_args() -> (u32, Duration) {
    let mut frames = DEFAULT_FRAMES;
    let mut timeout = DEFAULT_TIMEOUT_SECS;
    let mut args = std::env::args().skip(1);
    while let Some(flag) = args.next() {
        let value = args.next().and_then(|v| v.parse::<u64>().ok());
        match (flag.as_str(), value) {
            ("--frames", Some(v)) => frames = u32::try_from(v).unwrap_or(DEFAULT_FRAMES),
            ("--timeout", Some(v)) => timeout = v,
            _ => bevy::log::warn!(flag, "ignoring unknown or incomplete argument"),
        }
    }
    (frames, Duration::from_secs(timeout))
}

// Vector arithmetic on floats cannot overflow.
#[allow(clippy::arithmetic_side_effects)]
fn setup(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    commands.spawn((
        Mesh3d(meshes.add(Rectangle::new(1.2, 0.8))),
        MeshMaterial3d(materials.add(Color::srgb_u8(40, 44, 60))),
        Transform::from_translation(PANEL_CENTRE),
    ));
    commands.spawn((
        Spinner,
        Mesh3d(meshes.add(Cuboid::new(0.3, 0.3, 0.3))),
        MeshMaterial3d(materials.add(Color::srgb_u8(124, 144, 255))),
        Transform::from_translation(PANEL_CENTRE + Vec3::Z * 0.2),
    ));
    commands.spawn((
        PointLight::default(),
        Transform::from_translation(PANEL_CENTRE + Vec3::new(1.0, 1.0, 1.0)),
    ));
    commands.spawn(Camera3d::default());
}

#[allow(clippy::needless_pass_by_value)]
fn spin(time: Res<Time>, mut spinners: Query<&mut Transform, With<Spinner>>) {
    for mut transform in &mut spinners {
        transform.rotate_y(time.delta_secs());
    }
}

#[allow(clippy::needless_pass_by_value)]
fn log_session_state(event: OxrEventIn, mut progress: ResMut<Progress>) {
    if let Event::SessionStateChanged(change) = *event {
        let state = change.state();
        info!(?state, "OpenXR session state");
        if matches!(state, SessionState::VISIBLE | SessionState::FOCUSED) {
            progress.reached_visible = true;
        }
        progress.furthest = Some(state);
    }
}

fn count_frames(state: Option<Res<XrState>>, mut progress: ResMut<Progress>) {
    if state.is_some_and(|s| *s == XrState::Running) {
        progress.frames = progress.frames.saturating_add(1);
        if progress.frames.is_multiple_of(30) {
            info!(frames = progress.frames, "frames rendered while running");
        }
    }
}

#[allow(clippy::needless_pass_by_value)]
fn finish(goal: Res<Goal>, progress: Res<Progress>, mut exit: MessageWriter<AppExit>) {
    if progress.reached_visible && progress.frames >= goal.frames {
        info!(frames = progress.frames, "spike passed");
        exit.write(AppExit::Success);
    } else if Instant::now() >= goal.deadline {
        bevy::log::error!(
            frames = progress.frames,
            furthest = ?progress.furthest,
            reached_visible = progress.reached_visible,
            "spike timed out"
        );
        exit.write(AppExit::from_code(EXIT_TIMEOUT));
    }
}
