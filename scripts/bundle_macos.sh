#!/usr/bin/env bash
set -euo pipefail
ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT_DIR"
installed="/Applications/Doudive.app"
SIGN_ID="$(python3 -B scripts/local_signing.py identity "$installed" "$ROOT_DIR/Doudive.app")"
# Use the same path redaction as the distribution build. Keep explicit
# toolchain flags supplied by callers intact.
if [[ -z "${CARGO_ENCODED_RUSTFLAGS:-}" && -z "${RUSTFLAGS:-}" ]]; then
    export CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$PWD=/src/Doudive"$'\x1f'"--remap-path-prefix=$HOME=/build"
fi
target_dir="${CARGO_TARGET_DIR:-$ROOT_DIR/target}"
echo "Building Doudive…"
cargo build --locked --release --bin doudive -p doudive-app
STAGE="$(mktemp -d "$ROOT_DIR/.doudive-stage.XXXXXXXX")"
APP="$STAGE/Doudive.app"
cleanup_stage() {
    if [[ -d "$STAGE/previous.app" && ! -e "$ROOT_DIR/Doudive.app" ]]; then
        mv "$STAGE/previous.app" "$ROOT_DIR/Doudive.app"
    fi
    rm -rf "$STAGE"
}
trap cleanup_stage EXIT
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$target_dir/release/doudive" "$APP/Contents/MacOS/doudive"
cp "$ROOT_DIR/assets/Info.plist" "$APP/Contents/Info.plist"
cp "$ROOT_DIR/assets/AppIcon.icns" "$APP/Contents/Resources/AppIcon.icns"
cp "$ROOT_DIR/LICENSE" "$APP/Contents/Resources/LICENSE"
codesign --force --sign "$SIGN_ID" --timestamp=none "$APP"
codesign --verify --strict --deep "$APP"
for previous in "$installed" "$ROOT_DIR/Doudive.app"; do
    if [[ -e "$previous" ]]; then
        python3 -B scripts/local_signing.py verify "$APP" "$previous" --allow-ad-hoc-migration
    fi
done
if [[ -d "$ROOT_DIR/Doudive.app" ]]; then mv "$ROOT_DIR/Doudive.app" "$STAGE/previous.app"; fi
mv "$APP" "$ROOT_DIR/Doudive.app"
echo "Verified $ROOT_DIR/Doudive.app ($(du -sh "$ROOT_DIR/Doudive.app" | awk '{print $1}'))"
