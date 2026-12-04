#![recursion_limit = "256"]
#![cfg_attr(
    target_arch = "wasm32",
    allow(
        clippy::future_not_send,
        reason = "matrix-sdk's futures are !Send on wasm32, where everything runs on the one browser thread"
    )
)]
//! Matrix client layer over `matrix-sdk`.
//!
//! The same builder on both targets; only where the store lives differs: a `SQLite` file
//! natively, an `IndexedDB` database in the browser.

use matrix_sdk::encryption::{BackupDownloadStrategy, EncryptionSettings};
use matrix_sdk::{Client, ThreadingSupport};

mod attachment;
pub mod auth;
mod call_members;
mod create_room;
mod diff;
mod dm;
mod error;
#[cfg(feature = "fake")]
pub mod fake;
mod http;
mod invites;
mod key_backfill;
mod media;
mod mentions;
mod permalink;
pub mod recovery;
mod rooms;
mod send_queue;
mod session;
mod session_watch;
mod timeline;
mod to_device;
mod typing;
pub mod verification;

pub use attachment::{content_type, is_image};
pub use auth::{
    CarriedOver, OAuthSignInRequest, PasswordCredentials, carry_over_room_keys,
    retire_ended_session, sign_in_with_oauth, sign_in_with_password, sign_out,
};
pub use call_members::{CallMemberReadError, CallMemberWatch};
pub use create_room::{CreateRoomError, NewRoom, RoomPrivacy, create_room};
pub use diff::{ListDiff, ListMirror, ListUpdates, apply_diffs};
pub use dm::{StartDmError, dm_target, start_dm};
pub use elementium_types::CorrelationId;
pub use error::{
    ClientError, ListDiffError, OAuthSignInError, OpenBrowserError, PasswordSignInError,
    RecoveryRestoreError, RecoverySetupError, SessionRestoreError, SessionSaveError,
    SessionSignOutError, SignOutError, SyncError, TimelineError, VerificationError,
};
pub use http::{CallAccount, CallAccountError, ClientHttp};
pub use invites::{InviteError, accept_invite, decline_invite};
pub use media::{Media, MediaError, MediaSize, fetch_media};
pub use mentions::{MembersError, Mention, RoomMember, mention_content, room_members};
pub use permalink::{PermalinkError, event_permalink};
pub use recovery::{
    BackupStatus, EncryptionStatus, OlderHistory, RecoveryKey, RecoveryStatus, StatusWatch,
};
pub use rooms::{
    CallMember, ClientCounts, Membership, RoomKind, RoomListUpdates, RoomSummary, ServerCounts,
    SyncHandle, SyncStatus, SyncStatusReceiver, UnreadCounts, map_membership, map_sync_state,
};
pub use send_queue::SendQueueWatch;
pub use session::{AccountSession, AuthKind, SessionMeta, SessionSecrets, SignedIn};
pub use session_watch::{SessionEnded, SessionWatch};
pub use timeline::{
    CallIntent, Decryption, EventItem, EventRef, HistoryVisibility, ItemBody, ItemContent,
    JoinRule, MemberChange, NameChange, QuotedEvent, Reaction, ReplyQuote, RoomChange, SendState,
    Sender, TimelineHandle, TimelineItem, TimelinePager, TimelineSender, Trust, UtdReason,
    map_content, map_membership_change, map_profile_change, map_room_change, map_send_state,
    map_timeline_item, map_trust, map_utd_reason,
};
pub use to_device::{CallKeyFeed, CallKeyInbox, ClientToDevice, FeedGuard};
pub use typing::TypingWatch;
pub use verification::{
    IncomingRequests, StateStream, VerificationHandle, VerificationState, direct_target,
};

/// Where the client keeps its state.
#[cfg(not(target_arch = "wasm32"))]
pub type StoreLocation = std::path::PathBuf;

/// The name of the `IndexedDB` database the client keeps its state in.
#[cfg(target_arch = "wasm32")]
pub type StoreLocation = String;

/// Build a client for `homeserver_url` with its store at `store`.
///
/// # Errors
/// Returns [`ClientError::Build`] when the homeserver URL is invalid or the store cannot be
/// opened.
#[cfg_attr(
    target_arch = "wasm32",
    allow(
        clippy::future_not_send,
        reason = "matrix-sdk's futures are !Send on wasm32, where everything runs on the one browser thread"
    )
)]
pub async fn build_client(
    homeserver_url: &str,
    store: &StoreLocation,
) -> Result<Client, ClientError> {
    build_client_with_passphrase(homeserver_url, store, None).await
}

/// Threads every client is built with.
///
/// Without threading support the SDK's event cache keeps no per-thread store, so a timeline
/// focused on one thread stays empty and the room's timeline cannot leave thread replies out.
/// Thread subscriptions (MSC4306) are off: few homeservers serve them.
#[must_use]
pub(crate) const fn threading_support() -> ThreadingSupport {
    ThreadingSupport::Enabled {
        with_subscriptions: false,
    }
}

/// Encryption settings every client is built with.
///
/// The SDK default (`Manual`) never downloads room keys from the server backup, so a new session that
/// restores from recovery or verifies imports the backup key and then cannot read older history
/// (SC-004). `OneShot` downloads every backed-up room key as soon as the backup key arrives, from
/// secret storage or from `m.secret.send`; the timeline then redecrypts on the keys received.
/// Each open timeline also fetches the key of every message it still cannot decrypt
/// ([`key_backfill`]), which covers a failed download and keys backed up later. The cost is one
/// request for the whole backup, so a very large account restores slowly.
///
/// Cross-signing is bootstrapped at sign-in when the account has none. Without it recovery setup
/// stores no cross-signing secrets, and a restoring session's recovery state stays "incomplete".
#[must_use]
pub(crate) const fn encryption_settings() -> EncryptionSettings {
    EncryptionSettings {
        auto_enable_cross_signing: true,
        backup_download_strategy: BackupDownloadStrategy::OneShot,
        auto_enable_backups: false,
    }
}

/// [`build_client`] with the store encrypted under `passphrase`.
#[cfg_attr(
    target_arch = "wasm32",
    allow(
        clippy::future_not_send,
        reason = "matrix-sdk's futures are !Send on wasm32, where everything runs on the one browser thread"
    )
)]
pub(crate) async fn build_client_with_passphrase(
    homeserver_url: &str,
    store: &StoreLocation,
    passphrase: Option<&str>,
) -> Result<Client, ClientError> {
    let builder = Client::builder()
        .homeserver_url(homeserver_url)
        // Access tokens from an OIDC homeserver expire within minutes; without this the
        // stored refresh token is never used and a restored session ends in `M_UNKNOWN_TOKEN`.
        .handle_refresh_tokens()
        .with_encryption_settings(encryption_settings())
        .with_threading_support(threading_support());
    #[cfg(not(target_arch = "wasm32"))]
    let builder = builder.sqlite_store(store, passphrase);
    #[cfg(target_arch = "wasm32")]
    let builder = builder.indexeddb_store(store, passphrase);
    builder.build().await.map_err(|source| ClientError::Build {
        homeserver: homeserver_url.to_owned(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SC-004: with the SDK default a restored session never downloads the backup's room keys.
    /// The behaviour itself (all 20 events readable) is measured by `test-env/measure-us1.py`;
    /// the mock server cannot serve a real encrypted backup, so this pins the setting.
    #[test]
    fn clients_bootstrap_cross_signing_so_recovery_can_complete() {
        assert!(encryption_settings().auto_enable_cross_signing);
    }

    #[test]
    fn clients_keep_threads_apart_without_needing_thread_subscriptions() {
        assert!(matches!(
            threading_support(),
            ThreadingSupport::Enabled {
                with_subscriptions: false
            }
        ));
    }

    /// The whole backup downloads when the backup key arrives; [`key_backfill`] fills the gaps.
    #[test]
    fn clients_download_every_backed_up_room_key_once_the_backup_key_arrives() {
        assert_eq!(
            encryption_settings().backup_download_strategy,
            BackupDownloadStrategy::OneShot
        );
    }
}
