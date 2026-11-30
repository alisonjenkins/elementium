#!/usr/bin/env bash
# Download the Element Web release the harness serves as the far end of a call.
#
# These participants are ordinary Element Web clients, so this is an unmodified upstream
# release. Idempotent: skips the download when the pinned version is already present.
set -euo pipefail

cd "$(dirname "$0")"

: "${ELEMENT_WEB_VERSION:=v1.12.25}"
: "${ELEMENT_WEB_REPO:=https://github.com/element-hq/element-web}"

dist="element-web"
info="$dist/.source-info"
want="release:${ELEMENT_WEB_REPO}:${ELEMENT_WEB_VERSION}"

if [[ -f "$info" && "$(cat "$info")" == "$want" ]]; then
    echo "[fetch] Element Web ${ELEMENT_WEB_VERSION} already present."
    exit 0
fi

url="${ELEMENT_WEB_REPO}/releases/download/${ELEMENT_WEB_VERSION}/element-${ELEMENT_WEB_VERSION}.tar.gz"
tmp="$(mktemp)"
trap 'rm -f "$tmp"' EXIT

echo "[fetch] Downloading Element Web ${ELEMENT_WEB_VERSION} from ${url}"
curl -fSL --retry 3 "$url" -o "$tmp"

rm -rf "$dist"
mkdir -p "$dist"
tar xzf "$tmp" --strip-components=1 -C "$dist"
echo "$want" > "$info"
echo "[fetch] Element Web ${ELEMENT_WEB_VERSION} is in test-env/${dist}/"
