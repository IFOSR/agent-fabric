import json, sqlite3, pathlib, datetime

CASES = [
    ("credit-answer", "/tmp/af-phase4-credit/db/af.sqlite", "task_462830d0eb52"),
    ("credit-calculation", "/tmp/af-phase4-credit/db/af.sqlite", "task_fbc95f08d863"),
    ("credit-material-check", "/tmp/af-phase4-credit/db/af.sqlite", "task_41b02dfa5c97"),
    ("credit-document-v2", "/tmp/af-phase4-credit/db/af.sqlite", "task_d47415c07092"),
    ("credit-document-v3", "/tmp/af-phase4-credit/db/af.sqlite", "task_9ec02dbf6f3d"),
    ("credit-document-rework", "/tmp/af-phase4-credit/db/af.sqlite", "task_61c672b3ebee"),
    ("food-material-check", "/tmp/af-phase4-food/db/af.sqlite", "task_6b4664c22fbb"),
    ("food-material-check-delegated", "/tmp/af-phase4-food/db/af.sqlite", "task_339db5aed708"),
    ("food-document", "/tmp/af-phase4-food/db/af.sqlite", "task_55365898c71f"),
    ("food-document-takeover", "/tmp/af-phase4-food/db/af.sqlite", "task_1b9b8117e2a4"),
]

def ts(value):
    return datetime.datetime.fromisoformat(value.replace("Z", "+00:00"))

def load(db, task):
    conn = sqlite3.connect(db)
    rows = conn.execute("SELECT occurred_at,type,execution_id,payload FROM audit_events WHERE task_id=? ORDER BY seq", (task,)).fetchall()
    out = []
    for occurred, kind, execution, payload in rows:
        try:
            data = json.loads(payload or "{}")
        except Exception:
            data = {}
        out.append((ts(occurred), kind, execution, data))
    return out

def first(events, kind, pred=lambda d: True):
    return next((e for e in events if e[1] == kind and pred(e[3])), None)

def last(events, kind):
    return next((e for e in reversed(events) if e[1] == kind), None)

def seconds(a, b):
    return round((b[0] - a[0]).total_seconds(), 1) if a and b else None

result = []
for name, db, task in CASES:
    events = load(db, task)
    created = first(events, "task.created")
    user = first(events, "message.user")
    delivered = first(events, "delivery.created")
    confirmed = first(events, "delivery.confirmed")
    starts = [e for e in events if e[1] == "tool.started" and e[3].get("toolId") in ("af.deliver", "af.report_render") and (not delivered or e[0] <= delivered[0])]
    started = starts[-1] if starts else None
    assembled = first(events, "delivery.assembled")
    request = first(events, "request.created")
    answered = first(events, "request.answered")
    reworks = [e for e in events if e[1] == "result.reviewed" and e[3].get("decision") == "rework"]
    execs = [e for e in events if e[1] == "execution.created" and e[3].get("role") != "main"]
    usage = [e[3] for e in events if e[1] == "model.usage"]
    input_tokens = sum(int(u.get("inputTokens") or 0) for u in usage)
    output_tokens = sum(int(u.get("outputTokens") or 0) for u in usage)
    cost = sum(float(u.get("cost") or 0) for u in usage)
    result.append({
        "case": name,
        "taskId": task,
        "totalFromCreateToConfirmSeconds": seconds(created, confirmed or delivered),
        "requirementToFirstDeliverySeconds": seconds(user, delivered),
        "userWaitSeconds": seconds(request, answered),
        "modelAndToolsSeconds": round((seconds(user, delivered) or 0) - (seconds(request, answered) or 0), 1),
        "layoutAssemblySeconds": seconds(started, delivered or assembled),
        "userReviewAfterDeliverySeconds": seconds(delivered, confirmed),
        "delegatedExecutions": len(execs),
        "reworkReviews": len(reworks),
        "modelInputTokens": input_tokens,
        "modelOutputTokens": output_tokens,
        "modelCostReported": round(cost, 6),
        "deliveryForm": (delivered[3].get("form") if delivered else None),
    })
print(json.dumps(result, ensure_ascii=False, indent=2))
