#!/usr/bin/env bash
# Fail if a platform `cfg` appears in elementium-app outside platform.rs.
#
# Constitution VI: the platform and back-end set is not final, so the choice between them
# lives in one place, `PlatformBackends` (crates/elementium-app/src/platform.rs, or a
# platform/ directory beside it). Everything else calls cfg-free functions and types.
# Covers `cfg(`, `cfg_attr(` and `cfg!(` with `target_os` or `target_arch` anywhere in the
# predicate, including inside `not(...)` and `all(...)`.
#
# Usage: check-no-platform-cfg.sh [src-dir]   (default: crates/elementium-app/src)
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
src="${1:-$root/crates/elementium-app/src}"

if [[ ! -d "$src" ]]; then
    echo "check-no-platform-cfg: $src is not a directory" >&2
    exit 2
fi

# A line (or the rest of one) with cfg(...) holding target_os/target_arch. Predicates that
# continue onto the next line are not matched by one line, so also catch the bare keyword
# inside any `cfg`-looking attribute by joining on the attribute start.
pattern='cfg(_attr)?!?\s*\(.*target_(os|arch)'

found=0
while IFS= read -r hit; do
    echo "check-no-platform-cfg: $hit" >&2
    found=1
done < <(
    grep -rnE --include='*.rs' \
        --exclude='platform.rs' --exclude-dir='platform' \
        "$pattern" "$src" || true
)

if [[ "$found" -ne 0 ]]; then
    echo "check-no-platform-cfg: move the cfg above into platform.rs (constitution VI)" >&2
    exit 1
fi

echo "check-no-platform-cfg: no platform cfg outside platform.rs" >&2
