//! Fetch the key of each undecryptable message on screen from the server key backup.
//!
//! The client downloads the whole backup once, when the backup key first arrives
//! ([`crate::encryption_settings`]). That leaves gaps: a download that failed (an expired access
//! token, say) is never retried, keys the user's other devices back up afterwards are never
//! fetched, and a partial key (one that starts at a later message index) is never replaced. So
//! each open timeline asks the backup for the key of every undecryptable message it shows, once
//! per Megolm session while it is open; opening the room again asks again. The SDK redecrypts
//! the timeline when a fetched key is imported.

use std::collections::HashSet;
use std::future::Future;

use matrix_sdk_ui::timeline::{EncryptedMessage, MsgLikeKind, TimelineItemContent};
use tokio::sync::mpsc;

/// The Megolm session whose key would open this item, when it is an undecryptable message.
#[must_use]
pub const fn missing_session_id(content: &TimelineItemContent) -> Option<&str> {
    match content {
        TimelineItemContent::MsgLike(msg) => match &msg.kind {
            MsgLikeKind::UnableToDecrypt(EncryptedMessage::MegolmV1AesSha2 {
                session_id, ..
            }) => Some(session_id.as_str()),
            _ => None,
        },
        _ => None,
    }
}

/// What one fetch from the backup did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fetched {
    /// The backup held the key and it was imported.
    Imported,
    /// Nothing to fetch with: this device has no backup key yet.
    NoBackupKey,
    /// The request failed, or the backup does not hold this key.
    Failed,
}

/// Sessions already asked for, so each is fetched once per timeline.
#[derive(Debug, Default)]
pub struct AskedSessions(HashSet<String>);

impl AskedSessions {
    /// The sessions among `ids` not asked for yet, each once, now marked as asked.
    pub fn take_new<'a>(&mut self, ids: impl IntoIterator<Item = &'a str>) -> Vec<String> {
        ids.into_iter()
            .filter(|id| self.0.insert((*id).to_owned()))
            .map(str::to_owned)
            .collect()
    }
}

/// Fetch each session id that arrives on `requests`, one at a time, until the sender goes away.
pub async fn fetch_sessions<F, Fut>(mut requests: mpsc::UnboundedReceiver<String>, fetch: F)
where
    F: Fn(String) -> Fut,
    Fut: Future<Output = Fetched>,
{
    while let Some(session_id) = requests.recv().await {
        let outcome = fetch(session_id.clone()).await;
        tracing::debug!(session_id = %session_id, ?outcome, "backup.fetch_room_key");
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]

    use std::sync::{Arc, Mutex};

    use matrix_sdk_base::crypto::types::events::UtdCause;
    use matrix_sdk_ui::timeline::MsgLikeContent;

    use super::*;

    fn utd(session_id: &str) -> TimelineItemContent {
        TimelineItemContent::MsgLike(MsgLikeContent::unable_to_decrypt(
            EncryptedMessage::MegolmV1AesSha2 {
                sender_key: None,
                device_id: None,
                session_id: session_id.into(),
                cause: UtdCause::Unknown,
            },
        ))
    }

    #[test]
    fn an_undecryptable_message_names_the_session_whose_key_opens_it() {
        assert_eq!(missing_session_id(&utd("SESSION_A")), Some("SESSION_A"));
    }

    #[test]
    fn an_item_that_is_not_an_undecryptable_message_needs_no_key() {
        assert_eq!(missing_session_id(&TimelineItemContent::CallInvite), None);
    }

    #[test]
    fn each_session_is_asked_for_once_however_many_messages_share_it() {
        let mut asked = AskedSessions::default();
        assert_eq!(
            asked.take_new(["A", "B", "A"]),
            vec!["A".to_owned(), "B".to_owned()]
        );
        assert!(asked.take_new(["B", "A"]).is_empty());
    }

    #[tokio::test]
    async fn every_requested_session_is_fetched_in_turn_whatever_the_last_one_did() {
        let (tx, rx) = mpsc::unbounded_channel();
        let fetched = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&fetched);
        for id in ["HIT", "MISS", "ERR"] {
            tx.send(id.to_owned()).expect("send");
        }
        drop(tx);

        fetch_sessions(rx, move |id: String| {
            log.lock().expect("lock").push(id.clone());
            async move {
                match id.as_str() {
                    "HIT" => Fetched::Imported,
                    "MISS" => Fetched::NoBackupKey,
                    _ => Fetched::Failed,
                }
            }
        })
        .await;

        assert_eq!(*fetched.lock().expect("lock"), ["HIT", "MISS", "ERR"]);
    }
}
