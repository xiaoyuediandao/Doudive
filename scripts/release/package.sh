#!/usr/bin/env bash
# Each architecture gets its own, independently signed installable image.
set -euo pipefail
cd "$(dirname "$0")/../.."
cache="$PWD/target/distribution"
version=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' assets/Info.plist)
mkdir -p dist
sign=(codesign --force --sign -)
image_sign=(codesign --force --sign - --timestamp=none)
entitlements=()
if [[ -n "${DEVELOPER_ID:-}" ]]; then
    sign=(codesign --force --sign "$DEVELOPER_ID" --options runtime --timestamp)
    image_sign=(codesign --force --sign "$DEVELOPER_ID" --timestamp)
    entitlements=(--entitlements scripts/release/Doudive.entitlements)
fi
for arch in arm64 x86_64; do
    app="$cache/$arch/Doudive.app"
    fw="$app/Contents/Frameworks/Sparkle.framework"
    dmg="$PWD/dist/Doudive-$version-$arch.dmg"
    [[ "$(lipo -archs "$app/Contents/MacOS/doudive")" == "$arch" ]]
    "${sign[@]}" "$fw/Versions/B/Autoupdate"
    "${sign[@]}" "$fw/Versions/B/Updater.app"
    "${sign[@]}" "$fw"
    if [[ -n "${DEVELOPER_ID:-}" ]]; then
        "${sign[@]}" "${entitlements[@]}" "$app"
    else
        "${sign[@]}" "$app"
    fi
    codesign --verify --deep --strict "$app"
    "$cache/venv/bin/dmgbuild" -D "arch=$arch" -s scripts/release/dmg.py Doudive "$dmg"
    "${image_sign[@]}" "$dmg"
done
