//! The in-call control bar, headless: a shortcut sends the request that undoes what the controls
//! report, the buttons and the share indicator follow `ControlsStatus`, and a failed share start
//! is shown for a moment. No window, no GPU, no device.
#![cfg(not(target_arch = "wasm32"))]
#![allow(clippy::expect_used)]

use bevy::prelude::*;
use bevy::time::TimeUpdateStrategy;
use elementium_app::call::CallStatus;
use elementium_app::call::controls::{CallControlRequest, ControlsStatus};
use elementium_app::call::state::{CallState, JoiningProgress};
use elementium_app::share::indicator::{
    AudioIndicator, ShareIndicator, ShareIndicatorState, VideoIndicator,
};
use elementium_app::ui::call_bar::{
    CallBarAction, CallBarNotice, CallBarPlugin, NOTICE_FOR, view_model,
};

#[derive(Resource, Default)]
struct Sent(Vec<CallControlRequest>);

fn collect(mut requests: MessageReader<CallControlRequest>, mut sent: ResMut<Sent>) {
    sent.0.extend(requests.read().cloned());
}

fn app_in(state: CallState) -> App {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, CallBarPlugin))
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<Sent>()
        .add_systems(Update, collect)
        .insert_resource(CallStatus {
            room_id: Some("!room:example.test".to_owned()),
            state,
            participants: 0,
        });
    app.update();
    app
}

fn connected() -> App {
    app_in(CallState::Connected)
}

/// Press `keys` together for one frame, release them, and let the request reach `Sent`.
fn tap(app: &mut App, keys: &[KeyCode]) {
    {
        let mut input = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
        for key in keys {
            input.press(*key);
        }
    }
    app.update();
    {
        let mut input = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
        for key in keys {
            input.release(*key);
        }
        input.clear();
    }
    app.update();
}

fn press(app: &mut App, action: CallBarAction) {
    tap(
        app,
        &[KeyCode::ControlLeft, KeyCode::ShiftLeft, action.key()],
    );
}

fn sent(app: &mut App) -> Vec<CallControlRequest> {
    std::mem::take(&mut app.world_mut().resource_mut::<Sent>().0)
}

fn set_controls(app: &mut App, change: impl FnOnce(&mut ControlsStatus)) {
    change(&mut app.world_mut().resource_mut::<ControlsStatus>());
    app.update();
}

fn indicator(audio: AudioIndicator) -> ShareIndicator {
    ShareIndicator {
        video: VideoIndicator::Monitor {
            name: "HDMI-1".to_owned(),
        },
        audio,
    }
}

fn shown(app: &App) -> Option<ShareIndicator> {
    app.world()
        .resource::<ShareIndicatorState>()
        .current()
        .cloned()
}

#[test]
fn each_button_asks_for_the_opposite_of_what_is_off() {
    let mut app = connected();
    press(&mut app, CallBarAction::Microphone);
    press(&mut app, CallBarAction::Camera);
    press(&mut app, CallBarAction::Share);
    press(&mut app, CallBarAction::Leave);
    assert_eq!(
        sent(&mut app),
        vec![
            CallControlRequest::SetMuted(false),
            CallControlRequest::SetCameraOn(true),
            CallControlRequest::StartScreenShare,
            CallControlRequest::Leave,
        ]
    );
}

#[test]
fn each_button_asks_for_the_opposite_of_what_is_live() {
    let mut app = connected();
    set_controls(&mut app, |status| {
        status.microphone_live = true;
        status.camera_live = true;
        status.screen_live = true;
    });
    press(&mut app, CallBarAction::Microphone);
    press(&mut app, CallBarAction::Camera);
    press(&mut app, CallBarAction::Share);
    assert_eq!(
        sent(&mut app),
        vec![
            CallControlRequest::SetMuted(true),
            CallControlRequest::SetCameraOn(false),
            CallControlRequest::StopScreenShare,
        ]
    );
}

#[test]
fn the_press_follows_the_status_not_the_last_press() {
    let mut app = connected();
    press(&mut app, CallBarAction::Microphone);
    press(&mut app, CallBarAction::Microphone);
    // The controls have not reported anything, so both presses ask for the same thing.
    assert_eq!(
        sent(&mut app),
        vec![
            CallControlRequest::SetMuted(false),
            CallControlRequest::SetMuted(false),
        ]
    );
}

#[test]
fn a_letter_without_ctrl_and_shift_sends_nothing() {
    let mut app = connected();
    tap(&mut app, &[KeyCode::KeyM]);
    tap(&mut app, &[KeyCode::ControlLeft, KeyCode::KeyM]);
    tap(&mut app, &[KeyCode::ShiftLeft, KeyCode::KeyL]);
    assert_eq!(sent(&mut app), vec![]);
}

#[test]
fn the_buttons_show_the_state_the_controls_report() {
    let call = CallStatus {
        room_id: None,
        state: CallState::Connected,
        participants: 0,
    };
    let mut controls = ControlsStatus::default();
    let labels = |controls: &ControlsStatus| -> Vec<(&'static str, bool)> {
        view_model(&call, controls)
            .expect("a connected call has a bar")
            .buttons
            .iter()
            .map(|button| (button.label, button.active))
            .collect()
    };
    assert_eq!(
        labels(&controls),
        vec![
            ("Mic off", false),
            ("Camera off", false),
            ("Share screen", false),
            ("Leave", false),
        ]
    );
    controls.microphone_live = true;
    controls.screen_live = true;
    assert_eq!(
        labels(&controls),
        vec![
            ("Mic on", true),
            ("Camera off", false),
            ("Sharing", true),
            ("Leave", false),
        ]
    );
}

#[test]
fn before_the_call_is_up_only_leave_is_offered_and_without_a_call_nothing() {
    let controls = ControlsStatus::default();
    let call = |state| CallStatus {
        room_id: None,
        state,
        participants: 0,
    };
    let only_leave = |state| {
        view_model(&call(state), &controls)
            .map(|view| view.buttons.iter().map(|b| b.action).collect::<Vec<_>>())
    };
    assert_eq!(
        only_leave(CallState::Joining(JoiningProgress::default())),
        Some(vec![CallBarAction::Leave])
    );
    assert_eq!(only_leave(CallState::Idle), None);

    let mut app = app_in(CallState::Joining(JoiningProgress::default()));
    press(&mut app, CallBarAction::Microphone);
    press(&mut app, CallBarAction::Share);
    assert_eq!(sent(&mut app), vec![]);
    press(&mut app, CallBarAction::Leave);
    assert_eq!(sent(&mut app), vec![CallControlRequest::Leave]);
}

#[test]
fn the_indicator_follows_the_status_including_a_share_whose_audio_failed() {
    let mut app = connected();
    assert_eq!(shown(&app), None);

    set_controls(&mut app, |status| {
        status.screen_live = true;
        status.screen_indicator = Some(indicator(AudioIndicator::SystemMix));
    });
    let text = shown(&app).expect("a share is indicated").text();
    assert!(
        text.contains("HDMI-1") && text.contains("all system sound"),
        "{text}"
    );

    // The controls drop the audio claim when share audio does not start.
    set_controls(&mut app, |status| {
        status.screen_indicator = Some(indicator(AudioIndicator::None));
    });
    let text = shown(&app).expect("still indicated").text();
    assert!(text.ends_with("no audio"), "{text}");
    assert!(!text.contains("all system sound"), "{text}");

    set_controls(&mut app, |status| {
        status.screen_live = false;
        status.screen_indicator = None;
    });
    assert_eq!(shown(&app), None);
}

#[test]
fn a_failed_share_start_is_shown_then_goes() {
    let mut app = connected();
    // Virtual time clamps a frame to 250 ms unless told otherwise.
    app.world_mut()
        .resource_mut::<Time<Virtual>>()
        .set_max_delta(NOTICE_FOR);
    app.insert_resource(TimeUpdateStrategy::ManualDuration(NOTICE_FOR / 2));
    app.update();
    set_controls(&mut app, |status| {
        status.screen_error = Some("the user closed the screen picker".to_owned());
    });
    let notice = |app: &App| {
        app.world()
            .resource::<CallBarNotice>()
            .text()
            .map(str::to_owned)
    };
    assert_eq!(
        notice(&app).as_deref(),
        Some("the user closed the screen picker")
    );
    for _ in 0..4 {
        app.update();
    }
    assert_eq!(notice(&app), None, "gone after {NOTICE_FOR:?}");
}
