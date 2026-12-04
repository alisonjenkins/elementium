//! Notifications for new messages in rooms the user is not reading.
//!
//! The homeserver already decides which events notify: its push rules cover mentions, direct
//! messages, keywords and muted rooms. So the room list's unread counts are the signal. When a
//! room's count goes up, and the user is not reading that room in a focused window,
//! [`NotificationPlugin`] writes a [`ShowNotification`]. The first list after sign-in only sets
//! the baseline, so start-up does not replay rooms that were already unread.
//!
//! The settings screen's [`NotificationPrefs`] turns them off.
//!
//! Showing them is the platform's job: [`DesktopNotificationsPlugin`] on desktop.

#[cfg(not(target_arch = "wasm32"))]
mod desktop;

use std::collections::HashMap;

use bevy::prelude::*;
use bevy::window::Window;
use elementium_client::{Membership, RoomKind, RoomSummary, UnreadCounts};

use crate::client_bridge::{AuthState, BridgeSet, RoomOpenState, RoomsState};
use crate::settings::sections::notifications::NotificationPrefs;

#[cfg(not(target_arch = "wasm32"))]
pub use desktop::DesktopNotificationsPlugin;

/// The body when someone mentions the user.
pub const MENTIONED: &str = "Mentioned you";
/// The body when the user is invited to a room.
pub const INVITED: &str = "Invited you";
/// The body for one unread message.
pub const ONE_MESSAGE: &str = "New message";

/// One notification to show.
#[derive(Message, Debug, Clone, PartialEq, Eq)]
pub struct ShowNotification {
    /// The room to open when the notification is clicked.
    pub room_id: String,
    pub title: String,
    pub body: String,
}

/// Someone mentioned the user in `room_id`, a room they are not reading. Written whether or not
/// desktop notifications are on, for anything else that reacts to a mention (the mention sound).
#[derive(Message, Debug, Clone, PartialEq, Eq)]
pub struct Mentioned {
    pub room_id: String,
}

/// What a room looked like the last time the list changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Seen {
    unread: UnreadCounts,
    membership: Membership,
}

impl Seen {
    const fn of(room: &RoomSummary) -> Self {
        Self {
            unread: room.unread,
            membership: room.membership,
        }
    }
}

/// The rooms as last seen, to tell what is new.
#[derive(Resource, Debug, Default)]
pub struct NotificationWatch {
    seen: HashMap<String, Seen>,
    /// The list has loaded once since sign-in, so the baseline is set.
    primed: bool,
}

/// The body for `room`, given how it looked `before`; `None` when nothing new needs one.
fn notice(before: Option<Seen>, room: &RoomSummary) -> Option<String> {
    if matches!(room.kind, RoomKind::Space { .. }) {
        return None;
    }
    match room.membership {
        Membership::Invited => {
            let was_invited = before.is_some_and(|seen| seen.membership == Membership::Invited);
            (!was_invited).then(|| INVITED.to_owned())
        }
        Membership::Left => None,
        Membership::Joined => {
            let earlier = before
                .filter(|seen| seen.membership == Membership::Joined)
                .map(|seen| seen.unread)
                .unwrap_or_default();
            let now = room.unread;
            if now.highlights > earlier.highlights {
                Some(MENTIONED.to_owned())
            } else if now.notifications > earlier.notifications {
                Some(unread_line(now.notifications))
            } else {
                None
            }
        }
    }
}

/// "New message", or how many are unread.
#[must_use]
pub fn unread_line(count: u64) -> String {
    if count == 1 {
        ONE_MESSAGE.to_owned()
    } else {
        format!("{count} unread messages")
    }
}

/// Watches the room list. No rendering, no platform calls.
#[derive(Debug, Default, Clone, Copy)]
pub struct NotificationPlugin;

impl Plugin for NotificationPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<ShowNotification>()
            .add_message::<Mentioned>()
            .init_resource::<NotificationWatch>()
            .add_systems(Update, watch_rooms.after(BridgeSet));
    }
}

/// The room the user is reading: open, in a window that has focus. Without a window there is
/// no one reading.
fn reading<'a>(open: &'a RoomOpenState, windows: &Query<&Window>) -> Option<&'a str> {
    if !windows.iter().any(|window| window.focused) {
        return None;
    }
    match open {
        RoomOpenState::Open(room) => Some(room.room_id.as_str()),
        RoomOpenState::Invited { room_id } => Some(room_id.as_str()),
        RoomOpenState::Idle | RoomOpenState::Opening { .. } | RoomOpenState::Failed { .. } => None,
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn watch_rooms(
    auth: Res<AuthState>,
    rooms: Res<RoomsState>,
    open: Res<RoomOpenState>,
    windows: Query<&Window>,
    prefs: Option<Res<NotificationPrefs>>,
    mut watch: ResMut<NotificationWatch>,
    (mut shows, mut mentions): (MessageWriter<ShowNotification>, MessageWriter<Mentioned>),
) {
    // Turned off in settings: the rooms are still watched, so turning it back on does not
    // replay what came in meanwhile.
    let enabled = prefs.is_none_or(|prefs| prefs.desktop);
    if !matches!(*auth, AuthState::SignedIn(_)) {
        if watch.primed || !watch.seen.is_empty() {
            *watch = NotificationWatch::default();
        }
        return;
    }
    if !rooms.loaded || !rooms.is_changed() {
        return;
    }
    let reading = reading(&open, &windows);
    let primed = watch.primed;
    let mut seen = HashMap::with_capacity(rooms.rooms.len());
    for room in &rooms.rooms {
        let before = watch.seen.get(&room.room_id).copied();
        if primed
            && reading != Some(room.room_id.as_str())
            && let Some(body) = notice(before, room)
        {
            if body == MENTIONED {
                mentions.write(Mentioned {
                    room_id: room.room_id.clone(),
                });
            }
            if enabled {
                tracing::debug!(room_id = %room.room_id, %body, "notifying");
                shows.write(ShowNotification {
                    room_id: room.room_id.clone(),
                    title: room.display_name.clone(),
                    body,
                });
            }
        }
        seen.insert(room.room_id.clone(), Seen::of(room));
    }
    watch.seen = seen;
    watch.primed = true;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn joined(notifications: u64, highlights: u64) -> RoomSummary {
        RoomSummary {
            call: Vec::new(),
            avatar: None,
            room_id: "!r:example.org".to_owned(),
            display_name: "General".to_owned(),
            encrypted: true,
            unread: UnreadCounts {
                messages: 0,
                notifications,
                highlights,
            },
            membership: Membership::Joined,
            kind: RoomKind::Room,
        }
    }

    #[test]
    fn a_rising_count_notifies_and_a_steady_or_falling_one_does_not() {
        let before = Some(Seen::of(&joined(1, 0)));
        assert_eq!(notice(before, &joined(3, 0)), Some(unread_line(3)));
        assert_eq!(notice(before, &joined(1, 0)), None);
        assert_eq!(notice(before, &joined(0, 0)), None);
        assert_eq!(notice(None, &joined(1, 0)), Some(ONE_MESSAGE.to_owned()));
    }

    #[test]
    fn a_mention_wins_over_the_count() {
        let before = Some(Seen::of(&joined(1, 0)));
        assert_eq!(notice(before, &joined(2, 1)), Some(MENTIONED.to_owned()));
    }

    #[test]
    fn an_invite_notifies_once_and_spaces_never() {
        let invited = RoomSummary {
            membership: Membership::Invited,
            ..joined(0, 0)
        };
        assert_eq!(notice(None, &invited), Some(INVITED.to_owned()));
        assert_eq!(notice(Some(Seen::of(&invited)), &invited), None);
        let space = RoomSummary {
            kind: RoomKind::Space {
                children: Vec::new(),
            },
            ..joined(5, 1)
        };
        assert_eq!(notice(None, &space), None);
    }

    #[test]
    fn joining_an_invite_with_messages_waiting_notifies() {
        let invited = RoomSummary {
            membership: Membership::Invited,
            ..joined(0, 0)
        };
        assert_eq!(
            notice(Some(Seen::of(&invited)), &joined(2, 0)),
            Some(unread_line(2))
        );
    }
}
