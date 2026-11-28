//! Picking the call's microphone and camera, headless, against the client fake: Ctrl+Shift+G
//! asks for the devices, the arrows pick one and Enter switches to it.
#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unwrap_used
)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use bevy::prelude::*;
use elementium_app::call::CallStatus;
use elementium_app::call::controls::{CallControlRequest, ControlsStatus};
use elementium_app::call::state::CallState;
use elementium_app::client_bridge::{ClientHandle, RoomsState, SignInRequested};
use elementium_app::client_port::{FakePort, Password, PasswordSignIn};
use elementium_app::runtime::RuntimePlugin;
use elementium_app::ui::ChatLogicPlugin;
use elementium_app::ui::device_picker::{DeviceChoice, DevicePicker};
use elementium_app::ui::focus::{FocusStop, OpenPanels, UiFocus};
use elementium_client::fake::FakeClient;
use elementium_client::{Membership, RoomKind, RoomSummary, UnreadCounts};
use elementium_types::{MediaDevice, MediaDeviceKind};

const USER: &str = "@tester1:example.org";
const PASSWORD: &str = "correct horse battery staple";
const CALL_ROOM: &str = "!call:example.org";

fn run_until(app: &mut App, done: impl Fn(&World) -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done(app.world()) {
        if Instant::now() >= deadline {
            return false;
        }
        app.update();
        std::thread::sleep(Duration::from_millis(2));
    }
    true
}

#[derive(Resource, Default)]
struct Sent(Vec<CallControlRequest>);

fn collect(mut controls: MessageReader<CallControlRequest>, mut sent: ResMut<Sent>) {
    sent.0.extend(controls.read().cloned());
}

fn device(id: &str, kind: MediaDeviceKind) -> MediaDevice {
    MediaDevice {
        id: id.to_owned(),
        label: format!("{id} label"),
        kind,
    }
}

/// Signed in, with a call connected in the open room.
fn in_a_call() -> App {
    let client = FakeClient::new().with_account(USER, PASSWORD).with_room(
        RoomSummary {
            call: Vec::new(),
            avatar: None,
            room_id: CALL_ROOM.to_owned(),
            display_name: "Standup".to_owned(),
            encrypted: true,
            unread: UnreadCounts::default(),
            membership: Membership::Joined,
            kind: RoomKind::Room,
        },
        vec![],
    );
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, RuntimePlugin, ChatLogicPlugin))
        .insert_resource(ClientHandle::new(Arc::new(FakePort::new(client))))
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<Sent>()
        .add_systems(Update, collect);
    app.world_mut()
        .write_message(SignInRequested(PasswordSignIn {
            homeserver: "https://example.org".to_owned(),
            username: USER.to_owned(),
            password: Password::new(PASSWORD.to_owned()),
        }));
    assert!(run_until(&mut app, |w| w
        .resource::<RoomsState>()
        .rooms
        .len()
        == 1));
    *app.world_mut().resource_mut::<CallStatus>() = CallStatus {
        room_id: Some(CALL_ROOM.to_owned()),
        state: CallState::Connected,
        participants: 2,
    };
    app.update();
    app
}

/// What the controls report once the devices are listed.
fn listed(app: &mut App) {
    let mut status = app.world_mut().resource_mut::<ControlsStatus>();
    status.microphones = vec![
        device("mic-a", MediaDeviceKind::AudioInput),
        device("mic-b", MediaDeviceKind::AudioInput),
    ];
    status.cameras = vec![device("cam-a", MediaDeviceKind::VideoInput)];
    status.microphone_device = Some("mic-a".to_owned());
    app.update();
}

fn tap(app: &mut App, keys: &[KeyCode]) {
    {
        let mut input = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
        for key in keys {
            input.press(*key);
        }
    }
    app.update();
    let mut input = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
    for key in keys {
        input.release(*key);
    }
    input.clear();
}

fn open_picker(app: &mut App) {
    tap(
        app,
        &[KeyCode::ControlLeft, KeyCode::ShiftLeft, KeyCode::KeyG],
    );
    app.update();
}

fn sent(app: &App) -> &[CallControlRequest] {
    &app.world().resource::<Sent>().0
}

fn selected(app: &App) -> Option<DeviceChoice> {
    app.world().resource::<DevicePicker>().selected.clone()
}

#[test]
fn opening_the_picker_asks_for_the_devices_and_takes_the_keyboard() {
    let mut app = in_a_call();

    open_picker(&mut app);

    assert!(app.world().resource::<OpenPanels>().device_picker);
    assert_eq!(
        app.world().resource::<UiFocus>().stop,
        FocusStop::DevicePicker
    );
    assert_eq!(sent(&app), [CallControlRequest::ListDevices]);
}

#[test]
fn the_picker_starts_on_the_microphone_in_use_and_switches_to_another() {
    let mut app = in_a_call();
    open_picker(&mut app);
    listed(&mut app);

    assert_eq!(
        selected(&app),
        Some(DeviceChoice::Microphone(Some("mic-a".to_owned())))
    );
    tap(&mut app, &[KeyCode::ArrowDown]);
    tap(&mut app, &[KeyCode::Enter]);
    app.update();

    assert_eq!(
        sent(&app).last(),
        Some(&CallControlRequest::ChangeMicrophone(Some(
            "mic-b".to_owned()
        )))
    );
    assert!(!app.world().resource::<OpenPanels>().device_picker);
    assert_ne!(
        app.world().resource::<UiFocus>().stop,
        FocusStop::DevicePicker
    );
}

#[test]
fn the_cameras_follow_the_microphones() {
    let mut app = in_a_call();
    open_picker(&mut app);
    listed(&mut app);

    tap(&mut app, &[KeyCode::End]);
    tap(&mut app, &[KeyCode::Enter]);
    app.update();

    assert_eq!(
        sent(&app).last(),
        Some(&CallControlRequest::ChangeCamera(Some("cam-a".to_owned())))
    );
}

#[test]
fn picking_the_device_already_in_use_sends_nothing() {
    let mut app = in_a_call();
    open_picker(&mut app);
    listed(&mut app);

    tap(&mut app, &[KeyCode::Enter]);
    app.update();

    assert_eq!(sent(&app), [CallControlRequest::ListDevices]);
    assert!(!app.world().resource::<OpenPanels>().device_picker);
}

#[test]
fn escape_closes_the_picker_without_switching() {
    let mut app = in_a_call();
    open_picker(&mut app);
    listed(&mut app);
    tap(&mut app, &[KeyCode::ArrowDown]);

    tap(&mut app, &[KeyCode::Escape]);
    app.update();

    assert!(!app.world().resource::<OpenPanels>().device_picker);
    assert_eq!(sent(&app), [CallControlRequest::ListDevices]);
}

#[test]
fn the_picker_does_not_open_out_of_a_call() {
    let mut app = in_a_call();
    app.world_mut().resource_mut::<CallStatus>().state = CallState::Idle;
    app.update();

    open_picker(&mut app);

    assert!(!app.world().resource::<OpenPanels>().device_picker);
    assert!(sent(&app).is_empty());
}

#[test]
fn leaving_the_call_closes_the_picker() {
    let mut app = in_a_call();
    open_picker(&mut app);

    app.world_mut().resource_mut::<CallStatus>().state = CallState::Idle;
    app.update();

    assert!(!app.world().resource::<OpenPanels>().device_picker);
}
