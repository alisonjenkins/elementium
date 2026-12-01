#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]
//! The call member watch over a client's sync: a membership event wakes it and is then in the
//! store, other state does not wake it, and a room it was not given is not watched.

use std::time::Duration;

use elementium_client::CallMemberWatch;
use futures_util::FutureExt as _;
use matrix_sdk::ruma::events::{AnySyncStateEvent, AnySyncTimelineEvent};
use matrix_sdk::ruma::room_id;
use matrix_sdk::ruma::serde::Raw;
use matrix_sdk::test_utils::mocks::MatrixMockServer;
use matrix_sdk_test::JoinedRoomBuilder;
use serde_json::{Value, json};

const ROOM: &str = "!call:example.org";
const OTHER_ROOM: &str = "!other:example.org";
/// Long enough for a wake that is coming; the sync has already been handled when it is awaited.
const WAKE_WITHIN: Duration = Duration::from_secs(5);

fn state(event_type: &str, state_key: &str, content: &Value) -> Value {
    json!({
        "type": event_type,
        "state_key": state_key,
        "sender": "@alice:example.org",
        "event_id": format!("$ev-{event_type}-{state_key}"),
        "origin_server_ts": 1_700_000_000_000_u64,
        "content": content,
    })
}

fn member(event_type: &str, device: &str) -> Value {
    state(
        event_type,
        &format!("_@alice:example.org_{device}"),
        &json!({"application": "m.call", "call_id": "", "device_id": device}),
    )
}

fn as_state(event: &Value) -> Raw<AnySyncStateEvent> {
    Raw::from_json(serde_json::value::to_raw_value(event).unwrap())
}

fn as_timeline(event: &Value) -> Raw<AnySyncTimelineEvent> {
    Raw::from_json(serde_json::value::to_raw_value(event).unwrap())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_joiner_in_the_timeline_wakes_the_watch_and_is_in_the_store() {
    let server = MatrixMockServer::new().await;
    let client = server.client_builder().build().await;
    server
        .sync_room(
            &client,
            JoinedRoomBuilder::new(room_id!("!call:example.org")),
        )
        .await;
    let watch = CallMemberWatch::start(&client, ROOM);
    assert!(watch.events().await.unwrap().is_empty());
    let debug = format!("{watch:?}");
    assert!(
        debug.starts_with("CallMemberWatch") && debug.contains("!call:example.org"),
        "{debug}"
    );

    let joiner = member("org.matrix.msc3401.call.member", "ALICEDEV");
    server
        .sync_room(
            &client,
            JoinedRoomBuilder::new(room_id!("!call:example.org"))
                .add_timeline_event(as_timeline(&joiner)),
        )
        .await;

    let woke = tokio::time::timeout(WAKE_WITHIN, watch.changed()).await;
    assert_eq!(woke, Ok(true));
    let events = watch.events().await.unwrap();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["type"], "org.matrix.msc3401.call.member");
    assert_eq!(events[0]["content"]["device_id"], "ALICEDEV");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_membership_type_is_read_and_other_state_wakes_nothing() {
    let server = MatrixMockServer::new().await;
    let client = server.client_builder().build().await;
    let watch = CallMemberWatch::start(&client, ROOM);

    server
        .sync_room(
            &client,
            JoinedRoomBuilder::new(room_id!("!call:example.org"))
                .add_state_event(as_state(&state("m.room.topic", "", &json!({"topic": "x"})))),
        )
        .await;
    assert_eq!(
        watch.changed().now_or_never(),
        None,
        "a topic woke the watch"
    );

    server
        .sync_room(
            &client,
            JoinedRoomBuilder::new(room_id!("!call:example.org")).add_state_bulk([
                as_state(&member("org.matrix.msc3401.call.member", "DEVA")),
                as_state(&member("m.call.member", "DEVB")),
                as_state(&member("org.matrix.msc4143.rtc.member", "DEVC")),
                as_state(&member("m.rtc.member", "DEVD")),
            ]),
        )
        .await;
    let woke = tokio::time::timeout(WAKE_WITHIN, watch.changed()).await;
    assert_eq!(woke, Ok(true));
    // The four arrived in one sync, so they are one wake.
    assert_eq!(watch.changed().now_or_never(), None);
    let mut types: Vec<String> = watch
        .events()
        .await
        .unwrap()
        .iter()
        .map(|event| event["type"].as_str().unwrap().to_owned())
        .collect();
    types.sort();
    assert_eq!(
        types,
        [
            "m.call.member",
            "m.rtc.member",
            "org.matrix.msc3401.call.member",
            "org.matrix.msc4143.rtc.member",
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_membership_in_another_room_wakes_nothing() {
    let server = MatrixMockServer::new().await;
    let client = server.client_builder().build().await;
    let watch = CallMemberWatch::start(&client, ROOM);

    server
        .sync_room(
            &client,
            JoinedRoomBuilder::new(room_id!("!other:example.org")).add_state_event(as_state(
                &member("org.matrix.msc3401.call.member", "ALICEDEV"),
            )),
        )
        .await;

    assert_eq!(watch.changed().now_or_never(), None);
    assert!(watch.events().await.unwrap().is_empty());
    let other = CallMemberWatch::start(&client, OTHER_ROOM);
    assert_eq!(other.events().await.unwrap().len(), 1);
}

#[tokio::test]
async fn a_bad_room_id_is_an_error_not_a_panic() {
    let server = MatrixMockServer::new().await;
    let client = server.client_builder().build().await;
    let watch = CallMemberWatch::start(&client, "not a room id");
    assert!(watch.events().await.is_err());
    assert!(!watch.changed().await, "a watch on nothing waits forever");
}
