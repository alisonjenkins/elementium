//! A panel's camera draws only on frames where something in its UI changed.
//!
//! Each panel is 2D UI drawn by its own camera into an image (see [`super::panel`]). Bevy
//! draws every active camera on every frame, so in a call, where each video frame asks for a
//! frame, every panel was drawn again 30 to 60 times a second although nothing in it had
//! moved. A panel whose camera skips a frame keeps the picture it drew last, so a camera
//! only needs to run when the picture would differ:
//!
//! - a component of any node in the panel's UI changed or was added since the last frame,
//!   which covers text, colours, layout, scrolling, hover and press states;
//! - a node was added to or removed from the panel's UI, or gained or lost a component (the
//!   tree's shape is remembered between frames, because a removal leaves no change tick);
//! - an image an `ImageNode` in the panel shows was loaded or changed;
//! - the panel's own image was resized or replaced, which leaves it blank;
//! - the panel was just shown, or this is the first frame.
//!
//! A hidden panel's camera stays off whatever changed.

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

use bevy::app::{Inherited, Propagate};
use bevy::asset::AssetId;
use bevy::camera::NormalizedRenderTarget;
use bevy::ecs::change_detection::Tick;
use bevy::ecs::component::ComponentId;
use bevy::ecs::message::{MessageCursor, Messages};
use bevy::prelude::*;
use bevy::ui::{ComputedUiRenderTargetInfo, ComputedUiTargetCamera, UiTargetCamera};

use super::panel::{PanelCamera, PanelSurface};

/// What [`draw_changed_panels`] remembers between frames.
#[derive(Default)]
pub struct Seen {
    /// The tick of the last run; changes after it are new. `None` before the first run.
    last_run: Option<Tick>,
    images: MessageCursor<AssetEvent<Image>>,
    /// Each panel camera's tree shape at the last run: which entities, in which archetypes.
    shapes: HashMap<Entity, u64>,
}

/// Turns each visible panel's camera on for this frame if its picture would change, and off
/// otherwise. Runs exclusively because it reads every component of every UI node.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
pub fn draw_changed_panels(world: &mut World, mut seen: Local<Seen>) {
    let this_run = world.increment_change_tick();
    let last_run = seen.last_run.replace(this_run);
    let changed_images = changed_images(world, &mut seen.images);
    let bookkeeping = bookkeeping(world);

    let mut roots = world.query::<(Entity, &UiTargetCamera)>();
    let roots: Vec<(Entity, Entity)> = roots
        .iter(world)
        .map(|(root, target)| (root, target.entity()))
        .collect();
    let mut dirty: HashSet<Entity> = HashSet::new();
    let mut shapes: HashMap<Entity, u64> = HashMap::new();
    for (root, camera) in roots {
        let tree = walk(
            world,
            root,
            (last_run, this_run),
            &changed_images,
            &bookkeeping,
        );
        let shape = shapes.entry(camera).or_default();
        *shape = shape.wrapping_add(tree.shape);
        if tree.changed {
            dirty.insert(camera);
        }
    }
    for (camera, shape) in &shapes {
        if seen.shapes.get(camera) != Some(shape) {
            dirty.insert(*camera);
        }
    }
    seen.shapes = shapes;

    let mut quads = world.query::<(Entity, &PanelCamera, &PanelSurface, &InheritedVisibility)>();
    let wanted: Vec<(Entity, bool)> = quads
        .iter(world)
        .map(|(quad, camera, surface, shown)| {
            let redraw = last_run.is_none_or(|last_run| {
                dirty.contains(&camera.0)
                    || shows_changed_image(surface, &changed_images)
                    || quad_changed(world, quad, last_run, this_run)
            });
            (camera.0, shown.get() && redraw)
        })
        .collect();
    tracing::trace!(
        panels = wanted.len(),
        drawn = wanted.iter().filter(|(_, active)| *active).count(),
        "panels drawn this frame"
    );
    for (camera, active) in wanted {
        if let Some(mut camera) = world.get_mut::<Camera>(camera)
            && camera.is_active != active
        {
            camera.is_active = active;
        }
    }
}

/// Images loaded, added or changed since the last run.
fn changed_images(
    world: &World,
    cursor: &mut MessageCursor<AssetEvent<Image>>,
) -> HashSet<AssetId<Image>> {
    let Some(messages) = world.get_resource::<Messages<AssetEvent<Image>>>() else {
        return HashSet::new();
    };
    cursor
        .read(messages)
        .filter_map(|event| match *event {
            AssetEvent::Added { id }
            | AssetEvent::Modified { id }
            | AssetEvent::LoadedWithDependencies { id } => Some(id),
            AssetEvent::Removed { .. } | AssetEvent::Unused { .. } => None,
        })
        .collect()
}

/// What [`walk`] found in one UI tree.
struct Tree {
    /// A node changed since the last run or shows a changed image.
    changed: bool,
    /// A fingerprint of which entities the tree holds and which components each has.
    shape: u64,
}

/// Visits every node under `root`, `root` included.
fn walk(
    world: &World,
    root: Entity,
    (last_run, this_run): (Option<Tick>, Tick),
    changed_images: &HashSet<AssetId<Image>>,
    bookkeeping: &[ComponentId],
) -> Tree {
    let mut tree = Tree {
        changed: false,
        shape: 0,
    };
    let mut stack = vec![root];
    while let Some(entity) = stack.pop() {
        let Ok(node) = world.get_entity(entity) else {
            continue;
        };
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        (entity, node.archetype().id()).hash(&mut hasher);
        tree.shape = tree.shape.wrapping_add(hasher.finish());
        if !tree.changed {
            tree.changed = last_run
                .is_some_and(|last_run| entity_changed(&node, last_run, this_run, bookkeeping))
                || node
                    .get::<ImageNode>()
                    .is_some_and(|image| changed_images.contains(&image.image.id()));
        }
        if let Some(children) = node.get::<Children>() {
            stack.extend(children.iter());
        }
    }
    tree
}

/// Whether any component of `entity` was added or changed since `last_run`.
fn entity_changed(
    entity: &EntityRef<'_>,
    last_run: Tick,
    this_run: Tick,
    bookkeeping: &[ComponentId],
) -> bool {
    entity.archetype().components().iter().any(|&id| {
        !bookkeeping.contains(&id)
            && entity
                .get_change_ticks_by_id(id)
                .is_some_and(|ticks| ticks.is_changed(last_run, this_run))
    })
}

/// Components Bevy rewrites on every frame without anything changing: the carriers that
/// propagate a UI tree's camera down to its nodes. A real change of camera or target still
/// shows, in the computed components they feed.
fn bookkeeping(world: &World) -> Vec<ComponentId> {
    [
        world.component_id::<Propagate<ComputedUiTargetCamera>>(),
        world.component_id::<Inherited<ComputedUiTargetCamera>>(),
        world.component_id::<Propagate<ComputedUiRenderTargetInfo>>(),
        world.component_id::<Inherited<ComputedUiRenderTargetInfo>>(),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// Whether the panel's own image was resized or replaced.
fn shows_changed_image(surface: &PanelSurface, changed_images: &HashSet<AssetId<Image>>) -> bool {
    match &surface.target {
        NormalizedRenderTarget::Image(target) => changed_images.contains(&target.handle.id()),
        _ => false,
    }
}

/// Whether the quad was just shown or its surface changed.
fn quad_changed(world: &World, quad: Entity, last_run: Tick, this_run: Tick) -> bool {
    let Ok(quad) = world.get_entity(quad) else {
        return false;
    };
    [
        quad.get_change_ticks::<InheritedVisibility>(),
        quad.get_change_ticks::<PanelSurface>(),
    ]
    .into_iter()
    .flatten()
    .any(|ticks| ticks.is_changed(last_run, this_run))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]
    use super::*;
    use crate::ui::panel::{PanelSpec, target_image};

    const SPEC: PanelSpec = PanelSpec {
        pixels: UVec2::new(200, 100),
        world: Vec2::new(2.0, 1.0),
        transform: Transform::IDENTITY,
    };

    struct Scene {
        app: App,
        camera: Entity,
        quad: Entity,
        label: Entity,
        target: Handle<Image>,
    }

    fn scene() -> Scene {
        let mut app = App::new();
        app.init_resource::<Assets<Image>>()
            .add_message::<AssetEvent<Image>>()
            .add_systems(Last, draw_changed_panels);
        let target = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(target_image(SPEC.pixels));
        let camera = app.world_mut().spawn(Camera::default()).id();
        let quad = app
            .world_mut()
            .spawn((
                PanelCamera(camera),
                PanelSurface {
                    spec: SPEC,
                    target: NormalizedRenderTarget::Image(target.clone().into()),
                },
                InheritedVisibility::VISIBLE,
            ))
            .id();
        let label = app
            .world_mut()
            .spawn((Node::default(), Text::new("hi")))
            .id();
        app.world_mut()
            .spawn((Node::default(), UiTargetCamera(camera)))
            .add_child(label);
        Scene {
            app,
            camera,
            quad,
            label,
            target,
        }
    }

    impl Scene {
        fn drawing(&self) -> bool {
            self.app
                .world()
                .get::<Camera>(self.camera)
                .expect("camera")
                .is_active
        }

        fn image_changed(&mut self, id: AssetId<Image>) {
            self.app
                .world_mut()
                .write_message(AssetEvent::Modified { id });
        }
    }

    #[test]
    fn the_first_frame_draws_and_an_unchanged_panel_then_rests() {
        let mut scene = scene();
        scene.app.update();
        assert!(scene.drawing(), "the first frame draws every panel");
        scene.app.update();
        assert!(!scene.drawing(), "nothing changed, so the picture stands");
        scene.app.update();
        assert!(!scene.drawing());
    }

    #[test]
    fn a_changed_node_draws_its_panel_once() {
        let mut scene = scene();
        scene.app.update();
        scene.app.update();
        scene
            .app
            .world_mut()
            .get_mut::<Text>(scene.label)
            .expect("label")
            .0 = "hello".to_owned();
        scene.app.update();
        assert!(scene.drawing(), "new text needs a new picture");
        scene.app.update();
        assert!(!scene.drawing(), "and only once");
    }

    #[test]
    fn a_new_or_removed_node_draws_its_panel() {
        let mut scene = scene();
        scene.app.update();
        scene.app.update();
        scene.app.world_mut().entity_mut(scene.label).despawn();
        scene.app.update();
        assert!(scene.drawing(), "the parent's children changed");
    }

    #[test]
    fn a_removed_component_draws_its_panel() {
        let mut scene = scene();
        scene.app.update();
        scene.app.update();
        scene
            .app
            .world_mut()
            .entity_mut(scene.label)
            .remove::<Text>();
        scene.app.update();
        assert!(
            scene.drawing(),
            "a removal leaves no change tick, but the shape differs"
        );
        scene.app.update();
        assert!(!scene.drawing());
    }

    #[test]
    fn a_hidden_panel_never_draws() {
        let mut scene = scene();
        *scene
            .app
            .world_mut()
            .get_mut::<InheritedVisibility>(scene.quad)
            .expect("quad") = InheritedVisibility::HIDDEN;
        scene.app.update();
        assert!(!scene.drawing());
        scene
            .app
            .world_mut()
            .get_mut::<Text>(scene.label)
            .expect("label")
            .0 = "hello".to_owned();
        scene.app.update();
        assert!(!scene.drawing(), "changes to a hidden panel draw nothing");
    }

    #[test]
    fn showing_a_panel_draws_it() {
        let mut scene = scene();
        scene.app.update();
        *scene
            .app
            .world_mut()
            .get_mut::<InheritedVisibility>(scene.quad)
            .expect("quad") = InheritedVisibility::HIDDEN;
        scene.app.update();
        *scene
            .app
            .world_mut()
            .get_mut::<InheritedVisibility>(scene.quad)
            .expect("quad") = InheritedVisibility::VISIBLE;
        scene.app.update();
        assert!(scene.drawing());
    }

    #[test]
    fn a_resized_panel_image_draws_it() {
        let mut scene = scene();
        scene.app.update();
        scene.app.update();
        let id = scene.target.id();
        scene.image_changed(id);
        scene.app.update();
        assert!(scene.drawing(), "a resized target starts out blank");
    }

    #[test]
    fn only_images_the_panel_shows_draw_it() {
        let mut scene = scene();
        let picture = scene
            .app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(target_image(UVec2::ONE));
        let elsewhere = scene
            .app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(target_image(UVec2::ONE));
        let shown = scene
            .app
            .world_mut()
            .spawn((Node::default(), ImageNode::new(picture.clone())))
            .id();
        scene
            .app
            .world_mut()
            .entity_mut(scene.label)
            .add_child(shown);
        scene.app.update();
        scene.app.update();
        scene.image_changed(elsewhere.id());
        scene.app.update();
        assert!(
            !scene.drawing(),
            "a video frame on the stage is not this panel's"
        );
        scene.image_changed(picture.id());
        scene.app.update();
        assert!(scene.drawing(), "an avatar that finished loading is");
    }
}
