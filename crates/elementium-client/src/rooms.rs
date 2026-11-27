//! The sync service and the live room list.
//!
//! [`SyncHandle`] owns the SDK's `SyncService`. [`SyncHandle::room_list`] returns the room
//! list as [`ListUpdates`] of [`RoomSummary`]: the first batch is a `Reset`, later batches are
//! the SDK's own diffs (ordering and filtering are the SDK's). The app polls both the diffs
//! and [`SyncHandle::status`] from its frame loop; nothing here blocks.

use std::sync::Arc;

use matrix_sdk::ruma::RoomId;
use matrix_sdk::{Client, Room, RoomState};
use matrix_sdk_ui::sync_service::{State, SyncService};
use tokio::sync::{mpsc, watch};

use crate::{CorrelationId, ListDiff, ListUpdates, SyncError};

/// Where the sync loop stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyncStatus {
    Idle,
    Running,
    /// The server cannot be reached; the service retries by itself.
    Offline,
    Error {
        message: String,
    },
}

/// Map the SDK's sync state. `Terminated` is a clean stop, so it reads as `Idle`.
#[must_use]
pub fn map_sync_state(state: &State) -> SyncStatus {
    match state {
        State::Idle | State::Terminated => SyncStatus::Idle,
        State::Running => SyncStatus::Running,
        State::Offline => SyncStatus::Offline,
        State::Error(error) => SyncStatus::Error {
            message: error.to_string(),
        },
    }
}

/// How the user relates to a room.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Membership {
    Joined,
    Invited,
    Left,
}

/// Map the SDK's room state. A knock is an invite-like pending state; a ban is a leave.
#[must_use]
pub const fn map_membership(state: RoomState) -> Membership {
    match state {
        RoomState::Joined => Membership::Joined,
        RoomState::Invited | RoomState::Knocked => Membership::Invited,
        RoomState::Left | RoomState::Banned => Membership::Left,
    }
}

/// Unread counts of one room.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UnreadCounts {
    pub notifications: u64,
    pub highlights: u64,
}

/// One row of the room list. The key is `room_id`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoomSummary {
    pub room_id: String,
    pub display_name: String,
    pub encrypted: bool,
    pub unread: UnreadCounts,
    pub membership: Membership,
}

impl RoomSummary {
    /// Build a summary from the parts the SDK exposes. A room with no computed name yet shows
    /// its id, so a row is never blank.
    #[must_use]
    pub fn from_parts(
        room_id: &str,
        display_name: Option<String>,
        encrypted: bool,
        unread: UnreadCounts,
        state: RoomState,
    ) -> Self {
        Self {
            room_id: room_id.to_owned(),
            display_name: display_name.unwrap_or_else(|| room_id.to_owned()),
            encrypted,
            unread,
            membership: map_membership(state),
        }
    }

    pub(crate) fn from_room(room: &Room) -> Self {
        let counts = room.unread_notification_counts();
        Self::from_parts(
            room.room_id().as_str(),
            room.cached_display_name().map(|name| name.to_string()),
            room.encryption_state().is_encrypted(),
            UnreadCounts {
                notifications: counts.notification_count,
                highlights: counts.highlight_count,
            },
            room.state(),
        )
    }
}

/// The running sync service of one client.
pub struct SyncHandle {
    service: Arc<SyncService>,
    status: watch::Receiver<SyncStatus>,
    session_id: CorrelationId,
    _status_task: TaskGuard,
}

impl std::fmt::Debug for SyncHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SyncHandle")
            .field("session_id", &self.session_id)
            .field("status", &*self.status.borrow())
            .finish_non_exhaustive()
    }
}

impl SyncHandle {
    /// Build the sync service for `client`, whose spans carry `session_id`, in offline mode so a lost connection is a state and
    /// not an error. Call [`Self::start`] to begin syncing.
    ///
    /// # Errors
    /// Returns [`SyncError::Build`] when the SDK cannot build the service.
    #[tracing::instrument(name = "sync.build", skip_all, fields(session_id = %session_id))]
    pub async fn new(client: Client, session_id: &CorrelationId) -> Result<Self, SyncError> {
        let service = SyncService::builder(client)
            .with_offline_mode()
            .build()
            .await
            .map_err(|source| SyncError::Build { source })?;
        #[cfg_attr(
            target_arch = "wasm32",
            allow(
                clippy::arc_with_non_send_sync,
                reason = "the SDK type is !Send on wasm32, where the pump runs on the one browser thread"
            )
        )]
        let service = Arc::new(service);
        let (tx, status) = watch::channel(map_sync_state(&service.state().get()));
        let task = spawn_guarded(forward_sync_state(Arc::clone(&service), tx));
        Ok(Self {
            service,
            status,
            session_id: session_id.clone(),
            _status_task: task,
        })
    }

    /// Start syncing. Idempotent.
    #[tracing::instrument(name = "sync.start", skip_all, fields(session_id = %self.session_id))]
    pub async fn start(&self) {
        self.service.start().await;
    }

    /// Stop syncing. Idempotent.
    #[tracing::instrument(name = "sync.stop", skip_all, fields(session_id = %self.session_id))]
    pub async fn stop(&self) {
        self.service.stop().await;
    }

    /// The current status. Never blocks.
    #[must_use]
    pub fn status(&self) -> SyncStatus {
        self.status.borrow().clone()
    }

    /// A receiver that wakes when the status changes, for callers that prefer `changed()`.
    #[must_use]
    pub fn status_receiver(&self) -> watch::Receiver<SyncStatus> {
        self.status.clone()
    }

    /// Ask the server for the live timeline of `room_id`. The room list only fetches the latest
    /// event of each room, so an open room needs its own subscription to receive new messages.
    /// Idempotent.
    ///
    /// # Errors
    /// Returns [`SyncError::InvalidRoomId`] when `room_id` is not a room id.
    #[tracing::instrument(name = "room_list.subscribe_room", skip(self), fields(session_id = %self.session_id))]
    pub async fn subscribe_room(&self, room_id: &str) -> Result<(), SyncError> {
        let id = RoomId::parse(room_id).map_err(|source| SyncError::InvalidRoomId {
            room_id: room_id.to_owned(),
            source,
        })?;
        self.service
            .room_list_service()
            .set_room_subscriptions(&[&*id])
            .await;
        Ok(())
    }

    /// Open the live room list: joined and invited rooms, in the SDK's order.
    ///
    /// # Errors
    /// Returns [`SyncError::RoomList`] when the SDK cannot open the list.
    #[tracing::instrument(name = "room_list.open", skip_all, fields(session_id = %self.session_id))]
    pub async fn room_list(&self) -> Result<RoomListUpdates, SyncError> {
        let list = self
            .service
            .room_list_service()
            .all_rooms()
            .await
            .map_err(|source| SyncError::RoomList { source })?;
        let (tx, rx) = mpsc::unbounded_channel();
        let task = spawn_guarded(forward_room_list(list, tx));
        Ok(RoomListUpdates {
            updates: ListUpdates::new(rx),
            _task: task,
        })
    }
}

/// The live room list. Dropping it stops the background task.
#[derive(Debug)]
pub struct RoomListUpdates {
    pub updates: ListUpdates<RoomSummary>,
    _task: TaskGuard,
}

/// Rooms per page of the SDK's dynamic list. One page holds every room we expect to show; the
/// controller still pages beyond it.
const ROOM_PAGE_SIZE: usize = 500;

async fn forward_sync_state(service: Arc<SyncService>, tx: watch::Sender<SyncStatus>) {
    let mut subscriber = service.state();
    while let Some(state) = subscriber.next().await {
        let status = map_sync_state(&state);
        if let SyncStatus::Error { message } = &status {
            tracing::warn!(%message, "sync service failed");
        }
        if tx.send(status).is_err() {
            break;
        }
    }
}

async fn forward_room_list(
    list: matrix_sdk_ui::room_list_service::RoomList,
    tx: mpsc::UnboundedSender<Vec<ListDiff<RoomSummary>>>,
) {
    use futures_util::StreamExt as _;
    use matrix_sdk_ui::room_list_service::filters::new_filter_non_left;
    let (stream, controller) = list.entries_with_dynamic_adapters(ROOM_PAGE_SIZE);
    controller.set_filter(Box::new(new_filter_non_left()));
    let mut stream = std::pin::pin!(stream);
    while let Some(batch) = stream.next().await {
        let diffs = batch
            .into_iter()
            .map(|diff| ListDiff::from(diff.map(|item| RoomSummary::from_room(&item.into_inner()))))
            .collect();
        if tx.send(diffs).is_err() {
            break;
        }
    }
}

/// Aborts its task when dropped, so a handle going away stops its pump.
#[derive(Debug)]
pub struct TaskGuard(matrix_sdk::executor::JoinHandle<()>);

impl Drop for TaskGuard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub fn spawn_guarded(future: impl std::future::Future<Output = ()> + Send + 'static) -> TaskGuard {
    TaskGuard(matrix_sdk::executor::spawn(future))
}

#[cfg(target_arch = "wasm32")]
pub fn spawn_guarded(future: impl std::future::Future<Output = ()> + 'static) -> TaskGuard {
    TaskGuard(matrix_sdk::executor::spawn(future))
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use std::time::Duration;

    const WAIT: Duration = Duration::from_secs(5);

    #[tokio::test]
    async fn a_guarded_task_runs_and_stops_when_its_guard_drops() {
        let (tx, mut rx) = mpsc::unbounded_channel::<()>();
        let guard = spawn_guarded(async move {
            let _ = tx.send(());
            std::future::pending::<()>().await;
        });
        assert!(
            tokio::time::timeout(WAIT, rx.recv())
                .await
                .is_ok_and(|m| m.is_some()),
            "the task must run"
        );
        drop(guard);
        // Aborting the task drops the sender it holds, which closes the channel.
        assert!(
            tokio::time::timeout(WAIT, rx.recv())
                .await
                .is_ok_and(|m| m.is_none()),
            "dropping the guard must abort the task"
        );
    }
}
