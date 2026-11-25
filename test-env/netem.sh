#!/usr/bin/env bash
# Add, show or remove packet loss on the test SFU's own network interface.
#
#   ./netem.sh add 'loss 3% delay 20ms 10ms'
#   ./netem.sh show
#   ./netem.sh del
#
# tc runs in a throwaway sidecar that joins the SFU container's network namespace, never the
# host's, and holds NET_ADMIN itself so the SFU needs none. The SFU image has no tc, so the
# sidecar runs tc from the Nix store (mounted read-only). Egress only: this shapes what the SFU
# sends to its viewers.
set -euo pipefail

SFU=elementium-test-livekit-stack

mode=$(docker inspect -f '{{.HostConfig.NetworkMode}}' "$SFU")
if [ "$mode" = "host" ]; then
  echo "refusing: $SFU shares the host network; netem would change a host interface" >&2
  exit 1
fi

tc_bin=$(nix build --no-link --print-out-paths nixpkgs#iproute2 | head -n1)/bin/tc

sidecar() {
  docker run --rm --network "container:$SFU" --cap-add NET_ADMIN \
    -v /nix/store:/nix/store:ro --entrypoint "$tc_bin" nginx:alpine "$@"
}

case "${1:-}" in
  add) shift; read -r -a args <<<"${1:?netem options required}"; sidecar qdisc replace dev eth0 root netem "${args[@]}" ;;
  del) sidecar qdisc del dev eth0 root 2>/dev/null || true ;;
  show) sidecar qdisc show dev eth0 ;;
  *) echo "usage: $0 add '<netem options>' | del | show" >&2; exit 2 ;;
esac
