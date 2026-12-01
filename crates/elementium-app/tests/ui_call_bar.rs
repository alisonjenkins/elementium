//! The in-call control bar, headless: a shortcut sends the request that undoes what the controls
//! report, the buttons and the share indicator follow `ControlsStatus`, and a failed share start
//! is shown for a moment. No window, no GPU, no device.
#![cfg(not(target_arch = "wasm32"))]
#![allow(clippy::expect_used)]

use bevy::prelude::*;
use bevy::time::TimeUpdateStrategy;
use elementium_app::call::controls::{CallControlRequest, ControlsStatus};
use elementium_app::call::presence::CallPresence;
use elementium_app::call::state::{CallState, JoiningProgress, LeavingProgress};
use elementium_app::call::{CallJoinRequested, CallStatus};
use elementium_app::client_bridge::{AuthState, RoomOpenState};
use elementium_app::client_port::{AccountInfo, OpenedRoom};
use elementium_app::share::indicator::{
    AudioIndicator, ShareIndicator, ShareIndicatorState, VideoIndicator,
};
use elementium_app::ui::call_bar::{
    ButtonTone, CallBarAction, CallBarClick, CallBarHitAreas, CallBarNotice, CallBarPlugin,
    CallBarTarget, CallIcon, NOTICE_FOR, back_to_call_request, call_elsewhere, hit_test, join_hint,
    join_label, view_model,
};
use elementium_app::ui::focus::{FocusPlugin, FocusStop, UiFocus};
use elementium_app::ui::keymap::{Keymap, ModifierStyle, Shortcut};
use elementium_platform::AudioScope;
use elementium_types::CorrelationId;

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

/// The keys of `shortcut`'s default chord, modifiers first.
fn chord_keys(shortcut: Shortcut) -> Vec<KeyCode> {
    let chord = Keymap::with_style(ModifierStyle::Pc)
        .chord(shortcut)
        .expect("bound by default");
    let mut keys = Vec::new();
    if chord.primary {
        keys.push(KeyCode::ControlLeft);
    }
    if chord.alt {
        keys.push(KeyCode::AltLeft);
    }
    if chord.shift {
        keys.push(KeyCode::ShiftLeft);
    }
    keys.push(chord.key);
    keys
}

fn press(app: &mut App, action: CallBarAction) {
    tap(app, &chord_keys(action.shortcut()));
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
    tap(&mut app, &[KeyCode::ShiftLeft, KeyCode::KeyH]);
    // The old letters do nothing now.
    tap(
        &mut app,
        &[KeyCode::ControlLeft, KeyCode::ShiftLeft, KeyCode::KeyC],
    );
    tap(
        &mut app,
        &[KeyCode::ControlLeft, KeyCode::ShiftLeft, KeyCode::KeyL],
    );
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
fn each_button_shows_an_icon_and_a_tone_for_its_state() {
    let call = CallStatus {
        room_id: None,
        state: CallState::Connected,
        participants: 0,
    };
    let looks = |controls: &ControlsStatus| -> Vec<(CallIcon, ButtonTone)> {
        view_model(&call, controls)
            .expect("a connected call has a bar")
            .buttons
            .iter()
            .map(|button| (button.icon, button.tone))
            .collect()
    };
    let mut controls = ControlsStatus::default();
    assert_eq!(
        looks(&controls),
        vec![
            (CallIcon::MicOff, ButtonTone::Off),
            (CallIcon::VideoOff, ButtonTone::Off),
            (CallIcon::ScreenShare, ButtonTone::Plain),
            (CallIcon::Leave, ButtonTone::Danger),
        ]
    );
    controls.microphone_live = true;
    controls.camera_live = true;
    controls.screen_live = true;
    assert_eq!(
        looks(&controls),
        vec![
            (CallIcon::Mic, ButtonTone::Plain),
            (CallIcon::Video, ButtonTone::Plain),
            (CallIcon::StopShare, ButtonTone::Lit),
            (CallIcon::Leave, ButtonTone::Danger),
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

#[derive(Resource, Default)]
struct Joins(Vec<CallJoinRequested>);

fn collect_joins(mut joins: MessageReader<CallJoinRequested>, mut sent: ResMut<Joins>) {
    sent.0.extend(joins.read().cloned());
}

fn open_room(app: &mut App, room_id: &str) {
    *app.world_mut().resource_mut::<RoomOpenState>() = RoomOpenState::Open(OpenedRoom {
        room_id: room_id.to_owned(),
    });
    app.update();
}

fn joins_in(state: CallState) -> App {
    let mut app = app_in(state);
    app.init_resource::<Joins>()
        .add_systems(Update, collect_joins);
    app
}

fn join_keys(app: &mut App) -> Vec<CallJoinRequested> {
    tap(app, &chord_keys(Shortcut::JoinOrLeaveCall));
    std::mem::take(&mut app.world_mut().resource_mut::<Joins>().0)
}

fn hint(app: &App) -> Option<String> {
    join_hint(
        app.world().resource::<CallStatus>(),
        app.world().resource::<RoomOpenState>(),
        app.world().resource::<CallPresence>(),
        &Keymap::with_style(ModifierStyle::Pc),
    )
}

fn set_presence(app: &mut App, room_id: &str, people: usize) {
    *app.world_mut().resource_mut::<CallPresence>() = CallPresence {
        room_id: Some(room_id.to_owned()),
        people,
    };
}

#[test]
fn the_join_shortcut_asks_to_join_the_open_room() {
    let mut app = joins_in(CallState::Idle);
    open_room(&mut app, "!open:example.test");
    assert_eq!(
        join_keys(&mut app),
        vec![CallJoinRequested {
            room_id: "!open:example.test".to_owned()
        }]
    );
    // Without Ctrl and Shift the letter does nothing.
    tap(&mut app, &[KeyCode::KeyH]);
    assert!(app.world().resource::<Joins>().0.is_empty());
}

#[test]
fn the_join_shortcut_sends_nothing_without_an_open_room() {
    let mut app = joins_in(CallState::Idle);
    assert_eq!(join_keys(&mut app), vec![]);
}

/// A call needs the room, not its messages: at startup the messages can take seconds, and the
/// button must not wait for them.
#[test]
fn a_call_can_be_started_or_joined_while_the_room_is_still_loading_its_messages() {
    let mut app = joins_in(CallState::Idle);
    *app.world_mut().resource_mut::<RoomOpenState>() = RoomOpenState::Opening {
        room_id: "!opening:example.test".to_owned(),
    };
    app.update();
    assert_eq!(label(&app), Some("Start call"));
    set_presence(&mut app, "!opening:example.test", 2);
    assert_eq!(label(&app), Some("Join call"));
    assert_eq!(
        join_keys(&mut app),
        vec![CallJoinRequested {
            room_id: "!opening:example.test".to_owned()
        }]
    );
}

#[test]
fn the_join_shortcut_sends_nothing_while_a_call_is_held() {
    for state in [
        CallState::Joining(JoiningProgress::default()),
        CallState::Connected,
    ] {
        let mut app = joins_in(state);
        open_room(&mut app, "!open:example.test");
        assert_eq!(join_keys(&mut app), vec![]);
    }
}

#[test]
fn the_join_hint_shows_only_with_an_open_room_and_no_call() {
    let mut app = joins_in(CallState::Idle);
    assert_eq!(hint(&app), None, "no room is open");
    open_room(&mut app, "!open:example.test");
    assert_eq!(hint(&app).as_deref(), Some("Ctrl+Shift+H to start a call"));
    app.world_mut().resource_mut::<CallStatus>().state = CallState::Connected;
    assert_eq!(hint(&app), None, "the call bar replaces it");
}

#[test]
fn the_join_hint_says_when_the_open_room_has_a_call_going() {
    let mut app = joins_in(CallState::Idle);
    open_room(&mut app, "!open:example.test");
    set_presence(&mut app, "!open:example.test", 3);
    assert_eq!(
        hint(&app).as_deref(),
        Some("Call in progress \u{b7} 3 people \u{2014} Ctrl+Shift+H to join")
    );
    set_presence(&mut app, "!open:example.test", 1);
    assert_eq!(
        hint(&app).as_deref(),
        Some("Call in progress \u{b7} 1 person \u{2014} Ctrl+Shift+H to join")
    );
    set_presence(&mut app, "!open:example.test", 0);
    assert_eq!(hint(&app).as_deref(), Some("Ctrl+Shift+H to start a call"));
}

fn label(app: &App) -> Option<&'static str> {
    join_label(
        app.world().resource::<CallStatus>(),
        app.world().resource::<RoomOpenState>(),
        app.world().resource::<CallPresence>(),
    )
}

#[test]
fn the_header_call_button_starts_or_joins_only_with_an_open_room_and_no_call() {
    let mut app = joins_in(CallState::Idle);
    assert_eq!(label(&app), None, "no room is open");
    open_room(&mut app, "!open:example.test");
    assert_eq!(label(&app), Some("Start call"));
    set_presence(&mut app, "!open:example.test", 2);
    assert_eq!(label(&app), Some("Join call"));
    set_presence(&mut app, "!elsewhere:example.test", 2);
    assert_eq!(label(&app), Some("Start call"));
    app.world_mut().resource_mut::<CallStatus>().state = CallState::Connected;
    open_room(&mut app, "!room:example.test");
    assert_eq!(label(&app), None, "the call bar replaces it");
}

#[test]
fn a_presence_reading_for_another_room_is_not_shown() {
    let mut app = joins_in(CallState::Idle);
    open_room(&mut app, "!open:example.test");
    set_presence(&mut app, "!other:example.test", 4);
    assert_eq!(hint(&app).as_deref(), Some("Ctrl+Shift+H to start a call"));
}

/// Seven buttons 100 px wide with 10 px gaps, then the join hint on a row below.
fn areas() -> CallBarHitAreas {
    let mut found: Vec<_> = CallBarAction::ALL
        .into_iter()
        .zip([0.0, 110.0, 220.0, 330.0, 440.0, 550.0, 660.0])
        .map(|(action, x)| {
            (
                CallBarTarget::Button(action),
                Rect::new(x, 0.0, x + 100.0, 50.0),
            )
        })
        .collect();
    found.push((CallBarTarget::JoinHint, Rect::new(0.0, 60.0, 300.0, 110.0)));
    CallBarHitAreas(found)
}

fn click(app: &mut App, x: f32, y: f32) {
    app.world_mut().write_message(CallBarClick(Vec2::new(x, y)));
    // One frame for the click, one for the collector that may run before it.
    app.update();
    app.update();
}

#[test]
fn the_hit_test_maps_a_point_to_its_button_and_a_gap_to_nothing() {
    let areas = areas();
    let at = |x, y| hit_test(&areas, Vec2::new(x, y));
    assert_eq!(
        at(50.0, 25.0),
        Some(CallBarTarget::Button(CallBarAction::Microphone))
    );
    assert_eq!(
        at(160.0, 25.0),
        Some(CallBarTarget::Button(CallBarAction::Camera))
    );
    assert_eq!(
        at(270.0, 25.0),
        Some(CallBarTarget::Button(CallBarAction::Share))
    );
    assert_eq!(
        at(380.0, 25.0),
        Some(CallBarTarget::Button(CallBarAction::ShareObs))
    );
    assert_eq!(
        at(490.0, 25.0),
        Some(CallBarTarget::Button(CallBarAction::ShareAudio))
    );
    assert_eq!(
        at(600.0, 25.0),
        Some(CallBarTarget::Button(CallBarAction::FollowTab))
    );
    assert_eq!(
        at(710.0, 25.0),
        Some(CallBarTarget::Button(CallBarAction::Leave))
    );
    assert_eq!(at(105.0, 25.0), None, "the gap between two buttons");
    assert_eq!(at(50.0, 150.0), None, "below the row");
    assert_eq!(
        hit_test(&CallBarHitAreas::default(), Vec2::new(50.0, 25.0)),
        None
    );
}

#[test]
fn a_click_on_mic_asks_for_what_ctrl_shift_m_asks_for() {
    let mut app = connected();
    *app.world_mut().resource_mut::<CallBarHitAreas>() = areas();
    set_controls(&mut app, |controls| controls.microphone_live = true);
    press(&mut app, CallBarAction::Microphone);
    let by_key = sent(&mut app);
    click(&mut app, 50.0, 25.0);
    let by_click = sent(&mut app);
    assert_eq!(by_key, vec![CallControlRequest::SetMuted(true)]);
    assert_eq!(by_click, by_key);
    // The state is the controls' own: once it reports muted, the click asks to unmute.
    set_controls(&mut app, |controls| controls.microphone_live = false);
    click(&mut app, 50.0, 25.0);
    assert_eq!(sent(&mut app), vec![CallControlRequest::SetMuted(false)]);
}

#[test]
fn a_click_outside_every_button_or_on_a_button_not_offered_does_nothing() {
    let mut app = connected();
    *app.world_mut().resource_mut::<CallBarHitAreas>() = areas();
    click(&mut app, 105.0, 25.0);
    click(&mut app, 50.0, 150.0);
    assert_eq!(sent(&mut app), vec![]);

    // Joining offers only Leave; a stale area under the mic must not mute.
    let mut app = app_in(CallState::Joining(JoiningProgress::default()));
    *app.world_mut().resource_mut::<CallBarHitAreas>() = areas();
    click(&mut app, 50.0, 25.0);
    assert_eq!(sent(&mut app), vec![]);
    click(&mut app, 380.0, 25.0);
    assert_eq!(sent(&mut app), vec![], "the OBS button is not offered");
    click(&mut app, 490.0, 25.0);
    assert_eq!(sent(&mut app), vec![], "the audio button is not offered");
    click(&mut app, 600.0, 25.0);
    assert_eq!(sent(&mut app), vec![], "the follow button is not offered");
    click(&mut app, 710.0, 25.0);
    assert_eq!(sent(&mut app), vec![CallControlRequest::Leave]);
}

#[test]
fn a_click_on_the_join_hint_joins_only_with_an_open_room_and_no_call() {
    let mut app = joins_in(CallState::Idle);
    *app.world_mut().resource_mut::<CallBarHitAreas>() = areas();
    click(&mut app, 50.0, 80.0);
    assert!(app.world().resource::<Joins>().0.is_empty(), "no room open");

    open_room(&mut app, "!open:example.test");
    click(&mut app, 50.0, 80.0);
    assert_eq!(
        std::mem::take(&mut app.world_mut().resource_mut::<Joins>().0),
        vec![CallJoinRequested {
            room_id: "!open:example.test".to_owned()
        }]
    );

    app.world_mut().resource_mut::<CallStatus>().state = CallState::Connected;
    click(&mut app, 50.0, 80.0);
    assert!(app.world().resource::<Joins>().0.is_empty(), "call held");
}

fn tab(name: &str, stream: &str) -> AudioScope {
    AudioScope::Application {
        name: name.to_owned(),
        stream: Some(stream.to_owned()),
    }
}

fn tab_shown(name: &str, stream: &str) -> AudioIndicator {
    AudioIndicator::Application {
        name: name.to_owned(),
        stream: Some(stream.to_owned()),
    }
}

/// A live share of a window playing two streams, carrying `audio`.
fn sharing_two_streams(status: &mut ControlsStatus, audio: AudioIndicator) {
    status.screen_live = true;
    status.screen_indicator = Some(indicator(audio));
    status.screen_audio_choices = vec![
        AudioScope::NoAudio,
        tab("Tab one", "11"),
        tab("Tab two", "12"),
    ];
}

fn actions(controls: &ControlsStatus) -> Vec<CallBarAction> {
    let call = CallStatus {
        room_id: None,
        state: CallState::Connected,
        participants: 0,
    };
    view_model(&call, controls)
        .expect("a connected call has a bar")
        .buttons
        .iter()
        .map(|button| button.action)
        .collect()
}

#[test]
fn the_audio_button_shows_only_while_a_share_has_audio_to_choose() {
    let mut controls = ControlsStatus::default();
    assert!(!actions(&controls).contains(&CallBarAction::ShareAudio));

    controls.screen_live = true;
    controls.screen_audio_choices = vec![AudioScope::NoAudio];
    assert!(
        !actions(&controls).contains(&CallBarAction::ShareAudio),
        "no audio is the only choice"
    );

    sharing_two_streams(&mut controls, tab_shown("Tab two", "12"));
    assert_eq!(
        actions(&controls),
        vec![
            CallBarAction::Microphone,
            CallBarAction::Camera,
            CallBarAction::Share,
            CallBarAction::ShareAudio,
            CallBarAction::FollowTab,
            CallBarAction::Leave,
        ]
    );
}

#[test]
fn the_audio_button_says_whether_the_share_carries_audio() {
    let mut controls = ControlsStatus::default();
    sharing_two_streams(&mut controls, tab_shown("Tab two", "12"));
    assert_eq!(CallBarAction::ShareAudio.label(&controls), "Audio on");
    assert!(CallBarAction::ShareAudio.active(&controls));

    sharing_two_streams(&mut controls, AudioIndicator::None);
    assert_eq!(CallBarAction::ShareAudio.label(&controls), "Audio off");
    assert!(!CallBarAction::ShareAudio.active(&controls));
}

#[test]
fn ctrl_shift_a_moves_the_share_to_the_next_choice_and_wraps_to_no_audio() {
    let mut app = connected();
    set_controls(&mut app, |status| {
        sharing_two_streams(status, AudioIndicator::None);
    });
    press(&mut app, CallBarAction::ShareAudio);
    set_controls(&mut app, |status| {
        sharing_two_streams(status, tab_shown("Tab one", "11"));
    });
    press(&mut app, CallBarAction::ShareAudio);
    set_controls(&mut app, |status| {
        sharing_two_streams(status, tab_shown("Tab two", "12"));
    });
    press(&mut app, CallBarAction::ShareAudio);
    assert_eq!(
        sent(&mut app),
        vec![
            CallControlRequest::SetShareAudio(tab("Tab one", "11")),
            CallControlRequest::SetShareAudio(tab("Tab two", "12")),
            CallControlRequest::SetShareAudio(AudioScope::NoAudio),
        ]
    );
}

#[test]
fn ctrl_shift_a_does_nothing_while_the_button_is_not_offered() {
    let mut app = connected();
    press(&mut app, CallBarAction::ShareAudio);
    assert_eq!(sent(&mut app), vec![]);
}

fn call_in(app: &mut App, room_id: &str, state: CallState) {
    *app.world_mut().resource_mut::<CallStatus>() = CallStatus {
        room_id: Some(room_id.to_owned()),
        state,
        participants: 2,
    };
}

#[test]
fn from_another_room_the_header_button_goes_back_to_the_call() {
    let mut app = joins_in(CallState::Idle);
    call_in(&mut app, "!call:example.test", CallState::Connected);
    open_room(&mut app, "!other:example.test");
    assert_eq!(label(&app), Some("Back to call"));
    assert_eq!(
        call_elsewhere(
            app.world().resource::<CallStatus>(),
            app.world().resource::<RoomOpenState>()
        ),
        Some("!call:example.test")
    );

    open_room(&mut app, "!call:example.test");
    assert_eq!(label(&app), None, "the call bar is the way out");

    open_room(&mut app, "!other:example.test");
    call_in(
        &mut app,
        "!call:example.test",
        CallState::Leaving(LeavingProgress::default()),
    );
    assert_eq!(
        label(&app),
        None,
        "a call on its way out is not gone back to"
    );
}

#[test]
fn ctrl_shift_j_from_another_room_opens_the_calls_room_and_joins_nothing() {
    let mut app = joins_in(CallState::Idle);
    app.add_message::<elementium_app::client_bridge::OpenRoomRequested>();
    call_in(&mut app, "!call:example.test", CallState::Connected);
    open_room(&mut app, "!other:example.test");
    assert_eq!(
        back_to_call_request(
            app.world().resource::<CallStatus>(),
            app.world().resource::<RoomOpenState>()
        )
        .map(|request| request.room_id),
        Some("!call:example.test".to_owned())
    );
    assert_eq!(join_keys(&mut app), vec![]);
}

#[test]
fn the_follow_button_shows_only_while_the_share_carries_one_applications_audio() {
    let mut controls = ControlsStatus::default();
    assert!(
        !actions(&controls).contains(&CallBarAction::FollowTab),
        "no share"
    );

    sharing_two_streams(&mut controls, AudioIndicator::None);
    assert!(
        !actions(&controls).contains(&CallBarAction::FollowTab),
        "no audio"
    );

    sharing_two_streams(&mut controls, AudioIndicator::SystemMix);
    assert!(
        !actions(&controls).contains(&CallBarAction::FollowTab),
        "the whole desktop has no tab to follow"
    );

    sharing_two_streams(&mut controls, tab_shown("Tab two", "12"));
    assert!(actions(&controls).contains(&CallBarAction::FollowTab));
}

#[test]
fn the_follow_button_says_whether_it_follows() {
    let mut controls = ControlsStatus::default();
    sharing_two_streams(&mut controls, tab_shown("Tab two", "12"));
    assert_eq!(CallBarAction::FollowTab.label(&controls), "Follow tab");
    assert!(!CallBarAction::FollowTab.active(&controls));

    controls.follow_active_tab = true;
    assert_eq!(CallBarAction::FollowTab.label(&controls), "Following tab");
    assert!(CallBarAction::FollowTab.active(&controls));
}

#[test]
fn ctrl_shift_f_turns_follow_on_then_off_as_the_controls_report() {
    let mut app = connected();
    set_controls(&mut app, |status| {
        sharing_two_streams(status, tab_shown("Tab two", "12"));
    });
    press(&mut app, CallBarAction::FollowTab);
    set_controls(&mut app, |status| status.follow_active_tab = true);
    press(&mut app, CallBarAction::FollowTab);
    assert_eq!(
        sent(&mut app),
        vec![
            CallControlRequest::SetFollowActiveTab(true),
            CallControlRequest::SetFollowActiveTab(false),
        ]
    );
}

#[test]
fn ctrl_shift_f_does_nothing_while_the_button_is_not_offered() {
    let mut app = connected();
    press(&mut app, CallBarAction::FollowTab);
    set_controls(&mut app, |status| {
        sharing_two_streams(status, AudioIndicator::SystemMix);
    });
    press(&mut app, CallBarAction::FollowTab);
    assert_eq!(sent(&mut app), vec![]);
}

#[test]
fn a_click_on_the_follow_button_asks_for_what_ctrl_shift_f_asks_for() {
    let mut app = connected();
    *app.world_mut().resource_mut::<CallBarHitAreas>() = areas();
    set_controls(&mut app, |status| {
        sharing_two_streams(status, tab_shown("Tab two", "12"));
    });
    click(&mut app, 600.0, 25.0);
    assert_eq!(
        sent(&mut app),
        vec![CallControlRequest::SetFollowActiveTab(true)]
    );
}

/// Signed in with no room open, so the stops are the room list plus whatever the bar adds.
fn focusable() -> App {
    let mut app = connected();
    app.add_plugins(FocusPlugin)
        .init_resource::<RoomOpenState>()
        .insert_resource(AuthState::SignedIn(AccountInfo {
            user_id: "@me:example.test".to_owned(),
            session_id: CorrelationId::new(),
        }));
    app.update();
    app
}

fn focused(app: &App) -> FocusStop {
    app.world().resource::<UiFocus>().stop
}

/// Tab until `stop` has focus, at most once round every stop there could be.
fn tab_to(app: &mut App, stop: FocusStop) -> bool {
    for _ in 0..4 {
        if focused(app) == stop {
            return true;
        }
        tap(app, &[KeyCode::Tab]);
    }
    focused(app) == stop
}

#[test]
fn tab_reaches_the_follow_button_only_while_it_shows() {
    let mut app = focusable();
    assert!(!tab_to(&mut app, FocusStop::FollowTab), "no share yet");

    set_controls(&mut app, |status| {
        sharing_two_streams(status, tab_shown("Tab two", "12"));
    });
    assert!(tab_to(&mut app, FocusStop::FollowTab));

    set_controls(&mut app, |status| {
        status.screen_live = false;
        status.screen_indicator = None;
    });
    assert!(!tab_to(&mut app, FocusStop::FollowTab), "the share ended");
}

#[test]
fn enter_or_space_on_the_focused_follow_button_toggles_it() {
    let mut app = focusable();
    set_controls(&mut app, |status| {
        sharing_two_streams(status, tab_shown("Tab two", "12"));
    });
    assert!(tab_to(&mut app, FocusStop::FollowTab));
    tap(&mut app, &[KeyCode::Enter]);
    set_controls(&mut app, |status| status.follow_active_tab = true);
    tap(&mut app, &[KeyCode::Space]);
    assert_eq!(
        sent(&mut app),
        vec![
            CallControlRequest::SetFollowActiveTab(true),
            CallControlRequest::SetFollowActiveTab(false),
        ]
    );
}

#[test]
fn enter_elsewhere_does_not_toggle_follow() {
    let mut app = focusable();
    set_controls(&mut app, |status| {
        sharing_two_streams(status, tab_shown("Tab two", "12"));
    });
    assert!(tab_to(&mut app, FocusStop::RoomList));
    tap(&mut app, &[KeyCode::Enter]);
    tap(&mut app, &[KeyCode::Space]);
    assert_eq!(sent(&mut app), vec![]);
}

fn bar_actions(controls: &ControlsStatus) -> Vec<(CallBarAction, &'static str, bool)> {
    let call = CallStatus {
        room_id: None,
        state: CallState::Connected,
        participants: 0,
    };
    view_model(&call, controls)
        .expect("a connected call has a bar")
        .buttons
        .iter()
        .map(|button| (button.action, button.label, button.active))
        .collect()
}

fn share_buttons(controls: &ControlsStatus) -> Vec<(CallBarAction, &'static str, bool)> {
    bar_actions(controls)
        .into_iter()
        .filter(|(action, ..)| matches!(action, CallBarAction::Share | CallBarAction::ShareObs))
        .collect()
}

/// The OBS button is there only when the call can take OBS, and not beside a screen share.
#[test]
fn the_obs_button_shows_only_when_the_call_can_take_obs_and_no_screen_is_shared() {
    let mut controls = ControlsStatus::default();
    assert_eq!(
        share_buttons(&controls),
        vec![(CallBarAction::Share, "Share screen", false)]
    );
    controls.stream_offered = true;
    assert_eq!(
        share_buttons(&controls),
        vec![
            (CallBarAction::Share, "Share screen", false),
            (CallBarAction::ShareObs, "Share OBS", false),
        ]
    );
    controls.screen_live = true;
    controls.screen_indicator = Some(indicator(AudioIndicator::SystemMix));
    assert_eq!(
        share_buttons(&controls),
        vec![(CallBarAction::Share, "Sharing", true)]
    );
}

/// While OBS is awaited or shared the OBS button is lit, says which, and a press stops it; the
/// screen button steps aside so the two shares cannot be started together.
#[test]
fn the_obs_button_waits_then_shares_and_a_press_stops_either() {
    let mut app = connected();
    set_controls(&mut app, |status| status.stream_offered = true);
    press(&mut app, CallBarAction::ShareObs);
    assert_eq!(sent(&mut app), vec![CallControlRequest::StartStreamShare]);

    let mut controls = ControlsStatus {
        stream_offered: true,
        stream_waiting: true,
        screen_indicator: Some(ShareIndicator::for_stream("OBS")),
        ..ControlsStatus::default()
    };
    assert_eq!(
        share_buttons(&controls),
        vec![(CallBarAction::ShareObs, "Waiting for OBS", true)]
    );
    set_controls(&mut app, |status| *status = controls.clone());
    press(&mut app, CallBarAction::ShareObs);
    assert_eq!(sent(&mut app), vec![CallControlRequest::StopScreenShare]);

    controls.stream_waiting = false;
    controls.screen_live = true;
    assert_eq!(
        share_buttons(&controls),
        vec![(CallBarAction::ShareObs, "Sharing OBS", true)]
    );
    let call = CallStatus {
        room_id: None,
        state: CallState::Connected,
        participants: 0,
    };
    let obs_icon = |controls: &ControlsStatus| {
        view_model(&call, controls).and_then(|view| {
            view.buttons
                .iter()
                .find(|b| b.action == CallBarAction::ShareObs)
                .map(|b| (b.icon, b.tone))
        })
    };
    assert_eq!(
        obs_icon(&controls),
        Some((CallIcon::StopShare, ButtonTone::Lit))
    );
    assert_eq!(
        obs_icon(&ControlsStatus {
            stream_offered: true,
            ..ControlsStatus::default()
        }),
        Some((CallIcon::Cast, ButtonTone::Plain))
    );
    set_controls(&mut app, |status| *status = controls.clone());
    press(&mut app, CallBarAction::ShareObs);
    assert_eq!(sent(&mut app), vec![CallControlRequest::StopScreenShare]);

    // A call that refused OBS's codec re-encodes it, and the button says so.
    controls.stream_transcoded = true;
    assert_eq!(
        share_buttons(&controls),
        vec![(CallBarAction::ShareObs, "OBS, re-encoding", true)]
    );
}
