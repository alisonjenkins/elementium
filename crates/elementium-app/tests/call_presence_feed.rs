#![cfg(not(target_arch = "wasm32"))]
#![allow(clippy::arithmetic_side_effects, clippy::expect_used, clippy::panic)]
//! The presence feed: the count it publishes for the open room, from synthetic membership state,
//! and how it follows membership changes and room switches. No homeserver is contacted.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bevy::prelude::*;
use elementium_app::call::participants::{StateReadError, participants_in};
use elementium_app::call::presence::CallPresence;
use elementium_app::call::presence_feed::{CallPresencePlugin, PresenceFeed};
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
const POLL: Duration = Duration::from_millis(10);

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

fn left(user: &str, device: &str) -> Value {
    json!({
        "type": TYPE,
        "state_key": format!("_{user}_{device}_m.call"),
        "sender": user,
        "origin_server_ts": now_ms(),
        "content": {},
    })
}

/// A feed that reads the room state a test scripts, per room, through the real membership reader.
#[derive(Clone, Default)]
struct ScriptedState {
    rooms: Arc<Mutex<Rooms>>,
    /// How far ahead of the clock the reader looks, so a short-lived member has expired.
    skew_ms: u64,
}

impl ScriptedState {
    fn set(&self, room_id: &str, events: Vec<Value>) {
        let mut rooms = self.rooms.lock().expect("lock");
        rooms.retain(|(room, _)| room != room_id);
        rooms.push((room_id.to_owned(), events));
    }
}

impl PresenceFeed for ScriptedState {
    fn read<'a>(
        &'a self,
        room_id: &'a str,
    ) -> BoxFuture<'a, Result<Vec<ParticipantId>, StateReadError>> {
        Box::pin(async move {
            let events = self
                .rooms
                .lock()
                .expect("lock")
                .iter()
                .find(|(room, _)| room == room_id)
                .map(|(_, events)| events.clone())
                .unwrap_or_default();
            let body = serde_json::to_vec(&events).expect("json");
            participants_in(
                &body,
                now_ms().saturating_add(self.skew_ms),
                &id("@me:example.test", "MINE"),
            )
        })
    }
}

fn app(feed: &ScriptedState) -> App {
    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        RuntimePlugin,
        CallPresencePlugin::new(feed.clone()).with_interval(POLL),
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
    let feed = ScriptedState {
        // Ten seconds on, a member that lives 1 ms is long gone and a 4 h one is not.
        skew_ms: 10_000,
        ..ScriptedState::default()
    };
    feed.set(
        ROOM,
        vec![
            member("@amy:example.test", "A1", LIFETIME_MS),
            member("@amy:example.test", "A2", LIFETIME_MS),
            member("@bob:example.test", "B1", LIFETIME_MS),
            member("@me:example.test", "MINE", LIFETIME_MS),
            member("@old:example.test", "O1", 1),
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
