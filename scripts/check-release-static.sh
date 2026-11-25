#!/usr/bin/env bash
# Fail if the release build of elementium-app links the Bevy dylib.
#
# The `dev` feature turns on bevy/dynamic_linking for a fast edit-run loop (spec 009, R12).
# A release binary that needs libbevy_dylib next to it cannot be shipped, so this builds
# the release profile without `dev` and inspects what it links.
set -euo pipefail

cd "$(dirname "$0")/.."

cargo build -p elementium-app --release

binary="target/release/elementium-app"
if [[ ! -x "$binary" ]]; then
    echo "check-release-static: $binary was not produced" >&2
    exit 1
fi

if ldd "$binary" | grep -q libbevy_dylib; then
    echo "check-release-static: $binary links libbevy_dylib; the dev feature leaked into release" >&2
    exit 1
fi

echo "check-release-static: $binary is statically linked against Bevy" >&2
