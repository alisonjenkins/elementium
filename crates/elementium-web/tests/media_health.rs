//! `RTCPeerConnection.getStats()` reports mapped to the media-health fields
//! (specs/009-standalone-3d-rewrite/contracts/call-diagnostics.md).
//!
//! The scripted-snapshot tests are plain native tests: they run under `cargo test -p
//! elementium-web` and under the wasm32 target alike. The JS-facing test runs only in a
//! browser, and builds its fake report with `eval` instead of creating a real
//! `RTCPeerConnection`; nothing here calls `getUserMedia` or `getDisplayMedia`.
// Test code: the indexed `[0]` reads are on fixtures the same test just built, and `assert_eq!`
// on the exact values is the point.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::float_cmp,
    clippy::indexing_slicing
)]

use elementium_web::stats::{
    CandidatePair, InboundRtp, MediaPlayout, OutboundRtp, RemoteInboundRtp, StatsSnapshot,
    inbound_health, outbound_health,
};

#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::{wasm_bindgen_test, wasm_bindgen_test_configure};

#[cfg(target_arch = "wasm32")]
wasm_bindgen_test_configure!(run_in_browser);

const EARLIER_MS: f64 = 1000.0;
const NOW_MS: f64 = 2000.0;

fn outbound(id: &str, ts: f64, kind: &str, frames: f64, packets: f64, pli: f64) -> OutboundRtp {
    OutboundRtp {
        id: id.into(),
        timestamp_ms: Some(ts),
        kind: Some(kind.into()),
        frames_sent: Some(frames),
        packets_sent: Some(packets),
        pli_count: Some(pli),
    }
}

fn remote(
    id: &str,
    local: &str,
    ts: f64,
    lost: f64,
    jitter_s: f64,
    rtt_s: Option<f64>,
) -> RemoteInboundRtp {
    RemoteInboundRtp {
        id: id.into(),
        timestamp_ms: Some(ts),
        kind: Some("video".into()),
        local_id: Some(local.into()),
        packets_lost: Some(lost),
        jitter_s: Some(jitter_s),
        round_trip_time_s: rtt_s,
    }
}

// One argument per RTCStats field this fixture sets; a struct literal would be longer than the fn.
#[allow(clippy::too_many_arguments)]
fn inbound(
    id: &str,
    ts: f64,
    kind: &str,
    decoded: f64,
    received: f64,
    lost: f64,
    pli: f64,
    jitter_s: f64,
) -> InboundRtp {
    InboundRtp {
        id: id.into(),
        timestamp_ms: Some(ts),
        kind: Some(kind.into()),
        frames_decoded: if kind == "video" { Some(decoded) } else { None },
        packets_received: Some(received),
        packets_lost: Some(lost),
        jitter_s: Some(jitter_s),
        pli_count: Some(pli),
    }
}

/// Outbound camera track `V1` with its SFU receiver report `R1`, one second apart.
fn outbound_video_pair() -> (StatsSnapshot, StatsSnapshot) {
    let earlier = StatsSnapshot {
        outbound_rtp: vec![outbound("V1", EARLIER_MS, "video", 300.0, 1000.0, 2.0)],
        remote_inbound_rtp: vec![remote("R1", "V1", EARLIER_MS, 10.0, 0.0, None)],
        ..Default::default()
    };
    let now = StatsSnapshot {
        outbound_rtp: vec![outbound("V1", NOW_MS, "video", 330.0, 1100.0, 5.0)],
        remote_inbound_rtp: vec![remote("R1", "V1", NOW_MS, 12.0, 0.0625, Some(0.125))],
        ..Default::default()
    };
    (earlier, now)
}

/// Inbound video `IV2` plus its audio sibling `IA3` with playout stats, one second apart.
fn inbound_pair() -> (StatsSnapshot, StatsSnapshot) {
    let earlier = StatsSnapshot {
        inbound_rtp: vec![
            inbound("IV2", EARLIER_MS, "video", 600.0, 900.0, 2.0, 1.0, 0.0),
            inbound("IA3", EARLIER_MS, "audio", 0.0, 500.0, 0.0, 0.0, 0.0),
        ],
        media_playout: vec![MediaPlayout {
            id: "P0".into(),
            kind: Some("audio".into()),
            synthesized_samples_events: Some(3.0),
        }],
        ..Default::default()
    };
    let now = StatsSnapshot {
        inbound_rtp: vec![
            inbound("IV2", NOW_MS, "video", 630.0, 998.0, 4.0, 4.0, 0.0625),
            inbound("IA3", NOW_MS, "audio", 0.0, 550.0, 0.0, 0.0, 0.0),
        ],
        media_playout: vec![MediaPlayout {
            id: "P0".into(),
            kind: Some("audio".into()),
            synthesized_samples_events: Some(7.0),
        }],
        ..Default::default()
    };
    (earlier, now)
}

#[cfg_attr(not(target_arch = "wasm32"), test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn outbound_video_maps_fps_pli_rate_loss_rtt_and_jitter() {
    let (earlier, now) = outbound_video_pair();
    let health = outbound_health(&now, Some(&earlier));
    assert_eq!(
        health.len(),
        1,
        "one outbound track in, one out: {health:?}"
    );
    let h = &health[0];
    assert_eq!(h.id, "V1");
    assert_eq!(h.fps_sent, Some(30.0), "30 frames in 1 s");
    assert_eq!(h.keyframe_requests_received, Some(5), "cumulative pliCount");
    assert_eq!(
        h.keyframe_requests_received_per_sec,
        Some(3.0),
        "PLI delta 3 in 1 s"
    );
    assert_eq!(
        h.packet_loss_pct,
        Some(2.0),
        "2 lost of 100 sent in the window"
    );
    assert_eq!(h.rtt_ms, Some(125.0), "remote roundTripTime 0.125 s");
    assert_eq!(h.jitter_ms, Some(62.5), "remote jitter 0.0625 s");
}

#[cfg_attr(not(target_arch = "wasm32"), test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn inbound_video_maps_fps_pli_rate_loss_and_jitter() {
    let (earlier, now) = inbound_pair();
    let health = inbound_health(&now, Some(&earlier));
    let video = health.iter().find(|h| h.id == "IV2").expect("IV2 reported");
    assert_eq!(video.fps_shown, Some(30.0), "framesDecoded delta 30 in 1 s");
    assert_eq!(video.keyframe_requests_sent, Some(4), "cumulative pliCount");
    assert_eq!(
        video.keyframe_requests_sent_per_sec,
        Some(3.0),
        "PLI delta 3 in 1 s"
    );
    assert_eq!(
        video.packet_loss_pct,
        Some(2.0),
        "2 lost of 100 new packets"
    );
    assert_eq!(video.jitter_ms, Some(62.5), "jitter 0.0625 s");
    assert_eq!(
        video.playout_underruns, None,
        "playout stats are audio only"
    );
}

#[cfg_attr(not(target_arch = "wasm32"), test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn audio_inbound_reports_playout_underruns_and_no_video_fields() {
    let (earlier, now) = inbound_pair();
    let health = inbound_health(&now, Some(&earlier));
    let audio = health.iter().find(|h| h.id == "IA3").expect("IA3 reported");
    assert_eq!(
        audio.playout_underruns,
        Some(7),
        "cumulative synthesizedSamplesEvents"
    );
    assert_eq!(audio.fps_shown, None, "no framesDecoded on audio");
}

#[cfg_attr(not(target_arch = "wasm32"), test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn rtt_falls_back_to_the_selected_candidate_pair_without_a_remote_report() {
    let (earlier, mut now) = outbound_video_pair();
    now.remote_inbound_rtp[0].round_trip_time_s = None;
    now.candidate_pairs = vec![CandidatePair {
        id: "CP1".into(),
        current_round_trip_time_s: Some(0.125),
    }];
    now.selected_candidate_pair_id = Some("CP1".into());
    let health = outbound_health(&now, Some(&earlier));
    assert_eq!(health[0].rtt_ms, Some(125.0));
}

#[cfg_attr(not(target_arch = "wasm32"), test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn two_tracks_of_the_same_kind_are_reported_separately() {
    // Camera and screen share are both outbound video; each must keep its own numbers.
    let earlier = StatsSnapshot {
        outbound_rtp: vec![
            outbound("CAM", EARLIER_MS, "video", 300.0, 1000.0, 0.0),
            outbound("SCR", EARLIER_MS, "video", 100.0, 1000.0, 0.0),
        ],
        ..Default::default()
    };
    let now = StatsSnapshot {
        outbound_rtp: vec![
            outbound("CAM", NOW_MS, "video", 330.0, 1100.0, 0.0),
            outbound("SCR", NOW_MS, "video", 115.0, 1100.0, 0.0),
        ],
        ..Default::default()
    };
    let health = outbound_health(&now, Some(&earlier));
    let fps = |id: &str| health.iter().find(|h| h.id == id).and_then(|h| h.fps_sent);
    assert_eq!(fps("CAM"), Some(30.0));
    assert_eq!(fps("SCR"), Some(15.0));
}

#[cfg_attr(not(target_arch = "wasm32"), test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn missing_fields_map_to_none_and_never_panic() {
    let now = StatsSnapshot {
        outbound_rtp: vec![OutboundRtp {
            id: "V9".into(),
            ..Default::default()
        }],
        inbound_rtp: vec![InboundRtp {
            id: "I9".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let out = outbound_health(&now, None);
    assert_eq!(out[0].fps_sent, None);
    assert_eq!(out[0].keyframe_requests_received, None);
    assert_eq!(out[0].rtt_ms, None);
    assert_eq!(out[0].packet_loss_pct, None);
    assert_eq!(out[0].jitter_ms, None);
    let inb = inbound_health(&now, None);
    assert_eq!(inb[0].fps_shown, None);
    assert_eq!(inb[0].playout_underruns, None);
    assert_eq!(inb[0].packet_loss_pct, None);
    assert!(outbound_health(&StatsSnapshot::default(), None).is_empty());
}

#[cfg_attr(not(target_arch = "wasm32"), test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn without_an_earlier_snapshot_cumulative_counts_stay_and_rates_go_none() {
    let (_, now) = outbound_video_pair();
    let health = outbound_health(&now, None);
    assert_eq!(health[0].keyframe_requests_received, Some(5));
    assert_eq!(health[0].rtt_ms, Some(125.0));
    assert_eq!(health[0].fps_sent, None);
    assert_eq!(health[0].keyframe_requests_received_per_sec, None);
}

#[cfg_attr(not(target_arch = "wasm32"), test)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test)]
fn zero_window_or_counter_reset_gives_no_rate() {
    let (earlier, now) = outbound_video_pair();
    // Same timestamp on both sides: no window, so no rate.
    let mut same_time = now.clone();
    same_time.outbound_rtp[0].timestamp_ms = Some(EARLIER_MS);
    assert_eq!(
        outbound_health(&same_time, Some(&earlier))[0].fps_sent,
        None
    );
    // Counter went backwards (the track was replaced): no rate.
    let mut reset = now;
    reset.outbound_rtp[0].frames_sent = Some(10.0);
    assert_eq!(outbound_health(&reset, Some(&earlier))[0].fps_sent, None);
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen_test]
fn js_report_is_read_into_records_and_mapped() {
    // A JS Map keyed by id has the same `values()` surface an RTCStatsReport has.
    fn report(outbound_frames: u32, pli: u32, ts: u32) -> wasm_bindgen::JsValue {
        js_sys::eval(&format!(
            "new Map([
                ['V1', {{ id: 'V1', type: 'outbound-rtp', kind: 'video', timestamp: {ts},
                          framesSent: {outbound_frames}, packetsSent: 1100, pliCount: {pli} }}],
                ['R1', {{ id: 'R1', type: 'remote-inbound-rtp', kind: 'video', timestamp: {ts},
                          localId: 'V1', packetsLost: 12, jitter: 0.0625, roundTripTime: 0.125 }}],
                ['T0', {{ id: 'T0', type: 'transport', selectedCandidatePairId: 'CP1' }}],
                ['CP1', {{ id: 'CP1', type: 'candidate-pair', currentRoundTripTime: 0.25 }}],
                ['X0', {{ id: 'X0', type: 'certificate' }}]
            ])"
        ))
        .unwrap()
    }
    use elementium_web::stats::read_report;
    let earlier = read_report(&report(300, 2, 1000));
    let now = read_report(&report(330, 5, 2000));
    let health = outbound_health(&now, Some(&earlier));
    assert_eq!(health[0].fps_sent, Some(30.0));
    assert_eq!(health[0].keyframe_requests_received_per_sec, Some(3.0));
    assert_eq!(
        health[0].rtt_ms,
        Some(125.0),
        "remote report wins over the pair"
    );
    assert_eq!(health[0].jitter_ms, Some(62.5));
}
