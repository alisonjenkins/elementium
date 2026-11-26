# Implementation Plan: Standalone 3D Elementium

**Branch**: `009-standalone-3d-rewrite` | **Date**: 2026-11-25 | **Spec**: [spec.md](./spec.md)

**Input**: Feature specification from `/specs/009-standalone-3d-rewrite/spec.md`

## Summary

Elementium becomes a standalone Matrix client written entirely in Rust, with a 3D interface.
It runs on Linux desktop first, then in the browser, then on the Steam Frame. Element Web,
Element Call, the Widget API, Tauri and the JS shims are all removed.

The approach has five parts:

1. **3D layer**: Bevy (wgpu; WebGPU in the browser; OpenXR on the headset). It is
   provisional until a time-boxed spike meets fixed exit criteria (research R1).
2. **Client layer**: matrix-rust-sdk (R2).
3. **Calls**: MatrixRTC written natively in a new crate. This replaces the call logic
   Element Call runs today and is the largest new piece (R3).
4. **Media**: the existing native media crates carry over behind a set of per-platform
   traits, with Linux implementations first (Alison, 2026-11-25; R10).
5. **M2 bug**: the keyframe-only far-end video bug is diagnosed now, on the current tree,
   in the crates the rewrite keeps (R5).
6. **Fast edit-run loop from day one**: Bevy's fast-compile setup (a dev-only
   `dynamic_linking` feature, mold, tuned dev profiles, opt-in nightly extras) is the
   first commit of the spike, measured against a 3 s incremental rebuild budget (R12,
   SC-010).

## Technical Context

**Language/Version**: Rust, stable toolchain (1.96.0 installed). Workspace edition for new
crates (`edition.workspace = true`, as the existing crates use).

**Primary Dependencies**:

- **3D**: `bevy` 0.20 (provisional, R1). An OpenXR plugin compatible with the chosen Bevy
  release (not yet confirmed for 0.20).
- **Matrix**: `matrix-sdk` 0.19.1 (`sqlite` native; `indexeddb` + `js` web).
  `ruma-events` for the `call::member` types.
- **Media (carried over)**: str0m 0.26 (upgraded from 0.16 by T172, so matrix-sdk shares the
  workspace; R2), `livekit-protocol` 0.7, tokio, libvpx, opus,
  openh264, VAAPI, PipeWire, cpal.
- **Web**: `web-sys` / `wasm-bindgen` for WebRTC, `getDisplayMedia` and IndexedDB.

**Storage**:

- The SDK's SQLite store natively; IndexedDB in the browser.
- Secrets go through `SecretStore`: Secret Service, falling back to an encrypted 0600 file
  natively, or passphrase-wrapped IndexedDB in the browser.

**Build / dev loop** (R12):

- `elementium-app` has a `dev` feature that turns on `bevy/dynamic_linking`. It is
  used for local builds only, never for release, wasm or aarch64.
- mold, through clang, as today, with lld as the alternative.
- `[profile.dev.package."*"] opt-level = 3`, as today. Workspace `opt-level = 1` is
  adopted only if it holds the budget.
- Cranelift, `-Zshare-generics=y` and `-Zthreads` are opt-in through a nightly
  devshell. Stable stays the default.

**Observability** (R13): `tracing` spans per boundary operation with `CorrelationId`s;
media-health fields on the `call-diagnostics` event; redacting layer, then file or console,
then a ring buffer for "Save diagnostics" (FR-026). No OpenTelemetry yet.

**Testing**:

- Test-first throughout (constitution III): each task's test is written and run red
  before its code.
- `cargo test` (unit tests and contract-fixture tests).
- Mutation testing with cargo-mutants (constitution III, R14): one full `just mutants`
  run per crate, then `just mutants-diff` on the code and tests changed since the last
  mutation-clean commit, before a change lands and at each story checkpoint.
  Core and boundary crates aim for 80% of viable mutants caught.
- Signal tests through `elementium-observability-test`: each span and diagnostics field is
  asserted to be emitted.
- `cargo clippy` under the workspace deny set.
- Far-end interop through the existing `test-env/` (Synapse, LiveKit, lk-jwt-service) and
  `frontend/tests/matrixrtc` Playwright, which drives real Element Call (R9).

**Target Platform**:

- `x86_64-unknown-linux-gnu` (first).
- `wasm32-unknown-unknown` (WebGPU browsers).
- `aarch64-unknown-linux-gnu` on SteamOS (Steam Frame, OpenXR).
- Windows and macOS later, through the same traits.

**Project Type**: a cross-platform 3D desktop, web and XR application, plus a Rust library
workspace.

**Performance Goals**:

- At least 60 fps on desktop, and the native refresh rate on the headset (SC-007).
- An incremental rebuild after a one-line change to a UI system takes 3 s or less on
  ali-desktop with the `dev` feature (SC-010, R12; check in quickstart §2).
- Far-end keyframe requests at most once per 30 s after the first 10 s (SC-005).
- A/V sync within 150 ms (SC-006).

**Constraints**:

- No Element code, JS shims or Widget API in the build (SC-001).
- No secrets, tokens, SDP or keys in logs (constitution IV).
- The workspace's deny-level lints apply to every new crate.

**Scale/Scope**:

- One account per running client.
- Group calls at test-env scale (2–8 participants) for the measured SC.
- 5 user stories, P1–P5.

## Constitution Check

*Gate before Phase 0, re-checked after Phase 1 design. Constitution v1.6.0.*

| Principle | How the plan complies | Status |
|---|---|---|
| I. Errors name their cause | Every new trait and crate has its own error enum, one variant per failure, with the source kept (contracts/platform-traits.md rule 1). The existing `ScreenCapturer` returns the shared `ElementiumError`; it is migrated, not copied. Discovery, JWT and membership failures are separate variants (contracts/matrixrtc-wire.md). | Pass |
| II. Instrumentation distinguishes cause from consequence | Per-stage counters for frames, keyframes, decryption and keys (contracts/call-diagnostics.md). Join sub-steps are reported separately (data-model Call). Ignored membership is counted by reason. Every boundary operation is a span with a correlation id; media health (fps, PLI, jitter, loss, RTT, underruns) is reported per track (FR-025); diagnostics can be exported (FR-026); each signal has an emit test (R13). | Pass |
| III. Tests come first and must be shown to fail | Every task list section puts tests first, run red. Tests go through the platform fakes. M2 starts with a failing SC-005 test (R5). Each MatrixRTC wire shape becomes a fixture test written before the code. Trait fakes can refuse, as the real implementations can. Every story checkpoint runs cargo-mutants on the code and tests changed since the last mutation-clean commit; survivors are killed or justified in `.cargo/mutants.toml`, and the caught percentage is recorded (R14). | Pass |
| IV. Secrets never reach the log | JWT, OpenID token, access tokens, recovery keys, call keys, SDP and message content are never logged, nor written to the diagnostics export. Indices, counts and redacted hosts only. Secrets stay behind `SecretStore`. | Pass |
| V. Diagnosis precedes the fix | M2 cause chosen only after counters and the failing test exist (R5). MatrixRTC send shapes fixed only after the Element Call wire capture (R3, R15, task 0.3). | Pass |
| VI. Code stays easy to change | Platform, media, codecs, secrets and XR sit behind `elementium-platform` traits, each with a fake (contracts/platform-traits.md). Platform `cfg` lives only in the `PlatformBackends` builder. matrix-sdk is reached only through `elementium-client`, and only `elementium-app` depends on Bevy. Scripts run by `just check` enforce the `cfg` and crate-boundary rules (T055). Hard-to-reverse choices are recorded in research.md. | Pass |
| VII. Speak the current protocol; extend it only on purpose | Targets Matrix v1.19 and the MSC4143, MSC4195, MSC4354 and MSC4140 revisions pinned in R15, with their unstable prefixes. Element Call v0.29.0 is the interop yardstick: the 0c capture (T025–T027) confirms each shape, and each becomes a conformance test (contracts/matrixrtc-wire.md). Legacy `m.call.member` and MSC3401 shapes are read only, and sent only if the capture shows a current client needs them. No extensions planned. The SFU grant speaks both paths behind one trait, preferring the delegated path (MSC4533, MSC4515/MSC4519, MSC4195) when the homeserver advertises it and falling back to OpenID plus `/sfu/get` (Decision 2026-11-25, R15). R15 is re-checked after the 0c capture, at the US2 and US4 checkpoints (the stories that speak the protocol), in Polish, and when upstream releases. | Pass |
| Rust Standards (deny set, `#[allow]` rule) | Spike exit criterion 5 lists every `#[allow]` Bevy forces. Those are scoped per item, with a reason, and recorded below. | Spike found one forced allow: see Complexity Tracking |
| Release builds stay static | The `dev` feature (dynamic linking) is never in release, wasm or aarch64 builds. A CI check fails the release build if it links `libbevy_dylib` (R12). | Pass |
| Workflow (atomic, never squash) | Retirement is one commit per piece, after parity (R11). | Pass |

**Post-design re-check (Phase 1)**: the contracts add no new principle conflicts. The one
open item is the Bevy lint exemptions, which only the spike can list.

## Phases

Each phase ends at a checkpoint where the work so far is usable. Phases 0a–0c run in
parallel.

| Phase | Content | Exit |
|---|---|---|
| **0a Rendering spike** (~5 days) | **First commit: fast-compile setup (R12)**, with the rebuild time measured. Then R1 criteria 1–6 on desktop, wasm and Monado | Rebuild ≤ 3 s recorded (SC-010); go/no-go recorded in research.md; Bevy and XR-plugin versions pinned |
| **0b M2 diagnosis** (current tree) | Harness repro, call-diagnostics counters, failing SC-005 test, cause identified | Cause written up; fix lands in carried-over crates |
| **0c MatrixRTC wire capture** | Record Element Call v0.29.0's membership, keys and JWT body in test-env, redacted, as fixtures; minimal `matrix-sdk` wasm build (R2) | Every **[capture]** in the wire contract resolved |
| **1 Foundations** | `elementium-platform` traits + Linux implementations wrapping existing crates; error-enum migration; `elementium-client` over matrix-sdk; app crate skeleton | Workspace builds with both apps; trait fakes in tests |
| **2 US1 (P1)** | Sign-in, rooms, timeline, E2EE, verification, recovery in 3D on Linux | US1 acceptance; SC-002–SC-004, SC-007, SC-009 |
| **3 US2 (P2)** | `elementium-matrixrtc`; `CallMediaBackend` over `elementium-webrtc`; video tiles | US2 acceptance against Element Call; SC-005 |
| **4 US3 (P3)** | Share picker, application audio, what's-being-shared indicator | US3 acceptance; SC-006 |
| **5 Retirement** | Remove `src-tauri`, `frontend/src`, `element-web-*`, `elementium.config.sh`, related just and flake outputs, one commit each | SC-001 |
| **6 US4 (P4)** | wasm build, web `CallMediaBackend`, web `SecretStore`, browser share | US4 acceptance in Chromium and Firefox |
| **7 US5 (P5)** | aarch64 build, `XrRuntime`, headset interaction, software codec | US5 on Monado, then on hardware |

Retirement waits for US3 (R11). Until then the Tauri app is the only working call client.

## Project Structure

### Documentation (this feature)

```text
specs/009-standalone-3d-rewrite/
├── plan.md              # This file
├── research.md          # Phase 0: decisions R1–R12
├── data-model.md        # Phase 1: entities and state
├── quickstart.md        # Phase 1: how to run and check each story
├── contracts/
│   ├── platform-traits.md   # per-platform traits (FR-018a)
│   ├── matrixrtc-wire.md    # native MatrixRTC on the wire
│   └── call-diagnostics.md  # counters for FR-023 / SC-005
├── checklists/requirements.md
└── tasks.md             # Phase 2, written by /speckit.tasks; not part of this plan
```

### Source Code (repository root)

```text
Cargo.toml                         # workspace; new members added, src-tauri removed in phase 5
crates/
├── elementium-platform/           # NEW: traits + capability types + fakes (no platform deps)
├── elementium-client/             # NEW: matrix-sdk wrapper: session, rooms, timeline, crypto
├── elementium-matrixrtc/          # NEW: transports, JWT, membership, key ring (R3)
│   └── tests/fixtures/            # redacted Element Call wire capture (task 0.3)
├── elementium-app/                # NEW: Bevy app; PlatformBackends selection; 3D UI
│   └── src/{ui,call,share,xr}/
├── elementium-web/                # NEW (phase 6): web implementations of platform traits
├── elementium-webrtc/             # KEPT: native CallMediaBackend
├── elementium-e2ee/               # KEPT: frame E2EE (shared native + web framing)
├── elementium-codec/              # KEPT: VideoEncoder/DecoderFactory (Linux, aarch64 software)
├── elementium-screen/             # KEPT: Linux ScreenCaptureBackend + ShareAudioBackend
├── elementium-media/              # KEPT: Linux AudioDevices + CameraBackend
├── elementium-keyring/            # KEPT: native SecretStore
├── elementium-types/              # KEPT: shared frame types; ElementiumError phased out
└── elementium-observability-test/ # KEPT
test-env/                          # KEPT: far-end rig (R9)
frontend/tests/matrixrtc/          # KEPT: Element Call far-end harness
src-tauri/, frontend/src/, element-web-*, elementium.config.sh   # RETIRED in phase 5
```

**Structure Decision**: a single Cargo workspace. New crates sit beside the carried-over
ones. Platform-specific code lives only in trait implementations (the kept Linux crates,
`elementium-web`, and later Windows and macOS crates). `elementium-app` is the only crate
that picks between them. The browser build is the same `elementium-app` compiled for
`wasm32`. Its build tool is chosen in spike 0a.

## Complexity Tracking

| Violation | Why Needed | Simpler Alternative Rejected Because |
|-----------|------------|-------------------------------------|
| Bevy-forced `#[allow]`: `clippy::needless_pass_by_value` on each system function taking `Res`, `Single` or `Local` by value (11 in the spike examples) | Bevy system signatures take resources by value, and query types are long. Spike criterion 5 found this is the only lint that cannot be satisfied in code; `arithmetic_side_effects` and `semicolon_if_nothing_returned` were fixed in code. | Wrapping every system in a helper to satisfy the lints doubles the code and hides ECS intent. Each allow is scoped per item, with a reason, as the Rust Standards require. |
| Two `CallMediaBackend` implementations (native, web) | str0m needs raw UDP, which wasm cannot do (R6) | One implementation cannot run in both environments. Signalling and frame formats are shared, so only the transport is duplicated. |
| Tauri app kept alongside the new app until phase 5 | It is the only working call client until US2 and US3 land | Retiring it after US1 leaves no call client for the duration of US2 and US3. |

## Open Risks

1. **No OpenXR plugin confirmed for Bevy 0.20.** This may force pinning an older Bevy, or
   delay US5. Spike criterion 4 settles it.
2. **3D text and IME input in Bevy are unproven.** FR-006 and chat entry depend on them.
   Spike criteria 1 and 2 cover this; raw wgpu with egui panels is the fallback.
3. **Native MatrixRTC is new code against moving MSCs** (MSC4143, sticky events, key
   delivery). Element Call v0.29.0 is one day old. The wire capture fixes the target;
   later Element Call changes need a re-capture.
4. **matrix-sdk on wasm with IndexedDB is unverified.** Task 0c builds it in week 1. It
   builds alone, but needs str0m 0.26 to share the workspace (T172). The upgrade may also
   change M2, so T172 re-checks it.
5. **Steam Frame specifics are unverified**: the OpenXR runtime, PipeWire availability and
   hardware encode. A software codec is the baseline, and Monado's qwerty driver needs a
   display, so XR checks cannot run in headless CI yet.
6. **The 3 s rebuild budget is untested.** Bevy's docs give no figures, and mold with
   dynamic linking may interact badly. If the budget fails, the fallbacks are, in
   order: lld, workspace `opt-level = 0`, the nightly extras, then splitting the UI into
   smaller crates.
7. **Browser share audio is limited.** Firefox has none. Chrome on Linux is unverified. This
   is accepted under FR-019 and FR-020, with the UI saying so.
8. **The product name and its domain.** Decision (2026-11-25): the display name is
   Photon from the start, so the rename this risk used to describe does not happen. The
   name lives in one module (crates/elementium-types/src/product.rs) and the protocol
   namespace in one const (`EXTENSION_NAMESPACE`, R15); crate names stay. The app id and
   namespace base are `com.alisonjenkins.photon` (confirmed 2026-11-25), and the
   data-directory and keyring service names are that app id. The remaining risk is
   changing it later. Two things outlast such a change: an extension already sent in real rooms (needs a window
   that reads both names and sends the new one), and data stored under the old app id,
   such as the data directory and keyring entries (needs a one-time move on first start).
   Fixing the id now, before any extension ships and before the first release, avoids
   both.
