#!/usr/bin/env bash
# One-shot offline ingestion for the photovoltaic credit corpus.
# Domain-agnostic ingester + domain-provided rag-profile.yaml.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
RAG_DIR="$ROOT/services/rag"
VENV="$RAG_DIR/.venv"
PROFILE="${1:-$ROOT/packages/photovoltaic-credit/rag-profile.yaml}"
DB="${AF_RAG_DB:-$ROOT/var-rust/rag/lancedb}"

if [[ ! -x "$VENV/bin/python" ]]; then
  echo "==> 创建虚拟环境并安装依赖"
  cd "$RAG_DIR"
  uv venv --python 3.12 "$VENV"
  uv pip install --python "$VENV/bin/python" \
    lancedb fastembed jieba fastapi uvicorn pyyaml \
    beautifulsoup4 markdownify openpyxl pypdf
fi

cd "$RAG_DIR"
echo "==> 灌库: profile=$PROFILE db=$DB"
exec "$VENV/bin/python" ingest.py --profile "$PROFILE" --db "$DB" --rebuild
