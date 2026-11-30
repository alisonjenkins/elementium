//! The emoji picker: every emoji, searchable, to react to a message with.
//!
//! The "+" on a message's hover bar asks for an [`OpenEmojiPickerRequested`]. The picker holds
//! the keyboard ([`FocusStop::EmojiPicker`]) with its search field focused: typing narrows the
//! grid by name or shortcode, the arrows and Page Up/Down move the highlight, Enter or a click
//! reacts with the highlighted emoji and closes, and Escape closes without reacting. Moving to
//! another room or into a thread closes it too.

mod view;

use bevy::input_focus::{FocusCause, InputFocus};
use bevy::prelude::*;
use bevy::text::EditableText;
use emojis::Emoji;

use crate::client_bridge::{
    AuthState, BridgeSet, RoomOpenState, ThreadState, ToggleReactionRequested,
};
use crate::ui::focus::{FocusSet, FocusStop, GateStops, OpenPanels, UiFocus};

pub use view::EmojiPickerViewPlugin;

/// Emoji on one row of the grid.
pub const COLUMNS: usize = 10;
/// Rows of the grid on the card at once; the window follows the highlight.
pub const GRID_ROWS: usize = 6;

/// Marks the picker's search field.
#[derive(Component, Debug, Clone, Copy, Default)]
pub struct EmojiSearchField;

/// Ask for the picker, to react to message `event_id` of the open room.
#[derive(Message, Debug, Clone, PartialEq, Eq)]
pub struct OpenEmojiPickerRequested {
    pub event_id: String,
}

/// Ask for the picker to close without reacting.
#[derive(Message, Debug, Clone, Copy, Default)]
pub struct CloseEmojiPicker;

/// React with the result at this index of [`EmojiPicker::results`], then close.
#[derive(Message, Debug, Clone, Copy, PartialEq, Eq)]
pub struct PickEmoji(pub usize);

/// The message the picker reacts to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReactTarget {
    pub room_id: String,
    pub event_id: String,
}

/// The picker's state. `target` is `None` while it is closed.
#[derive(Resource, Debug, Default)]
pub struct EmojiPicker {
    pub target: Option<ReactTarget>,
    /// The search as typed.
    pub query: String,
    /// What the search matches, best first.
    pub results: Vec<&'static Emoji>,
    /// The highlighted result.
    pub selected: usize,
    /// The grid's first row on the card.
    pub top_row: usize,
}

impl EmojiPicker {
    /// The highlighted emoji, if the search matched anything.
    #[must_use]
    pub fn highlighted(&self) -> Option<&'static Emoji> {
        self.results.get(self.selected).copied()
    }

    /// The result index the grid's first slot shows.
    #[must_use]
    pub const fn first_shown(&self) -> usize {
        self.top_row.saturating_mul(COLUMNS)
    }

    fn show(&mut self, query: &str) {
        query.clone_into(&mut self.query);
        self.results = search(query);
        self.selected = 0;
        self.top_row = 0;
    }

    /// Move the highlight by `by` results, stopping at either end, and scroll it into view.
    fn step(&mut self, by: isize) {
        let last = self.results.len().saturating_sub(1);
        self.selected = self.selected.saturating_add_signed(by).min(last);
        self.top_row = keep_in_view(self.top_row, self.selected / COLUMNS, GRID_ROWS);
    }
}

/// The first row of a window `rows` tall that shows `row`, moving `top` as little as it can.
#[must_use]
pub const fn keep_in_view(top: usize, row: usize, rows: usize) -> usize {
    if row < top {
        row
    } else if row >= top.saturating_add(rows) {
        row.saturating_sub(rows.saturating_sub(1))
    } else {
        top
    }
}

/// Every emoji whose name or shortcodes hold each word of `query`, best first.
///
/// Those with a word that starts with the query's first word come first, both halves in
/// Unicode's order. An empty query is every emoji; an emoji typed as the query is that emoji.
/// Skin-tone variants are left out.
#[must_use]
pub fn search(query: &str) -> Vec<&'static Emoji> {
    if let Some(emoji) = emojis::get(query.trim()) {
        return vec![emoji];
    }
    let terms: Vec<String> = query
        .split_whitespace()
        .map(|term| term.trim_matches(':').to_lowercase())
        .filter(|term| !term.is_empty())
        .collect();
    let Some(first) = terms.first() else {
        return emojis::iter().collect();
    };
    let mut found: Vec<(bool, &'static Emoji)> = emojis::iter()
        .filter_map(|emoji| {
            let name = emoji.name().to_lowercase();
            let words = || {
                name.split(|c: char| !c.is_alphanumeric())
                    .chain(emoji.shortcodes())
                    .filter(|word| !word.is_empty())
            };
            let holds = |term: &String| {
                name.contains(term.as_str())
                    || emoji.shortcodes().any(|code| code.contains(term.as_str()))
            };
            terms.iter().all(holds).then(|| {
                let starts = words().any(|word| word.starts_with(first.as_str()));
                (starts, emoji)
            })
        })
        .collect();
    found.sort_by_key(|(starts, _)| !starts);
    found.into_iter().map(|(_, emoji)| emoji).collect()
}

/// The picker's logic. No rendering.
#[derive(Debug, Default, Clone, Copy)]
pub struct EmojiPickerPlugin;

impl Plugin for EmojiPickerPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<OpenEmojiPickerRequested>()
            .add_message::<CloseEmojiPicker>()
            .add_message::<PickEmoji>()
            .init_resource::<EmojiPicker>()
            .add_systems(
                Update,
                (
                    (escape_closes, close_picker, open_picker)
                        .chain()
                        .after(BridgeSet)
                        .before(FocusSet),
                    (follow_search, handle_keys, pick).chain().after(FocusSet),
                ),
            );
    }
}

fn close(
    picker: &mut EmojiPicker,
    panels: &mut OpenPanels,
    focus: &mut UiFocus,
    input: &mut InputFocus,
    fields: &mut Query<&mut EditableText, With<EmojiSearchField>>,
) {
    *picker = EmojiPicker::default();
    panels.emoji_picker = false;
    for mut field in fields.iter_mut() {
        field.clear();
    }
    if focus.stop == FocusStop::EmojiPicker {
        focus.stop = FocusStop::Timeline;
        input.clear();
    }
}

/// Escape closes the picker. It takes the key so the focus model does not also act on it.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn escape_closes(
    keys: Option<ResMut<ButtonInput<KeyCode>>>,
    panels: Res<OpenPanels>,
    mut closes: MessageWriter<CloseEmojiPicker>,
) {
    let Some(mut keys) = keys else {
        return;
    };
    if panels.emoji_picker && keys.clear_just_pressed(KeyCode::Escape) {
        closes.write(CloseEmojiPicker);
    }
}

/// A close, the session ending, another room or a thread each close the picker.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value, clippy::too_many_arguments)]
fn close_picker(
    mut closes: MessageReader<CloseEmojiPicker>,
    auth: Res<AuthState>,
    open: Res<RoomOpenState>,
    thread: Res<ThreadState>,
    mut picker: ResMut<EmojiPicker>,
    mut panels: ResMut<OpenPanels>,
    mut focus: ResMut<UiFocus>,
    mut input: ResMut<InputFocus>,
    mut fields: Query<&mut EditableText, With<EmojiSearchField>>,
) {
    let asked = closes.read().count() > 0;
    if !panels.emoji_picker {
        return;
    }
    let signed_in = matches!(*auth, AuthState::SignedIn(_));
    let same_room = picker.target.as_ref().is_some_and(
        |target| matches!(&*open, RoomOpenState::Open(room) if room.room_id == target.room_id),
    );
    if asked || !signed_in || !same_room || thread.open.is_some() {
        close(
            &mut picker,
            &mut panels,
            &mut focus,
            &mut input,
            &mut fields,
        );
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value, clippy::too_many_arguments)]
#[tracing::instrument(name = "emoji_picker.open", skip_all)]
fn open_picker(
    mut requests: MessageReader<OpenEmojiPickerRequested>,
    open: Res<RoomOpenState>,
    thread: Res<ThreadState>,
    mut picker: ResMut<EmojiPicker>,
    mut panels: ResMut<OpenPanels>,
    mut focus: ResMut<UiFocus>,
    mut input: ResMut<InputFocus>,
    mut fields: Query<(Entity, &mut EditableText), With<EmojiSearchField>>,
) {
    let Some(request) = requests.read().last() else {
        return;
    };
    let RoomOpenState::Open(room) = &*open else {
        return;
    };
    if thread.open.is_some()
        || panels.gate != GateStops::Open
        || panels.create_room
        || panels.start_dm
        || panels.room_switcher
        || panels.device_picker
        || panels.sign_out
        || panels.delete_confirm
        || panels.image_viewer
    {
        return;
    }
    picker.target = Some(ReactTarget {
        room_id: room.room_id.clone(),
        event_id: request.event_id.clone(),
    });
    picker.show("");
    panels.emoji_picker = true;
    focus.stop = FocusStop::EmojiPicker;
    let mut field = None;
    for (entity, mut text) in &mut fields {
        text.clear();
        field = Some(entity);
    }
    match field {
        Some(entity) => input.set(entity, FocusCause::Navigated),
        None => input.clear(),
    }
    tracing::debug!(event_id = %request.event_id, "emoji picker opened");
}

/// What is typed in the search field narrows the grid.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn follow_search(
    panels: Res<OpenPanels>,
    mut picker: ResMut<EmojiPicker>,
    fields: Query<&EditableText, With<EmojiSearchField>>,
) {
    if !panels.emoji_picker {
        return;
    }
    let Some(field) = fields.iter().next() else {
        return;
    };
    let typed = field.value().to_string();
    if typed != picker.query {
        picker.show(&typed);
    }
}

/// A page of the grid, as a step.
const PAGE: isize = {
    let cells = COLUMNS.saturating_mul(GRID_ROWS);
    if cells > isize::MAX.unsigned_abs() {
        isize::MAX
    } else {
        cells.cast_signed()
    }
};

/// A row of the grid, as a step.
const ROW: isize = COLUMNS.cast_signed();

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn handle_keys(
    keys: Option<Res<ButtonInput<KeyCode>>>,
    panels: Res<OpenPanels>,
    focus: Res<UiFocus>,
    mut picker: ResMut<EmojiPicker>,
    mut picks: MessageWriter<PickEmoji>,
) {
    let Some(keys) = keys else {
        return;
    };
    if !panels.emoji_picker || focus.stop != FocusStop::EmojiPicker {
        return;
    }
    let steps = [
        (KeyCode::ArrowLeft, -1),
        (KeyCode::ArrowRight, 1),
        (KeyCode::ArrowUp, -ROW),
        (KeyCode::ArrowDown, ROW),
        (KeyCode::PageUp, -PAGE),
        (KeyCode::PageDown, PAGE),
    ];
    for (key, by) in steps {
        if keys.just_pressed(key) {
            picker.step(by);
        }
    }
    if keys.just_pressed(KeyCode::Enter) && picker.highlighted().is_some() {
        picks.write(PickEmoji(picker.selected));
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
#[tracing::instrument(name = "emoji_picker.pick", skip_all)]
fn pick(
    mut picks: MessageReader<PickEmoji>,
    mut picker: ResMut<EmojiPicker>,
    mut panels: ResMut<OpenPanels>,
    mut focus: ResMut<UiFocus>,
    mut input: ResMut<InputFocus>,
    mut fields: Query<&mut EditableText, With<EmojiSearchField>>,
    mut toggles: MessageWriter<ToggleReactionRequested>,
) {
    let Some(PickEmoji(index)) = picks.read().last().copied() else {
        return;
    };
    let (Some(target), Some(emoji)) = (picker.target.clone(), picker.results.get(index).copied())
    else {
        tracing::warn!(index, "emoji pick with no message or no such result");
        return;
    };
    tracing::info!(event_id = %target.event_id, emoji = emoji.name(), "reacting from the picker");
    toggles.write(ToggleReactionRequested {
        room_id: target.room_id,
        event_id: target.event_id,
        key: emoji.as_str().to_owned(),
    });
    close(
        &mut picker,
        &mut panels,
        &mut focus,
        &mut input,
        &mut fields,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn glyphs(query: &str) -> Vec<&'static str> {
        search(query).into_iter().map(Emoji::as_str).collect()
    }

    #[test]
    fn an_empty_search_is_every_emoji_without_skin_tones() {
        let all = search("  ");
        assert_eq!(all.len(), emojis::iter().count());
        assert!(all.len() > 1500, "only {} emoji", all.len());
        assert_eq!(all.first().map(|emoji| emoji.as_str()), Some("😀"));
    }

    #[test]
    fn a_search_matches_names_and_shortcodes_with_word_starts_first() {
        let hearts = glyphs("heart");
        assert!(hearts.contains(&"❤️"), "{hearts:?}");
        assert!(hearts.contains(&"💔"), "{hearts:?}");
        assert!(glyphs(":thumbsup:").contains(&"👍"));
        assert!(glyphs("THUMBS up").contains(&"👍"));
        let faces = glyphs("smil");
        assert!(faces.contains(&"😀") || faces.contains(&"😊"), "{faces:?}");
        let cat = search("cat");
        let first_late = cat
            .iter()
            .position(|emoji| {
                !emoji
                    .name()
                    .split(|c: char| !c.is_alphanumeric())
                    .chain(emoji.shortcodes())
                    .any(|word| word.to_lowercase().starts_with("cat"))
            })
            .unwrap_or(cat.len());
        assert!(
            cat.iter().skip(first_late).all(|emoji| !emoji
                .name()
                .split(|c: char| !c.is_alphanumeric())
                .chain(emoji.shortcodes())
                .any(|word| word.to_lowercase().starts_with("cat"))),
            "word-start matches come first"
        );
        assert!(glyphs("no such emoji anywhere").is_empty());
    }

    #[test]
    fn an_emoji_typed_as_the_search_is_that_emoji() {
        assert_eq!(glyphs("🎉"), ["🎉"]);
    }

    #[test]
    fn the_window_moves_only_to_keep_the_highlight_in_view() {
        assert_eq!(keep_in_view(0, 3, 6), 0);
        assert_eq!(keep_in_view(0, 6, 6), 1);
        assert_eq!(keep_in_view(4, 2, 6), 2);
        assert_eq!(keep_in_view(4, 9, 6), 4);
    }

    #[test]
    fn steps_stop_at_either_end() {
        let mut picker = EmojiPicker::default();
        picker.show("");
        picker.step(-1);
        assert_eq!((picker.selected, picker.top_row), (0, 0));
        picker.step(ROW);
        assert_eq!(picker.selected, COLUMNS);
        picker.step(isize::MAX);
        assert_eq!(picker.selected, picker.results.len() - 1);
        assert_eq!(
            picker.top_row,
            (picker.results.len() - 1) / COLUMNS + 1 - GRID_ROWS
        );
    }
}
