#!/usr/bin/env bash
# Model verification / readiness regression.
#
# A provider that lists or accepts a request is not "verified": AF must perform
# a real minimal completion. This test uses a controlled mock model endpoint.
set -uo pipefail
BASE="${AF_BASE_URL:-http://127.0.0.1:8921}"
TMP="$(mktemp -d)"
COOKIE="$TMP/cookie.txt"
PORT="${AF_MOCK_MODEL_PORT:-8961}"
PASS=0
FAIL=0
pass() { echo "PASS  $1${2:+ — $2}"; PASS=$((PASS+1)); }
fail() { echo "FAIL  $1 — $2"; FAIL=$((FAIL+1)); }
jqr() { jq -r "$1" 2>/dev/null; }

cat > "$TMP/mock.py" <<'PY'
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
class H(BaseHTTPRequestHandler):
    def do_POST(self):
        n = int(self.headers.get('content-length', '0'))
        self.rfile.read(n)
        if self.path.endswith('/chat/completions'):
            body = {"choices": [{"message": {"role": "assistant", "content": "OK"}}]}
            self.send_response(200)
            self.send_header('content-type', 'application/json')
            self.end_headers()
            self.wfile.write(json.dumps(body).encode())
        else:
            self.send_response(404)
            self.end_headers()
    def log_message(self, *args):
        pass
HTTPServer(('127.0.0.1', int(__import__('sys').argv[1])), H).serve_forever()
PY
python3 "$TMP/mock.py" "$PORT" &
MOCK_PID=$!
cleanup() { kill "$MOCK_PID" 2>/dev/null; wait 2>/dev/null; }
trap cleanup EXIT
sleep 0.5

curl -s -c "$COOKIE" -X POST "$BASE/api/session/login" -H 'content-type: application/json' \
  -d '{"userId":"user_manager"}' >/dev/null

echo "== Model verification E2E on $BASE"
P=$(curl -s -b "$COOKIE" -X POST "$BASE/api/settings/providers" -H 'content-type: application/json' \
  -d "{\"id\":\"verify-mock\",\"name\":\"Verify Mock\",\"baseUrl\":\"http://127.0.0.1:$PORT/v1\",\"apiKey\":\"test\",\"api\":\"openai-completions\",\"models\":[\"verify-model\"]}")
PROFILE="verify-mock::verify-model"
echo "$P" | jq -e --arg id "$PROFILE" '.profiles[]|select(.id==$id)' >/dev/null \
  && pass "provider and profile saved" "$PROFILE" || fail "provider and profile saved" "missing"

V=$(curl -s -b "$COOKIE" -X POST "$BASE/api/settings/profiles/$(python3 -c 'import urllib.parse,sys;print(urllib.parse.quote(sys.argv[1],safe=""))' "$PROFILE")/verify" \
  -H 'content-type: application/json' -d '{}')
[ "$(echo "$V" | jqr '.state')" = "VERIFIED" ] \
  && pass "real minimal completion verifies model" "latency=$(echo "$V" | jqr '.latencyMs')ms" \
  || fail "real minimal completion verifies model" "$(echo "$V" | jqr '.message')"

curl -s -b "$COOKIE" -X PUT "$BASE/api/settings" -H 'content-type: application/json' \
  -d "{\"modelProfile\":\"$PROFILE\"}" >/dev/null
R=$(curl -s -b "$COOKIE" "$BASE/api/scenario")
[ "$(echo "$R" | jqr '.readiness.model.state')" = "VERIFIED" ] \
  && pass "readiness reports verified model" "$(echo "$R" | jqr '.readiness.model.name')" \
  || fail "readiness reports verified model" "$(echo "$R" | jqr '.readiness.model.state')"

kill "$MOCK_PID" 2>/dev/null
sleep 0.5
V2=$(curl -s -o "$TMP/v2.json" -w '%{http_code}' -b "$COOKIE" -X POST "$BASE/api/settings/profiles/$(python3 -c 'import urllib.parse,sys;print(urllib.parse.quote(sys.argv[1],safe=""))' "$PROFILE")/verify" \
  -H 'content-type: application/json' -d '{}')
[ "$V2" = "502" ] && pass "failed call is not marked verified" "HTTP 502" || fail "failed call is not marked verified" "HTTP $V2"

T=$(curl -s -o "$TMP/task.json" -w '%{http_code}' -b "$COOKIE" -X POST "$BASE/api/tasks" \
  -H 'content-type: application/json' -d '{"title":"verify guard","goal":"g"}')
CODE=$(jq -r '.code' "$TMP/task.json" 2>/dev/null)
[ "$T" = "409" ] && [ "$CODE" = "MODEL_NOT_VERIFIED" ] \
  && pass "business task blocked until model verified" "$CODE" \
  || fail "business task blocked until model verified" "HTTP $T $CODE"

# Restore the deployment default so later suites are unaffected.
curl -s -b "$COOKIE" -X PUT "$BASE/api/settings" -H 'content-type: application/json' \
  -d '{"modelProfile":"bank-default"}' >/dev/null

echo "Model verification E2E summary: passed=$PASS failed=$FAIL"
[ "$FAIL" = "0" ]
