//! The per-call diagnostics line: every field of contracts/call-diagnostics.md is emitted,
//! unmeasured values read `na` rather than 0, and the redacting layer leaves the line alone.
#![cfg(not(target_arch = "wasm32"))]
#![allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic)]

use elementium_app::call::diagnostics::format_line;
use elementium_app::logging::redact;
use elementium_platform::AudioScope;
use elementium_platform::call_media::{
    AudioTrackSource, CallState, CallStats, InboundTrackStats, OutboundAudioStats,
    OutboundVideoStats, ParticipantId, TransportStats, VideoTrackSource,
};
use elementium_platform::codec::CodecImpl;

fn video(track: VideoTrackSource) -> OutboundVideoStats {
    OutboundVideoStats {
        track,
        frames_captured: 301,
        frames_encoded: 299,
        frames_dropped_pacer: 2,
        keyframes_encoded: 4,
        keyframe_requests_received: 3,
        keyframe_requests_answered: 2,
        bitrate_target_kbps: 1500,
        bitrate_actual_kbps: 1480,
        encrypt_failures: 5,
        write_failures: 6,
        encoder_kind: CodecImpl::Hardware {
            api: "vaapi".into(),
        },
        fps_sent: 29.96,
        fps_captured: 4.04,
        packet_loss_pct: Some(0.5),
        rtt_ms: Some(42.0),
    }
}

const fn audio(source: AudioTrackSource, scope: Option<AudioScope>) -> OutboundAudioStats {
    OutboundAudioStats {
        frames_captured: 1000,
        frames_encoded: 998,
        encrypt_failures: 1,
        write_failures: 2,
        source,
        audio_scope: scope,
        capture_overruns: 7,
    }
}

fn inbound() -> InboundTrackStats {
    InboundTrackStats {
        participant: ParticipantId {
            user_id: "@bob:example.org".into(),
            device_id: "BOBDEVICE".into(),
        },
        frames_received: 600,
        frames_decrypted: 590,
        frames_decoded: 580,
        decrypt_failures_no_key: 8,
        decrypt_failures_bad_key: 9,
        keyframe_requests_sent: 3,
        fps_shown: Some(24.0),
        jitter_ms: Some(11.5),
        packet_loss_pct: Some(1.0),
        playout_underruns: Some(12),
    }
}

fn stats() -> TransportStats {
    TransportStats {
        outbound_video: vec![video(VideoTrackSource::Camera)],
        outbound_audio: vec![audio(AudioTrackSource::Microphone, None)],
        inbound: vec![inbound()],
        call: CallStats {
            state: CallState::Connected,
            participants: 2,
            own_key_index: 3,
            key_rotations: 4,
            keys_sent: 5,
            keys_received: 6,
            reconnects: 1,
        },
    }
}

/// The section of `line` that starts with `kind`.
fn section<'a>(line: &'a str, kind: &str) -> &'a str {
    line.split(" | ")
        .find(|s| s.split(' ').next() == Some(kind))
        .unwrap_or_else(|| panic!("no {kind} section in {line}"))
}

fn assert_fields(section: &str, expected: &[(&str, &str)]) {
    for (name, value) in expected {
        let wanted = format!(" {name}={value}");
        let after = section
            .split_once(&wanted)
            .unwrap_or_else(|| panic!("{wanted} missing from: {section}"))
            .1;
        // The value must end at a field boundary, not be a prefix of a longer value.
        assert!(
            after.is_empty() || after.starts_with(' '),
            "{wanted} is a prefix of a longer value in: {section}"
        );
    }
}

#[test]
fn call_section_reports_every_per_call_field() {
    let line = format_line(&stats(), false);
    assert_fields(
        section(&line, "call"),
        &[
            ("state", "connected"),
            ("participants", "2"),
            ("own_key_index", "3"),
            ("key_rotations", "4"),
            ("keys_sent", "5"),
            ("keys_received", "6"),
            ("reconnects", "1"),
            ("final", "false"),
        ],
    );
}

#[test]
fn final_line_is_marked() {
    assert!(format_line(&stats(), true).starts_with("call final=true "));
}

#[test]
fn outbound_video_reports_every_field() {
    let line = format_line(&stats(), false);
    assert_fields(
        section(&line, "video_out"),
        &[
            ("track", "camera"),
            ("frames_captured", "301"),
            ("frames_encoded", "299"),
            ("frames_dropped_pacer", "2"),
            ("keyframes_encoded", "4"),
            ("keyframe_requests_received", "3"),
            ("keyframe_requests_answered", "2"),
            ("bitrate_target_kbps", "1500"),
            ("bitrate_actual_kbps", "1480"),
            ("encrypt_failures", "5"),
            ("write_failures", "6"),
            ("encoder_kind", "hardware:vaapi"),
            ("fps_sent", "30.0"),
            ("fps_captured", "4.0"),
            ("packet_loss_pct", "0.5"),
            ("rtt_ms", "42.0"),
        ],
    );
}

#[test]
fn screen_video_is_named_screen_and_software_encoder_kind_reads_codec() {
    let mut s = stats();
    let mut v = video(VideoTrackSource::Screen);
    v.encoder_kind = CodecImpl::Software {
        codec: "vp8".into(),
    };
    s.outbound_video = vec![v];
    let line = format_line(&s, false);
    assert_fields(
        section(&line, "video_out"),
        &[("track", "screen"), ("encoder_kind", "software:vp8")],
    );
}

#[test]
fn outbound_audio_reports_every_field() {
    let line = format_line(&stats(), false);
    let s = section(&line, "audio_out");
    assert_fields(
        s,
        &[
            ("source", "microphone"),
            ("frames_captured", "1000"),
            ("frames_encoded", "998"),
            ("encrypt_failures", "1"),
            ("write_failures", "2"),
            ("capture_overruns", "7"),
        ],
    );
    assert!(!s.contains("audio_scope"), "mic has no scope: {s}");
}

#[test]
fn screen_audio_reports_scope_kind_without_the_application_name() {
    let mut s = stats();
    s.outbound_audio = vec![audio(
        AudioTrackSource::ScreenAudio,
        Some(AudioScope::Application {
            name: "Private Game Title".into(),
            stream: None,
        }),
    )];
    let line = format_line(&s, false);
    assert_fields(
        section(&line, "audio_out"),
        &[("source", "screen_audio"), ("audio_scope", "application")],
    );
    assert!(!line.contains("Private"), "{line}");
    s.outbound_audio = vec![audio(
        AudioTrackSource::ScreenAudio,
        Some(AudioScope::SystemMix),
    )];
    assert!(format_line(&s, false).contains("audio_scope=system_mix"));
}

#[test]
fn inbound_reports_every_field() {
    let line = format_line(&stats(), false);
    assert_fields(
        section(&line, "in"),
        &[
            ("participant", "@bob:example.org/BOBDEVICE"),
            ("frames_received", "600"),
            ("frames_decrypted", "590"),
            ("frames_decoded", "580"),
            ("decrypt_failures_no_key", "8"),
            ("decrypt_failures_bad_key", "9"),
            ("keyframe_requests_sent", "3"),
            ("fps_shown", "24.0"),
            ("jitter_ms", "11.5"),
            ("packet_loss_pct", "1.0"),
            ("playout_underruns", "12"),
        ],
    );
}

#[test]
fn unmeasured_values_read_na_not_zero() {
    let mut s = stats();
    s.outbound_video[0].packet_loss_pct = None;
    s.outbound_video[0].rtt_ms = None;
    s.inbound[0].fps_shown = None;
    s.inbound[0].jitter_ms = None;
    s.inbound[0].packet_loss_pct = None;
    s.inbound[0].playout_underruns = None;
    let line = format_line(&s, false);
    assert_fields(
        section(&line, "video_out"),
        &[("packet_loss_pct", "na"), ("rtt_ms", "na")],
    );
    assert_fields(
        section(&line, "in"),
        &[
            ("fps_shown", "na"),
            ("jitter_ms", "na"),
            ("packet_loss_pct", "na"),
            ("playout_underruns", "na"),
        ],
    );
}

#[test]
fn a_device_id_cannot_split_the_line() {
    let mut s = stats();
    s.inbound[0].participant.device_id = "A B | c=d".into();
    let line = format_line(&s, false);
    assert_eq!(line.split(" | ").count(), 4, "{line}");
    assert!(
        line.contains("participant=@bob:example.org/A_B___c_d "),
        "{line}"
    );
}

#[test]
fn the_redacting_layer_leaves_the_line_alone() {
    // `own_key_index`, `keys_sent` and friends must not trip the key-value pattern.
    let line = format_line(&stats(), false);
    assert_eq!(redact(&line), line);
}

mod reporter {
    use std::time::Duration;

    use elementium_app::call::diagnostics::{DiagnosticsReporter, REPORT_INTERVAL, format_line};
    use elementium_observability_test::LogCapture;

    use super::stats;

    const fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    #[test]
    fn the_interval_is_ten_seconds() {
        assert_eq!(REPORT_INTERVAL, secs(10));
    }

    #[test]
    fn reports_once_per_interval_not_per_tick() {
        let capture = LogCapture::new();
        let mut reporter = DiagnosticsReporter::default();
        let emitted: Vec<bool> = capture.run(|| {
            [0, 5, 9, 10, 11, 19, 20, 35]
                .map(|t| reporter.tick(secs(t), stats))
                .to_vec()
        });
        assert_eq!(
            emitted,
            [false, false, false, true, false, false, true, true]
        );
        assert_eq!(capture.events().len(), 3);
    }

    #[test]
    fn stats_are_not_read_between_reports() {
        let mut reporter = DiagnosticsReporter::default();
        let emitted = LogCapture::new()
            .run(|| reporter.tick(secs(1), || panic!("read stats before a report was due")));
        assert!(!emitted);
    }

    #[test]
    fn the_event_carries_the_line_and_is_not_final() {
        let capture = LogCapture::new();
        let mut reporter = DiagnosticsReporter::default();
        capture.run(|| reporter.tick(secs(10), stats));
        let event = capture
            .find_event("call diagnostics")
            .expect("a diagnostics event");
        assert_eq!(
            event.field("line"),
            Some(format_line(&stats(), false).as_str())
        );
        assert_eq!(event.field("final_report"), Some("false"));
    }

    #[test]
    fn finish_emits_one_final_line_and_silences_the_reporter() {
        let capture = LogCapture::new();
        let mut reporter = DiagnosticsReporter::default();
        capture.run(|| {
            assert!(reporter.finish(&stats()));
            assert!(!reporter.finish(&stats()));
            assert!(!reporter.tick(secs(100), stats));
        });
        let events = capture.events();
        assert_eq!(events.len(), 1);
        let event = events.first().expect("one event");
        assert_eq!(event.field("final_report"), Some("true"));
        assert!(
            event
                .field("line")
                .is_some_and(|l| l.starts_with("call final=true ")),
            "{event:?}"
        );
    }
}

#[test]
fn an_empty_call_is_one_call_section() {
    let line = format_line(&TransportStats::default(), true);
    assert_eq!(line.split(" | ").count(), 1);
    assert_fields(
        section(&line, "call"),
        &[("state", "connecting"), ("participants", "0")],
    );
}
