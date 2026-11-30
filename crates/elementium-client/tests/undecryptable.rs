#![recursion_limit = "256"]
//! An undecryptable event is marked per message, and the same item updates in place when its
//! key arrives.
//!
//! Not covered here: delivering a real room key to the mock server's client. The mock server
//! can sync an `m.room.encrypted` event that no key opens (so the real SDK produces the
//! undecryptable item, below), but producing a matching Megolm session needs a second
//! crypto stack. The "key arrives" step is therefore covered as the mapping of a decrypted
//! item plus the in-place `Set` of the same item id, not as a decryption.

#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

mod common;

use common::{event, event_item, next_batch, text_item};
use elementium_client::{
    Decryption, ItemContent, ListDiff, TimelineHandle, Trust, UtdReason, apply_diffs, map_content,
    map_utd_reason,
};
use matrix_sdk::ruma::{room_id, user_id};
use matrix_sdk::test_utils::mocks::MatrixMockServer;
use matrix_sdk_base::crypto::types::events::UtdCause;
use matrix_sdk_test::{JoinedRoomBuilder, event_factory::EventFactory};
use matrix_sdk_ui::timeline::{EncryptedMessage, MsgLikeContent, TimelineItemContent};

fn utd_content(cause: UtdCause) -> TimelineItemContent {
    TimelineItemContent::MsgLike(MsgLikeContent::unable_to_decrypt(
        EncryptedMessage::MegolmV1AesSha2 {
            sender_key: None,
            device_id: None,
            session_id: "SESSION".into(),
            cause,
        },
    ))
}

#[test]
fn undecryptable_content_is_marked_with_its_reason() {
    let (content, decryption) = map_content(&utd_content(UtdCause::SentBeforeWeJoined), None);
    assert_eq!(
        decryption,
        Decryption::UnableToDecrypt {
            reason: UtdReason::SentBeforeJoined
        }
    );
    assert_eq!(
        content,
        ItemContent::Unsupported {
            event_type: "m.room.encrypted".into()
        }
    );
}

#[test]
fn every_utd_cause_has_its_own_reason() {
    assert_eq!(map_utd_reason(UtdCause::Unknown), UtdReason::MissingKey);
    assert_eq!(
        map_utd_reason(UtdCause::VerificationViolation),
        UtdReason::VerificationViolation
    );
    assert_eq!(
        map_utd_reason(UtdCause::UnsignedDevice),
        UtdReason::UnsignedDevice
    );
    assert_eq!(
        map_utd_reason(UtdCause::UnknownDevice),
        UtdReason::UnknownDevice
    );
    assert_eq!(
        map_utd_reason(UtdCause::HistoricalMessageAndBackupIsDisabled),
        UtdReason::HistoricalNoBackup
    );
    assert_eq!(
        map_utd_reason(UtdCause::WithheldForUnverifiedOrInsecureDevice),
        UtdReason::WithheldUnverifiedDevice
    );
    assert_eq!(
        map_utd_reason(UtdCause::WithheldBySender),
        UtdReason::WithheldBySender
    );
    assert_eq!(
        map_utd_reason(UtdCause::HistoricalMessageAndDeviceIsUnverified),
        UtdReason::HistoricalUnverifiedDevice
    );
    assert_eq!(map_utd_reason(UtdCause::Malformed), UtdReason::Malformed);
}

#[test]
fn decrypted_content_is_marked_decrypted_not_undecryptable() {
    let content = TimelineItemContent::MsgLike(MsgLikeContent::redacted());
    let (_, decryption) = map_content(&content, Some(Trust::Trusted));
    assert_eq!(
        decryption,
        Decryption::Decrypted {
            trust: Trust::Trusted
        }
    );
    let (_, plain) = map_content(&content, None);
    assert_eq!(plain, Decryption::Plain);
}

#[test]
fn key_arrival_updates_the_same_item_and_no_other() {
    let utd = event_item(
        "utd-1",
        ItemContent::Unsupported {
            event_type: "m.room.encrypted".into(),
        },
        Decryption::UnableToDecrypt {
            reason: UtdReason::MissingKey,
        },
    );
    let mut list = vec![text_item("a", "before"), utd, text_item("c", "after")];
    let untouched = (list[0].clone(), list[2].clone());

    let decrypted = event_item(
        "utd-1",
        ItemContent::Text {
            body: "secret".into(),
        },
        Decryption::Decrypted {
            trust: Trust::Trusted,
        },
    );
    apply_diffs(
        &mut list,
        [ListDiff::Set {
            index: 1,
            value: decrypted,
        }],
    )
    .expect("in range");

    assert_eq!(list.len(), 3);
    assert_eq!(list[1].id, "utd-1");
    assert_eq!(
        event(&list[1]).content,
        ItemContent::Text {
            body: "secret".into()
        }
    );
    assert_eq!(
        event(&list[1]).decryption,
        Decryption::Decrypted {
            trust: Trust::Trusted
        }
    );
    assert_eq!((list[0].clone(), list[2].clone()), untouched);
}

#[tokio::test]
async fn synced_undecryptable_event_is_marked_and_its_neighbour_is_not() {
    let server = MatrixMockServer::new().await;
    let client = server.client_builder().build().await;
    let room_id = room_id!("!room:example.org");
    let alice = user_id!("@alice:example.org");
    let f = EventFactory::new().room(room_id).sender(alice);
    let room = server
        .sync_room(
            &client,
            JoinedRoomBuilder::new(room_id)
                .add_state_event(f.room_encryption())
                .add_timeline_event(
                    f.text_msg("hello")
                        .event_id(matrix_sdk::ruma::event_id!("$a")),
                )
                .add_timeline_event(
                    f.encrypted("ciphertext", "senderkey", "DEVICE", "SESSION")
                        .event_id(matrix_sdk::ruma::event_id!("$b")),
                ),
        )
        .await;

    let mut handle = TimelineHandle::open(&room, &elementium_client::CorrelationId::new())
        .await
        .expect("timeline opens");
    let mut items = Vec::new();
    while !items.iter().any(is_utd) {
        let batch = next_batch(&mut handle.updates).await;
        apply_diffs(&mut items, batch).expect("diffs fit");
    }

    let events: Vec<_> = items
        .iter()
        .filter_map(|item| match &item.body {
            elementium_client::ItemBody::Event(event) => Some(event),
            _ => None,
        })
        .collect();
    assert_eq!(
        events.len(),
        2,
        "one text and one undecryptable: {events:?}"
    );
    assert!(matches!(
        events[0].decryption,
        Decryption::Plain | Decryption::Decrypted { .. }
    ));
    assert!(matches!(
        events[1].decryption,
        Decryption::UnableToDecrypt { .. }
    ));
}

fn is_utd(item: &elementium_client::TimelineItem) -> bool {
    matches!(
        &item.body,
        elementium_client::ItemBody::Event(event)
            if matches!(event.decryption, Decryption::UnableToDecrypt { .. })
    )
}
