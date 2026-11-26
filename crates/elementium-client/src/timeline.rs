//! The live timeline of one room: back-pagination, send, local echo and sent state.
//!
//! Every SDK timeline item becomes one [`TimelineItem`] with a stable `id` that survives the
//! local-echo-to-remote and undecryptable-to-decrypted transitions, so those arrive as a
//! `Set` of the same item and the view re-renders that one item. Virtual items (date
//! dividers, read marker) are kept as items so list indexes match the SDK's.

use std::sync::Arc;

use matrix_sdk::Room;
use matrix_sdk_base::crypto::types::events::UtdCause;
use matrix_sdk::ruma::events::room::message::RoomMessageEventContent;
use matrix_sdk_ui::timeline::{
    EncryptedMessage, EventSendState, EventTimelineItem, MsgLikeKind, RoomExt as _, Timeline,
    TimelineDetails, TimelineEventItemId, TimelineEventShieldState, TimelineItemContent,
    TimelineItemKind, VirtualTimelineItem,
};
use tokio::sync::mpsc;

use crate::rooms::{TaskGuard, spawn_guarded};
use crate::{ListDiff, ListUpdates, TimelineError};

/// One entry of a room's timeline. `id` is stable for the life of the item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimelineItem {
    pub id: String,
    pub body: ItemBody,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ItemBody {
    Event(Box<EventItem>),
    DateDivider { timestamp_ms: u64 },
    ReadMarker,
    TimelineStart,
}

/// A message or other event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventItem {
    pub event_ref: EventRef,
    pub sender: Sender,
    pub timestamp_ms: u64,
    pub content: ItemContent,
    pub decryption: Decryption,
    /// Only for events this account sent.
    pub send_state: Option<SendState>,
}

/// The server's event id, or the local id of an echo the server has not accepted yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EventRef {
    Remote { event_id: String },
    LocalEcho { transaction_id: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sender {
    pub user_id: String,
    pub display_name: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ItemContent {
    Text { body: String },
    Notice { body: String },
    Emote { body: String },
    /// Shown as a one-line placeholder naming the type.
    Unsupported { event_type: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decryption {
    Plain,
    Decrypted { trust: Trust },
    UnableToDecrypt { reason: UtdReason },
}

/// What the SDK's shield says about a decrypted event's origin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trust {
    Trusted,
    /// Authenticity cannot be shown (unknown or unsigned device, unverified sender).
    Unverified,
    /// The sender's identity changed or the event does not match its device.
    Warning,
}

/// Why an event could not be decrypted, as far as the SDK can tell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UtdReason {
    MissingKey,
    SentBeforeJoined,
    VerificationViolation,
    UnsignedDevice,
    UnknownDevice,
    HistoricalNoBackup,
    WithheldUnverifiedDevice,
    WithheldBySender,
    HistoricalUnverifiedDevice,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SendState {
    Sending,
    Sent,
    Failed { error: String },
}

/// Map the SDK's send state of a local echo.
#[must_use]
pub fn map_send_state(state: &EventSendState) -> SendState {
    let _ = state;
    SendState::Sent
}

/// Map the SDK's shield state to a trust level.
#[must_use]
pub const fn map_trust(shield: TimelineEventShieldState) -> Trust {
    let _ = shield;
    Trust::Warning
}

/// Map the SDK's best guess at why an event is undecryptable.
#[must_use]
pub const fn map_utd_reason(cause: UtdCause) -> UtdReason {
    let _ = cause;
    UtdReason::MissingKey
}

/// Map an item's content. `trust` is `Some` when the SDK holds encryption info for the event,
/// i.e. the event was decrypted.
#[must_use]
pub fn map_content(
    content: &TimelineItemContent,
    trust: Option<Trust>,
) -> (ItemContent, Decryption) {
    let _ = (content, trust);
    (
        ItemContent::Unsupported {
            event_type: String::new(),
        },
        Decryption::Plain,
    )
}

/// Map one SDK timeline item.
#[must_use]
pub fn map_timeline_item(item: &matrix_sdk_ui::timeline::TimelineItem) -> TimelineItem {
    let _ = (item, map_event_item);
    TimelineItem {
        id: String::new(),
        body: ItemBody::ReadMarker,
    }
}

fn map_event_item(item: &EventTimelineItem) -> EventItem {
    let _ = (item, TimelineDetails::<()>::Unavailable, TimelineEventItemId::TransactionId);
    unreachable_stub()
}

fn unreachable_stub() -> EventItem {
    EventItem {
        event_ref: EventRef::Remote {
            event_id: String::new(),
        },
        sender: Sender {
            user_id: String::new(),
            display_name: None,
        },
        timestamp_ms: 0,
        content: ItemContent::Unsupported {
            event_type: String::new(),
        },
        decryption: Decryption::Plain,
        send_state: None,
    }
}

/// A room's live timeline. Dropping it stops the background task.
pub struct TimelineHandle {
    timeline: Arc<Timeline>,
    room_id: String,
    /// The first batch is a `Reset` with the current items.
    pub updates: ListUpdates<TimelineItem>,
    _task: TaskGuard,
}

impl std::fmt::Debug for TimelineHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TimelineHandle")
            .field("room_id", &self.room_id)
            .finish_non_exhaustive()
    }
}

impl TimelineHandle {
    /// Open the live timeline of `room`.
    ///
    /// # Errors
    /// Returns [`TimelineError::Open`] when the SDK cannot build the timeline.
    #[tracing::instrument(name = "timeline.open", skip_all, fields(room_id = %room.room_id()))]
    pub async fn open(room: &Room) -> Result<Self, TimelineError> {
        let room_id = room.room_id().to_string();
        let timeline = room
            .timeline()
            .await
            .map_err(|source| TimelineError::Open {
                room_id: room_id.clone(),
                source,
            })?;
        let timeline = Arc::new(timeline);
        let (items, stream) = timeline.subscribe().await;
        let (tx, rx) = mpsc::unbounded_channel();
        let task = spawn_guarded(forward_timeline(items, stream, tx));
        Ok(Self {
            timeline,
            room_id,
            updates: ListUpdates::new(rx),
            _task: task,
        })
    }

    /// Load up to `events` older events. Returns `true` when the start of the room is reached.
    ///
    /// # Errors
    /// Returns [`TimelineError::Paginate`] when the request fails.
    #[tracing::instrument(name = "timeline.paginate_back", skip(self), fields(room_id = %self.room_id))]
    pub async fn paginate_back(&self, events: u16) -> Result<bool, TimelineError> {
        self.timeline
            .paginate_backwards(events)
            .await
            .map_err(|source| TimelineError::Paginate {
                room_id: self.room_id.clone(),
                source,
            })
    }

    /// Send a plain-text message. It shows up at once as a local echo whose `send_state`
    /// goes `Sending` then `Sent`, or `Failed`.
    ///
    /// # Errors
    /// Returns [`TimelineError::Send`] when the message cannot even be queued.
    #[tracing::instrument(name = "timeline.send", skip_all, fields(room_id = %self.room_id))]
    pub async fn send_text(&self, body: &str) -> Result<(), TimelineError> {
        let content = RoomMessageEventContent::text_plain(body);
        self.timeline
            .send(content.into())
            .await
            .map(|_handle| ())
            .map_err(|source| TimelineError::Send {
                room_id: self.room_id.clone(),
                source,
            })
    }
}

async fn forward_timeline(
    items: matrix_sdk_ui::eyeball_im::Vector<Arc<matrix_sdk_ui::timeline::TimelineItem>>,
    stream: impl futures_util::Stream<
        Item = Vec<matrix_sdk_ui::eyeball_im::VectorDiff<Arc<matrix_sdk_ui::timeline::TimelineItem>>>,
    >,
    tx: mpsc::UnboundedSender<Vec<ListDiff<TimelineItem>>>,
) {
    use futures_util::StreamExt as _;
    let initial = ListDiff::Reset {
        values: items.iter().map(|item| map_timeline_item(item)).collect(),
    };
    if tx.send(vec![initial]).is_err() {
        return;
    }
    let mut stream = std::pin::pin!(stream);
    while let Some(batch) = stream.next().await {
        let diffs = batch
            .into_iter()
            .map(|diff| ListDiff::from(diff.map(|item| map_timeline_item(&item))))
            .collect();
        if tx.send(diffs).is_err() {
            break;
        }
    }
}

// Silence unused imports until the mapping is written.
const _: fn() = || {
    let _ = (
        None::<&EncryptedMessage>,
        None::<&MsgLikeKind>,
        None::<&TimelineItemKind>,
        None::<&VirtualTimelineItem>,
    );
};
