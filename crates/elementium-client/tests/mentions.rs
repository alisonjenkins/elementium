//! The content of a message that mentions people: the name in the body, a `matrix.to` link in
//! the formatted body, and the user ids in `m.mentions`.
#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::unwrap_used
)]

use elementium_client::{Mention, mention_content};
use serde_json::{Value, json};

fn content(body: &str, mentions: &[Mention]) -> Value {
    serde_json::to_value(mention_content(body, mentions)).unwrap()
}

fn mention(user_id: &str, body: &str, name: &str) -> Mention {
    let start = body.find(name).unwrap();
    Mention {
        user_id: user_id.to_owned(),
        start,
        end: start + name.len(),
    }
}

#[test]
fn a_message_without_mentions_is_plain_text_with_empty_mentions() {
    let sent = content("hello there", &[]);
    assert_eq!(sent["msgtype"], "m.text");
    assert_eq!(sent["body"], "hello there");
    assert!(sent.get("formatted_body").is_none(), "{sent}");
    assert_eq!(sent["m.mentions"], json!({}));
}

#[test]
fn a_mention_links_the_name_and_lists_the_user() {
    let body = "hi Alice Smith, look";
    let sent = content(body, &[mention("@alice:example.org", body, "Alice Smith")]);
    assert_eq!(sent["body"], body);
    assert_eq!(sent["format"], "org.matrix.custom.html");
    let html = sent["formatted_body"].as_str().unwrap();
    assert!(
        html.starts_with("hi <a href=\"https://matrix.to/#/")
            && html.contains("example.org\">Alice Smith</a>, look"),
        "{html}"
    );
    assert_eq!(
        sent["m.mentions"],
        json!({ "user_ids": ["@alice:example.org"] })
    );
}

#[test]
fn the_rest_of_the_text_is_escaped_with_line_breaks() {
    let body = "<b>&\"x'\nBob";
    let sent = content(body, &[mention("@bob:example.org", body, "Bob")]);
    let html = sent["formatted_body"].as_str().unwrap();
    assert!(
        html.starts_with("&lt;b&gt;&amp;&quot;x&#39;<br><a href="),
        "{html}"
    );
}

#[test]
fn several_mentions_keep_body_order_and_each_user_once() {
    let body = "Bob and Alice and Bob";
    let alice = mention("@alice:example.org", body, "Alice");
    let first_bob = mention("@bob:example.org", body, "Bob");
    let last_bob = Mention {
        user_id: "@bob:example.org".to_owned(),
        start: body.rfind("Bob").unwrap(),
        end: body.len(),
    };
    let sent = content(body, &[alice, last_bob, first_bob]);
    let html = sent["formatted_body"].as_str().unwrap();
    assert_eq!(html.matches("<a href=").count(), 3, "{html}");
    assert!(html.ends_with(">Bob</a>"), "{html}");
    let mut ids: Vec<&str> = sent["m.mentions"]["user_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| id.as_str().unwrap())
        .collect();
    ids.sort_unstable();
    assert_eq!(ids, ["@alice:example.org", "@bob:example.org"]);
}

#[test]
fn bad_mentions_stay_plain_text() {
    let body = "hi Alice";
    let not_a_user = Mention {
        user_id: "alice".to_owned(),
        start: 3,
        end: 8,
    };
    let past_the_end = Mention {
        user_id: "@alice:example.org".to_owned(),
        start: 3,
        end: 99,
    };
    let empty = Mention {
        user_id: "@alice:example.org".to_owned(),
        start: 3,
        end: 3,
    };
    let sent = content(body, &[not_a_user, past_the_end, empty]);
    assert!(sent.get("formatted_body").is_none(), "{sent}");
    assert_eq!(sent["m.mentions"], json!({}));
}

#[test]
fn overlapping_mentions_keep_the_first() {
    let body = "hi Alice Smith";
    let whole = mention("@alice:example.org", body, "Alice Smith");
    let inner = mention("@smith:example.org", body, "Smith");
    let sent = content(body, &[inner, whole]);
    assert_eq!(
        sent["m.mentions"],
        json!({ "user_ids": ["@alice:example.org"] })
    );
}

#[test]
fn a_range_inside_a_character_stays_plain_text() {
    let body = "hé";
    let split = Mention {
        user_id: "@e:example.org".to_owned(),
        start: 1,
        end: 2,
    };
    let sent = content(body, &[split]);
    assert!(sent.get("formatted_body").is_none(), "{sent}");
}
