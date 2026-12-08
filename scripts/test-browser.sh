#!/usr/bin/env bash
# Core browser regressions against a freshly started AF server.
#
#   ./scripts/test-browser.sh
#
# Requires a built workbench (`pnpm build`), a debug server build, Chrome
# (AF_CHROME) and playwright-core resolvable from rust/e2e.
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
PORT="${AF_BROWSER_PORT:-8931}"
DATA="$(mktemp -d "${TMPDIR:-/tmp}/af-browser.XXXXXX")"
BASE="http://127.0.0.1:$PORT"
LOG_DIR="${AF_E2E_OUT_DIR:-$ROOT/rust/e2e/logs}"
mkdir -p "$LOG_DIR"

if [ ! -x "$ROOT/rust/target/debug/af-server" ]; then
  echo "build the server first: cargo build --manifest-path rust/Cargo.toml" >&2
  exit 1
fi
if [ ! -f "$ROOT/apps/workbench/dist/index.html" ]; then
  echo "build the workbench first: pnpm build" >&2
  exit 1
fi

(cd "$ROOT/rust" && ./target/debug/af-server --data-dir "$DATA" --port "$PORT") \
  > "$LOG_DIR/browser-server.log" 2>&1 &
SERVER_PID=$!
trap 'kill "$SERVER_PID" 2>/dev/null; rm -rf "$DATA"' EXIT

for _ in $(seq 1 80); do
  curl -sf "$BASE/api/health" >/dev/null && break
  sleep 0.25
done
if ! curl -sf "$BASE/api/health" >/dev/null; then
  echo "server did not become healthy; see $LOG_DIR/browser-server.log" >&2
  exit 1
fi

export AF_BASE_URL="$BASE"
export AF_PLAYWRIGHT_MODULE="${AF_PLAYWRIGHT_MODULE:-$ROOT/rust/e2e/node_modules/playwright-core}"

SCRIPTS=(
  work_graph_browser_check.mjs
  delivery_workspace_browser_check.mjs
  audit_workspace_browser_check.mjs
  report_confirmation_browser_check.mjs
)

FAIL=0
for script in "${SCRIPTS[@]}"; do
  echo "== $script"
  if node "$ROOT/rust/e2e/$script" 2>&1 | tee "$LOG_DIR/$script.log"; then
    echo "PASS $script"
  else
    echo "FAIL $script"
    FAIL=1
  fi
done
exit "$FAIL"
