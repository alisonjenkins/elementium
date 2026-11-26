#![recursion_limit = "256"]
#![allow(clippy::panic)]
//! Room-summary and sync-state mapping.
//!
//! Not covered: the live room list over sliding sync, which the mock server does not serve.
//! `SyncHandle::room_list` is exercised by the quickstart check against a real homeserver.

use std::sync::Arc;

use elementium_client::{
    Membership, RoomSummary, SyncStatus, UnreadCounts, map_membership, map_sync_state,
};
use matrix_sdk::RoomState;
use matrix_sdk_ui::sync_service::{Error, State};

#[test]
fn every_room_state_maps_to_a_membership() {
    assert_eq!(map_membership(RoomState::Joined), Membership::Joined);
    assert_eq!(map_membership(RoomState::Invited), Membership::Invited);
    assert_eq!(map_membership(RoomState::Knocked), Membership::Invited);
    assert_eq!(map_membership(RoomState::Left), Membership::Left);
    assert_eq!(map_membership(RoomState::Banned), Membership::Left);
}

#[test]
fn summary_carries_every_field() {
    let summary = RoomSummary::from_parts(
        "!r:example.org",
        Some("Team".into()),
        true,
        UnreadCounts {
            notifications: 4,
            highlights: 2,
        },
        RoomState::Joined,
    );
    assert_eq!(
        summary,
        RoomSummary {
            room_id: "!r:example.org".into(),
            display_name: "Team".into(),
            encrypted: true,
            unread: UnreadCounts {
                notifications: 4,
                highlights: 2
            },
            membership: Membership::Joined,
        }
    );
}

#[test]
fn unnamed_room_shows_its_id() {
    let summary = RoomSummary::from_parts(
        "!r:example.org",
        None,
        false,
        UnreadCounts::default(),
        RoomState::Invited,
    );
    assert_eq!(summary.display_name, "!r:example.org");
    assert_eq!(summary.membership, Membership::Invited);
    assert!(!summary.encrypted);
}

#[test]
fn sync_states_map_to_our_status() {
    assert_eq!(map_sync_state(&State::Idle), SyncStatus::Idle);
    assert_eq!(map_sync_state(&State::Running), SyncStatus::Running);
    assert_eq!(map_sync_state(&State::Terminated), SyncStatus::Idle);
    assert_eq!(map_sync_state(&State::Offline), SyncStatus::Offline);
    let SyncStatus::Error { message } = map_sync_state(&State::Error(Arc::new(Error::Supervisor)))
    else {
        panic!("an SDK error must map to Error");
    };
    assert!(message.contains("supervisor"), "{message}");
}
