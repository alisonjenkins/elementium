//! The call and share plugins `main` adds live in one function, so a plugin that is defined
//! but never added shows up here.
#![cfg(not(target_arch = "wasm32"))]

use bevy::asset::AssetPlugin;
use bevy::image::Image;
use bevy::prelude::*;
use elementium_app::assembly::add_call_plugins;
use elementium_app::call::CallStatus;
use elementium_app::call::stage::StagePlugin;
use elementium_app::call::tiles::{TileRoster, TilesPlugin};
use elementium_app::share::indicator::ShareIndicatorState;

#[test]
fn the_call_plugins_register_their_resources_and_tile_systems() {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()))
        .init_asset::<Image>()
        .init_asset::<Mesh>()
        .init_asset::<StandardMaterial>();
    add_call_plugins(&mut app);
    app.update();
    assert!(app.is_plugin_added::<TilesPlugin>());
    assert!(app.is_plugin_added::<StagePlugin>());
    let world = app.world();
    assert!(world.contains_resource::<CallStatus>());
    assert!(world.contains_resource::<TileRoster>());
    assert!(world.contains_resource::<ShareIndicatorState>());
}
