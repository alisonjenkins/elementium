//! The app as `main` assembles it, headless: the right pieces exist and the saved session is
//! tried at start-up. No window, no GPU, no homeserver.
#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::unwrap_used
)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use bevy::ecs::system::RunSystemOnce;
use bevy::prelude::*;
use elementium_app::assembly::{self, SetupError, build, build_logic, real_port_from};
use elementium_app::client_bridge::{AuthState, ClientHandle, RoomsState, SignInError};
use elementium_app::client_port::FakePort;
use elementium_app::diagnostics_export::CallDiagnosticsLines;
use elementium_app::ui::panel::ensure_scene_camera;
use elementium_app::ui::{ChatLogicPlugin, ChatViewPlugin};
use elementium_client::fake::{FakeClient, Operation};

const USER: &str = "@tester1:example.org";
const PASSWORD: &str = "correct horse battery staple";

fn client() -> FakeClient {
    FakeClient::new().with_account(USER, PASSWORD)
}

fn handle(client: &FakeClient) -> ClientHandle {
    ClientHandle::new(Arc::new(FakePort::new(client.clone())))
}

fn logic_app(client: &FakeClient) -> App {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    build_logic(&mut app, handle(client));
    app
}

fn run_until(app: &mut App, mut done: impl FnMut(&World) -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done(app.world()) {
        if Instant::now() >= deadline {
            return false;
        }
        app.update();
        std::thread::sleep(Duration::from_millis(2));
    }
    true
}

fn sign_in_once(client: &FakeClient) {
    bevy::tasks::block_on(client.sign_in_with_password(USER, PASSWORD)).expect("sign in");
}

#[test]
fn the_logic_half_registers_the_chat_screens_and_the_client() {
    let app = logic_app(&client());

    assert!(app.is_plugin_added::<ChatLogicPlugin>());
    assert!(app.world().contains_resource::<ClientHandle>());
    assert!(
        app.world()
            .contains_resource::<elementium_app::runtime::AsyncBridge>()
    );
    assert!(app.world().contains_resource::<AuthState>());
}

#[test]
fn a_saved_session_is_restored_at_start_up_without_a_click() {
    let client = client();
    sign_in_once(&client);
    let mut app = logic_app(&client);

    assert!(run_until(&mut app, |w| w.resource::<RoomsState>().loaded));
    assert!(matches!(
        app.world().resource::<AuthState>(),
        AuthState::SignedIn(info) if info.user_id == USER
    ));
}

#[test]
fn with_nothing_saved_the_sign_in_panel_is_left_without_an_error() {
    let client = client();
    let mut app = logic_app(&client);

    // The restore ran and found nothing: the auth state went through SigningIn and back.
    let mut seen_signing_in = false;
    assert!(run_until(&mut app, |w| {
        seen_signing_in |= matches!(w.resource::<AuthState>(), AuthState::SigningIn);
        seen_signing_in && matches!(w.resource::<AuthState>(), AuthState::SignedOut)
    }));
    assert!(app.world().resource::<SignInError>().0.is_none());
}

#[test]
fn a_restore_that_fails_for_another_reason_is_shown() {
    let client = client();
    sign_in_once(&client);
    client.fail_next(Operation::Restore, "keyring locked");
    let mut app = logic_app(&client);

    assert!(run_until(&mut app, |w| w
        .resource::<SignInError>()
        .0
        .is_some()));
    assert!(matches!(
        app.world().resource::<AuthState>(),
        AuthState::SignedOut
    ));
}

#[test]
fn the_full_build_adds_the_views_the_scene_and_save_diagnostics() {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    let buffer = elementium_app::diagnostics_buffer::DiagnosticsBuffer::new(10);
    build(
        &mut app,
        handle(&client()),
        Some(buffer),
        CallDiagnosticsLines::default(),
    );

    assert!(app.is_plugin_added::<ChatLogicPlugin>());
    assert!(app.is_plugin_added::<ChatViewPlugin>());
    assert!(
        app.world()
            .contains_resource::<elementium_app::ui::save_diagnostics::DiagnosticsDir>()
    );
}

#[test]
fn the_scene_has_one_camera_and_one_light() {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.world_mut()
        .run_system_once(ensure_scene_camera)
        .unwrap();
    app.world_mut()
        .run_system_once(assembly::spawn_light)
        .unwrap();
    // A second camera request from another panel plugin must not add a second camera.
    app.world_mut()
        .run_system_once(ensure_scene_camera)
        .unwrap();

    let world = app.world_mut();
    assert_eq!(world.query::<&Camera3d>().iter(world).count(), 1);
    assert_eq!(world.query::<&DirectionalLight>().iter(world).count(), 1);
}

#[test]
fn without_a_secret_store_the_real_client_is_not_built() {
    let result = real_port_from(None, Some(std::env::temp_dir()), None);
    assert_eq!(result.err(), Some(SetupError::NoSecretStore));
}

/// Every view spawns its panels at start-up, so a bad bundle (two of one component) panics on
/// the first update. This runs start-up with the real plugin set, minus the window and the GPU.
#[test]
fn start_up_spawns_every_panel_without_panicking() {
    let mut app = App::new();
    app.add_plugins(
        DefaultPlugins
            .set(WindowPlugin {
                primary_window: None,
                exit_condition: bevy::window::ExitCondition::DontExit,
                ..default()
            })
            .set(bevy::render::RenderPlugin {
                render_creation: bevy::render::settings::WgpuSettings {
                    backends: None,
                    ..default()
                }
                .into(),
                ..default()
            })
            .disable::<bevy::winit::WinitPlugin>(),
    );
    build(
        &mut app,
        handle(&client()),
        None,
        CallDiagnosticsLines::default(),
    );

    app.update();
    app.update();

    let world = app.world_mut();
    assert!(world.query::<&Node>().iter(world).count() > 0);
}
