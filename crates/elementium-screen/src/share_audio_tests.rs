//! Tests for the `PipeWire` share-audio backend in `share.rs`. No `PipeWire` daemon: the audio
//! graph is a list handed in.

use std::sync::Arc;

use elementium_media::pipewire_nodes::{AudioSourceClass, PipewireAudioSource};
use elementium_platform::{
    AudioScope, ShareAudioBackend, ShareAudioCaps, ShareAudioError, ShareSource, WindowOwner,
    WindowOwnerResolver,
};

use super::{
    PipewireShareAudio, scope_for_source, select_node, share_audio_activity, share_audio_choices,
};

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
        virtual_output: false,
        running: false,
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
        virtual_output: false,
        running: false,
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
    let scope = scope_for_source(&window("Some page - Zen Browser"), &nodes, OWN_PID, None);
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
    let scope = scope_for_source(&window("Terminal"), &nodes, OWN_PID, None);
    assert_eq!(scope, AudioScope::NoAudio);
}

#[test]
fn elementiums_own_stream_is_never_matched() {
    let nodes = [app(2, "Elementium", Some(OWN_PID))];
    let scope = scope_for_source(&window("Elementium"), &nodes, OWN_PID, None);
    assert_eq!(scope, AudioScope::NoAudio);
}

#[test]
fn a_monitor_carries_no_audio_because_the_mix_would_include_our_playback() {
    let nodes = [sink(1), app(2, "Zen", Some(7))];
    assert_eq!(
        scope_for_source(&monitor(), &nodes, OWN_PID, None),
        AudioScope::NoAudio
    );
}

#[test]
fn the_longest_matching_name_wins() {
    let nodes = [app(2, "Zen", Some(7)), app(3, "Zen Browser", Some(9))];
    let scope = scope_for_source(&window("Zen Browser"), &nodes, OWN_PID, None);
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

fn stream(node_id: u32, serial: u64, pid: Option<u32>, media: &str) -> PipewireAudioSource {
    PipewireAudioSource {
        serial,
        media_name: media.to_owned(),
        application_name: "Browser".to_owned(),
        ..app(node_id, "Browser", pid)
    }
}

fn owner(pid: u32, title: &str) -> WindowOwner {
    WindowOwner {
        pid,
        app_id: Some("browser".to_owned()),
        title: Some(title.to_owned()),
    }
}

fn picked(name: &str, key: &str) -> AudioScope {
    AudioScope::Application {
        name: name.to_owned(),
        stream: Some(key.to_owned()),
    }
}

#[test]
fn the_owners_tab_named_in_the_window_title_is_picked() {
    let nodes = [
        stream(2, 21, Some(7), "Cooking video"),
        stream(3, 22, Some(7), "Music player"),
        stream(4, 23, Some(8), "Music player"),
    ];
    let scope = scope_for_source(
        &window("Shared window"),
        &nodes,
        OWN_PID,
        Some(&owner(7, "Music player - Browser")),
    );
    assert_eq!(scope, picked("Browser: Music player", "22"));
}

#[test]
fn an_owner_found_by_its_client_pid_is_matched() {
    let mut node = stream(2, 21, None, "");
    node.client_pid = Some(7);
    let scope = scope_for_source(&window("x"), &[node], OWN_PID, Some(&owner(7, "Anything")));
    assert_eq!(scope, picked("Browser", "21"));
}

#[test]
fn an_owner_with_one_stream_gets_it_whatever_the_title() {
    let nodes = [
        stream(2, 21, Some(7), "Lecture"),
        stream(3, 22, Some(8), "Other"),
    ];
    let scope = scope_for_source(&window("x"), &nodes, OWN_PID, Some(&owner(7, "Untitled")));
    assert_eq!(scope, picked("Browser: Lecture", "21"));
}

#[test]
fn an_owner_with_several_tabs_and_no_title_match_carries_no_audio() {
    let nodes = [
        stream(2, 21, Some(7), "Tab one"),
        stream(3, 22, Some(7), "Tab two"),
    ];
    let scope = scope_for_source(&window("x"), &nodes, OWN_PID, Some(&owner(7, "Settings")));
    assert_eq!(scope, AudioScope::NoAudio);
}

#[test]
fn an_owner_with_no_stream_carries_no_audio_even_if_another_app_matches_the_title() {
    let nodes = [app(2, "Zen", Some(8))];
    let scope = scope_for_source(&window("Zen"), &nodes, OWN_PID, Some(&owner(7, "Zen")));
    assert_eq!(scope, AudioScope::NoAudio);
}

#[test]
fn our_own_stream_is_excluded_by_its_client_pid_too() {
    let mut ours = stream(2, 21, None, "Call");
    ours.client_pid = Some(OWN_PID);
    assert!(share_audio_choices(&[ours.clone()], OWN_PID, None).is_empty());
    let scope = AudioScope::Application {
        name: "Browser".into(),
        stream: Some("21".into()),
    };
    assert!(select_node(&scope, &[ours], OWN_PID).is_err());
}

#[test]
fn choices_list_the_owners_streams_first_and_never_a_sink() {
    let nodes = [
        sink(1),
        stream(2, 21, Some(8), "Elsewhere"),
        stream(3, 22, Some(7), "Mine"),
    ];
    assert_eq!(
        share_audio_choices(&nodes, OWN_PID, Some(&owner(7, "Mine"))),
        [
            picked("Browser: Mine", "22"),
            picked("Browser: Elsewhere", "21")
        ]
    );
}

#[test]
fn a_stream_scope_selects_by_serial_not_by_name() {
    let nodes = [
        stream(2, 21, Some(7), "Tab one"),
        stream(3, 22, Some(7), "Tab two"),
    ];
    assert_eq!(
        select_node(&picked("Browser: Tab two", "22"), &nodes, OWN_PID)
            .map(|n| n.node_id)
            .ok(),
        Some(3)
    );
}

#[test]
fn a_stream_with_no_serial_is_keyed_by_its_node_id() {
    let nodes = [stream(5, 0, Some(7), "Tab")];
    assert_eq!(
        share_audio_choices(&nodes, OWN_PID, None),
        [picked("Browser: Tab", "node-5")]
    );
    assert!(select_node(&picked("Browser: Tab", "node-5"), &nodes, OWN_PID).is_ok());
}

struct Owns(WindowOwner);

impl WindowOwnerResolver for Owns {
    fn owner_of(&self, _source: &ShareSource) -> Option<WindowOwner> {
        Some(self.0.clone())
    }
}

#[test]
fn the_backend_asks_its_resolver_and_offers_nothing_for_a_monitor() {
    let backend = PipewireShareAudio::with_lister(
        Arc::new(|| {
            Ok(vec![
                stream(2, 21, Some(7), "Tab one"),
                stream(3, 22, Some(7), "Tab two"),
            ])
        }),
        OWN_PID,
    )
    .with_window_owner(Arc::new(Owns(owner(7, "Tab two - Browser"))));
    assert_eq!(
        backend.scope_for(&window("x")),
        picked("Browser: Tab two", "22")
    );
    assert_eq!(backend.choices(&window("x")).len(), 2);
    assert!(backend.choices(&monitor()).is_empty());
}

/// An effect chain's output is a `Stream/Output/Audio` node like any app's, but it carries
/// the whole mix going to the device, the call's own playback included.
fn effect_output(node_id: u32) -> PipewireAudioSource {
    PipewireAudioSource {
        description: "Surround effect".to_owned(),
        serial: u64::from(node_id),
        virtual_output: true,
        ..app(node_id, "effect_output.surround", None)
    }
}

#[test]
fn a_virtual_or_effect_output_is_never_offered_matched_or_selected() {
    let nodes = [effect_output(4), stream(5, 51, Some(7), "Tab")];
    assert_eq!(
        share_audio_choices(&nodes, OWN_PID, None),
        [picked("Browser: Tab", "51")]
    );
    assert_eq!(
        scope_for_source(&window("Surround effect"), &nodes, OWN_PID, None),
        AudioScope::NoAudio
    );
    let effect = AudioScope::Application {
        name: "effect_output.surround".into(),
        stream: Some("4".into()),
    };
    assert!(select_node(&effect, &nodes, OWN_PID).is_err());
}

fn playing(node: PipewireAudioSource) -> PipewireAudioSource {
    PipewireAudioSource {
        running: true,
        ..node
    }
}

#[test]
fn activity_lists_the_choices_with_whether_each_plays_grouped_by_process() {
    let mut by_client = playing(stream(6, 61, None, "Track"));
    by_client.client_pid = Some(8);
    let nodes = [
        sink(1),
        stream(4, 41, Some(7), "Paused tab"),
        playing(stream(5, 51, Some(7), "Video tab")),
        by_client,
        playing(app(9, "player", None)),
        playing(stream(10, 0, Some(OWN_PID), "Our call")),
        playing(effect_output(11)),
    ];
    let activity = share_audio_activity(&nodes, OWN_PID);
    let seen: Vec<_> = activity
        .iter()
        .map(|a| (a.scope.clone(), a.application.as_str(), a.playing))
        .collect();
    assert_eq!(
        seen,
        [
            (picked("Browser: Paused tab", "41"), "pid-7", false),
            (picked("Browser: Video tab", "51"), "pid-7", true),
            (picked("Browser: Track", "61"), "pid-8", true),
            (picked("player", "node-9"), "name-player", true),
        ]
    );
}

#[test]
fn the_backend_reports_activity_for_a_window_but_none_for_a_monitor() {
    let backend = PipewireShareAudio::with_lister(
        Arc::new(|| Ok(vec![playing(stream(2, 21, Some(7), "Tab"))])),
        OWN_PID,
    );
    assert_eq!(backend.stream_activity(&window("x")).len(), 1);
    assert!(backend.stream_activity(&monitor()).is_empty());
}
