//! Self and user verification, by emoji (SAS) or QR code.

use matrix_sdk::Client;

use crate::VerificationError;

/// Where a verification is, as the UI should show it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerificationState {
    /// Waiting for the other side to accept, or for us to accept theirs.
    Requested,
    /// Both sides agreed to verify; pick a method.
    Ready {
        sas: bool,
        qr_show: bool,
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
        false
    }

    /// Short name for errors and logs.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        "unknown"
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
    pub fn cancelled(_info: &CancelInfo) -> VerificationState {
        VerificationState::Waiting
    }

    #[must_use]
    pub fn emoji_pairs(_emojis: &[Emoji; 7]) -> Vec<(String, String)> {
        Vec::new()
    }

    #[must_use]
    pub fn ready(_their: &[VerificationMethod], _our: &[VerificationMethod]) -> VerificationState {
        VerificationState::Waiting
    }

    /// `None` for `Transitioned`: the caller follows the inner flow instead.
    #[must_use]
    pub fn request_state(_state: &VerificationRequestState) -> Option<VerificationState> {
        Some(VerificationState::Waiting)
    }

    #[must_use]
    pub fn sas_state(_state: &SasState) -> VerificationState {
        VerificationState::Requested
    }

    #[must_use]
    pub fn qr_state(_state: &QrVerificationState, _qr_bytes: Option<Vec<u8>>) -> VerificationState {
        VerificationState::Requested
    }
}

/// A verification in progress. Cheap to clone; every clone drives the same flow.
#[derive(Debug, Clone)]
pub struct VerificationHandle {
    _private: (),
}

impl VerificationHandle {
    /// Ask one device of `user_id` to verify.
    ///
    /// # Errors
    /// See [`VerificationError`].
    pub async fn request_device(
        _client: &Client,
        user_id: &str,
        device_id: &str,
    ) -> Result<Self, VerificationError> {
        Err(VerificationError::UnknownTarget {
            target: format!("{user_id}/{device_id}"),
        })
    }

    /// The flow's states, starting with the current one, ending after a terminal state.
    #[must_use]
    pub fn states(&self) -> StateStream {
        Box::pin(futures_util::stream::empty())
    }

    /// Cancel the flow, whatever its state.
    ///
    /// # Errors
    /// See [`VerificationError`].
    pub async fn cancel(&self) -> Result<(), VerificationError> {
        Err(VerificationError::WrongState {
            action: "cancel",
            state: "unknown",
        })
    }
}

/// The states of one verification.
#[cfg(not(target_arch = "wasm32"))]
pub type StateStream = std::pin::Pin<Box<dyn futures_util::Stream<Item = VerificationState> + Send>>;

/// The states of one verification.
#[cfg(target_arch = "wasm32")]
pub type StateStream = std::pin::Pin<Box<dyn futures_util::Stream<Item = VerificationState>>>;
