//! Spike criterion 2 (R1): a text field that takes IME input, cut and paste, and selection.
//!
//! Bevy 0.20 ships `EditableText` with IME, clipboard and selection built in, so this checks
//! the stock widget under Wayland rather than writing one. Everything the field receives is
//! printed to stdout, so a hand check leaves a record.
//!
//! Run: `cargo run -p elementium-app --example spike_text_input`
//! Add `--seconds 5` for the automated part: the window opens, the field takes focus and
//! the app exits cleanly.
//!
//! Hand checks (each needs a person at the keyboard):
//! 1. IME: switch to an IME (fcitx5 or ibus), type a composition, commit it. Stdout shows
//!    `ime preedit` lines, then `ime commit`, and the field shows the committed text.
//! 2. Selection: shift+arrows, double click, mouse drag. The selection is highlighted.
//! 3. Cut and paste: ctrl+x, ctrl+c, ctrl+v, including to and from another application.
//! 4. Enter submits the field: stdout shows `submitted`.

use bevy::color::palettes::css::DARK_GREY;
use bevy::color::palettes::tailwind::SLATE_300;
use bevy::input_focus::{AutoFocus, InputFocus, tab_navigation::TabNavigationPlugin};
use bevy::prelude::*;
use bevy::text::{EditableText, TextCursorStyle};
use bevy::ui_widgets::TextInput;
use bevy::window::Ime;

#[derive(Resource)]
struct RunFor(Option<f32>);

#[derive(Component)]
struct Output;

fn seconds_from_args() -> Option<f32> {
    let mut args = std::env::args();
    while let Some(arg) = args.next() {
        if arg == "--seconds" {
            return args.next().and_then(|value| value.parse().ok());
        }
    }
    None
}

fn main() -> AppExit {
    App::new()
        .add_plugins(DefaultPlugins)
        .add_plugins(TabNavigationPlugin)
        .insert_resource(RunFor(seconds_from_args()))
        .add_systems(Startup, setup)
        .add_systems(Update, (log_ime, submit, report_focus, stop_after))
        .run()
}

fn setup(mut commands: Commands) {
    commands.spawn(Camera2d);

    commands.spawn((
        Node {
            flex_direction: FlexDirection::Column,
            padding: px(24).all(),
            row_gap: px(16),
            ..default()
        },
        children![
            (
                Text::new("Type with an IME, select, cut and paste. Enter submits."),
                TextFont {
                    font_size: FontSize::Px(22.0),
                    ..default()
                },
            ),
            (
                Node {
                    width: px(520),
                    border: px(3).all(),
                    padding: px(8).all(),
                    ..default()
                },
                BorderColor::from(Color::from(SLATE_300)),
                BackgroundColor(DARK_GREY.into()),
                TextInput,
                EditableText {
                    allow_newlines: false,
                    ..default()
                },
                TextLayout::no_wrap(),
                TextFont {
                    font: FontSource::sans_serif(),
                    font_size: FontSize::Px(30.0),
                    ..default()
                },
                TextCursorStyle::default(),
                AutoFocus,
            ),
            (
                Text::new("(submitted text appears here)"),
                TextFont {
                    font: FontSource::sans_serif(),
                    font_size: FontSize::Px(30.0),
                    ..default()
                },
                Output,
            ),
        ],
    ));
}

fn log_ime(mut events: MessageReader<Ime>) {
    for event in events.read() {
        match event {
            Ime::Preedit { value, cursor, .. } => {
                println!("ime preedit {value:?} cursor={cursor:?}");
            }
            Ime::Commit { value, .. } => println!("ime commit {value:?}"),
            Ime::Enabled { .. } => println!("ime enabled"),
            Ime::Disabled { .. } => println!("ime disabled"),
        }
    }
}

// Bevy system parameters (Res, Single, Local) are passed by value; the scheduler fixes
// that signature, so this lint cannot be satisfied.
#[allow(clippy::needless_pass_by_value)]
fn submit(
    keys: Res<ButtonInput<KeyCode>>,
    focus: Res<InputFocus>,
    mut inputs: Query<&mut EditableText>,
    mut output: Single<&mut Text, With<Output>>,
) {
    if keys.just_pressed(KeyCode::Enter)
        && let Some(entity) = focus.get()
        && let Ok(mut input) = inputs.get_mut(entity)
    {
        let value = input.value().to_string();
        println!("submitted {value:?}");
        output.0 = value;
        input.clear();
    }
}

// Bevy system parameters (Res, Single, Local) are passed by value; the scheduler fixes
// that signature, so this lint cannot be satisfied.
#[allow(clippy::needless_pass_by_value)]
fn report_focus(focus: Res<InputFocus>, mut last: Local<Option<bool>>) {
    let focused = focus.get().is_some();
    if *last != Some(focused) {
        *last = Some(focused);
        println!("field focused={focused}");
    }
}

// Bevy system parameters (Res, Single, Local) are passed by value; the scheduler fixes
// that signature, so this lint cannot be satisfied.
#[allow(clippy::needless_pass_by_value)]
fn stop_after(run_for: Res<RunFor>, time: Res<Time<Real>>, mut exit: MessageWriter<AppExit>) {
    if run_for.0.is_some_and(|limit| time.elapsed_secs() >= limit) {
        exit.write(AppExit::Success);
    }
}
