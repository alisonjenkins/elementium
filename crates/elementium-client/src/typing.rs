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
    ///
    /// Once nothing is waiting, the next list sent wakes the UI
    /// ([`elementium_platform::ui_wake`]), so the UI need not poll for it.
    pub fn try_latest(&mut self) -> Option<Vec<String>> {
        let mut latest = None;
        while let Some(Some(names)) =
            elementium_platform::ui_wake::poll_once(|cx| self.rx.poll_recv(cx))
        {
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

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use elementium_platform::ui_wake;

    #[tokio::test]
    async fn a_typing_notice_wakes_the_idle_ui() {
        let (tx, rx) = mpsc::unbounded_channel();
        let mut watch = TypingWatch {
            rx,
            _task: spawn_guarded(std::future::pending()),
        };
        // The hook is process-wide; a no-op one makes `wakes` count the requests that reach it.
        ui_wake::install(|| {});
        assert_eq!(watch.try_latest(), None, "the UI drains the watch and goes idle");
        let before = ui_wake::wakes();
        ui_wake::frame_started();

        assert!(tx.send(vec!["Alice".to_owned()]).is_ok());

        assert!(ui_wake::wakes() > before, "the notice must ask for a frame");
        assert_eq!(watch.try_latest(), Some(vec!["Alice".to_owned()]));
        assert_eq!(watch.try_latest(), None);
    }

    #[tokio::test]
    async fn only_the_newest_names_are_kept() {
        let (tx, rx) = mpsc::unbounded_channel();
        let mut watch = TypingWatch {
            rx,
            _task: spawn_guarded(std::future::pending()),
        };
        assert!(tx.send(vec!["Alice".to_owned()]).is_ok());
        assert!(tx.send(Vec::new()).is_ok());
        assert_eq!(watch.try_latest(), Some(Vec::new()));
    }
}
