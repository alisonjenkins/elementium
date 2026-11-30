//! Folding the chat away while a screen is watched, so the stream gets the whole window.
//!
//! While a watch party is on and [`ChatFold`] is set, the stage card fills the window and the
//! room list and the chat hide ([`crate::ui::layout::folded_call_islands`]). It starts folded.
//! A pill at the top right of the stage, or Ctrl+Shift+H, shows or folds the chat; the choice
//! holds for later watch parties until the app closes. The pill steps aside with the other
//! controls while the mouse rests.

use bevy::picking::events::PointerClick;
use bevy::prelude::*;

use crate::call::stage::ShownFocus;
use crate::ui::style::{LINE_2, TEXT, text_font};
use crate::ui::watch_idle::WatchCalm;

/// The letter after Ctrl+Shift that shows or folds the chat in a watch party.
pub const FOLD_KEY: KeyCode = KeyCode::KeyH;
/// The height of the watch party's pills.
pub const PILL_HEIGHT: f32 = 26.0;
/// Space between the pills in the row.
const PILL_GAP: f32 = 8.0;
const PILL_INSET: f32 = 16.0;

/// Whether a watch party folds the chat away. On until the user shows the chat.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChatFold(pub bool);

impl Default for ChatFold {
    fn default() -> Self {
        Self(true)
    }
}

/// Whether the chat is folded away now: only in a watch party, and only while the user wants.
#[must_use]
pub const fn chat_folded(view: &ShownFocus, fold: ChatFold) -> bool {
    view.watch && fold.0
}

/// The words on the pill for a fold.
#[must_use]
pub const fn pill_label(fold: ChatFold) -> &'static str {
    if fold.0 { "Show chat" } else { "Hide chat" }
}

/// The pill's row across the top of the stage.
#[derive(Component)]
struct FoldRow;

/// The pill's words.
#[derive(Component)]
struct FoldLabel;

fn toggle(mut click: On<PointerClick>, mut fold: ResMut<ChatFold>) {
    click.propagate(false);
    fold.0 = !fold.0;
    tracing::debug!(folded = fold.0, "watch party chat");
}

/// Spawns the pill on the stage chrome's image, hidden until a screen is watched, in a row
/// other watch party pills can join. Returns the row.
pub fn spawn_fold_pill(commands: &mut Commands, ui_camera: Entity) -> Entity {
    let pill = commands
        .spawn((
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
                Text::new(pill_label(ChatFold::default())),
                text_font(12.5, FontWeight::MEDIUM),
                TextColor(TEXT),
                Pickable::IGNORE,
                FoldLabel,
            )],
        ))
        .observe(toggle)
        .id();
    commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                top: px(PILL_INSET),
                right: px(PILL_INSET),
                column_gap: px(PILL_GAP),
                ..default()
            },
            Pickable::IGNORE,
            Visibility::Hidden,
            FoldRow,
            UiTargetCamera(ui_camera),
        ))
        .add_child(pill)
        .id()
}

/// Ctrl+Shift+H while a screen is watched.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn fold_key(keys: Res<ButtonInput<KeyCode>>, view: Res<ShownFocus>, mut fold: ResMut<ChatFold>) {
    let chord = keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight])
        && keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    if view.watch && chord && keys.just_pressed(FOLD_KEY) {
        fold.0 = !fold.0;
        tracing::debug!(folded = fold.0, "watch party chat");
    }
}

/// Shows the pill while a screen is watched and the controls are out, with the right words.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_pill(
    (view, calm, fold): (Res<ShownFocus>, Res<WatchCalm>, Res<ChatFold>),
    mut rows: Query<&mut Visibility, With<FoldRow>>,
    mut labels: Query<&mut Text, With<FoldLabel>>,
) {
    if !view.is_changed() && !calm.is_changed() && !fold.is_changed() {
        return;
    }
    let wanted = if view.watch && !calm.0 {
        Visibility::Inherited
    } else {
        Visibility::Hidden
    };
    for mut visibility in &mut rows {
        visibility.set_if_neq(wanted);
    }
    let label = pill_label(*fold);
    for mut text in &mut labels {
        if text.0 != label {
            label.clone_into(&mut text.0);
        }
    }
}

/// The fold's key and pill. Needs the input and render plugins; the stage chrome spawns the
/// pill.
#[derive(Debug, Default, Clone, Copy)]
pub struct ChatFoldPlugin;

impl Plugin for ChatFoldPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<ChatFold>()
            .init_resource::<ShownFocus>()
            .init_resource::<WatchCalm>()
            .add_systems(Update, (fold_key, show_pill).chain());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::call::stage::{StageFocus, StageSlot};
    use elementium_platform::call_media::TrackId;

    #[test]
    fn the_chat_folds_only_in_a_watch_party_the_user_has_not_unfolded() {
        let watching = ShownFocus {
            focus: StageFocus(Some(StageSlot::Video(TrackId("s".to_owned())))),
            watch: true,
        };
        assert!(chat_folded(&watching, ChatFold::default()));
        assert!(!chat_folded(&watching, ChatFold(false)));
        assert!(!chat_folded(&ShownFocus::default(), ChatFold(true)));
    }

    #[test]
    fn the_pill_offers_the_other_state() {
        assert_eq!(pill_label(ChatFold(true)), "Show chat");
        assert_eq!(pill_label(ChatFold(false)), "Hide chat");
    }
}
