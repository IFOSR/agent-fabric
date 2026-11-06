#!/usr/bin/env bash
# Real-runtime prompt assembly regression.
#
# Starts AF in real Pi mode with a controlled fake `pi` executable. The fake
# runtime records the CLI arguments and system prompt, proving that business
# executions consume the task-bound effective definition (prompt, role catalog,
# Skill body, delivery template, model binding) rather than global settings.
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
TMP="$(mktemp -d /tmp/af-real-prompt.XXXXXX)"
PORT="${AF_REAL_PROMPT_PORT:-8924}"
BASE="http://127.0.0.1:$PORT"
COOKIE="$TMP/cookie.txt"
PASS=0
FAIL=0
pass() { echo "PASS  $1${2:+ — $2}"; PASS=$((PASS+1)); }
fail() { echo "FAIL  $1 — $2"; FAIL=$((FAIL+1)); }
jqr() { jq -r "$1" 2>/dev/null; }

cat > "$TMP/fake-pi" <<SH
#!/bin/sh
if [ "\$1" = "--version" ]; then echo "fake-pi 1.0"; exit 0; fi
echo "\$@" > "$TMP/args.txt"
prev=""
for a in "\$@"; do
  if [ "\$prev" = "--append-system-prompt" ]; then cp "\$a" "$TMP/system.md"; fi
  prev="\$a"
done
printf '%s\n' '{"type":"message_start","message":{"id":"fake-msg"}}'
printf '%s\n' '{"type":"message_update","assistantMessageEvent":{"type":"thinking_delta","delta":"先确认口径"}}'
printf '%s\n' '{"type":"message_update","assistantMessageEvent":{"type":"thinking_end","content":"先确认口径。"}}'
printf '%s\n' '{"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"正在"}}'
sleep 0.2
printf '%s\n' '{"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"生成草稿"}}'
printf '%s\n' '{"type":"message_end","message":{"role":"assistant","content":[{"type":"thinking","thinking":"先确认口径。"},{"type":"text","text":"正在生成草稿"}],"usage":{}}}'
printf '%s\n' '{"type":"agent_settled"}'
sleep 0.2
exit 0
SH
chmod +x "$TMP/fake-pi"

cat > "$TMP/af.yaml" <<YAML
projectId: af-real-prompt
dataDir: $TMP/data
http:
  host: 127.0.0.1
  port: $PORT
auth:
  allowDevLogin: true
  sessionSecret: real-prompt-test
users:
  - id: user_manager
    name: 场景管理员
    permissions: [task:create, settings:manage]
policies:
  grantCreatorPermissions: [view, operate, answer, approve, stop, audit, export]
  roleTools:
    main: [af.plan, af.delegate, af.review_result, af.report_render, af.ask_user, af.context_read, af.progress, af.material_list, af.material_read, af.submit_result, af.skill_read, af.plugin_call]
    compliance: [af.context_read, af.material_list, af.material_read, af.ask_user, af.progress, af.submit_result, af.skill_read, af.plugin_call]
scenario:
  dir: $TMP/missing
model:
  profiles:
    test-model:
      provider: mock
      name: mock-1
pi:
  mode: real
  command: $TMP/fake-pi
  extensionPath: rust/pi-extension/af-extension.cjs
YAML

cleanup() { [ -n "${PID:-}" ] && kill "$PID" 2>/dev/null; wait 2>/dev/null; }
trap cleanup EXIT
kill $(lsof -tiTCP:"$PORT" -sTCP:LISTEN 2>/dev/null) 2>/dev/null
(cd "$ROOT/rust" && ./target/debug/af-server --config "$TMP/af.yaml" > "$TMP/server.log" 2>&1) &
PID=$!
for _ in $(seq 1 80); do
  curl -sf "$BASE/api/health" >/dev/null && break
  sleep 0.25
done

echo "== Real-runtime prompt assembly on $BASE"
curl -s -c "$COOKIE" -X POST "$BASE/api/session/login" -H 'content-type: application/json' \
  -d '{"userId":"user_manager"}' >/dev/null

printf '# 条款逐条核对\n\n1. 提取强制条款。\n2. 逐条核对响应。\n' > "$TMP/SKILL.md"
curl -s -b "$COOKIE" -F "file=@$TMP/SKILL.md;type=text/markdown" -F "id=clause-check" \
  "$BASE/api/scenario/extensions" >/dev/null

D=$(curl -s -b "$COOKIE" -X POST "$BASE/api/scenario/drafts")
DID=$(echo "$D" | jqr '.id')
PATCH=$(cat <<'JSON'
{"baseSeq":1,"manual":true,"patch":{
  "business":{"name":"设备投标响应","goal":"根据招标文件生成技术与商务响应","deliverables":"Markdown 初稿","outOfScope":"报价以任务材料为准"},
  "roles":{
    "main":{"name":"主 Agent","description":"组织分工与验收","whenToUse":"所有任务","prompt":"你是投标主 Agent。","tools":["af.plan","af.delegate","af.review_result","af.report_render","af.ask_user","af.context_read","af.progress","af.material_list","af.material_read","af.submit_result"],"skills":[{"extensionId":"clause-check","name":"条款逐条核对","status":"INSTALLED"}]},
    "compliance":{"name":"合规 Agent","description":"检查资格与强制条款","whenToUse":"需要合规审查时","prompt":"你是合规 Agent，逐条核对强制条款。","tools":["af.context_read","af.material_list","af.material_read","af.ask_user","af.progress","af.submit_result"],"skills":[{"extensionId":"clause-check","name":"条款逐条核对","status":"INSTALLED"}]}
  },
  "delivery":{"template":"# 交付文档\n\n## 技术响应 {#technical}\n\n逐条响应\n\n## 合规审查 {#compliance}\n\n核对条款\n","sections":[{"key":"technical","title":"技术响应","requirement":"逐条响应"},{"key":"compliance","title":"合规审查","requirement":"核对条款"}]},
  "checkpoints":[{"id":"final_review","title":"交付确认","question":"是否确认交付？","options":["确认"],"required":true}]
}}
JSON
)
curl -s -b "$COOKIE" -X PATCH "$BASE/api/scenario/drafts/$DID" -H 'content-type: application/json' -d "$PATCH" >/dev/null
P=$(curl -s -b "$COOKIE" "$BASE/api/scenario/drafts/$DID/preview")
PD=$(echo "$P" | jqr '.previewDigest')
PS=$(echo "$P" | jqr '.draftSeq')
A=$(curl -s -b "$COOKIE" -X POST "$BASE/api/scenario/drafts/$DID/apply" -H 'content-type: application/json' \
  -d "{\"baseSeq\":$PS,\"previewDigest\":\"$PD\"}")
[ "$(echo "$A" | jqr '.applied')" = "true" ] && pass "scenario applied" "$(echo "$A" | jqr '.revision.revisionId')" || fail "scenario applied" "$A"

T=$(curl -s -b "$COOKIE" -X POST "$BASE/api/tasks" -H 'content-type: application/json' \
  -d '{"title":"设备采购投标","goal":"根据招标文件生成响应"}')
TID=$(echo "$T" | jqr '.task.id')
[ -n "$TID" ] && pass "business task created" "$TID" || fail "business task created" "$T"
curl -s -b "$COOKIE" -X POST "$BASE/api/tasks/$TID/messages" -H 'content-type: application/json' \
  -d '{"content":"请开始处理本任务"}' >/dev/null
for _ in $(seq 1 80); do [ -f "$TMP/system.md" ] && break; sleep 0.25; done

ARGS=$(cat "$TMP/args.txt" 2>/dev/null)
SYS=$(cat "$TMP/system.md" 2>/dev/null)
echo "$ARGS" | grep -q -- '--provider mock' && echo "$ARGS" | grep -q -- '--model mock-1' \
  && pass "execution uses task-bound model" "mock/mock-1" || fail "execution uses task-bound model" "$ARGS"
for needle in "设备投标响应" "根据招标文件生成响应" "可用专业角色目录" "合规 Agent" "条款逐条核对" "技术响应"; do
  echo "$SYS" | grep -q "$needle" \
    && pass "system prompt contains $needle" "" || fail "system prompt contains $needle" "missing"
done
echo "$ARGS" | grep -q 'af_plan' && pass "execution exposes granted AF tools" "" || fail "execution exposes granted AF tools" "missing --tools"

# Streaming: subscribe to the scenario builder SSE channel, then start a real
# builder turn. The fake runtime emits Pi RPC text deltas.
curl -sN --max-time 8 -b "$COOKIE" "$BASE/api/scenario/events" > "$TMP/sse.txt" &
SSE_PID=$!
sleep 0.4
curl -s -b "$COOKIE" -X POST "$BASE/api/scenario/messages" -H 'content-type: application/json' \
  -d '{"content":"请补充交付说明"}' >/dev/null
sleep 2
kill "$SSE_PID" 2>/dev/null
wait "$SSE_PID" 2>/dev/null
grep -q 'event: message.delta' "$TMP/sse.txt" && grep -q '正在' "$TMP/sse.txt" \
  && pass "scenario builder streams text deltas" "SSE message.delta" \
  || fail "scenario builder streams text deltas" "no delta"
grep -q '"channel":"thinking"' "$TMP/sse.txt" && grep -q '先确认口径' "$TMP/sse.txt" \
  && pass "scenario builder streams reasoning deltas" "SSE thinking channel" \
  || fail "scenario builder streams reasoning deltas" "no thinking delta"
grep -q 'message.assistant' "$TMP/sse.txt" \
  && pass "stream completion emits persisted assistant event" "" \
  || fail "stream completion emits persisted assistant event" "missing"
THINKING=$(curl -s -b "$COOKIE" "$BASE/api/scenario" | jq -r '.messages | map(select(.sender=="assistant")) | last | .thinking // empty')
echo "$THINKING" | grep -q '先确认口径' \
  && pass "thinking content is persisted with the message" "history readable" \
  || fail "thinking content is persisted with the message" "missing"

echo "Real-runtime prompt summary: passed=$PASS failed=$FAIL"
[ "$FAIL" = "0" ]
