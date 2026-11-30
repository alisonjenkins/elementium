//! The sign-in panel's form, headless: it leaves when someone signs in and comes back when they
//! sign out. No window, no GPU.
#![cfg(not(target_arch = "wasm32"))]
#![allow(clippy::expect_used, clippy::panic)]

use bevy::camera::CameraPlugin;
use bevy::input::InputPlugin;
use bevy::input_focus::InputFocus;
use bevy::mesh::skinning::SkinnedMeshInverseBindposes;
use bevy::picking::{InteractionPlugin, PickingPlugin};
use bevy::prelude::*;
use bevy::text::TextPlugin;
use bevy::ui::UiPlugin;
use elementium_app::client_bridge::{AuthState, SignInError};
use elementium_app::client_port::AccountInfo;
use elementium_app::ui::sign_in::{SignInField, SignInFormError, SignInViewPlugin};
use elementium_client::CorrelationId;

fn app() -> App {
    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        AssetPlugin::default(),
        TransformPlugin,
        InputPlugin,
        CameraPlugin,
        TextPlugin,
        PickingPlugin,
        InteractionPlugin,
        UiPlugin,
    ))
    .init_asset::<Image>()
    .init_asset::<TextureAtlasLayout>()
    .init_asset::<Mesh>()
    .init_asset::<SkinnedMeshInverseBindposes>()
    .init_asset::<StandardMaterial>()
    .init_resource::<InputFocus>()
    .init_resource::<AuthState>()
    .init_resource::<SignInError>()
    .init_resource::<SignInFormError>()
    .add_plugins(SignInViewPlugin);
    app.update();
    app
}

fn fields(app: &mut App) -> Vec<SignInField> {
    let world = app.world_mut();
    let mut found: Vec<SignInField> = world.query::<&SignInField>().iter(world).copied().collect();
    found.sort_by_key(|field| format!("{field:?}"));
    found
}

fn set_auth(app: &mut App, auth: AuthState) {
    *app.world_mut().resource_mut::<AuthState>() = auth;
    app.update();
    app.update();
}

fn signed_in() -> AuthState {
    AuthState::SignedIn(AccountInfo {
        user_id: "@someone:example.org".into(),
        session_id: CorrelationId::new(),
    })
}

#[test]
fn the_form_is_there_at_start() {
    let mut app = app();
    assert_eq!(fields(&mut app).len(), 3, "{:?}", fields(&mut app));
}

/// Signing out used to leave the sign-in panel empty: the form was removed on sign-in and
/// nothing put it back, so there was no way to sign in again short of restarting.
#[test]
fn the_form_comes_back_after_signing_out() {
    let mut app = app();
    set_auth(&mut app, signed_in());
    assert!(
        fields(&mut app).is_empty(),
        "the form leaves once signed in"
    );

    set_auth(&mut app, AuthState::SigningOut);
    set_auth(&mut app, AuthState::SignedOut);
    assert_eq!(fields(&mut app).len(), 3, "{:?}", fields(&mut app));

    set_auth(&mut app, signed_in());
    set_auth(&mut app, AuthState::SignedOut);
    assert_eq!(
        fields(&mut app).len(),
        3,
        "only one form, however often: {:?}",
        fields(&mut app)
    );
}
