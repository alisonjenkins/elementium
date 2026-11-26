//! Caps and error mapping of the Linux screen backends. No portal, display or D-Bus session:
//! the portal answer is mapped by a pure function, and the X11 cases never reach a display.
#![cfg(target_os = "linux")]
#![allow(clippy::expect_used, clippy::panic, reason = "tests fail by panicking")]

use std::sync::Arc;

use ashpd::PortalError;
use ashpd::desktop::ResponseError;
use elementium_platform::{
    CaptureStartError, PickError, PickRequest, ScreenCaptureBackend, ScreenCaptureCaps, ShareSource,
};
use elementium_screen::portal::{pick_error, start_error};
use elementium_screen::wayland::WaylandScreenBackend;
use elementium_screen::x11::{X11ScreenBackend, caps_for_session};

fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(future)
}

#[test]
fn a_portal_cancel_is_cancelled_when_picking() {
    let by_response = pick_error(ashpd::Error::Response(ResponseError::Cancelled));
    assert!(
        matches!(by_response, PickError::Cancelled),
        "{by_response:?}"
    );
    let by_dbus = pick_error(ashpd::Error::Portal(PortalError::Cancelled("no".into())));
    assert!(matches!(by_dbus, PickError::Cancelled), "{by_dbus:?}");
}

#[test]
fn a_portal_cancel_is_cancelled_when_starting() {
    let by_response = start_error(ashpd::Error::Response(ResponseError::Cancelled));
    assert!(
        matches!(by_response, CaptureStartError::Cancelled),
        "{by_response:?}"
    );
    let by_dbus = start_error(ashpd::Error::Portal(PortalError::Cancelled("no".into())));
    assert!(
        matches!(by_dbus, CaptureStartError::Cancelled),
        "{by_dbus:?}"
    );
}

#[test]
fn a_portal_denial_is_permission_denied() {
    let picking = pick_error(ashpd::Error::Portal(PortalError::NotAllowed("no".into())));
    assert!(
        matches!(picking, PickError::PermissionDenied),
        "{picking:?}"
    );
    let starting = start_error(ashpd::Error::Portal(PortalError::NotAllowed("no".into())));
    assert!(
        matches!(starting, CaptureStartError::PermissionDenied),
        "{starting:?}"
    );
}

#[test]
fn a_missing_portal_is_unsupported() {
    let name = "org.freedesktop.portal.ScreenCast"
        .try_into()
        .expect("interface name");
    let picking = pick_error(ashpd::Error::PortalNotFound(name));
    assert!(matches!(picking, PickError::Unsupported), "{picking:?}");
}

#[test]
fn any_other_portal_failure_keeps_its_cause() {
    let picking = pick_error(ashpd::Error::NoResponse);
    let PickError::Picker { source } = picking else {
        panic!("expected Picker");
    };
    assert!(
        source.downcast_ref::<ashpd::Error>().is_some(),
        "cause was erased"
    );

    let starting = start_error(ashpd::Error::Response(ResponseError::Other));
    let CaptureStartError::Backend { source } = starting else {
        panic!("expected Backend");
    };
    assert!(
        source.downcast_ref::<ashpd::Error>().is_some(),
        "cause was erased"
    );
}

#[test]
fn the_wayland_backend_offers_monitors_and_windows_but_no_application_audio() {
    assert_eq!(
        WaylandScreenBackend::default().capabilities(),
        ScreenCaptureCaps {
            monitors: true,
            windows: true,
            app_audio: false
        }
    );
}

#[test]
fn x11_captures_monitors_and_windows_on_an_x11_session() {
    assert_eq!(
        caps_for_session(false),
        ScreenCaptureCaps {
            monitors: true,
            windows: true,
            app_audio: false
        }
    );
}

#[test]
fn x11_refuses_monitors_on_a_wayland_session() {
    let caps = caps_for_session(true);
    assert!(
        !caps.monitors,
        "xcap would screenshot the whole desktop through the portal"
    );
    assert!(!caps.app_audio);
}

#[test]
fn x11_has_no_picker() {
    let request = PickRequest {
        monitors: true,
        windows: true,
    };
    let result = block_on(X11ScreenBackend.pick(request));
    assert!(matches!(result, Err(PickError::Unsupported)), "{result:?}");
}

#[test]
fn x11_names_a_source_it_does_not_recognise() {
    let source = ShareSource::Monitor {
        id: "bogus".into(),
        name: String::new(),
    };
    let result = block_on(X11ScreenBackend.start(source, Arc::new(|_| {})));
    assert!(
        matches!(&result, Err(CaptureStartError::SourceGone { source_id }) if source_id == "bogus"),
        "{result:?}"
    );
}

#[test]
fn the_x11_backend_always_offers_windows_and_never_app_audio() {
    // Monitor support depends on the session type, so only the session-independent fields are pinned.
    let caps = X11ScreenBackend.capabilities();
    assert!(caps.windows);
    assert!(!caps.app_audio);
}
