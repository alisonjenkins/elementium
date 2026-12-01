#!/usr/bin/env bash
# Mutation-test only what changed since the last mutation-clean commit (constitution III).
#
# A mutant caught once stays caught while neither its code nor its tests change, so a full
# run is only needed once. After that this script mutates:
#   1. lines changed since the base (cargo mutants --in-diff), and
#   2. every source file whose tests changed, in full, because a weakened test can let a
#      mutant of unchanged code through.
#
# Usage: scripts/mutants-changed.sh [base] [-- extra cargo-mutants args]
# base defaults to the commit recorded in .cargo/mutants-clean.
set -euo pipefail

root="$(git rev-parse --show-toplevel)"
cd "$root"
marker=".cargo/mutants-clean"

base=""
if [[ $# -gt 0 && "$1" != "--" ]]; then
    base="$1"
    shift
fi
[[ "${1:-}" == "--" ]] && shift
if [[ -z "$base" ]]; then
    base="$(tr -d "[:space:]" 2>/dev/null < "$marker" || true)"
fi
if [[ -z "$base" ]]; then
    echo "no base commit: $marker is missing or empty; pass one, e.g. main" >&2
    exit 2
fi
if ! git rev-parse --verify --quiet "$base^{commit}" > /dev/null; then
    echo "base '$base' is not a commit" >&2
    exit 2
fi

# The package a path belongs to: the nearest Cargo.toml above it that names a package.
package_of() {
    local dir
    dir="$(dirname "$1")"
    while [[ "$dir" != "." && "$dir" != "/" ]]; do
        if [[ -f "$dir/Cargo.toml" ]] && grep -q '^\[package\]' "$dir/Cargo.toml"; then
            sed -n 's/^name *= *"\(.*\)"/\1/p' "$dir/Cargo.toml" | head -n 1
            return
        fi
        dir="$(dirname "$dir")"
    done
}

# Each package's tests may need features; cargo refuses a feature the selected package lacks,
# so runs go one package at a time.
features_of() {
    case "$1" in
        # The app's UI, bridge and test-control tests are behind its fake port.
        elementium-app) echo "--features fake,test-control" ;;
        # tests/fake.rs and tests/fake_verification.rs only build with the fake client.
        elementium-client) echo "--features fake" ;;
        *) echo "" ;;
    esac
}

# Source files a changed integration test covers: crates/<c>/tests/<stem>.rs maps to
# src/<stem>.rs or src/<stem>/, then to src/<a>/<b>.rs for a stem a_b. With no match, the
# whole crate's src/ is used, since nothing narrower is known.
sources_for_test() {
    local test="$1" crate stem
    crate="${test%%/tests/*}"
    stem="$(basename "$test" .rs)"
    local candidates=("$crate/src/$stem.rs" "$crate/src/$stem" "$crate/src/${stem/_//}.rs" "$crate/src/${stem/_//}")
    local found=()
    for c in "${candidates[@]}"; do
        if [[ -f "$c" ]]; then
            found+=("$c")
        elif [[ -d "$c" ]]; then
            while IFS= read -r f; do found+=("$f"); done < <(find "$c" -name '*.rs' | sort)
        fi
    done
    if [[ ${#found[@]} -eq 0 ]]; then
        echo "note: no source file matches $test; mutating all of $crate/src" >&2
        find "$crate/src" -name '*.rs' | sort
    else
        printf '%s\n' "${found[@]}"
    fi
}

# True when a changed source file's diff touches its inline #[cfg(test)] module.
inline_tests_changed() {
    local file="$1" test_line
    [[ -f "$file" ]] || return 1
    test_line="$(grep -n -m 1 '^#\[cfg(test)\]' "$file" | cut -d: -f1)"
    [[ -n "$test_line" ]] || return 1
    git diff --no-ext-diff -U0 "$base" -- "$file" \
        | sed -n 's/^@@ -[0-9,]* +\([0-9]*\).*/\1/p' \
        | while read -r start; do
            if [[ "$start" -ge "$test_line" ]]; then
                echo yes
                break
            fi
        done | grep -q yes
}

diff="$(mktemp)"
trap 'rm -f "$diff"' EXIT
# --no-ext-diff: an external diff tool (difftastic) writes a format cargo-mutants cannot read.
# The diff runs against the working tree, so uncommitted changes count.
git diff --no-ext-diff "$base" -- '*.rs' > "$diff"

declare -A changed_pkgs=()
declare -A whole_files=()
while IFS= read -r path; do
    [[ -n "$path" ]] || continue
    pkg="$(package_of "$path")"
    [[ -n "$pkg" ]] || continue
    case "$path" in
        */tests/*.rs)
            while IFS= read -r src; do whole_files["$src"]="$pkg"; done < <(sources_for_test "$path")
            ;;
        */src/*.rs)
            changed_pkgs["$pkg"]=1
            if inline_tests_changed "$path"; then
                whole_files["$path"]="$pkg"
            fi
            ;;
    esac
done < <(git diff --no-ext-diff --name-only "$base" -- '*.rs')

if [[ ${#changed_pkgs[@]} -eq 0 && ${#whole_files[@]} -eq 0 ]]; then
    echo "no Rust source or test changed since $base"
    exit 0
fi

status=0
for pkg in $(printf '%s\n' "${!changed_pkgs[@]}" | sort); do
    echo "== $pkg: lines changed since $base"
    # shellcheck disable=SC2046 # features_of returns zero or two words
    cargo mutants --in-diff "$diff" -p "$pkg" $(features_of "$pkg") \
        -o "mutants.out/changed-$pkg" "$@" || status=1
done

declare -A files_by_pkg=()
for f in "${!whole_files[@]}"; do
    files_by_pkg["${whole_files[$f]}"]+=" --file $f"
done
for pkg in $(printf '%s\n' "${!files_by_pkg[@]}" | sort); do
    echo "== $pkg: whole files whose tests changed:${files_by_pkg[$pkg]//--file /}"
    # shellcheck disable=SC2046,SC2086 # the file list and features are deliberate word lists
    cargo mutants -p "$pkg" $(features_of "$pkg") ${files_by_pkg[$pkg]} \
        -o "mutants.out/tests-changed-$pkg" "$@" || status=1
done
exit "$status"
