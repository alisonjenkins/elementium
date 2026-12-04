//! Helpers shared by the timeline tests.
#![allow(dead_code, clippy::expect_used, clippy::panic)]

use std::time::Duration;

use elementium_client::{
    Decryption, EventItem, ItemBody, ItemContent, ListDiff, ListUpdates, TimelineItem,
};

pub fn text_item(id: &str, body: &str) -> TimelineItem {
    event_item(
        id,
        ItemContent::Text { body: body.into() },
        Decryption::Plain,
    )
}

pub fn event_item(id: &str, content: ItemContent, decryption: Decryption) -> TimelineItem {
    TimelineItem {
        id: id.into(),
        body: ItemBody::Event(Box::new(EventItem {
            event_ref: elementium_client::EventRef::Remote {
                event_id: format!("${id}"),
            },
            sender: elementium_client::Sender {
                avatar: None,
                user_id: "@alice:example.org".into(),
                display_name: Some("Alice".into()),
            },
            timestamp_ms: 1,
            content,
            decryption,
            send_state: None,
            thread_root: None,
            thread_replies: 0,
            in_reply_to: None,
            reactions: Vec::new(),
            edited: false,
            highlighted: false,
        })),
    }
}

/// Wait for the next batch; the pump task runs on the test runtime.
pub async fn next_batch<T>(updates: &mut ListUpdates<T>) -> Vec<ListDiff<T>> {
    for _ in 0..500 {
        if let Some(batch) = updates.try_next() {
            return batch;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("no timeline batch within 5 s");
}

pub fn event(item: &TimelineItem) -> &EventItem {
    match &item.body {
        ItemBody::Event(event) => event,
        other => panic!("expected an event item, got {other:?}"),
    }
}
