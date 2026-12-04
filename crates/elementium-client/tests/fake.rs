//! The fake client: sign-in, restore, sign-out, rooms, timeline, send, encryption state, and
//! scripted failures.

#![cfg(feature = "fake")]
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

mod common;

use elementium_client::fake::{FakeClient, FakeError, Operation};
use elementium_client::{
    AuthKind, BackupStatus, Decryption, EncryptionStatus, EventItem, EventRef, ItemBody,
    ItemContent, Media, MediaSize, Membership, NewRoom, OlderHistory, QuotedEvent, Reaction,
    RecoveryStatus, ReplyQuote, RoomKind, RoomPrivacy, RoomSummary, SendState, Sender, SyncStatus,
    TimelineItem, UnreadCounts, VerificationState,
};

const ROOM: &str = "!room:example.org";

fn room() -> RoomSummary {
    RoomSummary {
        call: Vec::new(),
        avatar: None,
        room_id: ROOM.into(),
        display_name: "Team".into(),
        encrypted: true,
        unread: UnreadCounts::default(),
        membership: Membership::Joined,
        kind: RoomKind::Room,
    }
}

fn client() -> FakeClient {
    FakeClient::new()
        .with_account("@alice:example.org", "hunter2")
        .with_room(room(), Vec::new())
        .with_recovery_key("the key")
}

fn bodies(items: &[TimelineItem]) -> Vec<String> {
    items
        .iter()
        .filter_map(|item| match &item.body {
            ItemBody::Event(event) => match &event.content {
                ItemContent::Text { body } => Some(body.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn password_sign_in_needs_the_right_password() {
    let fake = client();
    let wrong = fake
        .sign_in_with_password("@alice:example.org", "nope")
        .await;
    assert_eq!(wrong.expect_err("wrong password"), FakeError::Rejected);
    let session = fake
        .sign_in_with_password("@alice:example.org", "hunter2")
        .await
        .expect("right password");
    assert_eq!(session.auth_kind, AuthKind::Password);
    assert_eq!(session.user_id, "@alice:example.org");
}

#[tokio::test]
async fn oauth_sign_in_restore_and_sign_out() {
    let fake = client();
    assert_eq!(
        fake.restore().await.expect_err("nothing saved"),
        FakeError::NothingToRestore
    );
    let first = fake.sign_in_with_oauth().await.expect("oauth");
    assert_eq!(first.auth_kind, AuthKind::Oidc);

    let restored = fake.restore().await.expect("restore");
    assert_eq!(restored.user_id, first.user_id);
    assert_ne!(
        restored.session_id, first.session_id,
        "restore draws a fresh id"
    );

    fake.sign_out().await.expect("sign out");
    assert_eq!(
        fake.room_list().await.expect_err("signed out"),
        FakeError::SignedOut {
            operation: Operation::RoomList
        }
    );
    assert_eq!(
        fake.restore()
            .await
            .expect_err("sign-out forgets the session"),
        FakeError::NothingToRestore
    );
}

#[tokio::test]
async fn rooms_timeline_and_send() {
    let fake = client();
    fake.sign_in_with_oauth().await.expect("sign in");
    assert_eq!(fake.room_list().await.expect("rooms"), vec![room()]);

    fake.send_message(ROOM, "hello").await.expect("send");
    let items = fake.open_timeline(ROOM).await.expect("timeline");
    assert_eq!(bodies(&items), vec!["hello".to_owned()]);
    let ItemBody::Event(event) = &items[0].body else {
        panic!("expected an event");
    };
    assert_eq!(event.send_state, Some(SendState::Sent));

    assert_eq!(
        fake.open_timeline("!nope:example.org")
            .await
            .expect_err("unknown room"),
        FakeError::UnknownRoom {
            room_id: "!nope:example.org".into()
        }
    );
}

#[tokio::test]
async fn older_history_comes_back_a_page_at_a_time_until_the_start() {
    let fake = client();
    fake.sign_in_with_oauth().await.expect("sign in");
    fake.send_message(ROOM, "newest").await.expect("send");
    let fake = fake.with_history(ROOM, vec![text("one"), text("two"), text("three")]);

    let page = fake.paginate_back(ROOM, 2).await.expect("first page");
    assert_eq!(bodies(&page.items), ["two", "three"]);
    assert!(!page.reached_start);
    let items = fake.open_timeline(ROOM).await.expect("timeline");
    assert_eq!(bodies(&items), ["two", "three", "newest"]);

    let page = fake.paginate_back(ROOM, 2).await.expect("last page");
    assert_eq!(bodies(&page.items), ["one"]);
    assert!(page.reached_start);

    let page = fake.paginate_back(ROOM, 2).await.expect("past the start");
    assert!(page.items.is_empty());
    assert!(page.reached_start);
}

#[tokio::test]
async fn paging_back_can_be_scripted_to_fail() {
    let fake = client();
    fake.sign_in_with_oauth().await.expect("sign in");
    fake.fail_next(Operation::PaginateBack, "boom");

    assert!(matches!(
        fake.paginate_back(ROOM, 10).await,
        Err(FakeError::Scripted {
            operation: Operation::PaginateBack,
            ..
        })
    ));
    assert_eq!(
        fake.paginate_back("!nope:example.org", 10)
            .await
            .expect_err("unknown room"),
        FakeError::UnknownRoom {
            room_id: "!nope:example.org".into()
        }
    );
}

fn text(body: &str) -> TimelineItem {
    TimelineItem {
        id: body.to_owned(),
        body: ItemBody::Event(Box::new(EventItem {
            event_ref: EventRef::Remote {
                event_id: format!("${body}"),
            },
            sender: Sender {
                avatar: None,
                user_id: "@bob:example.org".to_owned(),
                display_name: None,
            },
            timestamp_ms: 0,
            content: ItemContent::Text {
                body: body.to_owned(),
            },
            decryption: Decryption::Plain,
            send_state: Some(SendState::Sent),
            thread_root: None,
            thread_replies: 0,
            in_reply_to: None,
            reactions: Vec::new(),
            edited: false,
            highlighted: false,
        })),
    }
}

fn replies(items: &[TimelineItem]) -> Vec<(Option<String>, u32)> {
    items
        .iter()
        .filter_map(|item| match &item.body {
            ItemBody::Event(event) => Some((event.thread_root.clone(), event.thread_replies)),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_thread_is_its_root_then_its_replies_and_each_reply_counts_on_the_root() {
    let fake = FakeClient::new()
        .with_account("@alice:example.org", "hunter2")
        .with_room(
            room(),
            vec![
                common::text_item("1", "start"),
                common::text_item("2", "aside"),
            ],
        );
    fake.sign_in_with_oauth().await.expect("sign in");

    fake.send_thread_message(ROOM, "$1", "first")
        .await
        .expect("reply");
    fake.send_thread_message(ROOM, "$1", "second")
        .await
        .expect("reply");

    let thread = fake.open_thread(ROOM, "$1").await.expect("thread");
    assert_eq!(bodies(&thread), vec!["start", "first", "second"]);
    let root = Some("$1".to_owned());
    assert_eq!(
        replies(&thread),
        vec![(None, 2), (root.clone(), 0), (root, 0)]
    );
    let room_items = fake.open_timeline(ROOM).await.expect("timeline");
    assert_eq!(
        bodies(&room_items),
        vec!["start", "aside"],
        "replies stay in the thread"
    );
    assert_eq!(replies(&room_items)[0], (None, 2));
    assert_eq!(
        fake.open_thread("!nope:example.org", "$1")
            .await
            .expect_err("unknown room"),
        FakeError::UnknownRoom {
            room_id: "!nope:example.org".into()
        }
    );
}

#[tokio::test]
async fn a_reply_quotes_the_message_it_answers_and_stays_in_the_room() {
    let fake = FakeClient::new()
        .with_account("@alice:example.org", "hunter2")
        .with_room(room(), vec![common::text_item("1", "lunch?")]);
    fake.sign_in_with_oauth().await.expect("sign in");

    fake.send_reply(ROOM, "$1", "yes").await.expect("reply");
    fake.send_reply(ROOM, "$gone", "and this")
        .await
        .expect("reply to an unloaded event");

    let items = fake.open_timeline(ROOM).await.expect("timeline");
    assert_eq!(bodies(&items), vec!["lunch?", "yes", "and this"]);
    let quotes: Vec<Option<ReplyQuote>> = items
        .iter()
        .filter_map(|item| match &item.body {
            ItemBody::Event(event) => Some(event.in_reply_to.clone()),
            _ => None,
        })
        .collect();
    let asked = common::event(&items[0]);
    assert_eq!(
        quotes,
        vec![
            None,
            Some(ReplyQuote {
                event_id: "$1".into(),
                quoted: Some(QuotedEvent {
                    sender: asked.sender.clone(),
                    content: asked.content.clone(),
                }),
            }),
            Some(ReplyQuote {
                event_id: "$gone".into(),
                quoted: None,
            }),
        ]
    );
}

#[tokio::test]
async fn toggling_a_reaction_adds_it_then_takes_it_back() {
    let mut asked = common::text_item("1", "lunch?");
    if let ItemBody::Event(event) = &mut asked.body {
        event.reactions = vec![Reaction {
            key: "👍".into(),
            count: 1,
            mine: false,
        }];
    }
    let fake = FakeClient::new()
        .with_account("@alice:example.org", "hunter2")
        .with_room(room(), vec![asked]);
    fake.sign_in_with_oauth().await.expect("sign in");
    let reactions = |items: &[TimelineItem]| common::event(&items[0]).reactions.clone();

    fake.toggle_reaction(ROOM, "$1", "👍")
        .await
        .expect("join 👍");
    fake.toggle_reaction(ROOM, "$1", "🎉")
        .await
        .expect("add 🎉");
    let items = fake.open_timeline(ROOM).await.expect("timeline");
    assert_eq!(
        reactions(&items),
        vec![
            Reaction {
                key: "👍".into(),
                count: 2,
                mine: true
            },
            Reaction {
                key: "🎉".into(),
                count: 1,
                mine: true
            },
        ]
    );

    fake.toggle_reaction(ROOM, "$1", "👍")
        .await
        .expect("leave 👍");
    fake.toggle_reaction(ROOM, "$1", "🎉")
        .await
        .expect("drop 🎉");
    let items = fake.open_timeline(ROOM).await.expect("timeline");
    assert_eq!(
        reactions(&items),
        vec![Reaction {
            key: "👍".into(),
            count: 1,
            mine: false
        }]
    );
    assert_eq!(
        fake.toggle_reaction(ROOM, "$gone", "👍")
            .await
            .expect_err("unknown event"),
        FakeError::UnknownEvent {
            room_id: ROOM.into(),
            event_id: "$gone".into()
        }
    );
}

#[tokio::test]
async fn editing_an_own_message_replaces_its_text_and_marks_it_edited() {
    let mut own = common::text_item("1", "lunch at 12?");
    if let ItemBody::Event(event) = &mut own.body {
        event.send_state = Some(SendState::Sent);
    }
    let fake = FakeClient::new()
        .with_account("@alice:example.org", "hunter2")
        .with_room(room(), vec![own, common::text_item("2", "sure")]);
    fake.sign_in_with_oauth().await.expect("sign in");

    fake.edit(ROOM, "$1", "lunch at 1?").await.expect("edit");
    let items = fake.open_timeline(ROOM).await.expect("timeline");
    let edited = common::event(&items[0]);
    assert_eq!(
        edited.content,
        ItemContent::Text {
            body: "lunch at 1?".into()
        }
    );
    assert!(edited.edited);

    assert_eq!(
        fake.edit(ROOM, "$2", "no").await.expect_err("not ours"),
        FakeError::NotEditable {
            room_id: ROOM.into(),
            event_id: "$2".into()
        }
    );
    assert!(!common::event(&items[1]).edited);
}

#[tokio::test]
async fn deleting_an_own_message_leaves_a_redacted_placeholder() {
    let mut own = common::text_item("1", "oops");
    if let ItemBody::Event(event) = &mut own.body {
        event.send_state = Some(SendState::Sent);
    }
    let fake = FakeClient::new()
        .with_account("@alice:example.org", "hunter2")
        .with_room(room(), vec![own, common::text_item("2", "sure")]);
    fake.sign_in_with_oauth().await.expect("sign in");

    fake.redact(ROOM, "$1").await.expect("redact");
    let items = fake.open_timeline(ROOM).await.expect("timeline");
    assert_eq!(
        common::event(&items[0]).content,
        ItemContent::Unsupported {
            event_type: "redacted".into()
        }
    );

    assert_eq!(
        fake.redact(ROOM, "$2").await.expect_err("not ours"),
        FakeError::NotDeletable {
            room_id: ROOM.into(),
            event_id: "$2".into()
        }
    );
    assert_eq!(
        fake.redact(ROOM, "$9").await.expect_err("missing"),
        FakeError::UnknownEvent {
            room_id: ROOM.into(),
            event_id: "$9".into()
        }
    );
}

#[tokio::test]
async fn sending_a_file_appends_a_picture_or_a_file_card() {
    let fake = FakeClient::new()
        .with_account("@alice:example.org", "hunter2")
        .with_room(room(), Vec::new());
    fake.sign_in_with_oauth().await.expect("sign in");

    fake.send_file(ROOM, "cat.png", b"png")
        .await
        .expect("picture");
    fake.send_file(ROOM, "notes.pdf", b"pdf!")
        .await
        .expect("file");
    let items = fake.open_timeline(ROOM).await.expect("timeline");
    assert!(matches!(
        &common::event(&items[0]).content,
        ItemContent::Image { body, .. } if body == "cat.png"
    ));
    assert!(matches!(
        &common::event(&items[1]).content,
        ItemContent::File { name, size: Some(4), .. } if name == "notes.pdf"
    ));
    assert_eq!(common::event(&items[1]).send_state, Some(SendState::Sent));

    fake.fail_next(Operation::SendFile, "upload refused");
    assert!(fake.send_file(ROOM, "more.png", b"x").await.is_err());
}

#[tokio::test]
async fn a_created_room_joins_the_list_with_an_empty_timeline() {
    let fake = client();
    let room = NewRoom {
        name: "Plans".into(),
        ..NewRoom::default()
    };
    assert!(matches!(
        fake.create_room(&room).await,
        Err(FakeError::SignedOut {
            operation: Operation::CreateRoom
        })
    ));
    fake.sign_in_with_oauth().await.expect("sign in");

    let created = fake.create_room(&room).await.expect("created");

    assert_eq!(created.display_name, "Plans");
    assert!(created.encrypted, "a private room is encrypted");
    assert_eq!(created.membership, Membership::Joined);
    let rooms = fake.room_list().await.expect("rooms");
    assert_eq!(rooms.last(), Some(&created));
    assert!(
        fake.open_timeline(&created.room_id)
            .await
            .expect("timeline")
            .is_empty()
    );
    let public = NewRoom {
        name: "Lobby".into(),
        privacy: RoomPrivacy::Public,
        ..NewRoom::default()
    };
    let lobby = fake.create_room(&public).await.expect("created");
    assert!(!lobby.encrypted);
    assert_ne!(lobby.room_id, created.room_id);

    fake.fail_next(Operation::CreateRoom, "no");
    assert!(fake.create_room(&room).await.is_err());
}

#[tokio::test]
async fn recovery_unlocks_older_history_and_a_wrong_key_does_not() {
    let fake = client();
    fake.sign_in_with_oauth().await.expect("sign in");
    assert_eq!(
        fake.encryption_status().await.expect("status").recovery,
        RecoveryStatus::Unknown
    );
    assert_eq!(
        fake.recover("wrong").await.expect_err("wrong key"),
        FakeError::InvalidRecoveryKey
    );
    fake.recover("the key").await.expect("right key");
    let status = fake.encryption_status().await.expect("status");
    assert_eq!(status.recovery, RecoveryStatus::Enabled);
    assert_eq!(status.older_history, OlderHistory::Available);

    fake.set_verification_state(VerificationState::Done);
    assert_eq!(
        fake.verification_state().await.expect("state"),
        VerificationState::Done
    );
}

#[tokio::test]
async fn a_scripted_failure_fires_once_or_until_cleared() {
    let fake = client();
    fake.sign_in_with_oauth().await.expect("sign in");

    fake.fail_next(Operation::SendMessage, "offline");
    let scripted = FakeError::Scripted {
        operation: Operation::SendMessage,
        message: "offline".into(),
    };
    assert_eq!(
        fake.send_message(ROOM, "a").await.expect_err("fails once"),
        scripted
    );
    fake.send_message(ROOM, "b").await.expect("then works");
    let items = fake.open_timeline(ROOM).await.expect("timeline");
    assert_eq!(
        bodies(&items),
        vec!["b".to_owned()],
        "the failed send left nothing"
    );

    fake.fail_always(Operation::RoomList, "down");
    assert!(fake.room_list().await.is_err());
    assert!(fake.room_list().await.is_err());
    fake.clear_failures();
    assert!(fake.room_list().await.is_ok());
}

#[tokio::test]
async fn a_failed_sign_out_still_ends_the_session() {
    let fake = client();
    fake.sign_in_with_oauth().await.expect("sign in");
    fake.fail_next(Operation::SignOut, "server");
    assert!(fake.sign_out().await.is_err());
    assert!(fake.room_list().await.is_err(), "signed out anyway");
    assert!(fake.restore().await.is_err(), "nothing saved");
}

#[tokio::test]
async fn a_scripted_encryption_status_is_what_the_client_reports() {
    let fake = client();
    fake.sign_in_with_oauth().await.expect("sign in");
    let scripted = EncryptionStatus {
        recovery: RecoveryStatus::Incomplete,
        backup: BackupStatus::Enabled {
            version: Some("7".into()),
        },
        older_history: OlderHistory::Unavailable,
    };
    fake.set_encryption_status(scripted.clone());
    assert_eq!(fake.encryption_status().await.expect("status"), scripted);
}

#[test]
fn debug_names_the_type() {
    let shown = format!("{:?}", client());
    assert!(shown.contains("FakeClient"), "{shown}");
}

const INVITE: &str = "!invite:example.org";

fn invite() -> RoomSummary {
    RoomSummary {
        room_id: INVITE.into(),
        display_name: "Book club".into(),
        membership: Membership::Invited,
        ..room()
    }
}

#[tokio::test]
async fn accepting_an_invite_joins_the_room() {
    let fake = client().with_room(invite(), Vec::new());
    fake.sign_in_with_oauth().await.expect("sign in");

    let joined = fake.accept_invite(INVITE).await.expect("accepted");

    assert_eq!(joined.membership, Membership::Joined);
    let rooms = fake.room_list().await.expect("rooms");
    assert_eq!(
        rooms.iter().find(|room| room.room_id == INVITE),
        Some(&joined)
    );
}

#[tokio::test]
async fn declining_an_invite_drops_the_room() {
    let fake = client().with_room(invite(), Vec::new());
    fake.sign_in_with_oauth().await.expect("sign in");

    fake.decline_invite(INVITE).await.expect("declined");

    let rooms = fake.room_list().await.expect("rooms");
    assert!(rooms.iter().all(|room| room.room_id != INVITE), "{rooms:?}");
    assert_eq!(
        fake.open_timeline(INVITE).await,
        Err(FakeError::UnknownRoom {
            room_id: INVITE.into()
        })
    );
}

#[tokio::test]
async fn answering_an_invite_needs_one_and_can_be_scripted_to_fail() {
    let fake = client().with_room(invite(), Vec::new());
    assert_eq!(
        fake.accept_invite(INVITE).await,
        Err(FakeError::SignedOut {
            operation: Operation::AcceptInvite
        })
    );
    fake.sign_in_with_oauth().await.expect("sign in");
    assert_eq!(
        fake.decline_invite("!nowhere:example.org").await,
        Err(FakeError::UnknownRoom {
            room_id: "!nowhere:example.org".into()
        })
    );
    fake.fail_next(Operation::DeclineInvite, "server said no");

    assert!(matches!(
        fake.decline_invite(INVITE).await,
        Err(FakeError::Scripted { .. })
    ));
    let rooms = fake.room_list().await.expect("rooms");
    assert!(rooms.iter().any(|room| room.room_id == INVITE));
}

const FRIEND: &str = "@bob:example.org";

#[tokio::test]
async fn starting_a_dm_creates_a_joined_encrypted_direct_room() {
    let fake = client();
    fake.sign_in_with_oauth().await.expect("sign in");

    let room_id = fake.start_dm(FRIEND).await.expect("started");

    let rooms = fake.room_list().await.expect("rooms");
    let dm = rooms
        .iter()
        .find(|room| room.room_id == room_id)
        .expect("listed");
    assert_eq!(dm.kind, RoomKind::Direct);
    assert_eq!(dm.membership, Membership::Joined);
    assert!(dm.encrypted);
    assert_eq!(dm.display_name, FRIEND);
    fake.open_timeline(&room_id).await.expect("opens");
}

#[tokio::test]
async fn starting_a_dm_again_reuses_the_room() {
    let fake = client();
    fake.sign_in_with_oauth().await.expect("sign in");
    let first = fake.start_dm(FRIEND).await.expect("started");

    let again = fake.start_dm(&format!(" {FRIEND} ")).await.expect("reused");

    assert_eq!(again, first);
    let rooms = fake.room_list().await.expect("rooms");
    assert_eq!(rooms.iter().filter(|room| room.room_id == first).count(), 1);
}

#[tokio::test]
async fn a_dm_needs_another_valid_user_and_can_be_scripted_to_fail() {
    let fake = client();
    assert_eq!(
        fake.start_dm(FRIEND).await,
        Err(FakeError::SignedOut {
            operation: Operation::StartDm
        })
    );
    fake.sign_in_with_password("@alice:example.org", "hunter2")
        .await
        .expect("sign in");
    assert_eq!(
        fake.start_dm("bob").await,
        Err(FakeError::InvalidUserId {
            user_id: "bob".into()
        })
    );
    assert_eq!(
        fake.start_dm("@alice:example.org").await,
        Err(FakeError::OwnUserId)
    );
    fake.fail_next(Operation::StartDm, "server said no");

    assert!(matches!(
        fake.start_dm(FRIEND).await,
        Err(FakeError::Scripted { .. })
    ));
    let rooms = fake.room_list().await.expect("rooms");
    assert_eq!(rooms, vec![room()]);
}

#[tokio::test]
async fn sync_status_changes_are_read_once_and_a_restart_runs_again() {
    let fake = client();
    fake.sign_in_with_password("@alice:example.org", "hunter2")
        .await
        .expect("sign in");
    assert_eq!(fake.take_sync_status(), None);

    fake.set_sync_status(SyncStatus::Error {
        message: "gone".into(),
    });
    assert_eq!(
        fake.take_sync_status(),
        Some(SyncStatus::Error {
            message: "gone".into()
        })
    );
    assert_eq!(fake.take_sync_status(), None);

    fake.restart_sync().await.expect("restarts");
    assert_eq!(fake.sync_restarts(), 1);
    assert_eq!(fake.take_sync_status(), Some(SyncStatus::Running));
}

#[tokio::test]
async fn a_restart_needs_a_session_and_can_be_scripted_to_fail() {
    let fake = client();
    assert_eq!(
        fake.restart_sync().await,
        Err(FakeError::SignedOut {
            operation: Operation::RestartSync
        })
    );
    fake.sign_in_with_password("@alice:example.org", "hunter2")
        .await
        .expect("sign in");
    fake.fail_next(Operation::RestartSync, "still down");

    assert!(matches!(
        fake.restart_sync().await,
        Err(FakeError::Scripted { .. })
    ));
    assert_eq!(fake.sync_restarts(), 0);
    assert_eq!(fake.take_sync_status(), None);
}

#[tokio::test]
async fn a_stored_file_comes_back_and_an_unknown_one_is_named() {
    let fake = client();
    fake.sign_in_with_oauth().await.expect("sign in");
    fake.set_media("mxc://example.org/photo", vec![7, 8, 9]);
    let size = MediaSize::Square { side: 32 };

    let bytes = fake
        .fetch_media(&Media::plain("mxc://example.org/photo"), size)
        .await
        .expect("stored");

    assert_eq!(bytes, vec![7, 8, 9]);
    assert_eq!(
        fake.fetch_media(&Media::plain("mxc://example.org/other"), size)
            .await,
        Err(FakeError::UnknownMedia {
            key: "mxc://example.org/other".into()
        })
    );
}

#[tokio::test]
async fn a_dm_is_reused_when_it_is_the_only_room() {
    let fake = FakeClient::new().with_account("@alice:example.org", "hunter2");
    fake.sign_in_with_oauth().await.expect("sign in");
    let first = fake.start_dm(FRIEND).await.expect("started");

    let again = fake.start_dm(FRIEND).await.expect("reused");

    assert_eq!(again, first);
    assert_eq!(fake.room_list().await.expect("rooms").len(), 1);
}

#[tokio::test]
async fn an_ended_session_signs_out_forgets_the_save_and_is_reported_once() {
    let fake = client();
    fake.sign_in_with_oauth().await.expect("sign in");
    assert!(!fake.take_session_ended(), "nothing ended yet");

    fake.end_session();

    assert!(fake.take_session_ended());
    assert!(!fake.take_session_ended(), "read once");
    assert_eq!(
        fake.room_list().await.expect_err("signed out"),
        FakeError::SignedOut {
            operation: Operation::RoomList
        }
    );
    assert_eq!(
        fake.restore().await.expect_err("nothing saved"),
        FakeError::NothingToRestore
    );
}
