#!/usr/bin/env bash
set -euo pipefail
ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT_DIR"
echo "Building Doudive…"
cargo build --locked --release --bin doudive -p doudive-app
STAGE="$(mktemp -d "$ROOT_DIR/target/doudive-stage.XXXXXXXX")"
APP="$STAGE/Doudive.app"
cleanup_stage() {
    if [[ -d "$STAGE/previous.app" && ! -e "$ROOT_DIR/Doudive.app" ]]; then
        mv "$STAGE/previous.app" "$ROOT_DIR/Doudive.app"
    fi
    rm -rf "$STAGE"
}
trap cleanup_stage EXIT
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$ROOT_DIR/target/release/doudive" "$APP/Contents/MacOS/doudive"
cp "$ROOT_DIR/assets/Info.plist" "$APP/Contents/Info.plist"
cp "$ROOT_DIR/assets/AppIcon.icns" "$APP/Contents/Resources/AppIcon.icns"
cp "$ROOT_DIR/LICENSE" "$APP/Contents/Resources/LICENSE"
SIGN_ID="${DOUDIVE_SIGN_IDENTITY:-}"
if [[ -z "$SIGN_ID" ]]; then
    SIGN_ID="$(security find-identity -v -p codesigning 2>/dev/null | awk -F'"' '/Apple Development|Developer ID Application/{print $2; exit}')"
fi
if [[ -z "$SIGN_ID" ]]; then
    echo "No signing identity. Using ad hoc signing, macOS may ask for permissions again."
    SIGN_ID="-"
fi
codesign --force --sign "$SIGN_ID" "$APP"
codesign --verify --strict --deep "$APP"
if [[ -d "$ROOT_DIR/Doudive.app" ]]; then mv "$ROOT_DIR/Doudive.app" "$STAGE/previous.app"; fi
mv "$APP" "$ROOT_DIR/Doudive.app"
echo "Verified $ROOT_DIR/Doudive.app ($(du -sh "$ROOT_DIR/Doudive.app" | awk '{print $1}'))"
