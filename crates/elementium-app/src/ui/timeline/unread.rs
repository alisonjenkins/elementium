//! Where the "New messages" line goes in the open room, Slack style.
//!
//! When a room opens, the SDK's read marker (the `m.fully_read` point, which this client moves
//! forward with every read receipt) says where the user stopped reading. That point is kept
//! for as long as the room stays open, so the line does not jump away the moment the room is
//! marked read. The first message from someone else after it gets the line, and the panel
//! counts how many came in since.
//!
//! While the window is in the background the user reads nothing, so when it loses focus with
//! no line showing, the line moves to the newest message: what arrives meanwhile shows up as
//! new when they come back.
//!
//! [`anchor_at_open`] and [`mark_unread`] are plain functions; [`UnreadDivider`] is the state
//! and [`track_divider`] keeps it, driven by the timeline changing and by focus changes.

use std::collections::HashSet;

use bevy::prelude::*;
use bevy::window::Window;
use elementium_client::{EventItem, EventRef, ItemBody, TimelineItem};

use super::{RowKind, TimelineRow};
use crate::client_bridge::{RoomsState, TimelineState};

/// Where the user had read up to when the open room's line was placed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Anchor {
    /// The room's timeline has not loaded yet.
    #[default]
    Pending,
    /// Everything after this event is new.
    After(String),
    /// The point lies above what is loaded: every loaded message from someone else is new.
    Top,
    /// No read point is known and nothing is unread: no line, until a read marker shows up.
    Unknown,
}

/// The open room's "New messages" line.
#[derive(Resource, Debug, Clone, Default, PartialEq, Eq)]
pub struct UnreadDivider {
    /// The room the anchor belongs to; another room starts again from [`Anchor::Pending`].
    pub room_id: Option<String>,
    pub anchor: Anchor,
}

fn remote_id(event: &EventItem) -> Option<&str> {
    match &event.event_ref {
        EventRef::Remote { event_id } => Some(event_id),
        EventRef::LocalEcho { .. } => None,
    }
}

/// Sent by this account: its own messages are never new to it.
const fn is_own(event: &EventItem) -> bool {
    event.send_state.is_some()
}

/// The anchor for a room that just loaded `items`, which had `unread_messages` unread.
#[must_use]
pub fn anchor_at_open(items: &[TimelineItem], unread_messages: u64) -> Anchor {
    if let Some(at) = items
        .iter()
        .position(|item| matches!(item.body, ItemBody::ReadMarker))
    {
        return items
            .iter()
            .take(at)
            .rev()
            .find_map(|item| match &item.body {
                ItemBody::Event(event) => remote_id(event),
                _ => None,
            })
            .map_or(Anchor::Top, |id| Anchor::After(id.to_owned()));
    }
    if unread_messages > 0 {
        Anchor::Top
    } else {
        Anchor::Unknown
    }
}

/// The newest event the homeserver has, as an anchor: nothing loaded is new after it.
fn after_latest(items: &[TimelineItem]) -> Anchor {
    items
        .iter()
        .rev()
        .find_map(|item| match &item.body {
            ItemBody::Event(event) => remote_id(event),
            _ => None,
        })
        .map_or(Anchor::Unknown, |id| Anchor::After(id.to_owned()))
}

/// The ids of the items after `anchor` that someone else sent: the new ones.
fn new_item_ids<'a>(items: &'a [TimelineItem], anchor: &Anchor) -> HashSet<&'a str> {
    let start = match anchor {
        Anchor::Pending | Anchor::Unknown => return HashSet::new(),
        Anchor::Top => 0,
        Anchor::After(id) => {
            let Some(at) = items.iter().position(
                |item| matches!(&item.body, ItemBody::Event(event) if remote_id(event) == Some(id)),
            ) else {
                // The anchor is no longer loaded (the timeline was reset): no line.
                return HashSet::new();
            };
            at.saturating_add(1)
        }
    };
    items
        .iter()
        .skip(start)
        .filter(|item| matches!(&item.body, ItemBody::Event(event) if !is_own(event)))
        .map(|item| item.id.as_str())
        .collect()
}

/// Mark the first new row of `rows` (made from `items`) with the line, and return how many
/// new messages there are from it on.
pub fn mark_unread(rows: &mut [TimelineRow], items: &[TimelineItem], anchor: &Anchor) -> usize {
    let new = new_item_ids(items, anchor);
    let mut count = 0_usize;
    let mut marked = false;
    for row in rows.iter_mut() {
        row.first_unread = false;
        if !new.contains(row.id.as_str()) {
            continue;
        }
        if !marked {
            row.first_unread = true;
            marked = true;
        }
        if row.kind == RowKind::Message {
            count = count.saturating_add(1);
        }
    }
    count
}

/// Whether the line would show anywhere in `items`.
fn shows(items: &[TimelineItem], anchor: &Anchor) -> bool {
    !new_item_ids(items, anchor).is_empty()
}

/// Keeps [`UnreadDivider`]. Runs when the timeline changes or a window's focus does.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
pub fn track_divider(
    timeline: Res<TimelineState>,
    rooms: Res<RoomsState>,
    windows: Query<&Window>,
    mut was_focused: Local<Option<bool>>,
    mut divider: ResMut<UnreadDivider>,
) {
    let focused = windows.is_empty() || windows.iter().any(|window| window.focused);
    let focus_lost = was_focused.replace(focused) == Some(true) && !focused;
    if !timeline.is_changed() && !focus_lost {
        return;
    }
    if divider.room_id != timeline.room_id {
        let wanted = UnreadDivider {
            room_id: timeline.room_id.clone(),
            anchor: Anchor::Pending,
        };
        *divider = wanted;
    }
    if divider.room_id.is_none() || !timeline.synced {
        return;
    }
    let anchor = match &divider.anchor {
        Anchor::Pending => {
            let unread = rooms
                .rooms
                .iter()
                .find(|room| Some(&room.room_id) == divider.room_id.as_ref())
                .map_or(0, |room| {
                    room.unread.messages.max(room.unread.notifications)
                });
            anchor_at_open(&timeline.items, unread)
        }
        Anchor::Unknown => match anchor_at_open(&timeline.items, 0) {
            Anchor::After(id) => Anchor::After(id),
            _ => Anchor::Unknown,
        },
        kept => kept.clone(),
    };
    let anchor = if focus_lost && !shows(&timeline.items, &anchor) {
        after_latest(&timeline.items)
    } else {
        anchor
    };
    if divider.anchor != anchor {
        divider.anchor = anchor;
    }
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, clippy::expect_used)]
mod tests {
    use elementium_client::{
        Decryption, EventItem, EventRef, ItemBody, ItemContent, SendState, Sender, TimelineItem,
    };

    use super::*;
    use crate::ui::timeline::rows;

    fn said(id: &str, mine: bool) -> TimelineItem {
        TimelineItem {
            id: format!("item-{id}"),
            body: ItemBody::Event(Box::new(EventItem {
                event_ref: EventRef::Remote {
                    event_id: id.to_owned(),
                },
                sender: Sender {
                    user_id: if mine { "@me:x" } else { "@ada:x" }.to_owned(),
                    display_name: None,
                    avatar: None,
                },
                timestamp_ms: 0,
                content: ItemContent::Text {
                    body: format!("text {id}"),
                },
                decryption: Decryption::Plain,
                send_state: mine.then_some(SendState::Sent),
                thread_root: None,
                thread_replies: 0,
                in_reply_to: None,
                reactions: Vec::new(),
                edited: false,
                highlighted: false,
            })),
        }
    }

    fn marker() -> TimelineItem {
        TimelineItem {
            id: "marker".to_owned(),
            body: ItemBody::ReadMarker,
        }
    }

    fn lined(items: &[TimelineItem], anchor: &Anchor) -> (Vec<String>, usize) {
        let mut rows = rows(items);
        let count = mark_unread(&mut rows, items, anchor);
        let first = rows
            .iter()
            .filter(|row| row.first_unread)
            .map(|row| row.id.clone())
            .collect();
        (first, count)
    }

    #[test]
    fn the_read_marker_sets_the_anchor_on_the_event_before_it() {
        let items = [said("$1", false), marker(), said("$2", false)];
        assert_eq!(anchor_at_open(&items, 1), Anchor::After("$1".to_owned()));
    }

    #[test]
    fn a_read_marker_above_every_event_makes_everything_new() {
        let items = [marker(), said("$1", false)];
        assert_eq!(anchor_at_open(&items, 1), Anchor::Top);
    }

    #[test]
    fn no_read_marker_means_everything_loaded_is_new_only_when_the_room_was_unread() {
        let items = [said("$1", false), said("$2", false)];
        assert_eq!(anchor_at_open(&items, 4), Anchor::Top);
        assert_eq!(anchor_at_open(&items, 0), Anchor::Unknown);
    }

    #[test]
    fn the_line_goes_on_the_first_message_from_someone_else_after_the_anchor() {
        let items = [
            said("$1", false),
            said("$2", true),
            said("$3", false),
            said("$4", false),
        ];
        let (first, count) = lined(&items, &Anchor::After("$1".to_owned()));
        assert_eq!(first, vec!["item-$3".to_owned()]);
        assert_eq!(count, 2, "own messages are not counted as new");
    }

    #[test]
    fn no_line_when_nothing_came_after_the_anchor() {
        let items = [said("$1", false), said("$2", true)];
        assert_eq!(lined(&items, &Anchor::After("$1".to_owned())).1, 0);
        assert_eq!(lined(&items, &Anchor::After("$2".to_owned())).0.len(), 0);
        assert_eq!(lined(&items, &Anchor::Unknown).0.len(), 0);
        assert_eq!(lined(&items, &Anchor::Pending).0.len(), 0);
    }

    #[test]
    fn a_top_anchor_lines_the_first_message_from_someone_else() {
        let items = [said("$1", true), said("$2", false)];
        assert_eq!(lined(&items, &Anchor::Top), (vec!["item-$2".to_owned()], 1));
    }

    #[test]
    fn an_anchor_no_longer_loaded_shows_no_line() {
        let items = [said("$5", false)];
        assert_eq!(lined(&items, &Anchor::After("$1".to_owned())).0.len(), 0);
    }

    #[test]
    fn a_message_that_mentions_the_user_is_lit_unless_they_sent_it() {
        let mut theirs = said("$1", false);
        let mut mine = said("$2", true);
        for item in [&mut theirs, &mut mine] {
            if let ItemBody::Event(event) = &mut item.body {
                event.highlighted = true;
            }
        }
        let rows = rows(&[theirs, mine, said("$3", false)]);
        let lit: Vec<bool> = rows.iter().map(|row| row.mentions_me).collect();
        assert_eq!(lit, vec![true, false, false]);
    }

    fn app() -> App {
        let mut app = App::new();
        app.init_resource::<TimelineState>()
            .init_resource::<RoomsState>()
            .init_resource::<UnreadDivider>()
            .add_systems(Update, track_divider);
        app
    }

    fn open(app: &mut App, items: Vec<TimelineItem>) {
        let mut timeline = app.world_mut().resource_mut::<TimelineState>();
        timeline.room_id = Some("!r:x".to_owned());
        timeline.items = items;
        timeline.synced = true;
    }

    #[test]
    fn the_anchor_is_kept_while_the_read_marker_moves_on() {
        let mut app = app();
        open(
            &mut app,
            vec![said("$1", false), marker(), said("$2", false)],
        );
        app.update();
        // The room is marked read: the SDK moves its marker to the end.
        app.world_mut().resource_mut::<TimelineState>().items =
            vec![said("$1", false), said("$2", false), marker()];
        app.update();
        assert_eq!(
            app.world().resource::<UnreadDivider>().anchor,
            Anchor::After("$1".to_owned())
        );
    }

    #[test]
    fn another_room_starts_again() {
        let mut app = app();
        open(
            &mut app,
            vec![said("$1", false), marker(), said("$2", false)],
        );
        app.update();
        let mut timeline = app.world_mut().resource_mut::<TimelineState>();
        timeline.room_id = Some("!other:x".to_owned());
        timeline.items = vec![said("$9", false), marker()];
        app.update();
        let divider = app.world().resource::<UnreadDivider>();
        assert_eq!(divider.room_id.as_deref(), Some("!other:x"));
        assert_eq!(divider.anchor, Anchor::After("$9".to_owned()));
    }

    #[test]
    fn messages_that_arrive_while_the_window_is_in_the_background_are_new() {
        let mut app = app();
        let window = app.world_mut().spawn(Window::default()).id();
        open(&mut app, vec![said("$1", false), marker()]);
        app.update();
        app.world_mut()
            .get_mut::<Window>(window)
            .expect("window")
            .focused = false;
        app.update();
        assert_eq!(
            app.world().resource::<UnreadDivider>().anchor,
            Anchor::After("$1".to_owned())
        );
        app.world_mut()
            .resource_mut::<TimelineState>()
            .items
            .push(said("$2", false));
        app.update();
        let items = app.world().resource::<TimelineState>().items.clone();
        let anchor = app.world().resource::<UnreadDivider>().anchor.clone();
        assert_eq!(lined(&items, &anchor), (vec!["item-$2".to_owned()], 1));
    }

    #[test]
    fn leaving_the_window_keeps_a_line_that_is_already_showing() {
        let mut app = app();
        let window = app.world_mut().spawn(Window::default()).id();
        open(
            &mut app,
            vec![said("$1", false), marker(), said("$2", false)],
        );
        app.update();
        app.world_mut()
            .get_mut::<Window>(window)
            .expect("window")
            .focused = false;
        app.update();
        assert_eq!(
            app.world().resource::<UnreadDivider>().anchor,
            Anchor::After("$1".to_owned())
        );
    }
}
