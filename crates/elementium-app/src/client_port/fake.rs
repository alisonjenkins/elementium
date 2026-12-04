//! [`ClientPort`] over `elementium-client`'s in-memory `FakeClient`, for headless UI tests.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};

use elementium_client::fake::{FakeClient, FakeError, FakeSession};
use elementium_client::{
    EncryptionStatus, EventRef, ItemBody, ListDiff, Media, MediaSize, NewRoom, RecoveryKey,
    RoomMember, RoomSummary, SyncStatus, TimelineItem, VerificationState,
};
use elementium_platform::BoxFuture;

use super::{
    AccountInfo, ClientPort, ClientPortError, OpenedRoom, OutgoingText, PasswordSignIn, SsoSignIn,
    ThreadUpdate, TimelineUpdate, TypingUpdate, VerificationCommand, VerificationUpdate,
};

/// How many older items one [`ClientPort::paginate_back`] reveals; small, so a test can page
/// more than once without much history.
const PAGE: u16 = 2;

/// A [`ClientPort`] that drives a [`FakeClient`]. Cheap to clone; clones share state, so a
/// test keeps one to script failures while the app holds another.
#[derive(Clone, Debug)]
pub struct FakePort {
    client: FakeClient,
    diffs: Arc<Mutex<VecDeque<Vec<ListDiff<RoomSummary>>>>>,
    timeline: Arc<Mutex<OpenTimeline>>,
    thread: Arc<Mutex<OpenThread>>,
    verification: Arc<Mutex<VecDeque<VerificationUpdate>>>,
    sent: Arc<Mutex<Vec<OutgoingText>>>,
}

/// The open room and the diffs not yet polled.
#[derive(Debug, Default)]
struct OpenTimeline {
    room_id: Option<String>,
    diffs: VecDeque<Vec<ListDiff<TimelineItem>>>,
}

/// The open thread, as its room and root event id, and the diffs not yet polled.
#[derive(Debug, Default)]
struct OpenThread {
    open: Option<(String, String)>,
    diffs: VecDeque<Vec<ListDiff<TimelineItem>>>,
}

impl FakePort {
    #[must_use]
    pub fn new(client: FakeClient) -> Self {
        Self {
            client,
            diffs: Arc::default(),
            timeline: Arc::default(),
            thread: Arc::default(),
            verification: Arc::default(),
            sent: Arc::default(),
        }
    }

    /// The fake behind the port, to script failures or add rooms from a test.
    #[must_use]
    pub const fn client(&self) -> &FakeClient {
        &self.client
    }

    /// Every text message asked of [`ClientPort::send_message`], oldest first, mentions and all.
    #[must_use]
    pub fn sent_messages(&self) -> Vec<OutgoingText> {
        self.sent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

fn account(session: FakeSession) -> AccountInfo {
    AccountInfo {
        user_id: session.user_id,
        session_id: session.session_id,
    }
}

/// Report the echo the fake appended for an own message as the next diff of `room_id`, when
/// that room is still the open one.
fn push_own_echo(timeline: &Mutex<OpenTimeline>, room_id: &str, echo: Option<TimelineItem>) {
    let mut open = timeline.lock().unwrap_or_else(PoisonError::into_inner);
    if open.room_id.as_deref() == Some(room_id)
        && let Some(value) = echo
    {
        open.diffs.push_back(vec![ListDiff::PushBack { value }]);
    }
}

/// Report the event `event_id` again, as the real timeline does when its reactions or text change.
fn push_changed_event(
    timeline: &Mutex<OpenTimeline>,
    room_id: &str,
    items: Vec<TimelineItem>,
    event_id: &str,
) {
    let mut open = timeline.lock().unwrap_or_else(PoisonError::into_inner);
    if open.room_id.as_deref() != Some(room_id) {
        return;
    }
    let changed = items.into_iter().enumerate().find(|(_, item)| {
        matches!(&item.body, ItemBody::Event(event)
            if matches!(&event.event_ref, EventRef::Remote { event_id: id } if id == event_id))
    });
    if let Some((index, value)) = changed {
        open.diffs.push_back(vec![ListDiff::Set { index, value }]);
    }
}

fn map_error(operation: &'static str, error: FakeError) -> ClientPortError {
    match error {
        FakeError::Rejected => ClientPortError::BadCredentials,
        FakeError::NothingToRestore => ClientPortError::NoSavedSession,
        FakeError::SignedOut { .. } => ClientPortError::NotSignedIn,
        FakeError::UnknownRoom { room_id } => ClientPortError::UnknownRoom { room_id },
        FakeError::InvalidRecoveryKey => ClientPortError::InvalidRecoveryKey,
        FakeError::BackupExists => ClientPortError::BackupExists,
        FakeError::NoVerification => ClientPortError::NoVerification,
        FakeError::InvalidUserId { user_id } => ClientPortError::InvalidUserId { user_id },
        FakeError::OwnUserId => ClientPortError::OwnUserId,
        FakeError::NotDirect { room_id } => ClientPortError::NotDirect { room_id },
        other @ (FakeError::Scripted { .. }
        | FakeError::UnknownEvent { .. }
        | FakeError::NotEditable { .. }
        | FakeError::NotDeletable { .. }
        | FakeError::UnknownMedia { .. }) => ClientPortError::Failed {
            operation,
            source: Box::new(other),
        },
    }
}

/// Report the whole room list again, as the real list does when a membership changes.
async fn report_room_list(
    client: &FakeClient,
    diffs: &Mutex<VecDeque<Vec<ListDiff<RoomSummary>>>>,
    operation: &'static str,
) -> Result<(), ClientPortError> {
    let values = client
        .room_list()
        .await
        .map_err(|error| map_error(operation, error))?;
    diffs
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push_back(vec![ListDiff::Reset { values }]);
    Ok(())
}

impl ClientPort for FakePort {
    fn send_message(
        &self,
        message: OutgoingText,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        self.sent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(message.clone());
        let OutgoingText {
            room_id,
            body,
            thread_root,
            in_reply_to,
            ..
        } = message;
        match (thread_root, in_reply_to) {
            (Some(root), _) => self.send_thread_text(room_id, root, body),
            (None, Some(event_id)) => self.send_reply(room_id, event_id, body),
            (None, None) => self.send_text(room_id, body),
        }
    }

    fn room_members(
        &self,
        room_id: String,
    ) -> BoxFuture<'static, Result<Vec<RoomMember>, ClientPortError>> {
        let client = self.client.clone();
        Box::pin(async move {
            client
                .members(&room_id)
                .await
                .map_err(|error| map_error("Reading the room's members", error))
        })
    }

    fn sign_in_password(
        &self,
        request: PasswordSignIn,
    ) -> BoxFuture<'static, Result<AccountInfo, ClientPortError>> {
        let client = self.client.clone();
        Box::pin(async move {
            client
                .sign_in_with_password(&request.username, request.password.expose())
                .await
                .map(account)
                .map_err(|error| map_error("Signing in", error))
        })
    }

    fn sign_in_sso(
        &self,
        _request: SsoSignIn,
    ) -> BoxFuture<'static, Result<AccountInfo, ClientPortError>> {
        let client = self.client.clone();
        Box::pin(async move {
            client
                .sign_in_with_oauth()
                .await
                .map(account)
                .map_err(|error| map_error("Signing in with single sign-on", error))
        })
    }

    fn restore_session(&self) -> BoxFuture<'static, Result<AccountInfo, ClientPortError>> {
        let client = self.client.clone();
        Box::pin(async move {
            client
                .restore()
                .await
                .map(account)
                .map_err(|error| map_error("Restoring the session", error))
        })
    }

    fn poll_sync_status(&self) -> Option<SyncStatus> {
        self.client.take_sync_status()
    }

    fn poll_encryption_status(&self) -> Option<EncryptionStatus> {
        self.client.take_encryption_status_change()
    }

    fn restart_sync(&self) -> BoxFuture<'static, ()> {
        let client = self.client.clone();
        Box::pin(async move {
            if let Err(error) = client.restart_sync().await {
                tracing::warn!(%error, "sync not restarted");
            }
        })
    }

    fn sign_out(&self) -> BoxFuture<'static, Result<(), ClientPortError>> {
        let client = self.client.clone();
        Box::pin(async move {
            client
                .sign_out()
                .await
                .map_err(|error| map_error("Signing out", error))
        })
    }

    fn start_room_list(&self) -> BoxFuture<'static, Result<(), ClientPortError>> {
        let client = self.client.clone();
        let diffs = Arc::clone(&self.diffs);
        Box::pin(async move {
            let rooms = client
                .room_list()
                .await
                .map_err(|error| map_error("Loading the room list", error))?;
            diffs
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push_back(vec![ListDiff::Reset { values: rooms }]);
            Ok(())
        })
    }

    fn poll_room_list(&self) -> Option<Vec<ListDiff<RoomSummary>>> {
        self.diffs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
    }

    fn open_room(
        &self,
        room_id: String,
    ) -> BoxFuture<'static, Result<OpenedRoom, ClientPortError>> {
        let client = self.client.clone();
        let timeline = Arc::clone(&self.timeline);
        Box::pin(async move {
            // Reading the timeline is the call that fails for a room that does not exist or
            // when nobody is signed in.
            let items = client
                .open_timeline(&room_id)
                .await
                .map_err(|error| map_error("Opening the room", error))?;
            *timeline.lock().unwrap_or_else(PoisonError::into_inner) = OpenTimeline {
                room_id: Some(room_id.clone()),
                diffs: VecDeque::from([vec![ListDiff::Reset { values: items }]]),
            };
            Ok(OpenedRoom { room_id })
        })
    }

    fn poll_timeline(&self) -> Option<TimelineUpdate> {
        let (diffs, room_id) = {
            let mut open = self.timeline.lock().unwrap_or_else(PoisonError::into_inner);
            (open.diffs.pop_front()?, open.room_id.clone()?)
        };
        Some(TimelineUpdate { room_id, diffs })
    }

    fn send_text(
        &self,
        room_id: String,
        body: String,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        let client = self.client.clone();
        let timeline = Arc::clone(&self.timeline);
        Box::pin(async move {
            client
                .send_message(&room_id, &body)
                .await
                .map_err(|error| map_error("Sending the message", error))?;
            // The fake appends the echo to its own list; report it as the next diff.
            let items = client
                .open_timeline(&room_id)
                .await
                .map_err(|error| map_error("Sending the message", error))?;
            push_own_echo(&timeline, &room_id, items.last().cloned());
            Ok(())
        })
    }

    fn send_reply(
        &self,
        room_id: String,
        in_reply_to: String,
        body: String,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        const OPERATION: &str = "Replying to a message";
        let client = self.client.clone();
        let timeline = Arc::clone(&self.timeline);
        Box::pin(async move {
            client
                .send_reply(&room_id, &in_reply_to, &body)
                .await
                .map_err(|error| map_error(OPERATION, error))?;
            let items = client
                .open_timeline(&room_id)
                .await
                .map_err(|error| map_error(OPERATION, error))?;
            push_own_echo(&timeline, &room_id, items.last().cloned());
            Ok(())
        })
    }

    fn set_typing(
        &self,
        room_id: String,
        typing: bool,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        let client = self.client.clone();
        Box::pin(async move {
            client
                .set_typing(&room_id, typing)
                .await
                .map_err(|error| map_error("Sending a typing notice", error))
        })
    }

    fn poll_typing(&self) -> Option<TypingUpdate> {
        let room_id = self
            .timeline
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .room_id
            .clone()?;
        let names = self.client.take_others_typing(&room_id)?;
        Some(TypingUpdate { room_id, names })
    }

    fn toggle_reaction(
        &self,
        room_id: String,
        event_id: String,
        key: String,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        const OPERATION: &str = "Reacting to a message";
        let client = self.client.clone();
        let timeline = Arc::clone(&self.timeline);
        Box::pin(async move {
            client
                .toggle_reaction(&room_id, &event_id, &key)
                .await
                .map_err(|error| map_error(OPERATION, error))?;
            let items = client
                .open_timeline(&room_id)
                .await
                .map_err(|error| map_error(OPERATION, error))?;
            push_changed_event(&timeline, &room_id, items, &event_id);
            Ok(())
        })
    }

    fn edit_message(
        &self,
        room_id: String,
        event_id: String,
        body: String,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        const OPERATION: &str = "Editing a message";
        let client = self.client.clone();
        let timeline = Arc::clone(&self.timeline);
        Box::pin(async move {
            client
                .edit(&room_id, &event_id, &body)
                .await
                .map_err(|error| map_error(OPERATION, error))?;
            let items = client
                .open_timeline(&room_id)
                .await
                .map_err(|error| map_error(OPERATION, error))?;
            push_changed_event(&timeline, &room_id, items, &event_id);
            Ok(())
        })
    }

    fn mark_read(&self, room_id: String) -> BoxFuture<'static, Result<(), ClientPortError>> {
        const OPERATION: &str = "Marking a room read";
        let client = self.client.clone();
        let diffs = Arc::clone(&self.diffs);
        Box::pin(async move {
            client
                .mark_read(&room_id)
                .await
                .map_err(|error| map_error(OPERATION, error))?;
            let rooms = client
                .room_list()
                .await
                .map_err(|error| map_error(OPERATION, error))?;
            // The real room list reports the room again once its counts change.
            if let Some((index, value)) = rooms
                .into_iter()
                .enumerate()
                .find(|(_, room)| room.room_id == room_id)
            {
                diffs
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push_back(vec![ListDiff::Set { index, value }]);
            }
            Ok(())
        })
    }

    fn send_file(
        &self,
        room_id: String,
        thread_root: Option<String>,
        filename: String,
        bytes: Vec<u8>,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        const OPERATION: &str = "Sending a file";
        let client = self.client.clone();
        let timeline = Arc::clone(&self.timeline);
        let port = self.clone();
        Box::pin(async move {
            if let Some(root) = thread_root {
                client
                    .send_thread_file(&room_id, &root, &filename, &bytes)
                    .await
                    .map_err(|error| map_error(OPERATION, error))?;
                let replies = client
                    .open_thread(&room_id, &root)
                    .await
                    .map_err(|error| map_error(OPERATION, error))?;
                let items = client
                    .open_timeline(&room_id)
                    .await
                    .map_err(|error| map_error(OPERATION, error))?;
                port.push_thread_reply(&room_id, &root, replies.last().cloned());
                port.push_root_change(&room_id, &root, &items);
                return Ok(());
            }
            client
                .send_file(&room_id, &filename, &bytes)
                .await
                .map_err(|error| map_error(OPERATION, error))?;
            let items = client
                .open_timeline(&room_id)
                .await
                .map_err(|error| map_error(OPERATION, error))?;
            push_own_echo(&timeline, &room_id, items.last().cloned());
            Ok(())
        })
    }

    fn delete_message(
        &self,
        room_id: String,
        event_id: String,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        const OPERATION: &str = "Deleting a message";
        let client = self.client.clone();
        let timeline = Arc::clone(&self.timeline);
        Box::pin(async move {
            client
                .redact(&room_id, &event_id)
                .await
                .map_err(|error| map_error(OPERATION, error))?;
            let items = client
                .open_timeline(&room_id)
                .await
                .map_err(|error| map_error(OPERATION, error))?;
            push_changed_event(&timeline, &room_id, items, &event_id);
            Ok(())
        })
    }

    fn fetch_media(
        &self,
        media: Media,
        size: MediaSize,
    ) -> BoxFuture<'static, Result<Vec<u8>, ClientPortError>> {
        let client = self.client.clone();
        Box::pin(async move {
            client
                .fetch_media(&media, size)
                .await
                .map_err(|error| map_error("Fetching media", error))
        })
    }

    fn paginate_back(&self, room_id: String) -> BoxFuture<'static, Result<bool, ClientPortError>> {
        let client = self.client.clone();
        let timeline = Arc::clone(&self.timeline);
        Box::pin(async move {
            let page = client
                .paginate_back(&room_id, PAGE)
                .await
                .map_err(|error| map_error("Loading older messages", error))?;
            let mut open = timeline.lock().unwrap_or_else(PoisonError::into_inner);
            if open.room_id.as_deref() == Some(room_id.as_str()) && !page.items.is_empty() {
                let diffs = page
                    .items
                    .into_iter()
                    .rev()
                    .map(|value| ListDiff::PushFront { value })
                    .collect();
                open.diffs.push_back(diffs);
            }
            drop(open);
            Ok(page.reached_start)
        })
    }

    fn create_room(&self, room: NewRoom) -> BoxFuture<'static, Result<String, ClientPortError>> {
        let client = self.client.clone();
        let diffs = Arc::clone(&self.diffs);
        Box::pin(async move {
            let created = client
                .create_room(&room)
                .await
                .map_err(|error| map_error("Creating the room", error))?;
            let room_id = created.room_id.clone();
            diffs
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push_back(vec![ListDiff::PushBack { value: created }]);
            Ok(room_id)
        })
    }

    fn start_dm(&self, user_id: String) -> BoxFuture<'static, Result<String, ClientPortError>> {
        let client = self.client.clone();
        let diffs = Arc::clone(&self.diffs);
        Box::pin(async move {
            let room_id = client
                .start_dm(&user_id)
                .await
                .map_err(|error| map_error("Starting the direct message", error))?;
            report_room_list(&client, &diffs, "Starting the direct message").await?;
            Ok(room_id)
        })
    }

    fn accept_invite(&self, room_id: String) -> BoxFuture<'static, Result<(), ClientPortError>> {
        let client = self.client.clone();
        let diffs = Arc::clone(&self.diffs);
        Box::pin(async move {
            client
                .accept_invite(&room_id)
                .await
                .map(drop)
                .map_err(|error| map_error("Accepting the invite", error))?;
            report_room_list(&client, &diffs, "Accepting the invite").await
        })
    }

    fn decline_invite(&self, room_id: String) -> BoxFuture<'static, Result<(), ClientPortError>> {
        let client = self.client.clone();
        let diffs = Arc::clone(&self.diffs);
        Box::pin(async move {
            client
                .decline_invite(&room_id)
                .await
                .map_err(|error| map_error("Declining the invite", error))?;
            report_room_list(&client, &diffs, "Declining the invite").await
        })
    }

    fn open_thread(
        &self,
        room_id: String,
        root: String,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        let client = self.client.clone();
        let thread = Arc::clone(&self.thread);
        Box::pin(async move {
            let items = client
                .open_thread(&room_id, &root)
                .await
                .map_err(|error| map_error("Opening the thread", error))?;
            *thread.lock().unwrap_or_else(PoisonError::into_inner) = OpenThread {
                open: Some((room_id, root)),
                diffs: VecDeque::from([vec![ListDiff::Reset { values: items }]]),
            };
            Ok(())
        })
    }

    fn poll_thread(&self) -> Option<ThreadUpdate> {
        let mut thread = self.thread.lock().unwrap_or_else(PoisonError::into_inner);
        let diffs = thread.diffs.pop_front()?;
        let (room_id, root) = thread.open.clone()?;
        drop(thread);
        Some(ThreadUpdate {
            room_id,
            root,
            diffs,
        })
    }

    fn close_thread(&self) {
        *self.thread.lock().unwrap_or_else(PoisonError::into_inner) = OpenThread::default();
    }

    fn send_thread_text(
        &self,
        room_id: String,
        root: String,
        body: String,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        const OPERATION: &str = "Replying in the thread";
        let client = self.client.clone();
        let port = self.clone();
        Box::pin(async move {
            client
                .send_thread_message(&room_id, &root, &body)
                .await
                .map_err(|error| map_error(OPERATION, error))?;
            // The fake appends the echo and bumps the root's count; report both as diffs.
            let replies = client
                .open_thread(&room_id, &root)
                .await
                .map_err(|error| map_error(OPERATION, error))?;
            let items = client
                .open_timeline(&room_id)
                .await
                .map_err(|error| map_error(OPERATION, error))?;
            port.push_thread_reply(&room_id, &root, replies.last().cloned());
            port.push_root_change(&room_id, &root, &items);
            Ok(())
        })
    }

    fn encryption_status(&self) -> BoxFuture<'static, Result<EncryptionStatus, ClientPortError>> {
        let client = self.client.clone();
        Box::pin(async move {
            client
                .encryption_status()
                .await
                .map_err(|error| map_error("Reading the encryption status", error))
        })
    }

    fn start_verification(&self) -> BoxFuture<'static, Result<(), ClientPortError>> {
        let client = self.client.clone();
        let port = self.clone();
        Box::pin(async move {
            let state = client
                .start_verification()
                .await
                .map_err(|error| map_error("Starting verification", error))?;
            port.push_verification(VerificationUpdate::Began {
                other_user_id: String::new(),
                we_started: true,
                is_self: true,
            });
            port.push_verification(VerificationUpdate::State(state));
            Ok(())
        })
    }

    fn start_user_verification(
        &self,
        room_id: String,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        let client = self.client.clone();
        let port = self.clone();
        Box::pin(async move {
            let (other_user_id, state) = client
                .start_user_verification(&room_id)
                .await
                .map_err(|error| map_error("Starting verification", error))?;
            port.push_verification(VerificationUpdate::Began {
                other_user_id,
                we_started: true,
                is_self: false,
            });
            port.push_verification(VerificationUpdate::State(state));
            Ok(())
        })
    }

    fn verification_command(
        &self,
        command: VerificationCommand,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        let client = self.client.clone();
        let port = self.clone();
        Box::pin(async move {
            let state = match command {
                VerificationCommand::Accept => client.accept_verification().await,
                VerificationCommand::StartSas => client.start_sas().await,
                VerificationCommand::Confirm => client.confirm_verification().await,
                VerificationCommand::Mismatch => client.mismatch_verification().await,
                VerificationCommand::Cancel => client.cancel_verification().await,
            }
            .map_err(|error| map_error("Verifying", error))?;
            port.push_verification(VerificationUpdate::State(state));
            Ok(())
        })
    }

    fn poll_session_ended(&self) -> Option<BoxFuture<'static, ()>> {
        if self.client.take_session_ended() {
            Some(Box::pin(async {}))
        } else {
            None
        }
    }

    fn poll_verification(&self) -> Option<VerificationUpdate> {
        if let Some(other_user_id) = self.client.take_incoming_verification() {
            self.push_verification(VerificationUpdate::Began {
                other_user_id,
                we_started: false,
                is_self: false,
            });
            self.push_verification(VerificationUpdate::State(VerificationState::Requested));
        }
        self.verification
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
    }

    fn setup_recovery(
        &self,
        passphrase: Option<RecoveryKey>,
    ) -> BoxFuture<'static, Result<RecoveryKey, ClientPortError>> {
        let client = self.client.clone();
        Box::pin(async move {
            client
                .setup_recovery(passphrase.as_ref().map(RecoveryKey::expose))
                .await
                .map(RecoveryKey::new)
                .map_err(|error| map_error("Setting up the key backup", error))
        })
    }

    fn restore_recovery(
        &self,
        key: RecoveryKey,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        let client = self.client.clone();
        Box::pin(async move {
            client
                .recover(key.expose())
                .await
                .map_err(|error| map_error("Restoring from the recovery key", error))
        })
    }
}

impl FakePort {
    fn push_thread_reply(&self, room_id: &str, root: &str, reply: Option<TimelineItem>) {
        let mut thread = self.thread.lock().unwrap_or_else(PoisonError::into_inner);
        let is_open = thread
            .open
            .as_ref()
            .is_some_and(|(room, open_root)| room == room_id && open_root == root);
        if is_open && let Some(value) = reply {
            thread.diffs.push_back(vec![ListDiff::PushBack { value }]);
        }
    }

    fn push_root_change(&self, room_id: &str, root: &str, items: &[TimelineItem]) {
        let mut open = self.timeline.lock().unwrap_or_else(PoisonError::into_inner);
        if open.room_id.as_deref() != Some(room_id) {
            return;
        }
        let found = items.iter().enumerate().find(|(_, item)| {
            matches!(&item.body, ItemBody::Event(event)
                if matches!(&event.event_ref, EventRef::Remote { event_id } if event_id == root))
        });
        if let Some((index, value)) = found {
            open.diffs.push_back(vec![ListDiff::Set {
                index,
                value: value.clone(),
            }]);
        }
    }

    fn push_verification(&self, update: VerificationUpdate) {
        self.verification
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push_back(update);
    }
}
