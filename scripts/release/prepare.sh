#!/usr/bin/env bash
# Run from a clean checkout on macOS. No private API credentials are needed.
set -euo pipefail
cd "$(dirname "$0")/../.."
cache="$PWD/target/distribution"
mkdir -p "$cache"
sdk=2.11.0
digest=34940e60a4f8a0b1c3bcbb8a6ecc15a0708b55d0b667e9a3bfc732df354bb89e
archive="Sparkle-$sdk.tar.xz"
if [[ ! -e "$cache/$archive" ]]; then
    curl -fLsS --retry 4 --proto '=https' --proto-redir '=https' \
        "https://github.com/sparkle-project/Sparkle/releases/download/$sdk/$archive" \
        -o "$cache/$archive.part"
    mv "$cache/$archive.part" "$cache/$archive"
fi
(cd "$cache" && echo "$digest  $archive" | shasum -a 256 -c -)
mkdir -p "$cache/sparkle"
tar -xJf "$cache/$archive" -C "$cache/sparkle"
python3 -m venv "$cache/venv"
"$cache/venv/bin/python" -m pip install --disable-pip-version-check --require-hashes \
    -r scripts/release/requirements.txt
rustup target add aarch64-apple-darwin x86_64-apple-darwin
