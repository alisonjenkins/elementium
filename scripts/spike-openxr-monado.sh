#!/usr/bin/env bash
# Run the spike_openxr example (R1 criterion 4) against Monado's simulated headset.
#
# No headset, window or display is needed: the simulated driver provides a head and two
# controllers, and the null compositor accepts the client's frames without presenting them.
# Run inside `nix develop`, which provides monado, the OpenXR loader and the Vulkan loader.
#
# Usage: scripts/spike-openxr-monado.sh [example args, e.g. --frames 300]
set -euo pipefail

monado_service="$(command -v monado-service)"
runtime_json="$(dirname "$monado_service")/../share/openxr/1/openxr_monado.json"
[ -f "$runtime_json" ] || { echo "no openxr_monado.json at $runtime_json" >&2; exit 1; }

export XR_RUNTIME_JSON="$runtime_json"
export SIMULATED_ENABLE=1
export XRT_COMPOSITOR_NULL=1

log="$(mktemp --suffix=.monado.log)"
# The service polls stdin with epoll, which fails on /dev/null and on files; give it a pipe.
SIMULATED_LOG=debug XRT_COMPOSITOR_LOG=debug "$monado_service" >"$log" 2>&1 < <(exec timeout 900 sleep infinity) &
service_pid=$!
trap 'kill "$service_pid" 2>/dev/null || true; wait "$service_pid" 2>/dev/null || true' EXIT

socket="${XDG_RUNTIME_DIR:?}/monado_comp_ipc"
for _ in $(seq 50); do
  [ -S "$socket" ] && break
  kill -0 "$service_pid" 2>/dev/null || { echo "monado-service exited; log: $log" >&2; exit 1; }
  sleep 0.2
done
[ -S "$socket" ] || { echo "no $socket after 10s; log: $log" >&2; exit 1; }

echo "monado-service pid $service_pid, log $log" >&2
cargo run --release -p elementium-app --example spike_openxr -- "$@"
