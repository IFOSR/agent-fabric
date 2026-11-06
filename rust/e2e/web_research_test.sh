#!/usr/bin/env bash
# Regression: when the user authorizes public web research and refuses uploads,
# AF must search public sources (or ask for a specific URL/keyword on failure),
# never loop back to "please upload files".
set -uo pipefail
BASE="${AF_BASE_URL:-http://127.0.0.1:8921}"
TMP="$(mktemp -d)"
COOKIE="$TMP/cookie.txt"
PASS=0
FAIL=0
pass() { echo "PASS  $1${2:+ — $2}"; PASS=$((PASS+1)); }
fail() { echo "FAIL  $1 — $2"; FAIL=$((FAIL+1)); }
jqr() { jq -r "$1" 2>/dev/null; }

echo "== Public web research E2E on $BASE"
curl -s -c "$COOKIE" -X POST "$BASE/api/session/login" -H 'content-type: application/json' \
  -d '{"userId":"user_manager"}' >/dev/null
T=$(curl -s -b "$COOKIE" -X POST "$BASE/api/tasks" -H 'content-type: application/json' \
  -d '{"title":"新能源行业公开检索测试","goal":"用户将在对话中说明任务需求。"}')
TID=$(echo "$T" | jqr '.task.id')
curl -s -b "$COOKIE" -X POST "$BASE/api/tasks/$TID/messages" -H 'content-type: application/json' \
  -d '{"content":"从2025年的数据上分析即可。我不会上传材料，请直接从官网和公开来源搜索。"}' >/dev/null
QID=""
for _ in $(seq 1 40); do
  QID=$(curl -s -b "$COOKIE" "$BASE/api/tasks/$TID" | jq -r '.requests[]|select(.status=="PENDING" and .isCheckpoint)|.id' | head -1)
  [ -n "$QID" ] && break
  sleep 0.1
done
curl -s -b "$COOKIE" -X POST "$BASE/api/tasks/$TID/requests/$QID/answer" -H 'content-type: application/json' \
  -d '{"value":"按此范围执行"}' >/dev/null

S=""
for _ in $(seq 1 240); do
  S=$(curl -s -b "$COOKIE" "$BASE/api/tasks/$TID")
  REPORT_COUNT=$(echo "$S" | jq '[.artifacts[]|select(.kind=="report")]|length')
  FAIL_MSG=$(echo "$S" | jq -r '[.messages[]|select(.sender=="assistant")|.content]|join("\n")')
  if [ "$REPORT_COUNT" -gt 0 ]; then break; fi
  if echo "$FAIL_MSG" | grep -q '具体官网链接\|未取得可用正文'; then break; fi
  [ "$(echo "$S" | jqr '.task.status')" = "NEEDS_ATTENTION" ] && break
  sleep 0.5
done

SEARCHES=$(curl -s -b "$COOKIE" "$BASE/api/tasks/$TID/audit?type=tool.started&limit=1000" | jq '[.events[]|select(.payload.toolId=="af.web_search")]|length')
[ "$SEARCHES" -ge 1 ] \
  && pass "agent performs public web search without uploads" "af.web_search x$SEARCHES" \
  || fail "agent performs public web search without uploads" "0 searches"

ASSISTANT=$(echo "$S" | jq -r '[.messages[]|select(.sender=="assistant")|.content]|join("\n")')
if echo "$ASSISTANT" | grep -q '请先上传材料\|必须先上传材料\|请上传材料'; then
  fail "does not loop back to upload demand" "upload demand found"
else
  pass "does not loop back to upload demand" "no upload-only response"
fi

REPORT_COUNT=$(echo "$S" | jq '[.artifacts[]|select(.kind=="report")]|length')
PUBLIC_MATERIAL=$(echo "$S" | jq '[.artifacts[]|select(.kind=="material" and .name=="公开来源摘要.md")]|length')
PUBLIC_FINDINGS=$(echo "$S" | jq '[.findings[]|select(.key|test("industry-public"))]|length')
if [ "$REPORT_COUNT" -gt 0 ] && [ "$PUBLIC_MATERIAL" -gt 0 ] && [ "$PUBLIC_FINDINGS" -gt 0 ]; then
  pass "public sources are cited and used" "report=$REPORT_COUNT publicFindings=$PUBLIC_FINDINGS"
elif echo "$ASSISTANT" | grep -q '具体官网链接\|未取得可用正文'; then
  pass "search failure asks for a specific source" "no fabricated report"
else
  fail "public sources are cited and used" "report=$REPORT_COUNT material=$PUBLIC_MATERIAL findings=$PUBLIC_FINDINGS"
fi

echo
echo "Web research E2E summary: passed=$PASS failed=$FAIL"
echo "task=$TID"
rm -rf "$TMP"
[ "$FAIL" = "0" ] || exit 1
