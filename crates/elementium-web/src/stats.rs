//! Media-health fields from `RTCPeerConnection.getStats()`, as in
//! specs/009-standalone-3d-rewrite/contracts/call-diagnostics.md.
//!
//! The mapping is pure: parsed records in, field values out, built and unit-tested natively.
//! `read_report` is the only JS-facing piece and is wasm32-only; it copies one
//! `RTCStatsReport` into the records and nothing more.
//!
//! Names and types follow `elementium-platform`'s `InboundTrackStats` and
//! `OutboundVideoStats`, the structs the app reads (`f32` rates, `Option` wherever the report
//! may be silent). They are redefined here rather than reused from `elementium-webrtc`, which
//! depends on str0m and tokio (native-only). decided overnight, review: the `f32` types come
//! from `elementium-platform`, not from `elementium-webrtc`'s `f64` `LinkHealth`.
//!
//! Rates come from two snapshots. Records are matched by `id`, which is stable across
//! `getStats()` calls, and each rate uses the window between that record's own timestamps.

/// `inbound-rtp`: a stream this side receives.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InboundRtp {
    pub id: String,
    pub timestamp_ms: Option<f64>,
    /// `audio` or `video`.
    pub kind: Option<String>,
    pub frames_decoded: Option<f64>,
    pub packets_received: Option<f64>,
    pub packets_lost: Option<f64>,
    /// Seconds, as the browser reports it.
    pub jitter_s: Option<f64>,
    /// PLIs this side sent.
    pub pli_count: Option<f64>,
}

/// `outbound-rtp`: a stream this side sends.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OutboundRtp {
    pub id: String,
    pub timestamp_ms: Option<f64>,
    pub kind: Option<String>,
    pub frames_sent: Option<f64>,
    pub packets_sent: Option<f64>,
    /// PLIs the peer sent us for this stream.
    pub pli_count: Option<f64>,
}

/// `remote-inbound-rtp`: the peer's receiver report about one of our outbound streams.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RemoteInboundRtp {
    pub id: String,
    pub timestamp_ms: Option<f64>,
    pub kind: Option<String>,
    /// The `outbound-rtp` id this report is about.
    pub local_id: Option<String>,
    pub packets_lost: Option<f64>,
    /// Seconds, as the browser reports it.
    pub jitter_s: Option<f64>,
    pub round_trip_time_s: Option<f64>,
}

/// `candidate-pair`. Only the one `transport` selects is used.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CandidatePair {
    pub id: String,
    pub current_round_trip_time_s: Option<f64>,
}

/// `media-playout`: the audio playout device's own counters.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MediaPlayout {
    pub id: String,
    pub kind: Option<String>,
    pub synthesized_samples_events: Option<f64>,
}

/// One `getStats()` report, reduced to the record types the mapping reads.
///
/// `media-source` is not read: its `framesPerSecond` is the capture rate, not the rate sent.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StatsSnapshot {
    pub inbound_rtp: Vec<InboundRtp>,
    pub outbound_rtp: Vec<OutboundRtp>,
    pub remote_inbound_rtp: Vec<RemoteInboundRtp>,
    pub candidate_pairs: Vec<CandidatePair>,
    pub media_playout: Vec<MediaPlayout>,
    /// From the `transport` record's `selectedCandidatePairId`.
    pub selected_candidate_pair_id: Option<String>,
}

impl StatsSnapshot {
    fn selected_pair(&self) -> Option<&CandidatePair> {
        let id = self.selected_candidate_pair_id.as_deref()?;
        self.candidate_pairs.iter().find(|p| p.id == id)
    }
}

/// Media health for one outbound stream (camera, screen share or audio).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OutboundHealth {
    pub id: String,
    pub kind: Option<String>,
    /// Frames per second sent over the window. Video only.
    pub fps_sent: Option<f32>,
    /// PLIs received from the peer, cumulative.
    pub keyframe_requests_received: Option<u64>,
    /// PLIs received from the peer per second over the window.
    pub keyframe_requests_received_per_sec: Option<f32>,
    /// Peer-reported loss over the window, in percent.
    pub packet_loss_pct: Option<f32>,
    /// From the peer's receiver report. decided overnight, review: falls back to the selected
    /// candidate pair's round trip when there is no receiver report.
    pub rtt_ms: Option<f32>,
    /// Jitter as the peer measured it, in milliseconds.
    pub jitter_ms: Option<f32>,
}

/// Media health for one inbound stream (a remote participant's camera or audio).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InboundHealth {
    pub id: String,
    pub kind: Option<String>,
    /// Frames per second decoded over the window. Video only.
    /// decided overnight, review: `framesDecoded`, not rendered frames. getStats has no
    /// rendered-frame counter, so this is the closest figure it gives.
    pub fps_shown: Option<f32>,
    /// PLIs this side sent, cumulative.
    pub keyframe_requests_sent: Option<u64>,
    /// PLIs this side sent per second over the window.
    pub keyframe_requests_sent_per_sec: Option<f32>,
    pub jitter_ms: Option<f32>,
    /// Loss over the window, in percent: lost / (lost + received).
    pub packet_loss_pct: Option<f32>,
    /// Audio only. decided overnight, review: `media-playout.synthesizedSamplesEvents`,
    /// which counts concealment events, stands in for underruns. getStats has no underrun
    /// counter. Overruns are not mapped: getStats has no capture-overrun counter at all.
    pub playout_underruns: Option<u64>,
}

/// Health for every outbound stream in `now`, each rate taken against the same-`id` record in
/// `earlier`. Pass `None` for the first report; rates are then `None`.
#[must_use]
pub fn outbound_health(
    now: &StatsSnapshot,
    earlier: Option<&StatsSnapshot>,
) -> Vec<OutboundHealth> {
    now.outbound_rtp
        .iter()
        .map(|o| {
            let then = earlier.and_then(|e| e.outbound_rtp.iter().find(|p| p.id == o.id));
            let remote = now
                .remote_inbound_rtp
                .iter()
                .find(|r| r.local_id.as_deref() == Some(o.id.as_str()));
            let remote_then = remote.and_then(|r| {
                earlier.and_then(|e| e.remote_inbound_rtp.iter().find(|p| p.id == r.id))
            });
            let window = window_secs(o.timestamp_ms, then.and_then(|p| p.timestamp_ms));
            // Peer loss over the window, against what we sent in that window.
            // decided overnight, review: the peer's received count is not reported, so
            // lost / sent stands in for lost / (lost + received).
            let packet_loss_pct = remote.and_then(|r| {
                let lost = delta(r.packets_lost, remote_then.and_then(|p| p.packets_lost));
                let sent = delta(o.packets_sent, then.and_then(|p| p.packets_sent));
                lost.zip(sent).and_then(|(l, s)| percent(l, s))
            });
            let rtt_s = remote.and_then(|r| r.round_trip_time_s).or_else(|| {
                now.selected_pair()
                    .and_then(|p| p.current_round_trip_time_s)
            });
            OutboundHealth {
                id: o.id.clone(),
                kind: o.kind.clone(),
                fps_sent: to_f32_opt(rate(
                    delta(o.frames_sent, then.and_then(|p| p.frames_sent)),
                    window,
                )),
                keyframe_requests_received: o.pli_count.and_then(whole_count),
                keyframe_requests_received_per_sec: to_f32_opt(rate(
                    delta(o.pli_count, then.and_then(|p| p.pli_count)),
                    window,
                )),
                packet_loss_pct: to_f32_opt(packet_loss_pct.map(round_hundredths)),
                rtt_ms: to_f32_opt(seconds_to_ms(rtt_s)),
                jitter_ms: to_f32_opt(seconds_to_ms(remote.and_then(|r| r.jitter_s))),
            }
        })
        .collect()
}

/// Health for every inbound stream in `now`, each rate taken against the same-`id` record in
/// `earlier`. Pass `None` for the first report; rates are then `None`.
#[must_use]
pub fn inbound_health(now: &StatsSnapshot, earlier: Option<&StatsSnapshot>) -> Vec<InboundHealth> {
    now.inbound_rtp
        .iter()
        .map(|i| {
            let then = earlier.and_then(|e| e.inbound_rtp.iter().find(|p| p.id == i.id));
            let window = window_secs(i.timestamp_ms, then.and_then(|p| p.timestamp_ms));
            let lost = delta(i.packets_lost, then.and_then(|p| p.packets_lost));
            let received = delta(i.packets_received, then.and_then(|p| p.packets_received));
            let packet_loss_pct = lost
                .zip(received)
                .and_then(|(l, r)| percent(l, l + r))
                .map(round_hundredths);
            let playout_underruns = if i.kind.as_deref() == Some("audio") {
                now.media_playout
                    .iter()
                    .find(|p| p.kind.as_deref() == Some("audio"))
                    .and_then(|p| p.synthesized_samples_events)
                    .and_then(whole_count)
            } else {
                None
            };
            InboundHealth {
                id: i.id.clone(),
                kind: i.kind.clone(),
                fps_shown: to_f32_opt(rate(
                    delta(i.frames_decoded, then.and_then(|p| p.frames_decoded)),
                    window,
                )),
                keyframe_requests_sent: i.pli_count.and_then(whole_count),
                keyframe_requests_sent_per_sec: to_f32_opt(rate(
                    delta(i.pli_count, then.and_then(|p| p.pli_count)),
                    window,
                )),
                jitter_ms: to_f32_opt(seconds_to_ms(i.jitter_s)),
                packet_loss_pct: to_f32_opt(packet_loss_pct),
                playout_underruns,
            }
        })
        .collect()
}

/// Seconds between two timestamps in milliseconds; `None` unless the window is positive.
fn window_secs(now_ms: Option<f64>, then_ms: Option<f64>) -> Option<f64> {
    now_ms
        .zip(then_ms)
        .map(|(n, t)| (n - t) / 1000.0)
        .filter(|s| *s > 0.0)
}

/// Growth of a cumulative counter; `None` if it is missing or went backwards.
fn delta(now: Option<f64>, then: Option<f64>) -> Option<f64> {
    now.zip(then).map(|(n, t)| n - t).filter(|d| *d >= 0.0)
}

fn rate(delta: Option<f64>, window_secs: Option<f64>) -> Option<f64> {
    delta.zip(window_secs).map(|(d, s)| d / s)
}

/// `part` as a percentage of `whole`; `None` when there is nothing to measure against.
fn percent(part: f64, whole: f64) -> Option<f64> {
    (whole > 0.0).then(|| part * 100.0 / whole)
}

/// Seconds (as the browser reports them) to milliseconds, rounded to hundredths.
fn seconds_to_ms(seconds: Option<f64>) -> Option<f64> {
    seconds
        .filter(|s| s.is_finite() && *s >= 0.0)
        .map(|s| round_hundredths(s * 1000.0))
}

/// Two decimals is far finer than the reports' own resolution, and keeps `f64` noise out of
/// the values the app shows.
fn round_hundredths(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// `Some` only for a whole, non-negative count that an `f64` holds exactly.
#[allow(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::float_cmp
)]
// Counts are whole numbers in JS too; the range check keeps the cast exact.
fn whole_count(v: f64) -> Option<u64> {
    const MAX_EXACT: f64 = 9_007_199_254_740_992.0; // 2^53
    (v.is_finite() && (0.0..=MAX_EXACT).contains(&v) && v.fract() == 0.0).then_some(v as u64)
}

/// The app's fields are `f32`. Precision is far below what a report resolves.
#[allow(clippy::as_conversions, clippy::cast_possible_truncation)]
const fn to_f32(v: f64) -> f32 {
    v as f32
}

fn to_f32_opt(v: Option<f64>) -> Option<f32> {
    v.map(to_f32)
}

/// Copy one `RTCStatsReport` into [`StatsSnapshot`]. Missing or mistyped fields become `None`;
/// entries without an `id` or `type` are skipped. Reads only: never creates a peer connection.
#[cfg(target_arch = "wasm32")]
#[must_use]
pub fn read_report(report: &wasm_bindgen::JsValue) -> StatsSnapshot {
    use js_sys::Function;
    use wasm_bindgen::JsCast;

    let mut snapshot = StatsSnapshot::default();
    let Ok(values) = js_sys::Reflect::get(report, &"values".into()) else {
        return snapshot;
    };
    let Ok(values) = values.dyn_into::<Function>() else {
        return snapshot;
    };
    let Ok(iter) = values.call0(report) else {
        return snapshot;
    };
    let Ok(Some(entries)) = js_sys::try_iter(&iter) else {
        return snapshot;
    };
    for entry in entries.flatten() {
        read_record(&mut snapshot, &entry);
    }
    snapshot
}

#[cfg(target_arch = "wasm32")]
fn read_record(snapshot: &mut StatsSnapshot, stat: &wasm_bindgen::JsValue) {
    let text = |key: &str| js_get(stat, key).and_then(|v| v.as_string());
    let num = |key: &str| js_get(stat, key).and_then(|v| v.as_f64());
    let Some(id) = text("id") else {
        return;
    };
    let timestamp_ms = num("timestamp");
    let kind = text("kind").or_else(|| text("mediaType"));
    match text("type").as_deref() {
        Some("inbound-rtp") => snapshot.inbound_rtp.push(InboundRtp {
            id,
            timestamp_ms,
            kind,
            frames_decoded: num("framesDecoded"),
            packets_received: num("packetsReceived"),
            packets_lost: num("packetsLost"),
            jitter_s: num("jitter"),
            pli_count: num("pliCount"),
        }),
        Some("outbound-rtp") => snapshot.outbound_rtp.push(OutboundRtp {
            id,
            timestamp_ms,
            kind,
            frames_sent: num("framesSent"),
            packets_sent: num("packetsSent"),
            pli_count: num("pliCount"),
        }),
        Some("remote-inbound-rtp") => snapshot.remote_inbound_rtp.push(RemoteInboundRtp {
            id,
            timestamp_ms,
            kind,
            local_id: text("localId"),
            packets_lost: num("packetsLost"),
            jitter_s: num("jitter"),
            round_trip_time_s: num("roundTripTime"),
        }),
        Some("candidate-pair") => snapshot.candidate_pairs.push(CandidatePair {
            id,
            current_round_trip_time_s: num("currentRoundTripTime"),
        }),
        Some("media-playout") => snapshot.media_playout.push(MediaPlayout {
            id,
            kind,
            synthesized_samples_events: num("synthesizedSamplesEvents"),
        }),
        Some("transport") => {
            snapshot.selected_candidate_pair_id = text("selectedCandidatePairId");
        }
        _ => {}
    }
}

#[cfg(target_arch = "wasm32")]
fn js_get(obj: &wasm_bindgen::JsValue, key: &str) -> Option<wasm_bindgen::JsValue> {
    js_sys::Reflect::get(obj, &key.into()).ok()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::float_cmp)]

    use super::{percent, rate, seconds_to_ms, whole_count};

    #[test]
    fn rate_divides_by_the_window() {
        assert_eq!(rate(Some(60.0), Some(2.0)), Some(30.0));
    }

    #[test]
    fn percent_of_nothing_is_none() {
        assert_eq!(percent(0.0, 0.0), None);
        assert_eq!(percent(1.0, 4.0), Some(25.0));
    }

    #[test]
    fn seconds_to_ms_drops_negative_and_infinite() {
        assert_eq!(seconds_to_ms(Some(0.012_345)), Some(12.35));
        assert_eq!(seconds_to_ms(Some(-0.5)), None);
        assert_eq!(seconds_to_ms(Some(f64::INFINITY)), None);
        assert_eq!(seconds_to_ms(Some(f64::NAN)), None);
    }

    #[test]
    fn whole_count_needs_a_finite_in_range_integer() {
        assert_eq!(whole_count(3.0), Some(3));
        assert_eq!(whole_count(-1.0), None);
        assert_eq!(whole_count(2.5), None);
        assert_eq!(whole_count(f64::INFINITY), None);
        assert_eq!(whole_count(f64::NAN), None);
        assert_eq!(whole_count(9_007_199_254_740_994.0), None);
    }
}
