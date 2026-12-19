#!/bin/bash
set -euo pipefail
umask 077
cd "$(dirname "$0")/../.."
directory="$(mktemp -d "${TMPDIR:-/tmp}/doudive-hearing.XXXXXXXX")"
trap 'rm -rf "$directory"' EXIT
if [[ "${1:-}" == --edges ]]; then
    shift
    cargo run -q --locked -p doudive-agent --example hearing_edges -- "$directory" "$@"
    exit
fi
cargo run -q --locked -p doudive-ark --example check_hearing -- "$directory" "$@"
