//! A test control interface, so an external harness (Node/Playwright) can drive the running
//! app: sign in, open a room, send text and read state (T087).
//!
//! It exists only when the crate's `test-control` feature is compiled in, and even then it is
//! off unless `ELEMENTIUM_TEST_CONTROL_ADDR` names a loopback address and
//! `ELEMENTIUM_TEST_CONTROL_TOKEN` is set. A non-loopback address is refused with a warning and
//! the app runs on without it.
//!
//! The browser build cannot listen. There the page's query string configures it instead:
//! `?test_control_token=<token>` sets `window.__photonTestControl(line)`, which takes one
//! request line and resolves to its reply line; `test_secret_passphrase` unlocks the secret
//! store as [`SECRET_PASSPHRASE_ENV`] does natively. Only a build with the feature reads them.
//!
//! # Protocol
//!
//! TCP (or the page function), one JSON object per line, one reply line per request line. Every request carries the
//! token: `{"token":"...","cmd":"state"}`. Commands:
//!
//! | `cmd`       | other fields                          | replies `ok` with |
//! |-------------|---------------------------------------|-------------------|
//! | `sign_in`   | `homeserver`, `user`, `password`      | `user_id`, once signed in |
//! | `open_room` | `room_id`                             | `room_id`, once the room is open |
//! | `send_text` | `room_id` (the open room), `body`     | nothing more, once the client accepted it |
//! | `state`     | none                                  | a [`StateSnapshot`] |
//! | `setup_recovery` | `passphrase`                    | nothing more, once recovery and key backup are on |
//! | `restore_recovery` | `passphrase`                   | nothing more, once the secrets are restored |
//! | `frames`    | `clear` (bool, default false)         | [`FrameStats`] of the frames since the last clear |
//! | `join`      | `room_id`                             | `room_id`, once the call is connected |
//! | `leave`     | none                                  | nothing more, once the call has ended |
//! | `start_screen_share` | none                           | nothing more, once the share is published (a `test-control` build with synthetic media shares a generated picture and tone; no portal opens) |
//! | `stop_screen_share` | none                            | nothing more, once the share is unpublished |
//! | `media_state` | none                                | a [`MediaSnapshot`]: `joined`, `call`, `room_id`, `microphone`, `camera` and `screen` (`published` or `muted`), `participants` |
//!
//! A reply is `{"ok":true,...}` or `{"ok":false,"error":"<text>"}`. A command that waits
//! (sign in, open, send, join, leave) gives up after [`COMMAND_TIMEOUT`] with an error reply.
//!
//! Commands go through the messages the UI itself writes ([`SignInRequested`],
//! [`OpenRoomRequested`], [`SendMessageRequested`], [`CallJoinRequested`],
//! [`CallControlRequest::Leave`]); there is no second path to the client.
//! The password is validated and wrapped as the sign-in form does and is never logged.

use std::borrow::Cow;
use std::net::{IpAddr, SocketAddr};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use bevy::diagnostic::{DiagnosticsStore, FrameTimeDiagnosticsPlugin};
use bevy::prelude::*;
use elementium_client::{
    BackupStatus, Decryption, ItemBody, ItemContent, OlderHistory, RecoveryKey, RecoveryStatus,
    VerificationState,
};
use futures_channel::oneshot;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use zeroize::Zeroizing;

use crate::call::controls::{CallControlRequest, ControlsStatus};
use crate::call::state::CallState;
use crate::call::{CallJoinRequested, CallStatus};
use crate::client_bridge::{
    AuthState, BridgeSet, OpenRoomRequested, OutgoingState, RecoveryFlow, RestoreRecoveryRequested,
    RoomOpenState, RoomsState, SendMessageRequested, SetupRecoveryRequested, SignInError,
    SignInRequested, TimelineState, VerificationFlow,
};
use crate::client_port::PasswordSignIn;
use crate::platform::LineHandler;
use crate::runtime::AsyncBridge;
use crate::ui::composer::compose;
use crate::ui::focus::UiFocus;
use crate::ui::room_list::RoomSelection;
use crate::ui::sign_in::{FormError, validate};

/// The environment variable holding the address to listen on, such as `127.0.0.1:47123`.
pub const ADDR_ENV: &str = "ELEMENTIUM_TEST_CONTROL_ADDR";
/// The environment variable holding the token every request must carry.
pub const TOKEN_ENV: &str = "ELEMENTIUM_TEST_CONTROL_TOKEN";

/// The environment variable holding the secret store's passphrase.
///
/// Without a passphrase the store stays locked and sign-in cannot save its session, so a
/// harness that signs in must set it. It is meant to be paired with a private
/// `XDG_CONFIG_HOME` and a dead `DBUS_SESSION_BUS_ADDRESS`, so the file, not the user's
/// keyring, holds the session.
pub const SECRET_PASSPHRASE_ENV: &str = "ELEMENTIUM_TEST_SECRET_PASSPHRASE";

/// The page query parameter holding the token, in the browser build.
pub const PAGE_TOKEN_PARAM: &str = "test_control_token";
/// The page query parameter holding the secret store's passphrase, in the browser build.
pub const PAGE_PASSPHRASE_PARAM: &str = "test_secret_passphrase";
/// The `window` function the browser build answers requests through.
pub const PAGE_FUNCTION: &str = "__photonTestControl";

/// The secret-store passphrase from [`SECRET_PASSPHRASE_ENV`] (the page's
/// [`PAGE_PASSPHRASE_PARAM`] in the browser), when set and not empty.
#[must_use]
pub fn secret_passphrase_from_env() -> Option<String> {
    #[cfg(target_arch = "wasm32")]
    {
        elementium_web::page_hook::query_param(PAGE_PASSPHRASE_PARAM)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::env::var(SECRET_PASSPHRASE_ENV)
            .ok()
            .filter(|passphrase| !passphrase.is_empty())
    }
}

/// How long a command that waits for the client may take. Longer than a slow homeserver's
/// login and shorter than a harness's own test timeout.
pub const COMMAND_TIMEOUT: Duration = Duration::from_secs(30);

/// Longest command name echoed back in an error, so a hostile line cannot fill the reply.
const ECHOED_COMMAND_CHARS: usize = 32;

/// Why the control interface could not be set up. It never stops the app.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConfigError {
    #[error("ELEMENTIUM_TEST_CONTROL_ADDR is not a socket address such as 127.0.0.1:47123")]
    BadAddress,
    #[error("{addr} is not a loopback address; the test control listens on loopback only")]
    NotLoopback { addr: SocketAddr },
    #[error("ELEMENTIUM_TEST_CONTROL_TOKEN must be set and not empty to use the test control")]
    MissingToken,
}

/// Where to listen and the token that authorises requests. `Debug` hides the token.
#[derive(Clone, PartialEq, Eq)]
pub struct TestControlConfig {
    /// `None`: answer through the page's [`PAGE_FUNCTION`] instead of a socket.
    addr: Option<SocketAddr>,
    token: String,
}

impl std::fmt::Debug for TestControlConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TestControlConfig")
            .field("addr", &self.addr)
            .field("token", &"<redacted>")
            .finish()
    }
}

impl TestControlConfig {
    /// Check `addr` and `token`.
    ///
    /// # Errors
    /// [`ConfigError`] when the address does not parse, is not loopback, or the token is empty.
    pub fn new(addr: &str, token: String) -> Result<Self, ConfigError> {
        let addr: SocketAddr = addr.trim().parse().map_err(|_| ConfigError::BadAddress)?;
        if !is_loopback(addr.ip()) {
            return Err(ConfigError::NotLoopback { addr });
        }
        if token.is_empty() {
            return Err(ConfigError::MissingToken);
        }
        Ok(Self {
            addr: Some(addr),
            token,
        })
    }

    /// Answer through the page's [`PAGE_FUNCTION`] (the browser build), authorised by `token`.
    ///
    /// # Errors
    /// [`ConfigError::MissingToken`] when the token is empty.
    pub fn page(token: String) -> Result<Self, ConfigError> {
        if token.is_empty() {
            return Err(ConfigError::MissingToken);
        }
        Ok(Self { addr: None, token })
    }

    /// Read the two variables through `get`. `Ok(None)` when no address is set: the interface
    /// is simply off.
    ///
    /// # Errors
    /// [`ConfigError`] when an address is set but unusable.
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Option<Self>, ConfigError> {
        let Some(addr) = get(ADDR_ENV) else {
            return Ok(None);
        };
        Self::new(&addr, get(TOKEN_ENV).unwrap_or_default()).map(Some)
    }

    /// The address to listen on; `None` for the page function.
    #[must_use]
    pub const fn addr(&self) -> Option<SocketAddr> {
        self.addr
    }
}

const fn is_loopback(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback(),
        IpAddr::V6(v6) => v6.is_loopback(),
    }
}

/// A request that failed. Its text is the `error` of the reply.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ControlError {
    #[error("the request is not valid JSON of the expected shape (line {line}, column {column})")]
    Malformed { line: usize, column: usize },
    #[error("the token is missing or wrong")]
    BadToken,
    #[error("unknown command \"{cmd}\"")]
    UnknownCommand { cmd: String },
    #[error("{0}")]
    Form(FormError),
    #[error("the field \"{field}\" is empty")]
    EmptyField { field: &'static str },
    #[error("a sign-in is already in progress")]
    AlreadySigningIn,
    #[error("already signed in")]
    AlreadySignedIn,
    #[error("not signed in")]
    NotSignedIn,
    #[error("room {room_id} is not the open room")]
    RoomNotOpen { room_id: String },
    #[error("a message is already being sent")]
    SendInFlight,
    #[error("sign-in failed: {0}")]
    SignIn(String),
    #[error("opening room {room_id} failed: {reason}")]
    OpenRoom { room_id: String, reason: String },
    #[error("another room was opened before room {room_id} finished opening")]
    Superseded { room_id: String },
    #[error("a call exists (state {state}); leave it before joining another")]
    AlreadyInCall { state: &'static str },
    #[error("not in a call")]
    NotInCall,
    #[error("joining the call in room {room_id} failed: {reason}")]
    JoinFailed { room_id: String, reason: String },
    #[error("a screen share is already live")]
    AlreadySharing,
    #[error("no screen share is live")]
    NotSharing,
    #[error("the screen share did not start: {reason}")]
    ScreenShare { reason: String },
    #[error("recovery is already being set up or restored")]
    RecoveryBusy,
    #[error("recovery failed: {0}")]
    Recovery(String),
    #[error("sending failed: {0}")]
    Send(String),
    #[error("the command {command} did not finish in time")]
    TimedOut { command: &'static str },
    #[error("the app is shutting down")]
    ShuttingDown,
}

impl From<FormError> for ControlError {
    fn from(error: FormError) -> Self {
        Self::Form(error)
    }
}

/// A parsed, authorised request. `Debug` hides the password (it is a [`PasswordSignIn`]).
#[derive(Debug)]
pub enum Command {
    SignIn(PasswordSignIn),
    OpenRoom {
        room_id: String,
    },
    SendText {
        room_id: String,
        body: String,
    },
    State,
    /// Frame-time statistics; `clear` starts a new window after reading.
    Frames {
        clear: bool,
    },
    SetupRecovery {
        passphrase: RecoveryKey,
    },
    RestoreRecovery {
        passphrase: RecoveryKey,
    },
    /// Join the call in a room, waiting until it is connected.
    Join {
        room_id: String,
    },
    /// Leave the current call, waiting until it has ended.
    Leave,
    /// Start a screen share in the current call, waiting until it is published.
    StartScreenShare,
    /// Stop the screen share, waiting until it is unpublished.
    StopScreenShare,
    /// The call and media state.
    MediaState,
}

impl Command {
    const fn name(&self) -> &'static str {
        match self {
            Self::SignIn(_) => "sign_in",
            Self::OpenRoom { .. } => "open_room",
            Self::SendText { .. } => "send_text",
            Self::State => "state",
            Self::Frames { .. } => "frames",
            Self::SetupRecovery { .. } => "setup_recovery",
            Self::RestoreRecovery { .. } => "restore_recovery",
            Self::Join { .. } => "join",
            Self::Leave => "leave",
            Self::StartScreenShare => "start_screen_share",
            Self::StopScreenShare => "stop_screen_share",
            Self::MediaState => "media_state",
        }
    }
}

/// The answer to a request: fields to add to `{"ok":true}`, or why it failed.
pub type Reply = Result<Value, ControlError>;

#[derive(Deserialize)]
struct Head<'a> {
    #[serde(borrow, default)]
    token: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    cmd: Option<Cow<'a, str>>,
}

#[derive(Deserialize)]
struct SignInBody {
    homeserver: String,
    user: String,
    password: String,
}

#[derive(Deserialize)]
struct OpenRoomBody {
    room_id: String,
}

#[derive(Deserialize)]
struct SendTextBody {
    room_id: String,
    body: String,
}

#[derive(Deserialize)]
struct PassphraseBody {
    passphrase: String,
}

#[derive(Deserialize)]
struct FramesBody {
    #[serde(default)]
    clear: bool,
}

fn malformed(error: &serde_json::Error) -> ControlError {
    // The error's own text can quote the input, which may hold the password; keep position only.
    ControlError::Malformed {
        line: error.line(),
        column: error.column(),
    }
}

fn non_empty(field: &'static str, value: &str) -> Result<(), ControlError> {
    if value.trim().is_empty() {
        Err(ControlError::EmptyField { field })
    } else {
        Ok(())
    }
}

/// Parse one request line and check its token against `token`.
///
/// The line is read twice, first for the token and command name, then into that command's
/// fields, so no copy of the password is made along the way beyond the one that is wrapped.
///
/// # Errors
/// [`ControlError`] for a bad token, an unknown command, or fields that are missing or empty.
pub fn parse_request(line: &str, token: &str) -> Result<Command, ControlError> {
    let head: Head<'_> = serde_json::from_str(line).map_err(|e| malformed(&e))?;
    if head.token.as_deref() != Some(token) {
        return Err(ControlError::BadToken);
    }
    match head.cmd.as_deref() {
        Some("sign_in") => {
            let SignInBody {
                homeserver,
                user,
                password,
            } = serde_json::from_str(line).map_err(|e| malformed(&e))?;
            Ok(Command::SignIn(validate(&homeserver, &user, password)?))
        }
        Some("open_room") => {
            let OpenRoomBody { room_id } = serde_json::from_str(line).map_err(|e| malformed(&e))?;
            non_empty("room_id", &room_id)?;
            Ok(Command::OpenRoom { room_id })
        }
        Some("send_text") => {
            let SendTextBody { room_id, body } =
                serde_json::from_str(line).map_err(|e| malformed(&e))?;
            non_empty("room_id", &room_id)?;
            let body = compose(&body).ok_or(ControlError::EmptyField { field: "body" })?;
            Ok(Command::SendText { room_id, body })
        }
        Some("state") => Ok(Command::State),
        Some(name @ ("setup_recovery" | "restore_recovery")) => {
            let PassphraseBody { passphrase } =
                serde_json::from_str(line).map_err(|e| malformed(&e))?;
            non_empty("passphrase", &passphrase)?;
            let passphrase = RecoveryKey::new(passphrase);
            Ok(if name == "setup_recovery" {
                Command::SetupRecovery { passphrase }
            } else {
                Command::RestoreRecovery { passphrase }
            })
        }
        Some("join") => {
            let OpenRoomBody { room_id } = serde_json::from_str(line).map_err(|e| malformed(&e))?;
            non_empty("room_id", &room_id)?;
            Ok(Command::Join { room_id })
        }
        Some("leave") => Ok(Command::Leave),
        Some("start_screen_share") => Ok(Command::StartScreenShare),
        Some("stop_screen_share") => Ok(Command::StopScreenShare),
        Some("media_state") => Ok(Command::MediaState),
        Some("frames") => {
            let FramesBody { clear } = serde_json::from_str(line).map_err(|e| malformed(&e))?;
            Ok(Command::Frames { clear })
        }
        other => Err(ControlError::UnknownCommand {
            cmd: other
                .unwrap_or_default()
                .chars()
                .take(ECHOED_COMMAND_CHARS)
                .collect(),
        }),
    }
}

/// The reply as one line of JSON (without the newline).
#[must_use]
pub fn render(reply: &Reply) -> String {
    let mut object = Map::new();
    match reply {
        Ok(fields) => {
            object.insert("ok".to_owned(), Value::Bool(true));
            if let Value::Object(fields) = fields {
                object.extend(fields.clone());
            }
        }
        Err(error) => {
            object.insert("ok".to_owned(), Value::Bool(false));
            object.insert("error".to_owned(), Value::String(error.to_string()));
        }
    }
    serde_json::to_string(&Value::Object(object))
        .unwrap_or_else(|_| r#"{"ok":false,"error":"the reply could not be written"}"#.to_owned())
}

/// A room in the snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RoomEntry {
    pub id: String,
    pub name: String,
    pub unread: u64,
}

/// A message of the open room's timeline in the snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TimelineEntry {
    /// `None` for a local echo the server has not accepted yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event_id: Option<String>,
    pub sender: String,
    pub body: String,
    /// `plain` (not encrypted), `decrypted` or `utd` (unable to decrypt).
    pub decryption: &'static str,
}

/// Encryption and verification status as short lowercase names; `None` before first read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EncryptionEntry {
    pub recovery: Option<&'static str>,
    pub backup: Option<&'static str>,
    pub older_history: Option<&'static str>,
    pub verification: Option<&'static str>,
}

/// What `state` replies with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StateSnapshot {
    pub signed_in: bool,
    pub user_id: Option<String>,
    /// `signed_out`, `signing_in`, `signed_in` or `signing_out`.
    pub auth: &'static str,
    pub sign_in_error: Option<String>,
    /// The room list: `not_started`, `loading`, `ready` or `error`.
    pub sync: &'static str,
    pub sync_error: Option<String>,
    pub rooms: Vec<RoomEntry>,
    pub open_room: Option<String>,
    /// `idle`, `opening`, `open` or `failed`.
    pub open_state: &'static str,
    pub open_error: Option<String>,
    pub timeline: Vec<TimelineEntry>,
    pub encryption: EncryptionEntry,
    /// The focus stop keys go to, such as `Composer` or `RoomList`.
    pub focus: String,
}

const fn recovery_name(status: RecoveryStatus) -> &'static str {
    match status {
        RecoveryStatus::Unknown => "unknown",
        RecoveryStatus::Disabled => "disabled",
        RecoveryStatus::Incomplete => "incomplete",
        RecoveryStatus::Enabled => "enabled",
    }
}

const fn backup_name(status: &BackupStatus) -> &'static str {
    match status {
        BackupStatus::Disabled => "disabled",
        BackupStatus::Enabled { .. } => "enabled",
        BackupStatus::Restoring { .. } => "restoring",
    }
}

const fn history_name(history: OlderHistory) -> &'static str {
    match history {
        OlderHistory::Unknown => "unknown",
        OlderHistory::Available => "available",
        OlderHistory::NeedsKey => "needs_key",
        OlderHistory::Unavailable => "unavailable",
    }
}

/// The short name of a timeline event's decryption state, as `state` reports it.
#[must_use]
pub const fn decryption_name(decryption: &Decryption) -> &'static str {
    match decryption {
        Decryption::Plain => "plain",
        Decryption::Decrypted { .. } => "decrypted",
        Decryption::UnableToDecrypt { .. } => "utd",
    }
}

const fn verification_name(state: &VerificationState) -> &'static str {
    match state {
        VerificationState::Requested => "requested",
        VerificationState::Ready { .. } => "ready",
        VerificationState::Waiting => "waiting",
        VerificationState::ShowingEmoji(_) => "showing_emoji",
        VerificationState::ShowingDecimals(_) => "showing_decimals",
        VerificationState::ShowingQr(_) => "showing_qr",
        VerificationState::QrScanned => "qr_scanned",
        VerificationState::Confirmed => "confirmed",
        VerificationState::Done => "done",
        VerificationState::Cancelled { .. } => "cancelled",
    }
}

/// Read the app's state resources into a snapshot.
#[must_use]
pub fn snapshot(world: &World) -> StateSnapshot {
    let auth = world.resource::<AuthState>();
    let rooms = world.resource::<RoomsState>();
    let open = world.resource::<RoomOpenState>();
    let timeline = world.resource::<TimelineState>();
    let encryption = world.resource::<RecoveryFlow>();
    let verification = world.resource::<VerificationFlow>();

    let (signed_in, user_id, auth_name) = match auth {
        AuthState::SignedOut => (false, None, "signed_out"),
        AuthState::SigningIn => (false, None, "signing_in"),
        AuthState::SignedIn(info) => (true, Some(info.user_id.clone()), "signed_in"),
        AuthState::SigningOut => (false, None, "signing_out"),
    };
    let sync = if !signed_in {
        "not_started"
    } else if rooms.error.is_some() {
        "error"
    } else if rooms.loaded {
        "ready"
    } else {
        "loading"
    };
    let (open_room, open_state, open_error) = match open {
        RoomOpenState::Idle => (None, "idle", None),
        RoomOpenState::Opening { room_id } => (Some(room_id.clone()), "opening", None),
        RoomOpenState::Open(room) => (Some(room.room_id.clone()), "open", None),
        RoomOpenState::Failed { room_id, error } => {
            (Some(room_id.clone()), "failed", Some(error.to_string()))
        }
        RoomOpenState::Invited { room_id } => (Some(room_id.clone()), "invited", None),
    };
    StateSnapshot {
        signed_in,
        user_id,
        auth: auth_name,
        sign_in_error: world
            .resource::<SignInError>()
            .0
            .as_ref()
            .map(ToString::to_string),
        sync,
        sync_error: rooms.error.as_ref().map(ToString::to_string),
        rooms: rooms
            .rooms
            .iter()
            .map(|room| RoomEntry {
                id: room.room_id.clone(),
                name: room.display_name.clone(),
                unread: room.unread.notifications,
            })
            .collect(),
        open_room,
        open_state,
        open_error,
        timeline: timeline
            .items
            .iter()
            .filter_map(|item| match &item.body {
                ItemBody::Event(event) => Some(TimelineEntry {
                    event_id: match &event.event_ref {
                        elementium_client::EventRef::Remote { event_id } => Some(event_id.clone()),
                        elementium_client::EventRef::LocalEcho { .. } => None,
                    },
                    sender: event.sender.user_id.clone(),
                    decryption: decryption_name(&event.decryption),
                    body: match &event.content {
                        ItemContent::Text { body }
                        | ItemContent::Notice { body }
                        | ItemContent::Emote { body } => body.clone(),
                        ItemContent::Image { body, .. } => format!("[image: {body}]"),
                        ItemContent::File { name, .. } => format!("[file: {name}]"),
                        ItemContent::CallNotice { intent } => format!("[call notice: {intent:?}]"),
                        ItemContent::Member {
                            user_id, change, ..
                        } => {
                            format!("[member: {user_id} {change:?}]")
                        }
                        ItemContent::Room { change } => format!("[room: {change:?}]"),
                        ItemContent::Unsupported { event_type } => {
                            format!("[unsupported: {event_type}]")
                        }
                    },
                }),
                ItemBody::DateDivider { .. } | ItemBody::ReadMarker | ItemBody::TimelineStart => {
                    None
                }
            })
            .collect(),
        encryption: EncryptionEntry {
            recovery: encryption
                .status
                .as_ref()
                .map(|status| recovery_name(status.recovery)),
            backup: encryption
                .status
                .as_ref()
                .map(|status| backup_name(&status.backup)),
            older_history: encryption
                .status
                .as_ref()
                .map(|status| history_name(status.older_history)),
            verification: verification
                .session
                .as_ref()
                .map(|session| verification_name(&session.state)),
        },
        focus: format!("{:?}", world.resource::<UiFocus>().stop),
    }
}

/// What `media_state` replies with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MediaSnapshot {
    /// The call is connected to the SFU.
    pub joined: bool,
    /// The call state's name: `Idle`, `Joining`, `Connected`, `Reconnecting`, `Failed` or
    /// `Leaving`.
    pub call: &'static str,
    pub room_id: Option<String>,
    /// Why the call failed, when it did.
    pub error: Option<String>,
    /// `published` while capturing and sending, else `muted`.
    pub microphone: &'static str,
    /// `published` while capturing and sending, else `muted`.
    pub camera: &'static str,
    /// `published` while a screen share is capturing and sending, else `muted`.
    pub screen: &'static str,
    /// Remote participants whose tracks are subscribed.
    pub participants: usize,
}

const fn published_name(live: bool) -> &'static str {
    if live { "published" } else { "muted" }
}

/// Read the call resources into a snapshot.
#[must_use]
pub fn media_snapshot(world: &World) -> MediaSnapshot {
    let call = world.resource::<CallStatus>();
    let controls = world.resource::<ControlsStatus>();
    MediaSnapshot {
        joined: call.state == CallState::Connected,
        call: call.state.name(),
        room_id: call.room_id.clone(),
        error: match &call.state {
            CallState::Failed(error) => Some(error.to_string()),
            _ => None,
        },
        microphone: published_name(controls.microphone_live),
        camera: published_name(controls.camera_live),
        screen: published_name(controls.screen_live),
        participants: call.participants,
    }
}

/// Frame times kept for [`Command::Frames`]. At 60 frames a second that is over 16 minutes; an
/// uncapped run fills it sooner, and `frames` equal to this means the window was truncated.
pub const FRAME_HISTORY: usize = 60_000;

/// Frame-time statistics over a window, in milliseconds (`fps_*` in frames a second).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FrameStats {
    pub frames: usize,
    pub mean_ms: f64,
    pub median_ms: f64,
    pub p99_ms: f64,
    pub max_ms: f64,
    /// 1000 over the mean frame time: frames per second over the window.
    pub fps_mean: f64,
    /// 1000 over the longest frame: the instantaneous rate at its worst.
    pub fps_worst: f64,
}

fn fps_of(ms: f64) -> f64 {
    if ms > 0.0 { 1000.0 / ms } else { 0.0 }
}

/// Statistics of frame times in milliseconds, in any order; all zero for an empty window.
#[must_use]
pub fn frame_stats(samples_ms: &[f64]) -> FrameStats {
    let mut sorted: Vec<f64> = samples_ms
        .iter()
        .copied()
        .filter(|v| v.is_finite())
        .collect();
    sorted.sort_by(f64::total_cmp);
    let frames = sorted.len();
    if frames == 0 {
        return FrameStats {
            frames: 0,
            mean_ms: 0.0,
            median_ms: 0.0,
            p99_ms: 0.0,
            max_ms: 0.0,
            fps_mean: 0.0,
            fps_worst: 0.0,
        };
    }
    // Nearest rank: the smallest value with at least `percent` of the window at or below it.
    let at = |percent: usize| {
        let rank = frames.saturating_mul(percent).div_ceil(100).max(1);
        sorted.get(rank.saturating_sub(1)).copied().unwrap_or(0.0)
    };
    let count = f64::from(u32::try_from(frames).unwrap_or(u32::MAX));
    let mean_ms = sorted.iter().sum::<f64>() / count;
    let max_ms = sorted.last().copied().unwrap_or(0.0);
    FrameStats {
        frames,
        mean_ms,
        median_ms: at(50),
        p99_ms: at(99),
        max_ms,
        fps_mean: fps_of(mean_ms),
        fps_worst: fps_of(max_ms),
    }
}

/// A request waiting for the app to answer it.
struct Pending {
    command: Command,
    reply: oneshot::Sender<Reply>,
}

/// What a waiting command is waiting for.
enum Wait {
    SignIn,
    SetupRecovery,
    RestoreRecovery { restored_before: u64 },
    OpenRoom { room_id: String },
    Send { sent_before: u64 },
    Join { room_id: String },
    Leave,
    StartScreenShare,
    StopScreenShare,
}

struct Waiter {
    reply: oneshot::Sender<Reply>,
    wait: Wait,
    command: &'static str,
    deadline: Duration,
    /// The state has been seen in progress, so a later idle state means it finished.
    seen_busy: bool,
}

/// Commands that have been applied and wait for the client to finish.
#[derive(Resource, Default)]
struct ControlWaiters(Vec<Waiter>);

/// Requests from the socket, read once a frame.
#[derive(Resource)]
struct ControlInbox(Mutex<Receiver<Pending>>);

/// The configuration, until the listener has been started from it.
#[derive(Resource)]
struct ControlConfig(TestControlConfig);

/// The address the control interface listens on.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq)]
pub struct TestControlEndpoint(pub SocketAddr);

fn now(world: &World) -> Duration {
    world
        .get_resource::<Time<Real>>()
        .map_or(Duration::ZERO, Time::elapsed)
}

fn answer(reply: oneshot::Sender<Reply>, result: Reply) {
    // The harness hanging up before the answer leaves nobody to tell.
    drop(reply.send(result));
}

/// Apply `command` to the app's state through the UI's own messages. Answers at once or, for
/// a command that waits on the client, leaves a waiter that [`complete`] settles.
fn apply(world: &mut World, command: Command, reply: oneshot::Sender<Reply>) {
    let name = command.name();
    let wait = match start(world, command) {
        Ok(Started::Done(value)) => return answer(reply, Ok(value)),
        Ok(Started::Wait(wait)) => wait,
        Err(error) => return answer(reply, Err(error)),
    };
    let deadline = now(world).saturating_add(COMMAND_TIMEOUT);
    world.resource_mut::<ControlWaiters>().0.push(Waiter {
        reply,
        wait,
        command: name,
        deadline,
        seen_busy: false,
    });
}

enum Started {
    Done(Value),
    Wait(Wait),
}

fn start_join(
    world: &mut World,
    signed_in: bool,
    room_id: String,
) -> Result<Started, ControlError> {
    if !signed_in {
        return Err(ControlError::NotSignedIn);
    }
    // A failed call is still held by the session until it is left.
    let state = &world.resource::<CallStatus>().state;
    if *state != CallState::Idle {
        return Err(ControlError::AlreadyInCall {
            state: state.name(),
        });
    }
    // Forget the last call outcome, so a stale Failed is not read as this join.
    *world.resource_mut::<CallStatus>() = CallStatus {
        room_id: Some(room_id.clone()),
        ..CallStatus::default()
    };
    world.write_message(CallJoinRequested {
        room_id: room_id.clone(),
    });
    Ok(Started::Wait(Wait::Join { room_id }))
}

fn start_leave(world: &mut World) -> Result<Started, ControlError> {
    match world.resource::<CallStatus>().state {
        CallState::Idle => return Err(ControlError::NotInCall),
        // Already on its way out: wait for it rather than ask twice.
        CallState::Leaving(_) => {}
        // A failed call is left too: leaving releases what the join took.
        CallState::Joining(_)
        | CallState::Connected
        | CallState::Reconnecting { .. }
        | CallState::Failed(_) => {
            world.write_message(CallControlRequest::Leave);
        }
    }
    Ok(Started::Wait(Wait::Leave))
}

fn start_screen_share(world: &mut World) -> Result<Started, ControlError> {
    if world.resource::<CallStatus>().state != CallState::Connected {
        return Err(ControlError::NotInCall);
    }
    let mut controls = world.resource_mut::<ControlsStatus>();
    if controls.screen_live {
        return Err(ControlError::AlreadySharing);
    }
    // The last attempt's reason must not be read as this one's.
    controls.screen_error = None;
    world.write_message(CallControlRequest::StartScreenShare);
    Ok(Started::Wait(Wait::StartScreenShare))
}

fn stop_screen_share(world: &mut World) -> Result<Started, ControlError> {
    if !world.resource::<ControlsStatus>().screen_live {
        return Err(ControlError::NotSharing);
    }
    world.write_message(CallControlRequest::StopScreenShare);
    Ok(Started::Wait(Wait::StopScreenShare))
}

/// The frame times since the last clear, clearing them when `clear` is set.
fn frames(world: &mut World, clear: bool) -> Started {
    let mut store = world.resource_mut::<DiagnosticsStore>();
    let samples: Vec<f64> = store
        .get(&FrameTimeDiagnosticsPlugin::FRAME_TIME)
        .map(|diagnostic| diagnostic.values().copied().collect())
        .unwrap_or_default();
    if clear && let Some(diagnostic) = store.get_mut(&FrameTimeDiagnosticsPlugin::FRAME_TIME) {
        diagnostic.clear_history();
    }
    Started::Done(serde_json::to_value(frame_stats(&samples)).unwrap_or(Value::Null))
}

fn start(world: &mut World, command: Command) -> Result<Started, ControlError> {
    let (signed_out, busy) = match world.resource::<AuthState>() {
        AuthState::SignedOut => (true, false),
        AuthState::SigningIn | AuthState::SigningOut => (false, true),
        AuthState::SignedIn(_) => (false, false),
    };
    let signed_in = !signed_out && !busy;
    match command {
        Command::State => Ok(Started::Done(
            serde_json::to_value(snapshot(world)).unwrap_or(Value::Null),
        )),
        Command::Frames { clear } => Ok(frames(world, clear)),
        Command::MediaState => Ok(Started::Done(
            serde_json::to_value(media_snapshot(world)).unwrap_or(Value::Null),
        )),
        Command::Join { room_id } => start_join(world, signed_in, room_id),
        Command::Leave => start_leave(world),
        Command::StartScreenShare => start_screen_share(world),
        Command::StopScreenShare => stop_screen_share(world),
        Command::SetupRecovery { passphrase } => {
            if !signed_in {
                return Err(ControlError::NotSignedIn);
            }
            let mut flow = world.resource_mut::<RecoveryFlow>();
            if flow.busy.is_some() {
                return Err(ControlError::RecoveryBusy);
            }
            flow.new_key = None;
            flow.error = None;
            world.write_message(SetupRecoveryRequested {
                passphrase: Some(passphrase),
            });
            Ok(Started::Wait(Wait::SetupRecovery))
        }
        Command::RestoreRecovery { passphrase } => {
            if !signed_in {
                return Err(ControlError::NotSignedIn);
            }
            let mut flow = world.resource_mut::<RecoveryFlow>();
            if flow.busy.is_some() {
                return Err(ControlError::RecoveryBusy);
            }
            flow.error = None;
            let restored_before = flow.restored;
            world.write_message(RestoreRecoveryRequested(passphrase));
            Ok(Started::Wait(Wait::RestoreRecovery { restored_before }))
        }
        Command::SignIn(request) => {
            if busy {
                return Err(ControlError::AlreadySigningIn);
            }
            if signed_in {
                return Err(ControlError::AlreadySignedIn);
            }
            world.write_message(SignInRequested(request));
            Ok(Started::Wait(Wait::SignIn))
        }
        Command::OpenRoom { room_id } => {
            if !signed_in {
                return Err(ControlError::NotSignedIn);
            }
            world.resource_mut::<RoomSelection>().room_id = Some(room_id.clone());
            world.write_message(OpenRoomRequested {
                room_id: room_id.clone(),
            });
            Ok(Started::Wait(Wait::OpenRoom { room_id }))
        }
        Command::SendText { room_id, body } => {
            if !signed_in {
                return Err(ControlError::NotSignedIn);
            }
            let is_open = matches!(
                world.resource::<RoomOpenState>(),
                RoomOpenState::Open(room) if room.room_id == room_id
            );
            if !is_open {
                return Err(ControlError::RoomNotOpen { room_id });
            }
            let outgoing = world.resource::<OutgoingState>();
            if outgoing.in_flight {
                return Err(ControlError::SendInFlight);
            }
            let sent_before = outgoing.sent;
            world.write_message(SendMessageRequested {
                room_id,
                body,
                thread_root: None,
                in_reply_to: None,
                mentions: Vec::new(),
            });
            Ok(Started::Wait(Wait::Send { sent_before }))
        }
    }
}

/// Apply `command` as a request from the socket would be, and return the channel its answer
/// arrives on. For tests that drive the app without a socket.
pub fn submit(world: &mut World, command: Command) -> oneshot::Receiver<Reply> {
    let (reply, answer) = oneshot::channel();
    apply(world, command, reply);
    answer
}

fn poll_join(world: &World, seen_busy: &mut bool, room_id: &str) -> Option<Reply> {
    let call = world.resource::<CallStatus>();
    let ours = call.room_id.as_deref() == Some(room_id);
    match &call.state {
        CallState::Connected if ours => Some(Ok(json!({ "room_id": room_id }))),
        CallState::Failed(error) if ours => Some(Err(ControlError::JoinFailed {
            room_id: room_id.to_owned(),
            reason: error.to_string(),
        })),
        CallState::Joining(_) | CallState::Connected | CallState::Reconnecting { .. } => {
            *seen_busy = true;
            None
        }
        CallState::Idle if *seen_busy => Some(Err(ControlError::JoinFailed {
            room_id: room_id.to_owned(),
            reason: "the call ended before it connected".to_owned(),
        })),
        CallState::Idle | CallState::Failed(_) | CallState::Leaving(_) => None,
    }
}

fn poll_share_started(world: &World) -> Option<Reply> {
    let controls = world.resource::<ControlsStatus>();
    if controls.screen_live {
        return Some(Ok(json!({})));
    }
    controls.screen_error.as_ref().map(|reason| {
        Err(ControlError::ScreenShare {
            reason: reason.clone(),
        })
    })
}

/// Settle the waiter if the client has finished, or it has timed out. `None` keeps waiting.
fn poll_waiter(world: &World, waiter: &mut Waiter) -> Option<Reply> {
    let settled = match &waiter.wait {
        Wait::SignIn => match world.resource::<AuthState>() {
            AuthState::SigningIn => {
                waiter.seen_busy = true;
                None
            }
            AuthState::SignedIn(info) => Some(Ok(json!({ "user_id": info.user_id }))),
            AuthState::SignedOut if waiter.seen_busy => Some(Err(ControlError::SignIn(
                world.resource::<SignInError>().0.as_ref().map_or_else(
                    || "sign-in did not complete".to_owned(),
                    ToString::to_string,
                ),
            ))),
            AuthState::SignedOut | AuthState::SigningOut => None,
        },
        Wait::SetupRecovery => {
            let flow = world.resource::<RecoveryFlow>();
            if flow.busy.is_some() {
                None
            } else if flow.new_key.is_some() {
                Some(Ok(json!({})))
            } else {
                flow.error
                    .as_ref()
                    .map(|error| Err(ControlError::Recovery(error.to_string())))
            }
        }
        Wait::RestoreRecovery { restored_before } => {
            let flow = world.resource::<RecoveryFlow>();
            if flow.busy.is_some() {
                None
            } else if flow.restored > *restored_before {
                Some(Ok(json!({})))
            } else {
                flow.error
                    .as_ref()
                    .map(|error| Err(ControlError::Recovery(error.to_string())))
            }
        }
        Wait::OpenRoom { room_id } => match world.resource::<RoomOpenState>() {
            RoomOpenState::Open(room) if room.room_id == *room_id => {
                Some(Ok(json!({ "room_id": room_id })))
            }
            RoomOpenState::Failed {
                room_id: failed,
                error,
            } if failed == room_id => Some(Err(ControlError::OpenRoom {
                room_id: room_id.clone(),
                reason: error.to_string(),
            })),
            RoomOpenState::Invited { room_id: invited } if invited == room_id => {
                Some(Err(ControlError::OpenRoom {
                    room_id: room_id.clone(),
                    reason: "the account is invited and has not joined".to_owned(),
                }))
            }
            RoomOpenState::Open(_)
            | RoomOpenState::Failed { .. }
            | RoomOpenState::Invited { .. } => Some(Err(ControlError::Superseded {
                room_id: room_id.clone(),
            })),
            RoomOpenState::Opening { room_id: other } if other != room_id => {
                Some(Err(ControlError::Superseded {
                    room_id: room_id.clone(),
                }))
            }
            RoomOpenState::Opening { .. } | RoomOpenState::Idle => None,
        },
        Wait::Join { room_id } => poll_join(world, &mut waiter.seen_busy, room_id),
        Wait::Leave => {
            (world.resource::<CallStatus>().state == CallState::Idle).then(|| Ok(json!({})))
        }
        Wait::StartScreenShare => poll_share_started(world),
        Wait::StopScreenShare => {
            (!world.resource::<ControlsStatus>().screen_live).then(|| Ok(json!({})))
        }
        Wait::Send { sent_before } => {
            let outgoing = world.resource::<OutgoingState>();
            if outgoing.in_flight {
                waiter.seen_busy = true;
                None
            } else if outgoing.sent > *sent_before {
                Some(Ok(json!({})))
            } else if waiter.seen_busy {
                Some(Err(ControlError::Send(
                    outgoing.error.as_ref().map_or_else(
                        || "the message was not accepted".to_owned(),
                        ToString::to_string,
                    ),
                )))
            } else {
                None
            }
        }
    };
    settled.or_else(|| {
        (now(world) >= waiter.deadline).then_some(Err(ControlError::TimedOut {
            command: waiter.command,
        }))
    })
}

/// Take the requests that arrived since the last frame and apply them. Runs before the
/// client bridge so the messages it writes are handled this frame.
fn intake(world: &mut World) {
    let pending: Vec<Pending> = {
        let Some(inbox) = world.get_resource::<ControlInbox>() else {
            return;
        };
        // A poisoned lock only means a system panicked mid-drain; the queue is intact.
        let receiver = inbox.0.lock().unwrap_or_else(PoisonError::into_inner);
        receiver.try_iter().collect()
    };
    for Pending { command, reply } in pending {
        apply(world, command, reply);
    }
}

/// Answer the commands the client has finished. Runs after the client bridge.
fn complete(world: &mut World) {
    let waiting = std::mem::take(&mut world.resource_mut::<ControlWaiters>().0);
    let mut still_waiting = Vec::new();
    for mut waiter in waiting {
        match poll_waiter(world, &mut waiter) {
            Some(result) => answer(waiter.reply, result),
            None => still_waiting.push(waiter),
        }
    }
    world.resource_mut::<ControlWaiters>().0 = still_waiting;
}

async fn handle_line(line: String, token: &str, inbox: &Sender<Pending>) -> String {
    // The line may hold the password: it is wiped when this function ends.
    let line = Zeroizing::new(line);
    let reply = match parse_request(&line, token) {
        Ok(command) => dispatch(command, inbox).await,
        Err(error) => Err(error),
    };
    render(&reply)
}

async fn dispatch(command: Command, inbox: &Sender<Pending>) -> Reply {
    let (reply, answer) = oneshot::channel();
    inbox
        .send(Pending { command, reply })
        .map_err(|_| ControlError::ShuttingDown)?;
    answer.await.map_err(|_| ControlError::ShuttingDown)?
}

/// Open the listener once, at start-up, over the app's async bridge.
fn start_listener(world: &mut World) {
    let Some(ControlConfig(config)) = world.remove_resource::<ControlConfig>() else {
        return;
    };
    let Some(bridge) = world.get_resource::<AsyncBridge>() else {
        tracing::warn!("test control not started: the async bridge is unavailable");
        return;
    };
    let (inbox, requests) = mpsc::channel::<Pending>();
    let token: Arc<str> = Arc::from(config.token);
    let handler: LineHandler = Arc::new(move |line| {
        let inbox = inbox.clone();
        let token = Arc::clone(&token);
        Box::pin(async move { handle_line(line, &token, &inbox).await })
    });
    let Some(addr) = config.addr else {
        if expose_on_page(handler) {
            world.insert_resource(ControlInbox(Mutex::new(requests)));
        }
        return;
    };
    match bridge.serve_lines(addr, handler) {
        Ok(bound) => {
            tracing::info!(addr = %bound, "test control listening");
            world.insert_resource(ControlInbox(Mutex::new(requests)));
            world.insert_resource(TestControlEndpoint(bound));
        }
        Err(error) => {
            tracing::warn!(%error, %addr, "test control not started: cannot listen");
        }
    }
}

/// Answer requests through the page's [`PAGE_FUNCTION`]. Whether it is in place.
#[cfg(target_arch = "wasm32")]
fn expose_on_page(handler: LineHandler) -> bool {
    let page: elementium_web::page_hook::PageLineHandler =
        std::rc::Rc::new(move |line| handler(line));
    match elementium_web::page_hook::expose_line_handler(PAGE_FUNCTION, page) {
        Ok(()) => {
            tracing::info!(
                function = PAGE_FUNCTION,
                "test control answering on the page"
            );
            true
        }
        Err(error) => {
            tracing::warn!(
                ?error,
                "test control not started: cannot set the page function"
            );
            false
        }
    }
}

/// Only the browser build has a page to answer on.
#[cfg(not(target_arch = "wasm32"))]
fn expose_on_page(handler: LineHandler) -> bool {
    drop(handler);
    tracing::warn!("test control not started: no page to answer on outside the browser");
    false
}

/// The test control interface. Off (adds nothing) when built without a configuration.
#[derive(Debug, Default)]
pub struct TestControlPlugin {
    config: Option<TestControlConfig>,
}

impl TestControlPlugin {
    #[must_use]
    pub const fn new(config: TestControlConfig) -> Self {
        Self {
            config: Some(config),
        }
    }

    /// Configure from the environment (the page's query string in the browser). A missing
    /// address or token means off; an unusable one is logged as a warning and also means off.
    #[must_use]
    pub fn from_env() -> Self {
        #[cfg(target_arch = "wasm32")]
        let config = elementium_web::page_hook::query_param(PAGE_TOKEN_PARAM)
            .map(TestControlConfig::page)
            .transpose();
        #[cfg(not(target_arch = "wasm32"))]
        let config = TestControlConfig::from_lookup(|name| std::env::var(name).ok());
        match config {
            Ok(config) => Self { config },
            Err(error) => {
                tracing::warn!(%error, "test control disabled");
                Self::default()
            }
        }
    }

    /// Whether this plugin will listen.
    #[must_use]
    pub const fn is_enabled(&self) -> bool {
        self.config.is_some()
    }
}

impl Plugin for TestControlPlugin {
    fn build(&self, app: &mut App) {
        let Some(config) = self.config.clone() else {
            return;
        };
        // The resources the commands read and write exist even if the plugin that owns them
        // is added later; initialising them twice is harmless.
        if !app.is_plugin_added::<FrameTimeDiagnosticsPlugin>() {
            app.add_plugins(FrameTimeDiagnosticsPlugin::new(FRAME_HISTORY));
        }
        app.init_resource::<AuthState>()
            .init_resource::<SignInError>()
            .init_resource::<RoomsState>()
            .init_resource::<RoomOpenState>()
            .init_resource::<TimelineState>()
            .init_resource::<OutgoingState>()
            .init_resource::<RecoveryFlow>()
            .init_resource::<VerificationFlow>()
            .init_resource::<UiFocus>()
            .init_resource::<RoomSelection>()
            .init_resource::<CallStatus>()
            .init_resource::<ControlsStatus>()
            .init_resource::<ControlWaiters>()
            .insert_resource(ControlConfig(config))
            .add_message::<SignInRequested>()
            .add_message::<OpenRoomRequested>()
            .add_message::<SendMessageRequested>()
            .add_message::<CallJoinRequested>()
            .add_message::<CallControlRequest>()
            .add_systems(Startup, start_listener)
            .add_systems(
                Update,
                (intake.before(BridgeSet), complete.after(BridgeSet)),
            );
    }
}
