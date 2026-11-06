#!/usr/bin/env bash
# Regression for two user-reported issues:
#   1. A task about "新能源行业" must not inherit the demo CATL/江海 target.
#   2. With no materials, the agent must ask for materials instead of producing
#      an empty outline as a "report v1".
set -uo pipefail
BASE="${AF_BASE_URL:-http://127.0.0.1:8921}"
TMP="$(mktemp -d)"
COOKIE="$TMP/cookie.txt"
PASS=0
FAIL=0
pass() { echo "PASS  $1${2:+ — $2}"; PASS=$((PASS+1)); }
fail() { echo "FAIL  $1 — $2"; FAIL=$((FAIL+1)); }
jqr() { jq -r "$1" 2>/dev/null; }

echo "== No-material / no-unrelated-target E2E on $BASE"
curl -s -c "$COOKIE" -X POST "$BASE/api/session/login" -H 'content-type: application/json' \
  -d '{"userId":"user_manager"}' >/dev/null

CREATED=$(curl -s -b "$COOKIE" -X POST "$BASE/api/tasks" -H 'content-type: application/json' \
  -d '{"title":"从银行信贷视角分析新能源行业的情况","goal":"用户将在对话中说明任务需求。"}')
TID=$(echo "$CREATED" | jqr '.task.id')
INITIAL_REQUESTS=$(echo "$CREATED" | jq '.requests | length')
[ "$INITIAL_REQUESTS" = "0" ] \
  && pass "task creation does not prefill an unrelated target" "0 cards" \
  || fail "task creation does not prefill an unrelated target" "$INITIAL_REQUESTS cards"

curl -s -b "$COOKIE" -X POST "$BASE/api/tasks/$TID/messages" -H 'content-type: application/json' \
  -d '{"content":"从银行信贷视角分析新能源行业的情况，先不限定单一企业。"}' >/dev/null
QID=""
for _ in $(seq 1 40); do
  QID=$(curl -s -b "$COOKIE" "$BASE/api/tasks/$TID" | jq -r '.requests[]|select(.status=="PENDING" and .isCheckpoint)|.id' | head -1)
  [ -n "$QID" ] && break
  sleep 0.1
done
CARD=$(curl -s -b "$COOKIE" "$BASE/api/tasks/$TID" | jq -r --arg id "$QID" '.requests[]|select(.id==$id)|.body')
echo "$CARD" | grep -q '新能源行业' && ! echo "$CARD" | grep -q '宁德时代' && ! echo "$CARD" | grep -q '江海精工' \
  && pass "scope card is generated from the current requirement" "no CATL/江海" \
  || fail "scope card is generated from the current requirement" "$(echo "$CARD" | tr '\n' ' ')"

curl -s -b "$COOKIE" -X POST "$BASE/api/tasks/$TID/requests/$QID/answer" -H 'content-type: application/json' \
  -d '{"value":"按此范围执行"}' >/dev/null
# With no materials, the main agent must stop and ask for evidence, not render report v1.
S=""
for _ in $(seq 1 80); do
  S=$(curl -s -b "$COOKIE" "$BASE/api/tasks/$TID")
  ASKED=$(echo "$S" | jq -r '[.messages[]|select(.sender=="assistant")|.content]|join("\n")' | grep -c '还没有可核验的材料' || true)
  [ "$ASKED" -gt 0 ] && break
  sleep 0.25
done
REPORT_COUNT=$(echo "$S" | jq '[.artifacts[]|select(.kind=="report")]|length')
FINDINGS=$(echo "$S" | jq '.findings|length')
if [ "$ASKED" -gt 0 ] && [ "$REPORT_COUNT" = "0" ] && [ "$FINDINGS" = "0" ]; then
  pass "no-material task asks for materials instead of generating a report" "report=0 findings=0"
else
  fail "no-material task asks for materials instead of generating a report" "asked=$ASKED report=$REPORT_COUNT findings=$FINDINGS"
fi

# Uploading materials should automatically resume the same task.
curl -s -b "$COOKIE" -X POST "$BASE/api/tasks/$TID/samples" >/dev/null
S=""
for _ in $(seq 1 100); do
  S=$(curl -s -b "$COOKIE" "$BASE/api/tasks/$TID")
  ST=$(echo "$S" | jqr '.task.status')
  [ "$ST" = "REVIEWING" ] && break
  [ "$ST" = "NEEDS_ATTENTION" ] && break
  sleep 0.25
done
REPORT_COUNT=$(echo "$S" | jq '[.artifacts[]|select(.kind=="report")]|length')
RID=$(echo "$S" | jq -r '.artifacts[]|select(.kind=="report")|.versions[-1].id' | head -1)
REPORT=$(curl -s -b "$COOKIE" "$BASE/api/tasks/$TID/artifacts/$RID")
if [ "$ST" = "REVIEWING" ] && [ "$REPORT_COUNT" = "1" ] && echo "$REPORT" | grep -q '362,012,554'; then
  pass "uploading materials auto-resumes and renders the report" "REVIEWING + report v1"
else
  fail "uploading materials auto-resumes and renders the report" "status=$ST report=$REPORT_COUNT"
fi

echo
echo "No-material E2E summary: passed=$PASS failed=$FAIL"
echo "task=$TID"
rm -rf "$TMP"
[ "$FAIL" = "0" ] || exit 1
