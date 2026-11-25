# Research: Standalone 3D Elementium

**Feature**: [spec.md](./spec.md) · **Plan**: [plan.md](./plan.md) · **Date**: 2026-11-25

Each item gives a Decision, its Rationale and the Alternatives rejected. Facts are tagged:

- **[confirmed]**: a primary source fetched on 2026-11-25 says it (URL given).
- **[unverified]**: from search snippets, press, or inference. It must be checked before a
  task depends on it.

Version numbers are the ones current on 2026-11-25. Every pin is re-checked at the start of
the spike that uses it.

---

## R1. Rendering and 3D interface: Bevy, gated by a spike

**Decision**: Bevy is the provisional engine. Native Linux uses wgpu's Vulkan back end. The
browser uses WebGPU through wgpu. The headset uses OpenXR through a Bevy XR plugin. It stays
provisional until a time-boxed spike (plan Phase 0, ~5 days) meets every exit criterion
below. If any criterion fails, the plan returns here before any US1 task starts.

Facts:

- Bevy 0.20 was released on 2026-10-08. [confirmed: https://bevy.org/news/bevy-0-20/]
- Its release notes do not confirm WebGPU as the browser default. They say only that mesh
  shaders are not supported on the web. WebGL2 was the default in older releases.
  [unverified: https://bevy.org/news/bevy-webgpu/]
- `bevy_mod_openxr` 0.6.0 was published on 2026-06-20. Which Bevy release it targets has not
  been checked. No OpenXR crate has been confirmed for Bevy 0.20.
  [confirmed for the version; https://crates.io/api/v1/crates/bevy_mod_openxr]
- The 0.20 notes do not mention world-space or 3D text. They cover 2D UI text only.
  [confirmed absence in the release notes]

**Spike exit criteria** (all must pass):

1. **Desktop**: a 3D scene shows a scrolling list of 500 text items in world space at 60 fps
   on the development machine (SC-007). Text must be legible at the planned reading distance.
   That needs either a working world-space text path or a texture-backed panel approach
   that has been measured.
2. **Text input**: a text field takes IME input, cut and paste, and selection. Chat needs
   this, and the 3D crates are weakest here.
3. **Browser**: the same scene builds for `wasm32-unknown-unknown` and renders through WebGPU
   in current Chromium, with no fallback to WebGL2. The binary size is recorded.
4. **Headset**: an OpenXR plugin compatible with the chosen Bevy release renders the scene
   on Monado (R8). If no compatible plugin exists, the spike records which Bevy release to
   pin to get one.
5. **Lints**: a crate that uses Bevy builds under the workspace's deny-level clippy set.
   Every `#[allow]` Bevy's patterns force (for example, system functions with
   `needless_pass_by_value`) is listed, with a reason, for Complexity Tracking.
6. **Video texture**: a decoded I420 frame from `elementium-codec` uploads to a texture at
   30 fps without blocking the render thread. US2 needs this for video tiles.

**Rationale**: Bevy is the one Rust engine that targets all three surfaces on a single
renderer (wgpu), and it has a maintained OpenXR path. The spec's Notes rule out Pharos's
stack, so Bevy is the leading candidate. The spike makes sure its weak points (text, input,
XR plugin lag) fail fast and cheaply.

**Alternatives**:

- **Raw wgpu with a custom scene graph**: full control, but text, input and layout all have
  to be written from scratch. Kept as the fallback if Bevy fails criteria 1 or 2 but wgpu
  passes 3.
- **Fyrox**: has no browser or XR path that matches ours.
- **egui rendered to textures in a wgpu scene**: good text and input, but not 3D-native. It
  stays a candidate for criterion 1's panel approach: egui inside Bevy panels.

## R2. Matrix client layer: matrix-rust-sdk

**Decision**: Use `matrix-sdk` 0.19.1 with its sliding-sync room list, timeline, OAuth
(next-gen auth) and end-to-end encryption, including recovery and key backup. Native builds
use the SQLite store. The browser uses the `indexeddb` and `js` features.

Facts:

- Next-gen auth is available through `matrix_sdk::authentication::oauth` / `Client::oauth()`
  (MSC3861). QR login is not available on wasm.
  [confirmed: https://docs.rs/matrix-sdk/latest/matrix_sdk/authentication/oauth/index.html]
- The `indexeddb` and `js` features exist. [confirmed: https://docs.rs/crate/matrix-sdk/latest/features]
- **A `wasm32-unknown-unknown` build with IndexedDB compiles on its own.** [confirmed
  2026-11-25, T030] A minimal crate (`Client::builder().homeserver_url(..).indexeddb_store(..)
  .build()`) with `matrix-sdk = "=0.19.1"`, `default-features = false`, features
  `e2e-encryption`, `indexeddb`, `js`, builds for `wasm32-unknown-unknown` in 1m22s (dev
  profile) with no errors. Native uses `e2e-encryption`, `sqlite`, `bundled-sqlite`,
  `rustls-aws-lc-rs`; the crate has no `rustls-tls` feature. The default feature set is
  dropped because it enables `sqlite` and `native-tls`. This only proves it compiles: it
  has not run in a browser.
- **It cannot join this workspace as the dependencies stand.** [confirmed 2026-11-25, T030]
  `matrix-sdk` 0.19.1 pulls `vodozemac` 0.11.0, which needs `base64ct ^1.8.3`.
  `str0m-proto` 0.1.2 (from `str0m` 0.16, used by `elementium-webrtc`) needs
  `base64ct >=1.0, <1.8`. One lockfile cannot hold both, so adding `elementium-client` to
  `members` fails at resolution. Options: bump `str0m` (0.26.0 is current on crates.io;
  its API differs from 0.16 and `elementium-webrtc` would need porting), or keep
  `elementium-client` in a separate workspace. Not decided here.
- There is no native MatrixRTC module. See R3. [confirmed]
- matrix-sdk 0.19.1 cannot resolve in the same workspace as str0m 0.16: vodozemac 0.11 needs
  `base64ct` ^1.8.3, and str0m-proto 0.1.2 needs <1.8. str0m 0.26 (str0m-proto 0.8) asks
  only for `base64ct` ^1. [confirmed 2026-11-25 by the 0c build and crates.io metadata]
  **Decision (2026-11-25)**: upgrade str0m to 0.26 (task T172) and keep one workspace,
  rather than a separate workspace for elementium-client.
  **Resolved (2026-11-25, branch 009-str0m-026)**: with str0m 0.26.0 a throwaway member
  depending on `matrix-sdk = { version = "=0.19.1", default-features = false, features =
  ["e2e-encryption"] }` resolves with one `base64ct v1.8.3` and vodozemac 0.11.2, and
  `cargo check -p` on it passes. [confirmed]
  **str0m crypto features**: the default (`aws-lc-rs`), as on 0.16. 0.26 adds `rust-crypto`,
  `apple-crypto`, `openssl`, `wincrypto` and `*-dimpl` variants; none is needed on Linux and
  none is enabled, so there is no change in behaviour. Native only; str0m is not built for
  wasm.

**Rationale**: This is the SDK Element X uses. It covers FR-004 to FR-009 (sign-in,
verification, recovery, the timeline and decryption) without us writing any crypto. It is
the only mature Rust option.

**Alternatives**: raw ruma with our own sync and vodozemac. Rejected as months of work that
would duplicate the SDK and its security review.

**Secret storage**: SDK tokens and the store passphrase go through `SecretStore`
(contracts/platform-traits.md). In the browser, that is IndexedDB data encrypted with a key
derived from a user passphrase. A browser cannot hold a secret without the user present;
this is a stated limitation of FR-019, not a gap in the design.

## R3. MatrixRTC signalling: written natively in Rust (the largest new piece)

**Decision**: Write a new crate, `elementium-matrixrtc`. It covers membership events,
transport discovery, the LiveKit JWT exchange and per-participant key distribution, all on
top of `matrix-sdk`. It replaces what Element Call does inside the widget today. The wire
shapes are in [contracts/matrixrtc-wire.md](./contracts/matrixrtc-wire.md).

Facts:

- `matrix-sdk` 0.19.1 has no MatrixRTC membership sending, no MSC4143 transport lookup, no
  JWT exchange and no call-key code. [confirmed:
  https://docs.rs/matrix-sdk/latest/matrix_sdk/]
- `matrix-sdk-base` has read-side helpers for active calls (`room/call.rs`).
  [unverified: search snippet]
- `ruma-events` has a `call::member` module. [confirmed:
  https://docs.rs/crate/ruma-events/0.34.0/source/src/call/member.rs]
- Element Call v0.29.0 was released on 2026-11-24.
  [confirmed: https://github.com/element-hq/element-call/releases]
- matrix-js-sdk defines `org.matrix.msc3401.call.member` (legacy),
  `org.matrix.msc4143.rtc.member` (new) and `io.element.call.encryption_keys`.
  [confirmed: matrix-js-sdk `src/@types/event.ts`]
- **Which membership type Element Call v0.29.0 sends by default is unknown.** [unverified]
  Today's shims also watch `m.call.member` and `m.rtc.member`.
- MSC4143 defines `m.rtc.member` as a sticky event and keys as encrypted to-device
  `m.rtc.encryption_key`, with the unstable name `io.element.call.encryption_keys`.
  The MSC was merged as a proposal on 2026-10-21 and is not yet in a spec release (R15).
  [confirmed text: https://github.com/matrix-org/matrix-spec-proposals/blob/main/proposals/4143-matrix-rtc.md]

**Method (constitution V, diagnosis before code)**: plan task 0.3 records what Element
Call v0.29.0 actually puts on the wire, using the existing test-env and the Playwright
harness. It captures the state events, to-device types and JWT request body, all redacted.
That capture is checked in as test fixtures. The contract is then fixed to whatever the
capture shows.

**Interop rule** (constitution VII): read every membership type in the contract. Send the
type the capture shows Element Call sending. Send a legacy type in parallel only if the
capture shows a current client needs it to see us; mark that code for removal. The
versions targeted are in R15.

**Rationale**: FR-001 forbids the widget path, and the SDK has nothing native, so we must
write it. Doing it as its own crate keeps it testable against the fixtures, with no media
in the loop.

**Alternatives**:

- The SDK's `experimental-widgets` feature, with Element Call embedded. Rejected: it is
  exactly the Element dependency FR-001 removes.
- Waiting for upstream native support. Rejected: no timeline. If it lands, our crate's
  public API stays the same and its internals can switch over.

## R4. Call media on native targets: keep `elementium-webrtc`

**Decision**: `CallMediaBackend` on native targets is `elementium-webrtc` (str0m 0.16 +
`livekit-protocol` 0.7) with `elementium-e2ee` frame encryption, carried over unchanged
behind the trait. Only its error type moves to per-surface enums.

**Rationale**: it already joins LiveKit, publishes and subscribes, and encrypts frames in the
format Element Call decrypts (spec "What is already true"). Rewriting working, tested media
code would add risk and do nothing for any FR.

**Alternatives**: the `livekit` Rust SDK (libwebrtc). Rejected: it adds a large C++ build
and is a poor fit for aarch64 cross-builds. It also overlaps with code we already own.

## R5. M2 (far-end keyframe-only video): diagnose on the current tree, now

**Decision**: start the M2 diagnosis in Phase 0, in parallel with the spike, on the current
Tauri tree. The fix lands in the carried-over crates, so the rewrite inherits it.

**Method**:

1. Reproduce with the existing harness (`just test-app-call*` with Element Call as far end).
2. Add the counters in [contracts/call-diagnostics.md](./contracts/call-diagnostics.md) to
   `elementium-webrtc` and `elementium-codec`.
3. Write a failing test for SC-005's threshold (constitution III).
4. Only then pick a cause.

The backlog points to bitrate overshoot (about 5x the target) and keyframe-request handling.
These are hypotheses, not findings (principle V).

**Rationale**: M2 is in code that the rewrite keeps. Waiting for the 3D client would delay
the fix by months, and the current tree already has the harness.

### Status, 2026-11-25 (phase 0b): instrumented, not yet diagnosed

**No cause is chosen.** Steps 2 and 3 are done; step 1 (the baseline run) is blocked, so step 4
has no evidence to act on. The two hypotheses above remain hypotheses.

What exists, all on the carried-over crates:

| Contract field | Where it is counted | State |
|---|---|---|
| `keyframes_encoded`, `encoder_kind` | `elementium-codec` `NegotiatedEncoder` | counted and logged at encoder creation (`video encoder created for camera`) |
| `keyframe_requests_received` / `_answered` | `peer_connection::note_keyframe_request`, `OutboundVideoCounters` | counted per track, "answered" = a keyframe written within 1 s of the first waiting request |
| `keyframes_written`, `frames_written`, `bitrate_actual_kbps`, `fps_sent` | both write paths (`engine::handle_write_video`, `livekit::transport::write_encrypted_or_drop`) | counted on the plaintext frame before encryption |
| `encrypt_failures`, `write_failures` | same two paths | counted |
| inbound `frames_received`, `frames_decrypted`, `decrypt_failures_no_key` / `_bad_key` | `e2ee_io::maybe_decrypt_event` | counted |
| inbound `keyframe_requests_sent` | `peer_connection::request_remote_keyframe` | counted on success only |
| inbound `frames_decoded` | native `VideoPipeline` only | `None` on the LiveKit subscriber path (decodes in `room.rs`); it is not zero |
| `frames_captured`, `frames_dropped_pacer`, `bitrate_target_kbps`, `encoder_kind` on the line | setters exist, nothing calls them yet | absent from the line, never 0. The capture thread lives in `src-tauri`, which the rewrite discards; its own `outbound video` line already carries `captured` and `paced_out` |
| `packet_loss_pct`, `rtt_ms`, `jitter_ms`, `fps_shown` | not implemented | absent |

One `call-diagnostics` line per track every 10 s per peer connection, and one more when the
connection ends (`final_report=true`). In a LiveKit call there are two peer connections
(publisher and subscriber), so outbound lines come from the publisher's `pc_id`.

Baseline (T017): **not measured.** The harness (`just test-app-call-video`) opens a camera.
v4l2loopback devices exist (`/dev/video10`-`13`), but PipeWire also lists a real webcam as a
video source, the application ranks real cameras above loopbacks, and it has no
camera-override switch, so a live run would open the real webcam. `ELEMENTIUM_FAKE_MIC`
covers the microphone only. Needs Alison's OK to use the real camera, or an application
switch that selects a loopback device. The worktree also lacks `element-web-dist`, which the
application build needs.

Red test (T022): `frontend/tests/matrixrtc/keyframe-rate.spec.ts` is written; its verdict
(`keyframe-verdict.ts`) is unit-tested and the spec has no type errors beyond the project's
missing Node typings (`tests/` is outside the tsconfig). It has not been run against a call,
so it has not yet been seen red.

What to read first when the baseline exists: `encoder_kind` (the libvpx fix in the backlog
only matters if the call is VP8), then `keyframe_requests_received` against the far end's
`pliCount`, then `keyframe_requests_answered`, then `bitrate_actual_kbps` against
`bitrate_target_kbps`.

### Status, 2026-11-25 (phase 0b, second pass): baseline measured, M2 does not reproduce here

**No cause is chosen, and no fix was made.** With a fake camera the baseline ran, and T022
(`keyframe-rate.spec.ts`) is **green** on the current code. By the method above that means M2
does not reproduce on this setup, so there is nothing to diagnose yet.

Setup: `ELEMENTIUM_FAKE_CAMERA=/dev/video12` (new; `crates/elementium-media/src/fake_camera.rs`)
selects exactly one source and never falls back; a missing or malformed value is an error.
`startElementium` now refuses a video run without it. The feed was a `v4l2loopback` node
written by `ffmpeg -re -f lavfi -i testsrc2=size=1280x720:rate=30 -c:v mjpeg -pix_fmt yuvj422p
-f v4l2 /dev/video12`. It has to be MJPEG: the capture path asks nokhwa for 1280x720 MJPEG,
and a YUYV-only device fails that match ("Failed to Fufill"), which the app reports as
"another application is using the camera". That first failure was loud and opened nothing else.

Baseline (T017), one far participant (Element Call in a browser), Elementium sending VP8:

| Measure | 120 s run | 600 s run (full SC-005) |
|---|---|---|
| `encoder_kind` / codec | `software:vp8` / VP8 | `software:vp8` / VP8 |
| far end `pliCount` | 0 -> 0 | 0 -> 0 |
| far end `framesDecoded` | 50 -> 3626 (~30 fps) | 57 -> 18007 (~30 fps) |
| far end `keyFramesDecoded` | 41 | 200 |
| `keyframes_written` (ours) | 41 | 200 (periodic, about one per 3 s) |
| `keyframe_requests_received` / `_answered` | 1 / 1 | 1 / 1 |
| `bitrate_actual_kbps` (target 2764) | ~1700 | ~1700 |
| `fps_sent` | ~30 | ~30 |

The two hypotheses in the backlog are not supported on this run: there is no bitrate
overshoot (actual stays at about 60% of target) and no keyframe-request storm (one request,
answered). What this run cannot rule out, because the source is a synthetic test pattern with
one far participant on a local SFU: real camera content, motion and noise driving rate
control; several receivers; a lossy network. M2 was seen with a real camera and real peers.

Open, unexplained: `write_failures=241` appears on the first diagnostics line after the call
connects and never changes afterwards. The picture was healthy, so these look like writes
before the transport was ready, but that is not verified.

Not covered: the same run with `just test-app-call-video` (more participants, plus a share).
Next evidence to get: the same spec with motion in the source, and with 3+ far participants.

### M2 on str0m 0.26 (2026-11-25)

Same setup as the 120 s baseline above (MJPEG test pattern on `/dev/video12`, one far
participant, tree merged with the str0m 0.26 upgrade at f10f24f). Verdict: **unchanged, M2
still does not reproduce.** T022 green. str0m 0.25/0.26 changed NACK recovery and
incomplete-frame expiry, which is the receiving and retransmission side this run exercises
only lightly (no loss), so this says nothing yet about behaviour under loss.

| Measure | 0.16, 120 s | 0.26, 120 s |
|---|---|---|
| `encoder_kind` / codec | `software:vp8` / VP8 | `software:vp8` / VP8 |
| far end `pliCount` | 0 -> 0 | 0 -> 0 |
| far end `framesDecoded` | 50 -> 3626 | 60 -> 3637 |
| far end `keyFramesDecoded` | 41 | 41 |
| `keyframes_written` | 41 | 41 |
| `keyframe_requests_received` / `_answered` | 1 / 1 | 1 / 1 |
| `bitrate_actual_kbps` | ~1700 | ~1698 |
| `fps_sent` | ~30 | ~30 |
| `write_failures` | 241 | 242 |

`write_failures` still appears, flat after the first report, as before.

### M2 under motion, 3 receivers, no loss (2026-11-25, str0m 0.26)

`keyframe-rate.spec.ts` now takes `ELEMENTIUM_KEYFRAME_FAR=N` and judges each receiver on its
own. Three far participants, MJPEG feed with motion and temporal noise (ffmpeg filters only,
1280x720 at 30 fps). **Loss was not simulated**: the SFU container uses `network_mode: host`
and has no `NET_ADMIN`, so `tc netem` in it would act on the host's interfaces; skipped.

| Run | Source | Result | far `pliCount` | `framesDecoded` |
|---|---|---|---|---|
| 120 s | mandelbrot + noise | green | 0 on all 3 | 63 -> 2824 (about 23 fps; sender 15-25 fps, ~4.9 Mbps against a 2764 target, host load ~30) |
| 600 s | mandelbrot + noise | red, **invalid** | 116 on all 3 | stalled at 349 |
| 600 s | testsrc2 + noise + hue | green | 0 on all 3 | 55 -> 18049 (30 fps) |

The red run failed its positive control. The feed itself collapsed: ffmpeg's speed fell from
1.0x to 0.2x by minute 3 (mandelbrot's cost grows as it zooms), so the source delivered a frame
every few seconds and the pictures froze. Elementium's counters then read: `fps_sent` 0.2,
`bitrate_actual_kbps` ~97, `keyframe_requests_received` 116, `keyframe_requests_answered` 14,
`keyframes_written` 132 of 348 frames, `write_failures` 94. The far ends asked for keyframes of
a picture that had stopped arriving, which is what a dead source should look like; it is
not M2's signature (a live camera). Not used as evidence.

The same call on a feed that held 30 fps for the full 10 minutes: every receiver 0 PLIs, 30 fps
decoded, `keyframe_requests_received` 1 / answered 1, `bitrate_actual_kbps` ~1700,
`write_failures` 240 flat (still present, constant after the first report).

One open observation worth its own look, not diagnosed here: with a stalled source Elementium
answered only 14 of 116 keyframe requests. A frozen camera therefore freezes the far end for
good rather than refreshing it. Whether the original M2 camera (an OBSBOT via gst) stalled in
this way is a hypothesis, not a finding.

Verdict: M2 does not reproduce under motion with three receivers on a healthy source. Still
untested: packet loss and a real camera.

### M2 under motion, 3 receivers, loss 3% (2026-11-25, str0m 0.26)

The SFU now sits on a compose bridge (`test-env/docker-compose.yml`, 7880, 7881 and 7882/udp
published on loopback, `--node-ip 127.0.0.1`). `test-env/netem.sh` runs `tc` from a sidecar
that joins the SFU's network namespace (the SFU image has no `tc`), never the host's.
Applied about 45 s after the app started: `qdisc netem root limit 1000 delay 20ms 10ms loss 3%`
on the SFU's `eth0`. It is egress only, so it shapes what the SFU sends to its viewers; traffic
into the SFU, including Elementium's uplink, is not shaped. A call spec still passes on the
bridged SFU without loss (120 s, 1 receiver: pliCount 0, framesDecoded 66 -> 3641).

Feed: testsrc2 + noise + hue, ffmpeg held 1.0x (30 fps) throughout. VP8, 3 receivers.

| Run | Result | far `pliCount` (each of 3) | far `framesDecoded` | Elementium counters at end |
|---|---|---|---|---|
| 120 s | green | 0 | 51 -> 3627 | requests 1/1, 1674 kbps, 30 fps |
| 600 s | green | 0 | 53 -> 18027 | requests 1/1, 1715 kbps, 30 fps, `write_failures` 241 |

Verdict: unchanged, M2 does not reproduce with 3% loss and 20 ms +/- 10 ms delay on the SFU's
downlink. Every receiver decoded 30 fps, so NACK recovery covered the loss. Not measured: the
netem drop counters (`tc -s` was not captured, so the effect on the wire is inferred from the
qdisc being present, not from dropped-packet counts), loss on Elementium's uplink (needs ifb),
and the real camera.

### Verdict (T023, 2026-11-25): M2 not reproduced, no cause chosen

**Decision (2026-11-25)**: close phase 0b with M2 recorded as not reproduced. No fix is made
under T024, because the method above (step 4) needs evidence of a cause, and none of the
counters point to one.

Evidence, all runs above, VP8, Element Call far ends on a local SFU:

| Condition | str0m | Receivers | Result |
|---|---|---|---|
| test pattern, 120 s and 600 s | 0.16 | 1 | green, 0 PLIs, ~30 fps decoded |
| test pattern, 120 s | 0.26 | 1 | green, unchanged |
| motion + noise, 120 s and 600 s | 0.26 | 3 | green, 0 PLIs on every receiver |
| motion + noise, 3% loss, 20 ms +/- 10 ms on the SFU downlink, 120 s and 600 s | 0.26 | 3 | green, 0 PLIs, NACK covered the loss |

Neither backlog hypothesis holds on these runs: bitrate stays at about 60% of target, and the
far end sends one keyframe request, which is answered.

The one red run (the stalled mandelbrot source) shows the spec can fail, and points to a
hypothesis that fits M2's signature: when the source stalls, Elementium answers 14 of 116
keyframe requests, so a far end that loses its picture stays frozen. Whether the OBSBOT feed
that showed M2 stalled like this is not known. T173 takes this on, tests first, and replaces
T024's fix.

Still untested, each logged as a task: loss on Elementium's uplink (T174, needs ifb in the
SFU's namespace) and a real camera (T175, only with Alison's OK to open it). `write_failures`
(~240, flat after the first report) stays unexplained; it did not change any run's result.

## R6. Browser call media: a separate `CallMediaBackend`

**Decision**: in the browser, use `RTCPeerConnection` via `web-sys`, with LiveKit signalling
over a browser WebSocket and the shared `livekit-protocol` types. Frame E2EE uses
`RTCRtpScriptTransform` where available, falling back to `createEncodedStreams`.

Facts:

- livekit-client's support check is `isInsertableStreamSupported() ||
  isScriptTransformSupported()`. [confirmed: livekit-client `src/e2ee/utils.ts`]
- Firefox shipped `RTCRtpScriptTransform` in 117. [unverified]
- Firefox's `getDisplayMedia()` captures no audio. [confirmed:
  https://caniuse.com/mdn-api_mediadevices_getdisplaymedia_audio_capture_support]
- Chrome's audio support on Linux is [unverified].

**Target compatibility map** [inferred, unverified until each target builds in Phase 0 or
the phase concerned]:

| Crate | Linux x86_64 | aarch64 (Steam Frame) | wasm32 (browser) |
|---|---|---|---|
| elementium-types | yes | yes | yes, expected |
| elementium-e2ee | yes | yes | framing and crypto only; transport hook differs |
| elementium-webrtc (str0m, tokio full, tungstenite, if-addrs) | yes | yes | **no**: needs sockets |
| elementium-codec (libvpx, opus, openh264, VAAPI) | yes | software codecs expected; **no VAAPI** | **no** |
| elementium-screen (PipeWire, portal, X11) | yes | not used (no share in US5) | **no** |
| elementium-media (PipeWire, cpal) | yes | yes, if SteamOS ships PipeWire [unverified] | **no** |
| elementium-keyring (Secret Service, file) | yes | file backend; Secret Service [unverified] | **no** |

**Rationale**: the browser already has WebRTC and its own encoders. Shipping str0m to wasm is
not possible, since it needs raw UDP. Only the transport is duplicated; signalling and frame
formats are shared.

**Limitation (FR-020)**: share audio in the browser depends on the browser. Where none is
supplied, the UI says so (data-model PlatformBuild).

## R7. Steam Frame: native aarch64 SteamOS, software codec first

**Decision**: build a native `aarch64-unknown-linux-gnu` binary. Call media uses software
codecs (libvpx and opus) first. A hardware encoder is only investigated once US5 runs.

Facts:

- The Steam Frame uses a Snapdragon 8 Gen 3 with Arm64 SteamOS. Valve says native Arm
  software runs directly. [confirmed:
  https://partner.steamgames.com/doc/steamhardware/steamframe/compatibility]
- It has 16 GB of RAM. [unverified: press]
- The OpenXR runtime's identity is [unverified]. No hardware video encode API (V4L2, Vulkan
  Video or VA-API) has been found documented. [unverified]

**Rationale**: software VP8 at headset call resolutions is expected to fit within a
Snapdragon 8 Gen 3's CPU budget [unverified; measured in US5]. Picking a hardware API now
would mean guessing.

**Alternatives**: running the x86_64 build through translation. Rejected because Valve
recommends native Arm, and translation would cost frame time on the headset.

## R8. Headset stand-in before hardware: aarch64 build + Monado

**Decision**: until a Steam Frame is available:

- Test the XR path on the development machine with Monado.
- Cross-build and run the aarch64 binary in CI or under emulation for non-XR checks.

Facts:

- Monado's `qwerty` driver (`QWERTY_ENABLE=1`) needs the debug GUI (`XRT_DEBUG_GUI=1`), so
  it is not headless. [confirmed: https://monado.freedesktop.org/developing-with-monado.html]
- An `XR_MND_headless` extension is mentioned. [unverified]
- Monado on aarch64 is [unverified].

**Consequence**: XR checks run locally with a display, not in headless CI, until a headless
path is proven. US5's acceptance on real hardware stays a manual step (quickstart.md).

## R9. Test harness: keep the far-end rig, retire the in-app JS

**Decision**: keep `test-env/` (Synapse, nginx rtc-transports shim, livekit-server,
lk-jwt-service) and `frontend/tests/matrixrtc/` (Playwright driving real Element Call in
Chromium). That makes Element Call the interop far end for SC-005 and SC-006, and the
source of the R3 wire captures. Retire `frontend/src/shim`, the renderer, autojoin, the
Element Web scripts and the bundled Element Call (FR-002).

**Rationale**: the far end must be the real Element Call (FR-012). That rig already exists
and measures received video (`video-accounting.ts`). Only the Elementium side of each test
changes: the Tauri app is replaced by the new binary, driven by a test control interface.

**Note**: `test-env/README.md` records that Synapse has no MSC4143 `rtc/transports`
endpoint. The nginx shim serves it. The native client must try that endpoint first and then
fall back to `.well-known` `org.matrix.msc4143.rtc_foci` (contracts/matrixrtc-wire.md).

## R10. Platform seams: one traits crate, implementations per platform

**Decision**: one crate, `elementium-platform`, holds the traits in
[contracts/platform-traits.md](./contracts/platform-traits.md). The existing crates provide
the Linux implementations. The app crate picks implementations once at startup (Alison,
2026-11-25).

**Rationale**: FR-018a. Callers see only capabilities, so Windows and macOS are added
without changes elsewhere.

**Alternatives**: `cfg` at each call site. Rejected: it spreads platform knowledge into call
and UI code, which is the coupling Alison asked to avoid.

## R11. Repository and retirement order

**Decision**: the rewrite stays in this repository (FR-024):

1. New crates join the workspace alongside `src-tauri`.
2. The Tauri app stays buildable until the new app reaches call and share parity (US2 + US3).
   Until then, the Tauri app is the only working call client.
3. Retirement then follows, one piece per commit: `src-tauri`, `frontend/src`,
   `element-web-*`, `elementium.config.sh`, and the matching justfile recipes and flake
   outputs.

**Rationale**: retiring Tauri after US1 alone would leave no working call client for weeks.
Removing pieces in separate commits keeps each one revertable (user git mandate).

## R12. Fast edit-run loop: Bevy "fast compiles" from day one

**Decision**: the fast-compile setup lands in phase 0a, as the first commit of the
rendering spike, before any scene code. It is not deferred. It is measured against a
budget: **an incremental rebuild after a one-line change to a UI system takes 3 s or
less on ali-desktop**. The check is in quickstart.md §2. Alison asked for this on
2026-11-25.

Pieces:

1. **Dynamic linking, dev only.** `elementium-app` gets a `dev` cargo feature that
   enables `bevy/dynamic_linking`. `just app-dev` *(new)* passes `--features dev`.
   It takes over the name `just dev` in phase 5, when the Tauri recipe is retired.
   - Release, wasm and aarch64 (Steam Frame) builds never enable it.
   - A CI check builds the release binary and fails if it links `libbevy_dylib`.
   - Bevy's setup page advises against shipping with dynamic linking. It also needs the
     toolchain's `target-libdir` on `PATH` for `cargo test --doc`.
     [confirmed: https://bevy.org/learn/quick-start/getting-started/setup/]
2. **Linker.** The repo already links with mold, through `clang -fuse-ld=mold` in
   `.cargo/config.toml` for `x86_64-unknown-linux-gnu`, and the flake devshell supplies
   `mold`. Keep both.
   - The alternative is lld (`-fuse-ld=lld`), or rust-lld where the toolchain defaults
     to it.
   - Bevy's page calls mold "up to 5×" faster than LLD, with caveats. It also says that
     turning off dynamic linking *may* help mold ("[citation needed]" on the page). So
     the 3 s budget is measured both ways, and the faster one is kept.
   - An `aarch64-unknown-linux-gnu` linker entry is added in phase 7, not now.
3. **Profiles.** Bevy recommends `[profile.dev] opt-level = 1` with
   `[profile.dev.package."*"] opt-level = 3` [confirmed, same page].
   - The workspace already has `package."*" = 3`, and the media crates are already at 3
     (their comment in `Cargo.toml` explains why).
   - Workspace `opt-level = 1` is adopted only if it stays within the 3 s budget.
     `opt-level = 1` on app code costs compile time, and its benefit is mostly Bevy's
     own code, which `package."*"` already covers.
   - The spike measures both settings and records the result.
4. **Nightly extras, opt-in only.** These go in a separate `devShells.nightly` in
   `flake.nix`, using the nightly toolchain from the existing `rust-overlay` input with
   `rustc-codegen-cranelift-preview`, plus a `.cargo/config.toml` variant that only
   that shell selects. The default shell and CI stay on stable and must keep working.
   - **Cranelift** for workspace crates; dependencies stay on LLVM. Bevy's page says
     it is about 30% faster than LLVM, best on Linux, and does not yet work for wasm.
   - **`-Zshare-generics=y`**, from Bevy's page.
   - **`-Zthreads=N`**, the parallel front end. It is on neither Bevy's page nor
     Alison's request; this plan adds it as a candidate, and its effect is measured,
     not assumed.
5. **Nix.** The default devshell already provides clang and mold. The `dev` feature
   needs no Nix change. With dynamic linking, the dylib must be found at run time:
   `cargo run` sets this up, but a binary started directly needs the toolchain
   `target-libdir` on `LD_LIBRARY_PATH`. The devshell's `shellHook` exports that.

**Fact gap**: Bevy's setup page gives no incremental rebuild figures. The 0.8–3.0 s
range in Alison's request is not on the page that was fetched. The 3 s budget is
therefore ours, and the spike records the numbers it actually measures.

**Source version**: the setup page fetched is written for Bevy 0.19 (its snippets show
`bevy = "0.19"`). The feature name, profile and linker guidance above is therefore
[unverified] for 0.20. The spike's first commit re-checks it against the 0.20 page.

**Rationale**: a 3D UI is tuned by eye, many times an hour. A slow loop slows every later
phase, so it is set up first and measured.

**Alternatives**: hot reloading of systems (for example `bevy_simple_subsecond_system`
or `dexterous_developer`). Not adopted now: they need nightly or extra tooling, and their
support for Bevy 0.20 is [unverified]. They can be revisited if the 3 s budget fails.

---

## R13. Observability: `tracing` throughout, no OpenTelemetry yet

**Decision**:

- `tracing` spans and events everywhere, with `tracing-subscriber` layers. Both are
  workspace dependencies already, as is `tracing-appender` for the native log file.
- Every boundary crate opens a span per operation. Spans carry the `CorrelationId` from
  `elementium-types` for the app instance, session, call and track.
- Media-health metrics are fields on the throttled `call-diagnostics` event
  (contracts/call-diagnostics.md), not a separate metrics library. One line every 10 s
  per call is enough to graph from, and needs no exporter.
- Three layers in the app's subscriber: the redacting layer (constitution IV) first, then
  the file writer (native, 0600) or browser console (web), then an in-memory ring buffer
  that "Save diagnostics" reads (FR-026).
- Web: a `tracing` layer that writes to the browser console. Candidate crate
  `tracing-web` **[unverified]** for current `tracing-subscriber`; checked in phase 1.
- Tests use `elementium-observability-test`, which already captures events in memory.
  It gains span capture, so a test can assert a span was opened with its correlation id.

**Rationale**: the stack already exists and works in this repo (spec 002). Signals as
structured events keep one pipeline from code to log to export, so the export cannot
miss a signal the log has.

**Alternatives**:

- *OpenTelemetry (OTLP export)*: rejected for now. This is a single-user client with no
  collector to send to, and it adds an exporter and a runtime to every target, including
  wasm. Because export is just another layer, an OTLP layer can be added later without
  touching instrumented code (constitution VI).
- *`metrics` crate with a recorder*: rejected for now. A second pipeline beside
  `tracing` that the export would also have to read.

## R14. Mutation testing: cargo-mutants (constitution III)

**Decision**: use cargo-mutants 27.1.0, from nixpkgs through the devshell (flake.nix).

- `just mutants-diff` runs `cargo mutants --in-diff` on the branch's diff against `main`.
  The diff is made with `git diff --no-ext-diff`, because a configured external diff tool
  (difftastic) would otherwise write a file cargo-mutants cannot read.
- `just mutants` runs the whole workspace (`--workspace`), and `just mutants <crate>` one
  crate (`-p`). Each story checkpoint runs it on the crates the story touched.
- Settings live in .cargo/mutants.toml. Each `exclude_re` or `exclude_globs` entry needs a
  comment giving its reason. Results go to mutants.out/, which is ignored by git.
- cargo-mutants copies the tree into `TMPDIR` before each run. Point `TMPDIR` at a disk with
  room (one copy plus its target/) if /tmp is small.
- Caught percentage = caught ÷ (caught + missed). Unviable mutants (they do not build) are
  left out. Timeouts are reported apart.
- Target: at least 80% caught per core and boundary crate.

**Open**: cargo-mutants runs host tests, so wasm-only code in elementium-web is not covered.
The phase 1 setup task decides how it is tested (host-buildable logic, or exclusion with a
reason).

**Baseline** (existing crates on this branch, 2026-11-25, `-j 4 --timeout 120`):

| Crate | Mutants | Caught | Missed | Unviable | Timeout | Caught % |
|---|---:|---:|---:|---:|---:|---:|
| elementium-types | 109 | 67 | 14 | 28 | 0 | 82.7 |
| elementium-e2ee | 160 | 47 | 18 | 91 | 4 | 72.3 |
| elementium-keyring | 62 | 10 | 13 | 39 | 0 | 43.5 |
| elementium-observability-test | 20 | 6 | 2 | 12 | 0 | 75.0 |
| elementium-codec | 879 | not run | | | | |

- elementium-types meets the target. Its misses are small accessors such as
  `I420Frame::height` and `CorrelationId::as_str`.
- elementium-e2ee misses 13 in src/lib.rs and 5 in src/h264.rs.
- elementium-keyring misses 6 in src/file_backend.rs (including `random_bytes` returning
  zeros), 6 in src/lib.rs and 1 in src/keyring_backend.rs.
- elementium-observability-test misses `LogCapture::install_global` and `LogCapture::clear`
  being replaced by no-ops.
- elementium-codec was not run: 879 mutants is a long run. Its first checkpoint run sets
  its baseline.

These figures are the starting point. Each story's mutation task records the new figures
here.

## R15. Protocol versions targeted (constitution VII)

**Decision**: target the latest stable Matrix spec and the latest revisions of the
MatrixRTC proposals below. Use each proposal's unstable prefixes until a stable spec
release includes it. This table is the pinned record. Review it when Matrix releases a
spec version, when one of these MSCs changes, and when Element Call or lk-jwt-service
releases.

Checked 2026-11-25 against spec.matrix.org, the matrix-spec-proposals repository and the
element-hq releases pages. Re-checked on 2026-11-25 after the 0c capture (T029): the same
sources, plus the element-web, synapse and matrix-spec-proposals pull request pages. The
GitHub releases pages show day and month only, so the year 2026 is taken from the date of
the check. Fixture citations such as `A[48]` are explained in
contracts/matrixrtc-wire.md, Capture provenance.

| Item | Target | State on 2026-11-25 | Used for |
|---|---|---|---|
| Matrix spec | v1.19 (2026-07-08) | Latest stable release | Client-server API |
| MSC4143 MatrixRTC | revision `773fe468f` (2026-10-21), unchanged on 2026-11-25 | Merged as a proposal on 2026-10-21; spec PR matrix-spec #2480 linked 2026-11-20; not yet in a spec release | Slots (`rtc.slot` state) and membership (`rtc.member`), transports per member. **Not sent by Element Call 0.29.0 in the capture** (see below) |
| MSC4195 LiveKit transport | revision `01df19653` (2026-11-09) in R15 as written; the page shows merge on 2026-10-21 and I could not confirm a later head | Merged as a proposal; spec PR missing. Not implemented by Synapse 1.166.0 as far as the capture shows (404, see below) | `livekit` transport, SFU grant through the homeserver-proxied JWT service |
| MSC4354 sticky events | revision `2df06b0e8` (head on 2026-11-25; R15 had `fd4a696e4`, 2026-10-20) | Merged; the merge comment is dated 2026-11-20 | Carries `rtc.member`. Synapse 1.166.0 has none (capture) |
| MSC4140 delayed events | revision `02a1abfbd` (head on 2026-11-25; R15 had `b7cb09664`, 2026-09-29) | Merged; the merge comment is dated 2026-11-13 | Scheduled leave if the client vanishes. Not used in the capture ("endpoint is not supported") |
| MSC4075 call notification | revision `4bdec0f96` (2026-10-16, PR head), unchanged | Open | `rtc.notification` ring or notify. Sent by Element Call 0.29.0 as `org.matrix.msc4075.rtc.notification` (capture); optional for us |
| MSC3401 legacy group VoIP | none | Closed as obsolete | The `org.matrix.msc3401.call.member` state event **is what Element Call 0.29.0 sends** (capture, `A[48]`), so we read it and, unless the owner decides otherwise, send it |
| MSC4533 MatrixRTC widget actions for LiveKit endpoints (new row) | revision `d3528bd0f` | Open. Implementation PRs merged: matrix-widget-api #166, element-web #35446 (merged to develop 2026-10-14), matrix-rust-sdk #7279, element-call #4331 (2026-11-04) | `rtc_livekit_get_token` and `rtc_livekit_delegate_delayed_leave` widget actions. Not exercised in the capture |
| MSC4515 RTC transports discovery for widgets (new row) | revision `55faad8` | Open; last activity 2026-10-26; transport discovery is now defined by MSC4519 | `get_rtc_transports` widget action. Not exercised in the capture |
| MSC4519 MatrixRTC transports registry (new row) | revision `34f78fb` | Open with `unresolved-concerns`; opened 2026-07-28; FCP cancelled 2026-09-01 | Registry of transport types behind a `/transports` endpoint. Named by MSC4515 |
| Call encryption keys | `io.element.call.encryption_keys`, to-device, Olm-encrypted. Settled by the capture | No separate key MSC found. Sent as `io.element.call.encryption_keys` by Element Call 0.29.0, never as `m.rtc.encryption_key` (`A[87]`) | Per-participant frame keys, to-device. Content shape in contracts/matrixrtc-wire.md §4 |
| Element Call | v0.29.0 (2026-11-24) | Latest release on 2026-11-25. The release notes name none of MSC4533, MSC4515 or MSC4195 | The interop yardstick |
| lk-jwt-service | v0.10.0 (2026-11-12) | Latest release on 2026-11-25. Adds the stable Client-Server endpoints per MSC4195; the standalone endpoints still work. The capture ran an unpinned `:latest`, so its exact version is unknown | SFU grant. The capture used `/sfu/get` |
| Element Web (new row) | Capture ran v1.12.25 | Latest release is v1.12.36 (2026-11-24). Its release notes name neither MSC4533 nor MSC4515. element-web #35446 (MSC4533 widget actions) was merged to develop on 2026-10-14. I did not find which release first contains it, and found no element-web change for MSC4515 | Host for the embedded Element Call in the capture |
| Synapse (new row) | Capture ran 1.166.0 | Latest release is v1.166.0 (2026-11-24). The capture got 404 from `.../io.element.msc4195/rtc/livekit/delegate_delayed_leave`. Synapse serves the unstable `/_matrix/client/unstable/org.matrix.msc4143/rtc/transports` behind `msc4143_enabled`; the stable path waits on Synapse #20425 (issue #19652, closed 2026-10-29). I found no sign of MSC4195 delegation | Homeserver |

Open points from the 0c wire capture (T025–T027) against Element Call v0.29.0, as settled
on 2026-11-25:

- Whether Element Call sends `org.matrix.msc4143.rtc.member` as a sticky event, the older
  `m.call.member` state form, or both, by default. **Settled.** Only the state form
  `org.matrix.msc3401.call.member`, on join and leave (`A[48]`, `A[108]`). The widget
  asked for the `rtc.member` capability and never sent one. This holds for Synapse 1.166.0,
  which has no sticky events. What Element Call sends against a server that has them is
  not captured.
- The current homeserver-proxied path for the SFU grant (MSC4195 names an
  `io.element.msc4195` unstable prefix) and its request body. **Settled for the legacy
  path:** `POST {livekit_service_url}/sfu/get` (`A[45]`). **Still [unverified] for the
  delegated path.** It never ran. The only call under the prefix was
  `delegate_delayed_leave`, which got 404 (`A[126]`).
- Whether any current client still needs MSC3401 or `m.call.member` shapes from us.
  **Settled: yes.** Element Call 0.29.0 sends the MSC3401 event name itself.

**Grant path decision.** Constitution VII asks the native client to speak the
current protocol. Upstream now has a delegated path (MSC4533 widget actions, MSC4515
transport discovery, MSC4195 grant through the homeserver), and the capture has only the
legacy path. Should the native client speak the delegated path, the legacy path, or both?
The facts that bear on it: the legacy path is what Element Call 0.29.0 and Synapse 1.166.0
used end to end; the delegated path is merged in the widget API, Element Web develop and
Element Call but its MSCs are still open, and no server we can test against implements it.

Decision (2026-11-25): **both, preferring delegated.**

- Both paths sit behind one trait in crates/elementium-matrixrtc, so callers do not know
  which one ran (constitution VI).
- The delegated path (MSC4533 token via the homeserver, MSC4515/MSC4519 transport
  discovery, MSC4195 delayed leave) is used when the homeserver advertises it.
- Otherwise the client falls back to the legacy path: OpenID `request_token`, then
  lk-jwt-service `/sfu/get`. This is the path the 0c capture holds.
- The choice and its reason (advertised or not, and any error from the delegated attempt)
  are logged, so a fallback is never silent (constitution II).
- Tests: the legacy path is tested against the 0c fixtures; the delegated path against a
  fake homeserver until a released server implements it, then against a capture.
- The exact advertisement the selection reads is pinned when a released server ships it;
  until then the fake defines it, and the selection test is re-checked at each R15
  review.

**Rationale**: constitution VII. MatrixRTC moved in October 2026: MSC4143 was rewritten
around slots and sticky membership, and the standalone JWT endpoints became legacy. A
client written against last year's shapes would join rooms Element Call no longer sees.

**Validation**: the 0c capture is the check. Each captured shape becomes a fixture test
(contracts/matrixrtc-wire.md, Test fixtures), so a later upstream change shows up as a
failing test when the fixtures are re-captured.

**Extensions**: none planned. Any we add will use the `io.elementium.*` namespace, be
recorded here with its reason, and degrade to plain MSC behaviour for clients without it.
The namespace is confirmed (2026-11-25) but provisional. Decision (2026-11-25): the
product is named Photon, and the namespace follows the reverse-DNS domain chosen for it.
That domain is still open (spec.md, Open questions), so `io.elementium` stays the
provisional value until it is chosen.

- The prefix is defined once, as `EXTENSION_NAMESPACE` in
  crates/elementium-matrixrtc/src/namespace.rs. Every extension event type and field name
  is built from it, so a rename is a one-line change (constitution VI).
- A rename is free only until an extension has been sent in real rooms. After that, old
  events stay in room history and older copies of the app keep sending the old name. The
  rename then needs a compatibility window: read both names, send only the new one, and
  drop the old one in a recorded later release. So the domain should be chosen
  before any extension ships.

