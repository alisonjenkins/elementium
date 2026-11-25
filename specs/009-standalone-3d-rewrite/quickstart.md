# Quickstart: Standalone 3D Elementium

**Feature**: [spec.md](./spec.md) · **Plan**: [plan.md](./plan.md) · **Date**: 2026-11-25

This guide covers how to build, run and check each phase. Recipe names marked *(new)* are
added by the phase that needs them. All other recipes exist today.

## 1. Environment

```bash
nix develop
```

The default devshell provides stable Rust, clang, mold, Playwright's Chromium and the
media libraries. The nightly devshell (R12, added in phase 0a) is opt-in:

```bash
nix develop .#nightly
```

The far-end rig is Synapse, LiveKit, lk-jwt-service and the nginx `rtc/transports` shim:

```bash
cd test-env && ./configure-synapse.sh && docker compose up -d && ./provision.sh
```

## 2. Fast edit-run loop (phase 0a, first commit; SC-010)

`just app-dev` *(new)* runs the new app with the `dev` feature, which turns on
`bevy/dynamic_linking`. It becomes `just dev` in phase 5, when the Tauri recipe goes:

```bash
cargo run -p elementium-app --features dev
```

**Check the 3 s budget** on ali-desktop:

1. Build once, so the cache is warm.
2. Make a one-line change to a UI system, for example a colour constant.
3. Time the rebuild.

```bash
cargo build -p elementium-app --features dev
```

```bash
touch crates/elementium-app/src/ui/mod.rs && time cargo build -p elementium-app --features dev
```

`touch` forces the same recompile of `elementium-app` as a one-line edit, so it
is a repeatable stand-in. Confirm it once with a real edit.

Pass: `real` is 3.0 s or less. Record the figure, and the linker and profile used, in
research.md R12. Repeat in the nightly shell, and record that figure too.

**Check that release stays static**:

```bash
cargo build -p elementium-app --release && ! ldd target/release/elementium-app | grep -q libbevy_dylib
```

## 3. Rendering spike (phase 0a)

Run each criterion in research R1 and record pass or fail in research.md:

- Desktop: `cargo run -p elementium-app --features dev --example spike_timeline`
  *(new)*. Read fps from the on-screen counter for criterion 1, then do the text input
  checks for criterion 2.
- Browser: build for `wasm32-unknown-unknown` with the tool picked in the spike. Open
  the page in Chromium and confirm the WebGPU adapter in the console.
- Headset stand-in: Monado with `QWERTY_ENABLE=1 XRT_DEBUG_GUI=1`. This needs a display.
- Lints: `cargo clippy -p elementium-app --all-targets`. List every `#[allow]` in the
  plan's Complexity Tracking.

## 4. M2 diagnosis (phase 0b, current tree)

```bash
just dev-test-env
```

```bash
just test-app-call-video
```

Read the `call-diagnostics` lines (contracts/call-diagnostics.md) on both sides. The new
SC-005 test must fail before any fix is made, and pass after it.

## 5. MatrixRTC wire capture (phase 0c)

Run the Element Call harness against test-env with the redacting wire log enabled:

```bash
just test-browser
```

Copy the redacted membership, to-device and `/sfu/get` shapes into
`crates/elementium-matrixrtc/tests/fixtures/`. Then resolve each **[capture]** in
contracts/matrixrtc-wire.md.

## 6. Story checks

| Story | How to check |
|---|---|
| US1 | Desktop app: sign in as `tester1`, open a room, send and receive, verify against a second session, restore from recovery key. SC-002–SC-004. |
| US2 | `just call-peers` puts Element Call peers in a room. Join from the new app, run 10 minutes, read far-end keyframe requests (SC-005). |
| US3 | Share one application window with audio to an Element Call peer; check the indicator names scope before audio is published; 10 minutes for SC-006. |
| US4 | wasm build in Chromium and Firefox; same US1 and US2 checks; share shows "audio unavailable" where the browser supplies none. |
| US5 | Monado first, then Steam Frame hardware (manual): US1 and US2 at native refresh rate. |

## 7. Retirement check (phase 5, SC-001)

```bash
! git grep -lE "element-web|element-call|widget-api|tauri" -- . ':!specs' ':!docs' ':!frontend/tests' ':!test-env'
```

The only Element code left in the repository is the far-end test harness.

## 8. Mutation testing (constitution III, research R14)

cargo-mutants is in the default devshell. It breaks the code on purpose, one change at a
time, and checks that a test notices.

During normal work, before a change lands, mutate only what changed since `main`:

```bash
just mutants-diff
```

At each story checkpoint, run every crate the story touched:

```bash
just mutants elementium-matrixrtc
```

Read the summary line, for example `109 mutants tested: 14 missed, 67 caught, 28 unviable`.
Caught percentage is caught ÷ (caught + missed); unviable mutants do not count. Missed
mutants are listed in `mutants.out/missed.txt`.

For each missed mutant in new or changed code:

1. Write a test that fails with the mutant in place, or
2. Add it to `.cargo/mutants.toml` (`exclude_re`), with a comment saying why it need not
   be caught.

Record each crate's percentage in research.md R14. Core and boundary crates aim for 80%.
