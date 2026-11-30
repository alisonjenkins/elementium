#!/usr/bin/env bash
# Keeps a hot-patching dev client (`just dev-hot`) on the latest main, so every PR the merge
# queue lands reaches the running app without anyone restarting it by hand.
#
# Runs `dx serve --hot-patch` in FOLLOW_WORKTREE and fetches main every FOLLOW_INTERVAL
# seconds. When main moves, the worktree is checked out (detached) at the new main and:
#   - docs, specs, CI and repo tooling only: nothing else happens;
#   - Rust edits inside the app crate that add no types, fields, attributes, systems or
#     plugins, and stay out of the call media threads: dx patches them into the running app;
#   - anything else, or a patch dx does not report within FOLLOW_PATCH_TIMEOUT seconds:
#     dx is stopped and started again, which restarts the app. While the app is in a call
#     (it is recording from a microphone), the restart waits, checking again every
#     FOLLOW_INTERVAL, so a merge never drops a call.
# A worktree with uncommitted changes to tracked files is left alone until it is clean.
#
# Each change prints one line to stdout, and a desktop notification when notify-send exists:
#   event=update mode=none|patch|restart from=<sha> to=<sha> reason=<why>
#
# Usage, inside `nix develop` (`just dev-hot-follow`):
#   dev-hot-follow.sh                     start dx and follow main
#   dev-hot-follow.sh --classify FROM TO  print how FROM..TO would be applied, and exit
#
#   FOLLOW_WORKTREE        worktree dx runs in (default: the repository this script is in)
#   FOLLOW_REMOTE          remote to fetch (default: origin)
#   FOLLOW_BRANCH          branch to follow (default: main)
#   FOLLOW_INTERVAL        seconds between fetches (default: 60)
#   FOLLOW_PATCH_TIMEOUT   seconds to wait for dx to report a patch (default: 240)
#   FOLLOW_LOG             file dx writes to (default: <worktree>/target/dev-hot-follow.log)
#   FOLLOW_DX_PID          adopt a dx already serving FOLLOW_WORKTREE into FOLLOW_LOG
#                          instead of starting one
#   FOLLOW_JOBS            cargo jobs for dx builds (default: 2)
#   FOLLOW_OTLP_ENDPOINT   OTLP endpoint for the app (default: http://127.0.0.1:4318)
#   FOLLOW_WAIT_FOR_CALL   1 to hold restarts while the app is in a call (default: 1)
set -euo pipefail

worktree="${FOLLOW_WORKTREE:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)}"
remote="${FOLLOW_REMOTE:-origin}"
branch="${FOLLOW_BRANCH:-main}"
interval="${FOLLOW_INTERVAL:-60}"
patch_timeout="${FOLLOW_PATCH_TIMEOUT:-240}"
log="${FOLLOW_LOG:-$worktree/target/dev-hot-follow.log}"
jobs="${FOLLOW_JOBS:-2}"
otlp_endpoint="${FOLLOW_OTLP_ENDPOINT:-http://127.0.0.1:4318}"
wait_for_call="${FOLLOW_WAIT_FOR_CALL:-1}"

app_src="crates/elementium-app/src/"
# Code here runs on threads the call starts, not in Bevy systems, so a patch never reaches it.
thread_src="crates/elementium-app/src/call/"

# An added or removed line that changes a type's layout or what the app registers at start-up,
# which a running app cannot take as a patch. Field-like lines (`name: Type,`) also catch
# struct literals and arguments; restarting for those is the safe mistake.
structural='^[+-][[:space:]]*(#\[|(pub(\([^)]*\))?[[:space:]]+)?(struct|enum|union|trait|static|type)[[:space:]])'
registration='\b(add_systems|add_plugins|add_observer|init_resource|insert_resource|init_state|add_event|add_message|register_type)\b'
field_like='^[+-][[:space:]]*(pub(\([^)]*\))?[[:space:]]+)?[a-z_][a-z0-9_]*[[:space:]]*:[[:space:]]*[A-Za-z&(\[][^=]*,[[:space:]]*$'

say() { printf '%s %s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$*" >&2; }

# Prints "<mode> <reason>" for applying FROM..TO under a running dx.
classify() {
    local from="$1" to="$2" path code=() lines
    while IFS= read -r path; do
        case "$path" in
            *.md | specs/* | docs/* | crates/*/tests/* | crates/*/benches/*) ;;
            # Repo tooling and config the running app never reads.
            .github/* | .claude/* | .specify/* | scripts/* | test-env/* | justfile | renovate.json | .gitignore | .envrc) ;;
            "$thread_src"*) echo "restart call-thread-code:$path"; return ;;
            "$app_src"*.rs) code+=("$path") ;;
            *) echo "restart non-patchable-file:$path"; return ;;
        esac
    done < <(git -C "$worktree" diff --name-only "$from" "$to")
    if [[ ${#code[@]} -eq 0 ]]; then
        echo "none no-app-change"
        return
    fi
    lines="$(git -C "$worktree" diff --no-ext-diff -U0 "$from" "$to" -- "${code[@]}" \
        | grep -E '^[+-]' | grep -vE '^(\+\+\+|---) ' | grep -vE '^[+-][[:space:]]*//' || true)"
    if grep -qE "$structural" <<<"$lines"; then
        echo "restart type-or-attribute-change"
    elif grep -qE "$registration" <<<"$lines"; then
        echo "restart app-registration-change"
    elif grep -qE "$field_like" <<<"$lines"; then
        echo "restart field-change"
    else
        echo "patch rust-body-edit"
    fi
}

dx_pid=""

# Each dx session links a new ~1.8 GB fat archive (target/<triple>/<profile>/libdeps-<hash>.a)
# and never deletes the old ones. Only call this while dx is stopped.
prune_fat_archives() {
    local stale=() path
    while IFS= read -r path; do
        stale+=("$path")
    done < <(find "$worktree/target" -maxdepth 3 -name 'libdeps-*.a' -printf '%T@ %p\n' 2>/dev/null \
        | sort -rn | tail -n +2 | cut -d' ' -f2-)
    [[ ${#stale[@]} -eq 0 ]] && return
    rm -f -- "${stale[@]}"
    say "event=prune removed=${#stale[@]} kept_newest=libdeps-*.a"
}

start_dx() {
    prune_fat_archives
    mkdir -p "$(dirname "$log")"
    (
        cd "$worktree"
        export CARGO_BUILD_JOBS="$jobs" CARGO_MANIFEST_DIR="$worktree/crates/elementium-app"
        export OTEL_EXPORTER_OTLP_ENDPOINT="$otlp_endpoint"
        exec dx serve --hot-patch --interactive false --platform linux -p elementium-app \
            --features hot
    ) >>"$log" 2>&1 &
    dx_pid=$!
    say "event=dx_start pid=$dx_pid log=$log"
}

# The app is a child of dx: stop the whole tree, so no old app is left on screen.
stop_dx() {
    local pids
    mapfile -t pids < <(dx_tree)
    kill -TERM "${pids[@]}" 2>/dev/null || true
    for _ in $(seq 1 30); do
        kill -0 "$dx_pid" 2>/dev/null || break
        sleep 1
    done
    kill -KILL "${pids[@]}" 2>/dev/null || true
    say "event=dx_stop pid=$dx_pid"
}

# Waits for dx to log a patch after line `since` of the log. Returns 1 on timeout or failure.
wait_for_patch() {
    local since="$1" new
    for _ in $(seq 1 "$patch_timeout"); do
        new="$(tail -n +"$((since + 1))" "$log" 2>/dev/null || true)"
        if grep -qE 'Build failed|error\[E[0-9]+\]' <<<"$new"; then
            return 1
        fi
        if grep -q 'Hot-patching:' <<<"$new"; then
            sleep 5 # a change to several files is patched one after another
            return 0
        fi
        kill -0 "$dx_pid" 2>/dev/null || return 1
        sleep 1
    done
    return 1
}

# dx and every process under it, the app included.
dx_tree() {
    local pids=("$dx_pid") i=0 child
    while [[ $i -lt ${#pids[@]} ]]; do
        for child in $(pgrep -P "${pids[$i]}" || true); do pids+=("$child"); done
        i=$((i + 1))
    done
    printf '%s\n' "${pids[@]}"
}

# Whether the app is in a call, judged by whether it records from a microphone: a call keeps
# its microphone stream open, muted or not, and nothing else in the app opens one. Without
# pactl (pipewire-pulse) this cannot tell, and says no, which restarts as before.
in_call() {
    [[ "$wait_for_call" == 1 ]] || return 1
    command -v pactl >/dev/null || return 1
    local pids
    pids="$(dx_tree | paste -sd'|')"
    pactl list source-outputs 2>/dev/null |
        grep -qE "application\.process\.id = \"($pids)\""
}

report() {
    local mode="$1" from="$2" to="$3" reason="$4"
    printf 'event=update mode=%s from=%s to=%s reason=%q\n' \
        "$mode" "${from:0:9}" "${to:0:9}" "$reason"
    if [[ "$mode" != none ]] && command -v notify-send >/dev/null; then
        notify-send "Photon dev client updated (${mode})" \
            "$(git -C "$worktree" log --format='%s' "$from..$to" | head -5)" || true
    fi
}

# Applies FROM..TO. Returns 1, leaving the worktree at FROM, when a restart has to wait for a
# call to end; the caller tries again on its next round.
apply() {
    local from="$1" to="$2" mode reason since
    read -r mode reason < <(classify "$from" "$to")
    if [[ "$mode" == restart ]] && in_call; then
        say "event=skip reason=in-call to=${to:0:9} wanted=restart"
        return 1
    fi
    if [[ "$mode" == patch ]]; then
        since="$(wc -l <"$log")"
        git -C "$worktree" checkout -q --detach "$to"
        if wait_for_patch "$since"; then
            report patch "$from" "$to" "$reason"
            return
        fi
        reason="no-patch-within-${patch_timeout}s"
        mode=restart
    fi
    if [[ "$mode" == restart ]]; then
        stop_dx
        git -C "$worktree" checkout -q --detach "$to"
        start_dx
    else
        git -C "$worktree" checkout -q --detach "$to"
    fi
    report "$mode" "$from" "$to" "$reason"
}

main() {
    if [[ "${1:-}" == "--classify" ]]; then
        [[ $# -eq 3 ]] || { echo "usage: $0 --classify FROM TO" >&2; exit 2; }
        classify "$2" "$3"
        exit 0
    elif [[ $# -ne 0 ]]; then
        echo "usage: $0 [--classify FROM TO]" >&2
        exit 2
    fi

    # Checking out main rewrites this file under the running shell; run from a copy.
    if [[ -z "${FOLLOW_RUNNING_COPY:-}" ]]; then
        local copy
        copy="$(mktemp -t dev-hot-follow.XXXXXX.sh)"
        cp "${BASH_SOURCE[0]}" "$copy"
        FOLLOW_RUNNING_COPY=1 FOLLOW_WORKTREE="$worktree" exec bash "$copy"
    fi

    local head target
    if [[ -n "${FOLLOW_DX_PID:-}" ]]; then
        dx_pid="$FOLLOW_DX_PID"
        kill -0 "$dx_pid" || { echo "FOLLOW_DX_PID=$dx_pid is not running" >&2; exit 1; }
        say "event=dx_adopt pid=$dx_pid log=$log"
    else
        git -C "$worktree" fetch -q "$remote" "$branch"
        git -C "$worktree" checkout -q --detach "$remote/$branch"
        start_dx
    fi
    trap 'stop_dx; exit 0' INT TERM

    while true; do
        sleep "$interval"
        if ! kill -0 "$dx_pid" 2>/dev/null; then
            head="$(git -C "$worktree" rev-parse HEAD)"
            start_dx
            report restart "$head" "$head" dx-exited
            continue
        fi
        if ! git -C "$worktree" fetch -q "$remote" "$branch"; then
            say "event=fetch_failed remote=$remote branch=$branch"
            continue
        fi
        head="$(git -C "$worktree" rev-parse HEAD)"
        target="$(git -C "$worktree" rev-parse "$remote/$branch")"
        [[ "$head" == "$target" ]] && continue
        if [[ -n "$(git -C "$worktree" status --porcelain --untracked-files=no)" ]]; then
            say "event=skip reason=uncommitted-changes worktree=$worktree"
            continue
        fi
        apply "$head" "$target" || true
    done
}

main "$@"
