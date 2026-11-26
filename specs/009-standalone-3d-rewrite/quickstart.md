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

### US1 timing (T088: SC-002, SC-003)

```bash
cargo build -p elementium-app --release --features test-control
nix develop --command python3 test-env/measure-us1.py     # stack, 200 rooms, 5 runs each; JSON on stdout
```

The script starts the local stack, runs `ROOMS=200 test-env/provision.sh`, and drives the
release app over the test-control socket. Every launch gets `HOME` and the XDG directories in
`target/timing-run/` and a dead D-Bus address, so the real keyring and data are never touched;
`ELEMENTIUM_TEST_SECRET_PASSPHRASE` (test-control builds only) unlocks the encrypted-file secret
store. It runs the app on XWayland with `MESA_VK_WSI_PRESENT_MODE=immediate`: with vsync a window
the compositor is not showing answers one control command per second.

Measured 2026-11-26T09:24Z to 09:28Z on ali-desktop (Ryzen 9 7950X, RX 9070 XT, local Synapse in
Docker), release profile, 200 joined rooms, 5 runs each, 1-minute load average 32 to 41 from
other builds on the machine (so the numbers are pessimistic). One `state` call costs 17 ms, which
bounds the polling error.

| Check | Target | Median | Max | Result |
|---|---|---|---|---|
| SC-002 fresh sign-in to a 200-room list (sign-in command sent to room list) | under 120 s | 18.9 s | 22.8 s | pass |
| SC-002 restored session, process start to a 200-room list | within 5 s | 2.0 s | 2.9 s | pass |
| SC-003 message from a second user, homeserver 200 to the open timeline, open room settled | within 2 s | 0.13 s | 0.35 s | pass |

Findings behind the table:

- SC-003 (re-measured 2026-11-26T12:03Z, load average 23.6): the open room is subscribed to
  sliding sync (`SyncHandle::subscribe_room`), and Synapse answers the long-poll 0.1 to 0.5 s
  after the send. The first message after sign-in is slow: it queues behind the event cache's
  serial pass over the initial sync's 200 rooms, 34 s to 111 s to appear in three measured
  runs (`sc003_cold_start_s` in the script output). Later messages take 0.1 to 0.6 s. The script
  probes until one message lands within 2 s before taking the five samples, so the table is the
  settled case. The cold start is not fixed: it is an SDK event cache cost (every room update
  takes the store lock, 0.5 to 3 s each under this load), and SC-003 as written does not cover it.
- Restore was impossible before this task: `main` gave the secret store no passphrase, so sign-in
  failed with "could not be read from the system keyring" on the first run. The encrypted-file
  fallback also wrote a salt different from the one its key came from, so a second launch could not
  decrypt it. The second is fixed (`elementium-keyring`); the first stays, outside test-control
  builds.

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
