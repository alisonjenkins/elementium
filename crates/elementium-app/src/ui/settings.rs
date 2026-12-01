//! The settings screen: a card over the chat listing the settings pages on the left and the
//! chosen page's rows on the right.
//!
//! Ctrl+, opens or closes it, as does the gear at the foot of the room list's rail. While it is
//! open it holds the keyboard ([`FocusStop::Settings`]):
//!
//! - Tab and Shift+Tab walk the page list, then each switch, choice, number and button on the
//!   page, wrapping round.
//! - In the page list Up and Down pick a page, and Enter or Right goes into it.
//! - On a row Up and Down move between controls; Left and Right turn a switch off and on, step
//!   a choice, or step a number; Enter or Space flips a switch, steps a choice or presses a
//!   button.
//! - On a number, digits type a new value and Enter keeps it; a value outside its range is
//!   refused with the reason under the row.
//! - Escape drops a number being typed, else closes the screen.
//!
//! The pages and what they hold are data ([`crate::settings`]); this file only moves the
//! keyboard over them and sends [`SettingEdited`] for each change. [`press`] and [`click`] are
//! that logic as plain functions, tested without Bevy.

mod view;

use bevy::input_focus::InputFocus;
use bevy::prelude::*;

use crate::client_bridge::AuthState;
use crate::settings::{Control, Edit, Row, SettingEdited, SettingsPages};
use crate::ui::focus::{FocusSet, FocusStop, GateStops, OpenPanels, UiFocus};
use crate::ui::keymap::{Keymap, Shortcut};

pub use view::SettingsViewPlugin;

/// The most digits a number being typed holds.
const DRAFT_DIGITS: usize = 12;

/// Ask for the screen to open. Ignored while signed out, while the passphrase prompt is up, or
/// while another dialog holds the keyboard.
#[derive(Message, Debug, Clone, Copy, Default)]
pub struct OpenSettingsRequested;

/// Ask for the screen to close.
#[derive(Message, Debug, Clone, Copy, Default)]
pub struct CloseSettings;

/// Where the keyboard is on the screen.
#[derive(Resource, Debug, Default, Clone, PartialEq, Eq)]
pub struct SettingsScreen {
    /// The page shown, by its place in [`SettingsPages::pages`].
    pub page: usize,
    /// The control the keyboard is on, by its place in [`targets`] of the page; `None` is the
    /// page list.
    pub focus: Option<usize>,
    /// A number being typed into the focused number row.
    pub draft: Option<String>,
    /// Why the last number typed was refused, shown under its row until the next key.
    pub refused: Option<String>,
}

/// Which part of a row a [`Target`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    /// The switch, choice or number.
    Control,
    /// The row's button at this index.
    Action(usize),
}

/// Something on a page the keyboard can stop on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Target {
    /// The row, by its place on the page.
    pub row: usize,
    pub part: Part,
}

/// Everything on a page the keyboard stops on, in order: each row's control when it takes
/// input, then its buttons.
#[must_use]
pub fn targets(rows: &[Row]) -> Vec<Target> {
    rows.iter()
        .enumerate()
        .flat_map(|(row, spec)| {
            let control = spec.control.is_interactive().then_some(Target {
                row,
                part: Part::Control,
            });
            control
                .into_iter()
                .chain((0..spec.actions.len()).map(move |action| Target {
                    row,
                    part: Part::Action(action),
                }))
        })
        .collect()
}

/// A key the screen acts on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Tab,
    BackTab,
    Up,
    Down,
    Left,
    Right,
    /// Enter or Space.
    Activate,
    Escape,
    Digit(u8),
    Backspace,
}

/// What a key or click asks of the rest of the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    Close,
    Edit(SettingEdited),
}

/// Why a typed number was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NumberRefused {
    #[error("Type a number.")]
    Empty,
    #[error("That is not a whole number.")]
    NotANumber(#[source] std::num::ParseIntError),
    #[error("The lowest allowed is {0}.")]
    Below(i64),
    #[error("The highest allowed is {0}.")]
    Above(i64),
}

/// The number `draft` holds, if it is inside `min..=max`.
///
/// # Errors
/// [`NumberRefused`] naming what is wrong with it.
pub fn parse_number(draft: &str, min: i64, max: i64) -> Result<i64, NumberRefused> {
    let draft = draft.trim();
    if draft.is_empty() {
        return Err(NumberRefused::Empty);
    }
    let value = draft.parse::<i64>().map_err(NumberRefused::NotANumber)?;
    if value < min {
        Err(NumberRefused::Below(min))
    } else if value > max {
        Err(NumberRefused::Above(max))
    } else {
        Ok(value)
    }
}

/// The rows of the page `screen` shows.
fn rows<'a>(screen: &SettingsScreen, pages: &'a SettingsPages) -> &'a [Row] {
    pages
        .pages()
        .get(screen.page)
        .map_or(&[], |page| page.rows.as_slice())
}

/// The edit to row `target` of the page shown, as a message.
fn edit(screen: &SettingsScreen, pages: &SettingsPages, row: &Row, edit: Edit) -> Effect {
    let page = pages
        .pages()
        .get(screen.page)
        .map_or("", |page| page.info.id);
    Effect::Edit(SettingEdited {
        page,
        row: row.id,
        edit,
    })
}

/// The focus moved: whatever was being typed is dropped.
fn moved(mut screen: SettingsScreen, focus: Option<usize>) -> SettingsScreen {
    screen.focus = focus;
    screen.draft = None;
    screen.refused = None;
    screen
}

/// The screen after `key`, and what it asks of the app.
#[must_use]
pub fn press(
    screen: &SettingsScreen,
    pages: &SettingsPages,
    key: Key,
) -> (SettingsScreen, Option<Effect>) {
    let rows = rows(screen, pages);
    let all = targets(rows);
    let last = all.len().checked_sub(1);
    let next = screen.clone();
    let focused = screen
        .focus
        .and_then(|index| all.get(index))
        .and_then(|target| rows.get(target.row).map(|row| (*target, row)));
    match (key, screen.focus, focused) {
        (Key::Escape, _, _) if screen.draft.is_some() || screen.refused.is_some() => {
            (moved(next, screen.focus), None)
        }
        (Key::Escape, _, _) => (next, Some(Effect::Close)),
        (Key::Tab, None, _) => (moved(next, last.map(|_| 0)), None),
        (Key::Tab, Some(index), _) => {
            let after = index.saturating_add(1);
            (moved(next, (after < all.len()).then_some(after)), None)
        }
        (Key::BackTab, None, _) => (moved(next, last), None),
        (Key::BackTab, Some(index), _) => (moved(next, index.checked_sub(1)), None),
        (Key::Up, None, _) => {
            let page = screen.page.saturating_sub(1);
            (
                SettingsScreen {
                    page,
                    ..moved(next, None)
                },
                None,
            )
        }
        (Key::Down, None, _) => {
            let page = screen
                .page
                .saturating_add(1)
                .min(pages.pages().len().saturating_sub(1));
            (
                SettingsScreen {
                    page,
                    ..moved(next, None)
                },
                None,
            )
        }
        (Key::Right | Key::Activate, None, _) => (moved(next, last.map(|_| 0)), None),
        (Key::Up, Some(index), _) => (moved(next, Some(index.saturating_sub(1))), None),
        (Key::Down, Some(index), _) => {
            let below = index.saturating_add(1).min(last.unwrap_or(0));
            (moved(next, Some(below)), None)
        }
        (_, _, None) => (next, None),
        (key, focus, Some((target, row))) => {
            on_target(next, pages, key, focus.unwrap_or_default(), target, row)
        }
    }
}

/// [`press`] for a key on a control or button.
fn on_target(
    screen: SettingsScreen,
    pages: &SettingsPages,
    key: Key,
    index: usize,
    target: Target,
    row: &Row,
) -> (SettingsScreen, Option<Effect>) {
    if let Part::Action(action) = target.part {
        let effect = row
            .actions
            .get(action)
            .filter(|_| key == Key::Activate)
            .map(|action| edit(&screen, pages, row, Edit::Action(action.id)));
        let focus = match key {
            Key::Left => Some(index.saturating_sub(1)),
            Key::Right => Some(
                index
                    .saturating_add(1)
                    .min(targets(rows(&screen, pages)).len().saturating_sub(1)),
            ),
            _ => Some(index),
        };
        if focus == screen.focus {
            return (screen, effect);
        }
        return (moved(screen, focus), effect);
    }
    match (&row.control, key) {
        (Control::Toggle(on), Key::Activate) => {
            let effect = edit(&screen, pages, row, Edit::Toggle(!on));
            (screen, Some(effect))
        }
        (Control::Toggle(on), Key::Left | Key::Right) => {
            let wanted = key == Key::Right;
            let effect = (wanted != *on).then(|| edit(&screen, pages, row, Edit::Toggle(wanted)));
            (screen, effect)
        }
        (Control::Choice { options, selected }, Key::Activate | Key::Left | Key::Right) => {
            let count = options.len();
            let chosen = match key {
                Key::Left => selected.saturating_sub(1),
                Key::Right => selected.saturating_add(1).min(count.saturating_sub(1)),
                _ => selected.saturating_add(1).checked_rem(count).unwrap_or(0),
            };
            let effect = (chosen != *selected && chosen < count)
                .then(|| edit(&screen, pages, row, Edit::Choose(chosen)));
            (screen, effect)
        }
        (Control::Number { value, min, max }, _) => {
            on_number(screen, pages, key, row, (*value, *min, *max))
        }
        _ => (screen, None),
    }
}

/// [`press`] for a key on a number.
fn on_number(
    mut screen: SettingsScreen,
    pages: &SettingsPages,
    key: Key,
    row: &Row,
    (value, min, max): (i64, i64, i64),
) -> (SettingsScreen, Option<Effect>) {
    match key {
        Key::Digit(digit) => {
            let mut draft = screen.draft.take().unwrap_or_default();
            if draft.len() < DRAFT_DIGITS {
                draft.push(char::from(b'0'.saturating_add(digit.min(9))));
            }
            screen.draft = Some(draft);
            screen.refused = None;
            (screen, None)
        }
        Key::Backspace => {
            let mut draft = screen.draft.take().unwrap_or_else(|| value.to_string());
            draft.pop();
            screen.draft = Some(draft);
            screen.refused = None;
            (screen, None)
        }
        Key::Activate => {
            let Some(draft) = screen.draft.clone() else {
                screen.draft = Some(value.to_string());
                return (screen, None);
            };
            match parse_number(&draft, min, max) {
                Ok(number) => {
                    let effect =
                        (number != value).then(|| edit(&screen, pages, row, Edit::Number(number)));
                    screen.draft = None;
                    screen.refused = None;
                    (screen, effect)
                }
                Err(refused) => {
                    screen.refused = Some(refused.to_string());
                    (screen, None)
                }
            }
        }
        Key::Left | Key::Right => {
            let stepped = if key == Key::Left {
                value.saturating_sub(1).max(min)
            } else {
                value.saturating_add(1).min(max)
            };
            screen.draft = None;
            screen.refused = None;
            let effect =
                (stepped != value).then(|| edit(&screen, pages, row, Edit::Number(stepped)));
            (screen, effect)
        }
        _ => (screen, None),
    }
}

/// Where a click landed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Clicked {
    /// A page in the list.
    Page(usize),
    /// A target on the page; `option` is the choice's option clicked.
    Target { index: usize, option: Option<usize> },
}

/// The screen after a click, and what it asks of the app.
#[must_use]
pub fn click(
    screen: &SettingsScreen,
    pages: &SettingsPages,
    clicked: Clicked,
) -> (SettingsScreen, Option<Effect>) {
    match clicked {
        Clicked::Page(page) => {
            let page = page.min(pages.pages().len().saturating_sub(1));
            (
                SettingsScreen {
                    page,
                    ..moved(screen.clone(), None)
                },
                None,
            )
        }
        Clicked::Target { index, option } => {
            let rows = rows(screen, pages);
            let Some((target, row)) = targets(rows)
                .get(index)
                .and_then(|target| rows.get(target.row).map(|row| (*target, row)))
            else {
                return (screen.clone(), None);
            };
            let focused = if screen.focus == Some(index) {
                screen.clone()
            } else {
                moved(screen.clone(), Some(index))
            };
            match (target.part, &row.control, option) {
                (Part::Control, Control::Choice { selected, options }, Some(option)) => {
                    let effect = (option != *selected && option < options.len())
                        .then(|| edit(&focused, pages, row, Edit::Choose(option)));
                    (focused, effect)
                }
                (Part::Control, Control::Number { value, .. }, _) => {
                    let mut focused = focused;
                    if focused.draft.is_none() {
                        focused.draft = Some(value.to_string());
                    }
                    (focused, None)
                }
                _ => on_target(focused, pages, Key::Activate, index, target, row),
            }
        }
    }
}

/// The screen's logic. No rendering.
#[derive(Debug, Default, Clone, Copy)]
pub struct SettingsScreenPlugin;

impl Plugin for SettingsScreenPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(crate::settings::SettingsPlugin)
            .add_message::<OpenSettingsRequested>()
            .add_message::<CloseSettings>()
            .init_resource::<SettingsScreen>()
            .init_resource::<Keymap>()
            .add_systems(
                Update,
                (
                    yield_to_dialogs,
                    shortcut,
                    handle_keys,
                    close_screen,
                    open_screen,
                    keep_on_a_page,
                )
                    .chain()
                    .before(FocusSet),
            );
    }
}

fn close(panels: &mut OpenPanels, focus: &mut UiFocus, input: &mut InputFocus) {
    panels.settings = false;
    if focus.stop == FocusStop::Settings {
        focus.stop = FocusStop::RoomList;
        input.clear();
    }
}

/// A dialog that holds the keyboard on its own.
const fn modal_open(panels: &OpenPanels) -> bool {
    panels.create_room
        || panels.start_dm
        || panels.room_switcher
        || panels.device_picker
        || panels.sign_out
        || panels.delete_confirm
        || panels.image_viewer
        || panels.emoji_picker
}

/// Another dialog opening (such as the sign-out card, from the account page) takes over: the
/// screen closes under it, leaving that dialog the keyboard.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn yield_to_dialogs(
    mut panels: ResMut<OpenPanels>,
    mut focus: ResMut<UiFocus>,
    mut input: ResMut<InputFocus>,
    mut before: Local<(bool, bool)>,
) {
    let now = (modal_open(&panels), panels.recovery);
    let opened = (now.0 && !before.0) || (now.1 && !before.1);
    *before = now;
    if opened && panels.settings {
        tracing::debug!("settings.yield: another dialog opened over the settings");
        close(&mut panels, &mut focus, &mut input);
    }
}

fn ctrl(keys: &ButtonInput<KeyCode>) -> bool {
    keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight])
}

fn shift(keys: &ButtonInput<KeyCode>) -> bool {
    keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight])
}

/// Ctrl+, opens or closes the screen.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn shortcut(
    keys: Option<Res<ButtonInput<KeyCode>>>,
    keymap: Res<Keymap>,
    panels: Res<OpenPanels>,
    mut open: MessageWriter<OpenSettingsRequested>,
    mut closes: MessageWriter<CloseSettings>,
) {
    let Some(keys) = keys else {
        return;
    };
    if !keymap.just_pressed(Shortcut::OpenSettings, &keys) {
        return;
    }
    if panels.settings {
        closes.write(CloseSettings);
    } else {
        open.write(OpenSettingsRequested);
    }
}

/// The keys that mean something on the screen, in the order pressed this frame.
fn keys_pressed(keys: &ButtonInput<KeyCode>) -> Vec<Key> {
    const DIGITS: [(KeyCode, KeyCode); 10] = [
        (KeyCode::Digit0, KeyCode::Numpad0),
        (KeyCode::Digit1, KeyCode::Numpad1),
        (KeyCode::Digit2, KeyCode::Numpad2),
        (KeyCode::Digit3, KeyCode::Numpad3),
        (KeyCode::Digit4, KeyCode::Numpad4),
        (KeyCode::Digit5, KeyCode::Numpad5),
        (KeyCode::Digit6, KeyCode::Numpad6),
        (KeyCode::Digit7, KeyCode::Numpad7),
        (KeyCode::Digit8, KeyCode::Numpad8),
        (KeyCode::Digit9, KeyCode::Numpad9),
    ];
    if ctrl(keys) {
        return Vec::new();
    }
    let mut pressed = Vec::new();
    if keys.just_pressed(KeyCode::Tab) {
        pressed.push(if shift(keys) { Key::BackTab } else { Key::Tab });
    }
    for (code, key) in [
        (KeyCode::ArrowUp, Key::Up),
        (KeyCode::ArrowDown, Key::Down),
        (KeyCode::ArrowLeft, Key::Left),
        (KeyCode::ArrowRight, Key::Right),
        (KeyCode::Escape, Key::Escape),
        (KeyCode::Backspace, Key::Backspace),
    ] {
        if keys.just_pressed(code) {
            pressed.push(key);
        }
    }
    if keys.any_just_pressed([KeyCode::Enter, KeyCode::NumpadEnter, KeyCode::Space]) {
        pressed.push(Key::Activate);
    }
    for (digit, codes) in (0_u8..).zip(DIGITS) {
        if keys.any_just_pressed(<[KeyCode; 2]>::from(codes)) {
            pressed.push(Key::Digit(digit));
        }
    }
    pressed
}

/// Applies what a key or click asked: closing, or sending the edit.
pub(crate) fn apply(
    effect: Option<Effect>,
    closes: &mut MessageWriter<CloseSettings>,
    edits: &mut MessageWriter<SettingEdited>,
) {
    match effect {
        Some(Effect::Close) => {
            closes.write(CloseSettings);
        }
        Some(Effect::Edit(edit)) => {
            tracing::info!(page = edit.page, row = edit.row, "settings.edit");
            edits.write(edit);
        }
        None => {}
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn handle_keys(
    keys: Option<Res<ButtonInput<KeyCode>>>,
    panels: Res<OpenPanels>,
    focus: Res<UiFocus>,
    pages: Res<SettingsPages>,
    mut screen: ResMut<SettingsScreen>,
    mut closes: MessageWriter<CloseSettings>,
    mut edits: MessageWriter<SettingEdited>,
) {
    let Some(keys) = keys else {
        return;
    };
    if !panels.settings || focus.stop != FocusStop::Settings {
        return;
    }
    for key in keys_pressed(&keys) {
        let (next, effect) = press(&screen, &pages, key);
        screen.set_if_neq(next);
        apply(effect, &mut closes, &mut edits);
    }
}

/// A close request, or the session ending under the screen, closes it.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn close_screen(
    mut closes: MessageReader<CloseSettings>,
    auth: Res<AuthState>,
    mut panels: ResMut<OpenPanels>,
    mut focus: ResMut<UiFocus>,
    mut input: ResMut<InputFocus>,
    mut screen: ResMut<SettingsScreen>,
) {
    let asked = closes.read().count() > 0;
    let ended = !matches!(*auth, AuthState::SignedIn(_));
    if panels.settings && (asked || ended) {
        close(&mut panels, &mut focus, &mut input);
        let page = screen.page;
        screen.set_if_neq(SettingsScreen {
            page,
            ..SettingsScreen::default()
        });
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn open_screen(
    mut requests: MessageReader<OpenSettingsRequested>,
    auth: Res<AuthState>,
    mut panels: ResMut<OpenPanels>,
    mut focus: ResMut<UiFocus>,
    mut input: ResMut<InputFocus>,
) {
    if requests.read().count() == 0 || panels.settings {
        return;
    }
    if !matches!(*auth, AuthState::SignedIn(_))
        || panels.gate != GateStops::Open
        || modal_open(&panels)
    {
        return;
    }
    tracing::info!("settings.open");
    panels.settings = true;
    focus.stop = FocusStop::Settings;
    input.clear();
}

/// The page shown stays one that exists as pages come and go.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn keep_on_a_page(pages: Res<SettingsPages>, mut screen: ResMut<SettingsScreen>) {
    if !pages.is_changed() {
        return;
    }
    let count = pages.pages().len();
    let targets = targets(rows(&screen, &pages)).len();
    let page = screen.page.min(count.saturating_sub(1));
    let focus = screen.focus.filter(|index| *index < targets);
    if page != screen.page || focus != screen.focus {
        screen.page = page;
        screen.focus = focus;
    }
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    clippy::expect_used,
    reason = "tests index lists they just built, and fail loudly"
)]
mod tests {
    use super::*;
    use crate::settings::PageInfo;

    fn pages() -> SettingsPages {
        let mut pages = SettingsPages::default();
        for (id, order) in [("account", 10), ("calls", 30), ("about", 90)] {
            pages.add(PageInfo {
                id,
                title: id,
                order,
            });
        }
        pages.set_rows(
            "calls",
            vec![
                Row::note("intro", "About calls"),
                Row::choice("speaking", "Speaking", ["Glow", "Edge", "Off"], 0),
                Row::toggle("notify", "Notify", true),
                Row::number("port", "Port", 8189, 1024..=65535),
                Row::value("token", "Token", "••••")
                    .action("copy", "Copy")
                    .action("regenerate", "Regenerate"),
            ],
        );
        pages
    }

    fn on_calls(focus: Option<usize>) -> SettingsScreen {
        SettingsScreen {
            page: 1,
            focus,
            ..SettingsScreen::default()
        }
    }

    #[allow(clippy::unnecessary_wraps, reason = "compared with what press returns")]
    fn edited(row: &'static str, edit: Edit) -> Option<Effect> {
        Some(Effect::Edit(SettingEdited {
            page: "calls",
            row,
            edit,
        }))
    }

    #[test]
    fn the_keyboard_stops_on_controls_and_buttons_but_not_on_text() {
        let pages = pages();
        let rows = &pages.page("calls").expect("calls").rows;
        let all = targets(rows);
        assert_eq!(
            all,
            [
                Target {
                    row: 1,
                    part: Part::Control
                },
                Target {
                    row: 2,
                    part: Part::Control
                },
                Target {
                    row: 3,
                    part: Part::Control
                },
                Target {
                    row: 4,
                    part: Part::Action(0)
                },
                Target {
                    row: 4,
                    part: Part::Action(1)
                },
            ]
        );
    }

    #[test]
    fn tab_walks_the_page_list_then_each_control_and_wraps() {
        let pages = pages();
        let mut screen = on_calls(None);
        let mut seen = Vec::new();
        for _ in 0..7 {
            screen = press(&screen, &pages, Key::Tab).0;
            seen.push(screen.focus);
        }
        assert_eq!(
            seen,
            [Some(0), Some(1), Some(2), Some(3), Some(4), None, Some(0)]
        );
        let back = press(&on_calls(None), &pages, Key::BackTab).0;
        assert_eq!(back.focus, Some(4));
        let back = press(&on_calls(Some(0)), &pages, Key::BackTab).0;
        assert_eq!(back.focus, None);
    }

    #[test]
    fn up_and_down_in_the_list_pick_a_page_and_stop_at_the_ends() {
        let pages = pages();
        let screen = SettingsScreen::default();
        let down = press(&screen, &pages, Key::Down).0;
        assert_eq!(down.page, 1);
        let bottom = press(&on_calls(None), &pages, Key::Down).0;
        let bottom = press(&bottom, &pages, Key::Down).0;
        assert_eq!(bottom.page, 2);
        assert_eq!(press(&screen, &pages, Key::Up).0.page, 0);
    }

    #[test]
    fn enter_in_the_list_goes_into_the_page_unless_it_is_empty() {
        let pages = pages();
        assert_eq!(
            press(&on_calls(None), &pages, Key::Activate).0.focus,
            Some(0)
        );
        let empty = SettingsScreen::default();
        assert_eq!(press(&empty, &pages, Key::Activate).0.focus, None);
    }

    #[test]
    fn a_switch_flips_on_enter_and_follows_left_and_right() {
        let pages = pages();
        let screen = on_calls(Some(1));
        assert_eq!(
            press(&screen, &pages, Key::Activate).1,
            edited("notify", Edit::Toggle(false))
        );
        assert_eq!(
            press(&screen, &pages, Key::Left).1,
            edited("notify", Edit::Toggle(false))
        );
        assert_eq!(press(&screen, &pages, Key::Right).1, None);
    }

    #[test]
    fn a_choice_steps_with_the_arrows_and_wraps_on_enter() {
        let pages = pages();
        let screen = on_calls(Some(0));
        assert_eq!(
            press(&screen, &pages, Key::Right).1,
            edited("speaking", Edit::Choose(1))
        );
        assert_eq!(press(&screen, &pages, Key::Left).1, None);
        assert_eq!(
            press(&screen, &pages, Key::Activate).1,
            edited("speaking", Edit::Choose(1))
        );
    }

    #[test]
    fn a_number_is_typed_then_kept_with_enter() {
        let pages = pages();
        let mut screen = on_calls(Some(2));
        for digit in [9, 0, 0, 0] {
            screen = press(&screen, &pages, Key::Digit(digit)).0;
        }
        assert_eq!(screen.draft.as_deref(), Some("9000"));
        let (screen, effect) = press(&screen, &pages, Key::Activate);
        assert_eq!(effect, edited("port", Edit::Number(9000)));
        assert_eq!(screen.draft, None);
    }

    #[test]
    fn a_number_out_of_range_is_refused_with_the_reason() {
        let pages = pages();
        let mut screen = on_calls(Some(2));
        for digit in [8, 0] {
            screen = press(&screen, &pages, Key::Digit(digit)).0;
        }
        let (screen, effect) = press(&screen, &pages, Key::Activate);
        assert_eq!(effect, None);
        assert_eq!(
            screen.refused.as_deref(),
            Some("The lowest allowed is 1024.")
        );
        let (screen, effect) = press(&screen, &pages, Key::Escape);
        assert_eq!(effect, None, "Escape drops the draft first");
        assert_eq!((screen.draft, screen.refused), (None, None));
    }

    #[test]
    fn backspace_edits_the_number_shown() {
        let pages = pages();
        let screen = press(&on_calls(Some(2)), &pages, Key::Backspace).0;
        assert_eq!(screen.draft.as_deref(), Some("818"));
    }

    #[test]
    fn the_arrows_step_a_number_inside_its_range() {
        let pages = pages();
        assert_eq!(
            press(&on_calls(Some(2)), &pages, Key::Right).1,
            edited("port", Edit::Number(8190))
        );
    }

    #[test]
    fn moving_away_drops_a_number_being_typed() {
        let pages = pages();
        let typing = SettingsScreen {
            draft: Some("12".to_owned()),
            ..on_calls(Some(2))
        };
        let moved = press(&typing, &pages, Key::Down).0;
        assert_eq!((moved.focus, moved.draft), (Some(3), None));
    }

    #[test]
    fn a_button_is_pressed_with_enter_and_the_arrows_move_between_buttons() {
        let pages = pages();
        assert_eq!(
            press(&on_calls(Some(4)), &pages, Key::Activate).1,
            edited("token", Edit::Action("regenerate"))
        );
        assert_eq!(
            press(&on_calls(Some(4)), &pages, Key::Left).0.focus,
            Some(3)
        );
        assert_eq!(
            press(&on_calls(Some(3)), &pages, Key::Right).0.focus,
            Some(4)
        );
    }

    #[test]
    fn escape_closes_when_nothing_is_being_typed() {
        let pages = pages();
        assert_eq!(
            press(&on_calls(Some(0)), &pages, Key::Escape).1,
            Some(Effect::Close)
        );
    }

    #[test]
    fn a_click_focuses_what_it_lands_on_and_acts_on_it() {
        let pages = pages();
        let screen = on_calls(None);
        let (after, effect) = click(
            &screen,
            &pages,
            Clicked::Target {
                index: 1,
                option: None,
            },
        );
        assert_eq!(after.focus, Some(1));
        assert_eq!(effect, edited("notify", Edit::Toggle(false)));
        let (_, effect) = click(
            &screen,
            &pages,
            Clicked::Target {
                index: 0,
                option: Some(2),
            },
        );
        assert_eq!(effect, edited("speaking", Edit::Choose(2)));
        let (after, effect) = click(
            &screen,
            &pages,
            Clicked::Target {
                index: 2,
                option: None,
            },
        );
        assert_eq!((after.draft.as_deref(), effect), (Some("8189"), None));
        let (after, _) = click(&after, &pages, Clicked::Page(0));
        assert_eq!((after.page, after.focus, after.draft), (0, None, None));
    }

    #[test]
    fn a_typed_number_names_what_is_wrong() {
        assert_eq!(parse_number(" 8189 ", 1024, 65535), Ok(8189));
        assert_eq!(parse_number("", 1024, 65535), Err(NumberRefused::Empty));
        assert_eq!(
            parse_number("70000", 1024, 65535),
            Err(NumberRefused::Above(65535))
        );
        assert!(matches!(
            parse_number("99999999999999999999", 0, 1),
            Err(NumberRefused::NotANumber(_))
        ));
    }
}
