#!/usr/bin/env bash
# One-command E2E harness for the Rust rewrite.
#
#   ./rust/e2e/run_all.sh
#
# Starts two isolated AF servers (research + legacy governance scenario),
# runs browser/API/governance tests, restarts the research server and verifies
# persistence, then prints a compact summary.
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
RUST_DIR="$ROOT/rust"
E2E_DIR="$RUST_DIR/e2e"
PORT_RESEARCH="${AF_RESEARCH_PORT:-8921}"
PORT_LEGACY="${AF_LEGACY_PORT:-8922}"
PORT_SCENARIO="${AF_SCENARIO_PORT:-8923}"
DATA_RESEARCH="$(mktemp -d /tmp/af-rust-e2e-research.XXXXXX)"
DATA_LEGACY="$(mktemp -d /tmp/af-rust-e2e-legacy.XXXXXX)"
DATA_SCENARIO="$(mktemp -d /tmp/af-rust-e2e-scenario.XXXXXX)"
NO_SCENARIO_DIR="/tmp/af-e2e-no-scenario-$$"
LOG_DIR="$E2E_DIR/logs"
mkdir -p "$LOG_DIR"
PID_RESEARCH=""
PID_LEGACY=""
PID_SCENARIO=""
cleanup() {
  [ -n "$PID_RESEARCH" ] && kill "$PID_RESEARCH" 2>/dev/null
  [ -n "$PID_LEGACY" ] && kill "$PID_LEGACY" 2>/dev/null
  [ -n "$PID_SCENARIO" ] && kill "$PID_SCENARIO" 2>/dev/null
  wait 2>/dev/null
}
trap cleanup EXIT

kill_port() {
  local port="$1"
  local pids
  pids=$(lsof -tiTCP:"$port" -sTCP:LISTEN 2>/dev/null || true)
  if [ -n "$pids" ]; then
    echo "== stopping stale listener on :$port ($pids)"
    kill $pids 2>/dev/null || true
    for _ in $(seq 1 40); do
      lsof -tiTCP:"$port" -sTCP:LISTEN >/dev/null 2>&1 || return 0
      sleep 0.25
    done
  fi
}

echo "== build Rust server"
(cd "$RUST_DIR" && cargo build) || exit 1

start_research() {
  kill_port "$PORT_RESEARCH"
  (cd "$RUST_DIR" && AF_PI_MODE=simulated exec ./target/debug/af-server --data-dir "$DATA_RESEARCH" --port "$PORT_RESEARCH") \
    > "$LOG_DIR/research-server.log" 2>&1 &
  PID_RESEARCH=$!
  for _ in $(seq 1 80); do
    curl -sf "http://127.0.0.1:$PORT_RESEARCH/api/health" >/dev/null && return 0
    sleep 0.25
  done
  echo "research server failed to start"; tail -30 "$LOG_DIR/research-server.log"; return 1
}
start_legacy() {
  kill_port "$PORT_LEGACY"
  (cd "$RUST_DIR" && AF_PI_MODE=simulated AF_SCENARIO_DIR="$ROOT/scenarios/bank-credit" \
    exec ./target/debug/af-server --data-dir "$DATA_LEGACY" --port "$PORT_LEGACY") \
    > "$LOG_DIR/legacy-server.log" 2>&1 &
  PID_LEGACY=$!
  for _ in $(seq 1 80); do
    curl -sf "http://127.0.0.1:$PORT_LEGACY/api/health" >/dev/null && return 0
    sleep 0.25
  done
  echo "legacy server failed to start"; tail -30 "$LOG_DIR/legacy-server.log"; return 1
}

start_scenario() {
  kill_port "$PORT_SCENARIO"
  rm -rf "$NO_SCENARIO_DIR"
  (cd "$RUST_DIR" && AF_PI_MODE=simulated AF_SCENARIO_DIR="$NO_SCENARIO_DIR" \
    exec ./target/debug/af-server --data-dir "$DATA_SCENARIO" --port "$PORT_SCENARIO") \
    > "$LOG_DIR/scenario-server.log" 2>&1 &
  PID_SCENARIO=$!
  for _ in $(seq 1 80); do
    curl -sf "http://127.0.0.1:$PORT_SCENARIO/api/health" >/dev/null && return 0
    sleep 0.25
  done
  echo "scenario server failed to start"; tail -30 "$LOG_DIR/scenario-server.log"; return 1
}

start_research || exit 1
start_legacy || exit 1
start_scenario || exit 1

echo
echo "== browser E2E (research scenario)"
AF_BASE_URL="http://127.0.0.1:$PORT_RESEARCH" AF_E2E_OUT="$E2E_DIR/screenshots" \
  node "$E2E_DIR/browser_test.mjs" 2>&1 | tee "$LOG_DIR/browser.log"
BROWSER_RC=${PIPESTATUS[0]}

echo
echo "== API / SSE E2E (research scenario)"
AF_BASE_URL="http://127.0.0.1:$PORT_RESEARCH" "$E2E_DIR/api_test.sh" 2>&1 | tee "$LOG_DIR/api.log"
API_RC=${PIPESTATUS[0]}

echo
echo "== no-material / no-unrelated-target E2E (research scenario)"
AF_BASE_URL="http://127.0.0.1:$PORT_RESEARCH" "$E2E_DIR/no_material_test.sh" 2>&1 | tee "$LOG_DIR/no-material.log"
NO_MATERIAL_RC=${PIPESTATUS[0]}

echo
echo "== public web research E2E (research scenario)"
AF_BASE_URL="http://127.0.0.1:$PORT_RESEARCH" "$E2E_DIR/web_research_test.sh" 2>&1 | tee "$LOG_DIR/web-research.log"
WEB_RC=${PIPESTATUS[0]}

echo
echo "== scenario workspace E2E (uninitialized data dir)"
AF_BASE_URL="http://127.0.0.1:$PORT_SCENARIO" AF_E2E_OUT="$E2E_DIR/screenshots" \
  node "$E2E_DIR/scenario_workspace_test.mjs" 2>&1 | tee "$LOG_DIR/scenario.log"
SCENARIO_RC=${PIPESTATUS[0]}

echo
echo "== scenario workspace persistence after restart"
SCN_USER=$(jq -r '.username // empty' "$E2E_DIR/screenshots/scenario-results.json" 2>/dev/null)
kill "$PID_SCENARIO" 2>/dev/null
wait "$PID_SCENARIO" 2>/dev/null
start_scenario || exit 1
SCN_COOKIE="$(mktemp)"
curl -s -c "$SCN_COOKIE" -X POST "http://127.0.0.1:$PORT_SCENARIO/api/session/login" \
  -H 'content-type: application/json' -d "{\"username\":\"$SCN_USER\",\"password\":\"scenario-password\"}" >/dev/null
SCN_STATE=$(curl -s -b "$SCN_COOKIE" "http://127.0.0.1:$PORT_SCENARIO/api/scenario")
SCN_REV=$(echo "$SCN_STATE" | jq -r '.workspace.activeRevisionId // empty' 2>/dev/null)
SCN_MSGS=$(echo "$SCN_STATE" | jq -r '.messages|length' 2>/dev/null)
SCN_SKILLS=$(echo "$SCN_STATE" | jq -r '.extensions|map(select(.kind=="skill"))|length' 2>/dev/null)
if [ -n "$SCN_REV" ] && [ "${SCN_MSGS:-0}" -ge 2 ] && [ "${SCN_SKILLS:-0}" -ge 1 ]; then
  echo "PASS  scenario workspace restart persistence — rev=$SCN_REV messages=$SCN_MSGS skills=$SCN_SKILLS"
else
  echo "FAIL  scenario workspace restart persistence — rev=$SCN_REV messages=$SCN_MSGS skills=$SCN_SKILLS"
  SCENARIO_RC=1
fi
rm -f "$SCN_COOKIE"

echo
echo "== real-runtime prompt assembly (isolated fake Pi runtime)"
AF_REAL_PROMPT_PORT="${AF_REAL_PROMPT_PORT:-8924}" "$E2E_DIR/real_prompt_test.sh" 2>&1 | tee "$LOG_DIR/real-prompt.log"
REAL_RC=${PIPESTATUS[0]}

echo
echo "== model verification / readiness E2E (research scenario)"
AF_BASE_URL="http://127.0.0.1:$PORT_RESEARCH" "$E2E_DIR/model_verify_test.sh" 2>&1 | tee "$LOG_DIR/model-verify.log"
MODEL_RC=${PIPESTATUS[0]}

echo
echo "== governance E2E (legacy bank-credit scenario)"
AF_BASE_URL="http://127.0.0.1:$PORT_LEGACY" "$E2E_DIR/legacy_scenario_test.sh" 2>&1 | tee "$LOG_DIR/legacy.log"
LEGACY_RC=${PIPESTATUS[0]}

echo
echo "== persistence after restart"
TASK_ID=$(jq -r '.taskId // empty' "$E2E_DIR/screenshots/browser-results.json" 2>/dev/null)
kill "$PID_RESEARCH" 2>/dev/null
wait "$PID_RESEARCH" 2>/dev/null
start_research || exit 1
PERSIST_RC=1
if [ -n "$TASK_ID" ]; then
  COOKIE="$(mktemp)"
  curl -s -c "$COOKIE" -X POST "http://127.0.0.1:$PORT_RESEARCH/api/session/login" \
    -H 'content-type: application/json' -d '{"username":"e2e_user","password":"e2e-password"}' >/dev/null
  SNAP=$(curl -s -b "$COOKIE" "http://127.0.0.1:$PORT_RESEARCH/api/tasks/$TASK_ID")
  STATUS=$(echo "$SNAP" | jq -r '.task.status' 2>/dev/null)
  RID=$(echo "$SNAP" | jq -r '.artifacts[]|select(.kind=="report")|.versions[-1].id' 2>/dev/null | head -1)
  HTTP=$(curl -s -o /dev/null -w '%{http_code}' -b "$COOKIE" "http://127.0.0.1:$PORT_RESEARCH/api/tasks/$TASK_ID/artifacts/$RID")
  EVENTS=$(curl -s -b "$COOKIE" "http://127.0.0.1:$PORT_RESEARCH/api/tasks/$TASK_ID/audit?limit=1000" | jq -r '.events|length' 2>/dev/null)
  if [ "$STATUS" = "DELIVERED" ] && [ "$HTTP" = "200" ] && [ "${EVENTS:-0}" -gt 50 ]; then
    echo "PASS  restart persistence — status=$STATUS report=HTTP$HTTP audit=$EVENTS"
    PERSIST_RC=0
  else
    echo "FAIL  restart persistence — status=$STATUS report=HTTP$HTTP audit=$EVENTS"
  fi
  rm -f "$COOKIE"
else
  echo "FAIL  restart persistence — no task id from browser run"
fi

echo
echo "================ AF Rust E2E summary ================"
printf 'browser   : %s\n' "$([ "$BROWSER_RC" = "0" ] && echo PASS || echo FAIL)"
printf 'api/sse   : %s\n' "$([ "$API_RC" = "0" ] && echo PASS || echo FAIL)"
printf 'no-material: %s\n' "$([ "$NO_MATERIAL_RC" = "0" ] && echo PASS || echo FAIL)"
printf 'web-search : %s\n' "$([ "$WEB_RC" = "0" ] && echo PASS || echo FAIL)"
printf 'scenario  : %s\n' "$([ "$SCENARIO_RC" = "0" ] && echo PASS || echo FAIL)"
printf 'real-prompt: %s\n' "$([ "$REAL_RC" = "0" ] && echo PASS || echo FAIL)"
printf 'model      : %s\n' "$([ "$MODEL_RC" = "0" ] && echo PASS || echo FAIL)"
printf 'governance: %s\n' "$([ "$LEGACY_RC" = "0" ] && echo PASS || echo FAIL)"
printf 'persistence: %s\n' "$([ "$PERSIST_RC" = "0" ] && echo PASS || echo FAIL)"
echo "logs      : $LOG_DIR"
echo "screenshots: $E2E_DIR/screenshots"
echo "===================================================="
[ "$BROWSER_RC" = "0" ] && [ "$API_RC" = "0" ] && [ "$NO_MATERIAL_RC" = "0" ] && [ "$WEB_RC" = "0" ] && [ "$SCENARIO_RC" = "0" ] && [ "$MODEL_RC" = "0" ] && [ "$REAL_RC" = "0" ] && [ "$LEGACY_RC" = "0" ] && [ "$PERSIST_RC" = "0" ]
