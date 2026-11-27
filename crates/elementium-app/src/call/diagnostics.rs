//! The per-call diagnostics line (contracts/call-diagnostics.md, FR-025).
//!
//! [`format_line`] turns one [`TransportStats`] snapshot into one line of `key=value` text.
//! It is pure, so a test can read it without a call. Sections are separated by ` | `; every
//! section starts with its kind (`call`, `video_out`, `audio_out`, `in`), and field names
//! are the contract's, unchanged.

use std::fmt::Write as _;
use std::time::Duration;

use elementium_platform::AudioScope;
use elementium_platform::call_media::{
    AudioTrackSource, CallState, InboundTrackStats, OutboundAudioStats, OutboundVideoStats,
    ParticipantId, TransportStats, VideoTrackSource,
};

/// Shown where no source has reported. An unmeasured field is not a zero one.
const UNMEASURED: &str = "na";

/// One line for `stats`. `final_report` marks the closing line the call emits when it ends.
#[must_use]
pub fn format_line(stats: &TransportStats, final_report: bool) -> String {
    let mut line = String::new();
    let call = &stats.call;
    // Writing to a String cannot fail.
    let _ = write!(
        line,
        "call final={final_report} state={} participants={} own_key_index={} key_rotations={} \
         keys_sent={} keys_received={} reconnects={}",
        call_state_name(call.state),
        call.participants,
        call.own_key_index,
        call.key_rotations,
        call.keys_sent,
        call.keys_received,
        call.reconnects,
    );
    for video in &stats.outbound_video {
        line.push_str(" | ");
        write_outbound_video(&mut line, video);
    }
    for audio in &stats.outbound_audio {
        line.push_str(" | ");
        write_outbound_audio(&mut line, audio);
    }
    for inbound in &stats.inbound {
        line.push_str(" | ");
        write_inbound(&mut line, inbound);
    }
    line
}

const fn call_state_name(state: CallState) -> &'static str {
    match state {
        CallState::Connecting => "connecting",
        CallState::Connected => "connected",
        CallState::Reconnecting => "reconnecting",
        CallState::Ended => "ended",
    }
}

fn write_outbound_video(line: &mut String, v: &OutboundVideoStats) {
    let track = match v.track {
        VideoTrackSource::Camera => "camera",
        VideoTrackSource::Screen => "screen",
    };
    let _ = write!(
        line,
        "video_out track={track} frames_captured={} frames_encoded={} frames_dropped_pacer={} \
         keyframes_encoded={} keyframe_requests_received={} keyframe_requests_answered={} \
         bitrate_target_kbps={} bitrate_actual_kbps={} encrypt_failures={} write_failures={} \
         encoder_kind={} fps_sent={:.1} fps_captured={:.1} \
         packet_loss_pct={} rtt_ms={}",
        v.frames_captured,
        v.frames_encoded,
        v.frames_dropped_pacer,
        v.keyframes_encoded,
        v.keyframe_requests_received,
        v.keyframe_requests_answered,
        v.bitrate_target_kbps,
        v.bitrate_actual_kbps,
        v.encrypt_failures,
        v.write_failures,
        token(&v.encoder_kind.to_string()),
        v.fps_sent,
        v.fps_captured,
        optional(v.packet_loss_pct),
        optional(v.rtt_ms),
    );
}

fn write_outbound_audio(line: &mut String, a: &OutboundAudioStats) {
    let source = match a.source {
        AudioTrackSource::Microphone => "microphone",
        AudioTrackSource::ScreenAudio => "screen_audio",
    };
    let _ = write!(
        line,
        "audio_out source={source} frames_captured={} frames_encoded={} encrypt_failures={} \
         write_failures={} capture_overruns={}",
        a.frames_captured,
        a.frames_encoded,
        a.encrypt_failures,
        a.write_failures,
        a.capture_overruns,
    );
    if let Some(scope) = &a.audio_scope {
        let _ = write!(line, " audio_scope={}", scope_name(scope));
    }
}

/// The scope's kind only: an application scope carries the app's name, which the contract
/// does not ask for.
const fn scope_name(scope: &AudioScope) -> &'static str {
    match scope {
        AudioScope::Application { .. } => "application",
        AudioScope::SystemMix => "system_mix",
        AudioScope::NoAudio => "no_audio",
    }
}

fn write_inbound(line: &mut String, i: &InboundTrackStats) {
    let _ = write!(
        line,
        "in participant={} frames_received={} frames_decrypted={} frames_decoded={} \
         decrypt_failures_no_key={} decrypt_failures_bad_key={} keyframe_requests_sent={} \
         fps_shown={} jitter_ms={} packet_loss_pct={} playout_underruns={}",
        participant(&i.participant),
        i.frames_received,
        i.frames_decrypted,
        i.frames_decoded,
        i.decrypt_failures_no_key,
        i.decrypt_failures_bad_key,
        i.keyframe_requests_sent,
        optional(i.fps_shown),
        optional(i.jitter_ms),
        optional(i.packet_loss_pct),
        i.playout_underruns
            .map_or_else(|| UNMEASURED.to_owned(), |n| n.to_string()),
    );
}

fn participant(p: &ParticipantId) -> String {
    format!("{}/{}", token(&p.user_id), token(&p.device_id))
}

fn optional(v: Option<f32>) -> String {
    v.map_or_else(|| UNMEASURED.to_owned(), |v| format!("{v:.1}"))
}

/// `s` with anything that would split the line into extra fields turned into `_`.
fn token(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_whitespace() || c == '|' || c == '=' || c == '"' {
                '_'
            } else {
                c
            }
        })
        .collect()
}

/// How often a call reports (contracts/call-diagnostics.md: "every 10 seconds").
pub const REPORT_INTERVAL: Duration = Duration::from_secs(10);

/// Emits the diagnostics line on a throttle. The caller owns the clock and passes the time
/// since the call began, so a test does not wait.
#[derive(Debug, Clone, Copy)]
pub struct DiagnosticsReporter {
    interval: Duration,
    last_report: Duration,
    finished: bool,
}

impl Default for DiagnosticsReporter {
    fn default() -> Self {
        Self::new(REPORT_INTERVAL)
    }
}

impl DiagnosticsReporter {
    /// A reporter whose first line is due `interval` after the call began.
    #[must_use]
    pub const fn new(interval: Duration) -> Self {
        Self {
            interval,
            last_report: Duration::ZERO,
            finished: false,
        }
    }

    /// Emit a line if `interval` has passed since the last one. `stats` is read only then,
    /// so polling this every frame costs nothing between reports. Returns whether it emitted.
    pub fn tick(&mut self, now: Duration, stats: impl FnOnce() -> TransportStats) -> bool {
        if self.finished || now.saturating_sub(self.last_report) < self.interval {
            return false;
        }
        self.last_report = now;
        emit(&stats(), false);
        true
    }

    /// Emit the closing line, once. Later ticks and finishes do nothing.
    pub fn finish(&mut self, stats: &TransportStats) -> bool {
        if self.finished {
            return false;
        }
        self.finished = true;
        emit(stats, true);
        true
    }
}

fn emit(stats: &TransportStats, final_report: bool) {
    tracing::info!(
        target: "call_diagnostics",
        final_report,
        line = %format_line(stats, final_report),
        "call diagnostics",
    );
}
