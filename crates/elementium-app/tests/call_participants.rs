#![allow(clippy::expect_used, clippy::panic, clippy::arithmetic_side_effects)]
//! The sync participants feed: who it reports, and that only a membership event or an expiry
//! makes it read again.

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use elementium_app::call::owner::{Joined, ParticipantsPort};
use elementium_app::call::participants::{CallMemberSource, SyncParticipants, participants_from};
use elementium_matrixrtc::membership_send::{JoinParams, join_content};
use elementium_platform::BoxFuture;
use elementium_platform::call_media::ParticipantId;
use serde_json::{Value, json};

const TYPE: &str = "org.matrix.msc3401.call.member";

fn now_ms() -> u64 {
    u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("after 1970")
            .as_millis(),
    )
    .expect("fits")
}

fn id(user: &str, device: &str) -> ParticipantId {
    ParticipantId {
        user_id: user.to_owned(),
        device_id: device.to_owned(),
    }
}

fn member(user: &str, device: &str, expires_ms: u64) -> Value {
    let content = join_content(&JoinParams {
        user_id: user,
        device_id: device,
        livekit_service_url: "https://sfu.example.test",
        livekit_alias: "!room:example.test",
        intent: "video",
        expires_ms,
    });
    json!({
        "type": TYPE,
        "state_key": format!("_{user}_{device}_m.call"),
        "sender": user,
        "origin_server_ts": now_ms(),
        "content": content,
    })
}

/// A legacy membership sent at `sent_ms`. `created_ts` is in the content only on a renewal,
/// as matrix-js-sdk sends it.
fn member_sent_at(
    user: &str,
    device: &str,
    sent_ms: u64,
    member_id: &str,
    created_ts: Option<u64>,
    expires_ms: u64,
) -> Value {
    let mut content = join_content(&JoinParams {
        user_id: user,
        device_id: device,
        livekit_service_url: "https://sfu.example.test",
        livekit_alias: "!room:example.test",
        intent: "video",
        expires_ms,
    });
    let fields = content
        .as_object_mut()
        .expect("the join content is an object");
    fields.insert("membershipID".to_owned(), json!(member_id));
    if let Some(created_ts) = created_ts {
        fields.insert("created_ts".to_owned(), json!(created_ts));
    }
    json!({
        "type": TYPE,
        "state_key": format!("_{user}_{device}_m.call"),
        "sender": user,
        "origin_server_ts": sent_ms,
        "content": content,
    })
}

fn ids(joined: &[Joined]) -> Vec<ParticipantId> {
    joined.iter().map(|j| j.participant.clone()).collect()
}

fn left(user: &str, device: &str) -> Value {
    json!({
        "type": TYPE,
        "state_key": format!("_{user}_{device}_m.call"),
        "sender": user,
        "origin_server_ts": now_ms(),
        "content": {},
    })
}

#[test]
fn lists_other_live_devices_sorted_and_leaves_out_own_expired_and_left() {
    let own = id("@me:example.test", "MINE");
    let events = [
        member("@zed:example.test", "Z1", 14_400_000),
        member("@me:example.test", "MINE", 14_400_000),
        member("@amy:example.test", "A2", 14_400_000),
        member("@amy:example.test", "A1", 14_400_000),
        member("@old:example.test", "O1", 1),
        left("@gone:example.test", "G1"),
        json!({"type": "m.room.name", "state_key": "", "sender": "@amy:example.test",
               "origin_server_ts": 1, "content": {"name": "x"}}),
    ];

    let now = now_ms().saturating_add(10_000);
    let found = participants_from(&events, now, &own);

    assert_eq!(
        found.others,
        vec![
            id("@amy:example.test", "A1"),
            id("@amy:example.test", "A2"),
            id("@zed:example.test", "Z1"),
        ]
    );
}

#[test]
fn the_next_expiry_is_the_soonest_among_the_others_not_this_device() {
    let own = id("@me:example.test", "MINE");
    let events = [
        member("@amy:example.test", "A1", 60_000),
        member("@me:example.test", "MINE", 1_000),
        member("@zed:example.test", "Z1", 30_000),
    ];
    let now = now_ms();

    let in_call = participants_from(&events, now, &own);

    assert_eq!(
        in_call.others,
        [id("@amy:example.test", "A1"), id("@zed:example.test", "Z1")]
    );
    let soonest = in_call.next_expiry_ms.expect("both expire");
    assert!(
        soonest >= now + 29_000 && soonest <= now + 31_000,
        "{soonest} from {now}"
    );
}

/// Membership events a test sets, and a wake it sends, as sync would.
#[derive(Default)]
struct ScriptedSource {
    events: Mutex<Vec<Value>>,
    reads: AtomicUsize,
    wake: tokio::sync::Notify,
    closed: bool,
}

impl ScriptedSource {
    fn set(&self, events: Vec<Value>) {
        *self.events.lock().expect("lock") = events;
        self.wake.notify_one();
    }
}

impl CallMemberSource for ScriptedSource {
    fn events(&self) -> BoxFuture<'_, Result<Vec<Value>, String>> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        let events = self.events.lock().expect("lock").clone();
        Box::pin(async move { Ok(events) })
    }

    fn changed(&self) -> BoxFuture<'_, bool> {
        Box::pin(async move {
            if self.closed {
                return false;
            }
            self.wake.notified().await;
            true
        })
    }
}

fn sync_feed(source: &ScriptedSource) -> SyncParticipants<&ScriptedSource> {
    SyncParticipants {
        source,
        own: id("@me:example.test", "MINE"),
    }
}

#[tokio::test]
async fn a_membership_event_wakes_the_feed_and_nothing_else_reads() {
    let source = ScriptedSource::default();
    let feed = sync_feed(&source);

    let (found, ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(feed.changed(&[]), async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            source.set(vec![member("@amy:example.test", "A1", 14_400_000)]);
        })
    })
    .await
    .expect("the feed reports the joiner");

    assert_eq!(ids(&found), [id("@amy:example.test", "A1")]);
    assert_eq!(
        source.reads.load(Ordering::SeqCst),
        2,
        "one read, then one per wake"
    );
}

#[tokio::test]
async fn a_membership_that_lapses_drops_out_with_no_event() {
    let source = ScriptedSource::default();
    let events = vec![member("@amy:example.test", "A1", 200)];
    let known = participants_from(&events, now_ms(), &id("@me:example.test", "MINE")).joined;
    assert_eq!(ids(&known), [id("@amy:example.test", "A1")]);
    *source.events.lock().expect("lock") = events;
    let feed = sync_feed(&source);

    let found = tokio::time::timeout(Duration::from_secs(5), feed.changed(&known))
        .await
        .expect("the expiry is a deadline");

    assert!(found.is_empty());
    assert_eq!(source.reads.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_source_that_closed_with_nothing_to_expire_waits_without_reading() {
    let source = ScriptedSource {
        closed: true,
        ..ScriptedSource::default()
    };
    let feed = sync_feed(&source);

    let waited = tokio::time::timeout(Duration::from_millis(200), feed.changed(&[])).await;

    assert!(waited.is_err(), "{waited:?}");
    assert_eq!(source.reads.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn the_first_read_answers_without_a_known_set() {
    let source = ScriptedSource::default();
    let feed = sync_feed(&source);

    assert_eq!(feed.next(None).await, Vec::<ParticipantId>::new());
}

#[tokio::test]
async fn a_leave_event_wakes_the_feed_and_reports_the_leaver_gone() {
    let source = ScriptedSource::default();
    let events = vec![member("@amy:example.test", "A1", 14_400_000)];
    let known = participants_from(&events, now_ms(), &id("@me:example.test", "MINE")).joined;
    *source.events.lock().expect("lock") = events;
    let feed = sync_feed(&source);

    let (found, ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(feed.changed(&known), async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            source.set(vec![left("@amy:example.test", "A1")]);
        })
    })
    .await
    .expect("the feed reports the leaver");

    assert!(found.is_empty());
}

/// A device that announces itself in both the legacy and the `m.rtc.member` form, as a client
/// moving between the two can, is one participant, not two tiles.
#[test]
fn a_device_in_both_membership_forms_is_listed_once() {
    let own = id("@me:example.test", "MINE");
    let rtc = json!({
        "type": "m.rtc.member",
        "state_key": "_@amy:example.test_A1_m.call",
        "sender": "@amy:example.test",
        "origin_server_ts": now_ms(),
        "content": {
            "member": {"claimed_device_id": "A1"},
            "rtc_transports": [{
                "type": "livekit",
                "livekit_service_url": "https://sfu.example.test",
                "livekit_alias": "!room:example.test",
            }],
        },
    });
    let events = [member("@amy:example.test", "A1", 14_400_000), rtc];

    let found = participants_from(&events, now_ms(), &own).others;

    assert_eq!(found, vec![id("@amy:example.test", "A1")]);
}

/// Another device of this same user is a participant of its own: only this device is left out.
#[test]
fn another_device_of_this_user_is_listed() {
    let own = id("@me:example.test", "MINE");
    let events = [
        member("@me:example.test", "MINE", 14_400_000),
        member("@me:example.test", "PHONE", 14_400_000),
    ];

    let found = participants_from(&events, now_ms(), &own).others;

    assert_eq!(found, vec![id("@me:example.test", "PHONE")]);
}

#[test]
fn a_hashed_sfu_identity_is_listed_for_its_member_and_not_for_this_device() {
    let own = id("@me:example.test", "MINE");
    let hashed = |user: &str, device: &str, member_id: &str| {
        json!({
            "type": TYPE,
            "state_key": format!("_{user}_{device}_m.call"),
            "sender": user,
            "origin_server_ts": now_ms(),
            "content": {
                "application": "m.call",
                "call_id": "",
                "scope": "m.room",
                "device_id": device,
                "membershipID": member_id,
                "expires": 14_400_000,
                "focus_active": {"type": "livekit", "focus_selection": "oldest_membership"},
                "foci_preferred": [{
                    "type": "livekit",
                    "url": "wss://sfu.example.test",
                    "livekit_alias": "!room:example.test",
                }],
            },
        })
    };
    let events = [
        hashed("@terra:example.test", "T1", "m1"),
        hashed("@me:example.test", "MINE", "m2"),
    ];

    let found = participants_from(&events, now_ms(), &own);

    let terra = id("@terra:example.test", "T1");
    assert_eq!(found.others, std::slice::from_ref(&terra));
    let [(identity, member)] = found.identities.as_slice() else {
        panic!("one identity for Terra, got {:?}", found.identities);
    };
    assert_eq!(member, &terra);
    assert_ne!(
        identity, "@terra:example.test:T1",
        "a `url` transport names the hashed identity"
    );
}

/// A peer who reloads leaves and joins again; both events can land in one sync, so the list
/// of devices never changes. The join is still a different one.
#[test]
fn the_same_device_joining_anew_is_a_different_join() {
    let own = id("@me:example.test", "MINE");
    let now = now_ms();
    let amy = "@amy:example.test";
    let first = [member_sent_at(
        amy,
        "A1",
        now - 60_000,
        "m1",
        None,
        14_400_000,
    )];
    let again = [member_sent_at(
        amy,
        "A1",
        now - 1_000,
        "m1",
        None,
        14_400_000,
    )];
    let new_id = [member_sent_at(
        amy,
        "A1",
        now - 60_000,
        "m2",
        None,
        14_400_000,
    )];

    let first = participants_from(&first, now, &own);
    let again = participants_from(&again, now, &own);
    let new_id = participants_from(&new_id, now, &own);

    assert_eq!(first.others, again.others);
    assert_eq!(first.others, new_id.others);
    assert_ne!(first.joined, again.joined, "a later join is a new join");
    assert_ne!(first.joined, new_id.joined, "a new member id is a new join");
    assert_eq!(ids(&again.joined), again.others);
}

/// A renewal keeps `created_ts` and only moves the expiry: nobody joined anew.
#[test]
fn a_renewed_membership_is_the_same_join() {
    let own = id("@me:example.test", "MINE");
    let now = now_ms();
    let amy = "@amy:example.test";
    let created = now - 60_000;
    let first = [member_sent_at(amy, "A1", created, "m1", None, 14_400_000)];
    let renewed = [member_sent_at(
        amy,
        "A1",
        now - 1_000,
        "m1",
        Some(created),
        28_800_000,
    )];

    assert_eq!(
        participants_from(&first, now, &own).joined,
        participants_from(&renewed, now, &own).joined
    );
}

/// A sticky membership is sent again just to stay alive, with a new timestamp and the same
/// member id. Only a new member id is a new join.
#[test]
fn a_sticky_membership_sent_again_is_the_same_join_until_its_member_id_changes() {
    let own = id("@me:example.test", "MINE");
    let now = now_ms();
    let sticky = |sent_ms: u64, member_id: &str| {
        [json!({
            "type": "m.rtc.member",
            "state_key": "_@amy:example.test_A1_m.call",
            "sender": "@amy:example.test",
            "origin_server_ts": sent_ms,
            "content": {
                "member": {"claimed_device_id": "A1", "id": member_id},
                "rtc_transports": [{
                    "type": "livekit",
                    "livekit_service_url": "https://sfu.example.test",
                    "livekit_alias": "!room:example.test",
                }],
            },
        })]
    };
    let joined = |events: &[Value]| participants_from(events, now, &own).joined;

    assert_eq!(
        joined(&sticky(now - 60_000, "u1")),
        joined(&sticky(now, "u1"))
    );
    assert_ne!(
        joined(&sticky(now - 60_000, "u1")),
        joined(&sticky(now, "u2"))
    );
}

#[tokio::test]
async fn a_membership_replaced_by_a_new_join_of_the_same_device_wakes_the_feed() {
    let own = id("@me:example.test", "MINE");
    let now = now_ms();
    let amy = "@amy:example.test";
    let before = vec![member_sent_at(
        amy,
        "A1",
        now - 60_000,
        "m1",
        None,
        14_400_000,
    )];
    let known = participants_from(&before, now, &own).joined;
    let source = ScriptedSource::default();
    *source.events.lock().expect("lock") = before;
    let feed = sync_feed(&source);

    let (found, ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(feed.changed(&known), async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            source.set(vec![member_sent_at(amy, "A1", now, "m1", None, 14_400_000)]);
        })
    })
    .await
    .expect("the feed reports the new join");

    assert_eq!(ids(&found), [id(amy, "A1")]);
    assert_ne!(found, known);
}
