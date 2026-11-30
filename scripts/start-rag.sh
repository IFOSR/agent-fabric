#!/usr/bin/env bash
# Start the offline RAG service (domain-agnostic). Corpus bindings come from
# each scenario's rag-profile.yaml; this script only wires the endpoint.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
RAG_DIR="$ROOT/services/rag"
VENV="$RAG_DIR/.venv"
PORT="${AF_RAG_PORT:-8910}"
PROFILES="${AF_RAG_PROFILES:-$ROOT/packages/photovoltaic-credit/rag-profile.yaml}"
DB="${AF_RAG_DB:-$ROOT/var-rust/rag/lancedb}"

if [[ ! -x "$VENV/bin/python" ]]; then
  echo "未找到 $VENV；请先运行 scripts/ingest-pv-rag.sh 或手动创建虚拟环境。" >&2
  exit 1
fi

export AF_RAG_PROFILES="$PROFILES"
export AF_RAG_DB="$DB"
export AF_RAG_HOST="${AF_RAG_HOST:-127.0.0.1}"
export AF_RAG_PORT="$PORT"

echo "启动本地 RAG 服务：http://$AF_RAG_HOST:$PORT"
echo "  profiles: $AF_RAG_PROFILES"
echo "  db:       $AF_RAG_DB"
cd "$RAG_DIR"
exec "$VENV/bin/python" server.py
