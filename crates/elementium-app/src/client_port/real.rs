//! [`ClientPort`] over the real `elementium-client` API.
//!
//! The `SignedIn` account, the sync service and the room-list stream stay inside this type;
//! only plain data leaves it.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};

use futures_util::{FutureExt, StreamExt};

use elementium_client::{
    EncryptionStatus, IncomingRequests, ListDiff, PasswordCredentials, PasswordSignInError,
    RecoveryKey, RecoveryRestoreError, RecoverySetupError, RoomListUpdates, RoomSummary,
    SessionMeta, SessionRestoreError, SignedIn, StateStream, StoreLocation, SyncHandle,
    TimelineError, TimelineHandle, TimelineSender, VerificationHandle, recovery,
    sign_in_with_password, verification,
};
use elementium_platform::{BoxFuture, SecretStore};

use super::{
    AccountInfo, ClientPort, ClientPortError, OpenedRoom, PasswordSignIn, TimelineUpdate,
    VerificationCommand, VerificationUpdate, cause,
};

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

/// The room whose timeline is open. Replacing it drops the old handle and stops its task.
struct OpenTimeline {
    room_id: String,
    handle: TimelineHandle,
    sender: TimelineSender,
}

struct Live {
    signed_in: SignedIn,
    sync: Arc<SyncHandle>,
    rooms: Option<RoomListUpdates>,
    timeline: Option<OpenTimeline>,
    verification: Option<ActiveVerification>,
    incoming: IncomingRequests,
    pending: VecDeque<VerificationUpdate>,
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

    /// The signed-in account, cloned out so a future can use it without the lock.
    fn signed_in(&self) -> Result<SignedIn, ClientPortError> {
        self.live()
            .as_ref()
            .map(|live| live.signed_in.clone())
            .ok_or(ClientPortError::NotSignedIn)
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
        let incoming = verification::incoming_requests(&signed_in.client, &signed_in.session_id);
        *self.live() = Some(Live {
            signed_in,
            sync: Arc::new(sync),
            rooms: None,
            verification: None,
            incoming,
            pending: VecDeque::new(),
            timeline: None,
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
            let signed_in = inner
                .live()
                .as_ref()
                .map(|live| live.signed_in.clone())
                .ok_or(ClientPortError::NotSignedIn)?;
            let handle = TimelineHandle::open_by_id(&signed_in, &room_id, &signed_in.session_id)
                .await
                .map_err(|error| map_timeline("Opening the room", &room_id, &error))?;
            let sender = handle.sender();
            if let Some(live) = inner.live().as_mut() {
                live.timeline = Some(OpenTimeline {
                    room_id: room_id.clone(),
                    handle,
                    sender,
                });
            }
            Ok(OpenedRoom { room_id })
        })
    }

    fn poll_timeline(&self) -> Option<TimelineUpdate> {
        let mut live = self.inner.live();
        let open = live.as_mut()?.timeline.as_mut()?;
        let diffs = open.handle.updates.try_next()?;
        let room_id = open.room_id.clone();
        drop(live);
        Some(TimelineUpdate { room_id, diffs })
    }

    fn send_text(
        &self,
        room_id: String,
        body: String,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        let inner = Arc::clone(&self.inner);
        Box::pin(async move {
            let sender = inner
                .live()
                .as_ref()
                .ok_or(ClientPortError::NotSignedIn)?
                .timeline
                .as_ref()
                .filter(|open| open.room_id == room_id)
                .map(|open| open.sender.clone());
            let sender = sender.ok_or_else(|| ClientPortError::UnknownRoom {
                room_id: room_id.clone(),
            })?;
            sender
                .send_text(&body)
                .await
                .map_err(|error| map_timeline("Sending the message", &room_id, &error))
        })
    }

    fn encryption_status(&self) -> BoxFuture<'static, Result<EncryptionStatus, ClientPortError>> {
        let inner = Arc::clone(&self.inner);
        Box::pin(async move {
            let signed_in = inner.signed_in()?;
            Ok(recovery::status(&signed_in.client, &signed_in.session_id).await)
        })
    }

    fn start_verification(&self) -> BoxFuture<'static, Result<(), ClientPortError>> {
        let inner = Arc::clone(&self.inner);
        Box::pin(async move {
            let signed_in = inner.signed_in()?;
            let own = signed_in.session.meta.user_id.clone();
            let handle =
                VerificationHandle::request_user(&signed_in.client, &signed_in.session_id, &own)
                    .await
                    .map_err(|error| ClientPortError::Failed {
                        operation: "Starting verification",
                        source: cause(&error),
                    })?;
            if let Some(live) = inner.live().as_mut() {
                live.pending.push_back(VerificationUpdate::Began {
                    other_user_id: String::new(),
                    we_started: true,
                    is_self: true,
                });
                live.verification = Some(ActiveVerification {
                    states: handle.states(),
                    handle,
                });
            }
            Ok(())
        })
    }

    fn verification_command(
        &self,
        command: VerificationCommand,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        let inner = Arc::clone(&self.inner);
        Box::pin(async move {
            let handle = inner
                .live()
                .as_ref()
                .ok_or(ClientPortError::NotSignedIn)?
                .verification
                .as_ref()
                .map(|active| active.handle.clone())
                .ok_or(ClientPortError::NoVerification)?;
            let done = match command {
                VerificationCommand::Accept => handle.accept().await,
                VerificationCommand::StartSas => handle.start_sas().await,
                VerificationCommand::Confirm => handle.confirm().await,
                VerificationCommand::Mismatch => handle.mismatch().await,
                VerificationCommand::Cancel => handle.cancel().await,
            };
            done.map_err(|error| ClientPortError::Failed {
                operation: "Verifying",
                source: cause(&error),
            })
        })
    }

    #[allow(
        clippy::significant_drop_tightening,
        reason = "the returned update borrows nothing; the guard guards all the fields it reads"
    )]
    fn poll_verification(&self) -> Option<VerificationUpdate> {
        let mut guard = self.inner.live();
        let live = guard.as_mut()?;
        if let Some(update) = live.pending.pop_front() {
            return Some(update);
        }
        if let Ok(handle) = live.incoming.try_recv() {
            // A flow that is still running keeps the screen; the newer request is dropped.
            if live.verification.is_some() {
                tracing::info!("verification request ignored: another flow is running");
            } else {
                let update = VerificationUpdate::Began {
                    other_user_id: handle.other_user_id(),
                    we_started: handle.we_started(),
                    is_self: handle.is_self_verification(),
                };
                live.verification = Some(ActiveVerification {
                    states: handle.states(),
                    handle,
                });
                return Some(update);
            }
        }
        let active = live.verification.as_mut()?;
        match active.states.next().now_or_never() {
            Some(Some(state)) => {
                if state.is_terminal() {
                    live.verification = None;
                }
                Some(VerificationUpdate::State(state))
            }
            Some(None) => {
                live.verification = None;
                None
            }
            None => None,
        }
    }

    fn setup_recovery(
        &self,
        passphrase: Option<RecoveryKey>,
    ) -> BoxFuture<'static, Result<RecoveryKey, ClientPortError>> {
        let inner = Arc::clone(&self.inner);
        Box::pin(async move {
            let signed_in = inner.signed_in()?;
            recovery::setup(
                &signed_in.client,
                &signed_in.session_id,
                passphrase.as_ref(),
            )
            .await
            .map_err(|error| match error {
                RecoverySetupError::BackupExists => ClientPortError::BackupExists,
                other @ RecoverySetupError::Setup { .. } => ClientPortError::Failed {
                    operation: "Setting up the key backup",
                    source: cause(&other),
                },
            })
        })
    }

    fn restore_recovery(
        &self,
        key: RecoveryKey,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        let inner = Arc::clone(&self.inner);
        Box::pin(async move {
            let signed_in = inner.signed_in()?;
            recovery::restore(&signed_in.client, &signed_in.session_id, &key)
                .await
                .map_err(|error| match error {
                    RecoveryRestoreError::InvalidKey => ClientPortError::InvalidRecoveryKey,
                    RecoveryRestoreError::NoRecovery => ClientPortError::NoRecovery,
                    other @ RecoveryRestoreError::Restore { .. } => ClientPortError::Failed {
                        operation: "Restoring from the recovery key",
                        source: cause(&other),
                    },
                })
        })
    }
}

/// The verification in progress and the stream of its states.
struct ActiveVerification {
    handle: VerificationHandle,
    states: StateStream,
}

fn map_timeline(operation: &'static str, room_id: &str, error: &TimelineError) -> ClientPortError {
    match error {
        TimelineError::InvalidRoomId { .. } | TimelineError::UnknownRoom { .. } => {
            ClientPortError::UnknownRoom {
                room_id: room_id.to_owned(),
            }
        }
        _ => ClientPortError::Failed {
            operation,
            source: cause(error),
        },
    }
}
