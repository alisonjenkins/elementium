//! The watch party's "Pop out" and "Full screen" pills, and the windows popped-out screens
//! show in.
//!
//! "Pop out" moves the watched screen into an OS window of its own ([`PoppedShares`]); the main
//! window goes back to the call. Each such window has its own camera, on a render layer of its
//! own, looking at one quad drawn with the screen's tile material. The material, and so the
//! texture the decoder's pictures land in, is shared with the tile: the picture is uploaded
//! once and drawn in both places, with no copy. Double-click or F11 in the window toggles its
//! full screen, Escape leaves it, and the pointer hides over it while the mouse rests. Closing
//! the window puts the screen back; the window closes itself when the share ends.
//!
//! "Full screen" makes the main window full screen for the watch party ([`WatchFullscreen`]);
//! F11 does the same and Escape leaves it. Leaving the watch party leaves full screen.
//!
//! The browser build has one canvas and no second window, so it offers only full screen.

use bevy::input::ButtonState;
use bevy::input::keyboard::KeyboardInput;
use bevy::picking::Pickable;
use bevy::picking::events::PointerClick;
use bevy::prelude::*;
use bevy::window::{MonitorSelection, PrimaryWindow, WindowMode};

use crate::call::pop_out::{
    PoppedShares, WatchFullscreen, fullscreen_label, main_fullscreen, pop_out,
};
use crate::call::stage::{ShownFocus, StageFocus, zoomable};
use crate::ui::chat_fold::PILL_HEIGHT;
use crate::ui::style::{LINE_2, TEXT, text_font};

/// The key that toggles full screen, in the main window while watching and in a pop-out.
pub const FULLSCREEN_KEY: KeyCode = KeyCode::F11;

/// A pill like the chat fold's, with `label` on it.
fn pill(label: &'static str) -> impl Bundle {
    (
        Node {
            height: px(PILL_HEIGHT),
            padding: UiRect::horizontal(px(12)),
            align_items: AlignItems::Center,
            border: px(1).all(),
            border_radius: BorderRadius::all(px(PILL_HEIGHT / 2.0)),
            ..default()
        },
        BackgroundColor(Color::srgba(0.03, 0.04, 0.08, 0.72)),
        BorderColor::all(LINE_2),
        children![(
            Text::new(label),
            text_font(12.5, FontWeight::MEDIUM),
            TextColor(TEXT),
            Pickable::IGNORE,
        )],
    )
}

/// Adds the pills to the front of the watch party's pill `row`, which shows them only while a
/// screen is watched and the controls are out.
pub fn spawn_window_pills(commands: &mut Commands, row: Entity) {
    let fullscreen = commands
        .spawn((
            pill(fullscreen_label(WatchFullscreen(false))),
            FullscreenPill,
        ))
        .observe(toggle_fullscreen)
        .id();
    let mut pills = vec![fullscreen];
    if cfg!(not(target_arch = "wasm32")) {
        let popper = commands
            .spawn(pill("Pop out"))
            .observe(pop_out_watched)
            .id();
        pills.insert(0, popper);
    }
    commands.entity(row).insert_children(0, &pills);
}

/// The camera of a pop-out window, which the main scene's camera lookups leave out.
#[derive(Component, Debug)]
pub struct ShareWindowCamera;

/// The main scene's camera: a 3D camera that is not a pop-out's.
pub type SceneCamera = (With<Camera3d>, Without<ShareWindowCamera>);

/// Marks the full screen pill, whose words follow the wish.
#[derive(Component)]
struct FullscreenPill;

fn toggle_fullscreen(mut click: On<PointerClick>, mut wish: ResMut<WatchFullscreen>) {
    click.propagate(false);
    wish.0 = !wish.0;
    tracing::debug!(fullscreen = wish.0, "watch party full screen");
}

// Bevy observers take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn pop_out_watched(
    mut click: On<PointerClick>,
    view: Res<ShownFocus>,
    mut popped: ResMut<PoppedShares>,
    mut focus: ResMut<StageFocus>,
    mut wish: ResMut<WatchFullscreen>,
) {
    click.propagate(false);
    let Some(track_id) = zoomable(&view) else {
        return;
    };
    pop_out(&mut popped, &mut focus, &track_id);
    // The stream now has a window of its own; the main window goes back to the call.
    wish.0 = false;
}

/// Gives the full screen pill the words for the wish, under the label `Text` it was built with.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn label_fullscreen_pill(
    wish: Res<WatchFullscreen>,
    pills: Query<&Children, With<FullscreenPill>>,
    mut texts: Query<&mut Text>,
) {
    if !wish.is_changed() {
        return;
    }
    let label = fullscreen_label(*wish);
    for children in &pills {
        for child in children {
            if let Ok(mut text) = texts.get_mut(*child)
                && text.0 != label
            {
                label.clone_into(&mut text.0);
            }
        }
    }
}

/// F11 in the main window toggles full screen while watching; Escape leaves it, and is then
/// spent, so it does not also let go of the watched screen.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn fullscreen_keys(
    mut presses: MessageReader<KeyboardInput>,
    primary: Query<Entity, With<PrimaryWindow>>,
    view: Res<ShownFocus>,
    mut wish: ResMut<WatchFullscreen>,
    mut keys: ResMut<ButtonInput<KeyCode>>,
) {
    let Ok(primary) = primary.single() else {
        presses.clear();
        return;
    };
    for press in presses.read() {
        if press.window != primary || press.state != ButtonState::Pressed || press.repeat {
            continue;
        }
        match press.key_code {
            FULLSCREEN_KEY if view.watch => wish.0 = !wish.0,
            KeyCode::Escape if main_fullscreen(view.watch, *wish) => {
                wish.0 = false;
                keys.clear_just_pressed(KeyCode::Escape);
            }
            _ => {}
        }
    }
}

/// Puts the main window in and out of full screen as [`main_fullscreen`] says. It only undoes
/// a full screen it made, so it never fights one the user chose some other way.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn apply_main_fullscreen(
    view: Res<ShownFocus>,
    mut wish: ResMut<WatchFullscreen>,
    mut windows: Query<&mut Window, With<PrimaryWindow>>,
    mut made: Local<bool>,
) {
    if !view.is_changed() && !wish.is_changed() {
        return;
    }
    // A later watch party starts windowed again.
    if !view.watch && wish.0 {
        wish.0 = false;
    }
    let wanted = main_fullscreen(view.watch, *wish);
    if wanted == *made {
        return;
    }
    for mut window in &mut windows {
        window.mode = if wanted {
            WindowMode::BorderlessFullscreen(MonitorSelection::Current)
        } else {
            WindowMode::Windowed
        };
    }
    tracing::info!(fullscreen = wanted, "watch party window mode");
    *made = wanted;
}

#[cfg(not(target_arch = "wasm32"))]
mod windows;

/// The pills' state, keys and full screen, and on the desktop the pop-out windows. The stage
/// chrome spawns the pills.
#[derive(Debug, Default, Clone, Copy)]
pub struct ShareWindowPlugin;

impl Plugin for ShareWindowPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<PoppedShares>()
            .init_resource::<WatchFullscreen>()
            .init_resource::<ShownFocus>()
            .init_resource::<StageFocus>()
            .add_systems(
                PreUpdate,
                fullscreen_keys
                    .after(bevy::input::InputSystems)
                    .run_if(resource_exists::<ButtonInput<KeyCode>>),
            )
            .add_systems(
                Update,
                (apply_main_fullscreen, label_fullscreen_pill).chain(),
            );
        #[cfg(not(target_arch = "wasm32"))]
        windows::add(app);
    }
}
