//! An in-memory stand-in for the client API the UI uses, so UI tests need no homeserver.
//!
//! Behind the `fake` feature. State lives in memory; any operation can be told to fail, and
//! then returns a [`FakeError`] instead of the SDK's errors, which cannot be built by hand.
//! No `matrix-sdk` type appears in this module's public surface.

#![allow(
    clippy::significant_drop_tightening,
    reason = "each method holds the one state lock for its whole body, on purpose"
)]

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use matrix_sdk::ruma::UserId;

use crate::{
    AuthKind, BackupStatus, CorrelationId, Decryption, EncryptionStatus, EventItem, EventRef,
    ItemBody, ItemContent, Media, MediaSize, Membership, NewRoom, OlderHistory, QuotedEvent,
    Reaction, RecoveryStatus, ReplyQuote, RoomKind, RoomMember, RoomPrivacy, RoomSummary,
    SendState, Sender, StartDmError, SyncStatus, TimelineItem, UnreadCounts, VerificationState,
    dm_target,
};

/// An operation of [`FakeClient`] that can be scripted to fail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Operation {
    SignInPassword,
    SignInOauth,
    Restore,
    SignOut,
    RoomList,
    OpenTimeline,
    PaginateBack,
    SendMessage,
    SendFile,
    React,
    Edit,
    Redact,
    FetchMedia,
    MarkRead,
    Typing,
    CreateRoom,
    AcceptInvite,
    DeclineInvite,
    StartDm,
    EncryptionStatus,
    VerificationState,
    Recover,
    SetupRecovery,
    Verify,
    RestartSync,
    Members,
}

/// Why a [`FakeClient`] operation failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FakeError {
    #[error("{operation:?} was scripted to fail: {message}")]
    Scripted {
        operation: Operation,
        message: String,
    },
    #[error("the username or password is wrong")]
    Rejected,
    #[error("{operation:?} needs a signed-in session")]
    SignedOut { operation: Operation },
    #[error("there is no saved session to restore")]
    NothingToRestore,
    #[error("there is no room {room_id}")]
    UnknownRoom { room_id: String },
    #[error("the recovery key or passphrase is not valid")]
    InvalidRecoveryKey,
    #[error("there is no verification to do that on")]
    NoVerification,
    #[error("a key backup already exists")]
    BackupExists,
    #[error("{user_id} is not a Matrix user id")]
    InvalidUserId { user_id: String },
    #[error("a direct message needs someone other than yourself")]
    OwnUserId,
    #[error("{room_id} is not a direct message")]
    NotDirect { room_id: String },
    #[error("there is no event {event_id} in {room_id}")]
    UnknownEvent { room_id: String, event_id: String },
    #[error("{event_id} in {room_id} is not this account's text message")]
    NotEditable { room_id: String, event_id: String },
    #[error("{event_id} in {room_id} is not this account's message")]
    NotDeletable { room_id: String, event_id: String },
    #[error("there is no media {key}")]
    UnknownMedia { key: String },
}

/// The signed-in account, as the UI sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeSession {
    pub user_id: String,
    pub auth_kind: AuthKind,
    pub session_id: CorrelationId,
}

struct Failure {
    message: String,
    /// `None`: until cleared.
    remaining: Option<u32>,
}

struct State {
    password: Option<(String, String)>,
    oauth_user: String,
    session: Option<FakeSession>,
    saved: Option<FakeSession>,
    rooms: Vec<RoomSummary>,
    timelines: HashMap<String, Vec<TimelineItem>>,
    /// Items older than each room's timeline, oldest first, that paging back reveals.
    history: HashMap<String, Vec<TimelineItem>>,
    status: EncryptionStatus,
    verification: VerificationState,
    recovery_key: Option<String>,
    recovery_passphrase: Option<String>,
    flow_active: bool,
    incoming: Option<String>,
    session_ended: bool,
    /// A sync status change not yet read.
    sync_status: Option<SyncStatus>,
    /// An encryption status change not yet read.
    status_change: Option<EncryptionStatus>,
    sync_restarts: u32,
    /// Read receipts sent, by room id.
    receipts: HashMap<String, u32>,
    failures: HashMap<Operation, Failure>,
    next_local: u64,
    /// The direct message room with each user, by user id.
    dms: HashMap<String, String>,
    /// Uploaded files' bytes, by `mxc://` URI.
    media: HashMap<String, Vec<u8>>,
    /// The last typing notice this account sent in each room.
    typing_sent: HashMap<String, bool>,
    /// Who else is typing in each room, not yet read.
    others_typing: HashMap<String, Vec<String>>,
    members: HashMap<String, Vec<RoomMember>>,
}

/// What one [`FakeClient::paginate_back`] revealed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OlderPage {
    /// The revealed items, oldest first; they now head the room's timeline.
    pub items: Vec<TimelineItem>,
    /// No older items are left.
    pub reached_start: bool,
}

/// A fake homeserver-backed client. Cheap to clone; clones share one state.
#[derive(Clone)]
pub struct FakeClient {
    state: Arc<Mutex<State>>,
}

impl fmt::Debug for FakeClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FakeClient").finish_non_exhaustive()
    }
}

impl Default for FakeClient {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeClient {
    /// No account, no rooms; encryption status unknown.
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(State {
                password: None,
                oauth_user: "@oauth:example.org".to_owned(),
                session: None,
                saved: None,
                rooms: Vec::new(),
                timelines: HashMap::new(),
                history: HashMap::new(),
                status: EncryptionStatus {
                    recovery: RecoveryStatus::Unknown,
                    backup: BackupStatus::Disabled,
                    older_history: OlderHistory::Unknown,
                },
                verification: VerificationState::Requested,
                recovery_key: None,
                recovery_passphrase: None,
                flow_active: false,
                incoming: None,
                session_ended: false,
                sync_status: None,
                status_change: None,
                sync_restarts: 0,
                receipts: HashMap::new(),
                failures: HashMap::new(),
                next_local: 0,
                dms: HashMap::new(),
                media: HashMap::new(),
                typing_sent: HashMap::new(),
                others_typing: HashMap::new(),
                members: HashMap::new(),
            })),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Accept this username and password.
    #[must_use]
    pub fn with_account(self, user_id: &str, password: &str) -> Self {
        self.state().password = Some((user_id.to_owned(), password.to_owned()));
        self
    }

    /// Add a joined room with these timeline items.
    #[must_use]
    pub fn with_room(self, room: RoomSummary, items: Vec<TimelineItem>) -> Self {
        {
            let mut state = self.state();
            state.timelines.insert(room.room_id.clone(), items);
            state.rooms.push(room);
        }
        self
    }

    /// Give `room_id` these joined members.
    #[must_use]
    pub fn with_members(self, room_id: &str, members: Vec<RoomMember>) -> Self {
        self.state().members.insert(room_id.to_owned(), members);
        self
    }

    /// Give `room_id` these items, oldest first, before its timeline, for paging back to find.
    #[must_use]
    pub fn with_history(self, room_id: &str, items: Vec<TimelineItem>) -> Self {
        self.state().history.insert(room_id.to_owned(), items);
        self
    }

    /// Accept this recovery key; `recover` with any other text fails.
    #[must_use]
    pub fn with_recovery_key(self, key: &str) -> Self {
        self.state().recovery_key = Some(key.to_owned());
        self
    }

    /// Make the next call of `operation` fail with `message`.
    pub fn fail_next(&self, operation: Operation, message: &str) {
        self.script(operation, message, Some(1));
    }

    /// Make every call of `operation` fail with `message` until [`Self::clear_failures`].
    pub fn fail_always(&self, operation: Operation, message: &str) {
        self.script(operation, message, None);
    }

    pub fn clear_failures(&self) {
        self.state().failures.clear();
    }

    fn script(&self, operation: Operation, message: &str, remaining: Option<u32>) {
        self.state().failures.insert(
            operation,
            Failure {
                message: message.to_owned(),
                remaining,
            },
        );
    }

    pub fn set_encryption_status(&self, status: EncryptionStatus) {
        self.state().status = status;
    }

    pub fn set_verification_state(&self, verification: VerificationState) {
        self.state().verification = verification;
    }

    /// Store `bytes` as the file at `mxc`, for [`Self::fetch_media`].
    pub fn set_media(&self, mxc: &str, bytes: Vec<u8>) {
        self.state().media.insert(mxc.to_owned(), bytes);
    }

    /// The stored file behind `media`. The fake has no thumbnails: every size is the file.
    ///
    /// # Errors
    /// A scripted failure, [`FakeError::SignedOut`], or [`FakeError::UnknownMedia`].
    #[allow(clippy::unused_async, reason = "same shape as the real async API")]
    pub async fn fetch_media(&self, media: &Media, size: MediaSize) -> Result<Vec<u8>, FakeError> {
        let _ = size;
        let mut state = self.state();
        Self::check(&mut state, Operation::FetchMedia)?;
        Self::signed_in(&state, Operation::FetchMedia)?;
        state
            .media
            .get(media.key())
            .cloned()
            .ok_or_else(|| FakeError::UnknownMedia {
                key: media.key().to_owned(),
            })
    }

    fn check(state: &mut State, operation: Operation) -> Result<(), FakeError> {
        let Some(failure) = state.failures.get_mut(&operation) else {
            return Ok(());
        };
        let message = failure.message.clone();
        match &mut failure.remaining {
            Some(1) => {
                state.failures.remove(&operation);
            }
            Some(left) => *left = left.saturating_sub(1),
            None => {}
        }
        Err(FakeError::Scripted { operation, message })
    }

    fn signed_in(state: &State, operation: Operation) -> Result<&FakeSession, FakeError> {
        state
            .session
            .as_ref()
            .ok_or(FakeError::SignedOut { operation })
    }

    fn start_session(state: &mut State, user_id: &str, auth_kind: AuthKind) -> FakeSession {
        let session = FakeSession {
            user_id: user_id.to_owned(),
            auth_kind,
            session_id: CorrelationId::new(),
        };
        state.session = Some(session.clone());
        state.saved = Some(session.clone());
        session
    }

    /// # Errors
    /// [`FakeError::Rejected`] unless the pair matches [`Self::with_account`].
    #[allow(clippy::unused_async, reason = "same shape as the real async API")]
    pub async fn sign_in_with_password(
        &self,
        username: &str,
        password: &str,
    ) -> Result<FakeSession, FakeError> {
        let mut state = self.state();
        Self::check(&mut state, Operation::SignInPassword)?;
        let accepted = state
            .password
            .as_ref()
            .is_some_and(|(user, pw)| user == username && pw == password);
        if !accepted {
            return Err(FakeError::Rejected);
        }
        Ok(Self::start_session(
            &mut state,
            username,
            AuthKind::Password,
        ))
    }

    /// The OIDC entry point: the fake signs in at once, as if the browser step succeeded.
    ///
    /// # Errors
    /// [`FakeError::Scripted`] when scripted to fail.
    #[allow(clippy::unused_async, reason = "same shape as the real async API")]
    pub async fn sign_in_with_oauth(&self) -> Result<FakeSession, FakeError> {
        let mut state = self.state();
        Self::check(&mut state, Operation::SignInOauth)?;
        let user = state.oauth_user.clone();
        Ok(Self::start_session(&mut state, &user, AuthKind::Oidc))
    }

    /// Restore the last signed-in session without a password.
    ///
    /// # Errors
    /// [`FakeError::NothingToRestore`] after sign-out or before any sign-in.
    #[allow(clippy::unused_async, reason = "same shape as the real async API")]
    pub async fn restore(&self) -> Result<FakeSession, FakeError> {
        let mut state = self.state();
        Self::check(&mut state, Operation::Restore)?;
        let saved = state.saved.clone().ok_or(FakeError::NothingToRestore)?;
        let session = FakeSession {
            session_id: CorrelationId::new(),
            ..saved
        };
        state.session = Some(session.clone());
        Ok(session)
    }

    /// End the session and forget the saved one. A scripted failure still ends both, as the
    /// real sign-out does: its server logout is best effort and its local steps always run.
    ///
    /// # Errors
    /// [`FakeError::SignedOut`] when nobody is signed in; the scripted failure.
    #[allow(clippy::unused_async, reason = "same shape as the real async API")]
    pub async fn sign_out(&self) -> Result<(), FakeError> {
        let mut state = self.state();
        Self::signed_in(&state, Operation::SignOut)?;
        let scripted = Self::check(&mut state, Operation::SignOut);
        state.session = None;
        state.saved = None;
        scripted
    }

    /// # Errors
    /// [`FakeError::SignedOut`] when nobody is signed in.
    #[allow(clippy::unused_async, reason = "same shape as the real async API")]
    pub async fn room_list(&self) -> Result<Vec<RoomSummary>, FakeError> {
        let mut state = self.state();
        Self::check(&mut state, Operation::RoomList)?;
        Self::signed_in(&state, Operation::RoomList)?;
        Ok(state.rooms.clone())
    }

    /// The joined members of `room_id`: those given with [`Self::with_members`], none otherwise.
    ///
    /// # Errors
    /// [`FakeError::UnknownRoom`] for a room that was not added.
    #[allow(clippy::unused_async, reason = "same shape as the real async API")]
    pub async fn members(&self, room_id: &str) -> Result<Vec<RoomMember>, FakeError> {
        let mut state = self.state();
        Self::check(&mut state, Operation::Members)?;
        Self::signed_in(&state, Operation::Members)?;
        if !state.timelines.contains_key(room_id) {
            return Err(FakeError::UnknownRoom {
                room_id: room_id.to_owned(),
            });
        }
        Ok(state.members.get(room_id).cloned().unwrap_or_default())
    }

    /// The items of `room_id`'s timeline, oldest first. Thread replies are left out, as the
    /// real room timeline does; their roots count them.
    ///
    /// # Errors
    /// [`FakeError::UnknownRoom`] for a room that was not added.
    #[allow(clippy::unused_async, reason = "same shape as the real async API")]
    pub async fn open_timeline(&self, room_id: &str) -> Result<Vec<TimelineItem>, FakeError> {
        let mut state = self.state();
        Self::check(&mut state, Operation::OpenTimeline)?;
        Self::signed_in(&state, Operation::OpenTimeline)?;
        let items = state
            .timelines
            .get(room_id)
            .ok_or_else(|| FakeError::UnknownRoom {
                room_id: room_id.to_owned(),
            })?;
        Ok(items
            .iter()
            .filter(
                |item| !matches!(&item.body, ItemBody::Event(event) if event.thread_root.is_some()),
            )
            .cloned()
            .collect())
    }

    /// Move up to `count` of the newest items still hidden before `room_id`'s timeline onto
    /// its front, as the real timeline does when it paginates backwards.
    ///
    /// # Errors
    /// [`FakeError::UnknownRoom`] for a room that was not added.
    #[allow(clippy::unused_async, reason = "same shape as the real async API")]
    pub async fn paginate_back(&self, room_id: &str, count: u16) -> Result<OlderPage, FakeError> {
        let mut state = self.state();
        Self::check(&mut state, Operation::PaginateBack)?;
        Self::signed_in(&state, Operation::PaginateBack)?;
        if !state.timelines.contains_key(room_id) {
            return Err(FakeError::UnknownRoom {
                room_id: room_id.to_owned(),
            });
        }
        let hidden = state.history.entry(room_id.to_owned()).or_default();
        let keep = hidden.len().saturating_sub(usize::from(count));
        let items = hidden.split_off(keep);
        let reached_start = hidden.is_empty();
        if let Some(timeline) = state.timelines.get_mut(room_id) {
            timeline.splice(0..0, items.iter().cloned());
        }
        Ok(OlderPage {
            items,
            reached_start,
        })
    }

    /// Append a text message from the signed-in user, already `Sent`.
    ///
    /// # Errors
    /// [`FakeError::UnknownRoom`] for a room that was not added.
    #[allow(clippy::unused_async, reason = "same shape as the real async API")]
    pub async fn send_message(&self, room_id: &str, body: &str) -> Result<(), FakeError> {
        self.append_own_text(room_id, body, None, None)
    }

    /// The thread of `room_id` that starts at the event `root`: the root, then its replies,
    /// oldest first.
    ///
    /// # Errors
    /// [`FakeError::UnknownRoom`] for a room that was not added.
    #[allow(clippy::unused_async, reason = "same shape as the real async API")]
    pub async fn open_thread(
        &self,
        room_id: &str,
        root: &str,
    ) -> Result<Vec<TimelineItem>, FakeError> {
        let mut state = self.state();
        Self::check(&mut state, Operation::OpenTimeline)?;
        Self::signed_in(&state, Operation::OpenTimeline)?;
        let items = state
            .timelines
            .get(room_id)
            .ok_or_else(|| FakeError::UnknownRoom {
                room_id: room_id.to_owned(),
            })?;
        Ok(items
            .iter()
            .filter(|item| match &item.body {
                ItemBody::Event(event) => {
                    remote_id(event) == Some(root) || event.thread_root.as_deref() == Some(root)
                }
                _ => false,
            })
            .cloned()
            .collect())
    }

    /// Append a reply from the signed-in user to the thread at `root`, already `Sent`, and
    /// count it on the root.
    ///
    /// # Errors
    /// [`FakeError::UnknownRoom`] for a room that was not added.
    #[allow(clippy::unused_async, reason = "same shape as the real async API")]
    pub async fn send_thread_message(
        &self,
        room_id: &str,
        root: &str,
        body: &str,
    ) -> Result<(), FakeError> {
        self.append_own_text(room_id, body, Some(root), None)
    }

    /// Append a text reply from the signed-in user to the event `in_reply_to`, already
    /// `Sent`. The quote names the replied-to event as loaded when it is in the room's
    /// timeline, and as not loaded otherwise.
    ///
    /// # Errors
    /// [`FakeError::UnknownRoom`] for a room that was not added.
    #[allow(clippy::unused_async, reason = "same shape as the real async API")]
    pub async fn send_reply(
        &self,
        room_id: &str,
        in_reply_to: &str,
        body: &str,
    ) -> Result<(), FakeError> {
        self.append_own_text(room_id, body, None, Some(in_reply_to))
    }

    /// Add the signed-in user's `key` reaction to the event `event_id`, or take it back
    /// when it is already there. A key nobody uses any more goes away.
    ///
    /// # Errors
    /// [`FakeError::UnknownRoom`] for a room that was not added;
    /// [`FakeError::UnknownEvent`] for an event not in its timeline.
    #[allow(clippy::unused_async, reason = "same shape as the real async API")]
    pub async fn toggle_reaction(
        &self,
        room_id: &str,
        event_id: &str,
        key: &str,
    ) -> Result<(), FakeError> {
        let mut state = self.state();
        Self::check(&mut state, Operation::React)?;
        Self::signed_in(&state, Operation::React)?;
        let items = state
            .timelines
            .get_mut(room_id)
            .ok_or_else(|| FakeError::UnknownRoom {
                room_id: room_id.to_owned(),
            })?;
        let event = items
            .iter_mut()
            .find_map(|item| match &mut item.body {
                ItemBody::Event(event) if remote_id(event) == Some(event_id) => Some(event),
                _ => None,
            })
            .ok_or_else(|| FakeError::UnknownEvent {
                room_id: room_id.to_owned(),
                event_id: event_id.to_owned(),
            })?;
        toggle_own_reaction(&mut event.reactions, key);
        Ok(())
    }

    /// Send a read receipt for `room_id`: its unread counts go back to zero.
    ///
    /// # Errors
    /// [`FakeError::UnknownRoom`] for a room that was not added.
    #[allow(clippy::unused_async, reason = "same shape as the real async API")]
    pub async fn mark_read(&self, room_id: &str) -> Result<(), FakeError> {
        let mut state = self.state();
        Self::check(&mut state, Operation::MarkRead)?;
        Self::signed_in(&state, Operation::MarkRead)?;
        let room = state
            .rooms
            .iter_mut()
            .find(|room| room.room_id == room_id)
            .ok_or_else(|| FakeError::UnknownRoom {
                room_id: room_id.to_owned(),
            })?;
        room.unread = UnreadCounts::default();
        let sent = state.receipts.entry(room_id.to_owned()).or_default();
        *sent = sent.saturating_add(1);
        Ok(())
    }

    /// How many read receipts [`Self::mark_read`] has sent for `room_id`.
    #[must_use]
    pub fn receipts_sent(&self, room_id: &str) -> u32 {
        self.state().receipts.get(room_id).copied().unwrap_or(0)
    }

    /// Replace the text of the event `event_id`, which this account sent, and mark it edited.
    ///
    /// # Errors
    /// [`FakeError::UnknownRoom`] for a room that was not added;
    /// [`FakeError::UnknownEvent`] for an event not in its timeline;
    /// [`FakeError::NotEditable`] for someone else's event or one that is not text.
    #[allow(clippy::unused_async, reason = "same shape as the real async API")]
    pub async fn edit(&self, room_id: &str, event_id: &str, body: &str) -> Result<(), FakeError> {
        let mut state = self.state();
        Self::check(&mut state, Operation::Edit)?;
        Self::signed_in(&state, Operation::Edit)?;
        let items = state
            .timelines
            .get_mut(room_id)
            .ok_or_else(|| FakeError::UnknownRoom {
                room_id: room_id.to_owned(),
            })?;
        let event = items
            .iter_mut()
            .find_map(|item| match &mut item.body {
                ItemBody::Event(event) if remote_id(event) == Some(event_id) => Some(event),
                _ => None,
            })
            .ok_or_else(|| FakeError::UnknownEvent {
                room_id: room_id.to_owned(),
                event_id: event_id.to_owned(),
            })?;
        let own_text =
            event.send_state.is_some() && matches!(event.content, ItemContent::Text { .. });
        if !own_text {
            return Err(FakeError::NotEditable {
                room_id: room_id.to_owned(),
                event_id: event_id.to_owned(),
            });
        }
        event.content = ItemContent::Text {
            body: body.to_owned(),
        };
        event.edited = true;
        Ok(())
    }

    /// Delete the event `event_id`, which this account sent: it stays in the timeline as a
    /// redacted placeholder, the way the server shows it.
    ///
    /// # Errors
    /// [`FakeError::UnknownRoom`] for a room that was not added;
    /// [`FakeError::UnknownEvent`] for an event not in its timeline;
    /// [`FakeError::NotDeletable`] for someone else's event.
    #[allow(clippy::unused_async, reason = "same shape as the real async API")]
    pub async fn redact(&self, room_id: &str, event_id: &str) -> Result<(), FakeError> {
        let mut state = self.state();
        Self::check(&mut state, Operation::Redact)?;
        Self::signed_in(&state, Operation::Redact)?;
        let items = state
            .timelines
            .get_mut(room_id)
            .ok_or_else(|| FakeError::UnknownRoom {
                room_id: room_id.to_owned(),
            })?;
        let event = items
            .iter_mut()
            .find_map(|item| match &mut item.body {
                ItemBody::Event(event) if remote_id(event) == Some(event_id) => Some(event),
                _ => None,
            })
            .ok_or_else(|| FakeError::UnknownEvent {
                room_id: room_id.to_owned(),
                event_id: event_id.to_owned(),
            })?;
        if event.send_state.is_none() {
            return Err(FakeError::NotDeletable {
                room_id: room_id.to_owned(),
                event_id: event_id.to_owned(),
            });
        }
        event.content = ItemContent::Unsupported {
            event_type: "redacted".to_owned(),
        };
        event.reactions.clear();
        event.edited = false;
        Ok(())
    }

    /// Append the file `filename` from the signed-in user, already `Sent`: a picture when the
    /// name says it is one, a file card otherwise. Its media is a made-up `mxc://` URI.
    ///
    /// # Errors
    /// [`FakeError::UnknownRoom`] for a room that was not added.
    #[allow(clippy::unused_async, reason = "same shape as the real async API")]
    pub async fn send_file(
        &self,
        room_id: &str,
        filename: &str,
        bytes: &[u8],
    ) -> Result<(), FakeError> {
        let content = Self::file_content(filename, bytes);
        self.append_own(room_id, Operation::SendFile, content, None, None)
    }

    /// Append the file `filename` from the signed-in user to the thread at `root`, already
    /// `Sent`, and count it on the root; like [`Self::send_file`] otherwise.
    ///
    /// # Errors
    /// [`FakeError::UnknownRoom`] for a room that was not added.
    #[allow(clippy::unused_async, reason = "same shape as the real async API")]
    pub async fn send_thread_file(
        &self,
        room_id: &str,
        root: &str,
        filename: &str,
        bytes: &[u8],
    ) -> Result<(), FakeError> {
        let content = Self::file_content(filename, bytes);
        self.append_own(room_id, Operation::SendFile, content, Some(root), None)
    }

    /// What a sent file shows as: a picture when the name says it is one, a file card
    /// otherwise. Its media is a made-up `mxc://` URI.
    fn file_content(filename: &str, bytes: &[u8]) -> ItemContent {
        let media = Media::plain(&format!("mxc://fake.local/sent-{filename}"));
        if crate::is_image(filename) {
            ItemContent::Image {
                body: filename.to_owned(),
                media,
                width: None,
                height: None,
            }
        } else {
            ItemContent::File {
                name: filename.to_owned(),
                size: u64::try_from(bytes.len()).ok(),
                media,
            }
        }
    }

    fn append_own_text(
        &self,
        room_id: &str,
        body: &str,
        thread_root: Option<&str>,
        in_reply_to: Option<&str>,
    ) -> Result<(), FakeError> {
        let content = ItemContent::Text {
            body: body.to_owned(),
        };
        self.append_own(
            room_id,
            Operation::SendMessage,
            content,
            thread_root,
            in_reply_to,
        )
    }

    fn append_own(
        &self,
        room_id: &str,
        operation: Operation,
        content: ItemContent,
        thread_root: Option<&str>,
        in_reply_to: Option<&str>,
    ) -> Result<(), FakeError> {
        let mut state = self.state();
        Self::check(&mut state, operation)?;
        let user_id = Self::signed_in(&state, operation)?.user_id.clone();
        state.next_local = state.next_local.saturating_add(1);
        let local = format!("local-{}", state.next_local);
        let in_reply_to = in_reply_to.map(|event_id| ReplyQuote {
            event_id: event_id.to_owned(),
            quoted: state
                .timelines
                .get(room_id)
                .into_iter()
                .flatten()
                .find_map(|item| match &item.body {
                    ItemBody::Event(event) if remote_id(event) == Some(event_id) => {
                        Some(QuotedEvent {
                            sender: event.sender.clone(),
                            content: event.content.clone(),
                        })
                    }
                    _ => None,
                }),
        });
        let item = TimelineItem {
            id: local.clone(),
            body: ItemBody::Event(Box::new(EventItem {
                event_ref: EventRef::LocalEcho {
                    transaction_id: local,
                },
                sender: Sender {
                    avatar: None,
                    user_id,
                    display_name: None,
                },
                timestamp_ms: 0,
                content,
                decryption: Decryption::Plain,
                send_state: Some(SendState::Sent),
                thread_root: thread_root.map(ToOwned::to_owned),
                thread_replies: 0,
                in_reply_to,
                reactions: Vec::new(),
                edited: false,
                highlighted: false,
            })),
        };
        let items = state
            .timelines
            .get_mut(room_id)
            .ok_or_else(|| FakeError::UnknownRoom {
                room_id: room_id.to_owned(),
            })?;
        if let Some(root) = thread_root {
            for item in items.iter_mut() {
                if let ItemBody::Event(event) = &mut item.body
                    && remote_id(event) == Some(root)
                {
                    event.thread_replies = event.thread_replies.saturating_add(1);
                }
            }
        }
        items.push(item);
        Ok(())
    }

    /// Add `room` to the room list, joined and with an empty timeline, and return its row.
    ///
    /// # Errors
    /// [`FakeError::SignedOut`] when nobody is signed in.
    #[allow(clippy::unused_async, reason = "same shape as the real async API")]
    pub async fn create_room(&self, room: &NewRoom) -> Result<RoomSummary, FakeError> {
        let mut state = self.state();
        Self::check(&mut state, Operation::CreateRoom)?;
        Self::signed_in(&state, Operation::CreateRoom)?;
        state.next_local = state.next_local.saturating_add(1);
        let room_id = format!("!created-{}:fake.invalid", state.next_local);
        let name = room.name.trim();
        let summary = RoomSummary {
            call: Vec::new(),
            avatar: None,
            display_name: if name.is_empty() {
                room_id.clone()
            } else {
                name.to_owned()
            },
            room_id,
            encrypted: room.privacy == RoomPrivacy::Private,
            unread: UnreadCounts::default(),
            membership: Membership::Joined,
            kind: RoomKind::Room,
        };
        state.timelines.insert(summary.room_id.clone(), Vec::new());
        state.rooms.push(summary.clone());
        Ok(summary)
    }

    /// Join the room `room_id` the account is invited to, and return its row.
    ///
    /// # Errors
    /// [`FakeError::UnknownRoom`] for a room that was not added.
    #[allow(clippy::unused_async, reason = "same shape as the real async API")]
    pub async fn accept_invite(&self, room_id: &str) -> Result<RoomSummary, FakeError> {
        let mut state = self.state();
        Self::check(&mut state, Operation::AcceptInvite)?;
        Self::signed_in(&state, Operation::AcceptInvite)?;
        let room = state
            .rooms
            .iter_mut()
            .find(|room| room.room_id == room_id)
            .ok_or_else(|| FakeError::UnknownRoom {
                room_id: room_id.to_owned(),
            })?;
        room.membership = Membership::Joined;
        Ok(room.clone())
    }

    /// Turn down the invite to `room_id`: the room leaves the list, as a left room does.
    ///
    /// # Errors
    /// [`FakeError::UnknownRoom`] for a room that was not added.
    #[allow(clippy::unused_async, reason = "same shape as the real async API")]
    pub async fn decline_invite(&self, room_id: &str) -> Result<(), FakeError> {
        let mut state = self.state();
        Self::check(&mut state, Operation::DeclineInvite)?;
        Self::signed_in(&state, Operation::DeclineInvite)?;
        let before = state.rooms.len();
        state.rooms.retain(|room| room.room_id != room_id);
        if state.rooms.len() == before {
            return Err(FakeError::UnknownRoom {
                room_id: room_id.to_owned(),
            });
        }
        state.timelines.remove(room_id);
        state.history.remove(room_id);
        Ok(())
    }

    /// Open a direct message with `user_id` and return its room id: the room already started
    /// with that user, or a new joined, encrypted direct room named after them.
    ///
    /// # Errors
    /// [`FakeError::InvalidUserId`] or [`FakeError::OwnUserId`], as the real client refuses them.
    #[allow(clippy::unused_async, reason = "same shape as the real async API")]
    pub async fn start_dm(&self, user_id: &str) -> Result<String, FakeError> {
        let mut state = self.state();
        Self::check(&mut state, Operation::StartDm)?;
        let own = Self::signed_in(&state, Operation::StartDm)?.user_id.clone();
        let own = UserId::parse(own).ok();
        let target = dm_target(own.as_deref(), user_id).map_err(|error| match error {
            StartDmError::OwnUserId => FakeError::OwnUserId,
            _ => FakeError::InvalidUserId {
                user_id: user_id.trim().to_owned(),
            },
        })?;
        let target = target.to_string();
        if let Some(room_id) = state.dms.get(&target)
            && state.rooms.iter().any(|room| room.room_id == *room_id)
        {
            return Ok(room_id.clone());
        }
        state.next_local = state.next_local.saturating_add(1);
        let room_id = format!("!dm-{}:fake.invalid", state.next_local);
        state.rooms.push(RoomSummary {
            call: Vec::new(),
            avatar: None,
            room_id: room_id.clone(),
            display_name: target.clone(),
            encrypted: true,
            unread: UnreadCounts::default(),
            membership: Membership::Joined,
            kind: RoomKind::Direct,
        });
        state.timelines.insert(room_id.clone(), Vec::new());
        state.dms.insert(target, room_id.clone());
        Ok(room_id)
    }

    /// # Errors
    /// [`FakeError::SignedOut`] when nobody is signed in.
    #[allow(clippy::unused_async, reason = "same shape as the real async API")]
    pub async fn encryption_status(&self) -> Result<EncryptionStatus, FakeError> {
        let mut state = self.state();
        Self::check(&mut state, Operation::EncryptionStatus)?;
        Self::signed_in(&state, Operation::EncryptionStatus)?;
        Ok(state.status.clone())
    }

    /// # Errors
    /// [`FakeError::SignedOut`] when nobody is signed in.
    #[allow(clippy::unused_async, reason = "same shape as the real async API")]
    pub async fn verification_state(&self) -> Result<VerificationState, FakeError> {
        let mut state = self.state();
        Self::check(&mut state, Operation::VerificationState)?;
        Self::signed_in(&state, Operation::VerificationState)?;
        Ok(state.verification.clone())
    }

    /// Restore secrets from `key`; on success recovery reads `Enabled` and history `Available`.
    ///
    /// # Errors
    /// [`FakeError::InvalidRecoveryKey`] unless `key` matches [`Self::with_recovery_key`].
    #[allow(clippy::unused_async, reason = "same shape as the real async API")]
    pub async fn recover(&self, key: &str) -> Result<(), FakeError> {
        let mut state = self.state();
        Self::check(&mut state, Operation::Recover)?;
        Self::signed_in(&state, Operation::Recover)?;
        let known = state.recovery_key.as_deref() == Some(key)
            || state.recovery_passphrase.as_deref() == Some(key);
        if !known {
            return Err(FakeError::InvalidRecoveryKey);
        }
        state.status.recovery = RecoveryStatus::Enabled;
        state.status.older_history = OlderHistory::Available;
        Ok(())
    }

    /// Run one step of the verification flow: allowed when a flow runs and `accepts` the
    /// current state; a terminal `next` ends the flow.
    fn advance(
        &self,
        accepts: fn(&VerificationState) -> bool,
        next: VerificationState,
    ) -> Result<VerificationState, FakeError> {
        let mut state = self.state();
        Self::check(&mut state, Operation::Verify)?;
        Self::signed_in(&state, Operation::Verify)?;
        if !state.flow_active || !accepts(&state.verification) {
            return Err(FakeError::NoVerification);
        }
        state.flow_active = !next.is_terminal();
        state.verification = next.clone();
        Ok(next)
    }

    /// Start verifying this account's other sessions. The flow reads `Requested`.
    ///
    /// # Errors
    /// [`FakeError::SignedOut`] when nobody is signed in.
    #[allow(clippy::unused_async, reason = "same shape as the real async API")]
    pub async fn start_verification(&self) -> Result<VerificationState, FakeError> {
        let mut state = self.state();
        Self::check(&mut state, Operation::Verify)?;
        Self::signed_in(&state, Operation::Verify)?;
        state.flow_active = true;
        state.verification = VerificationState::Requested;
        Ok(VerificationState::Requested)
    }

    /// Start verifying the other person in the direct message `room_id`, one started with
    /// [`Self::start_dm`]. Returns their user id; the flow reads `Requested`.
    ///
    /// # Errors
    /// [`FakeError::NotDirect`] unless `room_id` is such a direct message.
    #[allow(clippy::unused_async, reason = "same shape as the real async API")]
    pub async fn start_user_verification(
        &self,
        room_id: &str,
    ) -> Result<(String, VerificationState), FakeError> {
        let mut state = self.state();
        Self::check(&mut state, Operation::Verify)?;
        Self::signed_in(&state, Operation::Verify)?;
        let target = state
            .dms
            .iter()
            .find(|(_, room)| room.as_str() == room_id)
            .map(|(user, _)| user.clone())
            .ok_or_else(|| FakeError::NotDirect {
                room_id: room_id.to_owned(),
            })?;
        state.flow_active = true;
        state.verification = VerificationState::Requested;
        Ok((target, VerificationState::Requested))
    }

    /// Test helper: another user asks us to verify. Read it with [`Self::take_incoming_verification`].
    pub fn receive_verification_request(&self, user_id: &str) {
        let mut state = self.state();
        state.flow_active = true;
        state.verification = VerificationState::Requested;
        state.incoming = Some(user_id.to_owned());
    }

    /// Test helper: the homeserver ends the session, as when a token refresh is refused. The
    /// account is signed out and nothing is saved. Read it with [`Self::take_session_ended`].
    pub fn end_session(&self) {
        let mut state = self.state();
        state.session = None;
        state.saved = None;
        state.session_ended = true;
    }

    /// Whether the session ended since the last call.
    #[must_use]
    pub fn take_session_ended(&self) -> bool {
        std::mem::take(&mut self.state().session_ended)
    }

    /// Tell the room `room_id` whether this account is typing.
    ///
    /// # Errors
    /// [`FakeError::SignedOut`] when nobody is signed in; [`FakeError::UnknownRoom`] for a
    /// room that was not added.
    #[allow(clippy::unused_async, reason = "same shape as the real async API")]
    pub async fn set_typing(&self, room_id: &str, typing: bool) -> Result<(), FakeError> {
        let mut state = self.state();
        Self::check(&mut state, Operation::Typing)?;
        Self::signed_in(&state, Operation::Typing)?;
        if !state.timelines.contains_key(room_id) {
            return Err(FakeError::UnknownRoom {
                room_id: room_id.to_owned(),
            });
        }
        state.typing_sent.insert(room_id.to_owned(), typing);
        Ok(())
    }

    /// The last typing notice sent in `room_id`; `None` when none was.
    #[must_use]
    pub fn typing_sent(&self, room_id: &str) -> Option<bool> {
        self.state().typing_sent.get(room_id).copied()
    }

    /// Test helper: `names` are now typing in `room_id`; an empty list means nobody is. Read it
    /// with [`Self::take_others_typing`].
    pub fn set_others_typing(&self, room_id: &str, names: &[&str]) {
        self.state().others_typing.insert(
            room_id.to_owned(),
            names.iter().map(|name| (*name).to_owned()).collect(),
        );
    }

    /// Who else is typing in `room_id`, if that changed since the last call.
    #[must_use]
    pub fn take_others_typing(&self, room_id: &str) -> Option<Vec<String>> {
        self.state().others_typing.remove(room_id)
    }

    /// Test helper: the encryption status changes to `status` on its own, as the SDK reports
    /// it. Read the change with [`Self::take_encryption_status_change`].
    pub fn change_encryption_status(&self, status: EncryptionStatus) {
        let mut state = self.state();
        state.status = status.clone();
        state.status_change = Some(status);
    }

    /// The encryption status, if it changed on its own since the last call.
    #[must_use]
    pub fn take_encryption_status_change(&self) -> Option<EncryptionStatus> {
        self.state().status_change.take()
    }

    /// Test helper: sync moves to `status`. Read it with [`Self::take_sync_status`].
    pub fn set_sync_status(&self, status: SyncStatus) {
        self.state().sync_status = Some(status);
    }

    /// The sync status, if it changed since the last call.
    #[must_use]
    pub fn take_sync_status(&self) -> Option<SyncStatus> {
        self.state().sync_status.take()
    }

    /// Start sync again; it reports [`SyncStatus::Running`].
    ///
    /// # Errors
    /// [`FakeError::SignedOut`] when nobody is signed in.
    #[allow(clippy::unused_async, reason = "same shape as the real async API")]
    pub async fn restart_sync(&self) -> Result<(), FakeError> {
        let mut state = self.state();
        Self::check(&mut state, Operation::RestartSync)?;
        Self::signed_in(&state, Operation::RestartSync)?;
        state.sync_restarts = state.sync_restarts.saturating_add(1);
        state.sync_status = Some(SyncStatus::Running);
        Ok(())
    }

    /// How many times [`Self::restart_sync`] succeeded.
    #[must_use]
    pub fn sync_restarts(&self) -> u32 {
        self.state().sync_restarts
    }

    /// The user id of a request that arrived and has not been taken yet.
    #[must_use]
    pub fn take_incoming_verification(&self) -> Option<String> {
        self.state().incoming.take()
    }

    /// Accept the request: the flow reads `Ready` for emoji.
    ///
    /// # Errors
    /// [`FakeError::NoVerification`] unless a request waits to be accepted.
    #[allow(clippy::unused_async, reason = "same shape as the real async API")]
    pub async fn accept_verification(&self) -> Result<VerificationState, FakeError> {
        self.advance(
            |state| matches!(state, VerificationState::Requested),
            VerificationState::Ready {
                sas: true,
                qr_show: false,
                qr_scan: false,
            },
        )
    }

    /// Start the emoji comparison.
    ///
    /// # Errors
    /// [`FakeError::NoVerification`] unless the flow is `Ready`.
    #[allow(clippy::unused_async, reason = "same shape as the real async API")]
    pub async fn start_sas(&self) -> Result<VerificationState, FakeError> {
        let emoji = [
            ("\u{1F436}", "Dog"),
            ("\u{1F431}", "Cat"),
            ("\u{1F981}", "Lion"),
            ("\u{1F434}", "Horse"),
            ("\u{1F984}", "Unicorn"),
            ("\u{1F437}", "Pig"),
            ("\u{1F418}", "Elephant"),
        ]
        .map(|(symbol, name)| (symbol.to_owned(), name.to_owned()))
        .to_vec();
        self.advance(
            |state| matches!(state, VerificationState::Ready { .. }),
            VerificationState::ShowingEmoji(emoji),
        )
    }

    /// The emoji match: the flow reads `Done`.
    ///
    /// # Errors
    /// [`FakeError::NoVerification`] unless emoji are showing.
    #[allow(clippy::unused_async, reason = "same shape as the real async API")]
    pub async fn confirm_verification(&self) -> Result<VerificationState, FakeError> {
        self.advance(
            |state| matches!(state, VerificationState::ShowingEmoji(_)),
            VerificationState::Done,
        )
    }

    /// The emoji differ: the flow reads `Cancelled`.
    ///
    /// # Errors
    /// [`FakeError::NoVerification`] unless emoji are showing.
    #[allow(clippy::unused_async, reason = "same shape as the real async API")]
    pub async fn mismatch_verification(&self) -> Result<VerificationState, FakeError> {
        self.advance(
            |state| matches!(state, VerificationState::ShowingEmoji(_)),
            VerificationState::Cancelled {
                reason: "The emoji did not match.".to_owned(),
                by_us: true,
            },
        )
    }

    /// Cancel an unfinished flow.
    ///
    /// # Errors
    /// [`FakeError::NoVerification`] when no flow is running.
    #[allow(clippy::unused_async, reason = "same shape as the real async API")]
    pub async fn cancel_verification(&self) -> Result<VerificationState, FakeError> {
        self.advance(
            |_| true,
            VerificationState::Cancelled {
                reason: "Cancelled.".to_owned(),
                by_us: true,
            },
        )
    }

    /// Turn on recovery and backup; returns the new recovery key, which `recover` then accepts
    /// (as does `passphrase`, when given).
    ///
    /// # Errors
    /// [`FakeError::BackupExists`] when recovery is already enabled.
    #[allow(clippy::unused_async, reason = "same shape as the real async API")]
    pub async fn setup_recovery(&self, passphrase: Option<&str>) -> Result<String, FakeError> {
        let mut state = self.state();
        Self::check(&mut state, Operation::SetupRecovery)?;
        Self::signed_in(&state, Operation::SetupRecovery)?;
        if state.status.recovery == RecoveryStatus::Enabled {
            return Err(FakeError::BackupExists);
        }
        let key = "EsTj fake 0000 1111 2222 3333 4444 5555 6666 7777 8888".to_owned();
        state.recovery_key = Some(key.clone());
        state.recovery_passphrase = passphrase.map(str::to_owned);
        state.status = EncryptionStatus {
            recovery: RecoveryStatus::Enabled,
            backup: BackupStatus::Enabled {
                version: Some("1".to_owned()),
            },
            older_history: OlderHistory::Available,
        };
        Ok(key)
    }
}

fn toggle_own_reaction(reactions: &mut Vec<Reaction>, key: &str) {
    let Some(reaction) = reactions.iter_mut().find(|reaction| reaction.key == key) else {
        reactions.push(Reaction {
            key: key.to_owned(),
            count: 1,
            mine: true,
        });
        return;
    };
    if reaction.mine {
        reaction.count = reaction.count.saturating_sub(1);
        reaction.mine = false;
    } else {
        reaction.count = reaction.count.saturating_add(1);
        reaction.mine = true;
    }
    reactions.retain(|reaction| reaction.count > 0);
}

fn remote_id(event: &EventItem) -> Option<&str> {
    match &event.event_ref {
        EventRef::Remote { event_id } => Some(event_id),
        EventRef::LocalEcho { .. } => None,
    }
}
