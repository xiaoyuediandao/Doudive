#!/bin/bash
# Only a local test host. No framework, code or resources from either client.
set -eu
umask 077
cd "$(dirname "$0")/../../.."
app="$PWD/target/paired/Workbench.app"
mkdir -p "$app/Contents/MacOS"
clang -Werror -fobjc-arc -O2 -mmacosx-version-min=14.0 -Wno-deprecated-declarations \
    -framework AppKit -framework WebKit scripts/check/paired/display.m -o "$app/Contents/MacOS/lab"
cat > "$app/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>local.desktop.paired-lab</string>
<key>CFBundleExecutable</key><string>lab</string>
<key>CFBundleName</key><string>Workbench</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>NSAppTransportSecurity</key><dict><key>NSAllowsArbitraryLoads</key><false/></dict>
</dict></plist>
PLIST
codesign --force --sign - "$app"
codesign --verify --strict "$app"
