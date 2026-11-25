#!/usr/bin/env bash
# Fail if the workspace crosses a crate boundary constitution VI draws.
#
#  - Only elementium-app may depend on bevy (or any bevy_* crate).
#  - elementium-app must not depend on matrix-sdk (or matrix-sdk-*) directly; the SDK is
#    reached through elementium-client.
#
# Reads `cargo metadata --no-deps`, so it sees every dependency table (normal, dev, build
# and target-specific). Pass a manifest path to check another workspace.
#
# Usage: check-crate-boundaries.sh [path/to/Cargo.toml]
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
manifest="${1:-$root/Cargo.toml}"

metadata="$(cargo metadata --format-version 1 --no-deps --manifest-path "$manifest")"

violations="$(
    jq -r '
        .packages[] as $pkg
        | $pkg.dependencies[]
        | select(
            (.name | test("^bevy(_|$)") and ($pkg.name != "elementium-app"))
            or (.name | test("^matrix-sdk(-|$)") and ($pkg.name == "elementium-app"))
          )
        | "\($pkg.name) depends on \(.name) (\(.kind // "normal"))"
    ' <<<"$metadata"
)"

if [[ -n "$violations" ]]; then
    while IFS= read -r line; do
        echo "check-crate-boundaries: $line" >&2
    done <<<"$violations"
    echo "check-crate-boundaries: only elementium-app may use bevy; elementium-app reaches matrix-sdk through elementium-client" >&2
    exit 1
fi

echo "check-crate-boundaries: bevy stays in elementium-app, matrix-sdk stays behind elementium-client" >&2
