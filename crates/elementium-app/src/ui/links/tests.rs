#![allow(clippy::expect_used, clippy::indexing_slicing)]

use super::*;

fn text(t: &str) -> Segment {
    Segment::Text(t.to_owned())
}

fn link(t: &str, href: &str) -> Segment {
    Segment::Link {
        text: t.to_owned(),
        href: href.to_owned(),
    }
}

#[test]
fn plain_text_is_one_run() {
    assert_eq!(linkify("lunch at noon?"), vec![text("lunch at noon?")]);
    assert_eq!(linkify(""), Vec::<Segment>::new());
}

#[test]
fn a_web_link_is_split_out_of_the_text() {
    assert_eq!(
        linkify("see https://example.org/a?b=c#d for more"),
        vec![
            text("see "),
            link("https://example.org/a?b=c#d", "https://example.org/a?b=c#d"),
            text(" for more"),
        ]
    );
}

#[test]
fn the_segments_join_back_into_the_body() {
    let body = "a http://x.org, (b https://y.org/c_(d)) www.z.org. mailto:me@z.org!";
    let joined: String = linkify(body)
        .into_iter()
        .map(|segment| match segment {
            Segment::Text(t) | Segment::Link { text: t, .. } => t,
        })
        .collect();
    assert_eq!(joined, body);
}

#[test]
fn sentence_punctuation_stays_outside_the_link() {
    assert_eq!(
        linkify("go to https://example.org."),
        vec![
            text("go to "),
            link("https://example.org", "https://example.org"),
            text(".")
        ]
    );
    assert_eq!(
        linkify("(https://example.org)"),
        vec![
            text("("),
            link("https://example.org", "https://example.org"),
            text(")")
        ]
    );
    assert_eq!(
        linkify("https://en.wikipedia.org/wiki/Rust_(language)"),
        vec![link(
            "https://en.wikipedia.org/wiki/Rust_(language)",
            "https://en.wikipedia.org/wiki/Rust_(language)"
        )]
    );
}

#[test]
fn a_bare_www_host_opens_over_https() {
    assert_eq!(
        linkify("www.example.org"),
        vec![link("www.example.org", "https://www.example.org")]
    );
}

#[test]
fn mail_and_matrix_links_are_links() {
    assert_eq!(
        linkify("mailto:a@b.org"),
        vec![link("mailto:a@b.org", "mailto:a@b.org")]
    );
    assert_eq!(
        linkify("matrix:roomid/abc:b.org"),
        vec![link("matrix:roomid/abc:b.org", "matrix:roomid/abc:b.org")]
    );
}

#[test]
fn unsafe_schemes_stay_text() {
    for body in [
        "javascript:alert(1)",
        "file:///etc/passwd",
        "data:text/html,hi",
        "https://",
    ] {
        assert!(
            linkify(body)
                .iter()
                .all(|segment| matches!(segment, Segment::Text(_))),
            "{body} became a link"
        );
        assert_eq!(classify(body), None, "{body} classified");
    }
}

#[test]
fn a_web_link_goes_to_the_browser() {
    assert_eq!(
        classify("https://example.org"),
        Some(LinkTarget::Web("https://example.org".to_owned()))
    );
    // A link to a person: the browser's matrix.to page offers the clients.
    assert_eq!(
        classify("https://matrix.to/#/@a:b.org"),
        Some(LinkTarget::Web("https://matrix.to/#/@a:b.org".to_owned()))
    );
}

#[test]
fn a_matrix_to_message_link_names_its_room_event_and_servers() {
    assert_eq!(
        classify("https://matrix.to/#/!abc:b.org/$ev1?via=b.org&via=c.org"),
        Some(LinkTarget::Message {
            room: RoomRef::Id("!abc:b.org".to_owned()),
            event_id: "$ev1".to_owned(),
            via: vec!["b.org".to_owned(), "c.org".to_owned()],
        })
    );
    assert_eq!(
        classify("https://matrix.to/#/%21abc%3Ab.org/%24ev1"),
        Some(LinkTarget::Message {
            room: RoomRef::Id("!abc:b.org".to_owned()),
            event_id: "$ev1".to_owned(),
            via: vec![],
        })
    );
    assert_eq!(
        classify("https://matrix.to/#/#lounge:b.org"),
        Some(LinkTarget::Room {
            room: RoomRef::Alias("#lounge:b.org".to_owned()),
            via: vec![],
        })
    );
}

#[test]
fn a_matrix_uri_names_its_room_and_event() {
    assert_eq!(
        classify("matrix:roomid/abc:b.org/e/ev1?via=b.org"),
        Some(LinkTarget::Message {
            room: RoomRef::Id("!abc:b.org".to_owned()),
            event_id: "$ev1".to_owned(),
            via: vec!["b.org".to_owned()],
        })
    );
    assert_eq!(
        classify("matrix:r/lounge:b.org"),
        Some(LinkTarget::Room {
            room: RoomRef::Alias("#lounge:b.org".to_owned()),
            via: vec![],
        })
    );
    // A person, or a shape Photon does not know, is a link to the outside.
    assert_eq!(
        classify("matrix:u/a:b.org"),
        Some(LinkTarget::Web("matrix:u/a:b.org".to_owned()))
    );
}

#[test]
fn a_permalink_reads_back_as_the_same_message() {
    let link = permalink("!abc:b.org", "$ev/1+x", &["b.org".to_owned()]);
    assert_eq!(link, "https://matrix.to/#/!abc:b.org/$ev%2F1+x?via=b.org");
    assert_eq!(
        classify(&link),
        Some(LinkTarget::Message {
            room: RoomRef::Id("!abc:b.org".to_owned()),
            event_id: "$ev/1+x".to_owned(),
            via: vec!["b.org".to_owned()],
        })
    );
}

#[test]
fn a_room_id_names_its_server_unless_it_is_version_12() {
    assert_eq!(server_of("!abc:b.org"), Some("b.org"));
    assert_eq!(server_of("!abcdef"), None);
}
