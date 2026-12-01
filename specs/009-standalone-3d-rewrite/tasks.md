---
description: "Task list for spec 009, standalone 3D Elementium"
---

# Tasks: Standalone 3D Elementium

**Input**: Design documents from `/specs/009-standalone-3d-rewrite/`

**Prerequisites**: [plan.md](./plan.md), [spec.md](./spec.md), [research.md](./research.md),
[data-model.md](./data-model.md), [contracts/](./contracts/), [quickstart.md](./quickstart.md)

**Tests**: included. Constitution III requires every test to be shown failing before the
code that makes it pass. So each story's tests come first, and each must be run red once.
Each phase also ends with a `just mutants-diff` run over the code and tests changed since the
last mutation-clean commit (a crate's first run is a full `just mutants`): a surviving mutant
is killed by a test or justified in .cargo/mutants.toml, then `just mutants-mark-clean`
moves the clean commit forward (constitution III, research R14).

**Organization**: phases follow the plan's phases (0a–7), not the template's numbering.
Phases 0a, 0b and 0c run in parallel. Retirement (plan phase 5) comes after US3 and before
US4.

## Format: `[ID] [P?] [Story] Description`

- **[P]**: can run in parallel: different files, and no dependency on an unfinished task.
- **[Story]**: the user story the task belongs to (US1–US5). Phases 0a–1, retirement and
  polish carry no story label.
- Paths are relative to the repository root.

## Path conventions

- One Cargo workspace. New crates go in `crates/` (plan, Project Structure).
- The far-end harness stays in `frontend/tests/matrixrtc/` and `test-env/` (research R9).
- Every new crate uses `edition.workspace = true` and the workspace lint set.

---

## Phase 0a: Fast compiles, then the rendering spike (~5 days)

**Purpose**: set up the fast edit-run loop first (R12, SC-010), then settle whether Bevy
meets the six exit criteria (R1).

**⚠️ Gate**: if any spike criterion fails, return to research R1 before any US1 task.

### Fast compiles (first commit of the spike)

- [x] T001 Re-check Bevy 0.20's setup page against the guidance in R12, which came from the 0.19 page, and record what changed in specs/009-standalone-3d-rewrite/research.md (R12, "Source version")
- [x] T002 Create crates/elementium-app/Cargo.toml with `bevy = "0.20"` and `[features] dev = ["bevy/dynamic_linking"]`, plus crates/elementium-app/src/main.rs and crates/elementium-app/src/ui/mod.rs, and add the crate to `members` in Cargo.toml
- [x] T003 [P] Add the `app-dev` recipe (`cargo run -p elementium-app --features dev`) to justfile, leaving the Tauri `dev` recipe untouched
- [x] T004 [P] Export the toolchain `target-libdir` on `LD_LIBRARY_PATH` in the default devshell's `shellHook` in flake.nix, so a dynamically linked binary started outside `cargo run` finds the Bevy dylib
- [x] T005 [P] Add scripts/check-release-static.sh, which builds `elementium-app` in release and fails if `ldd` shows `libbevy_dylib`, and a `check-release-static` recipe in justfile that `just check` runs
- [x] T006 Measure the quickstart §2 rebuild on ali-desktop with mold, then with lld (`-fuse-ld=lld` in .cargo/config.toml), each at `[profile.dev] opt-level` 0 and 1 in Cargo.toml; keep the fastest combination and record all four times in specs/009-standalone-3d-rewrite/research.md (R12)
- [x] T007 Add `devShells.nightly` to flake.nix using the nightly toolchain from the `rust-overlay` input with `rustc-codegen-cranelift-preview`, and .cargo/nightly.toml with Cranelift for workspace crates, `-Zshare-generics=y` and `-Zthreads`, selected only by that shell
- [x] T008 Measure the quickstart §2 rebuild in the nightly shell with each extra on its own and all together, and record the times in specs/009-standalone-3d-rewrite/research.md (R12)
- [x] T009 If no setup reaches 3.0 s, apply the fallbacks in plan Open Risk 6, in order, re-measuring after each; record the outcome and, if the budget still fails, raise it with Alison in specs/009-standalone-3d-rewrite/research.md (R12)

**Checkpoint**: rebuild time recorded (SC-010). `just check-release-static` passes.

### Rendering spike (R1 exit criteria 1–6)

- [x] T010 [P] Criterion 1: write crates/elementium-app/examples/spike_timeline.rs, a 3D scene with a scrolling list of 500 world-space text items and an on-screen fps counter; measure fps and legibility at reading distance
- [x] T011 [P] Criterion 2: write crates/elementium-app/examples/spike_text_input.rs, a text field with IME input, cut and paste, and selection; check each one by hand under Wayland
- [x] T012 [P] Criterion 6: write crates/elementium-app/examples/spike_video_texture.rs, which uploads decoded I420 frames from `elementium-codec` to a texture at 30 fps off the render thread
- [x] T013 Criterion 3: build `spike_timeline` for `wasm32-unknown-unknown`, pick the web build tool, render through WebGPU in Chromium with no WebGL2 fallback, and record the tool and binary size in specs/009-standalone-3d-rewrite/research.md (R1)
- [x] T014 Criterion 4: write crates/elementium-app/examples/spike_xr.rs on an OpenXR plugin compatible with the chosen Bevy release, and render it on Monado (`QWERTY_ENABLE=1 XRT_DEBUG_GUI=1`); if no plugin supports 0.20, record which Bevy release to pin
- [x] T015 Criterion 5: run `cargo clippy -p elementium-app --all-targets` under the workspace deny set, and list every `#[allow]` Bevy forces, with a reason, in specs/009-standalone-3d-rewrite/plan.md (Complexity Tracking)
- [x] T016 Record go or no-go per criterion in specs/009-standalone-3d-rewrite/research.md (R1), and pin the Bevy and OpenXR plugin versions in crates/elementium-app/Cargo.toml

**Checkpoint**: R1 go/no-go recorded. Versions pinned.

---

## Phase 0b: M2 keyframe diagnosis (current Tauri tree)

**Purpose**: diagnose the far-end keyframe-only video bug in the crates the rewrite keeps
(R5). Constitution V: diagnosis before fix.

- [x] T017 Reproduce M2 with `just test-app-call-video` against Element Call, and record the far end's keyframe request rate and decoded-frame count as the baseline in specs/009-standalone-3d-rewrite/research.md (R5)
- [x] T018 [P] Add the outbound video counters from contracts/call-diagnostics.md (frames captured, encoded and dropped by the pacer, keyframes, keyframe requests received and answered, bitrate target and actual, write failures) to crates/elementium-webrtc/src/video_pipeline.rs (frames captured, pacer drops and bitrate target have setters but no caller: the capture thread is in src-tauri, which the rewrite drops; see R5)
- [x] T019 [P] Add `keyframes_encoded` and `encoder_kind` reporting to crates/elementium-codec/src/video.rs
- [x] T020 [P] Add the inbound counters (received, decrypted, decoded; decrypt failures split by no key and bad key; keyframe requests sent) to crates/elementium-webrtc/src/e2ee_io.rs and crates/elementium-webrtc/src/peer_connection.rs
- [x] T021 Emit one throttled structured `call-diagnostics` line every 10 s and one at call end from crates/elementium-webrtc/src/engine.rs, carrying no keys, tokens or SDP
- [x] T022 Write frontend/tests/matrixrtc/keyframe-rate.spec.ts, which fails when the far end requests a keyframe more than once per 30 s after the first 10 s, or its decoded-frame count stalls (SC-005), and run it red against the current tree
- [x] T023 Choose the cause from the counters, and write it up with the evidence in specs/009-standalone-3d-rewrite/research.md (R5)
- [ ] T024 (Superseded 2026-11-25: M2 not reproduced, see R5; the fix for the stalled-source hypothesis is T173) Fix the cause in the carried-over crate that T023 names, then run frontend/tests/matrixrtc/keyframe-rate.spec.ts green and mark M2 resolved in specs/BACKLOG-2026-08-09-media.md
- [x] T173 (Done 2026-11-28 for the rewrite's send path, crates/elementium-app/src/call/media_pipeline.rs, unit test red then green; the browser-spec half moved to T185, see R5) Stalled source: a frozen viewer must recover. In R5's 600 s run on a feed that stalled (ffmpeg at 0.2x), Elementium answered 14 of 116 keyframe requests, so viewers stayed frozen. Tests first: a unit test in the crate that owns the video send path, where a source that stops delivering frames still answers each keyframe request (by re-encoding the last frame as a keyframe, or whatever R5 settles), and an extension of frontend/tests/matrixrtc/keyframe-rate.spec.ts with a source that stalls and resumes, which fails while the far end's decoded-frame count stays stalled after the source resumes; run both red on the current tree before any fix (constitution III, V). Then fix, run both green, and record in R5 whether this explains M2 (a hypothesis until a stalled OBSBOT feed is shown)
- [ ] T185 Stalled source, end to end: frontend/tests/matrixrtc/keyframe-rate.spec.ts launches the carried-over Tauri app (`just app-join`), not the rewrite, so it cannot measure T173's fix. Give the spec a way to launch elementium-app, add a source that stalls and resumes, and run it red on a tree without T173's fix and green with it. The Tauri send path (src-tauri/src/commands/media_devices.rs `maybe_request_keyframe`) still has the stall, and also drops an ask that lands inside MIN_KEYFRAME_GAP; fix it there only if that app is still shipped
- [ ] T174 Uplink loss: rerun frontend/tests/matrixrtc/keyframe-rate.spec.ts (3 receivers, 600 s) with 3% loss and 20 ms +/- 10 ms delay on traffic into the SFU, by redirecting the SFU container's ingress through an ifb device from test-env/netem.sh's sidecar (never the host's interfaces), capture `tc -s` drop counts on both directions, and record the result in R5
- [ ] T175 Real camera: rerun frontend/tests/matrixrtc/keyframe-rate.spec.ts with the real camera that showed M2 instead of the fake camera, and record in R5 whether M2 reproduces and whether the feed stalls (T173's hypothesis). Runs only with Alison's OK to open the camera

**Checkpoint**: M2 cause written up. The fix is in the kept crates, so the rewrite inherits it.

---

## Phase 0c: MatrixRTC wire capture and SDK wasm check

**Purpose**: fix the native call protocol to what Element Call v0.29.0 actually sends (R3),
and prove matrix-sdk builds for the browser (R2).

- [x] T025 Add a redacting wire logger to frontend/tests/matrixrtc/wire-capture.ts that records membership state events, to-device event types and contents, and the `/sfu/get` request and response, with every token, key and JWT replaced by a placeholder
- [x] T026 Create crates/elementium-matrixrtc/Cargo.toml and crates/elementium-matrixrtc/src/lib.rs (empty public API), and add the crate to `members` in Cargo.toml
- [x] T027 Run `just test-browser` with the wire logger on, and check the redacted output into crates/elementium-matrixrtc/tests/fixtures/ (membership, encryption keys, SFU grant, leave), after confirming by search that no secret survives
- [x] T028 Resolve every **[capture]** in specs/009-standalone-3d-rewrite/contracts/matrixrtc-wire.md from the fixtures, citing the fixture file for each
- [x] T029 Update the protocol-versions table in research R15 from the capture: settle each **[unverified]** row, and re-check each MSC revision and the Element Call and lk-jwt-service releases against upstream on the day (constitution VII)
- [x] T030 [P] Create crates/elementium-client/Cargo.toml and crates/elementium-client/src/lib.rs with matrix-sdk 0.19.1 (`sqlite` native; `indexeddb` and `js` on wasm32), build it for `wasm32-unknown-unknown`, and record the result in specs/009-standalone-3d-rewrite/research.md (R2). Done only when the crate is in `members` and builds for native and wasm32 in the same workspace, which needs T172
- [x] T172 Upgrade str0m from 0.16 to 0.26 in crates/elementium-webrtc (and any other crate that uses it), so that matrix-sdk 0.19.1 resolves in the same workspace: vodozemac 0.11 needs `base64ct` ^1.8.3 and str0m-proto 0.1.2 (str0m 0.16) needs <1.8 (R2). Tests first; the existing elementium-webrtc tests and call specs must pass on 0.26. Afterwards, re-run the M2 counters from T018–T022 on the upgraded tree and record in R5 whether M2 is unchanged, changed or gone

**Checkpoint**: no **[capture]** left in the wire contract. The SDK's wasm build is known to
work, or the blocker is recorded.

---

## Phase 1: Foundations (blocking prerequisites)

**Purpose**: the platform traits, their Linux implementations over the kept crates, the
client crate, and the app skeleton.

**⚠️ CRITICAL**: no user-story work starts until this phase is complete, and phase 0a has
passed its gate.

### Platform traits (contracts/platform-traits.md)

- [x] T031 Set up mutation testing for the new crates: run `just mutants-diff` on a branch that touches crates/elementium-platform, set timeouts and any per-crate test options in .cargo/mutants.toml, and decide how wasm-only code in crates/elementium-web is mutation-tested (cargo-mutants runs host tests); record the decision in research R14
- [x] T032 Create crates/elementium-platform/Cargo.toml and crates/elementium-platform/src/lib.rs with the `MaybeSend` alias in crates/elementium-platform/src/maybe_send.rs (`Send` on native, not on wasm), and add the crate to `members` in Cargo.toml
- [x] T033 [P] Define the product name once in crates/elementium-types/src/product.rs: display name (`Photon`), reverse-DNS app id (`com.alisonjenkins.photon`), data-directory name and keyring service name (both the app id), each a `const`. Window titles, the OpenXR application name, the desktop file, the user agent and storage paths read these; nothing else spells the name (constitution VI, plan risk 8). Crate names stay as they are
- [x] T034 [P] Define `ScreenCaptureBackend`, `ScreenCaptureCaps` and its error enum (with `Cancelled` and `PermissionDenied`) in crates/elementium-platform/src/screen.rs
- [x] T035 [P] Define `ShareAudioBackend`, its caps and error enum in crates/elementium-platform/src/share_audio.rs
- [x] T036 [P] Define `AudioDevices` and `CameraBackend` with their caps and error enums in crates/elementium-platform/src/devices.rs
- [x] T037 [P] Define `VideoEncoderFactory` and `VideoDecoderFactory` with caps (hardware or software, codecs) and error enums in crates/elementium-platform/src/codec.rs
- [x] T038 [P] Define `CallMediaBackend`, `MediaSession`, `SfuGrant`, `TransportStats` and `ConnectError` in crates/elementium-platform/src/call_media.rs, with `TransportStats` matching contracts/call-diagnostics.md field for field
- [x] T039 [P] Define `SecretStore`, `SecretStoreKind` and its error enum in crates/elementium-platform/src/secret.rs
- [x] T040 [P] Define `XrRuntime` with session lifecycle and tracking-lost and restored events in crates/elementium-platform/src/xr.rs
- [x] T041 Write tests in crates/elementium-platform/tests/fakes.rs that a fake told to refuse returns the refusal variant, never an empty `Ok`; run them red, then add the fakes behind a `fake` feature in crates/elementium-platform/src/fake/mod.rs

### Linux implementations over the kept crates

- [x] T042 [P] Write tests for the screen backends' caps and error mapping (portal cancel becomes `Cancelled`, portal denial becomes `PermissionDenied`) in crates/elementium-screen/tests/backend.rs, and run them red
- [x] T043 [P] Write tests for device enumeration and camera errors in crates/elementium-media/tests/backend.rs, and run them red
- [x] T044 [P] Write tests that the codec factories report hardware or software in caps and fall back to software when VAAPI is absent, in crates/elementium-codec/tests/factory.rs, and run them red
- [x] T045 [P] Write tests that the keyring `SecretStore` falls back to the 0600 file, reports which store it used, and refuses to follow an existing path, in crates/elementium-keyring/tests/secret_store.rs, and run them red
- [x] T046 [P] Write tests that `CallMediaBackend::connect` maps each signalling and transport failure to its own `ConnectError` variant, in crates/elementium-webrtc/tests/call_media.rs, and run them red
- [x] T047 Migrate `ScreenCapturer` from `ElementiumError` to the `ScreenCaptureBackend` error enum, and implement the trait for the Wayland and X11 capturers in crates/elementium-screen/src/traits.rs, crates/elementium-screen/src/wayland.rs and crates/elementium-screen/src/x11.rs
- [x] T048 [P] Implement `ShareAudioBackend` over the spec 008 per-application capture in crates/elementium-screen/src/share.rs
- [x] T049 [P] Implement `AudioDevices` and `CameraBackend` in crates/elementium-media/src/device_enumeration.rs and crates/elementium-media/src/camera.rs
- [x] T050 [P] Implement `VideoEncoderFactory` and `VideoDecoderFactory` (VAAPI first, then software) in crates/elementium-codec/src/hardware.rs
- [x] T051 [P] Implement `SecretStore` (Secret Service, then the encrypted 0600 file) in crates/elementium-keyring/src/lib.rs
- [x] T052 Implement `CallMediaBackend` over str0m and LiveKit signalling, with `set_frame_key` passing keys to `elementium-e2ee`, in crates/elementium-webrtc/src/engine.rs

### Client crate and app skeleton

- [x] T053 Write crates/elementium-platform/tests/traced.rs, which wraps each fake backend and asserts every trait call opens a span named for the operation, with the caller's correlation id, and records failures by variant; run it red, then add the `Traced<B>` wrapper in crates/elementium-platform/src/traced.rs (constitution II, VI)
- [x] T054 Add a per-surface error enum in crates/elementium-client/src/error.rs, and a session type that stores its credentials through `SecretStore` in crates/elementium-client/src/session.rs
- [x] T055 Add the `PlatformBackends` builder in crates/elementium-app/src/platform.rs, which wraps every backend in `Traced` and is the only place a platform `cfg` may appear, and scripts/check-no-platform-cfg.sh, which fails on `cfg(target_os` or `cfg(target_arch` anywhere else under crates/elementium-app/src/, run from `just check`; and scripts/check-crate-boundaries.sh, which fails if any crate other than `elementium-app` depends on `bevy`, or if `elementium-app` depends on `matrix-sdk` directly (constitution VI), also run from `just check`
- [x] T056 Add the app skeleton: plugin modules crates/elementium-app/src/call/mod.rs, crates/elementium-app/src/share/mod.rs and crates/elementium-app/src/xr/mod.rs, and the async bridge between the tokio runtime and Bevy in crates/elementium-app/src/runtime.rs
- [x] T057 Write crates/elementium-app/tests/log_redaction.rs, which feeds an access token, a JWT, a call key and an SDP blob through the app's logging and fails if any appears in the output; run it red, then add the redacting tracing layer in crates/elementium-app/src/logging.rs (constitution IV)
- [x] T058 Write crates/elementium-observability-test/tests/spans.rs, which needs span capture (name, fields, parent); run it red, then add span capture to crates/elementium-observability-test/src/lib.rs alongside the existing event capture
- [x] T059 Write crates/elementium-app/tests/diagnostics_buffer.rs, which checks the buffer keeps the last N redacted lines and drops the oldest; run it red, then add the ring-buffer layer in crates/elementium-app/src/diagnostics_buffer.rs (FR-026)
- [x] T060 Write crates/elementium-app/tests/tracing_setup.rs, which checks the layer order (redaction before file and buffer), the 0600 log file, and an app-instance span with a `CorrelationId` at startup; run it red, then assemble the subscriber in crates/elementium-app/src/tracing_setup.rs (research R13)
- [ ] T061 Confirm `cargo build -p elementium-app` passes and that `just check` runs the release-static and platform-cfg checks (re-checked 2026-12-01T08:30Z: Phase 5 retired the Tauri `just build`, but `just check` now fails at check-no-platform-cfg, with about 70 `target_os`/`target_arch` cfgs in elementium-app outside platform.rs (call/, client_port/real.rs, obs/, ui/, main.rs and others). This stays open until those move behind `PlatformBackends` or the rule is narrowed. Review.)
- [ ] T062 Run `just mutants` on elementium-platform, elementium-observability-test and each kept crate phase 1 changed; kill every surviving mutant with a test or justify it in .cargo/mutants.toml; record each crate's caught percentage in research R14, then `just mutants-mark-clean` (constitution III)

**Checkpoint**: the workspace builds both apps. Every trait has a fake. User stories can
start.

---

## Phase 2: User Story 1, chat on the desktop in 3D (Priority: P1) 🎯 MVP

**Goal**: sign in, sync, encrypted chat with verification and backup, in the 3D interface,
on Linux, with no Element artefact in the build.

**Independent Test**: quickstart §6 US1. Sign in as `tester1`, open a room, send and
receive, verify against a second session, restore from the recovery key.

### Tests for User Story 1 (write first, run red)

- [x] T063 [P] [US1] Test that a session saved through the fake `SecretStore` restores on relaunch without a password, and that a refused store read is reported as such, in crates/elementium-client/tests/session_restore.rs
- [x] T064 [P] [US1] Test that an undecryptable event is marked per message and updates when its key arrives, in crates/elementium-client/tests/undecryptable.rs
- [x] T065 [P] [US1] Test that the password and SSO sign-in paths log no password, token or recovery key, in crates/elementium-client/tests/no_secrets_logged.rs
- [x] T066 [P] [US1] Add a fake of `elementium-client`'s public API behind a `fake` feature in crates/elementium-client/src/fake.rs, so UI tests run without a homeserver and can be told to fail
- [x] T067 [P] [US1] Test that sign-in, sync and send each open a span with the session's correlation id, and that no event carries message content, in crates/elementium-client/tests/spans.rs
- [x] T068 [US1] Write headless Bevy tests for sign-in, opening a room, sending a message and keyboard focus against the client fake, in crates/elementium-app/tests/ui_chat.rs
- [x] T069 [P] [US1] Test that "Save diagnostics" writes one 0600 file with the buffered log lines and no token, key or message content, in crates/elementium-app/tests/diagnostics_export.rs

### Implementation for User Story 1 — client

- [x] T070 [US1] Implement password sign-in in crates/elementium-client/src/auth/password.rs
- [x] T071 [US1] Implement SSO and OIDC sign-in through matrix-sdk's `oauth` module with a loopback redirect in crates/elementium-client/src/auth/oauth.rs
- [x] T072 [US1] Implement sign-out, which clears the session from `SecretStore`, in crates/elementium-client/src/auth/mod.rs
- [x] T073 [US1] Implement the sync service and live room list in crates/elementium-client/src/rooms.rs
- [x] T074 [US1] Implement the live timeline with back-pagination and send, including local echo and sent state, in crates/elementium-client/src/timeline.rs
- [x] T075 [P] [US1] Implement self and user verification (emoji and QR) in crates/elementium-client/src/verification.rs
- [x] T076 [P] [US1] Implement key backup setup and restore from recovery key or passphrase, including the "older history unavailable" state when the key is lost, in crates/elementium-client/src/recovery.rs
- [x] T077 [US1] Instrument auth, sync, timeline, verification and recovery with spans carrying the session's correlation id (constitution II) in crates/elementium-client/src/session.rs

### Implementation for User Story 1 — 3D interface

- [x] T078 [US1] Build the sign-in screen (homeserver, password, SSO) in crates/elementium-app/src/ui/sign_in.rs
- [x] T079 [US1] Build the 3D room list in crates/elementium-app/src/ui/room_list.rs
- [x] T080 [US1] Build the 3D timeline with the text approach chosen in T010, including per-message decryption state, in crates/elementium-app/src/ui/timeline.rs
- [x] T081 [US1] Build the composer on the text input from T011 in crates/elementium-app/src/ui/composer.rs
- [x] T082 [P] [US1] Build the verification flow UI in crates/elementium-app/src/ui/verification.rs
- [x] T083 [P] [US1] Build the recovery and backup UI in crates/elementium-app/src/ui/recovery.rs
- [x] T084 [US1] Add keyboard focus and navigation for every US1 action (FR-005) in crates/elementium-app/src/ui/focus.rs
- [x] T085 [P] [US1] Show a "no usable GPU" explanation instead of a blank window in crates/elementium-app/src/ui/startup_error.rs
- [x] T086 [US1] Add the "Save diagnostics" action (FR-026) in crates/elementium-app/src/ui/save_diagnostics.rs, writing through crates/elementium-app/src/diagnostics_export.rs
- [x] T087 [US1] Add a test control interface, behind a `test-control` feature, that lets the harness sign in, open a room and read state, in crates/elementium-app/src/test_control.rs

### Checks for User Story 1

- [x] T088 [US1] Extend test-env/provision.sh to create an account with 200 joined rooms, and measure SC-002 (room list within 5 s of launch) and SC-003 (message within 2 s)
- [x] T089 [US1] Measure SC-007 (60 fps while scrolling) and SC-004 (decryption after restore) and record both in specs/009-standalone-3d-rewrite/quickstart.md §6
- [ ] T090 [US1] Run `just mutants` on elementium-client and elementium-app; kill every surviving mutant with a test or justify it in .cargo/mutants.toml; record each crate's caught percentage in research R14, then `just mutants-mark-clean` (constitution III)

**Checkpoint**: US1 acceptance scenarios 1–6 pass on Linux. The new app replaces the
Element-based client for chat. The Tauri app still handles calls.

---

## Phase 3: User Story 2, group calls with video (Priority: P2)

**Goal**: start, join and hold an encrypted group call with Element Call participants,
with continuous far-end video.

**Independent Test**: quickstart §6 US2. `just call-peers`, join from the new app, run
10 minutes, and read far-end keyframe requests (SC-005).

### Tests for User Story 2 (write first against the 0c fixtures, run red)

- [x] T091 [P] [US2] Test transport discovery order (`rtc/transports`, then `.well-known`, then `NoneAdvertised`) and skipping non-LiveKit types in crates/elementium-matrixrtc/tests/transports.rs
- [x] T092 [P] [US2] Test the legacy SFU grant (OpenID `request_token`, then `/sfu/get`) against the 0c fixtures, field for field, and that neither token reaches the log, in crates/elementium-matrixrtc/tests/sfu_grant_legacy.rs (research R15, contracts/matrixrtc-wire.md §2)
- [x] T176 [P] [US2] Test the delegated SFU grant (MSC4533 token via the homeserver, MSC4515/MSC4519 discovery, MSC4195 delayed leave) against a fake homeserver in crates/elementium-matrixrtc/tests/sfu_grant_delegated.rs, and that no token reaches the log. Replace the fake's shapes with a capture once a released server implements the path (research R15)
- [x] T177 [P] [US2] Test grant path selection in crates/elementium-matrixrtc/tests/sfu_grant_select.rs: delegated when the homeserver advertises it; legacy when it does not, or when the delegated attempt fails in a way R15 names as fallback-worthy; and the log line names the path and the reason each time
- [x] T093 [P] [US2] Test membership parse for every read type, emit for the captured send types, expiry and leave, in crates/elementium-matrixrtc/tests/membership.rs
- [x] T094 [P] [US2] Test that every event type and field Elementium sends is defined by the spec version or MSC revision pinned in research R15, or uses a namespace recorded there as an extension, in crates/elementium-matrixrtc/tests/conformance.rs (FR-027)
- [x] T095 [P] [US2] Test that each legacy shape (MSC3401, `m.call.member`) is read, and is never sent unless research R15 names a current client that needs it, in crates/elementium-matrixrtc/tests/legacy.rs
- [x] T096 [P] [US2] Test key distribution: current key to a joiner only; new key to the rest after a leave, switched after the captured delay; in crates/elementium-matrixrtc/tests/keys.rs
- [x] T097 [P] [US2] Test the call state machine in data-model.md, with each `Joining` sub-step failing separately, in crates/elementium-app/tests/call_state.rs
- [x] T098 [P] [US2] Test that each media-health field in contracts/call-diagnostics.md (fps, PLI rate, jitter, loss, RTT, audio underruns and overruns) is emitted with the right value from a scripted stream, in crates/elementium-webrtc/tests/media_health.rs
- [x] T099 [P] [US2] Test that join, publish, subscribe and key exchange each open a span with the call's and track's correlation ids, in crates/elementium-app/tests/call_spans.rs
- [x] T100 [US2] Write headless Bevy tests for video tiles and call controls (mute, camera, device change, leave) against the fakes, in crates/elementium-app/tests/call_ui.rs
- [x] T181 [P] [US2] Test that audio capture overruns and playout underruns raised in elementium-media reach the `outbound_audio` and `inbound_audio` call-diagnostics fields, using the fake mic and a starved playout buffer, in crates/elementium-webrtc/tests/media_health.rs (added 2026-11-27, decided overnight, review)
- [x] T183 [P] [US2] Test that a failed membership removal or media release in `Leaving` raises a leave-failed event and the machine still reaches `Idle`, with the failure logged, in crates/elementium-app/tests/call_state.rs (added 2026-11-27, decided overnight, review)

### Implementation for User Story 2

- [x] T101 [US2] Define `EXTENSION_NAMESPACE` (`com.alisonjenkins.photon`, so extensions are `com.alisonjenkins.photon.*`) in crates/elementium-matrixrtc/src/namespace.rs, with a helper that builds extension event and field names from it, and a test that no other source file spells the namespace (research R15)
- [x] T102 [P] [US2] Implement transport discovery in crates/elementium-matrixrtc/src/transports.rs
- [x] T103 [US2] Define the SFU grant trait in crates/elementium-matrixrtc/src/sfu_grant.rs: it returns a LiveKit URL and JWT, and callers do not know which path ran (research R15)
- [x] T178 [P] [US2] Implement the legacy grant path (OpenID `request_token`, then `/sfu/get`) behind the T103 trait in crates/elementium-matrixrtc/src/sfu_grant/legacy.rs
- [x] T179 [P] [US2] Implement the delegated grant path (MSC4533 token via the homeserver, MSC4515/MSC4519 discovery, MSC4195 delayed leave) behind the T103 trait in crates/elementium-matrixrtc/src/sfu_grant/delegated.rs
- [x] T180 [US2] Implement path selection in crates/elementium-matrixrtc/src/sfu_grant/select.rs: prefer delegated when the homeserver advertises it, fall back to legacy otherwise, and log the path and the reason (constitution II)
- [x] T104 [US2] Implement membership read, send, leave and (where supported) delayed leave in crates/elementium-matrixrtc/src/membership.rs
- [x] T105 [US2] Implement `CallKeyRing` and encrypted to-device key send and receive in crates/elementium-matrixrtc/src/keys.rs
- [x] T106 [US2] Implement the call state machine, including reconnect, in crates/elementium-app/src/call/state.rs
- [x] T184 [US2] Add a leave-failed event to the call state machine in crates/elementium-app/src/call/state.rs, so `Leaving` cannot hang when removal or release fails; T107 raises it (depends on T106, T183)
- [x] T107 [US2] Wire join, publish, subscribe and leave through `CallMediaBackend` in crates/elementium-app/src/call/session.rs, releasing camera and microphone on leave
- [x] T108 [US2] Open spans with call and track correlation ids for each step of join, publish, subscribe and key exchange in crates/elementium-app/src/call/session.rs and crates/elementium-matrixrtc/src/membership.rs
- [x] T109 [US2] Build video tiles on the texture path from T012 in crates/elementium-app/src/call/tiles.rs
- [x] T110 [P] [US2] Add mute, camera on and off, and device change (FR-015) in crates/elementium-app/src/call/controls.rs
- [x] T111 [P] [US2] Emit the per-call diagnostics line from contracts/call-diagnostics.md in crates/elementium-app/src/call/diagnostics.rs
- [x] T112 [US2] Add the media-health fields from contracts/call-diagnostics.md in crates/elementium-webrtc/src/video_pipeline.rs, crates/elementium-webrtc/src/audio_pipeline.rs and crates/elementium-webrtc/src/peer_connection.rs (FR-025)
- [x] T182 [US2] Call `record_capture_overrun`, `record_playout_underrun` and the outbound audio frame counters from crates/elementium-media/src/audio_capture.rs and crates/elementium-media/src/audio_playback.rs, so real calls report them (depends on T112, T181)
- [x] T113 [US2] Include recent calls' diagnostics lines in the export in crates/elementium-app/src/diagnostics_export.rs
- [x] T114 [P] [US2] Tell the user whose media cannot be shown when a participant uses an unsupported codec or encryption setting, in crates/elementium-app/src/call/unsupported.rs
- [x] T115 [US2] Extend the test control interface with join, leave and media state in crates/elementium-app/src/test_control.rs, and drive it from frontend/tests/matrixrtc/elementium-app.ts
- [x] T116 [US2] Add frontend/tests/matrixrtc/native-app-call.spec.ts (both-way audio and video with Element Call, key rotation on join and leave) and a `test-native-call` recipe in justfile
- [x] T117 [US2] Run frontend/tests/matrixrtc/keyframe-rate.spec.ts against the new app for 10 minutes and record SC-005 in specs/009-standalone-3d-rewrite/quickstart.md §6
- [ ] T118 [US2] Run `just mutants-diff` over the changes to elementium-matrixrtc, elementium-webrtc, elementium-e2ee and elementium-app (a full `just mutants` for any never run before); kill every surviving mutant with a test or justify it in .cargo/mutants.toml; record each crate's caught percentage in research R14, then `just mutants-mark-clean` (constitution III). Then re-check research R15 against upstream; if a pinned revision or release moved, re-capture the fixtures and re-run the conformance tests (constitution VII)

**Checkpoint**: US2 acceptance scenarios 1–5 pass against Element Call. SC-005 holds.

---

## Phase 4: User Story 3, screen and application share with audio (Priority: P3)

**Goal**: share a monitor or one application, with only that application's audio, and
always show what is being shared.

**Independent Test**: quickstart §6 US3. Share one application with audio to an Element
Call peer while a second application plays; 10 minutes for SC-006.

### Tests for User Story 3 (write first, run red)

- [x] T119 [P] [US3] Test that a cancelled picker on the fake `ScreenCaptureBackend` starts no share and leaves the call unchanged, in crates/elementium-app/tests/share_cancel.rs
- [x] T120 [P] [US3] Test that the indicator states the audio scope (application, system or none) before any share audio is published, in crates/elementium-app/tests/share_indicator.rs
- [x] T121 [P] [US3] Test that starting and stopping a share opens and closes a span with its track's correlation id, and that the screen tracks report `audio_scope` and the media-health fields, in crates/elementium-app/tests/share_signals.rs

### Implementation for User Story 3

- [x] T122 [US3] Build the share picker over `ScreenCaptureBackend` (monitor or window, from its caps) in crates/elementium-app/src/share/picker.rs
- [x] T123 [US3] Publish and unpublish the screen video track, and end the share when the user stops it or the window closes, in crates/elementium-app/src/share/publish.rs
- [x] T124 [US3] Publish application audio through `ShareAudioBackend`, excluding the app's own call audio to avoid echo, in crates/elementium-app/src/share/audio.rs
- [x] T125 [US3] Build the what's-being-shared indicator from `ShareSource` and caps (FR-020) in crates/elementium-app/src/share/indicator.rs
- [x] T126 [US3] Emit the share span and screen-track fields in crates/elementium-app/src/share/publish.rs and crates/elementium-app/src/share/audio.rs
- [ ] T127 [US3] Add frontend/tests/matrixrtc/native-app-share.spec.ts, which checks the far end sees the window, hears the first application only, and stays within 150 ms A/V sync over 10 minutes (SC-006)
- [ ] T128 [US3] Run `just mutants-diff` over the changes to elementium-screen and elementium-app (a full `just mutants` for any never run before); kill every surviving mutant with a test or justify it in .cargo/mutants.toml; record each crate's caught percentage in research R14, then `just mutants-mark-clean` (constitution III)

**Checkpoint**: US3 acceptance scenarios 1–5 pass. The new app now does everything the
Tauri app does, so retirement can start.

---

## Phase 5: Retirement (one commit per task)

**Purpose**: remove Tauri, the shims and the Element Web pieces (FR-002, SC-001, R11). Each
task is one commit, and the workspace must build after each.

- [x] T129 Repoint the `dev` recipe at the new app, remove `app-dev`, and remove the Tauri-only recipes (`app-join`, `frontend-dev`, `frontend-build`, the Tauri `build` steps) in justfile
- [x] T130 Remove src-tauri/ and its entry in `members` in Cargo.toml
- [x] T131 Remove frontend/src/, frontend/dist/, frontend/dist-shims/, frontend/index.html and the vite configs, keeping frontend/tests/, frontend/package.json and frontend/playwright.config.ts for the harness
- [x] T132 Remove the Element-only harness files frontend/tests/matrixrtc/element-web.ts, frontend/tests/matrixrtc/element-web-session.spec.ts and frontend/tests/matrixrtc/shim-contract.spec.ts, and the old Tauri-driven app-call specs (kept `element-web.ts`: it now drives the plain Element Web far end)
- [x] T133 Remove element-web-config/, element-web-dist/, element-web-patches.md, scripts/*element-web*, and the `element-web-patches` and `element-web-patch-selftest` recipes in justfile
- [x] T134 Remove elementium.config.sh and its callers
- [x] T135 Remove the Tauri and Element Web packages and outputs from flake.nix
- [x] T136 Remove `ElementiumError` from crates/elementium-types/src/error.rs once nothing uses it
- [x] T137 Run the quickstart §7 check (SC-001) and update the README and docs/ to describe the standalone client

**Checkpoint**: SC-001 holds. One client, all Rust.

---

## Phase 6: User Story 4, the browser build (Priority: P4)

**Goal**: the same 3D client in a desktop browser: sign-in, encrypted chat, calls, and
share as far as the browser allows.

**Independent Test**: quickstart §6 US4. wasm build in Chromium and Firefox; the US1 and
US2 checks; share says "audio unavailable" where the browser supplies none.

### Tests for User Story 4 (write first, run red)

- [x] T138 [P] [US4] Add a `web-check` recipe in justfile that builds `elementium-app` for `wasm32-unknown-unknown` without the `dev` feature and fails on any warning, and run it red
- [x] T139 [P] [US4] Test that the web `SecretStore` refuses to unlock with a wrong passphrase and reports which failure occurred, in crates/elementium-web/tests/secret_store.rs (wasm-bindgen-test)
- [x] T140 [P] [US4] Test that a frame encrypted by the web E2EE path decrypts with `elementium-e2ee`, and the other way round, in crates/elementium-web/tests/e2ee_framing.rs (wasm-bindgen-test)
- [x] T141 [P] [US4] Test that the web tracing layer writes to the console and the diagnostics buffer after redaction, and that export produces a download, in crates/elementium-web/tests/tracing_web.rs
- [x] T142 [P] [US4] Test that `RTCPeerConnection.getStats()` reports map to the media-health fields, in crates/elementium-web/tests/media_health.rs

### Implementation for User Story 4

- [x] T143 [US4] Create crates/elementium-web/Cargo.toml and crates/elementium-web/src/lib.rs (web-sys, wasm-bindgen), and add the crate to `members` in Cargo.toml
- [x] T144 [P] [US4] Implement the IndexedDB `SecretStore`, wrapped with a passphrase-derived key, in crates/elementium-web/src/secret.rs
- [x] T145 [P] [US4] Implement `AudioDevices` and `CameraBackend` over `getUserMedia` in crates/elementium-web/src/devices.rs
- [x] T146 [P] [US4] Implement `ScreenCaptureBackend` and `ShareAudioBackend` over `getDisplayMedia`, reporting no audio in caps where the browser supplies none, in crates/elementium-web/src/screen.rs
- [x] T147 [US4] Implement `CallMediaBackend` over `RTCPeerConnection` with LiveKit signalling on a browser WebSocket, using the shared `livekit-protocol` types, in crates/elementium-web/src/call_media.rs
- [x] T148 [US4] Map `getStats()` to the media-health fields in crates/elementium-web/src/stats.rs
- [x] T149 [US4] Implement frame E2EE through `RTCRtpScriptTransform`, falling back to `createEncodedStreams`, with the `elementium-e2ee` framing, in crates/elementium-web/src/e2ee.rs and its worker crates/elementium-web/src/e2ee_worker.rs
- [X] T150 [US4] Add the wasm32 arm to `PlatformBackends` in crates/elementium-app/src/platform.rs
- [x] T151 [US4] Add the browser tracing layer (research R13 candidate, checked first) and the export-as-download in crates/elementium-web/src/tracing_layer.rs and crates/elementium-web/src/download.rs
- [x] T152 [US4] Add the host page web/index.html, which explains a missing capability (no WebGPU, no insertable streams) instead of showing a blank page, and a `web-build` recipe in justfile using the tool chosen in T013. The recipe needs `wasm-bindgen-cli` equal to the `wasm-bindgen` crate in Cargo.lock (0.2.130 at T013), which the locked nixpkgs lacks (it has 0.2.126): bump nixpkgs or build the CLI in flake.nix, never `cargo install` (R1 criterion 3). The page ships its own fonts covering Latin with diacritics and CJK, since the browser build has no system fonts and Bevy's default font draws them as boxes (R1 criterion 1)
- [ ] T153 [US4] Add frontend/tests/web/web-client.spec.ts, which runs the US1 and US2 checks against the web build in Chromium and Firefox with Element Call as the far end
  - Chromium: US1 and US2 pass (2026-11-29T05:00Z). The E2EE worker fix in `main` came out of it.
  - Firefox: waits. Headless Firefox on Linux reports "WebGPU is disabled by blocklist" even with `dom.webgpu.enabled` and `gfx.webgpu.ignore-blocklist`, and R1 decided no WebGL2 fallback. Re-try when Firefox ships WebGPU on Linux, or revisit R1.
- [X] T154 [US4] Run `just mutants-diff` over the changes to elementium-web (as R14 decided) and elementium-client (a full `just mutants` for any never run before); kill every surviving mutant with a test or justify it in .cargo/mutants.toml; record each crate's caught percentage in research R14, then `just mutants-mark-clean` (constitution III). Then re-check research R15 against upstream; if a pinned revision or release moved, re-capture the fixtures and re-run the conformance tests (constitution VII) (mark-clean deferred until T090, T118 and T128 are done: the marker is workspace-wide, see R14)

**Checkpoint**: US4 acceptance scenarios 1–4 pass in Chromium and Firefox.

---

## Phase 7: User Story 5, Steam Frame (Priority: P5)

**Goal**: run standalone on the headset, with rooms and timelines around the user, headset
text input and calls.

**Independent Test**: quickstart §6 US5. Monado first, then Steam Frame hardware (manual):
US1 and US2 at native refresh rate.

### Tests for User Story 5 (write first, run red)

- [ ] T155 [P] [US5] Test with the fake `XrRuntime` that tracking lost, headset removed and restored keep the session and any call alive, in crates/elementium-app/tests/xr_lifecycle.rs
- [ ] T156 [P] [US5] Test that `PlatformBackends` on aarch64 selects a software encoder when the codec caps report no hardware path, in crates/elementium-app/tests/platform_select.rs
- [ ] T157 [P] [US5] Test that the XR runtime reports frame timing (rendered and missed frames) and emits tracking-lost and restored events with the session's correlation id, in crates/elementium-app/tests/xr_signals.rs

### Implementation for User Story 5

- [ ] T158 [US5] Add the `aarch64-unknown-linux-gnu` linker entry to .cargo/config.toml and an aarch64 package output to flake.nix
- [ ] T159 [US5] Implement `XrRuntime` over the OpenXR plugin pinned in T016 in crates/elementium-app/src/xr/runtime.rs
- [ ] T160 [US5] Lay out the room list, timeline and call tiles around the user at a comfortable distance in crates/elementium-app/src/xr/layout.rs
- [ ] T161 [US5] Add controller pointing and headset text input in crates/elementium-app/src/xr/input.rs
- [ ] T162 [US5] Emit XR frame timing and tracking events in crates/elementium-app/src/xr/runtime.rs
- [ ] T163 [US5] Run US1 and US2 on Monado and record the frame rate in specs/009-standalone-3d-rewrite/quickstart.md §6
- [ ] T164 [US5] Run US1 and US2 on Steam Frame hardware (manual), record SC-007 at native refresh rate, and resolve the [unverified] Steam Frame facts in specs/009-standalone-3d-rewrite/research.md (R7)
- [ ] T165 [US5] Run `just mutants-diff` over the changes to elementium-app and elementium-platform (a full `just mutants` for any never run before); kill every surviving mutant with a test or justify it in .cargo/mutants.toml; record each crate's caught percentage in research R14, then `just mutants-mark-clean` (constitution III)

**Checkpoint**: US5 acceptance scenarios 1–4 pass on hardware.

---

## Phase 8: Polish and cross-cutting

- [ ] T166 [P] Run US1 and US2 on desktop, web and headset, and record the SC-008 matrix in specs/009-standalone-3d-rewrite/quickstart.md §6
- [ ] T167 [P] Run the SC-009 first-attempt trials (10 per platform) and record the results in specs/009-standalone-3d-rewrite/quickstart.md §6
- [ ] T168 Run a 10-minute call with a share on each platform, save diagnostics, and check that every contract field is present and that nothing from constitution IV's never list is in the file
- [ ] T169 Re-run quickstart §2 and record the rebuild time again, now that the UI code is full size (SC-010)
- [ ] T170 Review research R15 against the latest Matrix spec release, the pinned MSC revisions and the current Element Call and lk-jwt-service releases; record any move and the conformance test results
- [ ] T171 Run every quickstart section end to end and fix any drift in specs/009-standalone-3d-rewrite/quickstart.md

---

## Dependencies and execution order

### Phase dependencies

- **0a, 0b, 0c**: no dependencies; run in parallel. Within 0a, T001–T009 come before the
  spike tasks.
- **Phase 1 (foundations)**: needs the 0a gate to pass. T030 (client crate) and T026
  (matrixrtc crate) come from 0c.
- **T172 (str0m 0.26)**: runs on its own branch. 0b (T017–T024) stays on str0m 0.16 so the M2
  diagnosis is not mixed with the upgrade. T172's M2 re-check comes after both land. T030
  completes after T172.
- **US1**: needs phase 1.
- **US2**: needs phase 1, the 0c fixtures (T027, T028) and the M2 fix (T024). It reuses
  US1's client and test control.
- **US3**: needs US2 (a call to share into).
- **Retirement**: needs US3 (call and share parity, R11).
- **US4**: needs retirement and US1–US2 code. It can start before retirement if needed, as
  it touches only new files.
- **US5**: needs US1–US2 code and T014/T016. It does not need US3 or US4.
- **Polish**: after the stories it measures.

### Within each story

- Tests first, run red, then the code that turns them green (constitution III).
- Each story has its own observability tests (spans, correlation ids, media-health fields),
  written with the other tests and run red (constitution II).
- Client and protocol code before the UI that shows it.
- Protocol code is tested against the versions pinned in research R15; anything outside them
  is a recorded extension or a legacy read (constitution VII, FR-027).
- The mutation task runs last, after the code is green, and its caught percentage goes in R14.
- A story is done at its checkpoint, not when its last task is ticked.

### Parallel opportunities

- Phases 0a, 0b and 0c together.
- In 0a: T003–T005 together; T010–T012 together.
- In 0b: T018–T020 together.
- In phase 1: all seven trait files (T034–T040), then the Linux backend tests (T042–T046),
  then the Linux implementations (T048–T051).
- Each story's tests marked [P] together.
- US5 alongside US4 once US2 is done.

## Parallel example: phase 1 traits

```text
Task: "Define ScreenCaptureBackend in crates/elementium-platform/src/screen.rs"
Task: "Define ShareAudioBackend in crates/elementium-platform/src/share_audio.rs"
Task: "Define AudioDevices and CameraBackend in crates/elementium-platform/src/devices.rs"
Task: "Define the codec factories in crates/elementium-platform/src/codec.rs"
Task: "Define CallMediaBackend in crates/elementium-platform/src/call_media.rs"
Task: "Define SecretStore in crates/elementium-platform/src/secret.rs"
Task: "Define XrRuntime in crates/elementium-platform/src/xr.rs"
```

## Parallel example: User Story 2 tests

```text
Task: "Transport discovery tests in crates/elementium-matrixrtc/tests/transports.rs"
Task: "SFU grant tests in crates/elementium-matrixrtc/tests/sfu_grant.rs"
Task: "Membership tests in crates/elementium-matrixrtc/tests/membership.rs"
Task: "Key distribution tests in crates/elementium-matrixrtc/tests/keys.rs"
Task: "Call state machine tests in crates/elementium-app/tests/call_state.rs"
```

## Implementation strategy

### MVP first

1. Phases 0a, 0b and 0c.
2. Phase 1, foundations.
3. US1: chat in 3D on Linux.
4. **Stop and validate** against quickstart §6 US1. That is the MVP: the new client
   replaces the Element-based one for chat, while the Tauri app still handles calls.

### Incremental delivery

1. US2: calls. The M2 fix from 0b is already in the kept crates.
2. US3: share with audio. After its checkpoint the new app has full parity.
3. Retirement: Tauri and Element pieces go, one commit each.
4. US4: browser.
5. US5: Steam Frame.

## Notes

- One task is one atomic, signed commit, unless the task says otherwise.
- [P] tasks touch different files and depend on no unfinished task.
- No secret, token, key or SDP in any fixture, log or doc (constitution IV).
