//! The emoji picker: every emoji, searchable, to react to a message with.
//!
//! The "+" on a message's hover bar asks for an [`OpenEmojiPickerRequested`]. The picker holds
//! the keyboard ([`FocusStop::EmojiPicker`]) with its search field focused. With nothing typed
//! the grid lists the recently used emoji ([`RecentEmoji`]) and then every emoji by category,
//! each under its header; the wheel scrolls it, and the category tabs (or Tab and Shift+Tab)
//! jump between categories. Typing narrows the grid by name or shortcode, the arrows and Page
//! Up/Down move the highlight, Enter or a click reacts with the highlighted emoji and closes,
//! and Escape or a click outside the card closes without reacting. Moving to another room or
//! into a thread closes it too.
//!
//! Only the rows on the card are drawn: [`grid::Grid`] lays the results out in rows and the
//! view fills its few row entities from [`EmojiPicker::top_row`] down.

pub mod grid;
pub mod recent;
mod view;

use bevy::input::mouse::MouseScrollUnit;
use bevy::input_focus::{FocusCause, InputFocus};
use bevy::prelude::*;
use bevy::text::EditableText;
use emojis::Emoji;

use crate::client_bridge::{
    AuthState, BridgeSet, RoomOpenState, ThreadState, ToggleReactionRequested,
};
use crate::ui::focus::{FocusSet, FocusStop, GateStops, OpenPanels, UiFocus};

pub use grid::{COLUMNS, Grid, Section};
pub use recent::{RecentEmoji, RecentEmojiFile};
pub use view::EmojiPickerViewPlugin;

/// Rows of emoji a wheel notch scrolls.
const ROWS_PER_NOTCH: f32 = 2.0;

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

/// Scroll the grid to a section, as its tab does. A search is cleared first.
#[derive(Message, Debug, Clone, Copy, PartialEq, Eq)]
pub struct JumpToSection(pub Section);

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
    /// What the search matches, best first; with no search, the recent emoji and then every
    /// emoji by category.
    pub results: Vec<&'static Emoji>,
    /// The results laid out in rows, under their sections' headers.
    pub grid: Grid,
    /// The highlighted result.
    pub selected: usize,
    /// The row of [`Self::grid`] at the top of the card.
    pub top_row: usize,
    /// Part of a row scrolled by a touchpad, not yet a whole row.
    wheel_rest: f32,
}

impl EmojiPicker {
    /// The highlighted emoji, if the search matched anything.
    #[must_use]
    pub fn highlighted(&self) -> Option<&'static Emoji> {
        self.results.get(self.selected).copied()
    }

    /// The section at the top of the card, which its tab shows as current.
    #[must_use]
    pub fn current_section(&self) -> Option<Section> {
        let span = self.grid.span_at(self.top_row)?;
        self.grid.spans.get(span).map(|span| span.section)
    }

    /// Lists what `query` finds, or with no query the `recent` emoji and then every emoji by
    /// category, from the top.
    pub fn show(&mut self, query: &str, recent: &[&'static Emoji]) {
        query.clone_into(&mut self.query);
        let spans = if query.trim().is_empty() {
            let (results, spans) = grid::browse(recent);
            self.results = results;
            spans
        } else {
            self.results = search(query);
            vec![grid::Span {
                section: Section::Matches,
                start: 0,
                len: self.results.len(),
            }]
        };
        self.grid = Grid::new(spans);
        self.selected = 0;
        self.top_row = 0;
        self.wheel_rest = 0.0;
    }

    /// Move the highlight by `by` results, stopping at either end, and scroll it into view.
    fn step(&mut self, by: isize) {
        let last = self.results.len().saturating_sub(1);
        self.selected = self.selected.saturating_add_signed(by).min(last);
        self.reveal_selected();
    }

    /// Move the highlight `by` rows of emoji up (negative) or down, and scroll it into view.
    fn step_rows(&mut self, by: isize) {
        self.selected = self.grid.vertical(self.selected, by);
        self.reveal_selected();
    }

    fn reveal_selected(&mut self) {
        if let Some((row, _)) = self.grid.locate(self.selected) {
            self.top_row = self.grid.keep_in_view(self.top_row, row);
        }
    }

    /// Scroll the card `rows` rows down (negative: up), stopping at either end. The highlight
    /// stays where it is.
    pub fn scroll(&mut self, rows: isize) {
        let top = self.grid.scrolled(self.top_row, rows);
        if top != self.top_row {
            self.top_row = top;
        }
    }

    /// Scroll by a wheel move of `y` in `unit` (positive `y` is up, as Bevy reports it).
    pub fn wheel(&mut self, unit: MouseScrollUnit, y: f32) {
        let rows = match unit {
            MouseScrollUnit::Line => (-y).mul_add(ROWS_PER_NOTCH, self.wheel_rest),
            MouseScrollUnit::Pixel => -y / grid::CELL_ROW_HEIGHT + self.wheel_rest,
        };
        let whole = rows.trunc();
        self.wheel_rest = rows - whole;
        #[allow(
            clippy::cast_possible_truncation,
            clippy::as_conversions,
            reason = "a wheel move is a handful of rows, clamped below"
        )]
        let whole = whole.clamp(-1000.0, 1000.0) as isize;
        if whole != 0 {
            self.scroll(whole);
        }
    }

    /// Scroll the section that holds `section` to the top and highlight its first emoji.
    /// Returns whether the grid has that section.
    fn jump_to(&mut self, section: Section) -> bool {
        let Some(span) = self
            .grid
            .spans
            .iter()
            .position(|span| span.section == section)
        else {
            return false;
        };
        let (Some(row), Some(start)) = (
            self.grid.first_row_of(span),
            self.grid.spans.get(span).map(|span| span.start),
        ) else {
            return false;
        };
        self.top_row = row.min(self.grid.max_top());
        self.selected = start;
        self.wheel_rest = 0.0;
        true
    }

    /// The section `by` sections after (negative: before) the one whose tab is lit, if any.
    fn section_beside(&self, by: isize) -> Option<Section> {
        let span = self.grid.span_at(self.top_row)?.checked_add_signed(by)?;
        self.grid.spans.get(span).map(|span| span.section)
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
            .add_message::<JumpToSection>()
            .init_resource::<EmojiPicker>()
            .init_resource::<RecentEmoji>()
            .init_resource::<RecentEmojiFile>()
            .add_systems(Startup, recent::load_recent)
            .add_systems(
                Update,
                (
                    (escape_closes, close_picker, open_picker)
                        .chain()
                        .after(BridgeSet)
                        .before(FocusSet),
                    (follow_search, handle_keys, jump, pick, recent::save_recent)
                        .chain()
                        .after(FocusSet),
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
    recent: Res<RecentEmoji>,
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
    picker.show("", &recent.emoji());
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
    recent: Res<RecentEmoji>,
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
        picker.show(&typed, &recent.emoji());
    }
}

/// A page of the grid, in rows of emoji.
const PAGE: isize = 6;

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn handle_keys(
    keys: Option<Res<ButtonInput<KeyCode>>>,
    panels: Res<OpenPanels>,
    focus: Res<UiFocus>,
    mut picker: ResMut<EmojiPicker>,
    mut picks: MessageWriter<PickEmoji>,
    mut jumps: MessageWriter<JumpToSection>,
) {
    let Some(keys) = keys else {
        return;
    };
    if !panels.emoji_picker || focus.stop != FocusStop::EmojiPicker {
        return;
    }
    for (key, by) in [(KeyCode::ArrowLeft, -1), (KeyCode::ArrowRight, 1)] {
        if keys.just_pressed(key) {
            picker.step(by);
        }
    }
    let rows = [
        (KeyCode::ArrowUp, -1),
        (KeyCode::ArrowDown, 1),
        (KeyCode::PageUp, -PAGE),
        (KeyCode::PageDown, PAGE),
    ];
    for (key, by) in rows {
        if keys.just_pressed(key) {
            picker.step_rows(by);
        }
    }
    if keys.just_pressed(KeyCode::Tab) {
        let back = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
        if let Some(section) = picker.section_beside(if back { -1 } else { 1 }) {
            jumps.write(JumpToSection(section));
        }
    }
    if keys.just_pressed(KeyCode::Enter) && picker.highlighted().is_some() {
        picks.write(PickEmoji(picker.selected));
    }
}

/// A tab (or Tab) scrolls to its section. A search is cleared first, so every section is there.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn jump(
    mut jumps: MessageReader<JumpToSection>,
    panels: Res<OpenPanels>,
    recent: Res<RecentEmoji>,
    mut picker: ResMut<EmojiPicker>,
    mut fields: Query<&mut EditableText, With<EmojiSearchField>>,
) {
    let Some(JumpToSection(section)) = jumps.read().last().copied() else {
        return;
    };
    if !panels.emoji_picker {
        return;
    }
    if !picker.query.is_empty() {
        for mut field in &mut fields {
            field.clear();
        }
        picker.show("", &recent.emoji());
    }
    if !picker.jump_to(section) {
        tracing::debug!(?section, "no such section in the picker");
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value, clippy::too_many_arguments)]
#[tracing::instrument(name = "emoji_picker.pick", skip_all)]
fn pick(
    mut picks: MessageReader<PickEmoji>,
    mut picker: ResMut<EmojiPicker>,
    mut panels: ResMut<OpenPanels>,
    mut focus: ResMut<UiFocus>,
    mut input: ResMut<InputFocus>,
    mut fields: Query<&mut EditableText, With<EmojiSearchField>>,
    mut toggles: MessageWriter<ToggleReactionRequested>,
    mut recent: ResMut<RecentEmoji>,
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
    recent.remember(emoji.as_str());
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

    fn browsing() -> EmojiPicker {
        let mut picker = EmojiPicker::default();
        picker.show("", &[]);
        picker
    }

    #[test]
    fn steps_stop_at_either_end() {
        let mut picker = browsing();
        picker.step(-1);
        assert_eq!((picker.selected, picker.top_row), (0, 0));
        picker.step_rows(1);
        assert_eq!(picker.selected, COLUMNS);
        picker.step(isize::MAX);
        assert_eq!(picker.selected, picker.results.len() - 1);
        assert_eq!(picker.top_row, picker.grid.max_top());
    }

    #[test]
    fn browsing_shows_every_category_under_a_header() {
        let picker = browsing();
        assert_eq!(picker.results.len(), emojis::iter().count());
        assert_eq!(
            picker.grid.spans.len(),
            9,
            "no recent section when there are none"
        );
        assert_eq!(picker.grid.rows.first(), Some(&grid::Row::Header(0)));
        assert_eq!(
            picker.current_section(),
            Some(Section::Category(emojis::Group::SmileysAndEmotion))
        );
    }

    #[test]
    fn recent_emoji_come_first_and_a_search_leaves_them_out() {
        let rocket = emojis::get("🚀");
        assert!(rocket.is_some());
        let Some(rocket) = rocket else { return };
        let mut picker = EmojiPicker::default();
        picker.show("", &[rocket]);
        assert_eq!(picker.current_section(), Some(Section::Recent));
        assert_eq!(picker.highlighted(), Some(rocket));
        picker.show("rocket", &[rocket]);
        assert_eq!(picker.results, [rocket]);
        assert_eq!(picker.current_section(), Some(Section::Matches));
    }

    #[test]
    fn the_wheel_scrolls_without_moving_the_highlight_and_stops_at_the_ends() {
        let mut picker = browsing();
        picker.wheel(MouseScrollUnit::Line, -1.0);
        assert_eq!(picker.top_row, 2);
        assert_eq!(picker.selected, 0);
        picker.wheel(MouseScrollUnit::Line, 5.0);
        assert_eq!(picker.top_row, 0);
        picker.wheel(MouseScrollUnit::Pixel, -50.0);
        assert_eq!(picker.top_row, 0, "less than a row waits");
        picker.wheel(MouseScrollUnit::Pixel, -50.0);
        assert_eq!(picker.top_row, 1);
        picker.wheel(MouseScrollUnit::Line, -100_000.0);
        assert_eq!(picker.top_row, picker.grid.max_top());
    }

    #[test]
    fn a_jump_puts_the_section_on_top_and_highlights_its_first_emoji() {
        let mut picker = browsing();
        let food = Section::Category(emojis::Group::FoodAndDrink);
        assert!(picker.jump_to(food));
        assert_eq!(picker.current_section(), Some(food));
        assert_eq!(
            picker.highlighted().map(Emoji::group),
            Some(emojis::Group::FoodAndDrink)
        );
        assert_eq!(
            picker.section_beside(1),
            Some(Section::Category(emojis::Group::TravelAndPlaces))
        );
        assert!(!picker.jump_to(Section::Recent), "none yet");
        let flags = Section::Category(emojis::Group::Flags);
        assert!(picker.jump_to(flags));
        assert_eq!(picker.current_section(), Some(flags));
        assert_eq!(picker.section_beside(1), None);
        assert_eq!(
            picker.section_beside(-1),
            Some(Section::Category(emojis::Group::Symbols))
        );
    }
}
