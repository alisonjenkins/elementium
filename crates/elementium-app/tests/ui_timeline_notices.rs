//! Call notifications and membership changes in the timeline: one compact line each, repeats
//! collapsed, long runs of membership changes folded. Pure view-model tests, no Bevy app.
#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use std::collections::HashSet;

use elementium_app::ui::timeline::{self, Folded, RowKind, TimelineRow};
use elementium_client::{
    CallIntent, Decryption, EventItem, EventRef, HistoryVisibility, ItemBody, ItemContent,
    JoinRule, MemberChange, NameChange, RoomChange, SendState, Sender, TimelineItem,
};

const TIME: u64 = 1_700_000_000_000;

fn event(id: &str, from: &str, content: ItemContent) -> TimelineItem {
    TimelineItem {
        id: id.to_owned(),
        body: ItemBody::Event(Box::new(EventItem {
            event_ref: EventRef::Remote {
                event_id: format!("${id}"),
            },
            sender: Sender {
                avatar: None,
                user_id: format!("@{from}:example.org"),
                display_name: Some(from.to_owned()),
            },
            timestamp_ms: TIME,
            content,
            decryption: Decryption::Plain,
            send_state: Some(SendState::Sent),
            thread_root: None,
            thread_replies: 0,
            in_reply_to: None,
            reactions: Vec::new(),
            edited: false,
            highlighted: false,
        })),
    }
}

fn text(id: &str, from: &str, body: &str) -> TimelineItem {
    event(
        id,
        from,
        ItemContent::Text {
            body: body.to_owned(),
        },
    )
}

fn call(id: &str, from: &str, intent: CallIntent) -> TimelineItem {
    event(id, from, ItemContent::CallNotice { intent })
}

fn member(id: &str, actor: &str, whose: &str, change: MemberChange) -> TimelineItem {
    event(
        id,
        actor,
        ItemContent::Member {
            user_id: format!("@{whose}:example.org"),
            name: Some(whose.to_owned()),
            change,
        },
    )
}

fn shown(items: &[TimelineItem]) -> Vec<(RowKind, String)> {
    timeline::rows(items)
        .into_iter()
        .map(|row| (row.kind, row.body))
        .collect()
}

#[test]
fn a_call_notification_says_who_started_which_call() {
    let rows = shown(&[
        call("1", "Alison", CallIntent::Video),
        text("2", "Lace", "hi"),
        call("3", "Lace", CallIntent::Audio),
        text("4", "Alison", "hi"),
        call("5", "Jana", CallIntent::Unspecified),
    ]);

    assert_eq!(
        rows,
        [
            (RowKind::Call, "Alison started a video call".to_owned()),
            (RowKind::Message, "hi".to_owned()),
            (RowKind::Call, "Lace started a voice call".to_owned()),
            (RowKind::Message, "hi".to_owned()),
            (RowKind::Call, "Jana started a call".to_owned()),
        ]
    );
}

#[test]
fn repeated_call_notifications_from_one_person_show_once() {
    // Element Call sends m.rtc.notification and the legacy m.call.notify together, and a
    // rejoin sends another; with nothing said between them they are one call to the reader.
    let mut membership = text("2", "Alison", "x");
    if let ItemBody::Event(event) = &mut membership.body {
        event.content = ItemContent::Unsupported {
            event_type: "org.matrix.msc3401.call.member".to_owned(),
        };
    }
    let rows = timeline::rows(&[
        call("1", "Alison", CallIntent::Video),
        membership,
        call("3", "Alison", CallIntent::Unspecified),
        call("4", "Lace", CallIntent::Video),
    ]);

    let bodies: Vec<_> = rows.iter().map(|row| row.body.as_str()).collect();
    assert_eq!(
        bodies,
        ["Alison started a video call", "Lace started a video call"]
    );
    // The row kept is the first, so it says when the call started.
    assert_eq!(rows[0].id, "1");
}

#[test]
fn a_call_notification_after_a_message_is_its_own_row() {
    let rows = shown(&[
        call("1", "Alison", CallIntent::Video),
        text("2", "Alison", "anyone?"),
        call("3", "Alison", CallIntent::Video),
    ]);

    assert_eq!(rows.len(), 3);
}

#[test]
fn membership_changes_read_as_sentences() {
    let cases = [
        (
            member("1", "Lace", "Lace", MemberChange::Joined),
            "Lace joined",
        ),
        (member("2", "Lace", "Lace", MemberChange::Left), "Lace left"),
        (
            member("3", "Alison", "Jana", MemberChange::Invited),
            "Alison invited Jana",
        ),
        (
            member("4", "Jana", "Jana", MemberChange::InviteAccepted),
            "Jana joined",
        ),
        (
            member("5", "Jana", "Jana", MemberChange::InviteRejected),
            "Jana declined the invite",
        ),
        (
            member("6", "Alison", "Jana", MemberChange::InviteRevoked),
            "Alison withdrew Jana's invite",
        ),
        (
            member("7", "Alison", "rodji", MemberChange::Kicked),
            "Alison removed rodji",
        ),
        (
            member("8", "Alison", "rodji", MemberChange::Banned),
            "Alison banned rodji",
        ),
        (
            member("9", "Alison", "rodji", MemberChange::Unbanned),
            "Alison unbanned rodji",
        ),
        (
            member("10", "rodji", "rodji", MemberChange::Knocked),
            "rodji asked to join",
        ),
        (
            member("11", "Alison", "rodji", MemberChange::KnockAccepted),
            "Alison let rodji in",
        ),
        (
            member("12", "rodji", "rodji", MemberChange::KnockRetracted),
            "rodji no longer asks to join",
        ),
        (
            member("13", "Alison", "rodji", MemberChange::KnockDenied),
            "Alison turned down rodji's request to join",
        ),
    ];
    for (item, said) in cases {
        let rows = shown(std::slice::from_ref(&item));
        assert_eq!(rows, [(RowKind::State, said.to_owned())]);
    }
}

#[test]
fn profile_changes_say_what_changed() {
    let renamed = |old: Option<&str>, new: Option<&str>, avatar| {
        member(
            "1",
            "x",
            "lace",
            MemberChange::Profile {
                name: Some(NameChange {
                    old: old.map(str::to_owned),
                    new: new.map(str::to_owned),
                }),
                avatar,
            },
        )
    };
    let picture = member(
        "2",
        "Lace",
        "Lace",
        MemberChange::Profile {
            name: None,
            avatar: true,
        },
    );

    let said = |item: TimelineItem| shown(&[item])[0].1.clone();
    assert_eq!(
        said(renamed(Some("Ali"), Some("Alison"), false)),
        "Ali changed their name to Alison"
    );
    assert_eq!(
        said(renamed(None, Some("Lace"), false)),
        "@lace:example.org set their name to Lace"
    );
    assert_eq!(
        said(renamed(Some("Lace"), None, false)),
        "Lace removed their name"
    );
    assert_eq!(
        said(renamed(Some("Ali"), Some("Alison"), true)),
        "Ali changed their name to Alison and their picture"
    );
    assert_eq!(said(picture), "Lace changed their picture");
}

#[test]
fn a_member_without_a_name_is_named_by_their_handle() {
    let item = event(
        "1",
        "lacegirl",
        ItemContent::Member {
            user_id: "@lacegirl:matrix.org".to_owned(),
            name: None,
            change: MemberChange::Joined,
        },
    );

    assert_eq!(shown(&[item])[0].1, "@lacegirl:matrix.org joined");
}

#[test]
fn nothing_is_shown_for_a_change_with_nothing_to_say() {
    assert!(shown(&[member("1", "Lace", "Lace", MemberChange::Other)]).is_empty());
}

#[test]
fn a_message_after_a_notice_starts_a_new_group() {
    let rows = timeline::rows(&[
        text("1", "Jana", "hey"),
        member("2", "Jana", "Jana", MemberChange::Joined),
        text("3", "Jana", "So fun"),
    ]);

    assert!(timeline::starts_group(Some(&rows[1]), &rows[2]));
}

fn keys(folded: &[Folded<'_>]) -> Vec<String> {
    folded
        .iter()
        .map(|entry| match entry {
            Folded::Row(row) => row.id.clone(),
            Folded::Fold { summary, open, .. } => format!("fold({summary}, open={open})"),
        })
        .collect()
}

fn run(count: usize) -> Vec<TimelineRow> {
    let names = ["Lace", "rodji", "Jana", "icelyn", "Ali"];
    let mut items = vec![text("m0", "Alison", "hello")];
    for index in 0..count {
        let name = names[index % names.len()];
        items.push(member(
            &format!("s{index}"),
            name,
            name,
            MemberChange::Joined,
        ));
    }
    items.push(text("m1", "Alison", "bye"));
    timeline::rows(&items)
}

#[test]
fn a_short_run_of_membership_changes_shows_every_line() {
    let rows = run(2);

    assert_eq!(
        keys(&timeline::fold_state_runs(&rows, &HashSet::new())),
        ["m0", "s0", "s1", "m1"]
    );
}

#[test]
fn a_long_run_of_membership_changes_folds_into_one_summary() {
    let rows = run(4);

    assert_eq!(
        keys(&timeline::fold_state_runs(&rows, &HashSet::new())),
        [
            "m0",
            "fold(Lace joined, rodji joined and 2 more, open=false)",
            "m1"
        ]
    );
}

#[test]
fn an_opened_fold_shows_its_lines_under_the_summary() {
    let rows = run(3);
    let open: HashSet<String> = ["s0".to_owned()].into();

    assert_eq!(
        keys(&timeline::fold_state_runs(&rows, &open)),
        [
            "m0",
            "fold(Lace joined, rodji joined and 1 more, open=true)",
            "s0",
            "s1",
            "s2",
            "m1"
        ]
    );
}

#[test]
fn a_new_day_splits_a_run() {
    let mut rows = run(4);
    rows[3].day = Some("Monday 1 January 2024".to_owned());

    let folded = keys(&timeline::fold_state_runs(&rows, &HashSet::new()));

    assert_eq!(folded, ["m0", "s0", "s1", "s2", "s3", "m1"]);
}

#[test]
fn call_notices_are_not_folded_with_membership_changes() {
    let mut items = vec![call("c", "Alison", CallIntent::Video)];
    for index in 0..3 {
        items.push(member(
            &format!("s{index}"),
            "Lace",
            "Lace",
            MemberChange::Joined,
        ));
    }
    let rows = timeline::rows(&items);

    let folded = keys(&timeline::fold_state_runs(&rows, &HashSet::new()));

    assert_eq!(folded[0], "c");
    assert!(folded[1].starts_with("fold("));
}

fn room(id: &str, from: &str, change: RoomChange) -> TimelineItem {
    event(id, from, ItemContent::Room { change })
}

#[test]
fn room_changes_read_as_sentences() {
    let cases = [
        (RoomChange::Created, "Alison created the room"),
        (
            RoomChange::Name(Some("Selfies".to_owned())),
            "Alison changed the room name to Selfies",
        ),
        (RoomChange::Name(None), "Alison removed the room name"),
        (
            RoomChange::Topic(Some("pics only".to_owned())),
            "Alison changed the topic to \"pics only\"",
        ),
        (RoomChange::Topic(None), "Alison removed the topic"),
        (
            RoomChange::Avatar { set: true },
            "Alison changed the room picture",
        ),
        (
            RoomChange::Avatar { set: false },
            "Alison removed the room picture",
        ),
        (
            RoomChange::Encryption,
            "Alison turned on end-to-end encryption",
        ),
        (
            RoomChange::JoinRule(JoinRule::Public),
            "Alison made the room public",
        ),
        (
            RoomChange::JoinRule(JoinRule::Invite),
            "Alison made the room invite only",
        ),
        (
            RoomChange::JoinRule(JoinRule::Knock),
            "Alison let people ask to join",
        ),
        (
            RoomChange::JoinRule(JoinRule::Restricted),
            "Alison let members of a space join",
        ),
        (
            RoomChange::GuestAccess { allowed: true },
            "Alison let guests join",
        ),
        (
            RoomChange::GuestAccess { allowed: false },
            "Alison stopped guests joining",
        ),
        (
            RoomChange::HistoryVisibility(HistoryVisibility::Shared),
            "Alison made history visible to all members",
        ),
        (
            RoomChange::HistoryVisibility(HistoryVisibility::Joined),
            "Alison made history visible to members from when they joined",
        ),
        (
            RoomChange::HistoryVisibility(HistoryVisibility::Invited),
            "Alison made history visible to members from when they were invited",
        ),
        (
            RoomChange::HistoryVisibility(HistoryVisibility::WorldReadable),
            "Alison made history visible to anyone",
        ),
        (RoomChange::PowerLevels, "Alison changed the permissions"),
        (
            RoomChange::PinnedEvents,
            "Alison changed the pinned messages",
        ),
        (
            RoomChange::Address(Some("#selfies:example.org".to_owned())),
            "Alison set the room address to #selfies:example.org",
        ),
        (RoomChange::Upgraded, "Alison upgraded this room"),
    ];
    for (change, said) in cases {
        let kind = if change == RoomChange::Created {
            RowKind::Created
        } else {
            RowKind::State
        };
        assert_eq!(
            shown(&[room("1", "Alison", change)]),
            [(kind, said.to_owned())]
        );
    }
}

#[test]
fn a_room_created_and_configured_by_one_person_folds_into_one_line() {
    let rows = timeline::rows(&[
        room("1", "Alison", RoomChange::Created),
        member("2", "Alison", "Alison", MemberChange::Joined),
        room("3", "Alison", RoomChange::PowerLevels),
        room("4", "Alison", RoomChange::Encryption),
        room("5", "Alison", RoomChange::Name(Some("Selfies".to_owned()))),
        text("6", "Alison", "hello"),
    ]);

    assert_eq!(
        keys(&timeline::fold_state_runs(&rows, &HashSet::new())),
        [
            "fold(Alison created and configured the room, open=false)",
            "6"
        ]
    );
}

#[test]
fn an_event_photon_cannot_show_says_so_quietly() {
    let item = event(
        "1",
        "Alison",
        ItemContent::Unsupported {
            event_type: "org.example.thing".to_owned(),
        },
    );

    assert_eq!(
        shown(&[item]),
        [(
            RowKind::State,
            "Alison sent something Photon can't show yet".to_owned()
        )]
    );
}

fn at(mut item: TimelineItem, minutes: u64) -> TimelineItem {
    if let ItemBody::Event(event) = &mut item.body {
        event.timestamp_ms = TIME + minutes * 60_000;
    }
    item
}

#[test]
fn call_membership_and_unknown_room_state_are_not_shown() {
    let mut items = Vec::new();
    for (index, event_type) in [
        "org.matrix.msc3401.call.member",
        "m.call.member",
        "org.matrix.msc4143.rtc.member",
        "m.rtc.member",
        "org.example.custom",
    ]
    .into_iter()
    .enumerate()
    {
        items.push(room(
            &format!("s{index}"),
            "Lace",
            RoomChange::Other {
                event_type: event_type.to_owned(),
            },
        ));
    }
    items.push(text("m", "Lace", "hi"));

    assert_eq!(shown(&items), [(RowKind::Message, "hi".to_owned())]);
}

#[test]
fn call_notices_moments_apart_are_one_call_even_with_notices_between() {
    let rows = shown(&[
        at(call("1", "Lace", CallIntent::Video), 0),
        at(member("2", "Jana", "Jana", MemberChange::Joined), 0),
        at(call("3", "Lace", CallIntent::Video), 1),
    ]);

    assert_eq!(
        rows,
        [
            (RowKind::Call, "Lace started a video call".to_owned()),
            (RowKind::State, "Jana joined".to_owned()),
        ]
    );
}

#[test]
fn call_notices_far_apart_are_separate_calls() {
    let rows = shown(&[
        at(call("1", "Lace", CallIntent::Video), 0),
        at(call("2", "Lace", CallIntent::Video), 26),
    ]);

    assert_eq!(rows.len(), 2);
}

#[test]
fn a_summary_says_each_change_once_and_counts_repeats() {
    let rows = timeline::rows(&[
        text("m", "Alison", "hello"),
        room("1", "Lace", RoomChange::Topic(Some("pics".to_owned()))),
        room("2", "Lace", RoomChange::PowerLevels),
        room("3", "Lace", RoomChange::PowerLevels),
        room("4", "Lace", RoomChange::PowerLevels),
    ]);

    assert_eq!(
        keys(&timeline::fold_state_runs(&rows, &HashSet::new())),
        [
            "m",
            "fold(Lace changed the topic to \"pics\", Lace changed the permissions (3 times), open=false)"
        ]
    );
}

#[test]
fn a_summary_of_many_different_changes_names_two_and_counts_the_rest() {
    let rows = timeline::rows(&[
        room("1", "Lace", RoomChange::PowerLevels),
        room("2", "Lace", RoomChange::PowerLevels),
        member("3", "Jana", "Jana", MemberChange::Joined),
        member("4", "rodji", "rodji", MemberChange::Joined),
    ]);

    assert_eq!(
        keys(&timeline::fold_state_runs(&rows, &HashSet::new())),
        ["fold(Lace changed the permissions (2 times), Jana joined and 1 more, open=false)"]
    );
}
