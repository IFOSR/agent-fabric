#!/usr/bin/env bash
# User-facing API/SSE E2E checks for the Rust AF server.
# Usage: AF_BASE_URL=http://127.0.0.1:8911 ./rust/e2e/api_test.sh
set -uo pipefail
BASE="${AF_BASE_URL:-http://127.0.0.1:8911}"
TMP="$(mktemp -d)"
RUN_ID="$(date +%s)-$$"
COOKIE="$TMP/cookie.txt"
PASS=0
FAIL=0
fail() { echo "FAIL  $1 — $2"; FAIL=$((FAIL+1)); }
pass() { echo "PASS  $1${2:+ — $2}"; PASS=$((PASS+1)); }
check() { if [ "$1" = "1" ]; then pass "$2" "$3"; else fail "$2" "$3"; fi; }
jqr() { jq -r "$1" 2>/dev/null; }

echo "== AF Rust API E2E on $BASE"
curl -s "$BASE/api/health" | jq -e '.ok == true and .engine == "rust"' >/dev/null \
  && pass "health" "rust engine" || fail "health" "server not healthy"

curl -s -c "$COOKIE" -X POST "$BASE/api/session/login" -H 'content-type: application/json' \
  -d '{"userId":"user_manager"}' >/dev/null
SESSION=$(curl -s -b "$COOKIE" "$BASE/api/session")
echo "$SESSION" | jq -e '.user.id == "user_manager"' >/dev/null \
  && pass "login" "user_manager" || fail "login" "session missing"

META=$(curl -s "$BASE/api/meta")
SCENARIO=$(echo "$META" | jqr '.scenario.id')
echo "$META" | jq -e '.scenario.roles|length > 1' >/dev/null \
  && pass "meta" "scenario=$SCENARIO" || fail "meta" "roles missing"

# idempotent create
C1=$(curl -s -b "$COOKIE" -X POST "$BASE/api/tasks" -H 'content-type: application/json' -H 'idempotency-key: e2e-idem-'"$RUN_ID"'' \
  -d "{\"title\":\"宁德时代信贷调查报告 · API E2E $RUN_ID\",\"goal\":\"根据材料整理信贷调查报告，说明经营、财务与风险。\"}")
C2=$(curl -s -b "$COOKIE" -X POST "$BASE/api/tasks" -H 'content-type: application/json' -H 'idempotency-key: e2e-idem-'"$RUN_ID"'' \
  -d "{\"title\":\"宁德时代信贷调查报告 · API E2E $RUN_ID\",\"goal\":\"根据材料整理信贷调查报告，说明经营、财务与风险。\"}")
TID=$(echo "$C1" | jqr '.task.id')
TID2=$(echo "$C2" | jqr '.task.id')
[ -n "$TID" ] && [ "$TID" = "$TID2" ] && pass "create task is idempotent" "$TID" || fail "create task is idempotent" "$TID vs $TID2"

S=$(curl -s -b "$COOKIE" -X POST "$BASE/api/tasks/$TID/samples")
N=$(echo "$S" | jq '.uploaded|length')
[ "$N" -ge 1 ] && pass "sample materials" "$N files" || fail "sample materials" "none uploaded"

curl -s -b "$COOKIE" -X POST "$BASE/api/tasks/$TID/messages" -H 'content-type: application/json' \
  -d '{"content":"根据材料生成信贷调查报告","clientMessageId":"e2e-msg-1"}' >/dev/null
QID=$(curl -s -b "$COOKIE" "$BASE/api/tasks/$TID" | jq -r '.requests[]|select(.status=="PENDING" and .isCheckpoint)|.id' | head -1)
[ -n "$QID" ] && pass "scope checkpoint gate" "$QID" || fail "scope checkpoint gate" "no pending checkpoint"

if [ -n "$QID" ]; then
  ANS=$(curl -s -b "$COOKIE" -X POST "$BASE/api/tasks/$TID/requests/$QID/answer" -H 'content-type: application/json' \
    -d '{"value":"按此范围执行","answerId":"e2e-ans-1"}')
  echo "$ANS" | jq -e '.request.status == "ANSWERED"' >/dev/null && pass "answer checkpoint" "fact committed" || fail "answer checkpoint" "$ANS"
fi

for _ in $(seq 1 90); do
  S=$(curl -s -b "$COOKIE" "$BASE/api/tasks/$TID")
  ST=$(echo "$S" | jqr '.task.status')
  [ "$ST" = "REVIEWING" ] && break
  [ "$ST" = "NEEDS_ATTENTION" ] && break
  sleep 0.25
done
echo "$S" > "$TMP/snap.json"
[ "$ST" = "REVIEWING" ] && pass "research run reaches REPORTING/REVIEWING" "$ST" || fail "research run" "$ST"

COUNT=$(echo "$S" | jq '.findings|length')
[ "$COUNT" -ge 8 ] && pass "findings with evidence" "$COUNT findings" || fail "findings with evidence" "$COUNT"
RES=$(echo "$S" | jqr '[.results[].reviewState]|unique|join(",")')
[ "$RES" = "ACCEPTED" ] && pass "all child results accepted" "$RES" || fail "all child results accepted" "$RES"
PLAN=$(echo "$S" | jqr '[.plan.nodes[]|select(.nodeId!="review")|.status]|unique|join(",")')
[ "$PLAN" = "DONE" ] && pass "plan nodes done (review waits for user)" "$PLAN" || fail "plan nodes done" "$PLAN"
RR=$(echo "$S" | jqr '.reportReview.state')
[ "$RR" = "pending" ] && pass "report review pending" "$RR" || fail "report review pending" "$RR"

RID=$(echo "$S" | jq -r '.artifacts[]|select(.kind=="report")|.versions[-1].id' | head -1)
REPORT=$(curl -s -b "$COOKIE" "$BASE/api/tasks/$TID/artifacts/$RID")
echo "$REPORT" | grep -q '依据附录' && echo "$REPORT" | grep -q '362,012,554' \
  && pass "report markdown" "evidence appendix + revenue" || fail "report markdown" "missing appendix/revenue"

FID=$(echo "$S" | jq -r '.findings[]|select(.key|test("risk"))|select((.evidenceRefs|length)>0)|.id' | head -1)
LIN=$(curl -s -b "$COOKIE" "$BASE/api/tasks/$TID/findings/$FID/lineage")
echo "$LIN" | jq -e '.evidence[0].material.name and .evidence[0].locator.type' >/dev/null \
  && pass "evidence lineage" "$(echo "$LIN" | jqr '.evidence[0].material.name')" || fail "evidence lineage" "no material locator"

AUDIT=$(curl -s -b "$COOKIE" "$BASE/api/tasks/$TID/audit?limit=1000")
TYPES=$(echo "$AUDIT" | jq -r '[.events[].type]|unique|@csv')
MISSING=""
for t in task.created plan.updated execution.created tool.started tool.completed result.submitted result.reviewed report.rendered context.committed; do
  echo "$TYPES" | grep -q "\"$t\"" || MISSING="$MISSING $t"
done
[ -z "$MISSING" ] && pass "audit trail" "required event types present" || fail "audit trail" "missing:$MISSING"

EXP=$(curl -s -b "$COOKIE" -X POST "$BASE/api/tasks/$TID/audit-exports")
EXID=$(echo "$EXP" | jqr '.exportId')
FILE_COUNT=$(echo "$EXP" | jq '.files|length')
echo "$EXP" | jq -e '.manifestDigest|test("^[0-9a-f]{64}$")' >/dev/null && [ "$FILE_COUNT" -ge 5 ] \
  && pass "audit export" "$FILE_COUNT files" || fail "audit export" "bad manifest/files"
MAN=$(curl -s -b "$COOKIE" "$BASE/api/tasks/$TID/exports/$EXID")
echo "$MAN" | jq -e '.auditEvents > 50' >/dev/null && pass "export manifest" "$(echo "$MAN" | jqr '.auditEvents') events" || fail "export manifest" "too few events"

# SSE replay
SSE=$(curl -s -N -b "$COOKIE" --max-time 2 "$BASE/api/tasks/$TID/events?after=0" | head -c 40000)
echo "$SSE" | grep -q "event: ready" && echo "$SSE" | grep -q "event: af.event" && echo "$SSE" | grep -q "id: [0-9]" \
  && pass "SSE replay" "ready + af.event + id" || fail "SSE replay" "missing frames"

# confirm + duplicate confirm (idempotent)
CONF=$(curl -s -b "$COOKIE" -X POST "$BASE/api/tasks/$TID/report/confirm" -H 'content-type: application/json' \
  -d "{\"reportVersionId\":\"$RID\"}")
echo "$CONF" | jq -e '.task.status == "DELIVERED" and .reportReview.state == "confirmed"' >/dev/null \
  && pass "confirm report" "DELIVERED" || fail "confirm report" "$(echo "$CONF" | jqr '.task.status')"
CONF2=$(curl -s -b "$COOKIE" -X POST "$BASE/api/tasks/$TID/report/confirm" -H 'content-type: application/json' \
  -d "{\"reportVersionId\":\"$RID\"}")
AUDIT2=$(curl -s -b "$COOKIE" "$BASE/api/tasks/$TID/audit?limit=1000")
echo "$AUDIT2" | jq -r '[.events[].type]' | grep -q '"report.confirmed"' \
  && pass "audit records report.confirmed" "present" || fail "audit records report.confirmed" "missing"
echo "$CONF2" | jq -e '.task.status == "DELIVERED"' >/dev/null \
  && pass "confirm is idempotent" "still DELIVERED" || fail "confirm is idempotent" "$CONF2"

# requirement change must re-run agents and produce a new report version, not freeze all nodes at DONE
RVER_BEFORE=$(echo "$S" | jq '[.artifacts[]|select(.kind=="report")|.versions[]]|length')
PV_BEFORE=$(echo "$S" | jqr '.plan.version')
curl -s -b "$COOKIE" -X POST "$BASE/api/tasks/$TID/messages" -H 'content-type: application/json' \
  -d '{"content":"请补充2025年展望，并重新生成报告。"}' >/dev/null
S2=""
for _ in $(seq 1 160); do
  S2=$(curl -s -b "$COOKIE" "$BASE/api/tasks/$TID")
  ST2=$(echo "$S2" | jqr '.task.status')
  RV=$(echo "$S2" | jq '[.artifacts[]|select(.kind=="report")|.versions[]]|length')
  RR2=$(echo "$S2" | jqr '.reportReview.state')
  [ "$ST2" = "REVIEWING" ] && [ "$RV" -gt "$RVER_BEFORE" ] && [ "$RR2" = "pending" ] && break
  sleep 0.25
done
REQV=$(echo "$S2" | jqr '.task.requirementVersion')
PV_AFTER=$(echo "$S2" | jqr '.plan.version')
RVER_AFTER=$(echo "$S2" | jq '[.artifacts[]|select(.kind=="report")|.versions[]]|length')
if [ "$ST2" = "REVIEWING" ] && [ "$REQV" -ge 2 ] && [ "$PV_AFTER" -gt "$PV_BEFORE" ] && [ "$RVER_AFTER" -gt "$RVER_BEFORE" ]; then
  pass "requirement change re-runs the plan and renders a new version" "req=v$REQV plan=v$PV_AFTER reportVersions=$RVER_AFTER"
else
  fail "requirement change re-runs the plan and renders a new version" "status=$ST2 req=$REQV plan=$PV_AFTER versions=$RVER_AFTER"
fi
OLD_REWORK=$(echo "$S2" | jq '[.executions[]|select(.role!="main")|select(.status=="REWORK")]|length')
NEW_ROUND=$(echo "$S2" | jq '[.executions[]|select(.role!="main")|select(.generation>=2)]|length')
[ "$OLD_REWORK" -ge 1 ] && [ "$NEW_ROUND" -ge 1 ] \
  && pass "old executions are reworked and new generations run" "rework=$OLD_REWORK newGen=$NEW_ROUND" \
  || fail "old executions are reworked and new generations run" "rework=$OLD_REWORK newGen=$NEW_ROUND"
REVIEW_STATUS=$(echo "$S2" | jq -r '.plan.nodes[]|select(.nodeId=="review")|.status')
[ "$REVIEW_STATUS" = "PENDING" ] \
  && pass "new plan is not frozen at DONE" "review=$REVIEW_STATUS" \
  || fail "new plan is not frozen at DONE" "review=$REVIEW_STATUS"
RID2=$(echo "$S2" | jq -r '.artifacts[]|select(.kind=="report")|.versions[-1].id' | head -1)
REPORT2=$(curl -s -b "$COOKIE" "$BASE/api/tasks/$TID/artifacts/$RID2")
echo "$REPORT2" | grep -q '最新需求' && echo "$REPORT2" | grep -q '2025' \
  && pass "new report records the latest requirement" "v2 includes 2025 requirement" \
  || fail "new report records the latest requirement" "missing latest requirement"
CONF2V=$(curl -s -b "$COOKIE" -X POST "$BASE/api/tasks/$TID/report/confirm" -H 'content-type: application/json' \
  -d "{\"reportVersionId\":\"$RID2\"}")
echo "$CONF2V" | jq -e --arg rid "$RID2" '.task.status=="DELIVERED" and .reportReview.versionId==$rid and .reportReview.state=="confirmed"' >/dev/null \
  && pass "new report version can be reviewed and confirmed" "v2 confirmed" \
  || fail "new report version can be reviewed and confirmed" "$(echo "$CONF2V" | jqr '.task.status')"

# post-delivery evidence question
curl -s -b "$COOKIE" -X POST "$BASE/api/tasks/$TID/messages" -H 'content-type: application/json' \
  -d '{"content":"这项风险依据是什么？"}' >/dev/null
sleep 1
LAST=$(curl -s -b "$COOKIE" "$BASE/api/tasks/$TID" | jq -r '.messages[-1].content')
echo "$LAST" | grep -q '来源' && echo "$LAST" | grep -q '授信申请说明' \
  && pass "post-delivery evidence answer" "material + line" || fail "post-delivery evidence answer" "$LAST"

# hide / unhide
curl -s -b "$COOKIE" -X POST "$BASE/api/tasks/$TID/hide" >/dev/null
INLIST=$(curl -s -b "$COOKIE" "$BASE/api/session" | jq --arg id "$TID" '[.tasks[]|select(.id==$id)]|length')
HIDDEN=$(curl -s -b "$COOKIE" "$BASE/api/session?includeHidden=1" | jq --arg id "$TID" '[.tasks[]|select(.id==$id)]|length')
[ "$INLIST" = "0" ] && [ "$HIDDEN" = "1" ] && pass "hide task keeps audit" "hidden from default list" || fail "hide task" "list=$INLIST hidden=$HIDDEN"
curl -s -b "$COOKIE" -X POST "$BASE/api/tasks/$TID/unhide" >/dev/null
INLIST=$(curl -s -b "$COOKIE" "$BASE/api/session" | jq --arg id "$TID" '[.tasks[]|select(.id==$id)]|length')
[ "$INLIST" = "1" ] && pass "unhide task" "restored" || fail "unhide task" "not restored"

# outsider isolation
curl -s -c "$TMP/out.txt" -X POST "$BASE/api/session/login" -H 'content-type: application/json' -d '{"userId":"user_outsider"}' >/dev/null
CODE=$(curl -s -o "$TMP/out.json" -w '%{http_code}' -b "$TMP/out.txt" "$BASE/api/tasks/$TID")
[ "$CODE" = "403" ] && pass "task access isolation" "403 for outsider" || fail "task access isolation" "HTTP $CODE"

# stop semantics
C=$(curl -s -b "$COOKIE" -X POST "$BASE/api/tasks" -H 'content-type: application/json' \
  -d "{\"title\":\"停止测试任务 · API E2E $RUN_ID\",\"goal\":\"根据材料生成信贷调查报告。\"}")
STID=$(echo "$C" | jqr '.task.id')
curl -s -b "$COOKIE" -X POST "$BASE/api/tasks/$STID/samples" >/dev/null
curl -s -b "$COOKIE" -X POST "$BASE/api/tasks/$STID/messages" -H 'content-type: application/json' -d '{"content":"生成报告"}' >/dev/null
SQ=$(curl -s -b "$COOKIE" "$BASE/api/tasks/$STID" | jq -r '.requests[]|select(.status=="PENDING" and .isCheckpoint)|.id' | head -1)
curl -s -b "$COOKIE" -X POST "$BASE/api/tasks/$STID/requests/$SQ/answer" -H 'content-type: application/json' -d '{"value":"按此范围执行"}' >/dev/null
curl -s -b "$COOKIE" -X POST "$BASE/api/tasks/$STID/stop" >/dev/null
for _ in $(seq 1 40); do
  SST=$(curl -s -b "$COOKIE" "$BASE/api/tasks/$STID" | jqr '.task.status')
  [ "$SST" = "STOPPED" ] && break
  sleep 0.1
done
[ "$SST" = "STOPPED" ] && pass "stop task" "STOPPED" || fail "stop task" "$SST"
SNAPSTOP=$(curl -s -b "$COOKIE" "$BASE/api/tasks/$STID")
PENDING=$(echo "$SNAPSTOP" | jq '[.requests[]|select(.status=="PENDING")]|length')
[ "$PENDING" = "0" ] && pass "stop cancels pending cards" "0 pending" || fail "stop cancels pending cards" "$PENDING pending"
CODE=$(curl -s -o "$TMP/msg.json" -w '%{http_code}' -b "$COOKIE" -X POST "$BASE/api/tasks/$STID/messages" -H 'content-type: application/json' -d '{"content":"继续"}')
[ "$CODE" = "409" ] && pass "stopped task rejects new messages" "409" || fail "stopped task rejects new messages" "HTTP $CODE"

echo
echo "API E2E summary: passed=$PASS failed=$FAIL"
echo "task=$TID stopTask=$STID"
rm -rf "$TMP"
[ "$FAIL" = "0" ] || exit 1
