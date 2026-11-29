//! Keeps a signed-in session's saved tokens current and reports when the homeserver ends it.

use std::sync::Arc;

use elementium_platform::SecretStore;
use matrix_sdk::{Client, SessionChange};
use tokio::sync::{broadcast, mpsc};

use crate::rooms::{TaskGuard, spawn_guarded};
use crate::{AccountSession, SignedIn};

/// The homeserver no longer accepts the session and a token refresh did not fix it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionEnded {
    /// The server said the device may sign in again (`soft_logout`).
    pub soft_logout: bool,
}

/// Follows the session changes of one client until dropped.
///
/// A refreshed token pair is written back to the `SecretStore`: OIDC homeservers rotate the
/// refresh token on every use, so the old one stops working after the first refresh.
#[derive(Debug)]
pub struct SessionWatch {
    ended: mpsc::UnboundedReceiver<SessionEnded>,
    _task: TaskGuard,
}

impl SessionWatch {
    /// Start following `signed_in`'s client. Changes from this call on are not missed.
    #[must_use]
    pub fn start(signed_in: &SignedIn, secrets: Arc<dyn SecretStore>) -> Self {
        let changes = signed_in.client.subscribe_to_session_changes();
        let (tx, ended) = mpsc::unbounded_channel();
        let task = spawn_guarded(follow(
            signed_in.client.clone(),
            signed_in.session.clone(),
            secrets,
            changes,
            tx,
        ));
        Self { ended, _task: task }
    }

    /// The end of the session, once it has happened. Never blocks.
    pub fn try_ended(&mut self) -> Option<SessionEnded> {
        elementium_platform::ui_wake::poll_once(|cx| self.ended.poll_recv(cx)).flatten()
    }
}

async fn follow(
    client: Client,
    mut session: AccountSession,
    secrets: Arc<dyn SecretStore>,
    mut changes: broadcast::Receiver<SessionChange>,
    ended: mpsc::UnboundedSender<SessionEnded>,
) {
    loop {
        match changes.recv().await {
            Ok(SessionChange::TokensRefreshed) => {
                persist_tokens(&client, &mut session, &*secrets).await;
            }
            Ok(SessionChange::UnknownToken(data)) => {
                tracing::warn!(
                    user_id = %session.meta.user_id,
                    soft_logout = data.soft_logout,
                    "the homeserver rejected the session's token and a refresh did not help"
                );
                // The receiver may be gone already; nobody is left to tell.
                let _ = ended.send(SessionEnded {
                    soft_logout: data.soft_logout,
                });
                elementium_platform::ui_wake::request();
                return;
            }
            Err(broadcast::error::RecvError::Lagged(missed)) => {
                tracing::warn!(
                    missed,
                    "session changes were missed; saving the current tokens"
                );
                persist_tokens(&client, &mut session, &*secrets).await;
            }
            Err(broadcast::error::RecvError::Closed) => return,
        }
    }
}

/// Save the client's current tokens as `session`'s secrets. A failure is logged, not fatal:
/// the running session still works, the next launch would need to sign in again.
async fn persist_tokens(client: &Client, session: &mut AccountSession, secrets: &dyn SecretStore) {
    let Some(tokens) = client.session_tokens() else {
        tracing::warn!(user_id = %session.meta.user_id, "tokens refreshed but the client holds none");
        return;
    };
    session.secrets.access_token = tokens.access_token;
    session.secrets.refresh_token = tokens.refresh_token;
    if let Err(error) = session.save(secrets).await {
        tracing::warn!(
            %error,
            cause = ?std::error::Error::source(&error),
            user_id = %session.meta.user_id,
            "refreshed tokens not saved; the next launch will need a new sign-in"
        );
    }
}
