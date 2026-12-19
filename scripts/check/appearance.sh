#!/usr/bin/env bash
# Offline, foreground-free tests. The optional gallery export uses libwebp.
set -euo pipefail
cd "$(dirname "$0")/../.."
if [[ $# -gt 1 || ( $# -eq 1 && "$1" != --export ) ]]; then
    echo "usage: $0 [--export]" >&2
    exit 2
fi
out=target/appearance
src=crates/doudive-bridge/objc
mkdir -p "$out"
clang -fobjc-arc -O1 -Wall -Werror -Wno-deprecated-declarations -mmacosx-version-min=14.0 \
    -I "$src" scripts/check/appearance.m "$src/doudive_theme.m" \
    -framework AppKit -framework Carbon -framework QuartzCore -o "$out/check"
"$out/check" "$out"
if [[ "${1:-}" == --export ]]; then
    command -v cwebp >/dev/null
    mkdir -p docs/appearance/{bay,jade,dusk}-{light,dark}
    printf '%s\0' "$out"/{bay,jade,dusk}-{light,dark}/*.png | xargs -0 -n1 -P6 bash -c '
        f="${1#target/appearance/}"
        cwebp -quiet -lossless -metadata icc "$1" -o "docs/appearance/${f%.png}.webp"
    ' _
fi
