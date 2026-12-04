//! Connects the UI to a [`ClientPort`] without blocking the Bevy thread.
//!
//! The UI writes request [`Message`]s. The systems here hand each one to the
//! [`AsyncBridge`](crate::runtime::AsyncBridge); when the future finishes, its completion
//! updates the state resources ([`AuthState`], [`RoomsState`], [`RoomOpenState`]) that the
//! panels read. Nothing here holds a lock or waits.
//!
//! Secrets: the password travels only inside [`SignInRequested`], whose `Debug` hides it.
//! The system that takes it owns it, moves it into the future, and the port drops (and so
//! zeroes) it as soon as the client has it.

use std::sync::Arc;

use bevy::prelude::*;
use elementium_client::{
    ListDiff, ListDiffError, Membership, RoomSummary, TimelineItem, apply_diffs,
};

use crate::client_port::{
    AccountInfo, ClientPort, ClientPortError, OpenedRoom, OutgoingText, PasswordSignIn, SsoSignIn,
};
use crate::runtime::AsyncBridge;

mod create_room;
mod encryption;
mod history;
mod invites;
mod receipts;
mod start_dm;
mod typing;

pub use create_room::{CreateRoomBridgePlugin, CreateRoomFlow, CreateRoomRequested};
pub use encryption::{
    EncryptionBridgePlugin, RecoveryBusy, RecoveryFlow, RefreshEncryptionRequested,
    RestoreRecoveryRequested, SetupRecoveryRequested, StartVerificationRequested,
    VerificationCommandRequested, VerificationFlow, VerificationSession,
};
pub use history::{HistoryBridgePlugin, HistoryState, LoadOlderRequested};
pub use invites::{AnswerInviteRequested, InviteBridgePlugin, InviteFlow};
pub use receipts::{ReadReceiptBridgePlugin, ReadReceiptState, latest_remote_event};
pub use start_dm::{StartDmBridgePlugin, StartDmFlow, StartDmRequested};
pub use typing::{SetTypingRequested, TypingBridgePlugin, TypingState};

/// The port the app talks to. `Send + Sync` because Bevy stores resources across threads.
#[derive(Resource, Clone)]
pub struct ClientHandle(Arc<dyn ClientPort + Send + Sync>);

impl ClientHandle {
    #[must_use]
    pub fn new(port: Arc<dyn ClientPort + Send + Sync>) -> Self {
        Self(port)
    }

    /// The port itself, for code that runs off the Bevy thread (the call owner).
    #[must_use]
    pub fn port(&self) -> Arc<dyn ClientPort + Send + Sync> {
        Arc::clone(&self.0)
    }
}

/// Ask to sign in with a password. Not `Clone`: the password has one owner.
#[derive(Message, Debug)]
pub struct SignInRequested(pub PasswordSignIn);

/// Ask to sign in through the homeserver's single sign-on, in the user's browser.
#[derive(Message, Debug, Clone, PartialEq, Eq)]
pub struct SsoSignInRequested(pub SsoSignIn);

/// Ask to sign in from the saved session.
#[derive(Message, Debug, Clone, Copy, Default)]
pub struct RestoreRequested;

/// Ask to sign in from the saved session as the app starts. Unlike [`RestoreRequested`],
/// finding no saved session is the normal first launch, so it is not shown as an error.
#[derive(Message, Debug, Clone, Copy, Default)]
pub struct AutoRestoreRequested;

/// Ask to open a room.
#[derive(Message, Debug, Clone, PartialEq, Eq)]
pub struct OpenRoomRequested {
    pub room_id: String,
}

/// Ask to send a plain-text message to the open room.
#[derive(Message, Debug, Clone, PartialEq, Eq)]
pub struct SendMessageRequested {
    pub room_id: String,
    pub body: String,
    /// The root event id of the open thread to reply in, or `None` for the room itself.
    pub thread_root: Option<String>,
    /// The event id of the room message this answers, or `None` for a plain message. Ignored
    /// inside a thread.
    pub in_reply_to: Option<String>,
    /// The people the message mentions, by where their names sit in `body`.
    pub mentions: Vec<elementium_client::Mention>,
}

/// Ask to add this account's `key` reaction to an event of the open room, or take it back.
#[derive(Message, Debug, Clone, PartialEq, Eq)]
pub struct ToggleReactionRequested {
    pub room_id: String,
    pub event_id: String,
    pub key: String,
}

/// Ask to replace the text of this account's message `event_id` in the open room.
#[derive(Message, Debug, Clone, PartialEq, Eq)]
pub struct EditMessageRequested {
    pub room_id: String,
    pub event_id: String,
    pub body: String,
}

/// Ask to send a file the user picked to the open room.
///
/// It goes to the thread at `thread_root` when one is open there. It goes through
/// [`OutgoingState`] like a message, but a sent file leaves the composer's text alone.
#[derive(Message, Clone, PartialEq, Eq)]
pub struct SendFileRequested {
    pub room_id: String,
    pub thread_root: Option<String>,
    pub filename: String,
    pub bytes: Vec<u8>,
}

impl std::fmt::Debug for SendFileRequested {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SendFileRequested")
            .field("room_id", &self.room_id)
            .field("thread_root", &self.thread_root)
            .field("filename", &self.filename)
            .field("bytes", &self.bytes.len())
            .finish()
    }
}

/// Ask to delete this account's message `event_id` in the open room.
#[derive(Message, Debug, Clone, PartialEq, Eq)]
pub struct DeleteMessageRequested {
    pub room_id: String,
    pub event_id: String,
}

/// Ask to open the thread at the event `root` in the open room, replacing any open thread.
#[derive(Message, Debug, Clone, PartialEq, Eq)]
pub struct OpenThreadRequested {
    pub room_id: String,
    pub root: String,
}

/// Ask to close the open thread and go back to the room's timeline.
#[derive(Message, Debug, Clone, Copy, Default)]
pub struct CloseThreadRequested;

/// Ask to sign the account out of the homeserver and forget it on this device.
#[derive(Message, Debug, Clone, Copy, Default)]
pub struct SignOutRequested;

/// Internal: sign-in finished, load the room list.
#[derive(Message, Debug, Clone, Copy)]
struct LoadRoomList;

/// Where sign-in stands.
#[derive(Resource, Debug, Default)]
pub enum AuthState {
    /// Nobody is signed in; [`SignInError`] says why the latest attempt failed.
    #[default]
    SignedOut,
    SigningIn,
    SignedIn(AccountInfo),
    /// Signing out is under way; nothing may sign in until it ends.
    SigningOut,
}

/// The text to show under the sign-in form, if the latest attempt failed.
#[derive(Resource, Debug, Default)]
pub struct SignInError(pub Option<ClientPortError>);

/// The room list as the UI sees it.
#[derive(Resource, Debug, Default)]
pub struct RoomsState {
    pub rooms: Vec<RoomSummary>,
    /// The list is open and has delivered its first batch.
    pub loaded: bool,
    pub error: Option<ClientPortError>,
}

/// Where opening a room stands.
#[derive(Resource, Debug, Default)]
pub enum RoomOpenState {
    #[default]
    Idle,
    Opening {
        room_id: String,
    },
    Open(OpenedRoom),
    Failed {
        room_id: String,
        error: ClientPortError,
    },
    /// The account is invited to the room and has not answered: it has no timeline to show.
    Invited {
        room_id: String,
    },
}

/// The open room's timeline as the UI sees it.
#[derive(Resource, Debug, Default)]
pub struct TimelineState {
    /// The room the items belong to; `None` before any room is opened.
    pub room_id: Option<String>,
    pub items: Vec<TimelineItem>,
    pub error: Option<ClientPortError>,
    /// The items have had the open timeline's first `Reset`. Until then, batches from the
    /// timeline the room had before it was opened again are dropped: they describe a list
    /// this one no longer is.
    pub synced: bool,
}

impl TimelineState {
    /// Apply one batch of the open room's timeline. A batch that opens with a `Reset` starts
    /// the list again and clears an earlier failure; a batch before the first `Reset` is
    /// dropped.
    ///
    /// # Errors
    /// The batch does not fit the items, so they may be stale until the next `Reset`.
    pub fn apply(&mut self, diffs: Vec<ListDiff<TimelineItem>>) -> Result<(), ListDiffError> {
        if matches!(diffs.first(), Some(ListDiff::Reset { .. })) {
            self.synced = true;
            self.error = None;
        }
        if !self.synced {
            return Ok(());
        }
        apply_diffs(&mut self.items, diffs)
    }
}

/// A thread: its room and the event id of its root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadRef {
    pub room_id: String,
    pub root: String,
}

/// The open thread as the UI sees it: its root, then its replies.
#[derive(Resource, Debug, Default)]
pub struct ThreadState {
    /// The thread the items belong to; `None` while the room's own timeline is shown.
    pub open: Option<ThreadRef>,
    pub items: Vec<TimelineItem>,
    pub error: Option<ClientPortError>,
}

impl ThreadState {
    /// The root of the thread open in `room_id`, which is where the composer sends; `None`
    /// when no thread is open there.
    #[must_use]
    pub fn root_in(&self, room_id: &str) -> Option<String> {
        self.open
            .as_ref()
            .filter(|open| open.room_id == room_id)
            .map(|open| open.root.clone())
    }
}

/// Where sending a message stands. The composer clears its input when `sent` goes up and
/// shows `error` otherwise.
#[derive(Resource, Debug, Default)]
pub struct OutgoingState {
    pub in_flight: bool,
    /// How many messages the client has accepted.
    pub sent: u64,
    /// How many files the client has accepted. Kept apart from `sent`, which clears the
    /// composer's text.
    pub files_sent: u64,
    /// Why the latest send failed; cleared when the next one starts.
    pub error: Option<ClientPortError>,
}

/// Why the latest reaction did not go through; cleared when the next one starts.
#[derive(Resource, Debug, Default)]
pub struct ReactionState {
    pub error: Option<ClientPortError>,
}

/// Why the latest edit did not go through; cleared when the next one starts.
#[derive(Resource, Debug, Default)]
pub struct EditState {
    pub error: Option<ClientPortError>,
}

/// Why the latest delete did not go through; cleared when the next one starts.
#[derive(Resource, Debug, Default)]
pub struct DeleteState {
    pub error: Option<ClientPortError>,
}

/// The bridge's systems. Anything that reads the state they write runs after this set.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct BridgeSet;

/// Registers the messages, state and systems. Needs [`ClientHandle`] and the
/// [`RuntimePlugin`](crate::runtime::RuntimePlugin).
#[derive(Debug, Default, Clone, Copy)]
pub struct ClientBridgePlugin;

impl Plugin for ClientBridgePlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<SignInRequested>()
            .add_message::<SsoSignInRequested>()
            .add_message::<RestoreRequested>()
            .add_message::<AutoRestoreRequested>()
            .add_message::<OpenRoomRequested>()
            .add_message::<SendMessageRequested>()
            .add_message::<SendFileRequested>()
            .add_message::<ToggleReactionRequested>()
            .add_message::<EditMessageRequested>()
            .add_message::<DeleteMessageRequested>()
            .add_message::<OpenThreadRequested>()
            .add_message::<CloseThreadRequested>()
            .add_message::<SignOutRequested>()
            .add_message::<LoadRoomList>()
            .init_resource::<AuthState>()
            .init_resource::<SignInError>()
            .init_resource::<SsoAttempt>()
            .init_resource::<RoomsState>()
            .init_resource::<RoomOpenState>()
            .init_resource::<TimelineState>()
            .init_resource::<ThreadState>()
            .init_resource::<OutgoingState>()
            .init_resource::<ReactionState>()
            .init_resource::<EditState>()
            .init_resource::<DeleteState>()
            .add_systems(
                Update,
                (
                    handle_sign_out,
                    handle_sign_in,
                    handle_sso_sign_in,
                    handle_restore,
                    load_room_list,
                    poll_room_list,
                    poll_session_ended,
                    handle_open_room,
                    poll_timeline,
                    handle_close_thread,
                    handle_open_thread,
                    poll_thread,
                    (handle_send_message, handle_send_file),
                    handle_toggle_reaction,
                    (handle_edit_message, handle_delete_message),
                )
                    .chain()
                    .in_set(BridgeSet),
            );
    }
}

fn finish_sign_in(result: Result<AccountInfo, ClientPortError>, world: &mut World) {
    match result {
        Ok(info) => {
            tracing::info!(session_id = %info.session_id, "signed in");
            *world.resource_mut::<AuthState>() = AuthState::SignedIn(info);
            world.resource_mut::<SignInError>().0 = None;
            world.write_message(LoadRoomList);
        }
        Err(error) => {
            tracing::warn!(%error, cause = ?std::error::Error::source(&error), "sign-in failed");
            *world.resource_mut::<AuthState>() = AuthState::SignedOut;
            world.resource_mut::<SignInError>().0 = Some(error);
        }
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
#[tracing::instrument(name = "client_bridge.sign_in", skip_all)]
fn handle_sign_in(
    mut requests: ResMut<Messages<SignInRequested>>,
    mut auth: ResMut<AuthState>,
    client: Res<ClientHandle>,
    bridge: Res<AsyncBridge>,
) {
    // Taking the requests out of the queue gives this system their one ownership; the
    // password is moved, never cloned.
    for SignInRequested(request) in requests.drain() {
        if matches!(*auth, AuthState::SigningIn | AuthState::SigningOut) {
            // One attempt at a time; `request` drops here and its password is zeroed.
            continue;
        }
        *auth = AuthState::SigningIn;
        bridge.spawn(client.0.sign_in_password(request), finish_sign_in);
    }
}

/// The single sign-on attempt waiting on the browser, so a new press can replace it.
#[derive(Resource, Default)]
pub struct SsoAttempt {
    /// Counts presses, so a replaced attempt's late result is ignored.
    id: u64,
    /// Cancels the running attempt. `None` when no single sign-on is running.
    abort: Option<futures_util::future::AbortHandle>,
}

/// What a press of the single sign-on button does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SsoPress {
    /// Nothing is running: start an attempt.
    Start,
    /// A single sign-on attempt is waiting on the browser: cancel it and start again. The
    /// old browser tab may be closed, or on the wrong server.
    Replace,
    /// A password sign-in or a sign-out is running: leave it be.
    Ignore,
}

/// Decide a single sign-on press from the sign-in state and whether an attempt is waiting.
#[must_use]
pub const fn sso_press(auth: &AuthState, sso_running: bool) -> SsoPress {
    match auth {
        AuthState::SigningIn if sso_running => SsoPress::Replace,
        AuthState::SigningIn | AuthState::SigningOut => SsoPress::Ignore,
        _ => SsoPress::Start,
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
#[tracing::instrument(name = "client_bridge.sso_sign_in", skip_all)]
fn handle_sso_sign_in(
    mut requests: MessageReader<SsoSignInRequested>,
    mut auth: ResMut<AuthState>,
    mut attempt: ResMut<SsoAttempt>,
    client: Res<ClientHandle>,
    bridge: Res<AsyncBridge>,
) {
    for SsoSignInRequested(request) in requests.read() {
        match sso_press(&auth, attempt.abort.is_some()) {
            SsoPress::Ignore => continue,
            SsoPress::Replace => {
                tracing::info!("single sign-on pressed again; cancelling the waiting attempt");
                if let Some(old) = attempt.abort.take() {
                    old.abort();
                }
            }
            SsoPress::Start => {}
        }
        *auth = AuthState::SigningIn;
        attempt.id = attempt.id.wrapping_add(1);
        let id = attempt.id;
        let (abort, registration) = futures_util::future::AbortHandle::new_pair();
        attempt.abort = Some(abort);
        let sign_in = futures_util::future::Abortable::new(
            client.0.sign_in_sso(request.clone()),
            registration,
        );
        bridge.spawn(sign_in, move |result, world: &mut World| {
            let mut attempt = world.resource_mut::<SsoAttempt>();
            if attempt.id != id {
                // Replaced by a later press, which owns the sign-in state now.
                return;
            }
            attempt.abort = None;
            if let Ok(result) = result {
                finish_sign_in(result, world);
            }
        });
    }
}

/// A restore that finds nothing saved is the first launch, not a failure to report.
fn finish_auto_restore(result: Result<AccountInfo, ClientPortError>, world: &mut World) {
    match result {
        Err(ClientPortError::NoSavedSession) => {
            tracing::info!("no saved session; showing the sign-in panel");
            *world.resource_mut::<AuthState>() = AuthState::SignedOut;
        }
        other => finish_sign_in(other, world),
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
#[tracing::instrument(name = "client_bridge.restore", skip_all)]
fn handle_restore(
    mut requests: MessageReader<RestoreRequested>,
    mut automatic: MessageReader<AutoRestoreRequested>,
    mut auth: ResMut<AuthState>,
    client: Res<ClientHandle>,
    bridge: Res<AsyncBridge>,
) {
    let asked = requests.read().count() > 0;
    let started = automatic.read().count() > 0;
    if !(asked || started) || !matches!(*auth, AuthState::SignedOut) {
        return;
    }
    *auth = AuthState::SigningIn;
    if asked {
        bridge.spawn(client.0.restore_session(), finish_sign_in);
    } else {
        bridge.spawn(client.0.restore_session(), finish_auto_restore);
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn load_room_list(
    mut requests: MessageReader<LoadRoomList>,
    client: Res<ClientHandle>,
    bridge: Res<AsyncBridge>,
) {
    if requests.read().count() == 0 {
        return;
    }
    bridge.spawn(client.0.start_room_list(), |result, world: &mut World| {
        if let Err(error) = result {
            tracing::warn!(%error, cause = ?std::error::Error::source(&error), "room list not opened");
            world.resource_mut::<RoomsState>().error = Some(error);
        }
    });
}

/// The homeserver ended the session: show the sign-in panel with the reason instead of
/// leaving a signed-in screen whose every request fails.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn poll_session_ended(
    mut auth: ResMut<AuthState>,
    client: Res<ClientHandle>,
    bridge: Res<AsyncBridge>,
    mut sign_in_error: ResMut<SignInError>,
    mut commands: Commands,
) {
    if !matches!(*auth, AuthState::SignedIn(_)) {
        return;
    }
    let Some(cleanup) = client.0.poll_session_ended() else {
        return;
    };
    bridge.spawn(cleanup, |(), _world: &mut World| {});
    tracing::warn!("session ended by the homeserver; signed out");
    *auth = AuthState::SignedOut;
    sign_in_error.0 = Some(ClientPortError::SessionEnded);
    commands.queue(forget_signed_in_state);
}

/// Empty everything the signed-in screens showed, so the next account starts clean.
fn forget_signed_in_state(world: &mut World) {
    world.insert_resource(RoomsState::default());
    world.insert_resource(RoomOpenState::default());
    world.insert_resource(TimelineState::default());
    world.insert_resource(ThreadState::default());
    world.insert_resource(OutgoingState::default());
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
#[tracing::instrument(name = "client_bridge.sign_out", skip_all)]
fn handle_sign_out(
    mut requests: MessageReader<SignOutRequested>,
    mut auth: ResMut<AuthState>,
    client: Res<ClientHandle>,
    bridge: Res<AsyncBridge>,
) {
    if requests.read().count() == 0 || !matches!(*auth, AuthState::SignedIn(_)) {
        return;
    }
    *auth = AuthState::SigningOut;
    bridge.spawn(client.0.sign_out(), |result, world: &mut World| {
        // The device forgets the session either way; a failure is only reported.
        let error = result.err();
        if let Some(error) = &error {
            tracing::warn!(%error, cause = ?std::error::Error::source(error), "sign-out failed");
        }
        *world.resource_mut::<AuthState>() = AuthState::SignedOut;
        world.resource_mut::<SignInError>().0 = error;
        forget_signed_in_state(world);
    });
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn poll_room_list(auth: Res<AuthState>, client: Res<ClientHandle>, mut rooms: ResMut<RoomsState>) {
    if !matches!(*auth, AuthState::SignedIn(_)) {
        return;
    }
    while let Some(batch) = client.0.poll_room_list() {
        match apply_diffs(&mut rooms.rooms, batch) {
            Ok(()) => rooms.loaded = true,
            Err(error) => {
                tracing::warn!(%error, "room list diff did not fit; the list may be stale");
                rooms.error = Some(ClientPortError::Failed {
                    operation: "Updating the room list",
                    source: Box::new(error),
                });
            }
        }
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn handle_open_room(
    mut requests: MessageReader<OpenRoomRequested>,
    mut state: ResMut<RoomOpenState>,
    mut timeline: ResMut<TimelineState>,
    mut thread: ResMut<ThreadState>,
    rooms: Res<RoomsState>,
    client: Res<ClientHandle>,
    bridge: Res<AsyncBridge>,
) {
    // Only the latest request matters; opening is cheap to redo.
    let Some(request) = requests.read().last() else {
        return;
    };
    let room_id = request.room_id.clone();
    let invited = rooms
        .rooms
        .iter()
        .any(|room| room.room_id == room_id && room.membership == Membership::Invited);
    // A thread belongs to the room it was opened in.
    client.0.close_thread();
    *thread = ThreadState::default();
    // The old room's items must not show under the new room's name.
    *timeline = TimelineState {
        room_id: Some(room_id.clone()),
        ..TimelineState::default()
    };
    if invited {
        *state = RoomOpenState::Invited { room_id };
        return;
    }
    *state = RoomOpenState::Opening {
        room_id: room_id.clone(),
    };
    let asked_at = bevy::platform::time::Instant::now();
    bridge.spawn(
        client.0.open_room(room_id.clone()),
        move |result, world: &mut World| {
            let elapsed_ms = asked_at.elapsed().as_millis();
            // A newer request may have replaced this one while it ran.
            let current = matches!(
                world.resource::<RoomOpenState>(),
                RoomOpenState::Opening { room_id: id } if *id == room_id
            );
            if !current {
                return;
            }
            // The same room asked for twice: the port keeps the later open, which reports next.
            if matches!(result, Err(ClientPortError::Superseded)) {
                return;
            }
            *world.resource_mut::<RoomOpenState>() = match result {
                Ok(opened) => {
                    // A startup milestone: how long the room took to give its timeline.
                    tracing::info!(%room_id, elapsed_ms, "room opened");
                    RoomOpenState::Open(opened)
                }
                Err(error) => {
                    tracing::warn!(%error, %room_id, elapsed_ms, "room not opened");
                    RoomOpenState::Failed { room_id, error }
                }
            };
        },
    );
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn poll_timeline(
    auth: Res<AuthState>,
    client: Res<ClientHandle>,
    mut timeline: ResMut<TimelineState>,
) {
    if !matches!(*auth, AuthState::SignedIn(_)) {
        return;
    }
    while let Some(update) = client.0.poll_timeline() {
        // A batch for a room the user has already left is dropped.
        if timeline.room_id.as_deref() != Some(update.room_id.as_str()) {
            continue;
        }
        if let Err(error) = timeline.apply(update.diffs) {
            tracing::warn!(%error, room_id = %update.room_id, "timeline diff did not fit; the timeline may be stale");
            timeline.error = Some(ClientPortError::Failed {
                operation: "Updating the timeline",
                source: Box::new(error),
            });
        }
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn handle_close_thread(
    mut requests: MessageReader<CloseThreadRequested>,
    mut thread: ResMut<ThreadState>,
    client: Res<ClientHandle>,
) {
    if requests.read().last().is_none() {
        return;
    }
    client.0.close_thread();
    *thread = ThreadState::default();
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn handle_open_thread(
    mut requests: MessageReader<OpenThreadRequested>,
    mut thread: ResMut<ThreadState>,
    client: Res<ClientHandle>,
    bridge: Res<AsyncBridge>,
) {
    // Only the latest request matters; opening is cheap to redo.
    let Some(request) = requests.read().last() else {
        return;
    };
    let wanted = ThreadRef {
        room_id: request.room_id.clone(),
        root: request.root.clone(),
    };
    *thread = ThreadState {
        open: Some(wanted.clone()),
        ..ThreadState::default()
    };
    bridge.spawn(
        client
            .0
            .open_thread(wanted.room_id.clone(), wanted.root.clone()),
        move |result, world: &mut World| {
            let mut thread = world.resource_mut::<ThreadState>();
            // The user may have closed it, or opened another, while it ran.
            if thread.open.as_ref() != Some(&wanted) {
                return;
            }
            // The same thread asked for twice: the port keeps the later open.
            if matches!(result, Err(ClientPortError::Superseded)) {
                return;
            }
            if let Err(error) = result {
                tracing::warn!(%error, room_id = %wanted.room_id, root = %wanted.root, "thread not opened");
                thread.error = Some(error);
            }
        },
    );
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn poll_thread(auth: Res<AuthState>, client: Res<ClientHandle>, mut thread: ResMut<ThreadState>) {
    if !matches!(*auth, AuthState::SignedIn(_)) {
        return;
    }
    while let Some(update) = client.0.poll_thread() {
        let current = thread
            .open
            .as_ref()
            .is_some_and(|open| open.room_id == update.room_id && open.root == update.root);
        if !current {
            continue;
        }
        if let Err(error) = apply_diffs(&mut thread.items, update.diffs) {
            tracing::warn!(%error, room_id = %update.room_id, root = %update.root, "thread diff did not fit; the thread may be stale");
            thread.error = Some(ClientPortError::Failed {
                operation: "Updating the thread",
                source: Box::new(error),
            });
        }
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
#[tracing::instrument(name = "client_bridge.send_message", skip_all)]
fn handle_send_message(
    mut requests: MessageReader<SendMessageRequested>,
    mut outgoing: ResMut<OutgoingState>,
    client: Res<ClientHandle>,
    bridge: Res<AsyncBridge>,
) {
    for request in requests.read() {
        // One message at a time keeps the order and lets the composer show one outcome.
        if outgoing.in_flight {
            continue;
        }
        outgoing.in_flight = true;
        outgoing.error = None;
        let send = client.0.send_message(OutgoingText {
            room_id: request.room_id.clone(),
            body: request.body.clone(),
            thread_root: request.thread_root.clone(),
            in_reply_to: request.in_reply_to.clone(),
            mentions: request.mentions.clone(),
        });
        bridge.spawn(
            send,
            |result, world: &mut World| {
                let mut outgoing = world.resource_mut::<OutgoingState>();
                outgoing.in_flight = false;
                match result {
                    Ok(()) => outgoing.sent = outgoing.sent.saturating_add(1),
                    Err(error) => {
                        tracing::warn!(%error, cause = ?std::error::Error::source(&error), "message not sent");
                        outgoing.error = Some(error);
                    }
                }
            },
        );
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
#[tracing::instrument(name = "client_bridge.send_file", skip_all)]
fn handle_send_file(
    mut requests: MessageReader<SendFileRequested>,
    mut outgoing: ResMut<OutgoingState>,
    client: Res<ClientHandle>,
    bridge: Res<AsyncBridge>,
) {
    for request in requests.read() {
        if outgoing.in_flight {
            continue;
        }
        outgoing.in_flight = true;
        outgoing.error = None;
        tracing::debug!(bytes = request.bytes.len(), "sending a file");
        let send = client.0.send_file(
            request.room_id.clone(),
            request.thread_root.clone(),
            request.filename.clone(),
            request.bytes.clone(),
        );
        bridge.spawn(send, |result, world: &mut World| {
            let mut outgoing = world.resource_mut::<OutgoingState>();
            outgoing.in_flight = false;
            match result {
                Ok(()) => outgoing.files_sent = outgoing.files_sent.saturating_add(1),
                Err(error) => {
                    tracing::warn!(%error, cause = ?std::error::Error::source(&error), "file not sent");
                    outgoing.error = Some(error);
                }
            }
        });
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
#[tracing::instrument(name = "client_bridge.toggle_reaction", skip_all)]
fn handle_toggle_reaction(
    mut requests: MessageReader<ToggleReactionRequested>,
    mut reactions: ResMut<ReactionState>,
    client: Res<ClientHandle>,
    bridge: Res<AsyncBridge>,
) {
    for request in requests.read() {
        reactions.error = None;
        let toggle = client.0.toggle_reaction(
            request.room_id.clone(),
            request.event_id.clone(),
            request.key.clone(),
        );
        bridge.spawn(toggle, |result, world: &mut World| {
            if let Err(error) = result {
                tracing::warn!(%error, cause = ?std::error::Error::source(&error), "reaction not changed");
                world.resource_mut::<ReactionState>().error = Some(error);
            }
        });
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
#[tracing::instrument(name = "client_bridge.edit_message", skip_all)]
fn handle_edit_message(
    mut requests: MessageReader<EditMessageRequested>,
    mut edits: ResMut<EditState>,
    client: Res<ClientHandle>,
    bridge: Res<AsyncBridge>,
) {
    for request in requests.read() {
        edits.error = None;
        let edit = client.0.edit_message(
            request.room_id.clone(),
            request.event_id.clone(),
            request.body.clone(),
        );
        bridge.spawn(edit, |result, world: &mut World| {
            if let Err(error) = result {
                tracing::warn!(%error, cause = ?std::error::Error::source(&error), "message not edited");
                world.resource_mut::<EditState>().error = Some(error);
            }
        });
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
#[tracing::instrument(name = "client_bridge.delete_message", skip_all)]
fn handle_delete_message(
    mut requests: MessageReader<DeleteMessageRequested>,
    mut deletes: ResMut<DeleteState>,
    client: Res<ClientHandle>,
    bridge: Res<AsyncBridge>,
) {
    for request in requests.read() {
        deletes.error = None;
        let delete = client
            .0
            .delete_message(request.room_id.clone(), request.event_id.clone());
        bridge.spawn(delete, |result, world: &mut World| {
            if let Err(error) = result {
                tracing::warn!(%error, cause = ?std::error::Error::source(&error), "message not deleted");
                world.resource_mut::<DeleteState>().error = Some(error);
            }
        });
    }
}

#[cfg(test)]
mod sso_press_tests {
    use super::{AuthState, SsoPress, sso_press};

    #[test]
    fn a_press_when_signed_out_starts_single_sign_on() {
        assert_eq!(sso_press(&AuthState::SignedOut, false), SsoPress::Start);
    }

    /// A first press on the wrong server, or a closed browser tab, left the button dead until the
    /// five-minute wait ran out.
    #[test]
    fn a_press_while_single_sign_on_waits_on_the_browser_replaces_it() {
        assert_eq!(sso_press(&AuthState::SigningIn, true), SsoPress::Replace);
    }

    #[test]
    fn a_press_during_a_password_sign_in_or_a_sign_out_is_ignored() {
        assert_eq!(sso_press(&AuthState::SigningIn, false), SsoPress::Ignore);
        assert_eq!(sso_press(&AuthState::SigningOut, true), SsoPress::Ignore);
    }
}
