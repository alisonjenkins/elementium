//! The drawn timeline marks unread messages and mentions: the "New messages" line, the pill
//! that jumps back to it, and lit rows for mentions. Laid out headless by Bevy's own UI
//! layout. No window, no GPU.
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
use elementium_app::ui::timeline::{
    MentionTint, TimelineRow, TimelineView, TimelineViewPlugin, UnreadLine, UnreadPill,
    UnreadPillText,
};
use elementium_client::fake::FakeClient;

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
    // Arriving rows ask for a redraw; no window plugin registers it here.
    .add_message::<bevy::window::RequestRedraw>()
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

fn row(n: usize) -> TimelineRow {
    TimelineRow {
        id: format!("item-{n}"),
        sender: if n.is_multiple_of(2) { "Ada" } else { "Grace" }.to_owned(),
        time: "12:00".to_owned(),
        body: format!("message number {n}"),
        event_id: Some(format!("$e{n}")),
        ..TimelineRow::default()
    }
}

/// Headless, the panel's image has no height for the rows to fill, and text has no font to
/// size it: give the rows a fixed height that holds a handful of rows but not a hundred.
fn give_rows_a_height(app: &mut App) {
    let world = app.world_mut();
    let root = timeline_root(world);
    let lists: Vec<Entity> = world
        .query_filtered::<Entity, With<ScrollPosition>>()
        .iter(world)
        .collect();
    let rows = lists
        .into_iter()
        .find(|list| {
            std::iter::successors(Some(*list), |at| {
                world.get::<ChildOf>(*at).map(ChildOf::parent)
            })
            .any(|at| at == root)
        })
        .expect("the timeline has a scrolling column of rows");
    let mut node = world.get_mut::<Node>(rows).expect("a node");
    node.height = px(4000);
    node.flex_basis = Val::Auto;
    node.flex_grow = 0.0;
}

/// A room of `count` messages whose line sits above row `first_unread`.
fn show(app: &mut App, count: usize, first_unread: usize) {
    give_rows_a_height(app);
    let mut rows: Vec<TimelineRow> = (0..count).map(row).collect();
    if let Some(row) = rows.get_mut(first_unread) {
        row.first_unread = true;
    }
    let new_messages = count.saturating_sub(first_unread);
    *app.world_mut().resource_mut::<TimelineView>() = TimelineView {
        title: "Team".to_owned(),
        rows,
        new_messages,
        ..TimelineView::default()
    };
    for _ in 0..4 {
        app.update();
    }
}

fn pill(app: &mut App) -> (Display, String) {
    let world = app.world_mut();
    let display = world
        .query_filtered::<&Node, With<UnreadPill>>()
        .single(world)
        .expect("one pill")
        .display;
    let text = world
        .query_filtered::<&Text, With<UnreadPillText>>()
        .single(world)
        .expect("one pill text")
        .0
        .clone();
    (display, text)
}

fn lines(app: &mut App) -> usize {
    let world = app.world_mut();
    world
        .query_filtered::<(), With<UnreadLine>>()
        .iter(world)
        .count()
}

#[test]
fn the_line_is_drawn_once_above_the_first_unread_message() {
    let mut app = app();
    show(&mut app, 5, 3);
    assert_eq!(lines(&mut app), 1);
    // Every row is in view: the pill has nothing to jump to.
    assert_eq!(pill(&mut app).0, Display::None);
}

#[test]
fn no_line_when_everything_is_read() {
    let mut app = app();
    let _ = timeline_root(app.world_mut());
    let mut view = TimelineView {
        title: "Team".to_owned(),
        rows: (0..3).map(row).collect(),
        ..TimelineView::default()
    };
    view.new_messages = 0;
    *app.world_mut().resource_mut::<TimelineView>() = view;
    app.update();
    app.update();
    assert_eq!(lines(&mut app), 0);
    assert_eq!(pill(&mut app).0, Display::None);
}

#[test]
fn the_pill_shows_while_the_line_is_scrolled_out_of_view_above() {
    let mut app = app();
    // Far more rows than fit: the view opens at the newest, so the line is above it.
    show(&mut app, 120, 10);
    assert_eq!(lines(&mut app), 1);
    assert_eq!(
        pill(&mut app),
        (Display::Flex, "↑  110 new messages".to_owned())
    );
}

#[test]
fn a_message_that_mentions_the_user_is_lit() {
    let mut app = app();
    let mut rows: Vec<TimelineRow> = (0..3).map(row).collect();
    if let Some(row) = rows.get_mut(1) {
        row.mentions_me = true;
    }
    *app.world_mut().resource_mut::<TimelineView>() = TimelineView {
        title: "Team".to_owned(),
        rows,
        ..TimelineView::default()
    };
    app.update();
    app.update();
    let world = app.world_mut();
    let lit = world
        .query_filtered::<(), With<MentionTint>>()
        .iter(world)
        .count();
    assert_eq!(lit, 1);
}
