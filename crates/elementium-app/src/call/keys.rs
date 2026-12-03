//! The `MatrixRTC` key exchange of one call: our frame key, who gets it, and what to do with the
//! keys that arrive (contract section 4).
//!
//! Keys are secrets held in memory only. This module never logs, formats or stores key bytes: it
//! logs indices and counts, and hands bytes to the media session and nowhere else. A key is sent
//! only through the [`ToDevicePort`], which Olm-encrypts to one user and device from the room's
//! call membership.
//!
//! Decided overnight, review: the exchange is driven from the call task's own loop, not a task of
//! its own. A second task would need a second owner and a way to stop it with the call; the loop
//! already wakes for every event the exchange cares about.

use std::sync::Arc;
use std::time::Duration;

use elementium_matrixrtc::keys::{CallKey, CallKeyRing, KeySource, Recipient};
use elementium_matrixrtc::sfu_grant::SfuGrantProvider;
use elementium_matrixrtc::to_device::{
    ReceivedToDevice, ToDeviceError, ToDeviceMessage, ToDevicePort,
};
use elementium_platform::BoxFuture;
use elementium_platform::call_media::{CallMediaBackend, FrameKey, ParticipantId};
use futures_channel::mpsc::UnboundedReceiver;
use futures_util::future::{Either, select};

use super::session::{CallSession, MembershipPort};

/// Time for the key exchange: a clock to stamp rotations and a way to wait for a switch.
/// Injected so the owner stays free of a runtime and `wasm32` builds still compile.
pub trait KeyClock: elementium_platform::MaybeSend + elementium_platform::MaybeSync {
    /// Milliseconds on a monotonic clock; only differences matter.
    fn now_ms(&self) -> u64;

    /// Resolves after `ms` milliseconds.
    fn sleep(&self, ms: u64) -> BoxFuture<'static, ()>;
}

/// [`KeyClock`] over the tokio runtime the call task runs on.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Clone, Copy)]
pub struct TokioClock {
    start: std::time::Instant,
}

#[cfg(not(target_arch = "wasm32"))]
impl TokioClock {
    #[must_use]
    pub fn new() -> Self {
        Self {
            start: std::time::Instant::now(),
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Default for TokioClock {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl KeyClock for TokioClock {
    fn now_ms(&self) -> u64 {
        u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn sleep(&self, ms: u64) -> BoxFuture<'static, ()> {
        Box::pin(tokio::time::sleep(Duration::from_millis(ms)))
    }
}

/// Everything one call needs to exchange keys.
pub struct KeyExchange<T> {
    /// Sends one Olm-encrypted to-device message.
    pub port: T,
    /// Decrypted `io.element.call.encryption_keys` events addressed to this device.
    pub incoming: UnboundedReceiver<ReceivedToDevice>,
    /// Holds our key, rotation state and what peers sent us.
    pub ring: CallKeyRing<Box<dyn KeySource>>,
    /// This device, whose frame key the media session needs too.
    pub own: ParticipantId,
    pub clock: Arc<dyn KeyClock>,
    /// Keeps the feed's source registered for as long as the call lasts.
    pub hold: Option<elementium_platform::BoxAny>,
}

impl<T> KeyExchange<T> {
    /// Splits off the feed, so the call loop can wait on it while the rest is in use.
    pub fn split(self) -> (UnboundedReceiver<ReceivedToDevice>, KeyState<T>) {
        let Self {
            port,
            incoming,
            ring,
            own,
            clock,
            hold,
        } = self;
        (
            incoming,
            KeyState {
                port,
                ring,
                own,
                clock,
                _hold: hold,
            },
        )
    }
}

/// The exchange without its feed.
pub struct KeyState<T> {
    port: T,
    ring: CallKeyRing<Box<dyn KeySource>>,
    own: ParticipantId,
    clock: Arc<dyn KeyClock>,
    _hold: Option<elementium_platform::BoxAny>,
}

/// Longest one key send may take before it counts as failed. The sends run on the call's own
/// loop, one after another, so a request the homeserver never answers would otherwise stop the
/// call from hearing anything else: no control request, no key, no reconnect.
///
/// Decided overnight, review: 10 s. An encrypted send can need a one-time-key claim first, so
/// it is two requests on a slow homeserver; a send given up here is retried like any other.
const SEND_TIMEOUT_MS: u64 = 10_000;

/// A [`ToDevicePort`] that gives a send up after [`SEND_TIMEOUT_MS`] on the call's clock.
struct Timed<'a, T> {
    port: &'a T,
    clock: &'a dyn KeyClock,
}

impl<T: ToDevicePort> ToDevicePort for Timed<'_, T> {
    async fn send(&self, message: ToDeviceMessage) -> Result<(), ToDeviceError> {
        let attempt = std::pin::pin!(self.port.send(message));
        match select(attempt, self.clock.sleep(SEND_TIMEOUT_MS)).await {
            Either::Left((outcome, _)) => outcome,
            Either::Right(((), _)) => Err(ToDeviceError {
                reason: "the send timed out".to_owned(),
            }),
        }
    }
}

fn recipient(participant: &ParticipantId) -> Recipient {
    Recipient::new(&participant.user_id, &participant.device_id)
}

impl<T: ToDevicePort> KeyState<T> {
    /// Tags the exchange with the call it belongs to, for its spans.
    pub fn tag(&mut self, call_id: elementium_types::CorrelationId) {
        self.ring.set_call_id(call_id);
    }

    /// Hands our current key to `session` before it joins, so the join installs it between
    /// the SFU connect and the first publish.
    pub fn seed_own<M, G, S>(&self, session: &CallSession<M, G, S>)
    where
        M: CallMediaBackend,
        G: SfuGrantProvider,
        S: MembershipPort,
    {
        let index = self.ring.current_index();
        let Some(key) = self.ring.own_key(index) else {
            tracing::warn!(
                index,
                "no own call key at this index; the call starts unkeyed"
            );
            return;
        };
        session.set_initial_frame_key(
            self.own.clone(),
            index,
            FrameKey::new(key.expose_bytes().to_vec()),
        );
    }

    fn install_own_at<M, G, S>(&self, session: &CallSession<M, G, S>, index: u8)
    where
        M: CallMediaBackend,
        G: SfuGrantProvider,
        S: MembershipPort,
    {
        let Some(key) = self.ring.own_key(index) else {
            tracing::warn!(
                index,
                "no own call key at this index; media keeps its old key"
            );
            return;
        };
        install(session, self.own.clone(), index, key);
    }

    /// The call's participants changed from `known` to `now_in_call`. Someone who left means a
    /// new key for everyone who remains; someone who joined gets the key we use now, and the
    /// rotated key too when a switch to it is still pending. A send that fails is kept and tried
    /// again by [`Self::retry_unsent`] for as long as its recipient stays in the call.
    pub async fn participants_changed(
        &mut self,
        known: &[ParticipantId],
        now_in_call: &[ParticipantId],
    ) {
        let left: Vec<&ParticipantId> = known
            .iter()
            .filter(|participant| !now_in_call.contains(participant))
            .collect();
        let joined: Vec<Recipient> = now_in_call
            .iter()
            .filter(|participant| !known.contains(participant))
            .map(recipient)
            .collect();
        for participant in &left {
            self.ring.forget(&recipient(participant));
        }
        let port = Timed {
            port: &self.port,
            clock: &*self.clock,
        };
        let rotated = !left.is_empty();
        if rotated {
            let remaining: Vec<Recipient> = now_in_call.iter().map(recipient).collect();
            let now_ms = self.clock.now_ms();
            // Leavers first: the new key reaches a joiner too, then the joiner gets the current one.
            self.ring.rotate_and_send(&port, &remaining, now_ms).await;
        }
        for joiner in &joined {
            let now_ms = self.clock.now_ms();
            self.ring
                .send_current_to_joiner(&port, joiner, now_ms)
                .await;
            // A joiner inside the switch delay of an earlier leave was not among those the
            // rotated key went to. Without it they lose our media at the switch.
            if !rotated {
                let now_ms = self.clock.now_ms();
                self.ring
                    .send_pending_to_joiner(&port, joiner, now_ms)
                    .await;
            }
        }
    }

    /// Time left until the exchange next has timed work: the switch to a rotated key or the
    /// retry of a key send that failed. `None` with neither scheduled, so an idle call sets no
    /// timer for its keys.
    #[must_use]
    pub fn timer_wait(&self) -> Option<Duration> {
        let at_ms = [self.ring.pending_switch_at_ms(), self.ring.retry_at_ms()]
            .into_iter()
            .flatten()
            .min()?;
        Some(Duration::from_millis(
            at_ms.saturating_sub(self.clock.now_ms()),
        ))
    }

    /// Sends again the keys whose send failed and whose back-off has passed. Without it one
    /// failed send (a device not known yet, a transport error) leaves that peer unable to
    /// decrypt our media for the rest of the call. Does nothing, and sends nothing, when no
    /// retry is due.
    pub async fn retry_unsent(&mut self) {
        let now_ms = self.clock.now_ms();
        if self.ring.retry_at_ms().is_some_and(|at_ms| at_ms <= now_ms) {
            let port = Timed {
                port: &self.port,
                clock: &*self.clock,
            };
            self.ring.retry_unsent(&port, now_ms).await;
        }
    }

    /// The call's monotonic time, for the session's reconnect back-off.
    #[must_use]
    pub fn now(&self) -> Duration {
        Duration::from_millis(self.clock.now_ms())
    }

    /// Waits out `wait`, as measured by the injected clock.
    pub fn wait(&self, wait: Duration) -> BoxFuture<'static, ()> {
        self.clock
            .sleep(u64::try_from(wait.as_millis()).unwrap_or(u64::MAX))
    }

    /// Switches our media to the rotated key if its delay has passed.
    pub fn switch_if_due<M, G, S>(&mut self, session: &CallSession<M, G, S>)
    where
        M: CallMediaBackend,
        G: SfuGrantProvider,
        S: MembershipPort,
    {
        if let Some(index) = self.ring.poll_switch(self.clock.now_ms()) {
            self.install_own_at(session, index);
        }
    }

    /// Takes in a key a peer sent and hands it to the media session.
    pub fn received<M, G, S>(&mut self, session: &CallSession<M, G, S>, event: &ReceivedToDevice)
    where
        M: CallMediaBackend,
        G: SfuGrantProvider,
        S: MembershipPort,
    {
        let sender = Recipient::new(&event.user_id, &event.device_id);
        match self
            .ring
            .receive(&event.event_type, &sender, &event.content)
        {
            Ok(received) => {
                if let Some(key) = self.ring.remote_key(&sender, received.index) {
                    let participant = ParticipantId {
                        user_id: event.user_id.clone(),
                        device_id: event.device_id.clone(),
                    };
                    install(session, participant, received.index, key);
                    tracing::info!(index = received.index, "installed a peer call key");
                }
            }
            // A refused key is dropped. The error names what was wrong, never a key.
            Err(error) => tracing::warn!(%error, "refused a call key event"),
        }
    }
}

fn install<M, G, S>(
    session: &CallSession<M, G, S>,
    participant: ParticipantId,
    index: u8,
    key: &CallKey,
) where
    M: CallMediaBackend,
    G: SfuGrantProvider,
    S: MembershipPort,
{
    let frame_key = FrameKey::new(key.expose_bytes().to_vec());
    if let Err(error) = session.set_frame_key(participant, index, frame_key) {
        tracing::warn!(index, %error, "installing a call key on the media session failed");
    }
}
