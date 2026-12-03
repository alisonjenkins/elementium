//! [`ClientPort`] over the real `elementium-client` API.
//!
//! The `SignedIn` account, the sync service and the room-list stream stay inside this type;
//! only plain data leaves it.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};

use futures_util::StreamExt;

use elementium_client::{
    CreateRoomError, EncryptionStatus, IncomingRequests, InviteError, ListDiff, Media, MediaSize,
    MembersError, NewRoom, OAuthSignInError, OAuthSignInRequest, PasswordCredentials,
    PasswordSignInError, PermalinkError, RecoveryKey, RecoveryRestoreError, RecoverySetupError,
    RoomListUpdates, RoomSummary, SessionMeta, SessionRestoreError, SessionWatch, SignedIn,
    StartDmError, StateStream, StoreLocation, SyncHandle, SyncStatus, TimelineError,
    TimelineHandle, TimelineSender, TypingWatch, VerificationHandle, accept_invite,
    carry_over_room_keys, create_room, decline_invite, event_permalink, fetch_media, recovery,
    retire_ended_session, room_members, sign_in_with_oauth, sign_in_with_password, sign_out,
    start_dm, verification,
};
use elementium_platform::{BoxFuture, SecretStore, ui_wake};

use super::latest::LatestWins;
use super::{
    AccountInfo, ClientPort, ClientPortError, OpenedRoom, OutgoingText, PasswordSignIn, SsoSignIn,
    ThreadUpdate, TimelineUpdate, TypingUpdate, VerificationCommand, VerificationUpdate, cause,
};
use crate::session_meta::SessionMetaFile;

/// How long to wait for the user to finish signing in in their browser.
const SSO_TIMEOUT: std::time::Duration = std::time::Duration::from_mins(5);

/// How long opening a room waits for the first sync to bring it; a slow homeserver's first
/// sync takes seconds, and a room that is still missing after this is not coming.
#[cfg(not(target_arch = "wasm32"))]
const ROOM_SYNC_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// Events asked for per scroll to the top: about a screen and a half of short messages, so one
/// request usually fills the view without a long wait.
const HISTORY_PAGE: u16 = 30;

/// Shown to the user on the homeserver's consent page.
const CLIENT_URI: &str = "https://github.com/alisonjenkins/elementium";

/// What [`RealPort`] needs from the platform.
pub struct RealPortConfig {
    /// Where session secrets live. Comes from `PlatformBackends::secrets`.
    pub secrets: Arc<dyn SecretStore>,
    /// Where the client keeps its store.
    pub store: StoreLocation,
    /// The device name shown in the user's session list.
    pub device_name: String,
    /// Where the signed-in account's [`SessionMeta`] is kept between launches. `None` (a
    /// target without a file system) means nothing is saved or restored.
    pub session_file: Option<SessionMetaFile>,
}

/// The room whose timeline is open. Replacing it drops the old handle and stops its task.
struct OpenTimeline {
    room_id: String,
    handle: TimelineHandle,
    sender: TimelineSender,
    typing: TypingWatch,
}

struct OpenThread {
    room_id: String,
    root: String,
    handle: TimelineHandle,
    sender: TimelineSender,
}

struct Live {
    signed_in: SignedIn,
    watch: SessionWatch,
    sync: Arc<SyncHandle>,
    sync_status: elementium_client::SyncStatusReceiver,
    /// Recovery and key backup changes, as the SDK reports them.
    encryption: elementium_client::StatusWatch,
    rooms: Option<RoomListUpdates>,
    timeline: Option<OpenTimeline>,
    thread: Option<OpenThread>,
    verification: Option<ActiveVerification>,
    incoming: IncomingRequests,
    pending: VecDeque<VerificationUpdate>,
    /// Call keys from the first sync on, for calls joined later.
    call_keys: elementium_client::CallKeyInbox,
    /// The runtime the session went live on, entered again when the session is dropped.
    #[cfg(not(target_arch = "wasm32"))]
    runtime: Option<tokio::runtime::Handle>,
}

struct Inner {
    config: RealPortConfig,
    live: Mutex<Option<Live>>,
    /// Which `open_room` call is the newest: rooms open at very different speeds, and only
    /// the newest may install its timeline.
    room_opens: LatestWins,
    /// The same for `open_thread`; closing the thread, or opening a room, cancels it.
    thread_opens: LatestWins,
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
                room_opens: LatestWins::default(),
                thread_opens: LatestWins::default(),
            }),
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        let live = self
            .live
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        #[cfg(not(target_arch = "wasm32"))]
        {
            let runtime = live.as_ref().and_then(|live| live.runtime.clone());
            drop_in_runtime(live, runtime.as_ref());
        }
        #[cfg(target_arch = "wasm32")]
        drop(live);
    }
}

/// Why a live session stops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ending {
    /// The user signed out: the device and everything on it go.
    SignOut,
    /// The homeserver ended the session: its room keys are kept for the next sign-in.
    EndedByServer,
}

/// Stop `live`'s sync, sign out, and clear the saved session file. Every other handle on the
/// client is dropped first: `sign_out` wipes the store and needs the client gone.
async fn end_live(inner: &Inner, live: Live, ending: Ending) -> Result<(), ClientPortError> {
    let Live {
        signed_in,
        watch,
        sync,
        sync_status,
        encryption,
        rooms,
        timeline,
        thread,
        verification,
        incoming,
        pending,
        call_keys: _,
        #[cfg(not(target_arch = "wasm32"))]
            runtime: _,
    } = live;
    drop((
        watch,
        sync_status,
        encryption,
        rooms,
        timeline,
        thread,
        verification,
        incoming,
        pending,
    ));
    sync.stop().await;
    drop(sync);
    let secrets = &*inner.config.secrets;
    let store = &inner.config.store;
    let signed_out = match ending {
        Ending::SignOut => sign_out(signed_in, secrets, store).await,
        Ending::EndedByServer => retire_ended_session(signed_in, secrets, store).await,
    }
    .map_err(|error| ClientPortError::Failed {
        operation: "Signing out",
        source: cause(&error),
    });
    let file_cleared = inner.config.session_file.as_ref().map_or(Ok(()), |file| {
        file.clear().map_err(|error| ClientPortError::Failed {
            operation: "Clearing the saved session",
            source: cause(&error),
        })
    });
    match (signed_out, file_cleared) {
        (Err(error), file) => {
            if let Err(file_error) = file {
                tracing::warn!(error = %file_error, cause = ?std::error::Error::source(&file_error), "saved session file not cleared either");
            }
            Err(error)
        }
        (Ok(()), file) => file,
    }
}

/// Drop `value` inside `runtime`'s context. The store's connection pool hands each connection
/// to a tokio blocking thread when dropped, and panics outside a runtime; the last session
/// handle can be dropped on Bevy's main thread at exit, after the runtime has stopped. A
/// stopped runtime declines the hand-off without panicking.
#[cfg(not(target_arch = "wasm32"))]
fn drop_in_runtime<T>(value: T, runtime: Option<&tokio::runtime::Handle>) {
    let _context = runtime.map(tokio::runtime::Handle::enter);
    drop(value);
}

impl Inner {
    fn live(&self) -> std::sync::MutexGuard<'_, Option<Live>> {
        self.live.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Follow `handle`, a flow we started, as the running verification.
    fn track_verification(&self, handle: VerificationHandle, other_user_id: String, is_self: bool) {
        if let Some(live) = self.live().as_mut() {
            live.pending.push_back(VerificationUpdate::Began {
                other_user_id,
                we_started: true,
                is_self,
            });
            live.verification = Some(ActiveVerification {
                states: handle.states(),
                handle,
            });
        }
    }

    /// The signed-in account, cloned out so a future can use it without the lock.
    fn signed_in(&self) -> Result<SignedIn, ClientPortError> {
        self.live()
            .as_ref()
            .map(|live| live.signed_in.clone())
            .ok_or(ClientPortError::NotSignedIn)
    }

    /// Give a fresh sign-in the room keys of this account's session the homeserver ended, if
    /// one was kept. Before sync starts, so the first timelines already decrypt with them.
    async fn carry_over(&self, signed_in: &SignedIn) {
        carry_over_room_keys(signed_in, &*self.config.secrets, &self.config.store).await;
    }

    /// Start syncing for `signed_in` and keep it as the live session.
    async fn go_live(&self, signed_in: SignedIn) -> Result<AccountInfo, ClientPortError> {
        if let Some(file) = &self.config.session_file {
            if let Err(error) = file.save(&signed_in.session.meta) {
                // Signed in, but the next launch will ask for the password again.
                tracing::warn!(%error, cause = ?std::error::Error::source(&error), "session not saved");
            }
            if let Err(error) = file.remember_homeserver(&signed_in.session.meta.homeserver) {
                // Only the sign-in form's suggestion is lost.
                tracing::warn!(%error, cause = ?std::error::Error::source(&error), "homeserver not remembered");
            }
        }
        // Before anything talks to the homeserver. A restored access token has often expired,
        // so the first request refreshes it, and the homeserver rotates the refresh token with
        // it. A refresh nobody is subscribed to yet is never saved, and the next launch then
        // presents the old refresh token, which ends the session (`invalid_grant`).
        let watch = SessionWatch::start(&signed_in, Arc::clone(&self.config.secrets));
        let info = AccountInfo {
            user_id: signed_in.session.meta.user_id.clone(),
            session_id: signed_in.session_id.clone(),
        };
        // Before the first sync: a peer can send its key in that sync, before any call is open.
        let call_keys = elementium_client::CallKeyInbox::start(&signed_in.client);
        let sync = SyncHandle::new(signed_in.client.clone(), &signed_in.session_id)
            .await
            .map_err(|source| ClientPortError::Failed {
                operation: "Starting sync",
                source: cause(&source),
            })?;
        sync.start().await;
        let mut sync_status = sync.status_receiver();
        // The first poll reports where sync stands now, not only later changes.
        sync_status.mark_changed();
        let incoming = verification::incoming_requests(&signed_in.client, &signed_in.session_id);
        let encryption =
            elementium_client::StatusWatch::start(&signed_in.client, &signed_in.session_id);
        // An open still running for an earlier session must not install into this one.
        self.room_opens.cancel();
        self.thread_opens.cancel();
        *self.live() = Some(Live {
            signed_in,
            watch,
            sync: Arc::new(sync),
            sync_status,
            encryption,
            rooms: None,
            verification: None,
            incoming,
            pending: VecDeque::new(),
            timeline: None,
            thread: None,
            call_keys,
            #[cfg(not(target_arch = "wasm32"))]
            runtime: tokio::runtime::Handle::try_current().ok(),
        });
        Ok(info)
    }
}

/// The saved session, or why there is none.
fn saved_meta(file: Option<&SessionMetaFile>) -> Result<SessionMeta, ClientPortError> {
    let file = file.ok_or(ClientPortError::NoSavedSession)?;
    file.load()
        .map_err(|error| ClientPortError::Failed {
            operation: "Reading the saved session",
            source: cause(&error),
        })?
        .ok_or(ClientPortError::NoSavedSession)
}

fn map_sso(error: &OAuthSignInError) -> ClientPortError {
    match error {
        OAuthSignInError::Unsupported => ClientPortError::SsoUnavailable,
        OAuthSignInError::OpenBrowser { .. } => ClientPortError::BrowserNotOpened,
        OAuthSignInError::Timeout { .. } => ClientPortError::SsoTimedOut,
        OAuthSignInError::Client { homeserver, .. }
        | OAuthSignInError::Authorize { homeserver, .. }
        | OAuthSignInError::Finish { homeserver, .. } => ClientPortError::Homeserver {
            homeserver: homeserver.clone(),
            source: cause(error),
        },
        OAuthSignInError::Save { .. } => ClientPortError::SecretStore {
            source: cause(error),
        },
        _ => ClientPortError::Failed {
            operation: "Signing in with single sign-on",
            source: cause(error),
        },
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

/// The sender for a message to `room_id`, or to its thread at `thread_root`, which must be the
/// open one: a thread timeline's sender is what puts a message in the thread.
fn live_sender(
    live: Option<&Live>,
    room_id: &str,
    thread_root: Option<&str>,
) -> Result<TimelineSender, ClientPortError> {
    let live = live.ok_or(ClientPortError::NotSignedIn)?;
    thread_root.map_or_else(
        || {
            live.timeline
                .as_ref()
                .filter(|open| open.room_id == room_id)
                .map(|open| open.sender.clone())
                .ok_or_else(|| ClientPortError::UnknownRoom {
                    room_id: room_id.to_owned(),
                })
        },
        |root| {
            live.thread
                .as_ref()
                .filter(|open| open.room_id == room_id && open.root == root)
                .map(|open| open.sender.clone())
                .ok_or(ClientPortError::Failed {
                    operation: "Replying in the thread",
                    source: Box::new(super::Cause("that thread is not open".to_owned())),
                })
        },
    )
}

impl ClientPort for RealPort {
    fn call_account(&self) -> Result<elementium_client::CallAccount, ClientPortError> {
        let (client, call_keys) = self
            .inner
            .live()
            .as_ref()
            .map(|live| (live.signed_in.client.clone(), live.call_keys.clone()))
            .ok_or(ClientPortError::NotSignedIn)?;
        elementium_client::CallAccount::from_client(&client, call_keys)
            .map_err(|_| ClientPortError::NotSignedIn)
    }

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
            inner.carry_over(&signed_in).await;
            inner.go_live(signed_in).await
        })
    }

    fn sign_in_sso(
        &self,
        request: SsoSignIn,
    ) -> BoxFuture<'static, Result<AccountInfo, ClientPortError>> {
        let inner = Arc::clone(&self.inner);
        Box::pin(async move {
            let oauth = OAuthSignInRequest {
                homeserver: &request.homeserver,
                client_name: elementium_types::product::DISPLAY_NAME,
                client_uri: CLIENT_URI,
                timeout: SSO_TIMEOUT,
            };
            let signed_in = sign_in_with_oauth(
                &oauth,
                |url| crate::platform::open_in_browser(url.as_str()).map_err(Into::into),
                &*inner.config.secrets,
                &inner.config.store,
            )
            .await
            .map_err(|error| map_sso(&error))?;
            inner.carry_over(&signed_in).await;
            inner.go_live(signed_in).await
        })
    }

    fn restore_session(&self) -> BoxFuture<'static, Result<AccountInfo, ClientPortError>> {
        let inner = Arc::clone(&self.inner);
        Box::pin(async move {
            let meta = saved_meta(inner.config.session_file.as_ref())?;
            let signed_in = SignedIn::restore(meta, &*inner.config.secrets, &inner.config.store)
                .await
                .map_err(|error| map_restore(&error))?;
            inner.go_live(signed_in).await
        })
    }

    fn poll_session_ended(&self) -> Option<BoxFuture<'static, ()>> {
        let live = {
            let mut guard = self.inner.live();
            guard.as_mut()?.watch.try_ended()?;
            guard.take()?
        };
        let inner = Arc::clone(&self.inner);
        Some(Box::pin(async move {
            let user_id = live.signed_in.session.meta.user_id.clone();
            // The tokens are dead, so the saved session could only fail the next launch the
            // same way; sign-in starts with a new device, which takes this one's room keys.
            if let Err(error) = end_live(&inner, live, Ending::EndedByServer).await {
                tracing::warn!(%error, cause = ?std::error::Error::source(&error), %user_id, "ended session not fully cleared");
            }
        }))
    }

    fn poll_sync_status(&self) -> Option<SyncStatus> {
        let mut guard = self.inner.live();
        let receiver = &mut guard.as_mut()?.sync_status;
        // A closed channel means sync is gone with the session; nothing more to report.
        if !receiver.has_changed().unwrap_or(false) {
            return None;
        }
        let status = receiver.borrow_and_update().clone();
        drop(guard);
        Some(status)
    }

    fn poll_encryption_status(&self) -> Option<EncryptionStatus> {
        self.inner.live().as_mut()?.encryption.try_next()
    }

    fn restart_sync(&self) -> BoxFuture<'static, ()> {
        let sync = self
            .inner
            .live()
            .as_ref()
            .map(|live| Arc::clone(&live.sync));
        Box::pin(async move {
            if let Some(sync) = sync {
                sync.restart().await;
            }
        })
    }

    fn sign_out(&self) -> BoxFuture<'static, Result<(), ClientPortError>> {
        let live = self.inner.live().take();
        let inner = Arc::clone(&self.inner);
        Box::pin(async move {
            let live = live.ok_or(ClientPortError::NotSignedIn)?;
            let user_id = live.signed_in.session.meta.user_id.clone();
            let result = end_live(&inner, live, Ending::SignOut).await;
            match &result {
                Ok(()) => tracing::info!(%user_id, "signed out"),
                Err(error) => {
                    tracing::warn!(%error, cause = ?std::error::Error::source(error), %user_id, "signed out, but not everything was cleared");
                }
            }
            result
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
        // Taken when the room is asked for, not when it has opened: the calls come in the
        // user's order, the openings finish in any order.
        let ticket = inner.room_opens.begin();
        // A thread belongs to the room it was opened in.
        inner.thread_opens.cancel();
        Box::pin(async move {
            let (signed_in, sync) = inner
                .live()
                .as_ref()
                .map(|live| (live.signed_in.clone(), Arc::clone(&live.sync)))
                .ok_or(ClientPortError::NotSignedIn)?;
            sync.subscribe_room(&room_id)
                .await
                .map_err(|error| ClientPortError::Failed {
                    operation: "Subscribing to the room",
                    source: cause(&error),
                })?;
            // The browser build has no timer here to bound a wait with, so it looks once.
            #[cfg(not(target_arch = "wasm32"))]
            let opened = TimelineHandle::open_by_id_within(
                &signed_in,
                &room_id,
                &signed_in.session_id,
                ROOM_SYNC_WAIT,
            )
            .await;
            #[cfg(target_arch = "wasm32")]
            let opened =
                TimelineHandle::open_by_id(&signed_in, &room_id, &signed_in.session_id).await;
            let handle =
                opened.map_err(|error| map_timeline("Opening the room", &room_id, &error))?;
            let sender = handle.sender();
            let typing = handle.typing();
            if let Some(live) = inner.live().as_mut() {
                // Checked under the lock the install happens under. A room asked for after
                // this one owns the slot, even while it is still opening: installing this
                // handle over it would leave that room without updates and unable to send.
                if !inner.room_opens.is_latest(ticket) {
                    tracing::debug!(%room_id, "room opened after a newer one was asked for; dropped");
                    return Err(ClientPortError::Superseded);
                }
                live.timeline = Some(OpenTimeline {
                    room_id: room_id.clone(),
                    handle,
                    sender,
                    typing,
                });
                live.thread = None;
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

    fn send_reply(
        &self,
        room_id: String,
        in_reply_to: String,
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
                .send_reply(&body, &in_reply_to)
                .await
                .map_err(|error| map_timeline("Replying to a message", &room_id, &error))
        })
    }

    fn send_message(
        &self,
        message: OutgoingText,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        let inner = Arc::clone(&self.inner);
        Box::pin(async move {
            let OutgoingText {
                room_id,
                body,
                thread_root,
                in_reply_to,
                mentions,
            } = message;
            let sender = live_sender(inner.live().as_ref(), &room_id, thread_root.as_deref())?;
            match (thread_root, in_reply_to) {
                (None, Some(event_id)) => sender
                    .send_reply_mentioning(&body, &mentions, &event_id)
                    .await
                    .map_err(|error| map_timeline("Replying to a message", &room_id, &error)),
                (Some(_), _) => sender
                    .send_mentioning(&body, &mentions)
                    .await
                    .map_err(|error| map_timeline("Replying in the thread", &room_id, &error)),
                (None, None) => sender
                    .send_mentioning(&body, &mentions)
                    .await
                    .map_err(|error| map_timeline("Sending the message", &room_id, &error)),
            }
        })
    }

    fn room_members(
        &self,
        room_id: String,
    ) -> BoxFuture<'static, Result<Vec<elementium_client::RoomMember>, ClientPortError>> {
        let inner = Arc::clone(&self.inner);
        Box::pin(async move {
            let signed_in = inner.signed_in()?;
            room_members(&signed_in, &room_id)
                .await
                .map_err(|error| match error {
                    MembersError::UnknownRoom { .. } => ClientPortError::UnknownRoom { room_id },
                    MembersError::Load(_) => ClientPortError::Failed {
                        operation: "Reading the room's members",
                        source: cause(&error),
                    },
                })
        })
    }

    fn set_typing(
        &self,
        room_id: String,
        typing: bool,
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
                .set_typing(typing)
                .await
                .map_err(|error| map_timeline("Sending a typing notice", &room_id, &error))
        })
    }

    fn poll_typing(&self) -> Option<TypingUpdate> {
        let mut live = self.inner.live();
        let open = live.as_mut()?.timeline.as_mut()?;
        let names = open.typing.try_latest()?;
        let room_id = open.room_id.clone();
        drop(live);
        Some(TypingUpdate { room_id, names })
    }

    fn toggle_reaction(
        &self,
        room_id: String,
        event_id: String,
        key: String,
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
                .toggle_reaction(&event_id, &key)
                .await
                .map_err(|error| map_timeline("Reacting to a message", &room_id, &error))
        })
    }

    fn edit_message(
        &self,
        room_id: String,
        event_id: String,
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
                .edit(&event_id, &body)
                .await
                .map_err(|error| map_timeline("Editing a message", &room_id, &error))
        })
    }

    fn mark_read(&self, room_id: String) -> BoxFuture<'static, Result<(), ClientPortError>> {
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
                .mark_read()
                .await
                .map(drop)
                .map_err(|error| map_timeline("Marking a room read", &room_id, &error))
        })
    }

    fn send_file(
        &self,
        room_id: String,
        filename: String,
        bytes: Vec<u8>,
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
                .send_file(&filename, bytes)
                .await
                .map_err(|error| map_timeline("Sending a file", &room_id, &error))
        })
    }

    fn delete_message(
        &self,
        room_id: String,
        event_id: String,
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
                .redact(&event_id)
                .await
                .map_err(|error| map_timeline("Deleting a message", &room_id, &error))
        })
    }

    fn fetch_media(
        &self,
        media: Media,
        size: MediaSize,
    ) -> BoxFuture<'static, Result<Vec<u8>, ClientPortError>> {
        let inner = Arc::clone(&self.inner);
        Box::pin(async move {
            let signed_in = inner.signed_in()?;
            fetch_media(&signed_in, &media, size)
                .await
                .map_err(|error| ClientPortError::Failed {
                    operation: "Fetching media",
                    source: cause(&error),
                })
        })
    }

    fn paginate_back(&self, room_id: String) -> BoxFuture<'static, Result<bool, ClientPortError>> {
        let inner = Arc::clone(&self.inner);
        Box::pin(async move {
            let pager = inner
                .live()
                .as_ref()
                .ok_or(ClientPortError::NotSignedIn)?
                .timeline
                .as_ref()
                .filter(|open| open.room_id == room_id)
                .map(|open| open.handle.pager());
            let pager = pager.ok_or_else(|| ClientPortError::UnknownRoom {
                room_id: room_id.clone(),
            })?;
            pager
                .paginate_back(HISTORY_PAGE)
                .await
                .map_err(|error| map_timeline("Loading older messages", &room_id, &error))
        })
    }

    fn event_permalink(
        &self,
        room_id: String,
        event_id: String,
    ) -> BoxFuture<'static, Result<String, ClientPortError>> {
        let inner = Arc::clone(&self.inner);
        Box::pin(async move {
            let signed_in = inner.signed_in()?;
            event_permalink(&signed_in, &room_id, &event_id)
                .await
                .map_err(|error| match error {
                    PermalinkError::InvalidId { .. } | PermalinkError::UnknownRoom { .. } => {
                        ClientPortError::UnknownRoom { room_id }
                    }
                    PermalinkError::Routing(_) => ClientPortError::Failed {
                        operation: "Copying the message link",
                        source: cause(&error),
                    },
                })
        })
    }

    fn create_room(&self, room: NewRoom) -> BoxFuture<'static, Result<String, ClientPortError>> {
        let inner = Arc::clone(&self.inner);
        Box::pin(async move {
            let signed_in = inner.signed_in()?;
            create_room(&signed_in, &room)
                .await
                .map_err(|error| match error {
                    CreateRoomError::InvalidUserId { user_id, .. } => {
                        ClientPortError::InvalidUserId { user_id }
                    }
                    CreateRoomError::Request { .. } => ClientPortError::Failed {
                        operation: "Creating the room",
                        source: cause(&error),
                    },
                })
        })
    }

    fn start_dm(&self, user_id: String) -> BoxFuture<'static, Result<String, ClientPortError>> {
        let inner = Arc::clone(&self.inner);
        Box::pin(async move {
            let signed_in = inner.signed_in()?;
            start_dm(&signed_in, &user_id)
                .await
                .map_err(|error| match error {
                    StartDmError::InvalidUserId { user_id, .. } => {
                        ClientPortError::InvalidUserId { user_id }
                    }
                    StartDmError::OwnUserId => ClientPortError::OwnUserId,
                    StartDmError::Request { .. } => ClientPortError::Failed {
                        operation: "Starting the direct message",
                        source: cause(&error),
                    },
                })
        })
    }

    fn accept_invite(&self, room_id: String) -> BoxFuture<'static, Result<(), ClientPortError>> {
        let inner = Arc::clone(&self.inner);
        Box::pin(async move {
            let signed_in = inner.signed_in()?;
            accept_invite(&signed_in, &room_id)
                .await
                .map_err(|error| map_invite("Accepting the invite", error))
        })
    }

    fn decline_invite(&self, room_id: String) -> BoxFuture<'static, Result<(), ClientPortError>> {
        let inner = Arc::clone(&self.inner);
        Box::pin(async move {
            let signed_in = inner.signed_in()?;
            decline_invite(&signed_in, &room_id)
                .await
                .map_err(|error| map_invite("Declining the invite", error))
        })
    }

    fn open_thread(
        &self,
        room_id: String,
        root: String,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        let inner = Arc::clone(&self.inner);
        let ticket = inner.thread_opens.begin();
        Box::pin(async move {
            let signed_in = inner.signed_in()?;
            let handle = TimelineHandle::open_thread_by_id(
                &signed_in,
                &room_id,
                &root,
                &signed_in.session_id,
            )
            .await
            .map_err(|error| map_timeline("Opening the thread", &room_id, &error))?;
            let sender = handle.sender();
            if let Some(live) = inner.live().as_mut() {
                // As for a room: a thread opened or closed after this one was asked for wins.
                if !inner.thread_opens.is_latest(ticket) {
                    tracing::debug!(%room_id, %root, "thread opened after it was closed or replaced; dropped");
                    return Err(ClientPortError::Superseded);
                }
                live.thread = Some(OpenThread {
                    room_id,
                    root,
                    handle,
                    sender,
                });
            }
            Ok(())
        })
    }

    fn poll_thread(&self) -> Option<ThreadUpdate> {
        let mut live = self.inner.live();
        let open = live.as_mut()?.thread.as_mut()?;
        let diffs = open.handle.updates.try_next()?;
        let (room_id, root) = (open.room_id.clone(), open.root.clone());
        drop(live);
        Some(ThreadUpdate {
            room_id,
            root,
            diffs,
        })
    }

    fn close_thread(&self) {
        self.inner.thread_opens.cancel();
        if let Some(live) = self.inner.live().as_mut() {
            live.thread = None;
        }
    }

    fn send_thread_text(
        &self,
        room_id: String,
        root: String,
        body: String,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        let inner = Arc::clone(&self.inner);
        Box::pin(async move {
            let sender = inner
                .live()
                .as_ref()
                .ok_or(ClientPortError::NotSignedIn)?
                .thread
                .as_ref()
                .filter(|open| open.room_id == room_id && open.root == root)
                .map(|open| open.sender.clone());
            // A thread timeline's sender is what puts the reply in the thread.
            let sender = sender.ok_or(ClientPortError::Failed {
                operation: "Replying in the thread",
                source: Box::new(super::Cause("that thread is not open".to_owned())),
            })?;
            sender
                .send_text(&body)
                .await
                .map_err(|error| map_timeline("Replying in the thread", &room_id, &error))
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
            inner.track_verification(handle, String::new(), true);
            Ok(())
        })
    }

    fn start_user_verification(
        &self,
        room_id: String,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        let inner = Arc::clone(&self.inner);
        Box::pin(async move {
            let signed_in = inner.signed_in()?;
            let target = verification::direct_target(&signed_in.client, &room_id)
                .map_err(|_| ClientPortError::NotDirect { room_id })?;
            let handle = VerificationHandle::request_user(
                &signed_in.client,
                &signed_in.session_id,
                target.as_str(),
            )
            .await
            .map_err(|error| ClientPortError::Failed {
                operation: "Starting verification",
                source: cause(&error),
            })?;
            let other = handle.other_user_id();
            inner.track_verification(handle, other, false);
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
        // Polled with the UI's waker, so a request or state change that arrives later wakes the
        // UI instead of waiting for it to poll.
        if let Some(Some(handle)) = ui_wake::poll_once(|cx| live.incoming.poll_recv(cx)) {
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
        match ui_wake::poll_once(|cx| active.states.poll_next_unpin(cx)) {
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

fn map_invite(operation: &'static str, error: InviteError) -> ClientPortError {
    match error {
        InviteError::InvalidRoomId { room_id, .. } | InviteError::UnknownRoom { room_id } => {
            ClientPortError::UnknownRoom { room_id }
        }
        InviteError::Request { .. } => ClientPortError::Failed {
            operation,
            source: cause(&error),
        },
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use elementium_client::AuthKind;

    fn meta() -> SessionMeta {
        SessionMeta {
            user_id: "@a:example.org".to_owned(),
            device_id: "D".to_owned(),
            homeserver: "https://example.org".to_owned(),
            auth_kind: AuthKind::Password,
            oauth_client_id: None,
        }
    }

    /// Hands work to a blocking thread when dropped, as the store's connection pool does.
    struct HandsOffOnDrop;

    impl Drop for HandsOffOnDrop {
        fn drop(&mut self) {
            drop(tokio::task::spawn_blocking(|| {}));
        }
    }

    #[test]
    fn a_session_dropped_after_its_runtime_stopped_does_not_panic() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .build()
            .expect("runtime");
        let handle = runtime.handle().clone();
        runtime.shutdown_background();

        drop_in_runtime(HandsOffOnDrop, Some(&handle));
    }

    #[test]
    fn no_file_or_an_empty_file_means_no_saved_session() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = SessionMetaFile::new(dir.path().join("session.json"));
        assert!(matches!(
            saved_meta(None),
            Err(ClientPortError::NoSavedSession)
        ));
        assert!(matches!(
            saved_meta(Some(&file)),
            Err(ClientPortError::NoSavedSession)
        ));
    }

    #[test]
    fn a_saved_session_is_the_one_restored() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = SessionMetaFile::new(dir.path().join("session.json"));
        file.save(&meta()).expect("save");
        assert_eq!(saved_meta(Some(&file)).expect("saved"), meta());
    }

    #[test]
    fn a_damaged_file_is_reported_not_treated_as_signed_out() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = SessionMetaFile::new(dir.path().join("session.json"));
        std::fs::write(file.path(), "garbage").expect("write");
        assert!(matches!(
            saved_meta(Some(&file)),
            Err(ClientPortError::Failed { .. })
        ));
    }

    #[test]
    fn single_sign_on_in_the_browser_build_is_a_typed_not_available() {
        assert!(matches!(
            map_sso(&OAuthSignInError::Unsupported),
            ClientPortError::SsoUnavailable
        ));
        assert!(
            ClientPortError::SsoUnavailable
                .to_string()
                .contains("not available in this build")
        );
    }
}
