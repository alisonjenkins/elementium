//! Resizing the chat's panels and hiding the room list.
//!
//! The gaps between the floating panels are handles: dragging the one right of the room list
//! sets its width, and in a call dragging the one left of the chat sets the chat's. The
//! header's sidebar button, or Ctrl+Shift+B, hides or shows the room list. Where the window
//! has no column for the room list (a narrow call, or a portrait window in a call) the same
//! button opens it over the chat instead, and picking a room closes it again.
//!
//! [`PanelPrefs`] holds the widths and whether the room list is hidden, and is saved to
//! [`PanelPrefsFile`] when it changes (once a drag ends, not on every step of it), so it
//! comes back on the next launch. [`crate::ui::fit`] lays the panels out from it.
//!
//! A watch party's fold ([`crate::ui::chat_fold`]) still wins while it is on: it hides both.

use std::path::PathBuf;

use bevy::prelude::*;
use bevy::window::{CursorIcon, PrimaryWindow, SystemCursorIcon};
use serde::{Deserialize, Serialize};

use crate::client_bridge::RoomOpenState;
use crate::ui::fit::PlacedChat;
use crate::ui::layout::{
    CALL_CHAT_MAX, CALL_CHAT_MIN, ISLAND_GAP, ISLAND_MARGIN, PanelSizes, ROOM_COLUMN, ROOMS_MAX,
    ROOMS_MIN,
};

/// The letter after Ctrl+Shift that hides or shows the room list.
pub const ROOMS_KEY: KeyCode = KeyCode::KeyB;

/// How far past a gap's edges the pointer still grabs it, in window pixels, so the 10 px gap
/// is easy to hit.
const GRAB_SLACK: f32 = 3.0;

/// The sizes the user chose, kept between launches.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PanelPrefs {
    /// The room list's width in its column, in window pixels.
    pub rooms_width: f32,
    /// The chat's width beside a call; `None` until the user drags it.
    pub call_chat_width: Option<f32>,
    /// The user hid the room list.
    pub rooms_hidden: bool,
}

impl Default for PanelPrefs {
    fn default() -> Self {
        Self {
            rooms_width: ROOM_COLUMN,
            call_chat_width: None,
            rooms_hidden: false,
        }
    }
}

impl PanelPrefs {
    /// The prefs with every width inside its bounds, as read from a file someone may have
    /// edited.
    #[must_use]
    pub fn sanitised(self) -> Self {
        let width = |value: f32, low: f32, high: f32, fallback: f32| {
            if value.is_finite() {
                value.clamp(low, high)
            } else {
                fallback
            }
        };
        Self {
            rooms_width: width(self.rooms_width, ROOMS_MIN, ROOMS_MAX, ROOM_COLUMN),
            call_chat_width: self
                .call_chat_width
                .filter(|value| value.is_finite())
                .map(|value| value.clamp(CALL_CHAT_MIN, CALL_CHAT_MAX)),
            rooms_hidden: self.rooms_hidden,
        }
    }
}

/// The room list is open over the chat where it has no column of its own. Not saved: it is
/// a peek, closed by picking a room.
#[derive(Resource, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct RoomsDrawer(pub bool);

/// What the layout needs from the user's choices: the saved prefs, the drawer, and whether a
/// room is open (with none, the room list always shows, or the window would be empty).
#[must_use]
pub const fn panel_sizes(prefs: &PanelPrefs, drawer: RoomsDrawer, room_open: bool) -> PanelSizes {
    PanelSizes {
        rooms_width: prefs.rooms_width,
        call_chat_width: prefs.call_chat_width,
        rooms_hidden: prefs.rooms_hidden && room_open,
        drawer: drawer.0 || !room_open,
    }
}

/// Which gap is being dragged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Divider {
    /// Right of the room list: sets its width.
    Rooms,
    /// Left of the call's chat: sets its width.
    Chat,
}

/// The gap being dragged, while the left button is held on it.
#[derive(Resource, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DividerDrag(pub Option<Divider>);

/// The gap under the cursor, if any, given where the layout put the gaps.
#[must_use]
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
pub fn divider_at(cursor: Vec2, rooms: Option<Rect>, chat: Option<Rect>) -> Option<Divider> {
    let grabs = |gap: Option<Rect>| {
        gap.is_some_and(|gap| {
            let wide = Rect::from_corners(
                gap.min - Vec2::new(GRAB_SLACK, 0.0),
                gap.max + Vec2::new(GRAB_SLACK, 0.0),
            );
            wide.contains(cursor)
        })
    };
    if grabs(rooms) {
        Some(Divider::Rooms)
    } else if grabs(chat) {
        Some(Divider::Chat)
    } else {
        None
    }
}

/// The prefs after dragging `divider` to the cursor's x in a window `window_width` wide: the
/// gap's middle follows the cursor. Widths stay inside their bounds; the layout fits them to
/// the window.
#[must_use]
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
pub fn dragged(
    prefs: PanelPrefs,
    divider: Divider,
    cursor_x: f32,
    window_width: f32,
) -> PanelPrefs {
    let half_gap = ISLAND_GAP / 2.0;
    match divider {
        Divider::Rooms => PanelPrefs {
            rooms_width: (cursor_x - ISLAND_MARGIN - half_gap)
                .clamp(ROOMS_MIN, ROOMS_MAX)
                .round(),
            ..prefs
        },
        Divider::Chat => PanelPrefs {
            call_chat_width: Some(
                (window_width - ISLAND_MARGIN - cursor_x - half_gap)
                    .clamp(CALL_CHAT_MIN, CALL_CHAT_MAX)
                    .round(),
            ),
            ..prefs
        },
    }
}

/// What the sidebar button or Ctrl+Shift+B does: hide or show the room list's column, or
/// where it has none, open or close it over the chat.
pub const fn toggle_rooms(prefs: &mut PanelPrefs, drawer: &mut RoomsDrawer, rooms_fit: bool) {
    if rooms_fit {
        prefs.rooms_hidden = !prefs.rooms_hidden;
        drawer.0 = false;
    } else {
        drawer.0 = !drawer.0;
    }
}

/// Where the prefs are saved: a file natively, a `localStorage` key in the browser. Without
/// one (tests, previews) they live only until the app closes.
#[derive(Resource, Debug, Default, Clone)]
pub struct PanelPrefsFile(pub Option<PathBuf>);

/// Asks for the room list to be hidden or shown, as the header's button does.
#[derive(Message, Debug, Default, Clone, Copy)]
pub struct ToggleRoomsRequested;

/// The prefs read from `bytes`, or the defaults when they cannot be read.
#[must_use]
pub fn parse_prefs(bytes: &[u8]) -> PanelPrefs {
    serde_json::from_slice::<PanelPrefs>(bytes).map_or_else(
        |error| {
            tracing::warn!(%error, "panel sizes unreadable; using the defaults");
            PanelPrefs::default()
        },
        PanelPrefs::sanitised,
    )
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn load_prefs(file: Res<PanelPrefsFile>, mut prefs: ResMut<PanelPrefs>) {
    let Some(path) = &file.0 else {
        return;
    };
    match crate::platform::read_session_meta(path) {
        Ok(Some(bytes)) => *prefs = parse_prefs(&bytes),
        Ok(None) => {}
        Err(error) => tracing::warn!(%error, "could not read the panel sizes"),
    }
}

/// Writes the prefs when they changed and no drag is under way. The first run only notes
/// what was loaded.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn save_prefs(
    file: Res<PanelPrefsFile>,
    prefs: Res<PanelPrefs>,
    drag: Res<DividerDrag>,
    mut saved: Local<Option<PanelPrefs>>,
) {
    if drag.0.is_some() || saved.as_ref() == Some(&*prefs) {
        return;
    }
    let first = saved.is_none();
    *saved = Some(*prefs);
    if first {
        return;
    }
    let Some(path) = &file.0 else {
        return;
    };
    let written = serde_json::to_vec_pretty(&*prefs)
        .map_err(std::io::Error::other)
        .and_then(|json| crate::platform::write_session_meta(path, &json));
    match written {
        Ok(()) => tracing::debug!(?prefs, "saved panel sizes"),
        Err(error) => tracing::warn!(%error, "could not save the panel sizes"),
    }
}

fn ctrl_shift(keys: &ButtonInput<KeyCode>) -> bool {
    keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight])
        && keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight])
}

/// Ctrl+Shift+B, or the header's button.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn toggle_on_request(
    keys: Option<Res<ButtonInput<KeyCode>>>,
    mut requests: MessageReader<ToggleRoomsRequested>,
    placed: Res<PlacedChat>,
    mut prefs: ResMut<PanelPrefs>,
    mut drawer: ResMut<RoomsDrawer>,
) {
    let keyed = keys.is_some_and(|keys| ctrl_shift(&keys) && keys.just_pressed(ROOMS_KEY));
    // Two requests in a frame would cancel out; one press is one toggle.
    let asked = requests.read().count() > 0;
    if !(keyed || asked) {
        return;
    }
    let (mut next_prefs, mut next_drawer) = (*prefs, *drawer);
    toggle_rooms(&mut next_prefs, &mut next_drawer, placed.0.rooms_fit);
    prefs.set_if_neq(next_prefs);
    drawer.set_if_neq(next_drawer);
    tracing::debug!(
        hidden = next_prefs.rooms_hidden,
        drawer = next_drawer.0,
        "room list toggled"
    );
}

/// Picking a room closes the room list opened over the chat.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn close_drawer_on_open(open: Res<RoomOpenState>, mut drawer: ResMut<RoomsDrawer>) {
    if open.is_changed()
        && !open.is_added()
        && matches!(
            *open,
            RoomOpenState::Opening { .. } | RoomOpenState::Open(_)
        )
    {
        drawer.set_if_neq(RoomsDrawer(false));
    }
}

/// Drags the gaps, and shows the resize cursor over them.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn drag_dividers(
    buttons: Option<Res<ButtonInput<MouseButton>>>,
    window: Option<Single<(Entity, &Window), With<PrimaryWindow>>>,
    placed: Res<PlacedChat>,
    mut prefs: ResMut<PanelPrefs>,
    mut drag: ResMut<DividerDrag>,
    mut commands: Commands,
    mut resize_cursor: Local<bool>,
) {
    let (Some(buttons), Some(window)) = (buttons, window) else {
        return;
    };
    let (entity, window) = *window;
    let cursor = window.cursor_position();
    let over =
        cursor.and_then(|cursor| divider_at(cursor, placed.0.rooms_divider, placed.0.chat_divider));
    if buttons.just_pressed(MouseButton::Left) && over.is_some() {
        drag.0 = over;
    }
    if !buttons.pressed(MouseButton::Left) && drag.0.is_some() {
        drag.0 = None;
    }
    if let (Some(divider), Some(cursor)) = (drag.0, cursor) {
        prefs.set_if_neq(dragged(*prefs, divider, cursor.x, window.width()));
    }
    let wanted = drag.0.is_some() || over.is_some();
    if wanted != *resize_cursor {
        *resize_cursor = wanted;
        let icon = if wanted {
            SystemCursorIcon::ColResize
        } else {
            SystemCursorIcon::Default
        };
        commands.entity(entity).insert(CursorIcon::System(icon));
    }
}

/// The gaps' drags, the room list's toggle and saving the sizes. Logic only, so headless
/// tests can add it; with no window nothing is dragged.
#[derive(Debug, Default, Clone, Copy)]
pub struct PanelSizesPlugin;

impl Plugin for PanelSizesPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<PanelPrefs>()
            .init_resource::<PanelPrefsFile>()
            .init_resource::<RoomsDrawer>()
            .init_resource::<DividerDrag>()
            .init_resource::<PlacedChat>()
            .init_resource::<RoomOpenState>()
            .add_message::<ToggleRoomsRequested>()
            .add_systems(Startup, load_prefs)
            .add_systems(
                Update,
                (
                    drag_dividers,
                    toggle_on_request,
                    close_drawer_on_open,
                    save_prefs,
                )
                    .chain(),
            );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gap_right_of_the_rooms_grabs_with_a_little_slack() {
        let gap = Rect::new(330.0, 12.0, 340.0, 1068.0);
        assert_eq!(
            divider_at(Vec2::new(335.0, 500.0), Some(gap), None),
            Some(Divider::Rooms)
        );
        assert_eq!(
            divider_at(Vec2::new(328.0, 500.0), Some(gap), None),
            Some(Divider::Rooms)
        );
        assert_eq!(divider_at(Vec2::new(320.0, 500.0), Some(gap), None), None);
        assert_eq!(divider_at(Vec2::new(335.0, 1075.0), Some(gap), None), None);
        assert_eq!(
            divider_at(Vec2::new(335.0, 500.0), None, Some(gap)),
            Some(Divider::Chat)
        );
        assert_eq!(divider_at(Vec2::new(335.0, 500.0), None, None), None);
    }

    #[test]
    fn dragging_the_rooms_gap_puts_its_middle_under_the_cursor() {
        let prefs = dragged(PanelPrefs::default(), Divider::Rooms, 417.0, 1920.0);
        assert!(
            (prefs.rooms_width - 400.0).abs() < f32::EPSILON,
            "{prefs:?}"
        );
        let narrow = dragged(PanelPrefs::default(), Divider::Rooms, 0.0, 1920.0);
        assert!((narrow.rooms_width - ROOMS_MIN).abs() < f32::EPSILON);
        let wide = dragged(PanelPrefs::default(), Divider::Rooms, 1900.0, 1920.0);
        assert!((wide.rooms_width - ROOMS_MAX).abs() < f32::EPSILON);
    }

    #[test]
    fn dragging_the_chat_gap_sets_the_width_right_of_the_cursor() {
        let prefs = dragged(PanelPrefs::default(), Divider::Chat, 1403.0, 1920.0);
        assert_eq!(prefs.call_chat_width, Some(500.0));
        assert!((prefs.rooms_width - ROOM_COLUMN).abs() < f32::EPSILON);
        let wide = dragged(PanelPrefs::default(), Divider::Chat, 0.0, 1920.0);
        assert_eq!(wide.call_chat_width, Some(CALL_CHAT_MAX));
    }

    #[test]
    fn the_toggle_hides_the_column_or_opens_the_drawer_where_there_is_none() {
        let (mut prefs, mut drawer) = (PanelPrefs::default(), RoomsDrawer(false));
        toggle_rooms(&mut prefs, &mut drawer, true);
        assert!(prefs.rooms_hidden && !drawer.0);
        toggle_rooms(&mut prefs, &mut drawer, true);
        assert!(!prefs.rooms_hidden);
        toggle_rooms(&mut prefs, &mut drawer, false);
        assert!(
            drawer.0 && !prefs.rooms_hidden,
            "narrow: the drawer, not the saved choice"
        );
        toggle_rooms(&mut prefs, &mut drawer, false);
        assert!(!drawer.0);
    }

    #[test]
    fn with_no_room_open_the_room_list_always_shows() {
        let prefs = PanelPrefs {
            rooms_hidden: true,
            ..PanelPrefs::default()
        };
        let sizes = panel_sizes(&prefs, RoomsDrawer(false), false);
        assert!(!sizes.rooms_hidden && sizes.drawer);
        let sizes = panel_sizes(&prefs, RoomsDrawer(false), true);
        assert!(sizes.rooms_hidden && !sizes.drawer);
    }

    #[test]
    fn saved_prefs_round_trip_and_bad_ones_fall_back() {
        let prefs = PanelPrefs {
            rooms_width: 400.0,
            call_chat_width: Some(450.0),
            rooms_hidden: true,
        };
        let json = serde_json::to_vec(&prefs).unwrap_or_default();
        assert_eq!(parse_prefs(&json), prefs);
        assert_eq!(parse_prefs(b"not json"), PanelPrefs::default());
        assert_eq!(
            parse_prefs(br#"{"rooms_width": 99999, "call_chat_width": 1}"#),
            PanelPrefs {
                rooms_width: ROOMS_MAX,
                call_chat_width: Some(CALL_CHAT_MIN),
                rooms_hidden: false,
            }
        );
        assert_eq!(
            parse_prefs(b"{}"),
            PanelPrefs::default(),
            "missing fields take defaults"
        );
    }

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins(PanelSizesPlugin)
            .init_resource::<ButtonInput<KeyCode>>();
        app.update();
        app
    }

    #[test]
    fn ctrl_shift_b_hides_and_shows_the_room_list() {
        let mut app = app();
        let press = |app: &mut App| {
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.press(KeyCode::ControlLeft);
            keys.press(KeyCode::ShiftLeft);
            keys.press(ROOMS_KEY);
        };
        let release = |app: &mut App| {
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .clear();
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .release_all();
        };
        press(&mut app);
        app.update();
        assert!(app.world().resource::<PanelPrefs>().rooms_hidden);
        release(&mut app);
        app.update();
        assert!(
            app.world().resource::<PanelPrefs>().rooms_hidden,
            "held, not toggled again"
        );
        press(&mut app);
        app.update();
        assert!(!app.world().resource::<PanelPrefs>().rooms_hidden);
    }

    #[test]
    fn the_header_button_opens_the_drawer_where_the_rooms_have_no_column() {
        let mut app = app();
        app.world_mut().resource_mut::<PlacedChat>().0.rooms_fit = false;
        app.world_mut().write_message(ToggleRoomsRequested);
        app.update();
        assert!(app.world().resource::<RoomsDrawer>().0);
        assert!(!app.world().resource::<PanelPrefs>().rooms_hidden);
    }

    #[test]
    fn opening_a_room_closes_the_drawer() {
        let mut app = app();
        app.world_mut().resource_mut::<RoomsDrawer>().0 = true;
        app.update();
        assert!(
            app.world().resource::<RoomsDrawer>().0,
            "nothing opened yet"
        );
        *app.world_mut().resource_mut::<RoomOpenState>() = RoomOpenState::Opening {
            room_id: "!a:example.org".to_owned(),
        };
        app.update();
        assert!(!app.world().resource::<RoomsDrawer>().0);
    }
}
