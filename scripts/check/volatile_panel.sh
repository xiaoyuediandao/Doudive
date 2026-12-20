#!/bin/bash
# Build a local-only AppKit test window without installing or launching it.
set -euo pipefail
cd "$(dirname "$0")/../.."
app="$PWD/target/volatile-panel/SampleBench.app"
identity=$(python3 -B scripts/local_signing.py identity /Applications/Doudive.app Doudive.app build/Doudive.app)
[[ "$identity" =~ ^[A-F0-9]{40}$ ]]
mkdir -p "$app/Contents/MacOS"
clang -fobjc-arc -Wall -Wextra -Werror -Wno-unused-parameter -Wno-deprecated-declarations \
    -framework Cocoa scripts/check/volatile_panel.m -o "$app/Contents/MacOS/SampleBench"
cat >"$app/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>com.doudive.check.SampleBench</string>
<key>CFBundleName</key><string>SampleBench</string>
<key>CFBundleExecutable</key><string>SampleBench</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleVersion</key><string>1</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
codesign --force --sign "$identity" --timestamp=none "$app"
codesign --verify --deep --strict "$app"
echo "$app"
