//! What the 3D interface asks of the Matrix client, as one small trait.
//!
//! `elementium-client` has a real API (free functions over `matrix-sdk`) and a separate
//! in-memory `FakeClient` with no trait in common. [`ClientPort`] is the seam: the UI
//! systems talk to `Arc<dyn ClientPort>`, the app builds [`RealPort`] and the headless tests
//! build `FakePort` (feature `fake`).
//!
//! The UI never blocks on it. Each method returns a future for the
//! [`AsyncBridge`](crate::runtime::AsyncBridge) to run, or, for the live room list, a
//! non-blocking poll. Only plain data crosses the seam: no `Client`, no `SignedIn`.

use std::fmt;

use elementium_client::CallAccount;
use elementium_client::{
    CorrelationId, EncryptionStatus, ListDiff, Media, MediaSize, Mention, NewRoom, RecoveryKey,
    RoomMember, RoomSummary, SyncStatus, TimelineItem, VerificationState,
};
use elementium_platform::{BoxError, BoxFuture, MaybeSend, MaybeSync};
use zeroize::Zeroizing;

#[cfg(feature = "fake")]
mod fake;
mod latest;
mod real;

#[cfg(feature = "fake")]
pub use fake::FakePort;
pub use real::{RealPort, RealPortConfig};

/// A password the user typed. Zeroed when dropped; `Debug` hides it; not `Clone`.
pub struct Password(Zeroizing<String>);

impl Password {
    #[must_use]
    pub fn new(text: String) -> Self {
        Self(Zeroizing::new(text))
    }

    /// The text, for the one call that hands it to the client.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Password(<redacted>)")
    }
}

/// What the sign-in panel hands over. `Debug` hides the password.
#[derive(Debug)]
pub struct PasswordSignIn {
    pub homeserver: String,
    pub username: String,
    pub password: Password,
}

/// What the sign-in panel hands over for single sign-on: only the server, since the
/// credentials are typed into the identity provider's own page in the user's browser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SsoSignIn {
    pub homeserver: String,
}

/// The signed-in account, as the UI shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountInfo {
    pub user_id: String,
    /// Random per session; every span of the session carries it.
    pub session_id: CorrelationId,
}

/// A room the user opened. Its live timeline is read with [`ClientPort::poll_timeline`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenedRoom {
    pub room_id: String,
}

/// A batch of diffs for the open room's timeline. The first batch after opening is a `Reset`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelineUpdate {
    /// The room the diffs belong to, so a batch that outlives a room switch is not misapplied.
    pub room_id: String,
    pub diffs: Vec<ListDiff<TimelineItem>>,
}

/// Who else is typing in the open room, by display name; empty when nobody is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypingUpdate {
    /// The room the names belong to, so an update that outlives a room switch is dropped.
    pub room_id: String,
    pub names: Vec<String>,
}

/// A batch of diffs for the open thread. The first batch after opening is a `Reset`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadUpdate {
    /// The room and root event id the diffs belong to, so a batch that outlives closing the
    /// thread is not misapplied.
    pub room_id: String,
    pub root: String,
    pub diffs: Vec<ListDiff<TimelineItem>>,
}

/// A step the user takes in a verification flow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerificationCommand {
    /// Accept a request the other side made.
    Accept,
    /// Compare emoji.
    StartSas,
    /// The emoji match.
    Confirm,
    /// The emoji differ.
    Mismatch,
    Cancel,
}

/// What [`ClientPort::poll_verification`] reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerificationUpdate {
    /// A flow began: we started it, or the other side did. States of the flow follow.
    Began {
        /// Empty for self-verification, where the other side is our own other session.
        other_user_id: String,
        we_started: bool,
        is_self: bool,
    },
    /// The running flow moved to this state.
    State(VerificationState),
}

/// Why a request to the client failed, in words the UI can show. The cause stays in
/// `source` for the log; it is never put on screen.
#[derive(Debug, thiserror::Error)]
pub enum ClientPortError {
    #[error("The username or password is wrong.")]
    BadCredentials,
    #[error("Could not reach a Matrix server at {homeserver}. Check the address.")]
    Homeserver {
        homeserver: String,
        #[source]
        source: BoxError,
    },
    #[error("Single sign-on is not available in this build. Sign in with your password.")]
    SsoUnavailable,
    #[error("Your web browser could not be opened. Open the sign-in page yourself and try again.")]
    BrowserNotOpened,
    #[error("The sign-in in your browser did not finish in time. Try again.")]
    SsoTimedOut,
    #[error("There is no saved session. Sign in with your password.")]
    NoSavedSession,
    #[error(
        "Photon could not use the system keyring for your saved session. Check that the keyring is unlocked, then try again."
    )]
    SecretStore {
        #[source]
        source: BoxError,
    },
    #[error("The recovery key or passphrase is not valid.")]
    InvalidRecoveryKey,
    #[error("This account has no recovery key set up yet.")]
    NoRecovery,
    #[error("A key backup already exists on your server. Restore from its recovery key instead.")]
    BackupExists,
    #[error("Enter your recovery key or passphrase first.")]
    EmptyRecoveryKey,
    #[error("There is no verification to do that on.")]
    NoVerification,
    #[error("Sign in first.")]
    NotSignedIn,
    #[error("Your session has ended. Sign in again.")]
    SessionEnded,
    #[error("{user_id} is not a Matrix user id. It looks like @name:server.")]
    InvalidUserId { user_id: String },
    #[error("A direct message needs someone other than you. Enter their user id.")]
    OwnUserId,
    #[error("There is no room {room_id}.")]
    UnknownRoom { room_id: String },
    /// A newer request of the same kind replaced this one before it finished, so its result
    /// was dropped. Not shown to the user: the newer request's result follows.
    #[error("A newer request replaced this one.")]
    Superseded,
    #[error("Only a direct message with one other person can verify them.")]
    NotDirect { room_id: String },
    #[error("{filename} is larger than {limit_mib} MiB, too large to attach.")]
    FileTooLarge { filename: String, limit_mib: u64 },
    #[error("{operation} is not available in this build yet.")]
    Unsupported { operation: &'static str },
    #[error("{operation} failed. The log has details.")]
    Failed {
        operation: &'static str,
        #[source]
        source: BoxError,
    },
}

/// An error's text and its chain of causes, as an error of its own.
///
/// The SDK's errors are not `Send` in the browser build, so the port keeps what they say
/// instead of the values.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct Cause(String);

/// Capture `error` and every cause below it, joined with `: `.
pub(crate) fn cause(error: &(dyn std::error::Error + 'static)) -> BoxError {
    let mut text = error.to_string();
    let mut next = error.source();
    while let Some(inner) = next {
        text.push_str(": ");
        text.push_str(&inner.to_string());
        next = inner.source();
    }
    Box::new(Cause(text))
}

/// A text message to send: where it goes, its plain text, and who in it is mentioned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutgoingText {
    pub room_id: String,
    pub body: String,
    /// The root event id of the open thread to reply in, or `None` for the room itself.
    pub thread_root: Option<String>,
    /// The event id of the room message this answers. Ignored inside a thread.
    pub in_reply_to: Option<String>,
    /// The people mentioned, by where their names sit in `body`.
    pub mentions: Vec<Mention>,
}

/// The client operations sign-in, the room list and the timeline need. Add a method here when a screen
/// needs one; keep the types plain.
pub trait ClientPort: MaybeSend + MaybeSync {
    /// Sign in with a password. The caller owns the password and drops it after this call.
    fn sign_in_password(
        &self,
        request: PasswordSignIn,
    ) -> BoxFuture<'static, Result<AccountInfo, ClientPortError>>;

    /// Sign in with the homeserver's single sign-on (OIDC): the user's browser opens, and
    /// this resolves once they finish there or the wait runs out.
    fn sign_in_sso(
        &self,
        request: SsoSignIn,
    ) -> BoxFuture<'static, Result<AccountInfo, ClientPortError>>;

    /// Sign in again from the saved session, without a password.
    fn restore_session(&self) -> BoxFuture<'static, Result<AccountInfo, ClientPortError>>;

    /// Set once the homeserver has ended the signed-in session, as when its token expired and a
    /// refresh was refused. The port has dropped the account; the returned future stops syncing
    /// and wipes what was saved, and the caller runs it. Never blocks.
    fn poll_session_ended(&self) -> Option<BoxFuture<'static, ()>> {
        None
    }

    /// The sync status, once each time it changes; `None` when it has not changed since the
    /// last call or nobody is signed in. Never blocks.
    fn poll_sync_status(&self) -> Option<SyncStatus> {
        None
    }

    /// The encryption status, once each time the SDK reports a change to recovery or key
    /// backup; `None` when nothing changed since the last call or nobody is signed in. Never
    /// blocks. [`Self::encryption_status`] reads it on demand; this follows it.
    fn poll_encryption_status(&self) -> Option<EncryptionStatus> {
        None
    }

    /// Start sync again from scratch: a stopped or failed one, or a running one whose requests
    /// may sit on a connection the network took away. Does nothing when nobody is signed in.
    fn restart_sync(&self) -> BoxFuture<'static, ()> {
        Box::pin(async {})
    }

    /// Sign out: log this device out of the homeserver, forget the saved session and wipe the
    /// local store. The account is dropped as soon as this is called, so a failure still
    /// leaves nobody signed in; the error says what could not be cleared.
    fn sign_out(&self) -> BoxFuture<'static, Result<(), ClientPortError>> {
        Box::pin(async {
            Err(ClientPortError::Unsupported {
                operation: "Signing out",
            })
        })
    }

    /// Open the live room list. After it succeeds, [`Self::poll_room_list`] yields diffs;
    /// the first batch is a `Reset`.
    fn start_room_list(&self) -> BoxFuture<'static, Result<(), ClientPortError>>;

    /// The next batch of room-list diffs, or `None` when nothing is waiting. Never blocks.
    fn poll_room_list(&self) -> Option<Vec<ListDiff<RoomSummary>>>;

    /// Open `room_id` and its live timeline, replacing the room opened before. After it
    /// succeeds, [`Self::poll_timeline`] yields that room's diffs.
    fn open_room(&self, room_id: String)
    -> BoxFuture<'static, Result<OpenedRoom, ClientPortError>>;

    /// The next batch of diffs for the open room's timeline, or `None` when nothing is
    /// waiting or no room is open. Never blocks.
    fn poll_timeline(&self) -> Option<TimelineUpdate>;

    /// Send a plain-text message to the open room `room_id`. The message shows up in the
    /// timeline as a local echo; this resolves once it is queued, not once the server has it.
    fn send_text(
        &self,
        room_id: String,
        body: String,
    ) -> BoxFuture<'static, Result<(), ClientPortError>>;

    /// Send a plain-text reply to the event `in_reply_to` in the open room `room_id`. It
    /// shows up as a local echo like [`Self::send_text`]; this resolves once it is queued.
    fn send_reply(
        &self,
        room_id: String,
        in_reply_to: String,
        body: String,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        let _ = (room_id, in_reply_to, body);
        Box::pin(async {
            Err(ClientPortError::Unsupported {
                operation: "Replying to a message",
            })
        })
    }

    /// Tell the open room `room_id` whether this account is typing. Safe to call on every
    /// keystroke; repeats are throttled further down.
    fn set_typing(
        &self,
        room_id: String,
        typing: bool,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        let _ = (room_id, typing);
        Box::pin(async {
            Err(ClientPortError::Unsupported {
                operation: "Sending a typing notice",
            })
        })
    }

    /// Who else is typing in the open room, once each time it changes; `None` when it has not
    /// changed or no room is open. Never blocks.
    fn poll_typing(&self) -> Option<TypingUpdate> {
        None
    }

    /// Add this account's `key` reaction to the event `event_id` in the open room `room_id`,
    /// or take it back when it is already there. The change arrives through
    /// [`Self::poll_timeline`].
    fn toggle_reaction(
        &self,
        room_id: String,
        event_id: String,
        key: String,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        let _ = (room_id, event_id, key);
        Box::pin(async {
            Err(ClientPortError::Unsupported {
                operation: "Reacting to a message",
            })
        })
    }

    /// Replace the text of this account's message `event_id` in the open room `room_id`.
    /// The edited event arrives through [`Self::poll_timeline`].
    fn edit_message(
        &self,
        room_id: String,
        event_id: String,
        body: String,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        let _ = (room_id, event_id, body);
        Box::pin(async {
            Err(ClientPortError::Unsupported {
                operation: "Editing a message",
            })
        })
    }

    /// Send a read receipt for the latest event in the open room `room_id`. Its unread counts
    /// clear through [`Self::poll_room_list`] once the homeserver has it.
    fn mark_read(&self, room_id: String) -> BoxFuture<'static, Result<(), ClientPortError>> {
        drop(room_id);
        Box::pin(async {
            Err(ClientPortError::Unsupported {
                operation: "Marking a room read",
            })
        })
    }

    /// Send `bytes` as the file `filename` to the open room `room_id`, or to the thread at
    /// `thread_root`, which must be the open thread: a picture when the name says it is one,
    /// a file card otherwise. Its echo arrives through [`Self::poll_timeline`], or
    /// [`Self::poll_thread`] in a thread.
    fn send_file(
        &self,
        room_id: String,
        thread_root: Option<String>,
        filename: String,
        bytes: Vec<u8>,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        let _ = (room_id, thread_root, filename, bytes);
        Box::pin(async {
            Err(ClientPortError::Unsupported {
                operation: "Sending a file",
            })
        })
    }

    /// Delete the message `event_id` in the open room `room_id`. The deleted placeholder
    /// arrives through [`Self::poll_timeline`].
    fn delete_message(
        &self,
        room_id: String,
        event_id: String,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        let _ = (room_id, event_id);
        Box::pin(async {
            Err(ClientPortError::Unsupported {
                operation: "Deleting a message",
            })
        })
    }

    /// The bytes of `media` at `size`, decrypted. The client caches them, so asking again is
    /// cheap.
    fn fetch_media(
        &self,
        media: Media,
        size: MediaSize,
    ) -> BoxFuture<'static, Result<Vec<u8>, ClientPortError>> {
        let _ = (media, size);
        Box::pin(async {
            Err(ClientPortError::Unsupported {
                operation: "Fetching media",
            })
        })
    }

    /// Load older history into the open room `room_id`'s timeline. The items arrive through
    /// [`Self::poll_timeline`]; this resolves `true` once the start of the room is reached.
    fn paginate_back(&self, room_id: String) -> BoxFuture<'static, Result<bool, ClientPortError>> {
        drop(room_id);
        Box::pin(async {
            Err(ClientPortError::Unsupported {
                operation: "Loading older messages",
            })
        })
    }

    /// A `matrix.to` permalink to `event_id` in `room_id`, for others to open the message in
    /// any Matrix client. The default routes through the server in the room's id, when it
    /// names one; the real client routes by the room's members, as the spec asks.
    fn event_permalink(
        &self,
        room_id: String,
        event_id: String,
    ) -> BoxFuture<'static, Result<String, ClientPortError>> {
        let via: Vec<String> = crate::ui::links::server_of(&room_id)
            .map(str::to_owned)
            .into_iter()
            .collect();
        let link = crate::ui::links::permalink(&room_id, &event_id, &via);
        Box::pin(async move { Ok(link) })
    }

    /// Create `room` with the signed-in account and return its id. The room reaches the room
    /// list through [`Self::poll_room_list`] once the homeserver reports it.
    fn create_room(&self, room: NewRoom) -> BoxFuture<'static, Result<String, ClientPortError>> {
        drop(room);
        Box::pin(async {
            Err(ClientPortError::Unsupported {
                operation: "Creating a room",
            })
        })
    }

    /// Open a direct message with `user_id` and return its room id: the room the account
    /// already has with them, or a new encrypted one that invites them.
    fn start_dm(&self, user_id: String) -> BoxFuture<'static, Result<String, ClientPortError>> {
        drop(user_id);
        Box::pin(async {
            Err(ClientPortError::Unsupported {
                operation: "Starting a direct message",
            })
        })
    }

    /// Join the room `room_id` the account is invited to. The room list reports the new
    /// membership through [`Self::poll_room_list`].
    fn accept_invite(&self, room_id: String) -> BoxFuture<'static, Result<(), ClientPortError>> {
        drop(room_id);
        Box::pin(async {
            Err(ClientPortError::Unsupported {
                operation: "Accepting an invite",
            })
        })
    }

    /// Turn down the invite to `room_id`. The room leaves the list through
    /// [`Self::poll_room_list`].
    fn decline_invite(&self, room_id: String) -> BoxFuture<'static, Result<(), ClientPortError>> {
        drop(room_id);
        Box::pin(async {
            Err(ClientPortError::Unsupported {
                operation: "Declining an invite",
            })
        })
    }

    /// Open the thread at the event `root` in the open room `room_id`, replacing the thread
    /// opened before. After it succeeds, [`Self::poll_thread`] yields its root then its replies.
    fn open_thread(
        &self,
        room_id: String,
        root: String,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        let _ = (room_id, root);
        Box::pin(async {
            Err(ClientPortError::Unsupported {
                operation: "Opening a thread",
            })
        })
    }

    /// The next batch of diffs for the open thread, or `None` when nothing is waiting or no
    /// thread is open. Never blocks.
    fn poll_thread(&self) -> Option<ThreadUpdate> {
        None
    }

    /// Stop following the open thread, if any.
    fn close_thread(&self) {}

    /// Send a plain-text reply into the thread at `root` in `room_id`, which must be the
    /// open thread. Resolves once it is queued.
    fn send_thread_text(
        &self,
        room_id: String,
        root: String,
        body: String,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        let _ = (room_id, root, body);
        Box::pin(async {
            Err(ClientPortError::Unsupported {
                operation: "Replying in a thread",
            })
        })
    }

    /// Send a text message that may mention people: to the thread at `thread_root`, as a reply
    /// to `in_reply_to`, or to the room. Ports that cannot mark mentions send the plain text.
    fn send_message(
        &self,
        message: OutgoingText,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        let OutgoingText {
            room_id,
            body,
            thread_root,
            in_reply_to,
            mentions: _,
        } = message;
        match (thread_root, in_reply_to) {
            (Some(root), _) => self.send_thread_text(room_id, root, body),
            (None, Some(event_id)) => self.send_reply(room_id, event_id, body),
            (None, None) => self.send_text(room_id, body),
        }
    }

    /// The joined members of `room_id`, to offer when the user types `@`. Ports that cannot
    /// list them return none.
    fn room_members(
        &self,
        room_id: String,
    ) -> BoxFuture<'static, Result<Vec<RoomMember>, ClientPortError>> {
        let _ = room_id;
        Box::pin(async { Ok(Vec::new()) })
    }

    /// Read whether recovery and key backup are set up and whether older history can be read.
    fn encryption_status(&self) -> BoxFuture<'static, Result<EncryptionStatus, ClientPortError>>;

    /// Ask this account's other sessions to verify this one. The flow shows up through
    /// [`Self::poll_verification`].
    fn start_verification(&self) -> BoxFuture<'static, Result<(), ClientPortError>>;

    /// Ask the other person in the direct message `room_id` to verify. The flow shows up
    /// through [`Self::poll_verification`].
    fn start_user_verification(
        &self,
        room_id: String,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        let _ = room_id;
        Box::pin(async {
            Err(ClientPortError::Unsupported {
                operation: "Verifying someone else",
            })
        })
    }

    /// Take a step in the running verification. The new state shows up through
    /// [`Self::poll_verification`].
    fn verification_command(
        &self,
        command: VerificationCommand,
    ) -> BoxFuture<'static, Result<(), ClientPortError>>;

    /// The next change to the running verification, or a request that arrived from another
    /// session or user, or `None` when nothing is waiting. Never blocks.
    fn poll_verification(&self) -> Option<VerificationUpdate>;

    /// Turn on recovery and key backup, optionally protected by a passphrase. The returned
    /// key is the only copy; the caller shows it once.
    fn setup_recovery(
        &self,
        passphrase: Option<RecoveryKey>,
    ) -> BoxFuture<'static, Result<RecoveryKey, ClientPortError>>;

    /// Restore secrets and room keys from a recovery key or the passphrase set with it.
    fn restore_recovery(&self, key: RecoveryKey)
    -> BoxFuture<'static, Result<(), ClientPortError>>;

    /// The signed-in account as a call needs it: homeserver, user id, device id and the HTTP
    /// adapter that sends as it.
    ///
    /// # Errors
    /// [`ClientPortError::NotSignedIn`] before sign-in; [`ClientPortError::Unsupported`] from a
    /// port with no homeserver behind it.
    fn call_account(&self) -> Result<CallAccount, ClientPortError> {
        Err(ClientPortError::Unsupported {
            operation: "Calling",
        })
    }
}
