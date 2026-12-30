#!/usr/bin/env bash
# Offline, foreground-free tests. The optional gallery export uses libwebp.
set -euo pipefail
cd "$(dirname "$0")/../.."
if [[ $# -gt 1 || ( $# -eq 1 && ! "$1" =~ ^--(export|motion|frames|icon|markers|cards|editor|consent)$ ) ]]; then
    echo "usage: $0 [--export|--frames|--motion|--icon|--markers|--cards|--editor|--consent]" >&2
    exit 2
fi
out=target/appearance
# Concurrent regression runs must not replace the checker another run is using.
if [[ "${1:-}" =~ ^--(markers|cards|editor|consent)$ ]]; then
    out="${DD_APPEARANCE_CHECK_DIR:-$out}"
fi
src=crates/doudive-bridge/objc
mkdir -p "$out"
clang -fobjc-arc -O1 -Wall -Werror -Wno-deprecated-declarations -mmacosx-version-min=14.0 \
    -I "$src" scripts/check/appearance.m "$src/doudive_theme.m" \
    "$src/doudive_blossom_metal.m" "$src/doudive_ink_engine.m" \
    "$src/doudive_canvas_window.m" "$src/doudive_camera_stage.m" \
    "$src/doudive_agent_cursor.m" "$src/doudive_click_pill.m" \
    -framework AppKit -framework ApplicationServices -framework CoreText -framework Carbon \
    -framework QuartzCore -framework Metal -framework MetalKit -framework AVFoundation \
    -framework Vision -framework CoreImage -framework CoreVideo -framework CoreMedia \
    -o "$out/check"
if [[ "${1:-}" =~ ^--(markers|cards|editor|consent)$ ]]; then
    "$out/check" "$out" "$1"
    exit
elif [[ "${1:-}" == --frames ]]; then
    "$out/check" "$out/motion" --frames
    exit
elif [[ "${1:-}" == --icon ]]; then
    mkdir -p "$out/AppIcon.iconset"
    "$out/check" "$out/AppIcon.iconset" --icon
    iconutil -c icns -o "$out/AppIcon.icns" "$out/AppIcon.iconset"
    exit
elif [[ "${1:-}" == --motion ]]; then
    mkdir -p build
    command -v ffmpeg >/dev/null
    "$out/check" "$out/motion" --movie | ffmpeg -hide_banner -loglevel error -y \
        -f rawvideo -pix_fmt rgba -s 1600x1000 -framerate 60 -i pipe:0 \
        -vf scale=out_color_matrix=bt709 -c:v libx264 -preset fast -crf 15 -pix_fmt yuv420p \
        -colorspace bt709 -color_primaries bt709 -color_trc bt709 -movflags +faststart \
        "$out/motion.mp4"
    mv "$out/motion.mp4" "build/Doudive-动效预览.mp4"
    ffmpeg -hide_banner -loglevel error -y -i "build/Doudive-动效预览.mp4" \
        -vf "scale=1120:700:flags=lanczos" -c:v libvpx-vp9 -pix_fmt yuv420p \
        -crf 24 -b:v 0 -row-mt 1 -threads 6 -speed 4 -tile-columns 2 -an "$out/motion.webm"
    mv "$out/motion.webm" docs/appearance/motion.webm
    exit
fi
"$out/check" "$out"
if [[ "${1:-}" == --export ]]; then
    cp "$out/overview.png" "$out/white-panel.png" docs/appearance/
    command -v cwebp >/dev/null
    for view in question checklist live-model; do
        name=$view
        if [[ "$view" == live-model ]]; then name=models-openai; fi
        cwebp -quiet -lossless -metadata icc "$out/$view.png" -o "docs/screenshots/runtime-$name.webp"
    done
    cwebp -quiet -lossless -metadata icc "$out/logs-hero.png" -o "docs/screenshots/runtime-logs.webp"
    cwebp -quiet -lossless -metadata icc "$out/overlay-hero.png" -o "docs/screenshots/runtime-overlay.webp"
    cwebp -quiet -lossless -metadata icc "$out/island-showcase.png" -o "docs/screenshots/runtime-island.webp"
    cwebp -quiet -lossless -metadata icc "$out/platter-closeup.png" -o "docs/screenshots/runtime-answer-card.webp"
    mkdir -p docs/appearance/{bay,jade,dusk,sunset}-{light,dark}
    printf '%s\0' "$out"/{bay,jade,dusk,sunset}-{light,dark}/*.png | xargs -0 -n1 -P6 bash -c '
        f="${1#target/appearance/}"
        cwebp -quiet -lossless -metadata icc "$1" -o "docs/appearance/${f%.png}.webp"
    ' _
fi
