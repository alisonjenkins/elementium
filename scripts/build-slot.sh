#!/usr/bin/env bash
# Run a build command in one of BUILD_SLOTS slots, so parallel agents and
# worktrees do not run more cargo builds than the machine can hold.
#
# Before taking a slot it waits for:
#   - RAM: at least BUILD_MIN_RAM_GB available (a chosen margin, not a
#     measured per-build peak);
#   - disk: if /home has under BUILD_MIN_FREE_GB free it first deletes the
#     target/ of merged worktrees, and it only waits if free space is still
#     under BUILD_HARD_FREE_GB.
# While the command runs, it kills the command's process group if /home free
# space drops below BUILD_KILL_FREE_MB, so one build cannot fill the disk.
#
# Usage: build-slot.sh <log> <cmd...>   (<log> is truncated, gets the command's
#        output, and ends with "EXIT <status>"; the exit status is passed on)
# Env:   BUILD_SLOTS (4), BUILD_MIN_RAM_GB (12), BUILD_MIN_FREE_GB (40),
#        BUILD_HARD_FREE_GB (15), BUILD_KILL_FREE_MB (1536),
#        BUILD_SLOT_DIR (lock directory, default $XDG_RUNTIME_DIR/elementium-build-slots)
set -uo pipefail

[ $# -ge 2 ] || { echo "usage: $0 <log> <cmd...>" >&2; exit 2; }
log=$1; shift
: >"$log"

here=$(cd "$(dirname "$0")" && pwd)
slots=${BUILD_SLOTS:-4}
min_ram_gb=${BUILD_MIN_RAM_GB:-12}
min_free_gb=${BUILD_MIN_FREE_GB:-40}
hard_free_gb=${BUILD_HARD_FREE_GB:-15}
kill_free_mb=${BUILD_KILL_FREE_MB:-1536}
slot_dir=${BUILD_SLOT_DIR:-${XDG_RUNTIME_DIR:-/tmp}/elementium-build-slots}
mkdir -p "$slot_dir"

note() { echo "build-slot: $* $(date -u +%FT%TZ)" >>"$log"; }
free_gb() { df --output=avail -BG /home | tail -1 | tr -dc 0-9; }
ram_gb() { awk '/^MemAvailable:/ { print int($2 / 1048576) }' /proc/meminfo; }

# sccache caches dependency builds across worktrees. Builds that isolate HOME
# no longer read ~/.cargo/config.toml, so name the wrapper here too.
if [ -z "${RUSTC_WRAPPER:-}" ] && command -v sccache >/dev/null; then
  export RUSTC_WRAPPER=sccache
fi

if [ "$(free_gb)" -lt "$min_free_gb" ]; then
  note "/home has $(free_gb)G free, under ${min_free_gb}G; cleaning merged worktrees"
  "$here/clean-merged-worktrees.sh" >>"$log" 2>&1 || note "cleanup failed, continuing"
fi

waited=""
while true; do
  free=$(free_gb) ram=$(ram_gb)
  if [ "$free" -lt "$hard_free_gb" ]; then
    reason="/home ${free}G free < ${hard_free_gb}G"
  elif [ "$ram" -lt "$min_ram_gb" ]; then
    reason="RAM ${ram}G available < ${min_ram_gb}G"
  else
    for n in $(seq 1 "$slots"); do
      exec {fd}>"$slot_dir/slot-$n.lock"
      if flock -n "$fd"; then
        note "slot $n/$slots acquired (/home ${free}G free, RAM ${ram}G available)"
        # setsid gives the command its own process group for the disk guard;
        # {fd}>&- keeps long-lived children (sccache server) off the lock.
        # shellcheck disable=SC2016
        setsid bash -c '"$@" >>"$0" 2>&1; rc=$?; echo "EXIT $rc" >>"$0"; exit "$rc"' "$log" "$@" {fd}>&- &
        pid=$!
        while kill -0 "$pid" 2>/dev/null; do
          mb=$(df --output=avail -BM /home | tail -1 | tr -dc 0-9)
          if [ "$mb" -lt "$kill_free_mb" ]; then
            kill -TERM -- "-$pid"
            note "KILLED: /home ${mb}M free < ${kill_free_mb}M"
            break
          fi
          sleep 5
        done
        wait "$pid"
        rc=$?
        flock -u "$fd"
        exit "$rc"
      fi
      exec {fd}>&-
    done
    reason="all $slots slots busy"
  fi
  [ "$reason" = "$waited" ] || note "waiting: $reason"
  waited=$reason
  sleep 10
done
