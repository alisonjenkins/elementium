#![allow(
    clippy::indexing_slicing,
    clippy::string_slice,
    reason = "a test panicking on a bad index is a failing test"
)]

use super::*;

fn member(user_id: &str, name: Option<&str>) -> RoomMember {
    RoomMember {
        user_id: user_id.to_owned(),
        display_name: name.map(ToOwned::to_owned),
        avatar: None,
    }
}

fn candidate(user_id: &str, name: &str) -> Candidate {
    Candidate {
        user_id: user_id.to_owned(),
        name: name.to_owned(),
        avatar: None,
    }
}

fn names(found: &[Candidate]) -> Vec<&str> {
    found.iter().map(|c| c.name.as_str()).collect()
}

#[test]
fn an_at_opens_a_query_up_to_the_caret() {
    assert_eq!(
        mention_query("hi @al", 6),
        Some(MentionQuery {
            start: 3,
            end: 6,
            text: "al".to_owned()
        })
    );
    assert_eq!(mention_query("@", 1).map(|q| q.text), Some(String::new()));
    // Only what is before the caret counts.
    assert_eq!(
        mention_query("@alice and", 3).map(|q| q.text),
        Some("al".to_owned())
    );
    assert_eq!(mention_query("(@bo", 4).map(|q| q.start), Some(1));
}

#[test]
fn an_at_inside_a_word_or_before_a_space_is_no_query() {
    assert_eq!(mention_query("mail me@home", 12), None);
    assert_eq!(mention_query("@alice smith", 12), None);
    assert_eq!(mention_query("hello", 5), None);
    assert_eq!(mention_query("hi @al", 99), None);
    let long = format!("@{}", "a".repeat(MAX_QUERY + 1));
    assert_eq!(mention_query(&long, long.len()), None);
}

#[test]
fn matches_rank_name_starts_then_word_starts_then_ids() {
    let members = [
        candidate("@zed:example.org", "Bob Alder"),
        candidate("@al:example.org", "Zara"),
        candidate("@x:example.org", "alice"),
        candidate("@y:example.org", "Hal"),
        candidate("@w:example.org", "Albert"),
    ];
    assert_eq!(
        names(&matching(&members, "Al")),
        ["Albert", "alice", "Bob Alder", "Zara", "Hal"]
    );
    assert_eq!(names(&matching(&members, "nobody")), Vec::<&str>::new());
    assert_eq!(
        names(&matching(&members, "example")),
        Vec::<&str>::new(),
        "the server part of an id matches nobody"
    );
    assert_eq!(matching(&members, "").len(), members.len());
}

#[test]
fn matches_stop_at_the_row_limit() {
    let members: Vec<Candidate> = (0..20)
        .map(|n| candidate(&format!("@p{n}:example.org"), &format!("Person {n:02}")))
        .collect();
    let found = matching(&members, "p");
    assert_eq!(found.len(), MAX_ROWS);
    assert_eq!(found[0].name, "Person 00");
}

#[test]
fn candidates_leave_out_self_and_name_everyone_once() {
    let members = [
        member("@me:example.org", Some("Me")),
        member("@a:example.org", Some("Sam")),
        member("@b:example.org", Some("Sam")),
        member("@c:example.org", Some("Chris")),
        member("@d:example.org", None),
        member("@e:example.org", Some("  ")),
    ];
    let found = candidates(&members, Some("@me:example.org"));
    assert_eq!(
        names(&found),
        [
            "@a:example.org",
            "@b:example.org",
            "Chris",
            "@d:example.org",
            "@e:example.org"
        ]
    );
}

#[test]
fn mentions_are_found_where_picked_names_still_stand() {
    let picked = [
        candidate("@alice:example.org", "Alice"),
        candidate("@as:example.org", "Alice Smith"),
    ];
    let body = "Alice Smith and Alice, not Alicent";
    let found = mentions_in(body, &picked);
    let spans: Vec<(&str, &str)> = found
        .iter()
        .map(|m| (m.user_id.as_str(), &body[m.start..m.end]))
        .collect();
    assert_eq!(
        spans,
        [
            ("@as:example.org", "Alice Smith"),
            ("@alice:example.org", "Alice")
        ]
    );
    assert!(mentions_in("Alic was edited", &picked).is_empty());
}

#[test]
fn the_draft_only_answers_for_its_room() {
    let draft = MentionDraft {
        room_id: Some("!a:example.org".to_owned()),
        picked: vec![candidate("@b:example.org", "Bob")],
    };
    assert_eq!(draft.mentions_in("!a:example.org", "hi Bob").len(), 1);
    assert!(draft.mentions_in("!other:example.org", "hi Bob").is_empty());
}

#[test]
fn the_highlight_wraps_round() {
    let mut picker = MentionPicker {
        query: mention_query("@", 1),
        results: vec![candidate("@a:x", "A"), candidate("@b:x", "B")],
        ..MentionPicker::default()
    };
    picker.step(-1);
    assert_eq!(picker.selected, 1);
    picker.step(1);
    assert_eq!(picker.selected, 0);
    assert_eq!(picker.highlighted().map(|c| c.name.as_str()), Some("A"));
    picker.dismissed = Some(0);
    assert!(!picker.is_open());
}

#[test]
fn only_an_open_list_wants_its_pictures() {
    let mut picker = MentionPicker {
        query: mention_query("@", 1),
        results: vec![
            Candidate {
                avatar: Some("mxc://x/a".to_owned()),
                ..candidate("@a:x", "A")
            },
            candidate("@b:x", "B"),
        ],
        ..MentionPicker::default()
    };
    let keys: Vec<String> = picker
        .shown_avatars()
        .iter()
        .map(|media| media.key().to_owned())
        .collect();
    assert_eq!(keys, ["mxc://x/a"]);
    picker.dismissed = Some(0);
    assert!(picker.shown_avatars().is_empty());
}

#[test]
fn candidates_keep_their_pictures() {
    let members = [RoomMember {
        avatar: Some("mxc://x/a".to_owned()),
        ..member("@a:x", Some("A"))
    }];
    assert_eq!(
        candidates(&members, None)[0].avatar.as_deref(),
        Some("mxc://x/a")
    );
}
