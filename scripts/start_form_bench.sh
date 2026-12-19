#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
PORT="${1:-18920}"
URL="http://127.0.0.1:${PORT}/"

echo "🚀 FormBench 真实企业复杂填报评测平台启动中..."
echo "   目录: ${ROOT}/bench-web"
echo "   地址: ${URL}"
echo "   提示: 按 Ctrl+C 停止服务"

(sleep 0.5 && open "${URL}" 2>/dev/null || true) &
exec python3 -m http.server "${PORT}" --bind 127.0.0.1 --directory "${ROOT}/bench-web"
