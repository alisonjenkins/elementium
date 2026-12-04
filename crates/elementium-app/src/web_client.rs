//! The real client for the browser build, behind a `Send + Sync` handle.
//!
//! The SDK's client is not `Send` on `wasm32`, but Bevy resources must be. [`WebClientPort`]
//! keeps the [`RealPort`] on the page's thread inside a
//! [`LocalActor`] and implements [`ClientPort`] by posting each call to it. Only requests,
//! results and plain-data updates cross; the client never does.
//!
//! The non-blocking `poll_*` methods cannot wait for the actor. They read what earlier
//! pumps left in the inbox and, when it is empty, ask the actor for one more pump. An update
//! therefore shows up a frame after it arrives, which a UI that polls every frame does not
//! notice.

use std::collections::VecDeque;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use elementium_client::{EncryptionStatus, ListDiff, Media, MediaSize, RecoveryKey, RoomSummary};
use elementium_platform::BoxFuture;
use elementium_platform::local_actor::{LocalActor, LocalFuture};

use crate::client_port::{
    AccountInfo, ClientPort, ClientPortError, OpenedRoom, PasswordSignIn, RealPort, SsoSignIn,
    ThreadUpdate, TimelineUpdate, TypingUpdate, VerificationCommand, VerificationUpdate,
};

/// Updates the actor has pulled out of the client and the UI has not read yet.
#[derive(Default)]
struct Inbox {
    rooms: Mutex<VecDeque<Vec<ListDiff<RoomSummary>>>>,
    timeline: Mutex<VecDeque<TimelineUpdate>>,
    thread: Mutex<VecDeque<ThreadUpdate>>,
    typing: Mutex<VecDeque<TypingUpdate>>,
    verification: Mutex<VecDeque<VerificationUpdate>>,
    /// A pump is queued or running, so asking for another would only pile jobs up.
    pumping: AtomicBool,
}

fn locked<T>(queue: &Mutex<VecDeque<T>>) -> std::sync::MutexGuard<'_, VecDeque<T>> {
    // A poisoned lock only means a holder panicked; the queue is still a queue.
    queue.lock().unwrap_or_else(PoisonError::into_inner)
}

/// [`ClientPort`] over a [`RealPort`] that lives on the page's thread.
pub struct WebClientPort {
    actor: LocalActor<RealPort>,
    inbox: Arc<Inbox>,
}

impl WebClientPort {
    /// Move `port` onto the page's event loop. Call it on the page's thread.
    #[must_use]
    pub fn start(port: RealPort) -> Self {
        Self {
            actor: LocalActor::start(port, |future: LocalFuture| {
                wasm_bindgen_futures::spawn_local(future);
            }),
            inbox: Arc::default(),
        }
    }

    /// A call builder that runs each call on this client's thread.
    #[must_use]
    pub fn call_builder(&self) -> crate::call::web::WebCallBuilder {
        crate::call::web::WebCallBuilder::new(self.actor.clone())
    }

    /// Run `job` on the client's thread and give its result back as the port's own future.
    fn forward<R, F, Fut>(
        &self,
        operation: &'static str,
        job: F,
    ) -> BoxFuture<'static, Result<R, ClientPortError>>
    where
        R: Send + 'static,
        F: FnOnce(RealPort) -> Fut + Send + 'static,
        Fut: Future<Output = Result<R, ClientPortError>> + 'static,
    {
        let call = self.actor.call(job);
        Box::pin(async move {
            match call.await {
                Ok(result) => result,
                Err(stopped) => Err(ClientPortError::Failed {
                    operation,
                    source: Box::new(stopped),
                }),
            }
        })
    }

    /// The next update in the queue chosen by `queue`; when there is none, ask the actor to
    /// look for more.
    fn next<T>(&self, queue: impl Fn(&Inbox) -> &Mutex<VecDeque<T>>) -> Option<T> {
        let found = locked(queue(&self.inbox)).pop_front();
        if found.is_none() {
            self.pump();
        }
        found
    }

    fn pump(&self) {
        if self.inbox.pumping.swap(true, Ordering::AcqRel) {
            return;
        }
        let inbox = Arc::clone(&self.inbox);
        let posted = self.actor.post(move |port| async move {
            let mut found = false;
            while let Some(batch) = port.poll_room_list() {
                locked(&inbox.rooms).push_back(batch);
                found = true;
            }
            while let Some(update) = port.poll_timeline() {
                locked(&inbox.timeline).push_back(update);
                found = true;
            }
            while let Some(update) = port.poll_thread() {
                locked(&inbox.thread).push_back(update);
                found = true;
            }
            while let Some(update) = port.poll_typing() {
                locked(&inbox.typing).push_back(update);
            }
            while let Some(update) = port.poll_verification() {
                locked(&inbox.verification).push_back(update);
                found = true;
            }
            inbox.pumping.store(false, Ordering::Release);
            if found {
                // The UI drew the frame that asked; it needs another to show these.
                elementium_platform::ui_wake::request();
            }
        });
        if !posted {
            self.inbox.pumping.store(false, Ordering::Release);
        }
    }
}

impl ClientPort for WebClientPort {
    fn sign_in_password(
        &self,
        request: PasswordSignIn,
    ) -> BoxFuture<'static, Result<AccountInfo, ClientPortError>> {
        self.forward("Signing in", move |port| port.sign_in_password(request))
    }

    fn sign_in_sso(
        &self,
        request: SsoSignIn,
    ) -> BoxFuture<'static, Result<AccountInfo, ClientPortError>> {
        self.forward("Signing in with single sign-on", move |port| {
            port.sign_in_sso(request)
        })
    }

    fn restore_session(&self) -> BoxFuture<'static, Result<AccountInfo, ClientPortError>> {
        self.forward("Restoring the session", |port| port.restore_session())
    }

    fn start_room_list(&self) -> BoxFuture<'static, Result<(), ClientPortError>> {
        self.forward("Loading the room list", |port| port.start_room_list())
    }

    fn poll_room_list(&self) -> Option<Vec<ListDiff<RoomSummary>>> {
        self.next(|inbox| &inbox.rooms)
    }

    fn open_room(
        &self,
        room_id: String,
    ) -> BoxFuture<'static, Result<OpenedRoom, ClientPortError>> {
        self.forward("Opening the room", move |port| port.open_room(room_id))
    }

    fn poll_timeline(&self) -> Option<TimelineUpdate> {
        self.next(|inbox| &inbox.timeline)
    }

    fn send_text(
        &self,
        room_id: String,
        body: String,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        self.forward("Sending the message", move |port| {
            port.send_text(room_id, body)
        })
    }

    fn send_reply(
        &self,
        room_id: String,
        in_reply_to: String,
        body: String,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        self.forward("Replying to a message", move |port| {
            port.send_reply(room_id, in_reply_to, body)
        })
    }

    fn set_typing(
        &self,
        room_id: String,
        typing: bool,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        self.forward("Sending a typing notice", move |port| {
            port.set_typing(room_id, typing)
        })
    }

    fn poll_typing(&self) -> Option<TypingUpdate> {
        self.next(|inbox| &inbox.typing)
    }

    fn toggle_reaction(
        &self,
        room_id: String,
        event_id: String,
        key: String,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        self.forward("Reacting to a message", move |port| {
            port.toggle_reaction(room_id, event_id, key)
        })
    }

    fn edit_message(
        &self,
        room_id: String,
        event_id: String,
        body: String,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        self.forward("Editing a message", move |port| {
            port.edit_message(room_id, event_id, body)
        })
    }

    fn mark_read(&self, room_id: String) -> BoxFuture<'static, Result<(), ClientPortError>> {
        self.forward("Marking a room read", move |port| port.mark_read(room_id))
    }

    fn send_file(
        &self,
        room_id: String,
        thread_root: Option<String>,
        filename: String,
        bytes: Vec<u8>,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        self.forward("Sending a file", move |port| {
            port.send_file(room_id, thread_root, filename, bytes)
        })
    }

    fn delete_message(
        &self,
        room_id: String,
        event_id: String,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        self.forward("Deleting a message", move |port| {
            port.delete_message(room_id, event_id)
        })
    }

    fn fetch_media(
        &self,
        media: Media,
        size: MediaSize,
    ) -> BoxFuture<'static, Result<Vec<u8>, ClientPortError>> {
        self.forward("Fetching media", move |port| port.fetch_media(media, size))
    }

    fn paginate_back(&self, room_id: String) -> BoxFuture<'static, Result<bool, ClientPortError>> {
        self.forward("Loading older messages", move |port| {
            port.paginate_back(room_id)
        })
    }

    fn start_dm(&self, user_id: String) -> BoxFuture<'static, Result<String, ClientPortError>> {
        self.forward("Starting the direct message", move |port| {
            port.start_dm(user_id)
        })
    }

    fn event_permalink(
        &self,
        room_id: String,
        event_id: String,
    ) -> BoxFuture<'static, Result<String, ClientPortError>> {
        self.forward("Copying the message link", move |port| {
            port.event_permalink(room_id, event_id)
        })
    }

    fn accept_invite(&self, room_id: String) -> BoxFuture<'static, Result<(), ClientPortError>> {
        self.forward("Accepting the invite", move |port| {
            port.accept_invite(room_id)
        })
    }

    fn decline_invite(&self, room_id: String) -> BoxFuture<'static, Result<(), ClientPortError>> {
        self.forward("Declining the invite", move |port| {
            port.decline_invite(room_id)
        })
    }

    fn open_thread(
        &self,
        room_id: String,
        root: String,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        self.forward("Opening the thread", move |port| {
            port.open_thread(room_id, root)
        })
    }

    fn poll_thread(&self) -> Option<ThreadUpdate> {
        self.next(|inbox| &inbox.thread)
    }

    fn close_thread(&self) {
        locked(&self.inbox.thread).clear();
        let _posted = self.actor.post(|port| async move { port.close_thread() });
    }

    fn send_thread_text(
        &self,
        room_id: String,
        root: String,
        body: String,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        self.forward("Replying in the thread", move |port| {
            port.send_thread_text(room_id, root, body)
        })
    }

    fn encryption_status(&self) -> BoxFuture<'static, Result<EncryptionStatus, ClientPortError>> {
        self.forward("Reading the encryption status", |port| {
            port.encryption_status()
        })
    }

    fn start_verification(&self) -> BoxFuture<'static, Result<(), ClientPortError>> {
        self.forward("Starting verification", |port| port.start_verification())
    }

    fn start_user_verification(
        &self,
        room_id: String,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        self.forward("Starting verification", move |port| {
            port.start_user_verification(room_id)
        })
    }

    fn verification_command(
        &self,
        command: VerificationCommand,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        self.forward("Verifying", move |port| port.verification_command(command))
    }

    fn poll_verification(&self) -> Option<VerificationUpdate> {
        self.next(|inbox| &inbox.verification)
    }

    fn setup_recovery(
        &self,
        passphrase: Option<RecoveryKey>,
    ) -> BoxFuture<'static, Result<RecoveryKey, ClientPortError>> {
        self.forward("Setting up recovery", move |port| {
            port.setup_recovery(passphrase)
        })
    }

    fn restore_recovery(
        &self,
        key: RecoveryKey,
    ) -> BoxFuture<'static, Result<(), ClientPortError>> {
        self.forward("Restoring from the recovery key", move |port| {
            port.restore_recovery(key)
        })
    }
}
