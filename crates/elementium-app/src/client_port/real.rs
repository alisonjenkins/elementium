//! [`ClientPort`] over the real `elementium-client` API.
//!
//! The `SignedIn` account, the sync service and the room-list stream stay inside this type;
//! only plain data leaves it.

use std::sync::{Arc, Mutex, PoisonError};

use elementium_client::{
    ListDiff, PasswordCredentials, PasswordSignInError, RoomListUpdates, RoomSummary, SessionMeta,
    SessionRestoreError, SignedIn, StoreLocation, SyncHandle, sign_in_with_password,
};
use elementium_platform::{BoxFuture, SecretStore};

use super::{AccountInfo, ClientPort, ClientPortError, OpenedRoom, PasswordSignIn, cause};

/// What [`RealPort`] needs from the platform.
pub struct RealPortConfig {
    /// Where session secrets live. Comes from `PlatformBackends::secrets`.
    pub secrets: Arc<dyn SecretStore>,
    /// Where the client keeps its store.
    pub store: StoreLocation,
    /// The device name shown in the user's session list.
    pub device_name: String,
    /// The session to restore. Nothing persists a [`SessionMeta`] yet, so the caller supplies
    /// it; `None` makes [`ClientPort::restore_session`] report no saved session.
    pub saved_session: Option<SessionMeta>,
}

struct Live {
    signed_in: SignedIn,
    sync: Arc<SyncHandle>,
    rooms: Option<RoomListUpdates>,
}

struct Inner {
    config: RealPortConfig,
    live: Mutex<Option<Live>>,
}

/// The real client behind [`ClientPort`]. Cheap to clone; clones share one session.
#[derive(Clone)]
pub struct RealPort {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for RealPort {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RealPort").finish_non_exhaustive()
    }
}

impl RealPort {
    #[must_use]
    pub fn new(config: RealPortConfig) -> Self {
        Self {
            inner: Arc::new(Inner {
                config,
                live: Mutex::new(None),
            }),
        }
    }
}

impl Inner {
    fn live(&self) -> std::sync::MutexGuard<'_, Option<Live>> {
        self.live.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Start syncing for `signed_in` and keep it as the live session.
    async fn go_live(&self, signed_in: SignedIn) -> Result<AccountInfo, ClientPortError> {
        let info = AccountInfo {
            user_id: signed_in.session.meta.user_id.clone(),
            session_id: signed_in.session_id.clone(),
        };
        let sync = SyncHandle::new(signed_in.client.clone(), &signed_in.session_id)
            .await
            .map_err(|source| ClientPortError::Failed {
                operation: "Starting sync",
                source: cause(&source),
            })?;
        sync.start().await;
        *self.live() = Some(Live {
            signed_in,
            sync: Arc::new(sync),
            rooms: None,
        });
        Ok(info)
    }
}

fn map_sign_in(error: &PasswordSignInError) -> ClientPortError {
    match error {
        PasswordSignInError::Rejected { .. } => ClientPortError::BadCredentials,
        PasswordSignInError::Client { homeserver, .. }
        | PasswordSignInError::Login { homeserver, .. } => ClientPortError::Homeserver {
            homeserver: homeserver.clone(),
            source: cause(error),
        },
        PasswordSignInError::Save { .. } => ClientPortError::SecretStore {
            source: cause(error),
        },
        PasswordSignInError::Passphrase { .. } => ClientPortError::Failed {
            operation: "Signing in",
            source: cause(error),
        },
    }
}

fn map_restore(error: &SessionRestoreError) -> ClientPortError {
    match error {
        SessionRestoreError::SecretMissing { .. } => ClientPortError::NoSavedSession,
        SessionRestoreError::Store { .. } => ClientPortError::SecretStore {
            source: cause(error),
        },
        _ => ClientPortError::Failed {
            operation: "Restoring the session",
            source: cause(error),
        },
    }
}

impl ClientPort for RealPort {
    fn sign_in_password(
        &self,
        request: PasswordSignIn,
    ) -> BoxFuture<'static, Result<AccountInfo, ClientPortError>> {
        let inner = Arc::clone(&self.inner);
        Box::pin(async move {
            let credentials = PasswordCredentials {
                homeserver: &request.homeserver,
                username: &request.username,
                password: request.password.expose(),
            };
            let signed_in = sign_in_with_password(
                &credentials,
                &inner.config.device_name,
                &*inner.config.secrets,
                &inner.config.store,
            )
            .await
            .map_err(|error| map_sign_in(&error))?;
            // The password has done its job; zero it before the slower sync start.
            drop(request);
            inner.go_live(signed_in).await
        })
    }

    fn restore_session(&self) -> BoxFuture<'static, Result<AccountInfo, ClientPortError>> {
        let inner = Arc::clone(&self.inner);
        Box::pin(async move {
            let meta = inner
                .config
                .saved_session
                .clone()
                .ok_or(ClientPortError::NoSavedSession)?;
            let signed_in = SignedIn::restore(meta, &*inner.config.secrets, &inner.config.store)
                .await
                .map_err(|error| map_restore(&error))?;
            inner.go_live(signed_in).await
        })
    }

    fn start_room_list(&self) -> BoxFuture<'static, Result<(), ClientPortError>> {
        let inner = Arc::clone(&self.inner);
        Box::pin(async move {
            let sync = inner
                .live()
                .as_ref()
                .map(|live| Arc::clone(&live.sync))
                .ok_or(ClientPortError::NotSignedIn)?;
            let rooms = sync
                .room_list()
                .await
                .map_err(|source| ClientPortError::Failed {
                    operation: "Loading the room list",
                    source: cause(&source),
                })?;
            if let Some(live) = inner.live().as_mut() {
                live.rooms = Some(rooms);
            }
            Ok(())
        })
    }

    fn poll_room_list(&self) -> Option<Vec<ListDiff<RoomSummary>>> {
        self.inner
            .live()
            .as_mut()?
            .rooms
            .as_mut()?
            .updates
            .try_next()
    }

    fn open_room(
        &self,
        room_id: String,
    ) -> BoxFuture<'static, Result<OpenedRoom, ClientPortError>> {
        let inner = Arc::clone(&self.inner);
        Box::pin(async move {
            // Opening a timeline needs the SDK's `Room`, which the app must not touch.
            // `elementium-client` has no by-id entry point yet; the timeline track adds one.
            let user_id = inner
                .live()
                .as_ref()
                .map(|live| live.signed_in.session.meta.user_id.clone());
            let Some(user_id) = user_id else {
                return Err(ClientPortError::NotSignedIn);
            };
            tracing::debug!(
                user_id = %user_id,
                room_id = %room_id,
                "open_room has no timeline to open yet"
            );
            Err(ClientPortError::Unsupported {
                operation: "Opening a room",
            })
        })
    }
}
