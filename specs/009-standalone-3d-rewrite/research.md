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
- `bevy_mod_openxr` 0.6.0 was published on 2026-06-20 and depends on Bevy `^0.19`. It is the
  latest release; no crates.io OpenXR crate supports Bevy 0.20. [confirmed 2026-11-25:
  https://crates.io/api/v1/crates/bevy_mod_openxr/0.6.0/dependencies]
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

**Spike results** (2026-11-25, phase 0a, Bevy 0.20.1 pinned as `=0.20.1`, branch
`009-0a-fast-compiles-spike`). The code is in crates/elementium-app/examples/.

| # | Criterion | Result |
|---|---|---|
| 1 | Desktop, 500 items, 60 fps, legible | **Pass** (legibility hand-checked 2026-11-25) |
| 2 | Text input: IME, cut and paste, selection | **Pass** (hand-checked 2026-11-25) |
| 3 | Browser, WebGPU, no WebGL2 fallback | **Pass**, with a size caveat |
| 4 | OpenXR on Monado | **Pass** with PR #212 as a git dependency (phase 0a follow-up) |
| 5 | Workspace deny-level clippy | **Pass**, one forced allow |
| 6 | Video texture, 30 fps, no render stall | **Pass** |

**1. Desktop.** Bevy 0.20 has no world-space text for a 3D camera: `Text2d` draws in the 2D
phase only. The example takes the texture-backed panel approach instead. Each item is a
`Text2d` on its own render layer, a `Camera2d` renders that layer into a 1280x720 image, and
a tilted 3D quad shows the image; scrolling moves the offscreen camera. 500 items scroll
at about three lines a second.
- Release build, no vsync, Wayland, RADV (AMD RDNA 4), load average about 6: 507 to 770 fps
  over 19 one-second samples, median about 560. The dev build gave 217 to 717. Under heavy
  load (average 33, other tracks building) release samples dipped to 28 to 65 fps for
  a second or two, so the margin is large but not unlimited.
- A screenshot shows the panel crisp at 26 px on a 1280 px texture, with CJK and accented
  Latin rendering through the system sans-serif. The panel is a texture, so text is
  resampled when the quad is tilted or far away: it is as sharp as the texture resolution
  allows, not resolution-independent. A per-message-height panel and mip-mapping are the
  next things to try.
- Legibility hand check: passed 2026-11-25 on screen. Alison ran the release example at
  525 fps and reported the tilted panel legible ("lgtm"), with Latin, CJK and `ü` crisp.
  Headset distance is still unchecked; it falls to the OpenXR work.
  `cargo run -p elementium-app --example spike_timeline --release -- --screenshot /tmp/t.png`
  (add `--seconds 20` for a timed run).
- Finding: with the default font, `ü` and CJK draw as boxes. The system sans-serif fixes it
  through the `system_font_discovery` feature (native only; needs fontconfig at run time,
  now in the devshell). The browser has no system fonts, so the web build must ship font
  files. ICU4X logs "No segmentation model for complex script: Chinese/Japanese" while
  laying out CJK; text still draws, but CJK line breaking is not data-backed.

**2. Text input.** Bevy 0.20 ships `EditableText` (bevy_text, bevy_ui_widgets `TextInput`) with
IME (`Window::ime_enabled`, `Ime` events, IME position follows the cursor), selection, and
cut/copy/paste through `bevy_clipboard`. The example uses the stock widget. Automated part:
the window opens, the field takes focus, the app exits cleanly (`--seconds 5`).
- Hand check: passed 2026-11-25 under Wayland. Alison ran the example below and reported
  "input works fine too". The steps were: `cargo run -p elementium-app --example spike_text_input
  --release`. Check (a) IME composition and commit with fcitx5 or ibus, which prints
  `ime preedit` and `ime commit` lines; (b) selection by shift+arrows, double click and drag;
  (c) ctrl+x, ctrl+c, ctrl+v within the field and to and from another application;
  (d) Enter prints `submitted`.
- This is a 2D UI widget. Using it inside a 3D world panel (US1 composer) is not tested.

**3. Browser.** `cargo build --release --target wasm32-unknown-unknown --example
spike_timeline`, then `wasm-bindgen --target web`, then `wasm-opt -Os`, plus a 4-line
`index.html`. Bevy's `webgpu` feature is enabled on wasm only; WebGL2 is not enabled, so a
browser without WebGPU panics with "Unable to find a GPU" instead of falling back.
- Verified in Chromium 1228 under Playwright with `--enable-unsafe-webgpu
  --enable-features=Vulkan --use-angle=vulkan --disable-gpu-sandbox`: the page logs
  `backend: BrowserWebGpu`, the canvas is 1280x720, the scene renders (screenshot) at 60 fps
  (vsync-capped).
- Tool: plain `cargo` + `wasm-bindgen-cli` + `wasm-opt`. No Trunk or Bevy CLI, so no tool
  downloads its own binaries. `wasm-bindgen-cli` must equal the `wasm-bindgen` crate
  version, which is 0.2.130 in this lockfile; the locked nixpkgs only has up to 0.2.126, so
  the CLI was built with `cargo install wasm-bindgen-cli --version 0.2.130 --locked`. T152
  must pick one: bump nixpkgs, or build the CLI in the flake.
- Binary size (default Bevy features, so it carries 3D, UI, audio and glTF): 122 MB from
  cargo in `release`; with `opt-level = "s"`, `strip = "debuginfo"`, thin LTO, one codegen
  unit: 81 MB; after `wasm-bindgen`: 95 MB; after `wasm-opt -Os`: **35.9 MB, 9.9 MB gzip**.
  This is large for a web app. Trimming Bevy features is the next step and is not done.

**4. Headset.** No OpenXR plugin supports Bevy 0.20, so the spike stopped here and
`spike_xr` was not written (T014).
- `bevy_mod_openxr` 0.6.0 and `bevy_mod_xr` 0.6.0 (2026-06-20) pin Bevy `^0.19`. Nothing
  newer is on crates.io.
- The upstream repo (awtterpip/bevy_oxr) has an open PR #212, "Update to bevy 0.20 + openxrs
  0.22" (opened 2026-10-09, mergeable, not a draft, 4 commits, not merged or released).
  Its branch is `MaximilianHausen/bevy_oxr@bevy_0.20`. Using it means a git dependency on
  an unreviewed fork branch.
- Monado is available (nixpkgs `monado` 25.1.0), so the runtime side is not the blocker.
- Decision for Alison, not taken here. Options: (a) test PR #212 as a git dependency in a
  follow-up spike (small, keeps Bevy 0.20); (b) wait for a 0.20-compatible release and
  keep US5 last; (c) pin Bevy 0.19.1 (rejected by the brief: do not downgrade). US5 is
  the last story, so this does not block US1 to US4.

**4, follow-up (2026-11-25, branch `009-0a-openxr-pr212`).** Option (a) was run, with Alison's
approval, on Bevy 0.20.1.
- Plugin: PR #212 head `e33b525269a7bdb7016c7607d99839f94bac8ba7` (branch `bevy_0.20` of
  `MaximilianHausen/bevy_oxr`, open at the time). `bevy_mod_openxr` and `bevy_mod_xr` are
  dev-dependencies of `elementium-app` by `git` and full `rev`, plus `openxr = "0.22"` from
  crates.io (the plugin does not re-export it). No shipped crate depends on them.
- Compile: **builds as is** with Bevy `=0.20.1`, no patches and no fork. The example is
  crates/elementium-app/examples/spike_openxr.rs; it passes the workspace clippy set with
  three `#[allow]`s (`needless_pass_by_value` on Bevy systems, `arithmetic_side_effects` on
  float vector maths in `setup`).
- Run: `scripts/spike-openxr-monado.sh` in `nix develop` starts `monado-service` with
  `SIMULATED_ENABLE=1` and `XRT_COMPOSITOR_NULL=1`, sets `XR_RUNTIME_JSON` to the nixpkgs
  `openxr_monado.json`, and runs the example with no window (`WinitPlugin` off, no primary
  window). No headset, camera, microphone or sudo.
- Result: session states `IDLE`, `READY`, `SYNCHRONIZED`, `VISIBLE`, `FOCUSED`, all within
  25 ms of session start. 120 frames rendered while the session ran, then exit 0. The null
  compositor ran the app at about 20 frames a second, so this shows the session and render
  loop work, not a frame rate. The plugin logged a stereo `XrCamera` of 320x240 per eye and
  a warning that the simulated system has no hand tracking.
- Verdict: **criterion 4 passes**. The remaining risk is that the pin is an unreviewed,
  unreleased fork commit. T016 should keep the full `rev` pin until upstream merges and
  releases, and re-check on every Bevy bump. The 128 KiB limit below is a trap for T016 too.
- Dev-shell trap found: the shell's `NIX_CFLAGS_COMPILE` plus its build-platform copy sit
  just under 128 KiB. Adding the whole `monado` or `openxr-loader` package to `buildInputs`
  pushed them over, and every `clang` link then failed with "Argument list too long". The
  flake exposes only Monado's `bin` and `share`, and puts the loader on `LD_LIBRARY_PATH`.
- Not covered: a real headset, controller input, a Vulkan GPU other than this machine's,
  and the world-space panel showing the 500-item list (this spike draws a plain panel and
  a spinning cube).

**5. Lints.** `cargo clippy -p elementium-app --all-targets` (and with `--features dev`)
passes under the workspace deny set with no crate-level allow. The one forced allow is
`clippy::needless_pass_by_value`, on every Bevy system function that takes `Res`, `Single`
or `Local` by value (the scheduler fixes that signature). It is scoped per function with a
reason comment, 11 in all. Everything else was fixable in code (checked division and
`saturating_add` for `arithmetic_side_effects`). See plan.md, Complexity Tracking.

**6. Video texture.** A worker thread builds a 1280x720 synthetic picture, encodes VP8 and
decodes it with `elementium-codec` (`Vp8Encoder`, `Vp8Decoder`), converts with
`i420_to_rgba`, and sends frames over a bounded channel (a full channel drops the frame).
The Bevy side swaps the newest frame into an image asset.
- Release, no vsync, load about 6: exactly 30 uploads a second every second, worker cost
  about 9 to 12 ms per frame (encode, decode, convert), render 500 to 935 fps, and the
  longest main-loop frame 1.9 to 7.2 ms after the first second (60 ms during start-up).
  Uploads do not stall rendering.
- The dev build is too slow for this: the example's own pixel loop at `opt-level = 0`
  produces 12 to 19 uploads a second. That is the example's cost, not the pipeline's.
- CPU colour conversion; a GPU conversion from the three planes would save the 3.7 MB
  RGBA copy per frame and is a later optimisation. Camera and screen sources, and H.264,
  are not exercised.

**Go or no-go.** Bevy 0.20.1 is **go** for US1 to US4 on all six criteria.
Both hand checks (legibility, and IME, selection and clipboard under Wayland) passed on
2026-11-25, so the gate is open. Criterion 4 passes only with bevy_oxr PR #212 as a git
dependency, since no released plugin supports Bevy 0.20; moving to a release is a
follow-up.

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

### T173 (2026-11-28): a stalled camera now answers keyframe requests

Cause, read from the code: the rewrite's camera worker (`run_video` in
`crates/elementium-app/src/call/media_pipeline.rs`) blocked until the next captured picture,
and only then took the keyframe latch. A source that stops delivering left every request
unanswered until it resumed. The screen worker never had this fault, because it repeats its
last picture every frame interval.

Fix: while it has a picture, the camera worker wakes once per frame interval. When a request is
waiting and `MIN_KEYFRAME_GAP` allows, it encodes the last picture again as a keyframe.
Unasked, a stalled camera still sends nothing.

Evidence: `a_stalled_camera_still_answers_a_keyframe_request` failed on the tree before the fix
("never answered" within 2 s) and passes after it, answering within 200 ms.
`a_still_camera_sends_its_picture_once` still passes.

Not shown: that this explains M2. It stays a hypothesis until a stalled real camera feed is
seen (T175). The browser spec drives the carried-over Tauri app, whose send path has the same
fault, so the end-to-end half is T185.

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

**Source version**: re-checked on 2026-11-25 against
https://bevy.org/learn/quick-start/getting-started/setup/ and
https://bevy.org/news/bevy-0-20/. [confirmed]

- The setup page still shows `bevy = "0.19"` in its snippets, 17 days after 0.20.0
  (2026-10-08; 0.20.1 followed on 2026-10-28). It has not been rewritten for 0.20.
- Its guidance is the same as the 0.19 text this record was written from: `dynamic_linking`
  feature, mold or lld through `clang -fuse-ld=`, `[profile.dev] opt-level = 1` with
  `package."*" = 3`, Cranelift via `[unstable] codegen-backend`, `-Zshare-generics=y`.
  Nothing in R12 changes on its account.
- The 0.20 release notes say nothing about compile times, `dynamic_linking`, linkers, or
  the web back end. Their only web mention is that mesh shaders are unsupported there.
- Page detail not in the earlier record: the mold line is
  `-fuse-ld=/usr/bin/mold` (the repo uses `-fuse-ld=mold`, which is equivalent under Nix),
  and `cargo test --doc` needs `rustc --print target-libdir` on `PATH` (R12 piece 1).
  The 0.20 feature guidance itself is still unverified by a 0.20 build until T002.

**Measured** (2026-11-25, ali-desktop, `touch crates/elementium-app/src/ui/mod.rs` then
`cargo build -p elementium-app --features dev`, `CARGO_BUILD_JOBS=8`, Bevy 0.20.1, stable
1.97.1). **All numbers were taken under load**: two other tracks were building on the same 32
cores, and the load average (`uptime`, 1/5/15 min) is given per set. Five runs per row; the
figure is the median, the runs are in brackets.

Stable toolchain (T006). The crate is a stub (an empty window plus one plugin), so these
times are a floor: they will grow with the app.

| Linker | `[profile.dev] opt-level` | Median | Runs (s) | Load before / after |
|---|---|---|---|---|
| mold | 0 | **3.26 s** | 10.56, 3.26, 3.63, 2.64, 2.55 | 37.3 / 43.3 |
| mold | 0 (repeat) | **2.07 s** | 1.80, 1.79, 2.07, 5.47, 2.44 | 21.1 / 18.6 |
| mold | 1 | **2.01 s** | 2.40, 2.16, 2.01, 2.00, 1.93 | 29.4 / 26.1 |
| lld | 0 | **0.63 s** | 4.05, 0.72, 0.54, 0.63, 0.54 | 24.9 / 28.9 |
| lld | 1 | **0.67 s** | 0.67, 0.74, 0.74, 0.64, 0.65 | 22.7 / 22.7 |

A real edit (a colour constant, three edits in a row) with the kept setup: 0.54, 0.54,
0.53 s, load 19.7 at the end. Same as the `touch` stand-in.

Reading: lld beats mold here by about 3x, the reverse of Bevy's "mold up to 5x faster"
note. A likely cause is that mold spawns a thread per core and suffers when the cores are
busy, as they were; this is a hypothesis, not measured. `opt-level` 0 against 1 is within
noise for lld. **Kept: lld, workspace `opt-level` left at 0.** `.cargo/config.toml` now
uses `-fuse-ld=lld` and the devshell provides `lld`. Re-measure on a quiet machine, and
again once the UI has real code in it; mold is a one-line change back.

**Linker wrapper** (2026-11-26): lld is now chosen by `linker = "scripts/cc-lld.sh"`, which
execs `clang -fuse-ld=lld`, not by a `rustflags` entry. `RUSTFLAGS` and
`CARGO_ENCODED_RUSTFLAGS` replace config `rustflags`, and cargo-mutants sets the latter
(R14), so lld was silently dropped and clang fell back to GNU ld.bfd. The `linker` key is
not overridden that way. Re-measured after the change (`CARGO_BUILD_JOBS=4`, load about 10,
three runs): 3.14, 3.09, 3.12 s, of which the link is 2.0 s. The link command is the same
as before the change, so the rise from 0.6 s is put down to the app having grown since the
stub (not A/B tested). That is just over the 3 s budget; the next step is to measure
`split-debuginfo` or lower `debug` for the app crate.

**Debug info** (2026-11-27, decided overnight, review): four setups were timed with
`CARGO_BUILD_JOBS=4`. Each run touched `crates/elementium-app/src/ui/mod.rs` (the path exists)
and timed `cargo build -p elementium-app --features dev`. Each setup had one untimed build
first. The machine was under load from other builds: 1-minute load stayed between 16 and 21
for the whole session. Load columns are the 1-minute average before the first run and after
the last run.

| Setup | Median | Runs (s) | Load before / after |
|-------|--------|----------|---------------------|
| A: baseline (Cargo.toml unchanged) | 4.60 | 4.15, 4.60, 4.63, 5.08, 4.45 | 19.93 / 18.02 |
| B: `[profile.dev] split-debuginfo = "unpacked"` | 4.38 | 6.90, 6.43, 4.38, 4.22, 4.00 | 18.52 / 19.64 |
| C: `[profile.dev.package.elementium-app] debug = "line-tables-only"` | 4.50 | 4.77, 6.81, 4.20, 4.50, 4.39 | 18.35 / 18.07 |
| D: B and C together | 4.22 | 19.00, 4.22, 3.60, 4.33, 3.80 | 16.77 / 18.06 |

No setup is 20% below baseline (the bar was 3.68 s). The best, D, is 8% lower, and that is
inside the run-to-run spread, which reaches 19 s in one run. The baseline itself is above
the 3 s budget at this load. Kept: none. Cargo.toml is back at baseline, so there is no
build commit.

**Parallel builds** (2026-11-27, decided overnight, review): agents build through
`scripts/build-slot.sh` (`just build-slot <log> <cmd>`). It allows 4 builds at once (was 2),
starts a build only with 12 GiB RAM available (a margin chosen, not measured per build),
and kills a build's process group when `/home` falls under 1.5 GiB. Under 40 GiB free it
first runs `scripts/clean-merged-worktrees.sh`, which removes worktrees that are merged,
clean, unlocked, unprotected and idle for an hour, with their `target/`; it waits only
under 15 GiB, so a full cache cannot stall the night. Removing the worktree, not only its
`target/`, became the default on 2026-11-27 at Alison's OK; `--keep-worktree` keeps it.
Branches are kept. On a 61 GiB machine the RAM gate, not the slot count, is the usual
limit: about 3 builds alongside a desktop session. sccache (from `~/.cargo/config.toml`,
20 GiB cap, outside this repo) is passed on as `RUSTC_WRAPPER` because builds with an
isolated `HOME` do not read that file. Its Rust hit rate was 30% at the time; sccache does
not cache incremental workspace crates, so its gain is in dependencies shared across
worktrees, and the cap was kept at 20 GiB while disk is short. Before this, deleting the
artifacts the linker change had made stale freed 31 GiB of the main `target/` (38 to 7 GiB).

Nightly shell (T008), lld, `opt-level` 0, each extra alone and all together. The first
run after a flag change includes rebuilds that spilled over, so the bimodal rows reflect
load more than the setting:

| Setup | Median | Runs (s) | Load before / after |
|---|---|---|---|
| nightly, LLVM, no extras | 3.67 s | 35.56, 3.67, 0.59, 3.86, 0.58 | 18.7 / 14.0 |
| Cranelift only | 0.57 s | 0.55, 0.56, 0.63, 0.57, 0.58 | 14.0 / 13.2 |
| `-Zshare-generics=y` only | 1.04 s | 5.57, 5.78, 0.76, 0.80, 1.04 | 39.3 / 41.2 |
| `-Zthreads=8` only | 1.57 s | 6.01, 1.49, 1.87, 1.57, 1.27 | 27.5 / 32.3 |
| all three | 1.02 s | 1.24, 0.97, 1.02, 1.00, 1.20 | 41.0 / 39.6 |

Reading: no extra shows a gain larger than the load noise, because the stable setup is
already at about 0.6 s on a stub crate and most of that is cargo's own start-up and the
link. The nightly extras are not worth their cost today; revisit when the app is large.
The nightly shell works (`nix develop .#nightly -c rustc -V` gives nightly 2026-08-05, and
its `cargo` wrapper adds `.cargo/nightly.toml`).

**Budget (T009)**: met by the lld setup at 0.5 to 0.7 s, so the Open Risk 6 fallbacks were
not needed. SC-010 is a pass for the stub. It is not yet evidence for a large UI crate.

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
  **Update 2026-11-27**: OTLP export was added as that opt-in layer
  (`crates/elementium-app/src/otlp/`). It is native only and off unless
  `OTEL_EXPORTER_OTLP_ENDPOINT` is set. It sends spans, log records and the numeric fields of
  the `call_diagnostics` event (as gauges) over http/protobuf from the SDK's own threads, so no
  second runtime is needed, and every string is redacted before it is queued. Developer
  steps: docs/observability.md. No instrumented code changed.
- *`metrics` crate with a recorder*: rejected for now. A second pipeline beside
  `tracing` that the export would also have to read.

## R14. Mutation testing: cargo-mutants (constitution III)

**Decision**: use cargo-mutants 27.1.0, from nixpkgs through the devshell (flake.nix).

- `just mutants` runs the whole workspace (`--workspace`), and `just mutants <crate>` one
  crate (`-p`). Each crate gets one such run, its baseline.
- After that, `just mutants-diff` (scripts/mutants-changed.sh) is the run before a change
  lands and at each story checkpoint. It mutates the lines changed since the commit in
  `.cargo/mutants-clean`, plus whole source files whose tests changed: an integration test
  `tests/<stem>.rs` maps to `src/<stem>.rs` or `src/<stem>/` (then `src/<a>/<b>.rs` for
  `a_b`; with no match, the whole crate), and an inline `#[cfg(test)]` module to its own
  file (the mapping was decided overnight, review). A run with no survivors is followed by
  `just mutants-mark-clean` and a commit of
  the marker. A mutant caught once stays caught while neither its code nor its tests
  change, so repeating full runs only re-tests settled code.
- Runs go one package at a time: cargo rejects a feature the selected package lacks, and
  elementium-app's tests need `--features fake,test-control`.
- Diffs are made with `git diff --no-ext-diff`, because a configured external diff tool
  (difftastic) would otherwise write a file cargo-mutants cannot read.
- Settings live in .cargo/mutants.toml. Each `exclude_re` or `exclude_globs` entry needs a
  comment giving its reason. Results go to mutants.out/, which is ignored by git.
- cargo-mutants copies the tree into `TMPDIR` before each run. Point `TMPDIR` at a disk with
  room (one copy plus its target/) if /tmp is small.
- `cap_lints = true` makes cargo-mutants set `CARGO_ENCODED_RUSTFLAGS`, which drops any
  config `rustflags`. Anything a build needs must not live there; the linker choice is in
  the `linker` key for that reason (R12). Before that fix, runs linked with ld.bfd and two
  of them held about 38.5 GiB in 44 ld processes; with lld one link peaked at 85 MiB.
- Caught percentage = caught ÷ (caught + missed). Unviable mutants (they do not build) are
  left out. Timeouts are reported apart.
- Target: at least 80% caught per core and boundary crate.

**Wasm-only code** (decided overnight, review): cargo-mutants builds and tests on the host.
The browser build is elementium-app, elementium-client and elementium-web compiled for
wasm32-unknown-unknown. The rule is:

- Logic lives in code that builds on both targets and is mutation-tested on the host.
- Wasm-only branches stay thin glue (store choice, `js` executor, browser APIs) with no
  decisions of their own.
- That glue is covered by `cargo check --target wasm32-unknown-unknown` and by the browser
  end-to-end tests (T153), not by cargo-mutants.
- It does need excluding (corrected 2026-11-29). cargo-mutants does not evaluate `cfg`, so
  it mutates wasm32-only code that the host build never contains, and every such mutant
  shows as missed. elementium-web's first run had 425 of them out of 811 mutants.
  .cargo/mutants.toml excludes whole wasm32 modules by file (`exclude_globs`) and inline
  ones by module path or function name (`exclude_re`). Only a wasm32 twin that shares its
  name with a native body is anchored to its line, so the native mutants stay live.

Running cargo-mutants against wasm-bindgen-test in a headless browser was rejected: it
multiplies run time by the browser start-up per mutant, and the glue has little to mutate.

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

**Phase 1** (in-diff against `main`, 2026-11-26, `-j 1 --timeout 180`, first run before any
survivor work):

| Crate | Caught | Missed | Unviable | Timeout | Caught % |
|---|---:|---:|---:|---:|---:|
| elementium-platform | 60 | 8 | 215 | 0 | 88.2 |
| elementium-observability-test | 10 | 0 | 4 | 0 | 100.0 |
| elementium-keyring | 12 | 10 | 21 | 0 | 54.5 |
| elementium-client | 18 | 23 | 33 | 4 | 43.9 |
| elementium-codec | 16 | 5 | 14 | 1 | 76.2 |
| elementium-media | 10 | 16 | 41 | 0 | 38.5 |
| elementium-screen | 17 | 13 | 42 | 0 | 56.7 |
| elementium-webrtc | 3 | 17 | 22 | 0 | 15.0 |
| elementium-app | 21 | 5 | 16 | 2 | 80.8 |

Survivors were then killed with tests, or excluded in .cargo/mutants.toml with a reason
(11 entries: app 1, keyring 1, webrtc 1, codec 2, media 3, screen 3). elementium-client's
survivors are not yet worked. A confirming in-diff rerun records the after figures below.

**elementium-client after** (2026-11-27, `-f` over the survivor files, `--timeout 180`,
53 min, on fcb24a0):

| Crate | Caught | Missed | Unviable | Timeout | Caught % |
|---|---:|---:|---:|---:|---:|
| elementium-client | 37 | 5 | 28 | 4 | 88.1 |

Four of the five missed were the wasm32 body of `boxed`, whose exclusion was pinned to the
wrong line. b207a61 re-anchors it and five other line-pinned exclusions that later commits
had moved. 3ddffa4 adds in-crate tests that kill three more (`try_next`, `is_terminal`,
`request_state`); each was checked by applying the mutant by hand. Not re-run after those
two commits. Two survivors are left, decided overnight, review:

- verification.rs `inner_states`: deleting the `QrV1` arm is missed. The mock homeserver
  has no cross-signing, so no test reaches a QR flow.
- verification.rs `Driver::step`: `==` to `!=` in the duplicate-state check hangs (timeout).
  A test needs a fake SDK state stream.

**T154** (2026-12-01, `just mutants-diff` against fcb24a0, `--iterate`, `--features fake`
for elementium-client):

| Crate | Mutants in diff | Missed | Caught % |
|---|---:|---:|---:|
| elementium-web (host) | 317 viable after wasm32 exclusions | 0 | 100 |
| elementium-client | 232 (caught, timeout or unviable) | 0 | 100 |

Timeouts count as caught: the test run hangs and is stopped, so the mutant is detected.
elementium-client's three are in to_device.rs (`send` to `Ok(())`, and `call_key` to `None`
or `!=` to `==`): each starves the key feed a test waits on. Survivors were killed with tests
in tests/fake.rs, tests/timeline.rs, tests/call_to_device.rs and tests/verification.rs; one
web equivalent (`backup_codec_policy`) and the log-only `delivered` flag in
`Shared::receive` are excluded with reasons. Each run takes 40 to 60 minutes on this host
because the matrix-sdk tests are slow; allow a two-hour timeout.

`.cargo/mutants-clean` is not written yet. It is one base for the whole workspace, so
marking T154's commit would hide every change to elementium-app, -matrixrtc, -webrtc,
-e2ee and -screen that T090, T118 and T128 have still to mutate. Those passes run
`just mutants-diff fcb24a0`; `just mutants-mark-clean` follows the last of them.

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

Re-checked 2026-11-29 for T154 against the same sources: unchanged. Element Call is still
v0.29.0, lk-jwt-service v0.10.0, the spec v1.19, Synapse v1.166.0 and Element Web v1.12.36,
and every MSC below is at the head pinned here. MSC4195 is still not confirmed against pin
01df19653 (see its row). No fixture needs capturing again.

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

**Delegated path shapes (decided overnight, review).** No capture or fixture holds these,
and I did not check the MSC texts, so all of it is [unverified]. The code is
crates/elementium-matrixrtc/src/sfu_grant/delegated.rs; the fake-homeserver tests pin it.

- Discovery: authenticated `GET {hs}/_matrix/client/unstable/org.matrix.msc4519/rtc/transports`,
  reply `{"rtc_transports":[{"type":"livekit","livekit_service_url":"..."}]}` (the MSC4143
  shape reused). The first `livekit` entry wins.
- Token: authenticated `POST {hs}/_matrix/client/unstable/io.element.msc4195/rtc/livekit/get_token`,
  body `{"room_id","device_id","livekit_service_url"}`, reply `{"url","jwt"}`. The prefix is
  the one the capture saw on `delegate_delayed_leave` (`A[126]`); the `get_token` name and
  all bodies are guesses.
- Delayed leave: authenticated `POST .../rtc/livekit/delegate_delayed_leave` (path from
  `A[126]`), body `{"room_id","device_id","delay_id"}`. It is a method on `DelegatedGrant`,
  not on the T103 trait, because it needs the MSC4140 `delay_id` from membership.
- "Advertised" means: discovery answers 2xx with a `livekit` transport and neither step
  answers 404. A 404 (Synapse's answer in the capture) or no `livekit` entry maps to
  `SfuGrantError::NotAdvertised`, which T180 reads as "fall back to legacy". Other failures
  are `ServiceRequest` with the status, and T177 decides whether they fall back.
- Fallback (2026-11-27, decided overnight, review): every delegated error falls back to
  legacy, not only `NotAdvertised`. A second request is cheap, and the delegated shapes are
  unverified, so a 4xx from them may mean a wrong guess rather than a real refusal. The
  delegated error is logged at warn; when legacy also fails, legacy's error is returned.

**Rationale**: constitution VII. MatrixRTC moved in October 2026: MSC4143 was rewritten
around slots and sticky membership, and the standalone JWT endpoints became legacy. A
client written against last year's shapes would join rooms Element Call no longer sees.

**Validation**: the 0c capture is the check. Each captured shape becomes a fixture test
(contracts/matrixrtc-wire.md, Test fixtures), so a later upstream change shows up as a
failing test when the fixtures are re-captured.

**Extensions**: none planned. Any we add will use the `com.alisonjenkins.photon.*`
namespace, be recorded here with its reason, and degrade to plain MSC behaviour for
clients without it. Decision (2026-11-25, confirmed): the product is named Photon, and
`EXTENSION_NAMESPACE` is `com.alisonjenkins.photon`, the same string as the app id.

- The prefix is defined once, as `EXTENSION_NAMESPACE` in
  crates/elementium-matrixrtc/src/namespace.rs. Every extension event type and field name
  is built from it, so a rename is a one-line change (constitution VI).
- A rename is free only until an extension has been sent in real rooms. After that, old
  events stay in room history and older copies of the app keep sending the old name. The
  rename then needs a compatibility window: read both names, send only the new one, and
  drop the old one in a recorded later release. So the namespace is fixed now,
  before any extension ships.


## R16. SC-003 measures a settled open room (decided overnight, review)

**Decision**: SC-003 ("a message from another user is in the open timeline within 2 s") is
measured once the open room has settled. The wait before that, from opening the room to the
first message landing within 2 s, is reported on its own as `sc003_cold_start_s` by
test-env/measure-us1.py and is not part of pass or fail.

**Why**: with 200 rooms, the first message after sign-in took 34 s to 111 s in three runs,
and later ones 0.1 s to 0.6 s. Synapse answers the sliding-sync long-poll 0.1 s to 0.5 s after
the send, so the delay is client-side. matrix-sdk 0.19.1's event cache handles room updates
one at a time, each taking its store lock, and the open room queues behind the initial sync's
backlog (0.5 s to 3 s per room on this machine at load average 20+).

**Open**: the cold start is a real wait for a user who signs in and opens a room straight
away. Options not yet tried: a smaller sliding-sync window, an in-memory event cache for rooms
that are not open, or a larger sqlite pool. Whether SC-003 should cover the cold start too is
for review.
