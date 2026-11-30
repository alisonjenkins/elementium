//! Selecting message text with the mouse and copying it, laid out headless by Bevy's own UI
//! and text layout. No window, no GPU: pointer and key input are written as the messages
//! picking and input would send.
#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use bevy::camera::{CameraPlugin, NormalizedRenderTarget, RenderTarget};
use bevy::ecs::message::Messages;
use bevy::mesh::skinning::SkinnedMeshInverseBindposes;
use bevy::picking::backend::HitData;
use bevy::picking::events::{Pointer, PointerDrag, PointerPress};
use bevy::picking::pointer::{Location, PointerButton, PointerId};
use bevy::picking::{InteractionPlugin, PickingPlugin};
use bevy::prelude::*;
use bevy::text::{TextLayoutInfo, TextPlugin};
use bevy::ui::{UiGlobalTransform, UiPlugin};
use elementium_app::ui::panel::target_image;
use elementium_app::ui::text_select::{
    CopyTextRequested, SelectableText, TextSelectPlugin, TextSelection,
};

const MESSAGES: [&str; 3] = ["hello world", "second message", "third one"];

struct Scene {
    app: App,
    camera: Entity,
    target: NormalizedRenderTarget,
    texts: Vec<Entity>,
    other: Entity,
}

fn scene() -> Scene {
    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        AssetPlugin::default(),
        TransformPlugin,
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
    // Not InputPlugin: it clears `just_pressed` before Update reads it.
    .init_resource::<ButtonInput<KeyCode>>()
    .init_resource::<ButtonInput<MouseButton>>()
    .init_resource::<bevy::input::touch::Touches>()
    .add_plugins(TextSelectPlugin);
    let image = app
        .world_mut()
        .resource_mut::<Assets<Image>>()
        .add(target_image(UVec2::new(400, 300)));
    let camera = app
        .world_mut()
        .spawn((Camera2d, RenderTarget::Image(image.clone().into())))
        .id();
    let mut texts = Vec::new();
    let mut other = Entity::PLACEHOLDER;
    app.world_mut()
        .spawn((
            Node {
                width: px(400),
                height: px(300),
                flex_direction: FlexDirection::Column,
                row_gap: px(10),
                ..default()
            },
            UiTargetCamera(camera),
        ))
        .with_children(|root| {
            for body in MESSAGES {
                texts.push(root.spawn((Text::new(body), SelectableText)).id());
            }
            other = root.spawn((Text::new("not selectable"),)).id();
        });
    for _ in 0..3 {
        app.update();
    }
    Scene {
        app,
        camera,
        target: NormalizedRenderTarget::Image(image.into()),
        texts,
        other,
    }
}

impl Scene {
    /// A point `offset` in from the text's top left, in target pixels.
    fn at(&self, text: Entity, offset: Vec2) -> Vec2 {
        let world = self.app.world();
        let node = world.get::<ComputedNode>(text).expect("laid out");
        let transform = world.get::<UiGlobalTransform>(text).expect("placed");
        transform.translation - node.size() / 2.0 + offset
    }

    /// The far end of the text's laid-out glyphs, a little inside, on its first line.
    fn end_of(&self, text: Entity) -> Vec2 {
        let size = self
            .app
            .world()
            .get::<TextLayoutInfo>(text)
            .expect("layout")
            .size;
        self.at(text, Vec2::new(size.x - 2.0, 4.0))
    }

    fn pointer(&self, position: Vec2) -> Pointer {
        Pointer::new(
            PointerId::Mouse,
            Location {
                target: self.target.clone(),
                position,
            },
        )
    }

    fn press(&mut self, entity: Entity, position: Vec2, count: u8) {
        let message = PointerPress {
            entity,
            pointer: self.pointer(position),
            button: PointerButton::Primary,
            hit: HitData::new(self.camera, 0.0, None, None),
            count,
        };
        self.app.world_mut().write_message(message);
        self.app.update();
    }

    fn drag(&mut self, from: Entity, position: Vec2) {
        let message = PointerDrag {
            entity: from,
            pointer: self.pointer(position),
            button: PointerButton::Primary,
            distance: Vec2::ZERO,
            delta: Vec2::ZERO,
        };
        self.app.world_mut().write_message(message);
        self.app.update();
    }

    /// Ctrl+C, and what it put on the clipboard.
    fn copy(&mut self) -> Option<String> {
        {
            let mut keys = self.app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.press(KeyCode::ControlLeft);
            keys.press(KeyCode::KeyC);
        }
        self.app.update();
        let mut keys = self.app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
        keys.release_all();
        keys.clear();
        let messages = self.app.world().resource::<Messages<CopyTextRequested>>();
        let mut cursor = messages.get_cursor();
        cursor.read(messages).last().map(|copy| copy.0.clone())
    }

    fn rects(&self, text: Entity) -> usize {
        self.app
            .world()
            .get::<TextLayoutInfo>(text)
            .expect("layout")
            .selection_rects
            .len()
    }

    fn selection(&self) -> TextSelection {
        *self.app.world().resource::<TextSelection>()
    }
}

#[test]
fn the_texts_lay_out_with_glyphs() {
    let scene = scene();
    for text in &scene.texts {
        let info = scene
            .app
            .world()
            .get::<TextLayoutInfo>(*text)
            .expect("layout");
        assert!(info.size.x > 20.0, "laid out: {:?}", info.size);
    }
}

#[test]
fn dragging_across_messages_copies_from_the_press_to_the_pointer() {
    let mut scene = scene();
    let [first, second, third] = scene.texts[..] else {
        panic!("three texts");
    };
    let start = scene.at(first, Vec2::new(1.0, 4.0));
    scene.press(first, start, 1);
    let end = scene.end_of(third);
    scene.drag(first, end);
    let copied = scene.copy().expect("copied");
    let lines: Vec<&str> = copied.lines().collect();
    assert_eq!(lines.len(), 3, "{copied:?}");
    assert_eq!(lines[0], "hello world");
    assert_eq!(lines[1], "second message");
    assert!(
        "third one".starts_with(lines[2]) && lines[2].len() >= 7,
        "{copied:?}"
    );
    assert!(scene.rects(first) > 0 && scene.rects(second) > 0 && scene.rects(third) > 0);
}

#[test]
fn dragging_upwards_copies_in_reading_order() {
    let mut scene = scene();
    let [first, second, _] = scene.texts[..] else {
        panic!("three texts");
    };
    scene.press(
        second,
        scene.at(second, Vec2::new(size_past(&scene, second), 4.0)),
        1,
    );
    scene.drag(second, scene.at(first, Vec2::new(1.0, 4.0)));
    assert_eq!(scene.copy().as_deref(), Some("hello world\nsecond message"));
}

/// Past the right end of a text's glyphs, which is its end.
fn size_past(scene: &Scene, text: Entity) -> f32 {
    scene
        .app
        .world()
        .get::<TextLayoutInfo>(text)
        .expect("layout")
        .size
        .x
        + 5.0
}

#[test]
fn a_double_press_takes_the_word_and_a_triple_press_the_message() {
    let mut scene = scene();
    let first = scene.texts[0];
    let world = scene.end_of(first);
    scene.press(first, world, 2);
    assert_eq!(scene.copy().as_deref(), Some("world"));
    scene.press(first, world, 3);
    assert_eq!(scene.copy().as_deref(), Some("hello world"));
}

#[test]
fn a_plain_press_selects_nothing_and_copy_does_nothing() {
    let mut scene = scene();
    let first = scene.texts[0];
    scene.press(first, scene.at(first, Vec2::new(3.0, 4.0)), 1);
    assert!(scene.selection().is_empty());
    assert_eq!(scene.copy(), None);
    assert_eq!(scene.rects(first), 0);
}

#[test]
fn a_press_elsewhere_clears_the_selection_and_its_highlight() {
    let mut scene = scene();
    let first = scene.texts[0];
    scene.press(first, scene.end_of(first), 3);
    assert!(scene.rects(first) > 0);
    let other = scene.other;
    scene.press(other, scene.at(other, Vec2::new(2.0, 2.0)), 1);
    assert!(scene.selection().is_empty());
    assert_eq!(scene.rects(first), 0);
    assert_eq!(scene.copy(), None);
}

#[test]
fn a_press_on_a_link_span_selects_in_its_message() {
    let mut scene = scene();
    let first = scene.texts[0];
    let span = scene
        .app
        .world_mut()
        .spawn((TextSpan::new(" https://example.org"), ChildOf(first)))
        .id();
    for _ in 0..2 {
        scene.app.update();
    }
    scene.press(span, scene.end_of(first), 3);
    assert_eq!(
        scene.copy().as_deref(),
        Some("hello world https://example.org")
    );
}

#[test]
fn a_removed_message_drops_the_selection() {
    let mut scene = scene();
    let first = scene.texts[0];
    scene.press(first, scene.end_of(first), 3);
    scene.app.world_mut().despawn(first);
    scene.app.update();
    assert!(scene.selection().is_empty());
}

#[test]
fn the_highlight_survives_a_relayout() {
    let mut scene = scene();
    let first = scene.texts[0];
    scene.press(first, scene.end_of(first), 3);
    let before = scene.rects(first);
    assert!(before > 0);
    // Narrow the panel so the text wraps afresh: layout replaces its info, rects and all.
    let root = scene
        .app
        .world()
        .get::<ChildOf>(first)
        .expect("in the root")
        .parent();
    scene
        .app
        .world_mut()
        .get_mut::<Node>(root)
        .expect("root")
        .width = px(40);
    for _ in 0..2 {
        scene.app.update();
    }
    assert!(
        scene.rects(first) > before,
        "wrapped onto more lines, so more rects"
    );
}
