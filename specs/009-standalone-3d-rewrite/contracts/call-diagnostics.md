# Contract: Call diagnostics

**Satisfies**: FR-014, FR-023, SC-005, SC-006 · **Date**: 2026-11-25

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

## Per outbound audio track

`frames_captured`, `frames_encoded`, `encrypt_failures`, `write_failures`, `source`
(`microphone` \| `screen_audio`), `audio_scope` (screen audio only).

## Per inbound track

| Field | Meaning |
|---|---|
| `participant` | user id + device id (not secret) |
| `frames_received` / `frames_decrypted` / `frames_decoded` | three counts, so the stage where a frame is lost is identifiable |
| `decrypt_failures_no_key` / `decrypt_failures_bad_key` | missing key vs wrong key: these are different faults |
| `keyframe_requests_sent` | PLIs we sent |

## Per call

`state`, `participants`, `own_key_index`, `key_rotations`, `keys_sent`,
`keys_received`, `reconnects`.

## Rules

- No key material, tokens, SDP or signalling payload contents are logged. Key indices,
  counts, sizes and redacted URLs are fine (constitution IV).
- SC-005 is measured on the **far end**: the harness reads its own receiver's
  decoded-frame count and the PLIs it sent. Our `keyframe_requests_received` must agree
  with that count to within the window. A mismatch is itself a finding.
