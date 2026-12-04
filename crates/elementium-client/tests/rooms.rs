#![recursion_limit = "256"]
#![allow(clippy::panic, clippy::expect_used)]
//! Room-summary and sync-state mapping.
//!
//! Not covered: the live room list over sliding sync, which the mock server does not serve.
//! `SyncHandle::room_list` is exercised by the quickstart check against a real homeserver.

use std::sync::Arc;
use std::time::Duration;

use elementium_client::{
    ClientCounts, CorrelationId, ListMirror, Membership, RoomKind, RoomSummary, ServerCounts,
    SyncHandle, SyncStatus, UnreadCounts, map_membership, map_sync_state,
};
use matrix_sdk::RoomState;
use matrix_sdk::ruma::room_id;
use matrix_sdk::test_utils::mocks::MatrixMockServer;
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
            messages: 6,
            notifications: 4,
            highlights: 2,
        },
        RoomState::Joined,
    );
    assert_eq!(
        summary,
        RoomSummary {
            call: Vec::new(),
            avatar: None,
            room_id: "!r:example.org".into(),
            display_name: "Team".into(),
            encrypted: true,
            unread: UnreadCounts {
                messages: 6,
                notifications: 4,
                highlights: 2
            },
            membership: Membership::Joined,
            kind: RoomKind::Room,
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

async fn until(handle: &SyncHandle, wanted: fn(&SyncStatus) -> bool) -> SyncStatus {
    let mut changes = handle.status_receiver();
    let found = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let status = changes.borrow_and_update().clone();
            if wanted(&status) {
                return status;
            }
            changes.changed().await.expect("the status task is alive");
        }
    })
    .await;
    found.unwrap_or_else(|_| panic!("status never matched; last was {:?}", handle.status()))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn status_follows_start_and_stop() {
    let server = MatrixMockServer::new().await;
    let client = server.client_builder().build().await;
    let handle = SyncHandle::new(client, &CorrelationId::new())
        .await
        .expect("builds");
    assert_eq!(handle.status(), SyncStatus::Idle);

    handle.start().await;
    until(&handle, |status| *status != SyncStatus::Idle).await;

    handle.stop().await;
    until(&handle, |status| *status == SyncStatus::Idle).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn debug_names_the_session_and_the_status() {
    let server = MatrixMockServer::new().await;
    let client = server.client_builder().build().await;
    let id = CorrelationId::new();
    let handle = SyncHandle::new(client, &id).await.expect("builds");
    let shown = format!("{handle:?}");
    assert!(shown.contains("SyncHandle"), "{shown}");
    assert!(shown.contains(&id.to_string()), "{shown}");
    assert!(shown.contains("Idle"), "{shown}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn room_list_publishes_the_joined_rooms() {
    let server = MatrixMockServer::new().await;
    let client = server.client_builder().build().await;
    server
        .sync_joined_room(&client, room_id!("!room:example.org"))
        .await;
    let handle = SyncHandle::new(client, &CorrelationId::new())
        .await
        .expect("builds");
    let mut list = handle.room_list().await.expect("opens");
    let mut mirror = ListMirror::default();
    for _ in 0..500 {
        mirror.sync(&mut list.updates).expect("fits");
        if !mirror.items().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let ids: Vec<&str> = mirror.items().iter().map(|r| r.room_id.as_str()).collect();
    assert_eq!(ids, vec!["!room:example.org"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn subscribing_a_room_asks_the_server_for_its_timeline() {
    use matrix_sdk::ruma::api::client::sync::sync_events::msc4186 as v5;

    let server = MatrixMockServer::new().await;
    server
        .mock_versions()
        .with_simplified_sliding_sync()
        .ok()
        .mount()
        .await;
    server
        .mock_sliding_sync()
        .ok(v5::Response::new("0".to_owned()))
        .mount()
        .await;
    let client = server.client_builder().build().await;
    let handle = SyncHandle::new(client, &CorrelationId::new())
        .await
        .expect("builds");
    handle.start().await;
    let room = room_id!("!open:example.org");
    handle
        .subscribe_room(room.as_str())
        .await
        .expect("subscribes");

    // The mock answers at once, so the request log grows fast: scan each request only once.
    let mut subscribed = false;
    let mut scanned = 0;
    for _ in 0..40 {
        let requests = server
            .server()
            .received_requests()
            .await
            .expect("requests are recorded");
        subscribed = requests.iter().skip(scanned).any(|request| {
            serde_json::from_slice::<serde_json::Value>(&request.body)
                .ok()
                .and_then(|body| body.get("room_subscriptions")?.get(room.as_str()).cloned())
                .is_some()
        });
        scanned = requests.len();
        if subscribed {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    handle.stop().await;
    assert!(
        subscribed,
        "no sliding sync request subscribed to the open room"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_space_lists_its_children_and_skips_removed_ones() {
    use matrix_sdk::ruma::events::space::child::SpaceChildEventContent;
    use matrix_sdk::ruma::{RoomVersionId, owned_server_name, user_id};
    use matrix_sdk_test::JoinedRoomBuilder;
    use matrix_sdk_test::event_factory::EventFactory;

    let server = MatrixMockServer::new().await;
    let client = server.client_builder().build().await;
    let space = room_id!("!space:example.org");
    let factory = EventFactory::new()
        .room(space)
        .sender(user_id!("@owner:example.org"));
    let child = |id: &str, via: Vec<_>| {
        factory
            .event(SpaceChildEventContent::new(via))
            .state_key(id)
    };
    let room = server
        .sync_room(
            &client,
            JoinedRoomBuilder::new(space)
                .add_state_event(
                    factory
                        .create(user_id!("@owner:example.org"), RoomVersionId::V11)
                        .with_space_type(),
                )
                .add_state_event(child(
                    "!kept:example.org",
                    vec![owned_server_name!("example.org")],
                ))
                // An empty `via` removes the child (spec, `m.space.child`).
                .add_state_event(child("!removed:example.org", vec![])),
        )
        .await;

    let summary = RoomSummary::from_room(&room).await;
    assert_eq!(
        summary.kind,
        RoomKind::Space {
            children: vec!["!kept:example.org".to_owned()]
        }
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_invited_space_lists_the_children_in_its_invite() {
    use matrix_sdk::ruma::events::AnyStrippedStateEvent;
    use matrix_sdk::ruma::serde::Raw;
    use matrix_sdk_test::InvitedRoomBuilder;
    use serde_json::{Value, json};

    let stripped = |event: Value| -> Raw<AnyStrippedStateEvent> {
        Raw::from_json(serde_json::value::to_raw_value(&event).expect("json"))
    };
    let child = |id: &str, via: Value| {
        stripped(json!({
            "type": "m.space.child",
            "state_key": id,
            "sender": "@owner:example.org",
            "content": { "via": via },
        }))
    };
    let server = MatrixMockServer::new().await;
    let client = server.client_builder().build().await;
    let space = room_id!("!invited-space:example.org");
    let room = server
        .sync_room(
            &client,
            InvitedRoomBuilder::new(space)
                .add_state_event(stripped(json!({
                    "type": "m.room.create",
                    "state_key": "",
                    "sender": "@owner:example.org",
                    "content": { "type": "m.space", "room_version": "11" },
                })))
                .add_state_event(child("!kept:example.org", json!(["example.org"])))
                .add_state_event(child("!removed:example.org", json!([]))),
        )
        .await;

    let summary = RoomSummary::from_room(&room).await;
    assert_eq!(
        summary.kind,
        RoomKind::Space {
            children: vec!["!kept:example.org".to_owned()]
        }
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_space_in_m_direct_does_not_borrow_a_members_picture() {
    use matrix_sdk::ruma::{RoomVersionId, mxc_uri, user_id};
    use matrix_sdk_test::JoinedRoomBuilder;
    use matrix_sdk_test::event_factory::EventFactory;

    let server = MatrixMockServer::new().await;
    let client = server.client_builder().build().await;
    let space = room_id!("!direct-space:example.org");
    let friend = user_id!("@friend:example.org");
    let factory = EventFactory::new().room(space).sender(friend);
    let room = server
        .sync_room(
            &client,
            JoinedRoomBuilder::new(space)
                .add_state_event(factory.create(friend, RoomVersionId::V11).with_space_type())
                .add_state_event(
                    factory
                        .member(friend)
                        .avatar_url(mxc_uri!("mxc://example.org/friend")),
                ),
        )
        .await;
    server
        .mock_sync()
        .ok_and_run(&client, |builder| {
            builder.add_global_account_data(EventFactory::new().direct().add_user(friend, space));
        })
        .await;

    let summary = RoomSummary::from_room(&room).await;
    assert!(
        matches!(summary.kind, RoomKind::Space { .. }),
        "{summary:?}"
    );
    assert_eq!(summary.avatar, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_room_in_m_direct_is_a_direct_message() {
    use matrix_sdk::ruma::user_id;
    use matrix_sdk_test::event_factory::EventFactory;

    let server = MatrixMockServer::new().await;
    let client = server.client_builder().build().await;
    let dm = room_id!("!dm:example.org");
    let plain = room_id!("!plain:example.org");
    let dm_room = server.sync_joined_room(&client, dm).await;
    let plain_room = server.sync_joined_room(&client, plain).await;
    server
        .mock_sync()
        .ok_and_run(&client, |builder| {
            builder.add_global_account_data(
                EventFactory::new()
                    .direct()
                    .add_user(user_id!("@friend:example.org"), dm),
            );
        })
        .await;

    assert_eq!(
        RoomSummary::from_room(&dm_room).await.kind,
        RoomKind::Direct
    );
    assert_eq!(
        RoomSummary::from_room(&plain_room).await.kind,
        RoomKind::Room
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_room_with_an_avatar_carries_it() {
    use elementium_client::Media;
    use matrix_sdk::ruma::events::room::avatar::RoomAvatarEventContent;
    use matrix_sdk::ruma::{owned_mxc_uri, user_id};
    use matrix_sdk_test::JoinedRoomBuilder;
    use matrix_sdk_test::event_factory::EventFactory;

    let server = MatrixMockServer::new().await;
    let client = server.client_builder().build().await;
    let pictured = room_id!("!pictured:example.org");
    let plain = room_id!("!plain:example.org");
    let mut content = RoomAvatarEventContent::new();
    content.url = Some(owned_mxc_uri!("mxc://example.org/face"));
    let factory = EventFactory::new()
        .room(pictured)
        .sender(user_id!("@owner:example.org"));
    let pictured_room = server
        .sync_room(
            &client,
            JoinedRoomBuilder::new(pictured).add_state_event(factory.event(content).state_key("")),
        )
        .await;
    let plain_room = server.sync_joined_room(&client, plain).await;

    assert_eq!(
        RoomSummary::from_room(&pictured_room).await.avatar,
        Some(Media::plain("mxc://example.org/face"))
    );
    assert_eq!(RoomSummary::from_room(&plain_room).await.avatar, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_direct_message_without_a_picture_shows_the_other_persons() {
    use elementium_client::Media;
    use matrix_sdk::ruma::{mxc_uri, user_id};
    use matrix_sdk_test::JoinedRoomBuilder;
    use matrix_sdk_test::event_factory::EventFactory;

    let server = MatrixMockServer::new().await;
    let client = server.client_builder().build().await;
    let dm = room_id!("!dm:example.org");
    let friend = user_id!("@friend:example.org");
    let factory = EventFactory::new().room(dm).sender(friend);
    let dm_room = server
        .sync_room(
            &client,
            JoinedRoomBuilder::new(dm).add_state_event(
                factory
                    .member(friend)
                    .avatar_url(mxc_uri!("mxc://example.org/friend")),
            ),
        )
        .await;
    server
        .mock_sync()
        .ok_and_run(&client, |builder| {
            builder.add_global_account_data(EventFactory::new().direct().add_user(friend, dm));
        })
        .await;

    assert_eq!(
        RoomSummary::from_room(&dm_room).await.avatar,
        Some(Media::plain("mxc://example.org/friend"))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_room_lists_the_people_in_its_call_once_each() {
    use elementium_client::{CallMember, Media};
    use matrix_sdk::ruma::events::call::member::{
        ActiveFocus, ActiveLivekitFocus, Application, CallApplicationContent,
        CallMemberEventContent, CallMemberStateKey, CallScope, Focus, LivekitFocus,
    };
    use matrix_sdk::ruma::{MilliSecondsSinceUnixEpoch, mxc_uri, user_id};
    use matrix_sdk_test::JoinedRoomBuilder;
    use matrix_sdk_test::event_factory::EventFactory;

    let server = MatrixMockServer::new().await;
    let client = server.client_builder().build().await;
    let room_id = room_id!("!call:example.org");
    let alice = user_id!("@alice:example.org");
    let bob = user_id!("@bob:example.org");
    let factory = EventFactory::new().room(room_id);
    let in_call = |user: &matrix_sdk::ruma::UserId, device: &str| {
        let content = CallMemberEventContent::new(
            Application::Call(CallApplicationContent::new(
                "call".to_owned(),
                CallScope::Room,
            )),
            device.into(),
            ActiveFocus::Livekit(ActiveLivekitFocus::new()),
            vec![Focus::Livekit(LivekitFocus::new(
                "https://lk.example.org".to_owned(),
            ))],
            Some(MilliSecondsSinceUnixEpoch::now()),
            None,
        );
        factory
            .event(content)
            .sender(user)
            .state_key(
                CallMemberStateKey::new(user.to_owned(), Some(format!("{device}_m.call")), false)
                    .as_ref(),
            )
            .server_ts(MilliSecondsSinceUnixEpoch::now())
    };
    let room = server
        .sync_room(
            &client,
            JoinedRoomBuilder::new(room_id)
                .add_state_event(
                    factory
                        .member(alice)
                        .display_name("Alice")
                        .avatar_url(mxc_uri!("mxc://example.org/alice")),
                )
                .add_state_event(factory.member(bob))
                .add_state_event(in_call(alice, "PHONE"))
                .add_state_event(in_call(alice, "LAPTOP"))
                .add_state_event(in_call(bob, "DESK")),
        )
        .await;

    let mut call = RoomSummary::from_room(&room).await.call;
    call.sort_by(|a, b| a.user_id.cmp(&b.user_id));
    assert_eq!(
        call,
        vec![
            CallMember {
                user_id: alice.to_string(),
                display_name: Some("Alice".to_owned()),
                avatar: Some(Media::plain("mxc://example.org/alice")),
            },
            CallMember {
                user_id: bob.to_string(),
                display_name: None,
                avatar: None,
            },
        ]
    );
}

#[test]
fn a_mention_the_server_cannot_see_still_counts() {
    // An encrypted room: the server counts the message but cannot read the mention in it.
    let counts = UnreadCounts::merged(
        ServerCounts {
            notifications: 1,
            highlights: 0,
        },
        ClientCounts {
            messages: 1,
            notifications: 1,
            mentions: 1,
        },
    );
    assert_eq!(
        counts,
        UnreadCounts {
            messages: 1,
            notifications: 1,
            highlights: 1,
        }
    );
}

#[test]
fn the_server_counts_stand_when_the_client_has_not_counted() {
    // Before the client has seen the room's events, only the server's counts are known.
    let counts = UnreadCounts::merged(
        ServerCounts {
            notifications: 3,
            highlights: 1,
        },
        ClientCounts::default(),
    );
    assert_eq!(
        counts,
        UnreadCounts {
            messages: 3,
            notifications: 3,
            highlights: 1,
        }
    );
}

#[test]
fn messages_that_do_not_notify_are_still_unread() {
    // A room set to mentions only: nothing notifies, but there is something new to read.
    let counts = UnreadCounts::merged(
        ServerCounts::default(),
        ClientCounts {
            messages: 5,
            notifications: 0,
            mentions: 0,
        },
    );
    assert_eq!(counts.messages, 5);
    assert_eq!(counts.notifications, 0);
    assert!(counts.is_unread());
    assert!(!UnreadCounts::default().is_unread());
}
