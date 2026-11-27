# Contract: Call diagnostics

**Satisfies**: FR-014, FR-023, FR-025, FR-026, SC-005, SC-006 · **Date**: 2026-11-25

These counters are what one structured log line reports per call, every 10 seconds,
throttled (constitution II), and once more when the call ends. Field names are stable. The
far-end test harness (quickstart.md) and the M2 diagnosis both read them.

Applying constitution II: every counter that comes in pairs separates "never asked" from
"asked and refused".

## Per outbound video track

| Field | Meaning |
|---|---|
| `track` | `camera` \| `screen` |
| `frames_captured` | frames received from the capture backend |
| `frames_encoded` | frames the encoder emitted |
| `frames_dropped_pacer` | frames dropped before the encoder, by the pacer |
| `keyframes_encoded` | keyframes emitted, whether requested or periodic |
| `keyframe_requests_received` | PLI/FIR received from the SFU |
| `keyframe_requests_answered` | requests that produced a keyframe within 1 s |
| `bitrate_target_kbps` / `bitrate_actual_kbps` | configured rate vs measured rate over the window (M2's 5x overshoot shows up here) |
| `encrypt_failures` | frames that failed E2EE |
| `write_failures` | frames the transport refused |
| `encoder_kind` | `hardware:<api>` \| `software:<codec>` |
| `fps_sent` | frames per second sent over the last second |
| `fps_captured` | pictures per second the capture handed over, over the last second; below `fps_sent` while a still share repeats its last picture (the browser build reports 0) |
| `packet_loss_pct` / `rtt_ms` | from the SFU's receiver reports |

## Per outbound audio track

`frames_captured`, `frames_encoded`, `encrypt_failures`, `write_failures`, `source`
(`microphone` \| `screen_audio`), `audio_scope` (screen audio only), `capture_overruns`
(capture buffer full, samples lost).

## Per inbound track

| Field | Meaning |
|---|---|
| `participant` | user id + device id (not secret) |
| `frames_received` / `frames_decrypted` / `frames_decoded` | three counts, so the stage where a frame is lost is identifiable |
| `decrypt_failures_no_key` / `decrypt_failures_bad_key` | missing key vs wrong key: these are different faults |
| `keyframe_requests_sent` | PLIs we sent |
| `fps_shown` | frames per second rendered (video) |
| `jitter_ms` / `packet_loss_pct` | from the receive path |
| `playout_underruns` | audio playback ran dry (audio) |

## Per call

`state`, `participants`, `own_key_index`, `key_rotations`, `keys_sent`,
`keys_received`, `reconnects`.

## Export (FR-026)

"Save diagnostics" writes one file: these lines for recent calls, plus the last log lines
the app holds, after the redacting layer. Native: a 0600 file the user picks. Web: a
browser download. The same redaction test covers both.

## Rules

- No key material, tokens, SDP or signalling payload contents are logged. Key indices,
  counts, sizes and redacted URLs are fine (constitution IV).
- Each field has a test asserting it is emitted (constitution II, through
  `elementium-observability-test`).
- SC-005 is measured on the **far end**: the harness reads its own receiver's
  decoded-frame count and the PLIs it sent. Our `keyframe_requests_received` must agree
  with that count to within the window. A mismatch is itself a finding.
