//! The timeline panel keeps its size whatever its rows hold, laid out headless by Bevy's own
//! UI layout. No window, no GPU.
#![cfg(not(target_arch = "wasm32"))]
#![allow(clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use bevy::camera::{CameraPlugin, RenderTarget};
use bevy::input::InputPlugin;
use bevy::input_focus::InputFocus;
use bevy::mesh::skinning::SkinnedMeshInverseBindposes;
use bevy::picking::{InteractionPlugin, PickingPlugin};
use bevy::prelude::*;
use bevy::text::TextPlugin;
use bevy::ui::UiPlugin;
use elementium_app::call::CallStatus;
use elementium_app::call::controls::ControlsStatus;
use elementium_app::call::presence::CallPresence;
use elementium_app::client_bridge::ClientHandle;
use elementium_app::client_port::FakePort;
use elementium_app::runtime::RuntimePlugin;
use elementium_app::ui::ChatLogicPlugin;
use elementium_app::ui::fit::PlacedChat;
use elementium_app::ui::layout::TIMELINE;
use elementium_app::ui::media::MediaCache;
use elementium_app::ui::save_diagnostics::SaveDiagnosticsStatus;
use elementium_app::ui::timeline::TimelineViewPlugin;
use elementium_client::fake::FakeClient;

/// Wider than the panel, as a long link with no spaces lays out before it can wrap.
const TOO_WIDE: f32 = 2000.0;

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
    .init_resource::<CallStatus>()
    .init_resource::<ControlsStatus>()
    .init_resource::<CallPresence>()
    .init_resource::<MediaCache>()
    .init_resource::<PlacedChat>()
    .init_resource::<SaveDiagnosticsStatus>()
    .init_resource::<InputFocus>()
    .add_plugins((RuntimePlugin, ChatLogicPlugin, TimelineViewPlugin))
    .insert_resource(ClientHandle::new(Arc::new(
        FakePort::new(FakeClient::new()),
    )));
    app.update();
    app
}

/// The timeline's UI root: the parentless node drawn by the camera whose image is the
/// timeline panel's size.
fn timeline_root(world: &mut World) -> Entity {
    let size = TIMELINE.pixels;
    let cameras: Vec<Entity> = world
        .query::<(Entity, &RenderTarget)>()
        .iter(world)
        .filter_map(|(entity, target)| match target {
            RenderTarget::Image(image) => world
                .resource::<Assets<Image>>()
                .get(&image.handle)
                .filter(|image| image.size() == size)
                .map(|_| entity),
            _ => None,
        })
        .collect();
    let roots: Vec<Entity> = world
        .query_filtered::<(Entity, &UiTargetCamera), (With<Node>, Without<ChildOf>)>()
        .iter(world)
        .filter(|(_, camera)| cameras.contains(&camera.entity()))
        .map(|(entity, _)| entity)
        .collect();
    match roots.as_slice() {
        [root] => *root,
        other => panic!("want one timeline root, found {}", other.len()),
    }
}

/// The scrolling column the message rows go in.
fn rows(world: &mut World, root: Entity) -> Entity {
    let lists: Vec<Entity> = world
        .query_filtered::<Entity, With<ScrollPosition>>()
        .iter(world)
        .collect();
    lists
        .into_iter()
        .find(|list| {
            world
                .get::<ChildOf>(*list)
                .is_some_and(|parent| parent.parent() == root)
        })
        .expect("the timeline has a scrolling column of rows")
}

#[test]
fn a_row_wider_than_the_panel_does_not_widen_it() {
    let mut app = app();
    let world = app.world_mut();
    let root = timeline_root(world);
    let rows = rows(world, root);
    world.spawn((
        Node {
            width: px(TOO_WIDE),
            flex_shrink: 0.0,
            ..default()
        },
        ChildOf(rows),
    ));
    app.update();

    let panel = f32::from(u16::try_from(TIMELINE.pixels.x).expect("the panel is under 65536 px"));
    let world = app.world();
    let width = world
        .get::<ComputedNode>(root)
        .expect("the root is laid out")
        .size()
        .x;
    assert!(
        width <= panel,
        "the timeline is {width} px wide, wider than its {panel} px panel, so its right side is cut"
    );
}
