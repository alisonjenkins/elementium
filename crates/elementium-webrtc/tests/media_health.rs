//! Every media-health field of `contracts/call-diagnostics.md` reaches the log with the
//! value the stream earned.
//!
//! The stream is scripted -- counters fed exactly what a ten-second window of a known call
//! would feed them -- so each expected value is arithmetic, not a measurement. A field that
//! is missing, misnamed or computed over the wrong window fails here instead of showing up
//! as a flat line on the graph the M2 diagnosis reads.

#![allow(clippy::expect_used)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use elementium_observability_test::{CapturedEvent, LogCapture};
use elementium_types::MediaTrackKey;
use elementium_webrtc::engine::{DIAGNOSTICS_INTERVAL, DiagnosticsReporter};
use elementium_webrtc::video_pipeline::{LinkHealth, PcDiagnostics};

const VIDEO_CLOCK_HZ: u32 = 90_000;
const AUDIO_CLOCK_HZ: u32 = 48_000;

/// The moment `intervals` reporting windows after `t0`.
fn after(t0: Instant, intervals: u32) -> Instant {
    t0.checked_add(
        DIAGNOSTICS_INTERVAL
            .checked_mul(intervals)
            .expect("duration fits"),
    )
    .expect("instant fits")
}

/// One report, after one full interval, from `diagnostics`.
fn one_window(diagnostics: &Arc<PcDiagnostics>) -> Vec<CapturedEvent> {
    let t0 = Instant::now();
    let capture = LogCapture::new();
    capture.run(|| {
        let mut reporter = DiagnosticsReporter::new("pc-1".to_owned(), Arc::clone(diagnostics), t0);
        reporter.tick(after(t0, 1));
        // The final report on drop is not under test here.
        std::mem::forget(reporter);
    });
    capture
        .events()
        .into_iter()
        .filter(|e| e.message() == Some("call-diagnostics"))
        .collect()
}

fn line<'a>(lines: &'a [CapturedEvent], scope: &str) -> &'a CapturedEvent {
    lines
        .iter()
        .find(|e| e.field("scope") == Some(scope))
        .expect("a call-diagnostics line with the wanted scope")
}

fn assert_field(event: &CapturedEvent, name: &str, expected: &str) {
    assert_eq!(
        event.field(name),
        Some(expected),
        "field {name} on {:?}",
        event.field("scope")
    );
}

/// Ten seconds of a 30 fps camera: 300 frames written, 2 PLIs in, both answered, and the
/// SFU reporting 2.5 % loss at 42 ms round trip.
#[test]
fn outbound_video_reports_fps_pli_loss_and_rtt() {
    let diagnostics = Arc::new(PcDiagnostics::default());
    let camera = diagnostics.outbound(MediaTrackKey::camera());
    let t0 = Instant::now();
    for _ in 0..298 {
        camera.record_frame_written(t0, false, 1000);
    }
    camera.record_keyframe_request(t0);
    camera.record_keyframe_request(t0);
    camera.record_frame_written(t0, true, 5000);
    camera.record_frame_written(t0, true, 5000);
    camera.set_link(LinkHealth::from_rtcp(
        Some(0.025),
        Some(Duration::from_millis(42)),
        None,
        VIDEO_CLOCK_HZ,
    ));

    let lines = one_window(&diagnostics);
    let out = line(&lines, "outbound_video");
    assert_field(out, "fps_sent", "30.0");
    assert_field(out, "keyframe_requests_received", "2");
    assert_field(out, "keyframe_requests_answered", "2");
    assert_field(out, "packet_loss_pct", "2.5");
    assert_field(out, "rtt_ms", "42");
}

/// A link nobody has reported on yet is absent, not a clean zero.
#[test]
fn unmeasured_link_health_is_absent_not_zero() {
    let diagnostics = Arc::new(PcDiagnostics::default());
    diagnostics
        .outbound(MediaTrackKey::camera())
        .record_frame_written(Instant::now(), false, 10);

    let lines = one_window(&diagnostics);
    let out = line(&lines, "outbound_video");
    assert_eq!(out.field("packet_loss_pct"), None);
    assert_eq!(out.field("rtt_ms"), None);
}

/// Ten seconds of a remote camera: 150 frames drawn is 15 fps, 900 RTP ticks of jitter at
/// 90 kHz is 10 ms, and 5 % of packets lost.
#[test]
fn inbound_video_reports_fps_shown_jitter_and_loss() {
    let diagnostics = Arc::new(PcDiagnostics::default());
    let inbound = diagnostics.inbound("4");
    for _ in 0..150 {
        inbound.record_shown();
    }
    inbound.set_link(LinkHealth::from_rtcp(
        Some(0.05),
        None,
        Some(900),
        VIDEO_CLOCK_HZ,
    ));

    let lines = one_window(&diagnostics);
    let inb = line(&lines, "inbound_video");
    assert_field(inb, "fps_shown", "15.0");
    assert_field(inb, "jitter_ms", "10.0");
    assert_field(inb, "packet_loss_pct", "5.0");
}

/// A second window reports its own frame rate, not the call's average.
#[test]
fn fps_shown_is_per_window() {
    let diagnostics = Arc::new(PcDiagnostics::default());
    let inbound = diagnostics.inbound("4");
    let t0 = Instant::now();
    let capture = LogCapture::new();
    capture.run(|| {
        let mut reporter =
            DiagnosticsReporter::new("pc-1".to_owned(), Arc::clone(&diagnostics), t0);
        for _ in 0..300 {
            inbound.record_shown();
        }
        reporter.tick(after(t0, 1));
        for _ in 0..100 {
            inbound.record_shown();
        }
        reporter.tick(after(t0, 2));
        std::mem::forget(reporter);
    });
    let rates: Vec<_> = capture
        .events()
        .into_iter()
        .filter(|e| e.field("scope") == Some("inbound_video"))
        .map(|e| e.field("fps_shown").map(str::to_owned))
        .collect();
    assert_eq!(
        rates,
        vec![Some("30.0".to_owned()), Some("10.0".to_owned())]
    );
}

/// A microphone that captured 500 frames, lost 2 to a full capture buffer, and had the
/// SFU report 1.5 % loss at 30 ms.
#[test]
fn outbound_audio_reports_overruns_loss_and_rtt() {
    let diagnostics = Arc::new(PcDiagnostics::default());
    let mic = diagnostics.outbound_audio(MediaTrackKey::microphone());
    mic.set_source("microphone");
    for _ in 0..500 {
        mic.record_captured();
    }
    for _ in 0..498 {
        mic.record_encoded();
    }
    mic.record_capture_overrun();
    mic.record_capture_overrun();
    mic.set_link(LinkHealth::from_rtcp(
        Some(0.015),
        Some(Duration::from_millis(30)),
        None,
        AUDIO_CLOCK_HZ,
    ));

    let lines = one_window(&diagnostics);
    let out = line(&lines, "outbound_audio");
    assert_field(out, "source", "microphone");
    assert_field(out, "frames_captured", "500");
    assert_field(out, "frames_encoded", "498");
    assert_field(out, "capture_overruns", "2");
    assert_field(out, "encrypt_failures", "0");
    assert_field(out, "write_failures", "0");
    assert_field(out, "packet_loss_pct", "1.5");
    assert_field(out, "rtt_ms", "30");
}

/// A remote microphone: 500 packets in, 499 decoded, the speaker ran dry 3 times, 480 RTP
/// ticks of jitter at 48 kHz is 10 ms.
#[test]
fn inbound_audio_reports_underruns_and_jitter() {
    let diagnostics = Arc::new(PcDiagnostics::default());
    let inbound = diagnostics.inbound_audio("0");
    for _ in 0..500 {
        inbound.record_received();
    }
    for _ in 0..499 {
        inbound.record_decoded();
    }
    for _ in 0..3 {
        inbound.record_playout_underrun();
    }
    inbound.set_link(LinkHealth::from_rtcp(
        Some(0.0),
        None,
        Some(480),
        AUDIO_CLOCK_HZ,
    ));

    let lines = one_window(&diagnostics);
    let inb = line(&lines, "inbound_audio");
    assert_field(inb, "frames_received", "500");
    assert_field(inb, "frames_decoded", "499");
    assert_field(inb, "playout_underruns", "3");
    assert_field(inb, "jitter_ms", "10.0");
    assert_field(inb, "packet_loss_pct", "0.0");
}
