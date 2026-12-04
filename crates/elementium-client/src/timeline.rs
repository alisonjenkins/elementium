//! The live timeline of one room: back-pagination, send, local echo and sent state.
//!
//! Every SDK timeline item becomes one [`TimelineItem`] with a stable `id` that survives the
//! local-echo-to-remote and undecryptable-to-decrypted transitions, so those arrive as a
//! `Set` of the same item and the view re-renders that one item. Virtual items (date
//! dividers, read marker) are kept as items so list indexes match the SDK's.

use std::sync::Arc;

use matrix_sdk::Room;
use matrix_sdk::room::edit::EditedContent;
use matrix_sdk::room::Receipts;
use matrix_sdk::ruma::api::client::receipt::create_receipt::v3::ReceiptType;
use matrix_sdk::ruma::events::room::MediaSource;
use matrix_sdk::ruma::events::room::member::Change;
use matrix_sdk::ruma::events::room::message::{
    MessageType, RoomMessageEventContent, RoomMessageEventContentWithoutRelation,
};
use matrix_sdk::ruma::{EventId, RoomId, UserId};
use matrix_sdk_base::crypto::types::events::UtdCause;
use matrix_sdk_ui::timeline::{
    AnyOtherStateEventContentChange, AttachmentConfig, AttachmentSource, EncryptedMessage,
    EventSendState, EventTimelineItem, InReplyToDetails, MembershipChange, MsgLikeKind,
    RoomExt as _, Timeline, TimelineDetails, TimelineEventItemId, TimelineEventShieldState,
    TimelineFocus, TimelineItemContent, TimelineItemKind, VirtualTimelineItem,
};
use tokio::sync::mpsc;

use crate::media::Media;
use crate::rooms::{TaskGuard, spawn_guarded};
use crate::{CorrelationId, ListDiff, ListUpdates, SignedIn, TimelineError, key_backfill};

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
    /// The root event id of the thread this event replies in; `None` outside a thread.
    pub thread_root: Option<String>,
    /// How many replies the thread this event starts has; 0 when it starts none.
    pub thread_replies: u32,
    /// The message this event replies to; `None` when it is not a reply.
    pub in_reply_to: Option<ReplyQuote>,
    /// The reactions on this event, in the order each key was first used.
    pub reactions: Vec<Reaction>,
    /// The sender changed the message after sending it; `content` is the latest version.
    pub edited: bool,
    /// The user's push rules highlight it: it mentions them, by `m.mentions`, their name or a
    /// keyword. Worked out on the decrypted event, so it holds in encrypted rooms too.
    pub highlighted: bool,
}

/// Everyone who reacted to an event with one key, such as "👍".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reaction {
    pub key: String,
    /// How many people reacted with this key; at least 1.
    pub count: u32,
    /// This account is one of them.
    pub mine: bool,
}

/// The message a reply answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplyQuote {
    pub event_id: String,
    /// `None` while the SDK has not loaded the replied-to event, or could not.
    pub quoted: Option<QuotedEvent>,
}

/// Who sent the replied-to message and what it said.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuotedEvent {
    pub sender: Sender,
    pub content: ItemContent,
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
    /// Their picture in this room, once their profile is known.
    pub avatar: Option<Media>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ItemContent {
    Text {
        body: String,
    },
    Notice {
        body: String,
    },
    Emote {
        body: String,
    },
    /// A picture. `body` is its caption or file name.
    Image {
        body: String,
        media: Media,
        /// The size the sender gave, in pixels, if any.
        width: Option<u32>,
        height: Option<u32>,
    },
    /// A file, video or voice message, shown as a card with its name and size.
    File {
        name: String,
        /// In bytes, if the sender gave it.
        size: Option<u64>,
        media: Media,
    },
    /// A `MatrixRTC` call notification (`m.rtc.notification`, MSC4075, or the legacy
    /// `m.call.notify` some clients still send beside it): the sender started a call and
    /// told the room.
    CallNotice {
        intent: CallIntent,
    },
    /// Someone's membership or profile changed (`m.room.member`). `user_id` is whose it
    /// is; the event's sender is who made the change, which differs for an invite, a kick
    /// or a ban.
    Member {
        user_id: String,
        /// Their display name in this room, when the event carries one.
        name: Option<String>,
        change: MemberChange,
    },
    /// A change to the room itself: its name, topic, encryption, who can join, and so on.
    Room {
        change: RoomChange,
    },
    /// Shown as a one-line placeholder naming the type.
    Unsupported {
        event_type: String,
    },
}

/// Whether a call was started for voice or video, as the sender's `m.call.intent` hints.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallIntent {
    Audio,
    Video,
    /// No hint, a legacy notification, or an intent this client does not know.
    Unspecified,
}

/// What a room state event other than `m.room.member` changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RoomChange {
    Created,
    /// `None` when the name was removed.
    Name(Option<String>),
    /// `None` when the topic was removed.
    Topic(Option<String>),
    /// `false` when the picture was removed.
    Avatar {
        set: bool,
    },
    Encryption,
    JoinRule(JoinRule),
    GuestAccess {
        allowed: bool,
    },
    HistoryVisibility(HistoryVisibility),
    PowerLevels,
    PinnedEvents,
    /// The main address; `None` when it was removed.
    Address(Option<String>),
    ServerAcl,
    /// The room was replaced by a newer version.
    Upgraded,
    SpaceChild,
    SpaceParent,
    ThirdPartyInvite,
    PolicyRule,
    /// A state event with nothing more specific to say, or one whose content was redacted.
    Other {
        event_type: String,
    },
}

/// Who can join the room.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JoinRule {
    Public,
    Invite,
    Knock,
    /// Members of given rooms or spaces, with or without knocking.
    Restricted,
    Other,
}

/// Who can read the room's history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryVisibility {
    Shared,
    Invited,
    Joined,
    WorldReadable,
    Other,
}

/// Map a room state change the SDK keeps as "other state".
#[must_use]
pub fn map_room_change(change: &AnyOtherStateEventContentChange) -> RoomChange {
    use AnyOtherStateEventContentChange as Any;
    use matrix_sdk::ruma::events::StateEventContentChange::Original;
    use matrix_sdk::ruma::events::room::guest_access::GuestAccess;
    use matrix_sdk::ruma::events::room::history_visibility::HistoryVisibility as Sdk;
    use matrix_sdk::ruma::events::room::join_rules::JoinRule as SdkRule;
    let other = || RoomChange::Other {
        event_type: change.event_type().to_string(),
    };
    match change {
        Any::RoomCreate(_) => RoomChange::Created,
        Any::RoomName(Original { content, .. }) => {
            RoomChange::Name(Some(content.name.clone()).filter(|name| !name.is_empty()))
        }
        Any::RoomTopic(Original { content, .. }) => {
            RoomChange::Topic(Some(content.topic.clone()).filter(|topic| !topic.is_empty()))
        }
        Any::RoomAvatar(Original { content, .. }) => RoomChange::Avatar {
            set: content.url.is_some(),
        },
        Any::RoomEncryption(_) => RoomChange::Encryption,
        Any::RoomJoinRules(Original { content, .. }) => {
            RoomChange::JoinRule(match content.join_rule {
                SdkRule::Public => JoinRule::Public,
                SdkRule::Invite => JoinRule::Invite,
                SdkRule::Knock => JoinRule::Knock,
                SdkRule::Restricted(_) | SdkRule::KnockRestricted(_) => JoinRule::Restricted,
                _ => JoinRule::Other,
            })
        }
        Any::RoomGuestAccess(Original { content, .. }) => RoomChange::GuestAccess {
            allowed: content.guest_access == GuestAccess::CanJoin,
        },
        Any::RoomHistoryVisibility(Original { content, .. }) => {
            RoomChange::HistoryVisibility(match content.history_visibility {
                Sdk::Shared => HistoryVisibility::Shared,
                Sdk::Invited => HistoryVisibility::Invited,
                Sdk::Joined => HistoryVisibility::Joined,
                Sdk::WorldReadable => HistoryVisibility::WorldReadable,
                _ => HistoryVisibility::Other,
            })
        }
        Any::RoomPowerLevels(_) => RoomChange::PowerLevels,
        Any::RoomPinnedEvents(_) => RoomChange::PinnedEvents,
        Any::RoomCanonicalAlias(Original { content, .. }) => {
            RoomChange::Address(content.alias.as_ref().map(ToString::to_string))
        }
        Any::RoomServerAcl(_) => RoomChange::ServerAcl,
        Any::RoomTombstone(_) => RoomChange::Upgraded,
        Any::SpaceChild(_) => RoomChange::SpaceChild,
        Any::SpaceParent(_) => RoomChange::SpaceParent,
        Any::RoomThirdPartyInvite(_) => RoomChange::ThirdPartyInvite,
        Any::PolicyRuleRoom(_) | Any::PolicyRuleServer(_) | Any::PolicyRuleUser(_) => {
            RoomChange::PolicyRule
        }
        _ => other(),
    }
}

/// What an `m.room.member` event changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MemberChange {
    Joined,
    Left,
    Invited,
    Kicked,
    Banned,
    Unbanned,
    InviteAccepted,
    InviteRejected,
    InviteRevoked,
    Knocked,
    KnockAccepted,
    KnockRetracted,
    KnockDenied,
    /// The member's name or picture changed, or both.
    Profile {
        /// `None` when the name stayed the same.
        name: Option<NameChange>,
        avatar: bool,
    },
    /// Nothing a reader needs: a repeated join, or a change the SDK could not work out.
    Other,
}

/// A display name before and after; `None` is no name set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NameChange {
    pub old: Option<String>,
    pub new: Option<String>,
}

/// Map the SDK's reading of a membership transition.
#[must_use]
pub const fn map_membership_change(change: MembershipChange) -> MemberChange {
    match change {
        MembershipChange::Joined => MemberChange::Joined,
        MembershipChange::Left => MemberChange::Left,
        MembershipChange::Invited => MemberChange::Invited,
        MembershipChange::Kicked => MemberChange::Kicked,
        MembershipChange::Banned | MembershipChange::KickedAndBanned => MemberChange::Banned,
        MembershipChange::Unbanned => MemberChange::Unbanned,
        MembershipChange::InvitationAccepted => MemberChange::InviteAccepted,
        MembershipChange::InvitationRejected => MemberChange::InviteRejected,
        MembershipChange::InvitationRevoked => MemberChange::InviteRevoked,
        MembershipChange::Knocked => MemberChange::Knocked,
        MembershipChange::KnockAccepted => MemberChange::KnockAccepted,
        MembershipChange::KnockRetracted => MemberChange::KnockRetracted,
        MembershipChange::KnockDenied => MemberChange::KnockDenied,
        MembershipChange::None | MembershipChange::Error | MembershipChange::NotImplemented => {
            MemberChange::Other
        }
    }
}

/// Map a profile change: the name's before and after when it changed, and whether the
/// picture changed. Neither changing is [`MemberChange::Other`].
#[must_use]
pub fn map_profile_change(name: Option<&Change<Option<String>>>, avatar: bool) -> MemberChange {
    let name = name
        .filter(|change| change.old != change.new)
        .map(|change| NameChange {
            old: change.old.clone(),
            new: change.new.clone(),
        });
    if name.is_none() && !avatar {
        return MemberChange::Other;
    }
    MemberChange::Profile { name, avatar }
}

/// The legacy call notification types, which the SDK passes on as other events.
const LEGACY_CALL_NOTIFY: [&str; 2] = ["m.call.notify", "org.matrix.msc4075.call.notify"];

const fn map_call_intent(
    intent: Option<&matrix_sdk::ruma::events::rtc::notification::CallIntent>,
) -> CallIntent {
    use matrix_sdk::ruma::events::rtc::notification::CallIntent as Sdk;
    match intent {
        Some(Sdk::Audio) => CallIntent::Audio,
        Some(Sdk::Video) => CallIntent::Video,
        _ => CallIntent::Unspecified,
    }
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
    /// The event itself is broken: a malformed payload, mismatched identity keys, a failed
    /// Megolm decryption or a sender that does not match its device. No key will fix it.
    Malformed,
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
    match state {
        EventSendState::NotSentYet { .. } => SendState::Sending,
        EventSendState::SendingFailed { error, .. } => SendState::Failed {
            error: error.to_string(),
        },
        EventSendState::Sent { .. } => SendState::Sent,
    }
}

/// Map the SDK's shield state to a trust level.
#[must_use]
pub const fn map_trust(shield: TimelineEventShieldState) -> Trust {
    match shield {
        TimelineEventShieldState::None => Trust::Trusted,
        TimelineEventShieldState::Grey { .. } => Trust::Unverified,
        TimelineEventShieldState::Red { .. } => Trust::Warning,
    }
}

/// Map the SDK's best guess at why an event is undecryptable.
#[must_use]
pub const fn map_utd_reason(cause: UtdCause) -> UtdReason {
    match cause {
        UtdCause::Unknown => UtdReason::MissingKey,
        UtdCause::SentBeforeWeJoined => UtdReason::SentBeforeJoined,
        UtdCause::VerificationViolation => UtdReason::VerificationViolation,
        UtdCause::UnsignedDevice => UtdReason::UnsignedDevice,
        UtdCause::UnknownDevice => UtdReason::UnknownDevice,
        UtdCause::HistoricalMessageAndBackupIsDisabled => UtdReason::HistoricalNoBackup,
        UtdCause::WithheldForUnverifiedOrInsecureDevice => UtdReason::WithheldUnverifiedDevice,
        UtdCause::WithheldBySender => UtdReason::WithheldBySender,
        UtdCause::HistoricalMessageAndDeviceIsUnverified => UtdReason::HistoricalUnverifiedDevice,
        UtdCause::Malformed => UtdReason::Malformed,
    }
}

fn pixels(value: matrix_sdk::ruma::UInt) -> Option<u32> {
    u32::try_from(u64::from(value)).ok()
}

fn unsupported(event_type: impl Into<String>) -> ItemContent {
    ItemContent::Unsupported {
        event_type: event_type.into(),
    }
}

fn map_message(msgtype: &MessageType) -> ItemContent {
    match msgtype {
        MessageType::Text(text) => ItemContent::Text {
            body: text.body.clone(),
        },
        MessageType::Notice(notice) => ItemContent::Notice {
            body: notice.body.clone(),
        },
        MessageType::Emote(emote) => ItemContent::Emote {
            body: emote.body.clone(),
        },
        MessageType::Image(image) => {
            let info = image.info.as_deref();
            ItemContent::Image {
                body: image
                    .caption()
                    .unwrap_or_else(|| image.filename())
                    .to_owned(),
                media: Media::new(
                    image.source.clone(),
                    info.and_then(|info| info.thumbnail_source.clone()),
                ),
                width: info.and_then(|info| info.width).and_then(pixels),
                height: info.and_then(|info| info.height).and_then(pixels),
            }
        }
        MessageType::File(file) => {
            let info = file.info.as_deref();
            ItemContent::File {
                name: file.filename().to_owned(),
                size: info.and_then(|info| info.size).map(u64::from),
                media: Media::new(
                    file.source.clone(),
                    info.and_then(|info| info.thumbnail_source.clone()),
                ),
            }
        }
        MessageType::Video(video) => {
            let info = video.info.as_deref();
            ItemContent::File {
                name: video.filename().to_owned(),
                size: info.and_then(|info| info.size).map(u64::from),
                media: Media::new(
                    video.source.clone(),
                    info.and_then(|info| info.thumbnail_source.clone()),
                ),
            }
        }
        MessageType::Audio(audio) => ItemContent::File {
            name: audio.filename().to_owned(),
            size: audio
                .info
                .as_deref()
                .and_then(|info| info.size)
                .map(u64::from),
            media: Media::new(audio.source.clone(), None),
        },
        other => unsupported(other.msgtype()),
    }
}

/// Map an item's content. `trust` is `Some` when the SDK holds encryption info for the event,
/// i.e. the event was decrypted.
#[must_use]
pub fn map_content(
    content: &TimelineItemContent,
    trust: Option<Trust>,
) -> (ItemContent, Decryption) {
    let decryption = trust.map_or(Decryption::Plain, |trust| Decryption::Decrypted { trust });
    match content {
        TimelineItemContent::MsgLike(msg) => match &msg.kind {
            MsgLikeKind::Message(message) => (map_message(message.msgtype()), decryption),
            MsgLikeKind::UnableToDecrypt(encrypted) => {
                let reason = match encrypted {
                    EncryptedMessage::MegolmV1AesSha2 { cause, .. } => map_utd_reason(*cause),
                    EncryptedMessage::OlmV1Curve25519AesSha2 { .. } | EncryptedMessage::Unknown => {
                        UtdReason::MissingKey
                    }
                };
                (
                    unsupported("m.room.encrypted"),
                    Decryption::UnableToDecrypt { reason },
                )
            }
            MsgLikeKind::Sticker(_) => (unsupported("m.sticker"), decryption),
            MsgLikeKind::Poll(_) => (unsupported("m.poll.start"), decryption),
            MsgLikeKind::Redacted => (unsupported("redacted"), decryption),
            MsgLikeKind::Other(other) => {
                let event_type = other.event_type().to_string();
                if LEGACY_CALL_NOTIFY.contains(&event_type.as_str()) {
                    (
                        ItemContent::CallNotice {
                            intent: CallIntent::Unspecified,
                        },
                        decryption,
                    )
                } else {
                    (unsupported(event_type), decryption)
                }
            }
            MsgLikeKind::LiveLocation(_) => (unsupported("m.beacon_info"), decryption),
        },
        TimelineItemContent::MembershipChange(member) => (
            ItemContent::Member {
                user_id: member.user_id().to_string(),
                name: member.display_name(),
                change: member
                    .change()
                    .map_or(MemberChange::Other, map_membership_change),
            },
            decryption,
        ),
        TimelineItemContent::ProfileChange(profile) => {
            let avatar = profile
                .avatar_url_change()
                .is_some_and(|change| change.old != change.new);
            let name = profile.displayname_change();
            (
                ItemContent::Member {
                    user_id: profile.user_id().to_string(),
                    name: name.and_then(|change| change.new.clone().or_else(|| change.old.clone())),
                    change: map_profile_change(name, avatar),
                },
                decryption,
            )
        }
        TimelineItemContent::OtherState(state) => (
            ItemContent::Room {
                change: map_room_change(state.content()),
            },
            decryption,
        ),
        TimelineItemContent::FailedToParseMessageLike { event_type, .. } => {
            (unsupported(event_type.to_string()), decryption)
        }
        TimelineItemContent::FailedToParseState { event_type, .. } => {
            (unsupported(event_type.to_string()), decryption)
        }
        TimelineItemContent::CallInvite => (unsupported("m.call.invite"), decryption),
        TimelineItemContent::RtcNotification { call_intent, .. } => (
            ItemContent::CallNotice {
                intent: map_call_intent(call_intent.as_ref()),
            },
            decryption,
        ),
    }
}

/// Map one SDK timeline item. The id is the SDK's unique id, which stays the same when a local
/// echo becomes the remote event and when an undecryptable event is decrypted.
#[must_use]
pub fn map_timeline_item(
    item: &matrix_sdk_ui::timeline::TimelineItem,
    own_user_id: &UserId,
) -> TimelineItem {
    let body = match item.kind() {
        TimelineItemKind::Event(event) => {
            ItemBody::Event(Box::new(map_event_item(event, own_user_id)))
        }
        TimelineItemKind::Virtual(VirtualTimelineItem::DateDivider(timestamp)) => {
            ItemBody::DateDivider {
                timestamp_ms: u64::from(timestamp.0),
            }
        }
        TimelineItemKind::Virtual(VirtualTimelineItem::ReadMarker) => ItemBody::ReadMarker,
        TimelineItemKind::Virtual(VirtualTimelineItem::TimelineStart) => ItemBody::TimelineStart,
    };
    TimelineItem {
        id: item.unique_id().0.clone(),
        body,
    }
}

fn map_event_item(item: &EventTimelineItem, own_user_id: &UserId) -> EventItem {
    let event_ref = match item.identifier() {
        TimelineEventItemId::EventId(event_id) => EventRef::Remote {
            event_id: event_id.to_string(),
        },
        TimelineEventItemId::TransactionId(transaction_id) => EventRef::LocalEcho {
            transaction_id: transaction_id.to_string(),
        },
    };
    let (display_name, avatar) = match item.sender_profile() {
        TimelineDetails::Ready(profile) => (
            profile.display_name.clone(),
            profile
                .avatar_url
                .clone()
                .map(|url| Media::new(MediaSource::Plain(url), None)),
        ),
        _ => (None, None),
    };
    let trust = item
        .encryption_info()
        .map(|_| map_trust(item.get_shield(false)));
    let (content, decryption) = map_content(item.content(), trust);
    // Our own remote events carry no SDK send state; they were accepted by definition.
    let send_state = item
        .is_own()
        .then(|| item.send_state().map_or(SendState::Sent, map_send_state));
    let (thread_root, thread_replies) = match item.content() {
        TimelineItemContent::MsgLike(msg) => (
            msg.thread_root.as_ref().map(ToString::to_string),
            msg.thread_summary
                .as_ref()
                .map_or(0, |summary| summary.num_replies),
        ),
        _ => (None, 0),
    };
    let (in_reply_to, reactions) = match item.content() {
        TimelineItemContent::MsgLike(msg) => (
            msg.in_reply_to.as_ref().map(map_reply),
            item.reactions()
                .iter()
                .map(|(key, senders)| Reaction {
                    key: key.clone(),
                    count: u32::try_from(senders.len()).unwrap_or(u32::MAX),
                    mine: senders.contains_key(own_user_id),
                })
                .collect(),
        ),
        _ => (None, Vec::new()),
    };
    let edited = match item.content() {
        TimelineItemContent::MsgLike(msg) => match &msg.kind {
            MsgLikeKind::Message(message) => message.is_edited(),
            _ => false,
        },
        _ => false,
    };
    EventItem {
        event_ref,
        sender: Sender {
            user_id: item.sender().to_string(),
            display_name,
            avatar,
        },
        timestamp_ms: u64::from(item.timestamp().0),
        content,
        decryption,
        send_state,
        thread_root,
        thread_replies,
        in_reply_to,
        reactions,
        edited,
        highlighted: item.is_highlighted(),
    }
}

fn map_reply(details: &InReplyToDetails) -> ReplyQuote {
    let quoted = match &details.event {
        TimelineDetails::Ready(event) => Some(QuotedEvent {
            sender: Sender {
                avatar: None,
                user_id: event.sender.to_string(),
                display_name: match &event.sender_profile {
                    TimelineDetails::Ready(profile) => profile.display_name.clone(),
                    _ => None,
                },
            },
            content: map_content(&event.content, None).0,
        }),
        _ => None,
    };
    ReplyQuote {
        event_id: details.event_id.to_string(),
        quoted,
    }
}

/// Thread events loaded when a thread opens: enough to fill the panel.
const THREAD_FIRST_PAGE: u16 = 50;

/// A room's live timeline, or one thread of it. Dropping it stops the background task.
pub struct TimelineHandle {
    timeline: Arc<Timeline>,
    room_id: String,
    session_id: CorrelationId,
    /// The first batch is a `Reset` with the current items.
    pub updates: ListUpdates<TimelineItem>,
    _task: TaskGuard,
    /// Fetches the keys of undecryptable messages from the key backup.
    _key_backfill: TaskGuard,
}

impl std::fmt::Debug for TimelineHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TimelineHandle")
            .field("room_id", &self.room_id)
            .field("session_id", &self.session_id)
            .finish_non_exhaustive()
    }
}

impl TimelineHandle {
    /// Open the live timeline of `room`. Thread replies are left out; their roots count them,
    /// and [`Self::open_thread`] shows them.
    ///
    /// # Errors
    /// Returns [`TimelineError::Open`] when the SDK cannot build the timeline.
    #[tracing::instrument(name = "timeline.open", skip_all, fields(room_id = %room.room_id(), session_id = %session_id))]
    pub async fn open(room: &Room, session_id: &CorrelationId) -> Result<Self, TimelineError> {
        let room_id = room.room_id().to_string();
        let timeline = room
            .timeline_builder()
            .with_focus(TimelineFocus::Live {
                hide_threaded_events: true,
            })
            .build()
            .await
            .map_err(|source| TimelineError::Open {
                room_id: room_id.clone(),
                source,
            })?;
        Ok(Self::subscribe(timeline, room_id, session_id).await)
    }

    /// Open the thread of `room` that starts at `root_event_id`: the root, then its replies.
    /// The first page of the thread is loaded before this returns, since a thread timeline
    /// starts with only what the event cache holds. A failed load is logged and the thread
    /// shows what the cache has; sending replies into the thread still works.
    ///
    /// # Errors
    /// [`TimelineError::InvalidEventId`], or [`TimelineError::Open`] when the SDK cannot build
    /// the timeline.
    #[tracing::instrument(name = "timeline.open_thread", skip_all, fields(room_id = %room.room_id(), root = root_event_id, session_id = %session_id))]
    pub async fn open_thread(
        room: &Room,
        root_event_id: &str,
        session_id: &CorrelationId,
    ) -> Result<Self, TimelineError> {
        let thread_root =
            EventId::parse(root_event_id).map_err(|source| TimelineError::InvalidEventId {
                event_id: root_event_id.to_owned(),
                source,
            })?;
        let room_id = room.room_id().to_string();
        let timeline = room
            .timeline_builder()
            .with_focus(TimelineFocus::Thread {
                thread_id: thread_root,
            })
            .build()
            .await
            .map_err(|source| TimelineError::Open {
                room_id: room_id.clone(),
                source,
            })?;
        let handle = Self::subscribe(timeline, room_id, session_id).await;
        if let Err(error) = handle.paginate_back(THREAD_FIRST_PAGE).await {
            tracing::warn!(error = %error, "loading the thread's first page failed");
        }
        Ok(handle)
    }

    /// [`Self::open_thread`] in the room `room_id` of `signed_in`'s account.
    ///
    /// # Errors
    /// [`TimelineError::InvalidRoomId`], [`TimelineError::UnknownRoom`], or as
    /// [`Self::open_thread`].
    pub async fn open_thread_by_id(
        signed_in: &SignedIn,
        room_id: &str,
        root_event_id: &str,
        session_id: &CorrelationId,
    ) -> Result<Self, TimelineError> {
        let id = RoomId::parse(room_id).map_err(|source| TimelineError::InvalidRoomId {
            room_id: room_id.to_owned(),
            source,
        })?;
        let room = signed_in
            .client
            .get_room(&id)
            .ok_or_else(|| TimelineError::UnknownRoom {
                room_id: room_id.to_owned(),
            })?;
        Self::open_thread(&room, root_event_id, session_id).await
    }

    /// Watch who else is typing in this room.
    #[must_use]
    pub fn typing(&self) -> crate::TypingWatch {
        crate::TypingWatch::watch(self.timeline.room())
    }

    async fn subscribe(timeline: Timeline, room_id: String, session_id: &CorrelationId) -> Self {
        #[cfg_attr(
            target_arch = "wasm32",
            allow(
                clippy::arc_with_non_send_sync,
                reason = "the SDK type is !Send on wasm32, where the pump runs on the one browser thread"
            )
        )]
        let timeline = Arc::new(timeline);
        let own_user_id = timeline.room().own_user_id().to_owned();
        let (items, stream) = timeline.subscribe().await;
        let (tx, rx) = mpsc::unbounded_channel();
        let (key_tx, key_rx) = mpsc::unbounded_channel();
        let task = spawn_guarded(forward_timeline(items, stream, own_user_id, tx, key_tx));
        let room = timeline.room().clone();
        let key_backfill = spawn_guarded(key_backfill::fetch_sessions(key_rx, move |id| {
            let room = room.clone();
            async move { fetch_room_key(&room, &id).await }
        }));
        Self {
            timeline,
            room_id,
            session_id: session_id.clone(),
            updates: ListUpdates::new(rx),
            _task: task,
            _key_backfill: key_backfill,
        }
    }

    /// Open the live timeline of the room `room_id` of `signed_in`'s account.
    ///
    /// # Errors
    /// [`TimelineError::InvalidRoomId`], [`TimelineError::UnknownRoom`] when the account has no
    /// such room, or [`TimelineError::Open`].
    pub async fn open_by_id(
        signed_in: &SignedIn,
        room_id: &str,
        session_id: &CorrelationId,
    ) -> Result<Self, TimelineError> {
        let id = RoomId::parse(room_id).map_err(|source| TimelineError::InvalidRoomId {
            room_id: room_id.to_owned(),
            source,
        })?;
        let room = signed_in
            .client
            .get_room(&id)
            .ok_or_else(|| TimelineError::UnknownRoom {
                room_id: room_id.to_owned(),
            })?;
        Self::open(&room, session_id).await
    }

    /// [`Self::open_by_id`], but a room the account has not synced yet is waited for, up to
    /// `wait`, instead of being reported missing at once.
    ///
    /// Right after sign-in the first sync has not delivered any room, so a request to open one
    /// (a link, a command) would otherwise fail for a room the account is in.
    ///
    /// # Errors
    /// As [`Self::open_by_id`]; [`TimelineError::UnknownRoom`] once `wait` has passed.
    #[cfg(not(target_arch = "wasm32"))]
    pub async fn open_by_id_within(
        signed_in: &SignedIn,
        room_id: &str,
        session_id: &CorrelationId,
        wait: std::time::Duration,
    ) -> Result<Self, TimelineError> {
        use tokio::sync::broadcast::error::RecvError;

        let id = RoomId::parse(room_id).map_err(|source| TimelineError::InvalidRoomId {
            room_id: room_id.to_owned(),
            source,
        })?;
        // Subscribe before looking, so a room that arrives in between wakes the wait.
        let mut updates = signed_in.client.subscribe_to_all_room_updates();
        let wait_for_room = async {
            loop {
                if let Some(room) = signed_in.client.get_room(&id) {
                    return Some(room);
                }
                // A lagged receiver missed updates, not the room: look again.
                if matches!(updates.recv().await, Err(RecvError::Closed)) {
                    return None;
                }
            }
        };
        let room = tokio::time::timeout(wait, wait_for_room)
            .await
            .ok()
            .flatten()
            .ok_or_else(|| TimelineError::UnknownRoom {
                room_id: room_id.to_owned(),
            })?;
        Self::open(&room, session_id).await
    }

    /// Load up to `events` older events. Returns `true` when the start of the room is reached.
    ///
    /// # Errors
    /// Returns [`TimelineError::Paginate`] when the request fails.
    pub async fn paginate_back(&self, events: u16) -> Result<bool, TimelineError> {
        self.pager().paginate_back(events).await
    }

    /// A cheap, clonable way to load older events that does not borrow the handle, for
    /// callers that keep the handle behind a lock.
    #[must_use]
    pub fn pager(&self) -> TimelinePager {
        TimelinePager {
            timeline: Arc::clone(&self.timeline),
            room_id: self.room_id.clone(),
            session_id: self.session_id.clone(),
        }
    }

    /// A cheap, clonable way to send to this room that does not borrow the handle, for
    /// callers that keep the handle behind a lock.
    #[must_use]
    pub fn sender(&self) -> TimelineSender {
        TimelineSender {
            timeline: Arc::clone(&self.timeline),
            room_id: self.room_id.clone(),
            session_id: self.session_id.clone(),
        }
    }

    /// Send a plain-text message. It shows up at once as a local echo whose `send_state`
    /// goes `Sending` then `Sent`, or `Failed`.
    ///
    /// # Errors
    /// Returns [`TimelineError::Send`] when the message cannot even be queued.
    pub async fn send_text(&self, body: &str) -> Result<(), TimelineError> {
        self.sender().send_text(body).await
    }
}

/// Sends to one room's timeline. Independent of the [`TimelineHandle`] it came from, which can
/// be dropped first.
#[derive(Clone)]
pub struct TimelineSender {
    timeline: Arc<Timeline>,
    room_id: String,
    session_id: CorrelationId,
}

impl std::fmt::Debug for TimelineSender {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TimelineSender")
            .field("room_id", &self.room_id)
            .finish_non_exhaustive()
    }
}

impl TimelineSender {
    /// Send a plain-text message; see [`TimelineHandle::send_text`].
    ///
    /// # Errors
    /// Returns [`TimelineError::Send`] when the message cannot even be queued.
    #[tracing::instrument(name = "timeline.send", skip_all, fields(room_id = %self.room_id, session_id = %self.session_id))]
    pub async fn send_text(&self, body: &str) -> Result<(), TimelineError> {
        self.send_mentioning(body, &[]).await
    }

    /// Send a text message that mentions `mentions` (see [`crate::mention_content`]); like
    /// [`Self::send_text`] otherwise. In a thread's timeline it goes to the thread.
    ///
    /// # Errors
    /// Returns [`TimelineError::Send`] when the message cannot even be queued.
    #[tracing::instrument(name = "timeline.send_mentioning", skip_all, fields(room_id = %self.room_id, session_id = %self.session_id, mentions = mentions.len()))]
    pub async fn send_mentioning(
        &self,
        body: &str,
        mentions: &[crate::Mention],
    ) -> Result<(), TimelineError> {
        let content: RoomMessageEventContent = crate::mention_content(body, mentions).into();
        self.timeline
            .send(content.into())
            .await
            .map(|_handle| ())
            .map_err(|source| TimelineError::Send {
                room_id: self.room_id.clone(),
                source,
            })
    }

    /// Send a plain-text reply to the event `in_reply_to`. It shows up as a local echo like
    /// [`Self::send_text`], with [`EventItem::in_reply_to`] naming that event.
    ///
    /// # Errors
    /// [`TimelineError::InvalidEventId`] when `in_reply_to` is not an event id;
    /// [`TimelineError::Send`] when the reply cannot even be queued.
    #[tracing::instrument(name = "timeline.send_reply", skip_all, fields(room_id = %self.room_id, session_id = %self.session_id))]
    pub async fn send_reply(&self, body: &str, in_reply_to: &str) -> Result<(), TimelineError> {
        self.send_reply_mentioning(body, &[], in_reply_to).await
    }

    /// Send a reply that mentions `mentions`, as well as the replied-to sender as the SDK adds;
    /// like [`Self::send_reply`] otherwise.
    ///
    /// # Errors
    /// As [`Self::send_reply`].
    #[tracing::instrument(name = "timeline.send_reply_mentioning", skip_all, fields(room_id = %self.room_id, session_id = %self.session_id, mentions = mentions.len()))]
    pub async fn send_reply_mentioning(
        &self,
        body: &str,
        mentions: &[crate::Mention],
        in_reply_to: &str,
    ) -> Result<(), TimelineError> {
        let event_id =
            EventId::parse(in_reply_to).map_err(|source| TimelineError::InvalidEventId {
                event_id: in_reply_to.to_owned(),
                source,
            })?;
        let content = crate::mention_content(body, mentions);
        self.timeline
            .send_reply(content, event_id)
            .await
            .map(|_handle| ())
            .map_err(|source| TimelineError::Send {
                room_id: self.room_id.clone(),
                source,
            })
    }

    /// Upload `bytes` and send them as the file `filename`: a picture when the name says it
    /// is one, a file card otherwise. It shows up at once as a local echo like
    /// [`Self::send_text`] while the upload runs.
    ///
    /// # Errors
    /// Returns [`TimelineError::SendFile`] when the file cannot even be queued.
    #[tracing::instrument(name = "timeline.send_file", skip_all, fields(room_id = %self.room_id, session_id = %self.session_id, bytes = bytes.len()))]
    pub async fn send_file(&self, filename: &str, bytes: Vec<u8>) -> Result<(), TimelineError> {
        let mime_type = crate::content_type(filename)
            .parse()
            .unwrap_or(mime::APPLICATION_OCTET_STREAM);
        let source = AttachmentSource::Data {
            bytes,
            filename: filename.to_owned(),
        };
        self.timeline
            .send_attachment(source, mime_type, AttachmentConfig::default())
            .use_send_queue()
            .await
            .map_err(|source| TimelineError::SendFile {
                room_id: self.room_id.clone(),
                name: filename.to_owned(),
                source,
            })
    }

    /// Add this account's `key` reaction, such as "👍", to the event `event_id`, or take it
    /// back when it is already there. The change shows at once in
    /// [`EventItem::reactions`].
    ///
    /// # Errors
    /// [`TimelineError::InvalidEventId`] when `event_id` is not an event id;
    /// [`TimelineError::React`] when the event is not in the timeline or the reaction cannot
    /// be queued.
    #[tracing::instrument(name = "timeline.toggle_reaction", skip_all, fields(room_id = %self.room_id, session_id = %self.session_id))]
    pub async fn toggle_reaction(&self, event_id: &str, key: &str) -> Result<(), TimelineError> {
        let parsed = EventId::parse(event_id).map_err(|source| TimelineError::InvalidEventId {
            event_id: event_id.to_owned(),
            source,
        })?;
        let added = self
            .timeline
            .toggle_reaction(&TimelineEventItemId::EventId(parsed), key)
            .await
            .map_err(|source| TimelineError::React {
                room_id: self.room_id.clone(),
                event_id: event_id.to_owned(),
                key: key.to_owned(),
                source,
            })?;
        tracing::debug!(added, "reaction toggled");
        Ok(())
    }

    /// Tell the room whether this account is typing. Safe to call on every keystroke: the SDK
    /// sends at most one "typing" notice every few seconds, and the server ends it on its own
    /// when no new one follows.
    ///
    /// # Errors
    /// [`TimelineError::Typing`] when the notice cannot be sent.
    #[tracing::instrument(name = "timeline.set_typing", skip_all, fields(room_id = %self.room_id, session_id = %self.session_id))]
    pub async fn set_typing(&self, typing: bool) -> Result<(), TimelineError> {
        self.timeline
            .room()
            .typing_notice(typing)
            .await
            .map_err(|source| TimelineError::Typing {
                room_id: self.room_id.clone(),
                source,
            })
    }

    /// Replaces the text of a message this account sent. The timeline shows the new text, marked
    /// edited, once the edit is sent.
    ///
    /// # Errors
    /// [`TimelineError::InvalidEventId`] for a malformed id; [`TimelineError::Edit`] when the
    /// event is not in the timeline, cannot be edited (not this account's, not text), or the edit
    /// fails to send.
    #[tracing::instrument(name = "timeline.edit", skip_all, fields(room_id = %self.room_id, session_id = %self.session_id))]
    pub async fn edit(&self, event_id: &str, body: &str) -> Result<(), TimelineError> {
        let parsed = EventId::parse(event_id).map_err(|source| TimelineError::InvalidEventId {
            event_id: event_id.to_owned(),
            source,
        })?;
        self.timeline
            .edit(
                &TimelineEventItemId::EventId(parsed),
                EditedContent::RoomMessage(RoomMessageEventContentWithoutRelation::text_plain(
                    body,
                )),
            )
            .await
            .map_err(|source| TimelineError::Edit {
                room_id: self.room_id.clone(),
                event_id: event_id.to_owned(),
                source,
            })?;
        tracing::debug!("message edited");
        Ok(())
    }

    /// Deletes (redacts) a message. The timeline shows it as deleted once the server has it.
    ///
    /// # Errors
    /// [`TimelineError::InvalidEventId`] for a malformed id; [`TimelineError::Redact`] when the
    /// event is not in the timeline or the server refuses, such as for someone else's message
    /// without the power to delete it.
    #[tracing::instrument(name = "timeline.redact", skip_all, fields(room_id = %self.room_id, session_id = %self.session_id))]
    pub async fn redact(&self, event_id: &str) -> Result<(), TimelineError> {
        let parsed = EventId::parse(event_id).map_err(|source| TimelineError::InvalidEventId {
            event_id: event_id.to_owned(),
            source,
        })?;
        self.timeline
            .redact(&TimelineEventItemId::EventId(parsed), None)
            .await
            .map_err(|source| TimelineError::Redact {
                room_id: self.room_id.clone(),
                event_id: event_id.to_owned(),
                source,
            })?;
        tracing::debug!("message deleted");
        Ok(())
    }

    /// Marks the latest event in the room read: a public read receipt, which clears its
    /// unread counts once the homeserver has it, and the `m.fully_read` marker, which is where
    /// the "new messages" line goes next time the room is opened, here and in other clients.
    /// Both go in one request. Resolves `false` when there was no event to mark.
    ///
    /// # Errors
    /// [`TimelineError::MarkRead`] when the request fails.
    #[tracing::instrument(name = "timeline.mark_read", skip_all, fields(room_id = %self.room_id, session_id = %self.session_id))]
    pub async fn mark_read(&self) -> Result<bool, TimelineError> {
        let Some(latest) = self.timeline.latest_event_id().await else {
            // Nothing to point a receipt at; clears a "marked unread" flag, as the SDK does.
            return self
                .timeline
                .mark_as_read(ReceiptType::Read)
                .await
                .map_err(|source| TimelineError::MarkRead {
                    room_id: self.room_id.clone(),
                    source,
                });
        };
        // The timeline drops either part that would not move its marker forward.
        self.timeline
            .send_multiple_receipts(
                Receipts::new()
                    .fully_read_marker(latest.clone())
                    .public_read_receipt(latest),
            )
            .await
            .map_err(|source| TimelineError::MarkRead {
                room_id: self.room_id.clone(),
                source,
            })?;
        tracing::debug!("room marked read and fully read");
        Ok(true)
    }
}

/// Loads older events into one room's timeline. Independent of the [`TimelineHandle`] it came
/// from, which can be dropped first.
#[derive(Clone)]
pub struct TimelinePager {
    timeline: Arc<Timeline>,
    room_id: String,
    session_id: CorrelationId,
}

impl std::fmt::Debug for TimelinePager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TimelinePager")
            .field("room_id", &self.room_id)
            .finish_non_exhaustive()
    }
}

impl TimelinePager {
    /// Load older events; see [`TimelineHandle::paginate_back`].
    ///
    /// # Errors
    /// Returns [`TimelineError::Paginate`] when the request fails.
    #[tracing::instrument(name = "timeline.paginate_back", skip(self), fields(room_id = %self.room_id, session_id = %self.session_id))]
    pub async fn paginate_back(&self, events: u16) -> Result<bool, TimelineError> {
        self.timeline
            .paginate_backwards(events)
            .await
            .map_err(|source| TimelineError::Paginate {
                room_id: self.room_id.clone(),
                source,
            })
    }
}

/// Fetch the key of Megolm session `session_id` in `room` from the key backup.
async fn fetch_room_key(room: &Room, session_id: &str) -> key_backfill::Fetched {
    match room
        .client()
        .encryption()
        .backups()
        .download_room_key(room.room_id(), session_id)
        .await
    {
        Ok(true) => key_backfill::Fetched::Imported,
        Ok(false) => key_backfill::Fetched::NoBackupKey,
        Err(_) => key_backfill::Fetched::Failed,
    }
}

/// The items a diff puts in the list.
fn inserted_items<T>(diff: &matrix_sdk_ui::eyeball_im::VectorDiff<T>) -> Vec<&T> {
    use matrix_sdk_ui::eyeball_im::VectorDiff;
    match diff {
        VectorDiff::Append { values } | VectorDiff::Reset { values } => values.iter().collect(),
        VectorDiff::PushFront { value }
        | VectorDiff::PushBack { value }
        | VectorDiff::Insert { value, .. }
        | VectorDiff::Set { value, .. } => vec![value],
        VectorDiff::Clear
        | VectorDiff::PopFront
        | VectorDiff::PopBack
        | VectorDiff::Remove { .. }
        | VectorDiff::Truncate { .. } => Vec::new(),
    }
}

/// Ask for the key of each undecryptable message among `items` not asked for before.
fn request_missing_keys<'a>(
    items: impl IntoIterator<Item = &'a Arc<matrix_sdk_ui::timeline::TimelineItem>>,
    asked: &mut key_backfill::AskedSessions,
    keys: &mpsc::UnboundedSender<String>,
) {
    let ids = items
        .into_iter()
        .filter_map(|item| item.as_event())
        .filter_map(|event| key_backfill::missing_session_id(event.content()));
    for id in asked.take_new(ids) {
        // The fetch task only stops with the handle, which stops this pump too.
        if keys.send(id).is_err() {
            break;
        }
    }
}

async fn forward_timeline(
    items: matrix_sdk_ui::eyeball_im::Vector<Arc<matrix_sdk_ui::timeline::TimelineItem>>,
    stream: impl futures_util::Stream<
        Item = Vec<
            matrix_sdk_ui::eyeball_im::VectorDiff<Arc<matrix_sdk_ui::timeline::TimelineItem>>,
        >,
    >,
    own_user_id: matrix_sdk::ruma::OwnedUserId,
    tx: mpsc::UnboundedSender<Vec<ListDiff<TimelineItem>>>,
    keys: mpsc::UnboundedSender<String>,
) {
    use futures_util::StreamExt as _;
    let mut asked = key_backfill::AskedSessions::default();
    request_missing_keys(&items, &mut asked, &keys);
    let initial = ListDiff::Reset {
        values: items
            .iter()
            .map(|item| map_timeline_item(item, &own_user_id))
            .collect(),
    };
    if tx.send(vec![initial]).is_err() {
        return;
    }
    let mut stream = std::pin::pin!(stream);
    while let Some(batch) = stream.next().await {
        request_missing_keys(batch.iter().flat_map(inserted_items), &mut asked, &keys);
        let diffs = batch
            .into_iter()
            .map(|diff| ListDiff::from(diff.map(|item| map_timeline_item(&item, &own_user_id))))
            .collect();
        if tx.send(diffs).is_err() {
            break;
        }
    }
}
