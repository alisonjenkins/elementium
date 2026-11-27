//! The call stage, headless over the platform fakes: each video tile gets a quad in the scene,
//! the local one mirrored, all inside the stage area, and the quads go with the tiles.
#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::unwrap_used
)]

use std::time::{Duration, Instant};

use bevy::asset::{AssetPlugin, RenderAssetUsages};
use bevy::ecs::message::MessageCursor;
use bevy::math::Affine2;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use elementium_app::call::CallJoinRequested;
use elementium_app::call::controls::CallControlRequest;
use elementium_app::call::owner::CallOwnerPlugin;
use elementium_app::call::owner::fake::FakeCallBuilder;
use elementium_app::call::stage::StagePlugin;
use elementium_app::call::tiles::{TilesPlugin, VideoTile};
use elementium_app::runtime::RuntimePlugin;
use elementium_app::ui::layout::STAGE;

fn app() -> App {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()))
        .init_asset::<Image>()
        .init_asset::<Mesh>()
        .init_asset::<StandardMaterial>()
        .add_plugins((
            RuntimePlugin,
            CallOwnerPlugin::new(FakeCallBuilder),
            TilesPlugin,
            StagePlugin,
        ));
    app.update();
    app
}

fn run_until(app: &mut App, done: impl Fn(&mut World) -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        app.update();
        if done(app.world_mut()) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    false
}

fn quads(world: &mut World) -> Vec<(bool, Handle<StandardMaterial>, Transform)> {
    world
        .query::<(&VideoTile, &MeshMaterial3d<StandardMaterial>, &Transform)>()
        .iter(world)
        .map(|(tile, material, transform)| {
            (tile.participant.is_none(), material.0.clone(), *transform)
        })
        .collect()
}

fn in_call() -> App {
    let mut app = app();
    app.world_mut().write_message(CallJoinRequested {
        room_id: "!call:example.test".to_owned(),
    });
    assert!(
        run_until(&mut app, |w| quads(w).len() == 2),
        "no local and remote quad"
    );
    app.update();
    app
}

#[test]
fn the_local_preview_and_the_remote_tile_each_get_a_quad_in_the_stage() {
    let mut app = in_call();
    let shown = quads(app.world_mut());
    assert_eq!(shown.iter().filter(|(local, ..)| *local).count(), 1);
    let (low, high) = (
        STAGE.transform.translation.truncate() - STAGE.world / 2.0,
        STAGE.transform.translation.truncate() + STAGE.world / 2.0,
    );
    for (_, _, transform) in &shown {
        let (min, max) = (
            transform.translation.truncate() - transform.scale.truncate() / 2.0,
            transform.translation.truncate() + transform.scale.truncate() / 2.0,
        );
        assert!(min.cmpge(low - 1e-4).all() && max.cmple(high + 1e-4).all());
        assert!(transform.scale.x > 0.0 && transform.scale.y > 0.0);
        assert!((transform.translation.z - STAGE.transform.translation.z).abs() < 1e-5);
    }
    assert_ne!(
        shown[0].2.translation, shown[1].2.translation,
        "tiles overlap"
    );
}

#[test]
fn the_quad_shows_the_tiles_image_and_only_the_local_one_is_mirrored() {
    let mut app = in_call();
    let world = app.world_mut();
    let tiles: Vec<(bool, Handle<Image>)> = world
        .query::<&VideoTile>()
        .iter(world)
        .map(|tile| (tile.participant.is_none(), tile.image.clone()))
        .collect();
    let shown = quads(app.world_mut());
    for (local, material, _) in shown {
        let material = app
            .world()
            .resource::<Assets<StandardMaterial>>()
            .get(&material)
            .unwrap();
        let image = &tiles.iter().find(|(l, _)| *l == local).unwrap().1;
        assert_eq!(material.base_color_texture.as_ref(), Some(image));
        assert!(material.unlit);
        assert_eq!(
            !material.uv_transform.abs_diff_eq(Affine2::IDENTITY, 1e-6),
            local
        );
        let left_edge_u = material
            .uv_transform
            .transform_point2(Vec2::new(0.0, 0.5))
            .x;
        let expected = if local { 1.0 } else { 0.0 };
        assert!((left_edge_u - expected).abs() < 1e-6, "u = {left_edge_u}");
    }
}

#[test]
fn leaving_the_call_removes_the_tiles_and_their_quads() {
    let mut app = in_call();
    app.world_mut().write_message(CallControlRequest::Leave);
    assert!(
        run_until(&mut app, |w| w.query::<&VideoTile>().iter(w).count() == 0
            && w.query::<&Mesh3d>().iter(w).count() == 0),
        "tiles or quads outlived the call"
    );
}

/// Whether `id` was modified since the cursor last read.
fn material_modified(
    app: &App,
    cursor: &mut MessageCursor<AssetEvent<StandardMaterial>>,
    id: AssetId<StandardMaterial>,
) -> bool {
    let messages = app
        .world()
        .resource::<Messages<AssetEvent<StandardMaterial>>>();
    cursor
        .read(messages)
        .fold(false, |seen, event| seen | event.is_modified(id))
}

#[test]
fn a_tile_whose_picture_changes_size_gets_its_material_refreshed_twice() {
    let mut app = in_call();
    let mut cursor = app
        .world()
        .resource::<Messages<AssetEvent<StandardMaterial>>>()
        .get_cursor();
    for _ in 0..4 {
        app.update();
    }
    let world = app.world_mut();
    let (image, material) = world
        .query::<(&VideoTile, &MeshMaterial3d<StandardMaterial>)>()
        .iter(world)
        .map(|(tile, material)| (tile.image.clone(), material.0.id()))
        .next()
        .unwrap();
    material_modified(&app, &mut cursor, material);
    app.update();
    assert!(
        !material_modified(&app, &mut cursor, material),
        "refreshed with no resize"
    );
    let resized = Image::new_fill(
        Extent3d {
            width: 64,
            height: 36,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        &[10, 20, 30, 255],
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::default(),
    );
    *app.world_mut()
        .resource_mut::<Assets<Image>>()
        .get_mut(&image)
        .unwrap() = resized;
    app.update();
    assert!(
        material_modified(&app, &mut cursor, material),
        "not refreshed on resize"
    );
    app.update();
    assert!(
        material_modified(&app, &mut cursor, material),
        "not refreshed the frame after"
    );
    app.update();
    assert!(
        !material_modified(&app, &mut cursor, material),
        "kept refreshing"
    );
}
