#!/usr/bin/env bash
# Only use Apple credentials on a disposable GitHub-hosted macOS runner.
set -euo pipefail
cd "$(dirname "$0")/../.."
if [[ -z "${DEVELOPER_ID_P12_BASE64:-}${DEVELOPER_ID_PASSWORD:-}${APPLE_P8_BASE64:-}${APPLE_KEY_ID:-}${APPLE_ISSUER_ID:-}" ]]; then
    if [[ "${REQUIRE_NOTARIZATION:-false}" == true ]]; then
        echo "Apple notarization is required for this release." >&2
        exit 1
    fi
    scripts/release/package.sh
    if [[ -n "${GITHUB_OUTPUT:-}" ]]; then echo "notarized=false" >> "$GITHUB_OUTPUT"; fi
    exit 0
fi
[[ "$GITHUB_ACTIONS" == true && "$RUNNER_ENVIRONMENT" == github-hosted ]] || exit 1
: "${DEVELOPER_ID_P12_BASE64:?}" "${DEVELOPER_ID_PASSWORD:?}"
: "${APPLE_P8_BASE64:?}" "${APPLE_KEY_ID:?}" "${APPLE_ISSUER_ID:?}"
umask 077
tmp=$(mktemp -d "$RUNNER_TEMP/doudive-sign.XXXXXXXX")
keychain="$tmp/release.keychain-db"
p12="$tmp/identity.p12"
p8="$tmp/notary.p8"
old=()
while IFS= read -r kc; do old+=("$kc"); done < <(security list-keychains -d user | sed -E 's/^[[:space:]]*"//;s/"$//')
cleanup() {
    security list-keychains -d user -s "${old[@]}" || true
    security delete-keychain "$keychain" || true
    for f in "$p8" "$p12"; do if [[ -e "$f" ]]; then unlink "$f"; fi; done
    rmdir "$tmp" || true
}
trap cleanup EXIT
printf %s "$DEVELOPER_ID_P12_BASE64" | base64 -D >"$p12"
printf %s "$APPLE_P8_BASE64" | base64 -D >"$p8"
unset DEVELOPER_ID_P12_BASE64 APPLE_P8_BASE64
password=$(openssl rand -hex 24)
security create-keychain -p "$password" "$keychain"
security set-keychain-settings -lut 3600 "$keychain"
security unlock-keychain -p "$password" "$keychain"
security import "$p12" -k "$keychain" -P "$DEVELOPER_ID_PASSWORD" -T /usr/bin/codesign >/dev/null
unlink "$p12"
unset DEVELOPER_ID_PASSWORD
security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$password" "$keychain" >/dev/null
security list-keychains -d user -s "$keychain" "${old[@]}"
identity=$(security find-identity -v -p codesigning "$keychain" | awk '/Developer ID Application:/{print $2}')
[[ "$identity" =~ ^[0-9A-Fa-f]{40}$ ]] || { echo "Expected one Developer ID Application identity"; exit 1; }
DEVELOPER_ID="$identity" scripts/release/package.sh
for arch in arm64 x86_64; do
    dmg="dist/Doudive-${GITHUB_REF_NAME#v}-$arch.dmg"
    xcrun notarytool submit "$dmg" --key "$p8" --key-id "$APPLE_KEY_ID" --issuer "$APPLE_ISSUER_ID" --wait --timeout 25m
    xcrun stapler staple "$dmg"
    xcrun stapler validate "$dmg"
    spctl --assess --type open --context context:primary-signature "$dmg"
done
echo "notarized=true" >> "$GITHUB_OUTPUT"
