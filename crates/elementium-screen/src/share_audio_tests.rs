//! Tests for the `PipeWire` share-audio backend in `share.rs`. No `PipeWire` daemon: the audio
//! graph is a list handed in.

use std::sync::Arc;

use elementium_media::pipewire_nodes::{AudioSourceClass, PipewireAudioSource};
use elementium_platform::{
    AudioScope, ShareAudioBackend, ShareAudioCaps, ShareAudioError, ShareSource,
};

use super::{PipewireShareAudio, scope_for_source, select_node};

const OWN_PID: u32 = 100;

fn app(node_id: u32, name: &str, pid: Option<u32>) -> PipewireAudioSource {
    PipewireAudioSource {
        node_id,
        name: name.to_owned(),
        description: String::new(),
        class: AudioSourceClass::AppStream,
        serial: 0,
        media_name: String::new(),
        application_name: String::new(),
        application_pid: pid,
        client_pid: None,
    }
}

fn sink(node_id: u32) -> PipewireAudioSource {
    PipewireAudioSource {
        node_id,
        name: "alsa_output.pci".to_owned(),
        description: String::new(),
        class: AudioSourceClass::Sink,
        serial: 0,
        media_name: String::new(),
        application_name: String::new(),
        application_pid: None,
        client_pid: None,
    }
}

fn window(title: &str) -> ShareSource {
    ShareSource::Window {
        id: "1".into(),
        title: title.into(),
    }
}

fn monitor() -> ShareSource {
    ShareSource::Monitor {
        id: "1".into(),
        name: "DP-1".into(),
    }
}

#[test]
fn caps_offer_application_audio_but_not_a_desktop_mix_that_would_echo() {
    let backend = PipewireShareAudio::with_lister(Arc::new(|| Ok(Vec::new())), OWN_PID);
    assert_eq!(
        backend.capabilities(),
        ShareAudioCaps {
            application: true,
            system_mix: false
        }
    );
}

#[test]
fn a_window_takes_the_audio_of_the_application_named_in_its_title() {
    let nodes = [sink(1), app(2, "Zen", Some(7)), app(3, "mpv", Some(8))];
    let scope = scope_for_source(&window("Some page - Zen Browser"), &nodes, OWN_PID);
    assert_eq!(
        scope,
        AudioScope::Application {
            name: "Zen".into(),
            stream: None
        }
    );
}

#[test]
fn a_window_with_no_matching_application_carries_no_audio() {
    let nodes = [sink(1), app(2, "mpv", Some(8))];
    let scope = scope_for_source(&window("Terminal"), &nodes, OWN_PID);
    assert_eq!(scope, AudioScope::NoAudio);
}

#[test]
fn elementiums_own_stream_is_never_matched() {
    let nodes = [app(2, "Elementium", Some(OWN_PID))];
    let scope = scope_for_source(&window("Elementium"), &nodes, OWN_PID);
    assert_eq!(scope, AudioScope::NoAudio);
}

#[test]
fn a_monitor_carries_no_audio_because_the_mix_would_include_our_playback() {
    let nodes = [sink(1), app(2, "Zen", Some(7))];
    assert_eq!(
        scope_for_source(&monitor(), &nodes, OWN_PID),
        AudioScope::NoAudio
    );
}

#[test]
fn the_longest_matching_name_wins() {
    let nodes = [app(2, "Zen", Some(7)), app(3, "Zen Browser", Some(9))];
    let scope = scope_for_source(&window("Zen Browser"), &nodes, OWN_PID);
    assert_eq!(
        scope,
        AudioScope::Application {
            name: "Zen Browser".into(),
            stream: None
        }
    );
}

#[test]
fn an_application_scope_selects_that_applications_stream() {
    let nodes = [sink(1), app(2, "Zen", Some(7)), app(3, "mpv", Some(8))];
    let scope = AudioScope::Application {
        name: "mpv".into(),
        stream: None,
    };
    assert_eq!(
        select_node(&scope, &nodes, OWN_PID).map(|n| n.node_id).ok(),
        Some(3)
    );
}

#[test]
fn an_application_scope_never_selects_our_own_stream() {
    let nodes = [app(2, "Zen", Some(OWN_PID))];
    let scope = AudioScope::Application {
        name: "Zen".into(),
        stream: None,
    };
    assert!(matches!(
        select_node(&scope, &nodes, OWN_PID),
        Err(ShareAudioError::ScopeUnavailable { .. })
    ));
}

#[test]
fn an_application_with_no_stream_is_unavailable() {
    let scope = AudioScope::Application {
        name: "gone".into(),
        stream: None,
    };
    assert!(matches!(
        select_node(&scope, &[sink(1)], OWN_PID),
        Err(ShareAudioError::ScopeUnavailable { .. })
    ));
}

#[test]
fn the_desktop_mix_and_no_audio_are_refused() {
    let nodes = [sink(1), app(2, "Zen", Some(7))];
    for scope in [AudioScope::SystemMix, AudioScope::NoAudio] {
        assert!(
            matches!(
                select_node(&scope, &nodes, OWN_PID),
                Err(ShareAudioError::ScopeUnavailable { scope: refused }) if refused == scope
            ),
            "{scope:?} must be refused"
        );
    }
}

#[test]
fn scope_for_asks_the_graph_it_was_given() {
    let backend =
        PipewireShareAudio::with_lister(Arc::new(|| Ok(vec![app(2, "Zen", Some(7))])), OWN_PID);
    assert_eq!(
        backend.scope_for(&window("Zen")),
        AudioScope::Application {
            name: "Zen".into(),
            stream: None
        }
    );
}
