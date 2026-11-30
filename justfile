# Elementium task runner

# List justfile targets
list:
    @just --list

# Run the app with the fast-compile `dev` feature (dynamic linking, R12)
dev:
    cargo run -p elementium-app --features dev

# As dev, streaming traces, logs and call metrics to a local OTLP collector (docs/observability.md).
# Override the endpoint with `just run-otlp http://host:4318`.
run-otlp endpoint="http://127.0.0.1:4318":
    OTEL_EXPORTER_OTLP_ENDPOINT={{endpoint}} cargo run -p elementium-app --features dev

# As run-otlp, but edits to system bodies are patched into the running app instead of
# restarting it (Bevy hotpatching via `dx serve --hot-patch`). Start-up code, new systems,
# plugins, components and resources, struct layouts and dependency changes still need a
# restart: press `r` in the dx window. The first build is a full one (~15 min at -j2).
dev-hot endpoint="http://127.0.0.1:4318" jobs="2":
    CARGO_BUILD_JOBS={{jobs}} CARGO_MANIFEST_DIR={{justfile_directory()}}/crates/elementium-app \
        OTEL_EXPORTER_OTLP_ENDPOINT={{endpoint}} \
        dx serve --hot-patch --platform linux -p elementium-app --features hot

# As dev-hot, and keeps following main: each PR the merge queue lands is patched into the
# running app when it only edits system bodies, and restarts it otherwise, waiting until any
# call has ended. Prints one `event=update` line per change. See scripts/dev-hot-follow.sh.
dev-hot-follow endpoint="http://127.0.0.1:4318" jobs="2":
    FOLLOW_OTLP_ENDPOINT={{endpoint}} FOLLOW_JOBS={{jobs}} scripts/dev-hot-follow.sh

# Put other people in a call and leave them there, so Elementium can join them.
#
# Supplies the other side of a call for trying the app by hand. Run this in one terminal and
# `just dev` in another, sign in to the local homeserver (test-env/README.md) as tester1
# (test-password-1) and join the call. Ctrl-C to stop.
call-peers:
    cd frontend && ELEMENTIUM_HOLD_PEERS=1 pnpm exec playwright test \
        tests/matrixrtc/peers.spec.ts --reporter=list --timeout=0 --workers=1

# The new desktop application (Bevy) in a call with Element Call, on the local stack.
#
# Builds `elementium-app` with its test control, starts it on a virtual display (Xvfb, no
# window on this desktop) and signs it in, joins it to a room with Element Call participants
# in Chromium, and checks audio and video both ways and the key on a join and a leave.
#
# NOTHING ON THIS MACHINE IS OPENED: the application's camera is a generated picture and its
# microphone a tone file (ELEMENTIUM_TEST_SYNTHETIC_MEDIA, honoured only by a `test-control`
# build), it gets a private runtime directory so it cannot reach PipeWire, and the spec fails
# if the process holds any /dev/video* or /dev/snd/* file.
test-native-call:
    cargo build -p elementium-app --features test-control
    cd frontend && ELEMENTIUM_NATIVE_CALL=1 ELEMENTIUM_SKIP_PUBLISHER_BUILD=1 pnpm exec playwright test \
        tests/matrixrtc/native-app-call.spec.ts --reporter=list --workers=1 --retries=0

# SC-005 against the new app: set ELEMENTIUM_KEYFRAME_WATCH_MS=600000 for the full ten minutes.
test-native-keyframe-rate:
    cargo build -p elementium-app --features test-control
    cd frontend && ELEMENTIUM_NATIVE_CALL=1 ELEMENTIUM_SKIP_PUBLISHER_BUILD=1 ELEMENTIUM_SKIP_ROOM_CLEANUP=1 pnpm exec playwright test \
        tests/matrixrtc/native-app-keyframe-rate.spec.ts --reporter=list --workers=1 --retries=0

# Leave and forget every room the test participants are in.
#
# Each provision creates a room and each call test creates another, so they pile up. The
# Playwright suite does this for itself before each run; this is for clearing up by hand.
test-env-clean:
    cd test-env && ./cleanup-rooms.sh

# Stop the local MatrixRTC stack.
test-env-down:
    cd test-env && docker compose down

# Browser tests. Bring the stack up and tear it down around the run themselves.
test-browser:
    cd frontend && pnpm exec playwright test

# Unit tests for the harness's pure helpers. No homeserver, no browser, sub-second.
test-frontend:
    cd frontend && pnpm exec vitest run

# Build the release app (statically linked; `dev` must never ship)
build:
    cargo build --release -p elementium-app

# Run all tests
test:
    cargo test --workspace

# Run tests for a specific crate
test-crate crate:
    cargo test -p {{crate}}

# Check all code compiles, and that a release build of the app stays statically linked
check: check-release-static check-no-platform-cfg check-crate-boundaries
    cargo check --workspace

# Fail if the release app links the Bevy dylib (the `dev` feature must never ship)
check-release-static:
    ./scripts/check-release-static.sh

# Fail if a platform cfg appears in elementium-app outside platform.rs (constitution VI)
check-no-platform-cfg:
    ./scripts/check-no-platform-cfg.sh

# Fail if bevy leaks out of elementium-app or elementium-app depends on matrix-sdk (constitution VI)
check-crate-boundaries:
    ./scripts/check-crate-boundaries.sh

# Run a build command in a shared build slot (RAM, disk and slot-count gated), logging to <log>
build-slot log +cmd:
    ./scripts/build-slot.sh {{log}} {{cmd}}

# Remove worktrees already merged into the current branch, with their target/ (--dry-run, --keep-worktree)
clean-merged *args:
    ./scripts/clean-merged-worktrees.sh {{args}}

# What the PR check runs (.github/workflows/ci.yml). Clippy builds every crate, so it also
# covers `cargo check`. Not yet included: fmt-check (the tree is not rustfmt-clean),
# check-no-platform-cfg (27 platform cfgs in elementium-app sit outside platform.rs), tests
# other than smoke, and the release build in check-release-static.
ci: check-crate-boundaries lint smoke

# Start the app once, headless, over the client fake: catches start-up panics such as a bundle
# holding two of one component. No D-Bus, so the keyring is never reached.
smoke:
    DBUS_SESSION_BUS_ADDRESS=unix:path=/nonexistent cargo test -p elementium-app --features fake --test app_assembly

# Run clippy lints over every target, tests included; most UI tests need the client fake
lint:
    cargo clippy --workspace --all-targets --features elementium-app/fake -- -D warnings

# The keyring tests that talk to a real Secret Service, in a throwaway D-Bus session with a fresh,
# unlocked gnome-keyring, so your own keyring is never touched. Needs gnome-keyring and dbus.
keyring-live:
    dbus-run-session -- sh -c 'export HOME="$(mktemp -d)"; printf "test" | gnome-keyring-daemon --unlock --components=secrets >/dev/null && cargo test -p elementium-keyring --test secret_service_live -- --ignored'

# Dependency checks from deny.toml: RustSec advisories, licences, banned crates (C libraries we
# have chosen to keep out) and allowed sources. CI runs this on every PR.
deny:
    cargo deny --locked check

# Clippy on elementium-app for wasm32, without the `dev` feature (not a default); any warning fails
# future_not_send and arc_with_non_send_sync are allowed here, not in the source: matrix-sdk's types
# are !Send on wasm32 where everything runs on the one browser thread, and the platform cfg rule
# (constitution VI) keeps target cfgs out of the source outside platform.rs.
web-check:
    cargo clippy -p elementium-app --target wasm32-unknown-unknown -- -D warnings -A clippy::future_not_send -A clippy::arc_with_non_send_sync

# Build the browser app into target/web/, ready for any static file server (T152).
#
# Tool (T013, R1): plain cargo, wasm-bindgen-cli and wasm-opt. No Trunk or Bevy CLI, so no tool
# downloads its own binaries. wasm-bindgen-cli comes from flake.nix and must equal the
# `wasm-bindgen` crate in Cargo.lock.
#
# The output is index.html, elementium-app.js, elementium-app_bg.wasm and assets/fonts/, which
# the app fetches by relative URL. Serve it with `python3 -m http.server -d target/web`; the
# server needs to send .wasm as application/wasm. `features` adds elementium-app features.
web-build features="":
    #!/usr/bin/env bash
    set -euo pipefail
    : "${ELEMENTIUM_WEB_FONTS:?run inside the nix dev shell: it provides the subset fonts}"
    features=()
    if [ -n "{{features}}" ]; then features=(--features "{{features}}"); fi
    cargo build --profile web -p elementium-app --target wasm32-unknown-unknown --bin elementium-app "${features[@]}"
    rm -rf target/web
    mkdir -p target/web/assets/fonts
    wasm-bindgen --target web --no-typescript --out-dir target/web --out-name elementium-app \
        target/wasm32-unknown-unknown/web/elementium-app.wasm
    # Decided overnight, review: -Os as in the T013 spike, with every wasm feature rustc may
    # emit enabled so wasm-opt does not reject the module.
    wasm-opt -Os --all-features target/web/elementium-app_bg.wasm -o target/web/elementium-app_bg.wasm
    cp web/index.html target/web/
    cp "$ELEMENTIUM_WEB_FONTS"/* target/web/assets/fonts/
    chmod -R u+w target/web
    du -h target/web/elementium-app_bg.wasm target/web/assets/fonts/*

# The browser app with test control (T153): open it with `?test_control_token=<token>` and the
# page gets `window.__photonTestControl(line)`; `&test_secret_passphrase=<p>` skips the vault
# prompt. Never serve this build to anyone: the token is the only lock on the page's account.
web-build-test:
    just web-build test-control

# T153: the browser build chats with Element Web (US1) and calls Element Call (US2), in Chromium.
test-web-client:
    just web-build-test
    cd frontend && ELEMENTIUM_WEB_CLIENT=1 ELEMENTIUM_SKIP_PUBLISHER_BUILD=1 pnpm exec playwright test \
        tests/web/web-client.spec.ts --reporter=list --workers=1 --retries=0

# Format code
fmt:
    cargo fmt --all

# Format check
fmt-check:
    cargo fmt --all -- --check

# A missed mutant needs a better test, or an entry in .cargo/mutants.toml with a
# comment giving the reason (constitution III). Run it before a change lands and at each
# story checkpoint. It mutates lines changed since the last mutation-clean commit
# (.cargo/mutants-clean), plus whole source files whose tests changed.
# Mutation-test what changed since the last clean commit, or since a given base
mutants-diff base="":
    scripts/mutants-changed.sh {{base}}

# Run after a mutants-diff run with no missed mutants, then commit .cargo/mutants-clean.
# Record HEAD as the last mutation-clean commit
mutants-mark-clean:
    #!/usr/bin/env bash
    set -euo pipefail
    if [[ -n "$(git status --porcelain -- '*.rs')" ]]; then
        echo "uncommitted Rust changes: commit them first, so the marker names the tested code" >&2
        exit 1
    fi
    git rev-parse HEAD > .cargo/mutants-clean
    echo "marked $(cat .cargo/mutants-clean) mutation-clean"

# Full run: only for a crate never mutation-tested before, or to set a baseline.
# elementium-app's UI and bridge tests need its fake port, so its run turns those features on.
# Mutation-test a whole crate, or the workspace when none is given
mutants crate="":
    cargo mutants {{ if crate == "" { "--workspace" } else { "-p " + crate } }} {{ if crate == "elementium-app" { "--features fake,test-control" } else { "" } }}

# Install frontend dependencies
frontend-install:
    cd frontend && pnpm install

# Clean build artifacts
clean:
    cargo clean
    rm -rf frontend/node_modules

# Enter nix dev shell
shell:
    nix develop

# Turn the raw audio dumps into WAV files you can play.
#
# `ELEMENTIUM_AUDIO_DUMP=1` (or `touch /tmp/ELEMENTIUM_AUDIO_DUMP`, which needs no restart)
# makes the capture path write headerless f32 at three points: `capture-raw` is what the
# microphone produced, `capture-encoder-in` is the frame handed to Opus after gain and
# resampling, and `capture-loopback` is our own encoder's output decoded back -- which is
# the closest thing to what the far end actually hears.
#
# Listen to those three in order and the question "is the bad audio ours or theirs" answers
# itself, which no amount of reading counters has managed.
audio-dumps:
    #!/usr/bin/env bash
    set -euo pipefail
    shopt -s nullglob
    found=0
    for f in /tmp/elementium_audio_dump_*.f32le; do
        found=1
        # The rate and channel count are in the name precisely so this can be automatic.
        base="$(basename "$f" .f32le)"
        rate="$(sed -n 's/.*_\([0-9]\+\)hz_.*/\1/p' <<<"$base")"
        ch="$(sed -n 's/.*_\([0-9]\+\)ch$/\1/p' <<<"$base")"
        if [ -z "$rate" ] || [ -z "$ch" ]; then
            echo "skipping $f: no rate/channels in the name (dump predates this format)" >&2
            continue
        fi
        ffmpeg -loglevel error -y -f f32le -ar "$rate" -ac "$ch" -i "$f" "/tmp/$base.wav"
        echo "$(du -h "/tmp/$base.wav" | cut -f1)	/tmp/$base.wav"
    done
    if [ "$found" = 0 ]; then
        echo "No dumps in /tmp. Set ELEMENTIUM_AUDIO_DUMP=1 or touch /tmp/ELEMENTIUM_AUDIO_DUMP, then make a call." >&2
    fi
