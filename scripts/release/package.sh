#!/usr/bin/env bash
# Sign inside out. Developer ID is optional for preview builds only.
set -euo pipefail
cd "$(dirname "$0")/../.."
cache="$PWD/target/distribution"
app="$cache/Doudive.app"
fw="$app/Contents/Frameworks/Sparkle.framework"
version=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$app/Contents/Info.plist")
dmg="$PWD/dist/Doudive-$version-universal.dmg"
mkdir -p dist
sign=(codesign --force --sign -)
if [[ -n "${DEVELOPER_ID:-}" ]]; then
    sign=(codesign --force --sign "$DEVELOPER_ID" --options runtime --timestamp)
fi
"${sign[@]}" "$fw/Versions/B/Autoupdate"
"${sign[@]}" "$fw/Versions/B/Updater.app"
"${sign[@]}" "$fw"
if [[ -n "${DEVELOPER_ID:-}" ]]; then
    "${sign[@]}" --entitlements scripts/release/Doudive.entitlements "$app"
else
    "${sign[@]}" "$app"
fi
codesign --verify --deep --strict "$app"
"$cache/venv/bin/dmgbuild" -s scripts/release/dmg.py Doudive "$dmg"
if [[ -n "${DEVELOPER_ID:-}" ]]; then
    codesign --force --sign "$DEVELOPER_ID" --timestamp "$dmg"
else
    codesign --force --sign - --timestamp=none "$dmg"
fi
