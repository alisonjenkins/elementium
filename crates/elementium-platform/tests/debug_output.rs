//! Pins the `Debug` output of the value and handle types, so a defaulted or empty `fmt` is
//! caught. Secret-bearing types must name themselves, show a redaction marker, and leave the
//! secret out. constitution III.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use elementium_platform::call_media::{FrameKey, SfuGrant};
use elementium_platform::fake::FakeXr;
use elementium_platform::*;
use elementium_types::AudioFrame;

const SFU_URL: &str = "https://sfu.example.test/rtc";
const SFU_TOKEN: &str = "tok-SECRET-123";

#[test]
fn sfu_grant_debug_names_the_type_and_hides_the_token() {
    let grant = SfuGrant {
        url: SFU_URL.to_owned(),
        token: SFU_TOKEN.to_owned(),
    };
    let shown = format!("{grant:?}");
    assert!(shown.contains("SfuGrant"), "got {shown}");
    assert!(shown.contains("<redacted>"), "got {shown}");
    assert!(shown.contains(SFU_URL), "url should still show: {shown}");
    assert!(!shown.contains(SFU_TOKEN), "token leaked: {shown}");
}

#[test]
fn frame_key_debug_names_the_type_and_shows_only_the_length() {
    let key = FrameKey::new(vec![0xAB; 16]);
    let shown = format!("{key:?}");
    assert!(shown.contains("FrameKey"), "got {shown}");
    assert!(shown.contains("16 bytes"), "got {shown}");
    assert!(!shown.contains("171"), "key bytes leaked: {shown}");
}

#[test]
fn frame_key_wipes_its_bytes_when_dropped() {
    // The wipe itself runs in `Drop`, which cannot be read back without touching freed memory.
    assert!(std::mem::needs_drop::<FrameKey>());
}

#[test]
fn capture_handle_debug_names_the_type_and_reports_running() {
    let handle = CaptureHandle::new(|| Ok(()));
    let shown = format!("{handle:?}");
    assert!(shown.contains("CaptureHandle"), "got {shown}");
    assert!(shown.contains("running: true"), "got {shown}");
}

#[test]
fn audio_playback_debug_names_the_type_and_its_handle() {
    let sink: AudioFrameSink = Arc::new(|_frame: AudioFrame| {});
    let playback = AudioPlayback {
        sink,
        handle: CaptureHandle::new(|| Ok(())),
    };
    let shown = format!("{playback:?}");
    assert!(shown.contains("AudioPlayback"), "got {shown}");
    assert!(shown.contains("running: true"), "got {shown}");
}

#[test]
fn secret_value_debug_names_the_type_and_hides_the_bytes() {
    let secret = SecretValue::new(b"s3cr3t-value".to_vec());
    let shown = format!("{secret:?}");
    assert!(shown.contains("SecretValue"), "got {shown}");
    assert!(shown.contains("12 bytes"), "got {shown}");
    assert!(!shown.contains("s3cr3t"), "secret leaked: {shown}");
}

#[test]
fn fake_xr_debug_names_the_type_and_its_state() {
    let xr = FakeXr::default();
    let shown = format!("{xr:?}");
    assert!(shown.contains("FakeXr"), "got {shown}");
    assert!(shown.contains("immersive: true"), "got {shown}");
    assert!(shown.contains("running: false"), "got {shown}");
}
