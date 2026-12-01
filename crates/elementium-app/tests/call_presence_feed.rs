#![cfg(not(target_arch = "wasm32"))]
#![allow(clippy::arithmetic_side_effects, clippy::expect_used, clippy::panic)]
//! The presence feed: the count it publishes for the open room, from synthetic membership state,
//! and how it follows membership changes, expiry and room switches. No homeserver is contacted.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bevy::prelude::*;
use elementium_app::call::participants::{CallMemberSource, SyncParticipants};
use elementium_app::call::presence::CallPresence;
use elementium_app::call::presence_feed::{CallPresencePlugin, PresenceFeed, RoomParticipants};
use elementium_app::client_bridge::RoomOpenState;
use elementium_app::client_port::OpenedRoom;
use elementium_app::runtime::RuntimePlugin;
use elementium_matrixrtc::membership_send::{JoinParams, join_content};
use elementium_platform::BoxFuture;
use elementium_platform::call_media::ParticipantId;
use serde_json::{Value, json};

type Rooms = Vec<(String, Vec<Value>)>;

const TYPE: &str = "org.matrix.msc3401.call.member";
const LIFETIME_MS: u64 = 14_400_000;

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
    member_at(user, device, expires_ms, now_ms())
}

/// A membership sent at `sent_ms`; it expires `expires_ms` after that.
fn member_at(user: &str, device: &str, expires_ms: u64, sent_ms: u64) -> Value {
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
        "origin_server_ts": sent_ms,
        "content": content,
    })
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

/// Membership state a test scripts per room. Each change wakes every watch, as a sync does.
#[derive(Clone)]
struct ScriptedState {
    rooms: Arc<Mutex<Rooms>>,
    wake: Arc<tokio::sync::watch::Sender<()>>,
    reads: Arc<AtomicUsize>,
}

impl Default for ScriptedState {
    fn default() -> Self {
        Self {
            rooms: Arc::default(),
            wake: Arc::new(tokio::sync::watch::channel(()).0),
            reads: Arc::default(),
        }
    }
}

impl ScriptedState {
    fn set(&self, room_id: &str, events: Vec<Value>) {
        {
            let mut rooms = self.rooms.lock().expect("lock");
            rooms.retain(|(room, _)| room != room_id);
            rooms.push((room_id.to_owned(), events));
        }
        self.wake.send_replace(());
    }

    fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }
}

/// One room's watch over [`ScriptedState`].
struct ScriptedRoom {
    state: ScriptedState,
    room_id: String,
    wakes: tokio::sync::Mutex<tokio::sync::watch::Receiver<()>>,
}

impl CallMemberSource for ScriptedRoom {
    fn events(&self) -> BoxFuture<'_, Result<Vec<Value>, String>> {
        self.state.reads.fetch_add(1, Ordering::SeqCst);
        let events = self
            .state
            .rooms
            .lock()
            .expect("lock")
            .iter()
            .find(|(room, _)| *room == self.room_id)
            .map(|(_, events)| events.clone())
            .unwrap_or_default();
        Box::pin(async move { Ok(events) })
    }

    fn changed(&self) -> BoxFuture<'_, bool> {
        Box::pin(async move { self.wakes.lock().await.changed().await.is_ok() })
    }
}

impl PresenceFeed for ScriptedState {
    fn watch(&self, room_id: &str) -> Result<RoomParticipants, String> {
        let mut wakes = self.wake.subscribe();
        wakes.mark_unchanged();
        Ok(SyncParticipants {
            source: Box::new(ScriptedRoom {
                state: self.clone(),
                room_id: room_id.to_owned(),
                wakes: tokio::sync::Mutex::new(wakes),
            }),
            own: id("@me:example.test", "MINE"),
        })
    }
}

fn app(feed: &ScriptedState) -> App {
    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        RuntimePlugin,
        CallPresencePlugin::new(feed.clone()),
    ));
    app.update();
    app
}

fn open(app: &mut App, room_id: &str) {
    *app.world_mut().resource_mut::<RoomOpenState>() = RoomOpenState::Open(OpenedRoom {
        room_id: room_id.to_owned(),
    });
}

/// Updates until `done` holds, for at most five seconds.
fn run_until(app: &mut App, done: impl Fn(&CallPresence) -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        app.update();
        if done(app.world().resource::<CallPresence>()) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    false
}

fn people(app: &App) -> usize {
    app.world().resource::<CallPresence>().people
}

const ROOM: &str = "!room:example.test";

#[test]
fn counts_joined_members_and_leaves_out_own_device_left_and_expired() {
    let feed = ScriptedState::default();
    feed.set(
        ROOM,
        vec![
            member("@amy:example.test", "A1", LIFETIME_MS),
            member("@amy:example.test", "A2", LIFETIME_MS),
            member("@bob:example.test", "B1", LIFETIME_MS),
            member("@me:example.test", "MINE", LIFETIME_MS),
            // Sent ten seconds ago and lived one second.
            member_at("@old:example.test", "O1", 1_000, now_ms() - 10_000),
            left("@gone:example.test", "G1"),
        ],
    );
    let mut app = app(&feed);
    open(&mut app, ROOM);
    assert!(run_until(&mut app, |p| p.people == 2), "{:?}", people(&app));
    assert_eq!(
        app.world().resource::<CallPresence>().room_id.as_deref(),
        Some(ROOM)
    );
}

#[test]
fn follows_members_joining_and_leaving_until_nobody_is_left() {
    let feed = ScriptedState::default();
    feed.set(ROOM, vec![member("@amy:example.test", "A1", LIFETIME_MS)]);
    let mut app = app(&feed);
    open(&mut app, ROOM);
    assert!(run_until(&mut app, |p| p.people == 1));

    feed.set(
        ROOM,
        vec![
            member("@amy:example.test", "A1", LIFETIME_MS),
            member("@bob:example.test", "B1", LIFETIME_MS),
            member("@cy:example.test", "C1", LIFETIME_MS),
        ],
    );
    assert!(run_until(&mut app, |p| p.people == 3), "a join shows");

    feed.set(
        ROOM,
        vec![
            left("@amy:example.test", "A1"),
            member("@bob:example.test", "B1", LIFETIME_MS),
            left("@cy:example.test", "C1"),
        ],
    );
    assert!(run_until(&mut app, |p| p.people == 1), "leaves show");

    feed.set(ROOM, vec![left("@bob:example.test", "B1")]);
    assert!(
        run_until(&mut app, |p| p.people == 0),
        "the last leave clears it"
    );
}

#[test]
fn a_member_clears_when_it_expires() {
    let feed = ScriptedState::default();
    // Expires 600 ms after it was created.
    feed.set(ROOM, vec![member("@amy:example.test", "A1", 600)]);
    let mut app = app(&feed);
    open(&mut app, ROOM);
    assert!(run_until(&mut app, |p| p.people == 1), "live at first");
    assert!(
        run_until(&mut app, |p| p.people == 0),
        "gone once it expires"
    );
}

#[test]
fn switching_rooms_drops_the_old_count_and_reads_the_new_room() {
    let feed = ScriptedState::default();
    feed.set(ROOM, vec![member("@amy:example.test", "A1", LIFETIME_MS)]);
    let other = "!other:example.test";
    feed.set(
        other,
        vec![
            member("@bob:example.test", "B1", LIFETIME_MS),
            member("@cy:example.test", "C1", LIFETIME_MS),
        ],
    );
    let mut app = app(&feed);
    open(&mut app, ROOM);
    assert!(run_until(&mut app, |p| p.people == 1));

    open(&mut app, other);
    assert!(run_until(&mut app, |p| p.people == 2));
    assert_eq!(
        app.world().resource::<CallPresence>().room_id.as_deref(),
        Some(other)
    );

    *app.world_mut().resource_mut::<RoomOpenState>() = RoomOpenState::Idle;
    app.update();
    assert_eq!(
        *app.world().resource::<CallPresence>(),
        CallPresence::default(),
        "no open room, no presence"
    );
}

#[test]
fn an_open_room_with_no_membership_change_is_not_read_again() {
    let feed = ScriptedState::default();
    feed.set(ROOM, vec![member("@amy:example.test", "A1", LIFETIME_MS)]);
    let mut app = app(&feed);
    open(&mut app, ROOM);
    assert!(run_until(&mut app, |p| p.people == 1));
    // Let the watch settle into waiting, then check nothing reads while nothing changes.
    std::thread::sleep(Duration::from_millis(50));
    let settled = feed.reads();
    for _ in 0..50 {
        app.update();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(
        feed.reads(),
        settled,
        "the feed read again with nothing changed"
    );
}

/// The call button shows while the room's messages are still loading, so who is in the call
/// must be known by then too, and the watch must carry on once the room has opened.
#[test]
fn a_room_still_loading_its_messages_is_watched_and_kept_once_it_opens() {
    let feed = ScriptedState::default();
    feed.set(
        ROOM,
        vec![
            member("@amy:example.test", "A1", LIFETIME_MS),
            member("@bob:example.test", "B1", LIFETIME_MS),
        ],
    );
    let mut app = app(&feed);
    *app.world_mut().resource_mut::<RoomOpenState>() = RoomOpenState::Opening {
        room_id: ROOM.to_owned(),
    };
    assert!(run_until(&mut app, |p| p.people == 2));

    std::thread::sleep(Duration::from_millis(50));
    let settled = feed.reads();
    open(&mut app, ROOM);
    for _ in 0..20 {
        app.update();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(people(&app), 2);
    assert_eq!(feed.reads(), settled, "the watch started again on open");
}
