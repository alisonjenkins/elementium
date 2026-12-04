//! The timeline panel (T080): who said what, when, for the open room, newest at the bottom.
//!
//! [`rows`] and [`view_model`] turn the client's items into plain text rows, with no Bevy in
//! them, so tests read what the user would read. [`TimelineLogicPlugin`] keeps the
//! [`TimelineView`] resource current; [`TimelineViewPlugin`] draws it on a texture-backed
//! panel.

mod arrive;
mod history;
mod unread;
mod view;

use std::collections::HashSet;
use std::hash::BuildHasher;

use bevy::prelude::*;
use elementium_client::{
    CallIntent, Decryption, EventItem, EventRef, HistoryVisibility, ItemBody, ItemContent,
    JoinRule, Media, MemberChange, NameChange, Reaction, ReplyQuote, RoomChange, SendState, Sender,
    TimelineItem,
};

use crate::client_bridge::{BridgeSet, RoomOpenState, RoomsState, ThreadState, TimelineState};

pub use unread::{Anchor, UnreadDivider, anchor_at_open, mark_unread};
pub use view::{
    LINK_TEXT, MENTION_ROW, MentionTint, MessageLink, MessageRow, OpenFolds, ReplyQuoteText,
    TimelineViewPlugin, UnreadLine, UnreadPill, UnreadPillText,
};

/// One line of the conversation.
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts about one row, each read on its own by the view"
)]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TimelineRow {
    /// The client's item id; stable while the item goes from local echo to sent.
    pub id: String,
    pub sender: String,
    /// The sender's picture in this room, once their profile is known.
    pub avatar: Option<Media>,
    /// `HH:MM`, UTC.
    pub time: String,
    pub body: String,
    /// "sending" or "not sent" for the user's own messages in flight; `None` otherwise.
    pub status: Option<&'static str>,
    /// The day this message opens, such as "Tuesday 14 November 2023" in UTC, when it is the
    /// first message after a date divider; `None` otherwise.
    pub day: Option<String>,
    /// The thread this message starts, when it has replies; `None` otherwise and inside a
    /// thread.
    pub thread: Option<ThreadLink>,
    /// The server's event id, which a reply names; `None` for a local echo.
    pub event_id: Option<String>,
    /// The message this one answers, such as "Alice: lunch?"; `None` when it is not a reply.
    pub quote: Option<String>,
    /// The reactions under the message, such as "👍 2", in the order each was first used.
    pub reactions: Vec<ReactionChip>,
    /// The sender changed the text after sending it.
    pub edited: bool,
    /// This account sent it as text and the server has it, so its text can be changed.
    pub editable: bool,
    /// This account sent it, the server has it and it is not deleted yet, so it can be
    /// deleted.
    pub deletable: bool,
    /// The picture or file the message carries, shown in place of its text.
    pub attachment: Option<Attachment>,
    /// A message, or a one-line notice about the room.
    pub kind: RowKind,
    /// Someone else's message that mentions the user: drawn lit, Slack style.
    pub mentions_me: bool,
    /// The first message the user has not read: the "New messages" line goes above it.
    pub first_unread: bool,
}

/// What a row is, which decides how it is drawn.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RowKind {
    /// Something someone said, under their name.
    #[default]
    Message,
    /// A membership or profile change: one muted line, no sender header.
    State,
    /// Someone started a call: one line, with Join while the call is going.
    Call,
    /// The room was created: a [`RowKind::State`] line that a run of setup changes after it is
    /// summed up by.
    Created,
}

impl RowKind {
    /// A one-line room notice, folded with others like it.
    #[must_use]
    pub const fn is_state(self) -> bool {
        matches!(self, Self::State | Self::Created)
    }
}

/// A picture or file in a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Attachment {
    /// A picture to show. The sizes are what the sender said, when they said.
    Image {
        /// Its file name, or the sender's caption when there is one.
        name: String,
        media: Media,
        width: Option<u32>,
        height: Option<u32>,
    },
    /// A file to name. Video and audio show as files until they can play.
    File {
        name: String,
        size: Option<u64>,
        media: Media,
    },
}

/// The largest box a picture is drawn in, in panel pixels.
pub const IMAGE_MAX: Vec2 = Vec2::new(480.0, 360.0);

/// The box a picture of `width` by `height` is drawn in: its own shape, scaled down to fit
/// [`IMAGE_MAX`], never up. A picture of unknown size gets the whole box.
#[must_use]
pub fn image_box(width: Option<u32>, height: Option<u32>) -> Vec2 {
    let (Some(width), Some(height)) = (width, height) else {
        return IMAGE_MAX;
    };
    if width == 0 || height == 0 {
        return IMAGE_MAX;
    }
    let side = |pixels: u32| f32::from(u16::try_from(pixels).unwrap_or(u16::MAX));
    let (width, height) = (side(width), side(height));
    let scale = (IMAGE_MAX.x / width).min(IMAGE_MAX.y / height).min(1.0);
    Vec2::new(width * scale, height * scale)
}

/// A file size the way people read it, such as "2.4 MB". Decimal units, as file managers use.
#[must_use]
pub fn format_size(bytes: u64) -> String {
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    #[allow(
        clippy::as_conversions,
        clippy::cast_precision_loss,
        reason = "a size label needs three figures"
    )]
    let mut value = bytes as f64 / 1000.0;
    let mut unit = "KB";
    for larger in ["MB", "GB", "TB"] {
        if value < 999.95 {
            break;
        }
        value /= 1000.0;
        unit = larger;
    }
    if value < 10.0 {
        format!("{value:.1} {unit}")
    } else {
        format!("{value:.0} {unit}")
    }
}

fn attachment(event: &EventItem) -> Option<Attachment> {
    if matches!(event.decryption, Decryption::UnableToDecrypt { .. }) {
        return None;
    }
    match &event.content {
        ItemContent::Image {
            body,
            media,
            width,
            height,
        } => Some(Attachment::Image {
            name: body.clone(),
            media: media.clone(),
            width: *width,
            height: *height,
        }),
        ItemContent::File { name, size, media } => Some(Attachment::File {
            name: name.clone(),
            size: *size,
            media: media.clone(),
        }),
        _ => None,
    }
}

/// One reaction key under a message, and how many people used it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReactionChip {
    pub key: String,
    /// Such as "👍 2".
    pub label: String,
    /// This account is one of them, so pressing the chip takes the reaction back.
    pub mine: bool,
}

impl From<&Reaction> for ReactionChip {
    fn from(reaction: &Reaction) -> Self {
        Self {
            key: reaction.key.clone(),
            label: format!("{} {}", reaction.key, reaction.count),
            mine: reaction.mine,
        }
    }
}

/// The way into a thread from its root: the root's event id and how many replies wait.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadLink {
    pub root: String,
    /// Such as "2 replies".
    pub label: String,
}

/// How many replies a thread has, in words.
#[must_use]
pub fn replies_label(count: u32) -> String {
    if count == 1 {
        "1 reply".to_owned()
    } else {
        format!("{count} replies")
    }
}

/// What the timeline panel shows.
#[derive(Resource, Debug, Default, PartialEq, Eq)]
pub struct TimelineView {
    /// The room's name; empty when no room is open.
    pub title: String,
    /// Oldest first.
    pub rows: Vec<TimelineRow>,
    /// Shown in place of the rows when there is something to say: loading, empty, failed.
    pub notice: Option<String>,
    /// The rows are one thread of the room, not the room's own timeline.
    pub in_thread: bool,
    /// The room is an invite: the panel offers to accept or decline it instead of rows.
    pub invite: bool,
    /// How many messages came in since the user last read the room, from the row marked
    /// [`TimelineRow::first_unread`] on; 0 when there is no "New messages" line.
    pub new_messages: usize,
}

/// The panel's heading: the room's name, or "Thread" while a thread is open.
#[must_use]
pub fn heading(view: &TimelineView) -> &str {
    if view.in_thread {
        "Thread"
    } else {
        &view.title
    }
}

/// Whether `row` opens a new run of messages, drawn with its sender's avatar and name.
/// Messages in a row from the same sender share one header, unless a new day falls between.
#[must_use]
pub fn starts_group(previous: Option<&TimelineRow>, row: &TimelineRow) -> bool {
    row.day.is_some()
        || previous.is_none_or(|previous| {
            previous.sender != row.sender || previous.kind != RowKind::Message
        })
}

const SECONDS_PER_MINUTE: u64 = 60;
const SECONDS_PER_HOUR: u64 = 3_600;
const HOURS_PER_DAY: u64 = 24;

/// `HH:MM` in UTC for a timestamp in milliseconds since the Unix epoch.
#[must_use]
pub fn format_time(timestamp_ms: u64) -> String {
    let seconds = timestamp_ms / 1_000;
    let hours = seconds / SECONDS_PER_HOUR % HOURS_PER_DAY;
    let minutes = seconds / SECONDS_PER_MINUTE % SECONDS_PER_MINUTE;
    format!("{hours:02}:{minutes:02}")
}

const MS_PER_DAY: u64 = 86_400_000;
const WEEKDAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];
const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// The day, such as "Tuesday 14 November 2023", in UTC for a timestamp in milliseconds since
/// the Unix epoch.
#[must_use]
#[allow(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    reason = "unsigned civil-date arithmetic stays in range for any day after 1970; indices are taken modulo the array lengths"
)]
pub fn format_day(timestamp_ms: u64) -> String {
    let days = timestamp_ms / MS_PER_DAY;
    // 1970-01-01 was a Thursday.
    let weekday = WEEKDAYS[usize::try_from((days + 4) % 7).unwrap_or(0)];
    // Howard Hinnant's days-to-civil, on eras of 400 years from 0000-03-01.
    let shifted = days + 719_468;
    let era = shifted / 146_097;
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_from_march = (5 * day_of_year + 2) / 153;
    let day_of_month = day_of_year - (153 * month_from_march + 2) / 5 + 1;
    let month = (month_from_march + 2) % 12;
    let year = year_of_era + era * 400 + u64::from(month < 2);
    let month = MONTHS[usize::try_from(month).unwrap_or(0)];
    format!("{weekday} {day_of_month} {month} {year}")
}

fn sender_name(event: &EventItem) -> String {
    display_name(&event.sender)
}

fn display_name(sender: &Sender) -> String {
    sender
        .display_name
        .clone()
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| sender.user_id.clone())
}

/// The muted line under a message's text, such as "sending" or "(edited)"; `None` when it
/// has neither.
#[must_use]
pub fn note(row: &TimelineRow) -> Option<String> {
    match (row.status, row.edited) {
        (Some(status), true) => Some(format!("{status} (edited)")),
        (Some(status), false) => Some(status.to_owned()),
        (None, true) => Some("(edited)".to_owned()),
        (None, false) => None,
    }
}

/// The real timeline sets a send state only on this account's own events.
fn is_editable(event: &EventItem) -> bool {
    event.send_state.is_some()
        && remote_id(event).is_some()
        && matches!(event.content, ItemContent::Text { .. })
        && !matches!(event.decryption, Decryption::UnableToDecrypt { .. })
}

/// Own events only, as for [`is_editable`]; pictures and files count, deleted ones do not.
fn is_deletable(event: &EventItem) -> bool {
    event.send_state.is_some()
        && remote_id(event).is_some()
        && !matches!(&event.content, ItemContent::Unsupported { event_type } if event_type == "redacted")
}

fn body_text(event: &EventItem, sender: &str) -> String {
    if matches!(event.decryption, Decryption::UnableToDecrypt { .. }) {
        return "Unable to decrypt this message.".to_owned();
    }
    content_text(&event.content, sender)
}

fn content_text(content: &ItemContent, sender: &str) -> String {
    match content {
        ItemContent::Text { body } | ItemContent::Notice { body } => body.clone(),
        ItemContent::Emote { body } => format!("* {sender} {body}"),
        ItemContent::Image { body, .. } => format!("Image: {body}"),
        ItemContent::File { name, .. } => format!("File: {name}"),
        ItemContent::Unsupported { event_type } if event_type == "redacted" => {
            "Message deleted.".to_owned()
        }
        ItemContent::CallNotice { intent } => call_text(*intent, sender),
        ItemContent::Member {
            user_id,
            name,
            change,
        } => {
            let whose = name
                .as_deref()
                .filter(|name| !name.is_empty())
                .unwrap_or(user_id);
            member_text(change, sender, whose, user_id).unwrap_or_default()
        }
        ItemContent::Room { change } => room_text(change, sender),
        ItemContent::Unsupported { event_type } => unsupported_text(event_type, sender),
    }
}

/// What is said of an event this client cannot show: what it is when known, otherwise a
/// quiet line. The event type goes nowhere near the reader.
fn unsupported_text(event_type: &str, sender: &str) -> String {
    match event_type {
        "m.sticker" => format!("{sender} sent a sticker"),
        "m.poll.start" => format!("{sender} started a poll"),
        "m.beacon_info" => format!("{sender} shared their live location"),
        "m.call.invite" => format!("{sender} called"),
        _ => format!("{sender} sent something Photon can't show yet"),
    }
}

/// How much of a new topic its notice quotes, in characters.
const TOPIC_CHARS: usize = 80;

/// A room change as a sentence, said of `actor`.
fn room_text(change: &RoomChange, actor: &str) -> String {
    match change {
        RoomChange::Created => format!("{actor} created the room"),
        RoomChange::Name(Some(name)) => format!("{actor} changed the room name to {name}"),
        RoomChange::Name(None) => format!("{actor} removed the room name"),
        RoomChange::Topic(Some(topic)) => format!(
            "{actor} changed the topic to \"{}\"",
            preview(topic, TOPIC_CHARS)
        ),
        RoomChange::Topic(None) => format!("{actor} removed the topic"),
        RoomChange::Avatar { set: true } => format!("{actor} changed the room picture"),
        RoomChange::Avatar { set: false } => format!("{actor} removed the room picture"),
        RoomChange::Encryption => format!("{actor} turned on end-to-end encryption"),
        RoomChange::JoinRule(rule) => match rule {
            JoinRule::Public => format!("{actor} made the room public"),
            JoinRule::Invite => format!("{actor} made the room invite only"),
            JoinRule::Knock => format!("{actor} let people ask to join"),
            JoinRule::Restricted => format!("{actor} let members of a space join"),
            JoinRule::Other => format!("{actor} changed who can join"),
        },
        RoomChange::GuestAccess { allowed: true } => format!("{actor} let guests join"),
        RoomChange::GuestAccess { allowed: false } => format!("{actor} stopped guests joining"),
        RoomChange::HistoryVisibility(visibility) => {
            let who = match visibility {
                HistoryVisibility::Shared => "all members",
                HistoryVisibility::Invited => "members from when they were invited",
                HistoryVisibility::Joined => "members from when they joined",
                HistoryVisibility::WorldReadable => "anyone",
                HistoryVisibility::Other => return format!("{actor} changed who can read history"),
            };
            format!("{actor} made history visible to {who}")
        }
        RoomChange::PowerLevels => format!("{actor} changed the permissions"),
        RoomChange::PinnedEvents => format!("{actor} changed the pinned messages"),
        RoomChange::Address(Some(address)) => {
            format!("{actor} set the room address to {address}")
        }
        RoomChange::Address(None) => format!("{actor} removed the room address"),
        RoomChange::ServerAcl => format!("{actor} changed which servers can take part"),
        RoomChange::Upgraded => format!("{actor} upgraded this room"),
        RoomChange::SpaceChild => format!("{actor} changed the rooms in this space"),
        RoomChange::SpaceParent => format!("{actor} changed the space this room is in"),
        RoomChange::ThirdPartyInvite => format!("{actor} sent an invite"),
        RoomChange::PolicyRule => format!("{actor} changed a moderation rule"),
        RoomChange::Other { .. } => format!("{actor} changed the room settings"),
    }
}

/// "Alison started a video call".
fn call_text(intent: CallIntent, sender: &str) -> String {
    let call = match intent {
        CallIntent::Video => "a video call",
        CallIntent::Audio => "a voice call",
        CallIntent::Unspecified => "a call",
    };
    format!("{sender} started {call}")
}

/// A membership change as a sentence: `actor` is who sent the event, `whose` the name of the
/// member it is about. `None` when there is nothing to say.
fn member_text(change: &MemberChange, actor: &str, whose: &str, user_id: &str) -> Option<String> {
    Some(match change {
        MemberChange::Joined | MemberChange::InviteAccepted => format!("{whose} joined"),
        MemberChange::Left => format!("{whose} left"),
        MemberChange::Invited => format!("{actor} invited {whose}"),
        MemberChange::InviteRejected => format!("{whose} declined the invite"),
        MemberChange::InviteRevoked => format!("{actor} withdrew {whose}'s invite"),
        MemberChange::Kicked => format!("{actor} removed {whose}"),
        MemberChange::Banned => format!("{actor} banned {whose}"),
        MemberChange::Unbanned => format!("{actor} unbanned {whose}"),
        MemberChange::Knocked => format!("{whose} asked to join"),
        MemberChange::KnockAccepted => format!("{actor} let {whose} in"),
        MemberChange::KnockRetracted => format!("{whose} no longer asks to join"),
        MemberChange::KnockDenied => format!("{actor} turned down {whose}'s request to join"),
        MemberChange::Profile { name, avatar } => {
            profile_text(name.as_ref(), *avatar, whose, user_id)?
        }
        MemberChange::Other => return None,
    })
}

/// "Ali changed their name to Alison", named as they were before the change.
fn profile_text(
    name: Option<&NameChange>,
    avatar: bool,
    whose: &str,
    user_id: &str,
) -> Option<String> {
    let picture = if avatar { " and their picture" } else { "" };
    let named = |name: &Option<String>| name.clone().filter(|name| !name.is_empty());
    match name.map(|name| (named(&name.old), named(&name.new))) {
        Some((Some(old), Some(new))) => Some(format!("{old} changed their name to {new}{picture}")),
        Some((None, Some(new))) => Some(format!("{user_id} set their name to {new}{picture}")),
        Some((Some(old), None)) => Some(format!("{old} removed their name{picture}")),
        Some((None, None)) | None => avatar.then(|| format!("{whose} changed their picture")),
    }
}

fn row_kind(event: &EventItem) -> RowKind {
    if matches!(event.decryption, Decryption::UnableToDecrypt { .. }) {
        return RowKind::Message;
    }
    match &event.content {
        ItemContent::Unsupported { event_type } if event_type == "redacted" => RowKind::Message,
        ItemContent::Room {
            change: RoomChange::Created,
        } => RowKind::Created,
        ItemContent::Member { .. } | ItemContent::Room { .. } | ItemContent::Unsupported { .. } => {
            RowKind::State
        }
        ItemContent::CallNotice { .. } => RowKind::Call,
        _ => RowKind::Message,
    }
}

/// Changes nobody needs to read: a repeated join, a profile event that changed nothing.
const fn says_nothing(event: &EventItem) -> bool {
    matches!(
        &event.content,
        ItemContent::Member {
            change: MemberChange::Other,
            ..
        } | ItemContent::Member {
            change: MemberChange::Profile {
                name: None,
                avatar: false
            },
            ..
        }
    )
}

/// How much of a quoted message a reply shows, in characters.
const QUOTE_CHARS: usize = 80;

/// One line of `text` at most `max` characters long, ending in "..." when cut.
#[must_use]
pub fn preview(text: &str, max: usize) -> String {
    let line = text.lines().next().unwrap_or_default().trim();
    let cut = text.lines().nth(1).is_some() || line.chars().count() > max;
    if cut {
        let kept: String = line.chars().take(max).collect();
        format!("{}...", kept.trim_end())
    } else {
        line.to_owned()
    }
}

/// What a reply shows of the message it answers: "Alice: lunch?", or that it is not loaded.
#[must_use]
pub fn quote_text(quote: &ReplyQuote) -> String {
    quote.quoted.as_ref().map_or_else(
        || "A message that is not loaded".to_owned(),
        |quoted| {
            let name = display_name(&quoted.sender);
            let said = content_text(&quoted.content, &name);
            format!("{name}: {}", preview(&said, QUOTE_CHARS))
        },
    )
}

fn remote_id(event: &EventItem) -> Option<String> {
    match &event.event_ref {
        EventRef::Remote { event_id } => Some(event_id.clone()),
        EventRef::LocalEcho { .. } => None,
    }
}

fn thread_link(event: &EventItem) -> Option<ThreadLink> {
    let EventRef::Remote { event_id } = &event.event_ref else {
        return None;
    };
    (event.thread_replies > 0).then(|| ThreadLink {
        root: event_id.clone(),
        label: replies_label(event.thread_replies),
    })
}

const fn status(event: &EventItem) -> Option<&'static str> {
    match event.send_state {
        Some(SendState::Sending) => Some("sending"),
        Some(SendState::Failed { .. }) => Some("not sent"),
        Some(SendState::Sent) | None => None,
    }
}

/// Call membership state: one event per device joining or leaving a call. The call bar shows
/// who is in a call; as messages they bury the conversation.
const CALL_MEMBER_TYPES: [&str; 4] = [
    "org.matrix.msc3401.call.member",
    "m.call.member",
    "org.matrix.msc4143.rtc.member",
    "m.rtc.member",
];

fn is_call_membership(event: &EventItem) -> bool {
    matches!(&event.content, ItemContent::Unsupported { event_type }
        if CALL_MEMBER_TYPES.contains(&event_type.as_str()))
}

/// Room state this client has no sentence for, such as call membership or another client's
/// own settings. Like other clients, it is not shown: a line saying only "changed the room
/// settings" tells the reader nothing.
const fn is_unknown_room_state(event: &EventItem) -> bool {
    matches!(
        &event.content,
        ItemContent::Room {
            change: RoomChange::Other { .. }
        }
    )
}

/// Call notices this close together from one sender are one call to the reader: Element Call
/// sends the current and the legacy notification together, and a rejoin sends another.
const SAME_CALL_MS: u64 = 2 * 60 * 1_000;

/// The rows of `items`, in order.
///
/// A date divider names the day on the row after it. The read marker, the start-of-room
/// marker and call membership changes are not shown. A call
/// notification straight after another from the same sender is the same call to the reader
/// (Element Call sends the current and the legacy event together) and is left out.
#[must_use]
pub fn rows(items: &[TimelineItem]) -> Vec<TimelineRow> {
    let mut day = None;
    let mut rows: Vec<TimelineRow> = Vec::new();
    // The sender and time of the last call notice shown, until a message comes between.
    let mut last_call: Option<(String, u64)> = None;
    for item in items {
        match &item.body {
            ItemBody::Event(event)
                if is_call_membership(event)
                    || is_unknown_room_state(event)
                    || says_nothing(event) => {}
            ItemBody::Event(event) => {
                let sender = sender_name(event);
                let kind = row_kind(event);
                if kind == RowKind::Call {
                    let repeat = day.is_none()
                        && last_call.as_ref().is_some_and(|(who, when)| {
                            *who == sender
                                && event.timestamp_ms.saturating_sub(*when) <= SAME_CALL_MS
                        });
                    if repeat {
                        continue;
                    }
                    last_call = Some((sender.clone(), event.timestamp_ms));
                } else if kind == RowKind::Message || day.is_some() {
                    last_call = None;
                }
                rows.push(TimelineRow {
                    id: item.id.clone(),
                    body: body_text(event, &sender),
                    time: format_time(event.timestamp_ms),
                    status: status(event),
                    thread: thread_link(event),
                    event_id: remote_id(event),
                    quote: event.in_reply_to.as_ref().map(quote_text),
                    reactions: event.reactions.iter().map(ReactionChip::from).collect(),
                    edited: event.edited,
                    editable: is_editable(event),
                    deletable: is_deletable(event) && kind == RowKind::Message,
                    attachment: attachment(event),
                    avatar: event.sender.avatar.clone(),
                    sender,
                    day: day.take(),
                    kind,
                    mentions_me: event.highlighted && event.send_state.is_none(),
                    first_unread: false,
                });
            }
            ItemBody::DateDivider { timestamp_ms } => {
                day = Some(format_day(*timestamp_ms));
            }
            ItemBody::ReadMarker | ItemBody::TimelineStart => {}
        }
    }
    rows
}

/// A run of this many membership changes or more folds into one summary line.
pub const FOLD_AT: usize = 3;

/// How many lines of a run its summary names before "and N more".
const SUMMARY_NAMES: usize = 2;

/// One entry of the drawn timeline once runs of membership changes are folded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Folded<'a> {
    Row(&'a TimelineRow),
    /// The summary of a run of [`FOLD_AT`] or more membership changes, such as "Lace joined,
    /// rodji left and 3 more". `key` is the run's first row id. When `open`, the run's rows
    /// follow it.
    Fold {
        key: String,
        summary: String,
        open: bool,
    },
}

/// `rows` with each run of [`FOLD_AT`] or more membership changes folded under a summary,
/// unless its key is in `open`. A new day starts a new run.
#[must_use]
pub fn fold_state_runs<'a, S: BuildHasher>(
    rows: &'a [TimelineRow],
    open: &HashSet<String, S>,
) -> Vec<Folded<'a>> {
    let mut folded = Vec::with_capacity(rows.len());
    let mut rest = rows;
    while let Some(row) = rest.first() {
        let length = rest
            .iter()
            .enumerate()
            .take_while(|(at, next)| next.kind.is_state() && (*at == 0 || next.day.is_none()))
            .count();
        let (run, after) = if length < FOLD_AT {
            rest.split_at_checked(1).unwrap_or((rest, &[]))
        } else {
            rest.split_at_checked(length).unwrap_or((rest, &[]))
        };
        rest = after;
        if length < FOLD_AT {
            folded.push(Folded::Row(row));
            continue;
        }
        let is_open = open.contains(&row.id);
        folded.push(Folded::Fold {
            key: row.id.clone(),
            summary: summary(run),
            open: is_open,
        });
        if is_open {
            folded.extend(run.iter().map(Folded::Row));
        }
    }
    folded
}

/// "Lace joined, rodji left and 3 more", or "Alison created and configured the room" for a
/// run that opens with the room's creation and is all one person's doing. A change made
/// several times in a row is said once, with how many times.
fn summary(run: &[TimelineRow]) -> String {
    if let Some(first) = run.first()
        && first.kind == RowKind::Created
        && run.iter().all(|row| row.sender == first.sender)
    {
        return format!("{} created and configured the room", first.sender);
    }
    let mut said: Vec<(&str, usize)> = Vec::new();
    for row in run {
        match said.last_mut() {
            Some((body, times)) if *body == row.body => *times = times.saturating_add(1),
            _ => said.push((row.body.as_str(), 1)),
        }
    }
    let named: Vec<String> = said
        .iter()
        .take(SUMMARY_NAMES)
        .map(|(body, times)| {
            if *times > 1 {
                format!("{body} ({times} times)")
            } else {
                (*body).to_owned()
            }
        })
        .collect();
    let more: usize = said
        .iter()
        .skip(SUMMARY_NAMES)
        .map(|(_, times)| times)
        .sum();
    if more == 0 {
        named.join(", ")
    } else {
        format!("{} and {more} more", named.join(", "))
    }
}

/// What an invited room says in place of its timeline.
pub const INVITE_NOTICE: &str = "You are invited to join this room.";

/// What to show for the room the user is opening or has open, or for its open thread.
#[must_use]
pub fn view_model(
    open: &RoomOpenState,
    timeline: &TimelineState,
    rooms: &RoomsState,
    thread: &ThreadState,
) -> TimelineView {
    let room_id = match open {
        RoomOpenState::Idle => {
            return TimelineView {
                notice: Some("Choose a room to read it.".to_owned()),
                ..TimelineView::default()
            };
        }
        RoomOpenState::Opening { room_id }
        | RoomOpenState::Open(crate::client_port::OpenedRoom { room_id })
        | RoomOpenState::Failed { room_id, .. }
        | RoomOpenState::Invited { room_id } => room_id,
    };
    let title = rooms
        .rooms
        .iter()
        .find(|room| room.room_id == *room_id)
        .map_or_else(|| room_id.clone(), |room| room.display_name.clone());
    if let RoomOpenState::Failed { error, .. } = open {
        return TimelineView {
            title,
            notice: Some(error.to_string()),
            ..TimelineView::default()
        };
    }
    if matches!(open, RoomOpenState::Invited { .. }) {
        return TimelineView {
            title,
            notice: Some(INVITE_NOTICE.to_owned()),
            invite: true,
            ..TimelineView::default()
        };
    }
    if thread
        .open
        .as_ref()
        .is_some_and(|open| open.room_id == *room_id)
    {
        return thread_view(title, thread);
    }
    let rows = rows(&timeline.items);
    let notice = timeline.error.as_ref().map_or_else(
        || {
            rows.is_empty().then(|| {
                if matches!(open, RoomOpenState::Open(_)) {
                    "No messages yet.".to_owned()
                } else {
                    "Loading messages...".to_owned()
                }
            })
        },
        |error| Some(error.to_string()),
    );
    TimelineView {
        title,
        rows,
        notice,
        in_thread: false,
        invite: false,
        new_messages: 0,
    }
}

fn thread_view(title: String, thread: &ThreadState) -> TimelineView {
    let mut rows = rows(&thread.items);
    for row in &mut rows {
        row.thread = None;
    }
    // The error's detail goes to the log; the panel only says what happened.
    let notice = if thread.error.is_some() {
        Some("Opening the thread failed. The log has details.".to_owned())
    } else {
        rows.is_empty().then(|| "Loading the thread...".to_owned())
    };
    TimelineView {
        title,
        rows,
        notice,
        in_thread: true,
        invite: false,
        new_messages: 0,
    }
}

/// Keeps [`TimelineView`] current. No rendering.
#[derive(Debug, Default, Clone, Copy)]
pub struct TimelineLogicPlugin;

impl Plugin for TimelineLogicPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<TimelineView>()
            .init_resource::<UnreadDivider>()
            .add_systems(
                Update,
                (unread::track_divider, update_view)
                    .chain()
                    .after(BridgeSet),
            );
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn update_view(
    open: Res<RoomOpenState>,
    timeline: Res<TimelineState>,
    rooms: Res<RoomsState>,
    thread: Res<ThreadState>,
    divider: Res<UnreadDivider>,
    mut view: ResMut<TimelineView>,
) {
    if !(open.is_changed()
        || timeline.is_changed()
        || rooms.is_changed()
        || thread.is_changed()
        || divider.is_changed())
    {
        return;
    }
    let mut wanted = view_model(&open, &timeline, &rooms, &thread);
    if !wanted.in_thread && divider.room_id == timeline.room_id {
        wanted.new_messages = mark_unread(&mut wanted.rows, &timeline.items, &divider.anchor);
    }
    if *view != wanted {
        *view = wanted;
    }
}
