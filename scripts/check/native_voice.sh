#!/bin/bash
# Device-only Mandarin replay. No real microphone, AX events or billed endpoint.
set -euo pipefail
umask 077
cd "$(dirname "$0")/../.."
rounds="${DOUDIVE_CHECK_ROUNDS:-1}"
if [[ ! "$rounds" =~ ^([1-9]|[12][0-9]|30)$ ]]; then
    echo "DOUDIVE_CHECK_ROUNDS must be an integer from 1 to 30" >&2
    exit 2
fi
directory="$(mktemp -d "${TMPDIR:-/tmp}/doudive-native-voice.XXXXXXXX")"
trap 'rm -rf "$directory"' EXIT
# CFBundle enumerates the entire executable directory. Run the same binary
# outside target/debug/deps to avoid charging that scan to the first word.
test_binary="$(cargo test --locked -p doudive-agent --lib --no-run --message-format=json-render-diagnostics |
    python3 -c 'import sys,json
for item in map(json.loads,sys.stdin):
    if item.get("executable") and item["target"]["name"]=="doudive_agent":
        print(item["executable"])')"
cp -c "$test_binary" "$directory/check" 2>/dev/null || cp "$test_binary" "$directory/check"
for ((run = 1; run <= rounds; run++)); do
    printf '\nVoice replay %d/%d\n' "$run" "$rounds"
    DOUDIVE_TEST_LOCAL_VOICE=1 "$directory/check" '::device_' \
        --ignored --test-threads=1 --nocapture
done
