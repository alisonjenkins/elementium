//! Who else is typing in a room.

use matrix_sdk::Room;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::mpsc;

use crate::rooms::{TaskGuard, spawn_guarded};

/// The people typing in one room, other than this account, by display name. Dropping it stops
/// watching.
#[derive(Debug)]
pub struct TypingWatch {
    rx: mpsc::UnboundedReceiver<Vec<String>>,
    _task: TaskGuard,
}

impl TypingWatch {
    /// Start watching `room`'s typing notices. The first update comes with the next sync that
    /// carries one.
    #[must_use]
    pub fn watch(room: &Room) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let task = spawn_guarded(forward_typing(room.clone(), tx));
        Self { rx, _task: task }
    }

    /// The newest list of names since the last call, or `None` when nothing changed. Never
    /// blocks.
    pub fn try_latest(&mut self) -> Option<Vec<String>> {
        let mut latest = None;
        while let Ok(names) = self.rx.try_recv() {
            latest = Some(names);
        }
        latest
    }
}

async fn forward_typing(room: Room, tx: mpsc::UnboundedSender<Vec<String>>) {
    // The guard keeps the SDK's typing handler registered for as long as this task runs.
    let (_guard, mut typing) = room.subscribe_to_typing_notifications();
    loop {
        let user_ids = match typing.recv().await {
            Ok(user_ids) => user_ids,
            Err(RecvError::Lagged(missed)) => {
                tracing::debug!(missed, "typing notices lagged");
                continue;
            }
            Err(RecvError::Closed) => return,
        };
        let mut names = Vec::with_capacity(user_ids.len());
        for user_id in &user_ids {
            let name = match room.get_member_no_sync(user_id).await {
                Ok(Some(member)) => member.name().to_owned(),
                Ok(None) => user_id.localpart().to_owned(),
                Err(error) => {
                    tracing::debug!(%error, %user_id, "typing member lookup failed");
                    user_id.localpart().to_owned()
                }
            };
            names.push(name);
        }
        if tx.send(names).is_err() {
            return;
        }
    }
}
