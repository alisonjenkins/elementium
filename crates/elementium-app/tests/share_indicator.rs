//! The indicator names what a share carries, audio scope included, before any share audio is
//! published (T120, FR-020).
#![cfg(not(target_arch = "wasm32"))]
#![allow(clippy::expect_used, clippy::unwrap_used)]

use bevy::prelude::*;
use elementium_app::share::SharePlugin;
use elementium_app::share::indicator::{
    AudioIndicator, ShareIndicator, ShareIndicatorState, VideoIndicator,
};
use elementium_platform::fake::FakeShareAudio;
use elementium_platform::{AudioScope, ShareAudioBackend, ShareAudioCaps, ShareSource};

fn window() -> ShareSource {
    ShareSource::Window {
        id: "w1".to_owned(),
        title: "Terminal".to_owned(),
    }
}

fn monitor() -> ShareSource {
    ShareSource::Monitor {
        id: "m1".to_owned(),
        name: "DP-1".to_owned(),
    }
}

fn audio_with(application: bool, system_mix: bool) -> FakeShareAudio {
    FakeShareAudio {
        caps: ShareAudioCaps {
            application,
            system_mix,
        },
        ..FakeShareAudio::default()
    }
}

#[test]
fn a_window_share_states_application_audio() {
    let audio = audio_with(true, true);

    let indicator = ShareIndicator::for_share(window(), audio.scope_for(&window()));

    assert_eq!(
        indicator.video,
        VideoIndicator::Window {
            title: "Terminal".to_owned()
        }
    );
    assert_eq!(
        indicator.audio,
        AudioIndicator::Application {
            name: "Terminal".to_owned(),
            stream: None
        }
    );
    assert!(indicator.text().contains("Terminal"));
    assert!(indicator.text().to_lowercase().contains("only"));
}

#[test]
fn a_monitor_share_states_system_audio() {
    let audio = audio_with(true, true);

    let indicator = ShareIndicator::for_share(monitor(), audio.scope_for(&monitor()));

    assert_eq!(
        indicator.video,
        VideoIndicator::Monitor {
            name: "DP-1".to_owned()
        }
    );
    assert_eq!(indicator.audio, AudioIndicator::SystemMix);
    assert!(indicator.text().contains("DP-1"));
    assert!(indicator.text().to_lowercase().contains("system"));
}

#[test]
fn no_audio_capability_states_no_audio() {
    let audio = audio_with(false, false);

    let for_window = ShareIndicator::for_share(window(), audio.scope_for(&window()));
    let for_monitor = ShareIndicator::for_share(monitor(), audio.scope_for(&monitor()));

    assert_eq!(for_window.audio, AudioIndicator::None);
    assert_eq!(for_monitor.audio, AudioIndicator::None);
    assert!(for_window.text().to_lowercase().contains("no audio"));
}

#[test]
fn the_scope_is_known_without_starting_audio() {
    let audio = audio_with(true, true);
    // A start that would be consumed if the indicator needed audio to be running.
    audio
        .start
        .set(elementium_platform::ShareAudioError::Cancelled);

    let scope = audio.scope_for(&window());
    let _indicator = ShareIndicator::for_share(window(), scope);

    // The scripted refusal is still pending: the next start consumes it.
    let started = futures_util::FutureExt::now_or_never(
        audio.start(AudioScope::SystemMix, std::sync::Arc::new(|_| {})),
    )
    .expect("fake resolves at once");
    assert!(started.is_err());
}

#[test]
fn audio_may_not_publish_until_the_indicator_is_shown() {
    let mut state = ShareIndicatorState::default();
    assert!(!state.audio_may_publish());

    let scope = audio_with(true, true).scope_for(&window());
    state.show(ShareIndicator::for_share(window(), scope));

    assert!(state.audio_may_publish());
    assert_eq!(
        state.current().map(|i| i.audio.clone()),
        Some(AudioIndicator::Application {
            name: "Terminal".to_owned(),
            stream: None
        })
    );

    state.clear();
    assert!(!state.audio_may_publish());
    assert!(state.current().is_none());
}

#[test]
fn the_plugin_registers_the_indicator_resource() {
    let mut app = App::new();
    app.add_plugins(SharePlugin);

    assert!(app.world().contains_resource::<ShareIndicatorState>());
}
