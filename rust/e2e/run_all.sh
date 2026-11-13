#!/usr/bin/env bash
# One-command E2E harness for the Rust rewrite.
#
#   ./rust/e2e/run_all.sh
#
# The deterministic simulation engine was removed, so this harness only runs the
# real-path regressions: prompt assembly with a controlled fake `pi`, and model
# readiness verification against a mock endpoint.
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
RUST_DIR="$ROOT/rust"
E2E_DIR="$RUST_DIR/e2e"
LOG_DIR="$E2E_DIR/logs"
mkdir -p "$LOG_DIR"

echo "== build Rust server"
(cd "$RUST_DIR" && cargo build) || exit 1

AF_REAL_PROMPT_PORT="${AF_REAL_PROMPT_PORT:-8924}" "$E2E_DIR/real_prompt_test.sh" 2>&1 | tee "$LOG_DIR/real-prompt.log"
REAL_PROMPT_RC=${PIPESTATUS[0]}

# Model readiness needs a running server with an empty workspace.
PORT="${AF_MODEL_VERIFY_PORT:-8921}"
DATA="$(mktemp -d /tmp/af-e2e-model.XXXXXX)"
NO_SCENARIO="/tmp/af-e2e-no-scenario-$$"
(cd "$RUST_DIR" && AF_SCENARIO_DIR="$NO_SCENARIO" exec ./target/debug/af-server --data-dir "$DATA" --port "$PORT") \
  > "$LOG_DIR/model-server.log" 2>&1 &
SERVER_PID=$!
trap 'kill "$SERVER_PID" 2>/dev/null' EXIT
for _ in $(seq 1 80); do
  curl -sf "http://127.0.0.1:$PORT/api/health" >/dev/null && break
  sleep 0.25
done
AF_BASE_URL="http://127.0.0.1:$PORT" "$E2E_DIR/model_verify_test.sh" 2>&1 | tee "$LOG_DIR/model-verify.log"
MODEL_RC=${PIPESTATUS[0]}
kill "$SERVER_PID" 2>/dev/null

echo
echo "== summary"
printf 'real_prompt_test      %s\n' "$([ "$REAL_PROMPT_RC" -eq 0 ] && echo PASS || echo FAIL)"
printf 'model_verify_test     %s\n' "$([ "$MODEL_RC" -eq 0 ] && echo PASS || echo FAIL)"
[ "$REAL_PROMPT_RC" -eq 0 ] && [ "$MODEL_RC" -eq 0 ]
