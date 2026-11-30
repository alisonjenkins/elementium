//! The mouse on the panels.
//!
//! Each panel's UI is drawn into an image, so Bevy's UI picking only
//! sees a pointer whose location targets that image. [`PanelPointerPlugin`] runs one virtual
//! pointer: it casts the cursor against the visible panel quads, puts the pointer on the nearest
//! one in that panel's pixels, and forwards the mouse buttons and wheel to it. Buttons, text
//! fields and their `Activate` and focus handling then work as in any 2D UI.

use bevy::asset::uuid::Uuid;
use bevy::camera::NormalizedRenderTarget;
use bevy::input::ButtonState;
use bevy::input::mouse::MouseWheel;
use bevy::picking::{PickingSettings, PickingSystems};
use bevy::picking::pointer::{Location, PointerAction, PointerButton, PointerId, PointerInput};
use bevy::prelude::*;
use bevy::window::{PrimaryWindow, WindowEvent};

use super::panel::{PanelSurface, panel_hit};
use crate::ui::share_window::SceneCamera;

/// The one pointer that stands for the mouse while it is over a panel.
pub const PANEL_POINTER: PointerId =
    PointerId::Custom(Uuid::from_u128(0x656c_656d_656e_7469_756d_706e_6c70_7472));

/// Where the pointer rests after the cursor leaves a panel: outside every image, so nothing
/// stays hovered.
const OFF_PANEL: Vec2 = Vec2::splat(-1.0e6);

/// The ray from the 3D camera through the cursor, when the cursor is in the window.
#[derive(Resource, Debug, Default, Clone, Copy)]
pub struct CursorRay(pub Option<Ray3d>);

/// Drives the panels' UI from the primary window's mouse.
#[derive(Debug, Default, Clone, Copy)]
pub struct PanelPointerPlugin;

impl Plugin for PanelPointerPlugin {
    fn build(&self, app: &mut App) {
        // The window itself is not a pick target: the panel pointer stands for the mouse. A
        // press picked on the window would clear the focused field ("click outside to blur")
        // under every press on a panel, and the field losing focus drops its selection, so a
        // word double-clicked in the composer was gone again by the time Ctrl+C came.
        let settings = app.world().get_resource::<PickingSettings>().copied();
        app.insert_resource(PickingSettings {
            is_window_picking_enabled: false,
            ..settings.unwrap_or_default()
        });
        app.init_resource::<CursorRay>()
            .add_systems(Startup, |mut commands: Commands| {
                commands.spawn(PANEL_POINTER);
            })
            .add_systems(
                First,
                (update_cursor_ray, drive_panel_pointer)
                    .chain()
                    .in_set(PickingSystems::Input),
            );
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn update_cursor_ray(
    window: Query<&Window, With<PrimaryWindow>>,
    camera: Query<(&Camera, &GlobalTransform), SceneCamera>,
    mut ray: ResMut<CursorRay>,
) {
    ray.0 = (|| {
        let window = window.single().ok()?;
        let (camera, transform) = camera.single().ok()?;
        let cursor = window.cursor_position()?;
        camera.viewport_to_world(transform, cursor).ok()
    })();
}

/// Where the pointer is now.
#[derive(Debug, Clone)]
struct Resting {
    target: NormalizedRenderTarget,
    position: Vec2,
    /// The panel it is over, or `None` when it has left them all.
    panel: Option<Entity>,
}

type PanelRow<'a> = (Entity, &'a PanelSurface, &'a InheritedVisibility);

/// The visible panel nearest along `ray`, with the pixel it hit.
fn nearest_panel<'a>(
    panels: impl IntoIterator<Item = PanelRow<'a>>,
    ray: Ray3d,
) -> Option<(Entity, Vec2, &'a NormalizedRenderTarget)> {
    panels
        .into_iter()
        .filter(|(_, _, visibility)| visibility.get())
        .filter_map(|(entity, surface, _)| {
            let (pixel, distance) = panel_hit(&surface.spec, ray)?;
            Some((entity, pixel, &surface.target, distance))
        })
        .min_by(|a, b| a.3.total_cmp(&b.3))
        .map(|(entity, pixel, target, _)| (entity, pixel, target))
}

const fn pointer_button(button: MouseButton) -> Option<PointerButton> {
    match button {
        MouseButton::Left => Some(PointerButton::Primary),
        MouseButton::Right => Some(PointerButton::Secondary),
        MouseButton::Middle => Some(PointerButton::Middle),
        MouseButton::Back | MouseButton::Forward | MouseButton::Other(_) => None,
    }
}

fn send(inputs: &mut MessageWriter<PointerInput>, at: &Resting, action: PointerAction) {
    inputs.write(PointerInput::new(
        PANEL_POINTER,
        Location {
            target: at.target.clone(),
            position: at.position,
        },
        action,
    ));
}

#[allow(
    clippy::needless_pass_by_value,
    clippy::arithmetic_side_effects,
    reason = "Bevy systems take their parameters by value; f32 geometry has no overflow to guard"
)]
fn drive_panel_pointer(
    mut resting: Local<Option<Resting>>,
    ray: Res<CursorRay>,
    panels: Query<PanelRow>,
    mut window_events: MessageReader<WindowEvent>,
    mut inputs: MessageWriter<PointerInput>,
) {
    let hit = ray.0.and_then(|ray| nearest_panel(panels.iter(), ray));
    if let Some((entity, pixel, target)) = hit {
        let same_panel = resting
            .as_ref()
            .filter(|at| at.panel == Some(entity) && &at.target == target);
        let delta = same_panel.map(|at| pixel - at.position);
        if delta != Some(Vec2::ZERO) {
            let next = Resting {
                target: target.clone(),
                position: pixel,
                panel: Some(entity),
            };
            send(
                &mut inputs,
                &next,
                PointerAction::Move {
                    delta: delta.unwrap_or(Vec2::ZERO),
                },
            );
            *resting = Some(next);
        }
    } else if let Some(at) = resting.as_mut().filter(|at| at.panel.is_some()) {
        at.panel = None;
        at.position = OFF_PANEL;
        send(&mut inputs, at, PointerAction::Move { delta: Vec2::ZERO });
    }

    for event in window_events.read() {
        let Some(at) = resting.as_ref() else {
            continue;
        };
        match event {
            WindowEvent::MouseButtonInput(input) => {
                let Some(button) = pointer_button(input.button) else {
                    continue;
                };
                match input.state {
                    ButtonState::Pressed if at.panel.is_some() => {
                        send(&mut inputs, at, PointerAction::Press(button));
                    }
                    // A release always goes through, so a press that ended off the panel does
                    // not leave the pointer held.
                    ButtonState::Released => {
                        send(&mut inputs, at, PointerAction::Release(button));
                    }
                    ButtonState::Pressed => {}
                }
            }
            WindowEvent::MouseWheel(MouseWheel {
                unit, x, y, phase, ..
            }) if at.panel.is_some() => {
                send(
                    &mut inputs,
                    at,
                    PointerAction::Scroll {
                        unit: *unit,
                        x: *x,
                        y: *y,
                        phase: *phase,
                    },
                );
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::indexing_slicing)]

    use bevy::input::mouse::MouseButtonInput;

    use super::*;
    use crate::ui::panel::PanelSpec;

    fn spec(z: f32) -> PanelSpec {
        PanelSpec {
            pixels: UVec2::new(200, 100),
            world: Vec2::new(2.0, 1.0),
            transform: Transform::from_xyz(0.0, 0.0, z),
        }
    }

    fn target(n: u128) -> NormalizedRenderTarget {
        NormalizedRenderTarget::Image(Handle::<Image>::Uuid(Uuid::from_u128(n), default()).into())
    }

    #[test]
    fn the_window_is_not_a_pick_target() {
        let mut app = App::new();
        app.add_plugins(PanelPointerPlugin);
        let settings = app.world().resource::<PickingSettings>();
        assert!(!settings.is_window_picking_enabled);
        assert!(settings.is_enabled, "picking itself stays on");
    }

    fn app() -> App {
        let mut app = App::new();
        app.add_message::<WindowEvent>()
            .add_message::<PointerInput>()
            .init_resource::<CursorRay>()
            .add_systems(Update, drive_panel_pointer);
        app
    }

    fn quad(app: &mut App, z: f32, image: u128, visible: bool) -> Entity {
        app.world_mut()
            .spawn((
                PanelSurface {
                    spec: spec(z),
                    target: target(image),
                },
                if visible {
                    InheritedVisibility::VISIBLE
                } else {
                    InheritedVisibility::HIDDEN
                },
            ))
            .id()
    }

    fn cursor_at(app: &mut App, x: f32, y: f32) {
        app.world_mut().resource_mut::<CursorRay>().0 =
            Some(Ray3d::new(Vec3::new(x, y, 5.0), Dir3::NEG_Z));
    }

    fn mouse(app: &mut App, state: ButtonState) {
        app.world_mut()
            .write_message(WindowEvent::MouseButtonInput(MouseButtonInput {
                button: MouseButton::Left,
                state,
                window: Entity::PLACEHOLDER,
            }));
    }

    fn step(app: &mut App) -> Vec<PointerInput> {
        app.update();
        app.world_mut()
            .resource_mut::<Messages<PointerInput>>()
            .drain()
            .collect()
    }

    #[test]
    fn a_click_lands_on_the_panels_image_in_its_pixels() {
        let mut app = app();
        quad(&mut app, 0.0, 1, true);
        cursor_at(&mut app, 0.5, 0.25);
        mouse(&mut app, ButtonState::Pressed);
        let inputs = step(&mut app);

        let at = Location {
            target: target(1),
            position: Vec2::new(150.0, 25.0),
        };
        assert_eq!(inputs.len(), 2, "{inputs:?}");
        assert_eq!(inputs[0].pointer_id, PANEL_POINTER);
        assert!(matches!(inputs[0].action, PointerAction::Move { .. }));
        assert_eq!(inputs[0].location, at);
        assert!(matches!(
            inputs[1].action,
            PointerAction::Press(PointerButton::Primary)
        ));
        assert_eq!(inputs[1].location, at);

        mouse(&mut app, ButtonState::Released);
        let inputs = step(&mut app);
        assert_eq!(inputs.len(), 1);
        assert!(matches!(
            inputs[0].action,
            PointerAction::Release(PointerButton::Primary)
        ));
    }

    #[test]
    fn the_nearest_visible_panel_takes_the_hit() {
        let mut app = app();
        quad(&mut app, -1.0, 1, true);
        quad(&mut app, 1.0, 2, true);
        quad(&mut app, 2.0, 3, false);
        cursor_at(&mut app, 0.0, 0.0);
        let inputs = step(&mut app);
        assert_eq!(inputs.len(), 1);
        assert_eq!(inputs[0].location.target, target(2));
    }

    #[test]
    fn leaving_the_panels_unhovers_and_swallows_presses_but_not_releases() {
        let mut app = app();
        quad(&mut app, 0.0, 1, true);
        cursor_at(&mut app, 0.0, 0.0);
        step(&mut app);

        cursor_at(&mut app, 9.0, 0.0);
        mouse(&mut app, ButtonState::Pressed);
        let inputs = step(&mut app);
        assert_eq!(inputs.len(), 1, "{inputs:?}");
        assert_eq!(inputs[0].location.position, OFF_PANEL);

        mouse(&mut app, ButtonState::Released);
        let inputs = step(&mut app);
        assert_eq!(inputs.len(), 1);
        assert!(matches!(inputs[0].action, PointerAction::Release(_)));
        assert_eq!(inputs[0].location.position, OFF_PANEL);
    }

    #[test]
    fn a_still_cursor_sends_no_moves() {
        let mut app = app();
        quad(&mut app, 0.0, 1, true);
        cursor_at(&mut app, 0.0, 0.0);
        assert_eq!(step(&mut app).len(), 1);
        assert!(step(&mut app).is_empty());
    }
}
