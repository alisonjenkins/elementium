//! Counting the people in a room's call and the hint text for the count.

use elementium_app::call::presence::{CallPresence, hint_text, people};
use elementium_platform::call_media::ParticipantId;

fn id(user: &str, device: &str) -> ParticipantId {
    ParticipantId {
        user_id: user.to_owned(),
        device_id: device.to_owned(),
    }
}

#[test]
fn a_person_with_two_devices_counts_once() {
    let devices = [
        id("@amy:example.test", "A1"),
        id("@amy:example.test", "A2"),
        id("@bob:example.test", "B1"),
    ];
    assert_eq!(people(&devices), 2);
    assert_eq!(people(&[]), 0);
}

#[test]
fn the_hint_says_how_many_are_in_the_call() {
    let keys = Some("Ctrl+Shift+H");
    assert_eq!(hint_text(0, keys), "Ctrl+Shift+H to start a call");
    assert_eq!(
        hint_text(1, keys),
        "Call in progress \u{b7} 1 person \u{2014} Ctrl+Shift+H to join"
    );
    assert_eq!(
        hint_text(3, keys),
        "Call in progress \u{b7} 3 people \u{2014} Ctrl+Shift+H to join"
    );
}

#[test]
fn the_hint_names_no_chord_when_the_call_shortcut_is_unbound() {
    assert_eq!(hint_text(0, None), "No call yet");
    assert_eq!(hint_text(2, None), "Call in progress \u{b7} 2 people");
}

#[test]
fn presence_counts_only_for_its_own_room() {
    let presence = CallPresence {
        room_id: Some("!a:example.test".to_owned()),
        people: 2,
    };
    assert_eq!(presence.people_in("!a:example.test"), 2);
    assert_eq!(presence.people_in("!b:example.test"), 0);
    assert_eq!(CallPresence::default().people_in("!a:example.test"), 0);
}
