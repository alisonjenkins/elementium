//! The open room's items stay in step with its timeline when the room is opened again: batches
//! from the timeline it had before are dropped until the new one's first `Reset`.
#![cfg(not(target_arch = "wasm32"))]
#![allow(clippy::expect_used)]

use elementium_app::client_bridge::TimelineState;
use elementium_client::{ItemBody, ListDiff, TimelineItem};

fn item(id: &str) -> TimelineItem {
    TimelineItem {
        id: id.to_owned(),
        body: ItemBody::ReadMarker,
    }
}

fn ids(state: &TimelineState) -> Vec<&str> {
    state.items.iter().map(|item| item.id.as_str()).collect()
}

#[test]
fn a_batch_from_the_old_timeline_before_the_reset_is_dropped_not_an_error() {
    // The room was just opened again: its items are empty, and the old timeline still has a
    // change to an item 40 rows down in flight.
    let mut state = TimelineState::default();

    let applied = state.apply(vec![ListDiff::Set {
        index: 40,
        value: item("old"),
    }]);

    assert!(applied.is_ok());
    assert!(state.items.is_empty());
    assert!(state.error.is_none());
}

#[test]
fn the_reset_starts_the_list_and_later_batches_apply() {
    let mut state = TimelineState::default();

    state
        .apply(vec![ListDiff::Reset {
            values: vec![item("a"), item("b")],
        }])
        .expect("fits");
    state
        .apply(vec![ListDiff::PushBack { value: item("c") }])
        .expect("fits");

    assert_eq!(ids(&state), ["a", "b", "c"]);
}

#[test]
fn a_batch_that_does_not_fit_after_the_reset_is_still_an_error() {
    let mut state = TimelineState::default();
    state
        .apply(vec![ListDiff::Reset { values: Vec::new() }])
        .expect("fits");

    assert!(state.apply(vec![ListDiff::Remove { index: 3 }]).is_err());
}

#[test]
fn a_reset_clears_an_earlier_failure() {
    let mut state = TimelineState {
        error: Some(elementium_app::client_port::ClientPortError::NotSignedIn),
        synced: true,
        ..TimelineState::default()
    };

    state
        .apply(vec![ListDiff::Reset {
            values: vec![item("a")],
        }])
        .expect("fits");

    assert!(state.error.is_none());
}
