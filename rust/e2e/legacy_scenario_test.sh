#!/usr/bin/env bash
# Governance regression for the legacy bank-credit scenario: revenue conflict,
# follow-up requirement, approval/archive, rejection path.
# Usage: AF_BASE_URL=http://127.0.0.1:8912 ./rust/e2e/legacy_scenario_test.sh
set -uo pipefail
BASE="${AF_BASE_URL:-http://127.0.0.1:8912}"
TMP="$(mktemp -d)"
COOKIE="$TMP/cookie.txt"
PASS=0
FAIL=0
pass() { echo "PASS  $1${2:+ — $2}"; PASS=$((PASS+1)); }
fail() { echo "FAIL  $1 — $2"; FAIL=$((FAIL+1)); }
jqr() { jq -r "$1" 2>/dev/null; }

echo "== Legacy bank-credit governance E2E on $BASE"
META=$(curl -s "$BASE/api/meta")
[ "$(echo "$META" | jqr '.scenario.id')" = "bank-credit" ] \
  && pass "legacy scenario loaded" "bank-credit" || fail "legacy scenario loaded" "$(echo "$META" | jqr '.scenario.id')"
[ "$(echo "$META" | jqr '.scenario.approvalRequired[0]')" = "af.archive_report" ] \
  && pass "archive requires approval" "af.archive_report" || fail "archive requires approval" "missing"

curl -s -c "$COOKIE" -X POST "$BASE/api/session/login" -H 'content-type: application/json' -d '{"userId":"user_manager"}' >/dev/null

create_task() {
  curl -s -b "$COOKIE" -X POST "$BASE/api/tasks" -H 'content-type: application/json' \
    -d "{\"title\":\"$1\",\"goal\":\"根据材料整理信贷调查报告，说明经营、财务与风险。\"}" | jqr '.task.id'
}
wait_request() {
  local tid="$1" kind="$2" id=""
  for _ in $(seq 1 120); do
    id=$(curl -s -b "$COOKIE" "$BASE/api/tasks/$tid" | jq -r --arg k "$kind" '.requests[]|select(.kind==$k and .status=="PENDING")|.id' | head -1)
    [ -n "$id" ] && { echo "$id"; return; }
    sleep 0.25
  done
}
wait_status() {
  local tid="$1" want="$2" st=""
  for _ in $(seq 1 120); do
    st=$(curl -s -b "$COOKIE" "$BASE/api/tasks/$tid" | jqr '.task.status')
    [ "$st" = "$want" ] && { echo "$st"; return; }
    sleep 0.25
  done
  echo "$st"
}

### Approve path
TID=$(create_task "江海精工信贷调查报告 · Legacy E2E")
curl -s -b "$COOKIE" -X POST "$BASE/api/tasks/$TID/samples" >/dev/null
curl -s -b "$COOKIE" -X POST "$BASE/api/tasks/$TID/messages" -H 'content-type: application/json' \
  -d '{"content":"根据这些材料，为江海精工制造有限公司整理一份信贷调查报告，重点说明经营情况、偿债能力和风险。"}' >/dev/null
QID=$(wait_request "$TID" question)
[ -n "$QID" ] && pass "financial agent asks revenue-basis question" "$QID" || fail "financial agent asks revenue-basis question" "no card"
QOPTS=$(curl -s -b "$COOKIE" "$BASE/api/tasks/$TID" | jq -r --arg id "$QID" '.requests[]|select(.id==$id)|.options|join(" | ")')
echo "$QOPTS" | grep -q '审计报告' && echo "$QOPTS" | grep -q '经营情况说明' \
  && pass "question exposes both revenue bases" "$QOPTS" || fail "question exposes both revenue bases" "$QOPTS"
curl -s -b "$COOKIE" -X POST "$BASE/api/tasks/$TID/messages" -H 'content-type: application/json' \
  -d '{"content":"请在财务分析中增加去年同期对比。"}' >/dev/null
curl -s -b "$COOKIE" -X POST "$BASE/api/tasks/$TID/requests/$QID/answer" -H 'content-type: application/json' \
  -d '{"value":"采用审计报告（13,950万元）"}' >/dev/null
AID=$(wait_request "$TID" approval)
[ -n "$AID" ] && pass "report archive waits for approval" "$AID" || fail "report archive waits for approval" "no approval card"
S=$(curl -s -b "$COOKIE" "$BASE/api/tasks/$TID")
[ "$(echo "$S" | jqr '.task.requirementVersion')" -ge 2 ] \
  && pass "follow-up advances requirement version" "$(echo "$S" | jqr '.task.requirementVersion')" \
  || fail "follow-up advances requirement version" "$(echo "$S" | jqr '.task.requirementVersion')"
[ "$(echo "$S" | jqr '.task.contextVersion')" -ge 1 ] \
  && pass "answer commits shared fact" "$(echo "$S" | jqr '.task.contextVersion')" \
  || fail "answer commits shared fact" "$(echo "$S" | jqr '.task.contextVersion')"
curl -s -b "$COOKIE" -X POST "$BASE/api/tasks/$TID/requests/$AID/answer" -H 'content-type: application/json' \
  -d '{"decision":"approve","note":"复核通过"}' >/dev/null
ST=$(wait_status "$TID" DELIVERED)
[ "$ST" = "DELIVERED" ] && pass "approval delivers task" "DELIVERED" || fail "approval delivers task" "$ST"
S=$(curl -s -b "$COOKIE" "$BASE/api/tasks/$TID")
RID=$(echo "$S" | jq -r '.artifacts[]|select(.kind=="report")|.versions[-1].id' | head -1)
REPORT=$(curl -s -b "$COOKIE" "$BASE/api/tasks/$TID/artifacts/$RID")
echo "$REPORT" | grep -q '13,950' && echo "$REPORT" | grep -q '资产负债率' && echo "$REPORT" | grep -q '依据附录' && echo "$REPORT" | grep -q '2023年营业收入' \
  && pass "report uses confirmed basis and 2023 comparison" "13,950 + 依据附录" || fail "report content" "missing key numbers"
ARCH=$(curl -s -b "$COOKIE" "$BASE/api/tasks/$TID/archives")
[ "$(echo "$ARCH" | jq '.archives|length')" = "1" ] && pass "archive created once" "1" || fail "archive created once" "$(echo "$ARCH" | jq '.archives|length')"
PLAN=$(echo "$S" | jqr '[.plan.nodes[].status]|unique|join(",")')
[ "$PLAN" = "DONE" ] && pass "all plan nodes done after delivery" "$PLAN" || fail "all plan nodes done" "$PLAN"
RESULTS=$(echo "$S" | jqr '[.results[].reviewState]|unique|join(",")')
[ "$RESULTS" = "ACCEPTED" ] && pass "all sub-results accepted" "$RESULTS" || fail "all sub-results accepted" "$RESULTS"
DUP=$(curl -s -o "$TMP/dup.json" -w '%{http_code}' -b "$COOKIE" -X POST "$BASE/api/tasks/$TID/requests/$AID/answer" -H 'content-type: application/json' -d '{"decision":"approve"}')
[ "$DUP" = "409" ] && pass "duplicate approval cannot archive twice" "409" || fail "duplicate approval" "HTTP $DUP"

### Reject path
TID2=$(create_task "拒批测试任务 · Legacy E2E")
curl -s -b "$COOKIE" -X POST "$BASE/api/tasks/$TID2/samples" >/dev/null
curl -s -b "$COOKIE" -X POST "$BASE/api/tasks/$TID2/messages" -H 'content-type: application/json' -d '{"content":"根据材料生成信贷调查报告。"}' >/dev/null
QID2=$(wait_request "$TID2" question)
curl -s -b "$COOKIE" -X POST "$BASE/api/tasks/$TID2/requests/$QID2/answer" -H 'content-type: application/json' -d '{"value":"采用审计报告（13,950万元）"}' >/dev/null
AID2=$(wait_request "$TID2" approval)
[ -n "$AID2" ] && pass "second task reaches approval" "$AID2" || fail "second task reaches approval" "no card"
curl -s -b "$COOKIE" -X POST "$BASE/api/tasks/$TID2/requests/$AID2/answer" -H 'content-type: application/json' -d '{"decision":"reject","note":"需要补充担保材料"}' >/dev/null
sleep 0.5
S2=$(curl -s -b "$COOKIE" "$BASE/api/tasks/$TID2")
[ "$(echo "$S2" | jqr '.task.status')" = "REVIEWING" ] && pass "rejection keeps draft in REVIEWING" "REVIEWING" || fail "rejection keeps draft" "$(echo "$S2" | jqr '.task.status')"
ARCH2=$(curl -s -b "$COOKIE" "$BASE/api/tasks/$TID2/archives")
[ "$(echo "$ARCH2" | jq '.archives|length')" = "0" ] && pass "rejection does not archive" "0 archives" || fail "rejection does not archive" "$(echo "$ARCH2" | jq '.archives|length')"
REJ=$(curl -s -b "$COOKIE" "$BASE/api/tasks/$TID2/audit?type=action.rejected")
[ "$(echo "$REJ" | jq '.events|length')" = "1" ] && pass "rejection is audited" "1 event" || fail "rejection is audited" "$(echo "$REJ" | jq '.events|length')"

echo
echo "Legacy E2E summary: passed=$PASS failed=$FAIL"
echo "approvedTask=$TID rejectedTask=$TID2"
rm -rf "$TMP"
[ "$FAIL" = "0" ] || exit 1
