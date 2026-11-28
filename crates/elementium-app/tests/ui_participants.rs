//! The participant list, headless over the platform fakes: it names this device first marked
//! "(you)", even with the camera off, then the others, and shows only while a call is held.
#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::unwrap_used
)]

use std::time::{Duration, Instant};

use bevy::asset::AssetPlugin;
use bevy::prelude::*;
use elementium_app::call::CallJoinRequested;
use elementium_app::call::controls::CallControlRequest;
use elementium_app::call::controls::ControlsStatus;
use elementium_app::call::members::CallMembers;
use elementium_app::call::owner::CallOwnerPlugin;
use elementium_app::call::owner::fake::FakeCallBuilder;
use elementium_app::call::tiles::VideoTile;
use elementium_app::runtime::RuntimePlugin;
use elementium_app::ui::call_bar::CallBarPlugin;
use elementium_app::ui::panel::PanelQuad;
use elementium_app::ui::participants::{ParticipantsViewPlugin, own_marks};
use elementium_platform::call_media::ParticipantId;

fn app() -> App {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()))
        .init_asset::<Image>()
        .init_asset::<Mesh>()
        .init_asset::<StandardMaterial>()
        .add_plugins((
            RuntimePlugin,
            CallBarPlugin,
            CallOwnerPlugin::new(FakeCallBuilder),
            ParticipantsViewPlugin,
        ));
    app.update();
    app
}

fn run_until(app: &mut App, done: impl Fn(&mut World) -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        app.update();
        if done(app.world_mut()) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    false
}

fn texts(world: &mut World) -> String {
    world
        .query::<&Text>()
        .iter(world)
        .map(|text| text.0.clone())
        .collect::<Vec<_>>()
        .join("\n")
}

fn panel_shown(world: &mut World) -> bool {
    world
        .query_filtered::<&Visibility, With<PanelQuad>>()
        .iter(world)
        .any(|visibility| *visibility != Visibility::Hidden)
}

fn join(app: &mut App) {
    app.world_mut().write_message(CallJoinRequested {
        room_id: "!call:example.test".to_owned(),
    });
}

#[test]
fn the_list_names_this_user_and_the_peer_while_in_a_call_and_hides_after() {
    let mut app = app();
    assert!(!panel_shown(app.world_mut()));
    join(&mut app);
    assert!(
        run_until(&mut app, |w| texts(w).contains("@peer:example.test")
            && panel_shown(w)),
        "{}",
        texts(app.world_mut())
    );
    let shown = texts(app.world_mut());
    assert!(shown.contains("(you)"), "{shown}");
    assert!(shown.find("(you)") < shown.find("@peer:example.test"));

    app.world_mut().write_message(CallControlRequest::Leave);
    assert!(
        run_until(&mut app, |w| !panel_shown(w)),
        "the list outlived the call"
    );
}

#[test]
fn this_user_is_listed_with_the_camera_off_and_nobody_else_there() {
    let mut app = app();
    app.world_mut().insert_resource(CallMembers {
        own: Some(ParticipantId {
            user_id: "@me:example.test".to_owned(),
            device_id: "DEV".to_owned(),
        }),
        others: vec![],
    });
    app.update();
    assert_eq!(
        app.world_mut()
            .query::<&VideoTile>()
            .iter(app.world())
            .count(),
        0
    );
    let shown = texts(app.world_mut());
    assert!(shown.contains("@me:example.test (you)"), "{shown}");
}

#[test]
fn this_user_stays_listed_after_the_camera_is_turned_off() {
    let mut app = app();
    join(&mut app);
    assert!(run_until(&mut app, |w| texts(w).contains("(you)")));
    app.world_mut()
        .write_message(CallControlRequest::SetCameraOn(false));
    assert!(run_until(&mut app, |w| w
        .query::<&VideoTile>()
        .iter(w)
        .all(|tile| tile.participant.is_some())));
    assert!(texts(app.world_mut()).contains("(you)"));
}

#[test]
fn the_own_chip_marks_a_muted_microphone_and_what_this_device_sends() {
    assert_eq!(own_marks(&ControlsStatus::default()), ["Muted"]);
    let sending = ControlsStatus {
        microphone_live: true,
        camera_live: true,
        screen_live: true,
        ..ControlsStatus::default()
    };
    assert_eq!(own_marks(&sending), ["Camera", "Sharing"]);
}
