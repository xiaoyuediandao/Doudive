#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
cache="$PWD/target/distribution"
export DOUDIVE_SPARKLE_DIR="$cache/sparkle" MACOSX_DEPLOYMENT_TARGET=14.0
export CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$PWD=/src/Doudive"$'\x1f'"--remap-path-prefix=$HOME=/build"
cargo build --release --locked --target aarch64-apple-darwin --target x86_64-apple-darwin \
    --bin doudive -p doudive-app
"$cache/venv/bin/python" scripts/release/bundle.py
swift scripts/release/background.swift "$cache" "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' assets/Info.plist)"
