//! Self and user verification, by emoji (SAS) or QR code.
//!
//! A [`VerificationHandle`] is one flow. [`VerificationHandle::states`] is what the UI shows;
//! the methods are what the user can do about it.

use std::pin::Pin;

use futures_util::{Stream, StreamExt, stream};
use matrix_sdk::Client;
use matrix_sdk::encryption::verification::{
    QrVerificationData, Verification, VerificationRequest, VerificationRequestState,
};
use matrix_sdk::ruma::events::key::verification::request::ToDeviceKeyVerificationRequestEvent;
use matrix_sdk::ruma::events::room::message::{MessageType, OriginalSyncRoomMessageEvent};
use matrix_sdk::ruma::{OwnedDeviceId, OwnedUserId, RoomId};
use tokio::sync::mpsc;

/// Requests the other side starts, as they arrive.
pub type IncomingRequests = mpsc::UnboundedReceiver<VerificationHandle>;

use crate::{CorrelationId, VerificationError};

/// Where a verification is, as the UI should show it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerificationState {
    /// Waiting for the other side to accept, or for us to accept theirs.
    Requested,
    /// Both sides agreed to verify; pick a method.
    Ready {
        /// Compare emoji.
        sas: bool,
        /// We can show a QR code for them to scan.
        qr_show: bool,
        /// We can scan a QR code they show.
        qr_scan: bool,
    },
    /// A method was chosen and is exchanging messages; nothing to show yet.
    Waiting,
    /// Compare these seven (symbol, description) pairs with the other device.
    ShowingEmoji(Vec<(String, String)>),
    /// Compare these numbers when the device cannot show emoji.
    ShowingDecimals([u16; 3]),
    /// Show this QR code (its bytes) for the other device to scan.
    ShowingQr(Vec<u8>),
    /// The other device scanned our code, or we scanned theirs; confirm to finish.
    QrScanned,
    /// We confirmed; waiting for the other side.
    Confirmed,
    Done,
    Cancelled {
        reason: String,
        by_us: bool,
    },
}

impl VerificationState {
    /// No further state follows this one.
    #[must_use]
    pub const fn is_terminal(&self) -> bool {
        matches!(self, Self::Done | Self::Cancelled { .. })
    }
}

/// Pure mappings from the SDK's states to ours. Public for the tests only.
#[doc(hidden)]
pub mod mapping {
    use matrix_sdk::encryption::verification::{
        CancelInfo, Emoji, QrVerificationState, SasState, VerificationRequestState,
    };
    use matrix_sdk::ruma::events::key::verification::VerificationMethod;

    use super::VerificationState;

    #[must_use]
    pub fn cancelled(info: &CancelInfo) -> VerificationState {
        VerificationState::Cancelled {
            reason: info.reason().to_owned(),
            by_us: info.cancelled_by_us(),
        }
    }

    #[must_use]
    pub fn emoji_pairs(emojis: &[Emoji; 7]) -> Vec<(String, String)> {
        emojis
            .iter()
            .map(|e| (e.symbol.to_owned(), e.description.to_owned()))
            .collect()
    }

    /// What we can do once both sides agreed: a method works only if one side shows what the
    /// other scans.
    #[must_use]
    pub fn ready(their: &[VerificationMethod], our: &[VerificationMethod]) -> VerificationState {
        let has = |list: &[VerificationMethod], m: &VerificationMethod| list.contains(m);
        VerificationState::Ready {
            sas: has(their, &VerificationMethod::SasV1) && has(our, &VerificationMethod::SasV1),
            qr_scan: has(their, &VerificationMethod::QrCodeShowV1)
                && has(our, &VerificationMethod::QrCodeScanV1),
            qr_show: has(their, &VerificationMethod::QrCodeScanV1)
                && has(our, &VerificationMethod::QrCodeShowV1),
        }
    }

    /// `None` for `Transitioned`: the caller follows the inner flow instead.
    #[must_use]
    pub fn request_state(state: &VerificationRequestState) -> Option<VerificationState> {
        match state {
            VerificationRequestState::Created { .. }
            | VerificationRequestState::Requested { .. } => Some(VerificationState::Requested),
            VerificationRequestState::Ready {
                their_methods,
                our_methods,
                ..
            } => Some(ready(their_methods, our_methods)),
            VerificationRequestState::Transitioned { .. } => None,
            VerificationRequestState::Done => Some(VerificationState::Done),
            VerificationRequestState::Cancelled(info) => Some(cancelled(info)),
        }
    }

    /// `emoji` is the flow's emoji, which the SDK keeps on the verification, not in the state.
    #[must_use]
    pub fn sas_state(state: &SasState, emoji: Option<&[Emoji; 7]>) -> VerificationState {
        match state {
            SasState::Created { .. } | SasState::Started { .. } | SasState::Accepted { .. } => {
                VerificationState::Waiting
            }
            SasState::KeysExchanged { decimals, .. } => emoji.map_or(
                VerificationState::ShowingDecimals([decimals.0, decimals.1, decimals.2]),
                |e| VerificationState::ShowingEmoji(emoji_pairs(e)),
            ),
            SasState::Confirmed => VerificationState::Confirmed,
            SasState::Done { .. } => VerificationState::Done,
            SasState::Cancelled(info) => cancelled(info),
        }
    }

    /// `qr_bytes` is the code to display, which the SDK builds on demand.
    #[must_use]
    pub fn qr_state(state: &QrVerificationState, qr_bytes: Option<Vec<u8>>) -> VerificationState {
        match state {
            QrVerificationState::Started => {
                qr_bytes.map_or(VerificationState::Waiting, VerificationState::ShowingQr)
            }
            QrVerificationState::Scanned | QrVerificationState::Reciprocated => {
                VerificationState::QrScanned
            }
            QrVerificationState::Confirmed => VerificationState::Confirmed,
            QrVerificationState::Done { .. } => VerificationState::Done,
            QrVerificationState::Cancelled(info) => cancelled(info),
        }
    }
}

/// The states of one verification.
#[cfg(not(target_arch = "wasm32"))]
pub type StateStream = Pin<Box<dyn Stream<Item = VerificationState> + Send>>;

/// The states of one verification.
#[cfg(target_arch = "wasm32")]
pub type StateStream = Pin<Box<dyn Stream<Item = VerificationState>>>;

#[cfg(not(target_arch = "wasm32"))]
type Boxed<T> = Pin<Box<dyn Stream<Item = T> + Send>>;
#[cfg(target_arch = "wasm32")]
type Boxed<T> = Pin<Box<dyn Stream<Item = T>>>;

#[cfg(not(target_arch = "wasm32"))]
fn boxed<T>(s: impl Stream<Item = T> + Send + 'static) -> Boxed<T> {
    Box::pin(s)
}
#[cfg(target_arch = "wasm32")]
fn boxed<T>(s: impl Stream<Item = T> + 'static) -> Boxed<T> {
    Box::pin(s)
}

/// A verification in progress. Cheap to clone; every clone drives the same flow.
#[derive(Debug, Clone)]
pub struct VerificationHandle {
    request: VerificationRequest,
    session_id: CorrelationId,
}

/// The one other person in the direct message `room_id`, the one to verify from it.
///
/// # Errors
/// [`VerificationError::NotDirect`] unless the room is known and is a direct message with
/// exactly one other user.
pub fn direct_target(client: &Client, room_id: &str) -> Result<OwnedUserId, VerificationError> {
    let not_direct = || VerificationError::NotDirect {
        room_id: room_id.to_owned(),
    };
    let id = RoomId::parse(room_id).map_err(|_| not_direct())?;
    let room = client.get_room(&id).ok_or_else(not_direct)?;
    let mut targets = room
        .direct_targets()
        .into_iter()
        .filter_map(|target| target.as_user_id().map(ToOwned::to_owned));
    match (targets.next(), targets.next()) {
        (Some(user), None) => Ok(user),
        _ => Err(not_direct()),
    }
}

impl VerificationHandle {
    /// Ask one device of `user_id` to verify.
    ///
    /// # Errors
    /// [`VerificationError::UnknownTarget`] when the device's keys are not known.
    #[tracing::instrument(name = "verification.request_device", skip(client, session_id), fields(session_id = %session_id))]
    pub async fn request_device(
        client: &Client,
        session_id: &CorrelationId,
        user_id: &str,
        device_id: &str,
    ) -> Result<Self, VerificationError> {
        let target = format!("{user_id}/{device_id}");
        let Ok(user) = OwnedUserId::try_from(user_id) else {
            return Err(VerificationError::UnknownTarget { target });
        };
        let device = OwnedDeviceId::from(device_id);
        let found = client
            .encryption()
            .get_device(&user, &device)
            .await
            .map_err(|e| VerificationError::Request {
                target: target.clone(),
                source: e.into(),
            })?;
        let Some(found) = found else {
            return Err(VerificationError::UnknownTarget { target });
        };
        let request = found
            .request_verification()
            .await
            .map_err(|source| VerificationError::Request { target, source })?;
        Ok(Self {
            request,
            session_id: session_id.clone(),
        })
    }

    /// Ask `user_id` to verify. For our own user id this is self-verification: every other
    /// session of ours is asked.
    ///
    /// A user whose keys are not in the store yet is looked up on the homeserver.
    ///
    /// # Errors
    /// [`VerificationError::UnknownTarget`] when the user has no cross-signing keys.
    #[tracing::instrument(name = "verification.request_user", skip(client, session_id), fields(session_id = %session_id))]
    pub async fn request_user(
        client: &Client,
        session_id: &CorrelationId,
        user_id: &str,
    ) -> Result<Self, VerificationError> {
        let target = user_id.to_owned();
        let Ok(user) = OwnedUserId::try_from(user_id) else {
            return Err(VerificationError::UnknownTarget { target });
        };
        let identity = client
            .encryption()
            .get_user_identity(&user)
            .await
            .map_err(|e| VerificationError::Request {
                target: target.clone(),
                source: e.into(),
            })?;
        // Someone in a new direct message may not be in the store yet.
        let identity = match identity {
            Some(identity) => Some(identity),
            None => client
                .encryption()
                .request_user_identity(&user)
                .await
                .map_err(|e| VerificationError::Request {
                    target: target.clone(),
                    source: e,
                })?,
        };
        let Some(identity) = identity else {
            return Err(VerificationError::UnknownTarget { target });
        };
        let request = identity
            .request_verification()
            .await
            .map_err(|source| VerificationError::RequestUser { target, source })?;
        Ok(Self {
            request,
            session_id: session_id.clone(),
        })
    }

    /// Pick up a request the other side started.
    ///
    /// # Errors
    /// [`VerificationError::UnknownRequest`] when no such request is known.
    #[tracing::instrument(name = "verification.lookup", skip(client, session_id), fields(session_id = %session_id))]
    pub async fn incoming(
        client: &Client,
        session_id: &CorrelationId,
        user_id: &str,
        flow_id: &str,
    ) -> Result<Self, VerificationError> {
        let unknown = || VerificationError::UnknownRequest {
            user_id: user_id.to_owned(),
            flow_id: flow_id.to_owned(),
        };
        let user = OwnedUserId::try_from(user_id).map_err(|_| unknown())?;
        client
            .encryption()
            .get_verification_request(&user, flow_id)
            .await
            .map(|request| Self {
                request,
                session_id: session_id.clone(),
            })
            .ok_or_else(unknown)
    }

    /// Whether we started this flow.
    #[must_use]
    pub fn we_started(&self) -> bool {
        self.request.we_started()
    }

    /// The other user, for display.
    #[must_use]
    pub fn other_user_id(&self) -> String {
        self.request.other_user_id().to_string()
    }

    /// Whether this verifies one of our own sessions.
    #[must_use]
    pub fn is_self_verification(&self) -> bool {
        self.request.is_self_verification()
    }

    /// The flow's states, starting with the current one, ending after a terminal state.
    /// Consecutive repeats are dropped.
    #[must_use]
    pub fn states(&self) -> StateStream {
        let request = self.request.clone();
        let driver = Driver {
            changes: boxed(request.changes()),
            first: Some(request.state()),
            inner: None,
            last: None,
            done: false,
        };
        Box::pin(stream::unfold(driver, Driver::step))
    }

    /// Accept a request or SAS the other side started.
    ///
    /// # Errors
    /// See [`VerificationError`].
    #[tracing::instrument(name = "verification.accept", skip(self), fields(session_id = %self.session_id))]
    pub async fn accept(&self) -> Result<(), VerificationError> {
        match self.request.state() {
            VerificationRequestState::Requested { .. } => self
                .request
                .accept()
                .await
                .map_err(|source| action("accept", source)),
            VerificationRequestState::Transitioned {
                verification: Verification::SasV1(sas),
            } => sas
                .accept()
                .await
                .map_err(|source| action("accept", source)),
            other => Err(wrong_state("accept", &other)),
        }
    }

    /// Compare emoji.
    ///
    /// # Errors
    /// [`VerificationError::Unsupported`] when the other side cannot do emoji.
    #[tracing::instrument(name = "verification.start_sas", skip(self), fields(session_id = %self.session_id))]
    pub async fn start_sas(&self) -> Result<(), VerificationError> {
        match self
            .request
            .start_sas()
            .await
            .map_err(|source| action("start_sas", source))?
        {
            Some(_) => Ok(()),
            None => Err(VerificationError::Unsupported { method: "emoji" }),
        }
    }

    /// Show a QR code; the state stream then carries its bytes.
    ///
    /// # Errors
    /// [`VerificationError::Unsupported`] when the other side cannot scan.
    #[tracing::instrument(name = "verification.show_qr", skip(self), fields(session_id = %self.session_id))]
    pub async fn show_qr(&self) -> Result<(), VerificationError> {
        match self
            .request
            .generate_qr_code()
            .await
            .map_err(|source| action("show_qr", source))?
        {
            Some(_) => Ok(()),
            None => Err(VerificationError::Unsupported {
                method: "showing a QR code",
            }),
        }
    }

    /// Hand over the bytes of a QR code scanned from the other device.
    ///
    /// # Errors
    /// [`VerificationError::InvalidQr`] when the bytes are not a verification code.
    #[tracing::instrument(name = "verification.scan_qr", skip_all, fields(session_id = %self.session_id))]
    pub async fn scan_qr(&self, bytes: &[u8]) -> Result<(), VerificationError> {
        let data = QrVerificationData::from_bytes(bytes)
            .map_err(|source| VerificationError::InvalidQr { source })?;
        match self
            .request
            .scan_qr_code(data)
            .await
            .map_err(|source| action("scan_qr", source))?
        {
            Some(_) => Ok(()),
            None => Err(VerificationError::Unsupported {
                method: "scanning a QR code",
            }),
        }
    }

    /// The emoji or the scan matched.
    ///
    /// # Errors
    /// See [`VerificationError`].
    #[tracing::instrument(name = "verification.confirm", skip(self), fields(session_id = %self.session_id))]
    pub async fn confirm(&self) -> Result<(), VerificationError> {
        match self.request.state() {
            VerificationRequestState::Transitioned {
                verification: Verification::SasV1(sas),
            } => sas
                .confirm()
                .await
                .map_err(|source| action("confirm", source)),
            VerificationRequestState::Transitioned {
                verification: Verification::QrV1(qr),
            } => qr
                .confirm()
                .await
                .map_err(|source| action("confirm", source)),
            other => Err(wrong_state("confirm", &other)),
        }
    }

    /// The emoji did not match: cancels the flow as a mismatch.
    ///
    /// # Errors
    /// See [`VerificationError`].
    #[tracing::instrument(name = "verification.mismatch", skip(self), fields(session_id = %self.session_id))]
    pub async fn mismatch(&self) -> Result<(), VerificationError> {
        match self.request.state() {
            VerificationRequestState::Transitioned {
                verification: Verification::SasV1(sas),
            } => sas
                .mismatch()
                .await
                .map_err(|source| action("mismatch", source)),
            VerificationRequestState::Transitioned {
                verification: Verification::QrV1(qr),
            } => qr
                .cancel()
                .await
                .map_err(|source| action("mismatch", source)),
            other => Err(wrong_state("mismatch", &other)),
        }
    }

    /// Cancel the flow, whatever its state.
    ///
    /// # Errors
    /// See [`VerificationError`].
    #[tracing::instrument(name = "verification.cancel", skip(self), fields(session_id = %self.session_id))]
    pub async fn cancel(&self) -> Result<(), VerificationError> {
        self.request
            .cancel()
            .await
            .map_err(|source| action("cancel", source))
    }
}

const fn action(name: &'static str, source: matrix_sdk::Error) -> VerificationError {
    VerificationError::Action {
        action: name,
        source,
    }
}

const fn wrong_state(action: &'static str, state: &VerificationRequestState) -> VerificationError {
    let state = match state {
        VerificationRequestState::Created { .. } => "created",
        VerificationRequestState::Requested { .. } => "requested",
        VerificationRequestState::Ready { .. } => "ready",
        VerificationRequestState::Transitioned { .. } => "in progress",
        VerificationRequestState::Done => "done",
        VerificationRequestState::Cancelled(_) => "cancelled",
    };
    VerificationError::WrongState { action, state }
}

/// Follows the request, then the SAS or QR flow it turns into.
struct Driver {
    changes: Boxed<VerificationRequestState>,
    first: Option<VerificationRequestState>,
    inner: Option<Boxed<VerificationState>>,
    last: Option<VerificationState>,
    done: bool,
}

impl Driver {
    async fn step(mut self) -> Option<(VerificationState, Self)> {
        loop {
            if self.done {
                return None;
            }
            let next = if let Some(inner) = self.inner.as_mut() {
                let state = inner.next().await;
                if state.is_none() {
                    self.inner = None;
                    continue;
                }
                state
            } else {
                let request_state = match self.first.take() {
                    Some(state) => state,
                    None => self.changes.next().await?,
                };
                if let VerificationRequestState::Transitioned { verification } = &request_state {
                    self.inner = inner_states(verification);
                    continue;
                }
                mapping::request_state(&request_state)
            };
            let Some(state) = next else { continue };
            if self.last.as_ref() == Some(&state) {
                continue;
            }
            self.done = state.is_terminal();
            self.last = Some(state.clone());
            return Some((state, self));
        }
    }
}

fn inner_states(verification: &Verification) -> Option<Boxed<VerificationState>> {
    match verification {
        Verification::SasV1(sas) => {
            let current = stream::once(std::future::ready(sas.state()));
            let changes = sas.changes();
            let sas = sas.clone();
            Some(boxed(current.chain(changes).map(move |state| {
                mapping::sas_state(&state, sas.emoji().as_ref())
            })))
        }
        Verification::QrV1(qr) => {
            let current = stream::once(std::future::ready(qr.state()));
            let changes = qr.changes();
            let qr = qr.clone();
            Some(boxed(current.chain(changes).map(move |state| {
                mapping::qr_state(&state, qr.to_bytes().ok())
            })))
        }
        _ => None,
    }
}

/// Requests the other side starts, as they arrive. Keep the receiver to keep listening.
#[must_use]
pub fn incoming_requests(client: &Client, session_id: &CorrelationId) -> IncomingRequests {
    let (tx, rx) = mpsc::unbounded_channel();
    let to_device_tx = tx.clone();
    let to_device_session = session_id.clone();
    let session_id = session_id.clone();
    client.add_event_handler(
        move |event: ToDeviceKeyVerificationRequestEvent, client: Client| {
            let tx = to_device_tx.clone();
            let session_id = to_device_session.clone();
            async move {
                forward(
                    &client,
                    &session_id,
                    &tx,
                    event.sender.as_str(),
                    event.content.transaction_id.as_str(),
                )
                .await;
            }
        },
    );
    client.add_event_handler(move |event: OriginalSyncRoomMessageEvent, client: Client| {
        let tx = tx.clone();
        let session_id = session_id.clone();
        async move {
            if matches!(event.content.msgtype, MessageType::VerificationRequest(_)) {
                forward(
                    &client,
                    &session_id,
                    &tx,
                    event.sender.as_str(),
                    event.event_id.as_str(),
                )
                .await;
            }
        }
    });
    rx
}

async fn forward(
    client: &Client,
    session_id: &CorrelationId,
    tx: &mpsc::UnboundedSender<VerificationHandle>,
    user_id: &str,
    flow_id: &str,
) {
    match VerificationHandle::incoming(client, session_id, user_id, flow_id).await {
        Ok(handle) => {
            // The receiver is gone when nobody listens any more; that is not an error.
            let _ = tx.send(handle);
        }
        Err(error) => tracing::warn!(%error, "verification request seen but not found"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn done_and_cancelled_are_terminal_but_requested_is_not() {
        assert!(VerificationState::Done.is_terminal());
        assert!(
            VerificationState::Cancelled {
                reason: String::new(),
                by_us: false,
            }
            .is_terminal()
        );
        assert!(!VerificationState::Requested.is_terminal());
    }

    #[test]
    fn done_request_maps_to_done() {
        assert_eq!(
            mapping::request_state(&VerificationRequestState::Done),
            Some(VerificationState::Done)
        );
    }

    #[test]
    fn created_request_maps_to_requested() {
        let state = VerificationRequestState::Created {
            our_methods: Vec::new(),
        };
        assert_eq!(
            mapping::request_state(&state),
            Some(VerificationState::Requested)
        );
    }
}
