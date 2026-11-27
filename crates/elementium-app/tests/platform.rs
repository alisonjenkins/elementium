//! Constitution VI: the app reaches platform back-ends through `PlatformBackends`, which
//! builds them without touching hardware and wraps every one in `Traced`.
#![cfg(target_os = "linux")]
// A test that cannot set itself up should stop loudly.
#![allow(clippy::expect_used)]

use elementium_app::platform::PlatformBackends;
use elementium_observability_test::LogCapture;
use elementium_platform::SecretGetError;
use elementium_types::CorrelationId;

#[test]
fn building_opens_nothing() {
    let capture = LogCapture::new();
    capture.run(|| {
        let _backends = PlatformBackends::builder()
            .correlation_id(CorrelationId::new())
            .build();
    });

    // Every platform call opens a span; none open means no back-end was asked anything, so
    // no portal, camera, microphone or keyring was reached.
    assert!(
        capture.spans().is_empty(),
        "building made platform calls: {:?}",
        capture.spans()
    );
}

#[test]
fn every_backend_it_returns_is_traced() {
    let backends = PlatformBackends::builder()
        .correlation_id(CorrelationId::new())
        .build();
    let capture = LogCapture::new();
    capture.run(|| {
        backends.screen.as_ref().expect("screen").capabilities();
        backends
            .share_audio
            .as_ref()
            .expect("share audio")
            .capabilities();
        backends.audio.as_ref().expect("audio").capabilities();
        backends.camera.as_ref().expect("camera").capabilities();
        backends.encoders.as_ref().expect("encoders").capabilities();
        backends.decoders.as_ref().expect("decoders").capabilities();
        backends.secrets.as_ref().expect("secrets").capabilities();
        backends
            .call_media
            .as_ref()
            .expect("call media")
            .capabilities();
    });

    for span in [
        "screen.capabilities",
        "share_audio.capabilities",
        "audio_devices.capabilities",
        "camera.capabilities",
        "encoder_factory.capabilities",
        "decoder_factory.capabilities",
        "secret.capabilities",
        "call_media.capabilities",
    ] {
        assert!(capture.find_span(span).is_some(), "no span named {span}");
    }
}

// Tests run with the session bus pointed nowhere, so Secret Service is unreachable here.
#[test]
fn without_secret_service_the_secret_store_stays_closed_until_it_has_a_passphrase() {
    let backends = PlatformBackends::builder()
        .correlation_id(CorrelationId::new())
        .build();
    let secrets = backends.secrets.as_ref().expect("secrets");
    let capture = LogCapture::new();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime");

    let result = capture.run(|| runtime.block_on(secrets.get("session")));

    assert!(
        matches!(result, Err(SecretGetError::Locked)),
        "expected Locked, got {result:?}"
    );
    assert!(capture.find_span("secret.get").is_some());
}

#[test]
fn builder_debug_hides_the_passphrase() {
    let builder = PlatformBackends::builder().secret_passphrase("hunter2-passphrase".to_owned());
    let shown = format!("{builder:?}");
    assert!(
        !shown.contains("hunter2-passphrase"),
        "passphrase in Debug: {shown}"
    );
}
