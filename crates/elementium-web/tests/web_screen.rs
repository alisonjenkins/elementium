//! Pure logic of the web screen-share backends: the request, the picked-source mapping, error
//! mapping, audio caps and scope, and the table of picked shares. Nothing here, native or
//! wasm, calls `getDisplayMedia`; the JS-facing parts are not covered.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use elementium_platform::{
    AudioScope, PickError, PickRequest, ScreenCaptureCaps, ShareAudioCaps, ShareSource,
};
use elementium_web::constraints::Constraint;
use elementium_web::screen::{
    Shares, display_request, pick_error, scope_for_source, screen_caps, share_audio_caps,
    source_from_surface,
};

#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::{wasm_bindgen_test, wasm_bindgen_test_configure};

#[cfg(target_arch = "wasm32")]
wasm_bindgen_test_configure!(run_in_browser);

const CHROME: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) \
                      Chrome/131.0.0.0 Safari/537.36";
const EDGE: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like \
                    Gecko) Chrome/131.0.0.0 Safari/537.36 Edg/131.0.0.0";
const FIREFOX: &str = "Mozilla/5.0 (X11; Linux x86_64; rv:133.0) Gecko/20100101 Firefox/133.0";
const SAFARI: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 \
                      (KHTML, like Gecko) Version/18.1 Safari/605.1.15";

#[cfg_attr(not(target_arch = "wasm32"), test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn both_kinds_leave_the_choice_to_the_picker_and_ask_for_audio() {
    let request = display_request(PickRequest {
        monitors: true,
        windows: true,
    })
    .unwrap();
    assert_eq!(request.video, Some(Constraint::Bool(true)));
    // The share must not carry Elementium's own playback back to the call (echo).
    assert_eq!(
        request.audio.unwrap().get("suppressLocalAudioPlayback"),
        Some(&Constraint::Bool(true))
    );
}

#[cfg_attr(not(target_arch = "wasm32"), test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn one_kind_is_passed_as_a_display_surface_hint() {
    let windows = display_request(PickRequest {
        monitors: false,
        windows: true,
    })
    .unwrap();
    assert_eq!(
        windows.video.unwrap().get("displaySurface"),
        Some(&Constraint::Text("window".to_owned()))
    );
    let monitors = display_request(PickRequest {
        monitors: true,
        windows: false,
    })
    .unwrap();
    assert_eq!(
        monitors.video.unwrap().get("displaySurface"),
        Some(&Constraint::Text("monitor".to_owned()))
    );
}

#[cfg_attr(not(target_arch = "wasm32"), test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn asking_for_nothing_is_unsupported() {
    assert!(matches!(
        display_request(PickRequest {
            monitors: false,
            windows: false
        }),
        Err(PickError::Unsupported)
    ));
}

#[cfg_attr(not(target_arch = "wasm32"), test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn display_surface_decides_monitor_or_window() {
    assert_eq!(
        source_from_surface("s1", Some("monitor"), "Screen 1"),
        ShareSource::Monitor {
            id: "s1".to_owned(),
            name: "Screen 1".to_owned()
        }
    );
    for surface in ["window", "browser"] {
        assert_eq!(
            source_from_surface("s2", Some(surface), "Docs"),
            ShareSource::Window {
                id: "s2".to_owned(),
                title: "Docs".to_owned()
            },
            "{surface}"
        );
    }
}

#[cfg_attr(not(target_arch = "wasm32"), test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn a_browser_that_hides_the_surface_or_label_still_names_the_source() {
    assert_eq!(
        source_from_surface("s3", None, ""),
        ShareSource::Monitor {
            id: "s3".to_owned(),
            name: "Screen".to_owned()
        }
    );
    assert_eq!(
        source_from_surface("s4", Some("window"), ""),
        ShareSource::Window {
            id: "s4".to_owned(),
            title: "Window".to_owned()
        }
    );
}

#[cfg_attr(not(target_arch = "wasm32"), test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn dismissing_the_picker_is_cancelled_but_a_system_block_is_permission_denied() {
    // The browser raises the same name for both; only the message tells them apart.
    assert!(matches!(
        pick_error("NotAllowedError", "Permission denied"),
        PickError::Cancelled
    ));
    assert!(matches!(
        pick_error("NotAllowedError", "Permission denied by system"),
        PickError::PermissionDenied
    ));
    assert!(matches!(
        pick_error("AbortError", "Starting videoinput failed"),
        PickError::Cancelled
    ));
    assert!(matches!(
        pick_error("SecurityError", ""),
        PickError::PermissionDenied
    ));
    assert!(matches!(
        pick_error("NotFoundError", ""),
        PickError::Unsupported
    ));
}

#[cfg_attr(not(target_arch = "wasm32"), test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn unrecognised_picker_failures_keep_name_and_message() {
    let PickError::Picker { source } = pick_error("TypeError", "bad options") else {
        panic!("expected Picker");
    };
    let text = source.to_string();
    assert!(
        text.contains("TypeError") && text.contains("bad options"),
        "{text}"
    );
}

#[cfg_attr(not(target_arch = "wasm32"), test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn only_chromium_browsers_are_reported_to_supply_share_audio() {
    let supplied = ShareAudioCaps {
        application: true,
        system_mix: true,
    };
    assert_eq!(share_audio_caps(CHROME), supplied);
    assert_eq!(share_audio_caps(EDGE), supplied);
    assert_eq!(share_audio_caps(FIREFOX), ShareAudioCaps::default());
    assert_eq!(share_audio_caps(SAFARI), ShareAudioCaps::default());
    assert_eq!(share_audio_caps(""), ShareAudioCaps::default());
}

#[cfg_attr(not(target_arch = "wasm32"), test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn screen_caps_follow_display_media_and_audio_support() {
    assert_eq!(
        screen_caps(true, true),
        ScreenCaptureCaps {
            monitors: true,
            windows: true,
            app_audio: true
        }
    );
    assert!(!screen_caps(true, false).app_audio);
    assert_eq!(screen_caps(false, true), ScreenCaptureCaps::default());
}

#[cfg_attr(not(target_arch = "wasm32"), test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn scope_follows_what_the_share_actually_carries() {
    let monitor = ShareSource::Monitor {
        id: "m".to_owned(),
        name: "Screen".to_owned(),
    };
    let window = ShareSource::Window {
        id: "w".to_owned(),
        title: "Docs".to_owned(),
    };
    assert_eq!(scope_for_source(&monitor, true), AudioScope::SystemMix);
    assert_eq!(
        scope_for_source(&window, true),
        AudioScope::Application {
            name: "Docs".to_owned(),
            stream: None
        }
    );
    assert_eq!(scope_for_source(&monitor, false), AudioScope::NoAudio);
    assert_eq!(scope_for_source(&window, false), AudioScope::NoAudio);
}

#[cfg_attr(not(target_arch = "wasm32"), test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn shares_hand_out_unique_ids_and_release_on_remove() {
    let mut shares = Shares::default();
    let first = shares.insert("a");
    let second = shares.insert("b");
    assert_ne!(first, second);
    assert_eq!(shares.get(&first), Some("a"));
    assert_eq!(shares.latest(), Some("b"));
    assert_eq!(shares.remove(&second), Some("b"));
    assert_eq!(shares.get(&second), None);
    assert_eq!(shares.latest(), Some("a"));
    assert_eq!(shares.remove(&second), None);
}
