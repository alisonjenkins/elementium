//! [`ClientPort`] over `elementium-client`'s in-memory `FakeClient`, for headless UI tests.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};

use elementium_client::fake::{FakeClient, FakeError, FakeSession};
use elementium_client::{ListDiff, RoomSummary, TimelineItem};
use elementium_platform::BoxFuture;

use super::{AccountInfo, ClientPort, ClientPortError, OpenedRoom, PasswordSignIn, TimelineUpdate};

/// A [`ClientPort`] that drives a [`FakeClient`]. Cheap to clone; clones share state, so a
/// test keeps one to script failures while the app holds another.
#[derive(Clone, Debug)]
pub struct FakePort {
    client: FakeClient,
    diffs: Arc<Mutex<VecDeque<Vec<ListDiff<RoomSummary>>>>>,
    timeline: Arc<Mutex<OpenTimeline>>,
}

/// The open room and the diffs not yet polled.
#[derive(Debug, Default)]
struct OpenTimeline {
    room_id: Option<String>,
    diffs: VecDeque<Vec<ListDiff<TimelineItem>>>,
}

impl FakePort {
    #[must_use]
    pub fn new(client: FakeClient) -> Self {
        Self {
            client,
            diffs: Arc::default(),
            timeline: Arc::default(),
        }
    }

    /// The fake behind the port, to script failures or add rooms from a test.
    #[must_use]
    pub const fn client(&self) -> &FakeClient {
        &self.client
    }
}

fn account(session: FakeSession) -> AccountInfo {
    AccountInfo {
        user_id: session.user_id,
        session_id: session.session_id,
    }
}

fn map_error(operation: &'static str, error: FakeError) -> ClientPortError {
    match error {
        FakeError::Rejected => ClientPortError::BadCredentials,
        FakeError::NothingToRestore => ClientPortError::NoSavedSession,
        FakeError::SignedOut { .. } => ClientPortError::NotSignedIn,
        FakeError::UnknownRoom { room_id } => ClientPortError::UnknownRoom { room_id },
        other => ClientPortError::Failed {
            operation,
            source: Box::new(other),
        },
    }
}

impl ClientPort for FakePort {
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
            {
                let mut open = timeline.lock().unwrap_or_else(PoisonError::into_inner);
                if open.room_id.as_deref() == Some(room_id.as_str())
                    && let Some(value) = items.last().cloned()
                {
                    open.diffs.push_back(vec![ListDiff::PushBack { value }]);
                }
            }
            Ok(())
        })
    }
}
