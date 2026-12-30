#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
cache="$PWD/target/distribution"
# The Intel runner defaults to an older SDK. Select Xcode for this build
# only, without changing the host's xcode-select setting.
sdk=$(xcrun --sdk macosx --show-sdk-version)
if [[ "${GITHUB_ACTIONS:-}" == true && "${sdk%%.*}" -lt 26 ]]; then
    export DEVELOPER_DIR=/Applications/Xcode_26.3.app/Contents/Developer
    sdk=$(xcrun --sdk macosx --show-sdk-version)
    [[ "${sdk%%.*}" -ge 26 ]] || { echo "Publishing requires macOS SDK 26 or newer" >&2; exit 1; }
fi
echo "Building Doudive with macOS SDK $sdk"
export DOUDIVE_SPARKLE_DIR="$cache/sparkle" MACOSX_DEPLOYMENT_TARGET=14.0
export CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$PWD=/src/Doudive"$'\x1f'"--remap-path-prefix=$HOME=/build"
cargo build --release --locked --target aarch64-apple-darwin --target x86_64-apple-darwin \
    --bin doudive -p doudive-app
# build.rs deliberately falls back on older SDKs. Catch an unintended
# fallback in the linked arm64 executable before packaging either app.
if [[ "${sdk%%.*}" -ge 26 ]]; then
    xcrun nm -u target/aarch64-apple-darwin/release/doudive | xcrun swift-demangle > "$cache/arm64-imports.txt"
    for api in SpeechAnalyzer DictationTranscriber SpeechTranscriber; do
        grep -Fq "Speech.$api" "$cache/arm64-imports.txt" || { echo "Missing arm64 Speech.$api" >&2; exit 1; }
    done
    echo "Verified arm64 on-device speech imports"
fi
"$cache/venv/bin/python" scripts/release/bundle.py
swift scripts/release/background.swift "$cache" "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' assets/Info.plist)"
