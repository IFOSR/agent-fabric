"""Read-only capture of the authorized live case; never updates runtime state."""
import collections
import datetime
import json
import pathlib
import sqlite3

ROOT = pathlib.Path(__file__).resolve().parents[4]
OUT = pathlib.Path(__file__).resolve().parent
TASK = "task_dc70e68e407b"
db = sqlite3.connect(f"file:{ROOT / 'var-rust/db/af.sqlite'}?mode=ro", uri=True)
db.row_factory = sqlite3.Row


def rows(sql, args=(TASK,)):
    return [dict(row) for row in db.execute(sql, args)]


captured = datetime.datetime.now(datetime.timezone.utc).isoformat()
reviews = rows("SELECT id,result_id,decision,feedback,standard_reviews,created_at "
               "FROM result_reviews WHERE task_id=? ORDER BY created_at")
for review in reviews:
    standards = json.loads(review.pop("standard_reviews"))
    review["standardReviews"] = standards
    review["verdicts"] = dict(collections.Counter(s.get("verdict", "unknown") for s in standards))
(OUT / "accepted-reviews-progress.json").write_text(
    json.dumps({"capturedAt": captured, "reviews": reviews}, ensure_ascii=False, indent=2) + "\n")

progress = {
    "capturedAt": captured,
    "task": rows("SELECT id,status,scenario_revision_id,updated_at FROM tasks WHERE id=?")[0],
    "nodes": rows("SELECT node_id,assignee,status,execution_id FROM plan_nodes WHERE task_id=? "
                  "AND plan_version=(SELECT plan_version FROM tasks WHERE id=?) ORDER BY node_id", (TASK, TASK)),
    "results": rows("SELECT id,plan_node_id,review_state,summary,unresolved,dependency_refs,task_contract_id,superseded_by "
                    "FROM execution_results WHERE task_id=? ORDER BY created_at"),
    "mainToolCalls": rows("SELECT tc.tool_name,tc.state,count(*) count FROM tool_calls tc "
                          "JOIN executions e ON e.id=tc.execution_id WHERE tc.task_id=? AND e.role='main' "
                          "GROUP BY tc.tool_name,tc.state ORDER BY tc.tool_name,tc.state"),
    "toolCallsByRole": rows("SELECT e.role,tc.tool_name,tc.state,count(*) count FROM tool_calls tc "
                            "JOIN executions e ON e.id=tc.execution_id WHERE tc.task_id=? "
                            "GROUP BY e.role,tc.tool_name,tc.state ORDER BY e.role,tc.tool_name,tc.state"),
    "failedCalls": rows("SELECT execution_id,tool_name,error,created_at FROM tool_calls "
                        "WHERE task_id=? AND state='FAILED' ORDER BY created_at"),
    "deliverables": rows("SELECT id,form,status,title,artifact_version_id,created_at,delivered_at "
                         "FROM deliverables WHERE task_id=? ORDER BY created_at"),
    "recentCalls": rows("SELECT execution_id,tool_name,state,error,created_at FROM tool_calls "
                        "WHERE task_id=? ORDER BY created_at DESC LIMIT 10"),
    "pendingUserRequests": rows("SELECT id,title,body FROM human_requests WHERE task_id=? AND status='PENDING'"),
    "artifacts": rows("SELECT id,kind,name,current_version,created_at FROM artifacts WHERE task_id=?"),
}
specs = rows("SELECT node_id,assignee,standards,contract_id,standard_digest FROM task_specs "
             "WHERE task_id=? AND plan_version=(SELECT plan_version FROM tasks WHERE id=?)",
             (TASK, TASK))
completed_nodes = {n["node_id"] for n in progress["nodes"] if n["status"] == "DONE"}
contracts = {s["node_id"]: s["contract_id"] for s in specs}
accepted = {r["plan_node_id"]: r for r in progress["results"]
            if r["review_state"] in ("ACCEPTED", "VERIFIED")
            and r["plan_node_id"] in completed_nodes
            and not r["superseded_by"]
            and r["task_contract_id"] == contracts.get(r["plan_node_id"])}
# An accepted row can remain immutable while an upstream node is reopened.
# Exclude such descendants until their new dependency versions are reviewed.
while True:
    stale = [node for node, result in accepted.items()
             if any(accepted.get(dep["nodeId"], {}).get("id") != dep["resultId"]
                    for dep in json.loads(result["dependency_refs"]))]
    if not stale:
        break
    for node in stale:
        del accepted[node]
standard_ids = {s["node_id"]: {item["id"] for item in json.loads(s["standards"])} for s in specs}
review_coverage = []
for node, result in accepted.items():
    decision = next((r for r in reversed(reviews) if r["result_id"] == result["id"]
                     and r["decision"] in ("accept", "self_verify")), None)
    reviewed_ids = {s["standardId"] for s in decision["standardReviews"]} if decision else set()
    review_coverage.append({"nodeId": node, "resultId": result["id"],
                            "missingStandardIds": sorted(standard_ids.get(node, set()) - reviewed_ids),
                            "hasAcceptanceRecord": decision is not None})
business_tools = {"af.calculate", "af.finding_commit", "af.web_fetch", "af.web_search", "af.deliver_self"}
progress["checks"] = {
    "expectedModules": 8,
    "currentModuleCount": len(progress["nodes"]),
    "standardCount": sum(len(json.loads(s["standards"])) for s in specs),
    "acceptedModules": sorted(accepted),
    "acceptanceCoverage": review_coverage,
    "mainAssignedBusinessNodes": [n["node_id"] for n in progress["nodes"] if n["assignee"] == "main"],
    "mainBusinessToolCalls": [r for r in progress["mainToolCalls"] if r["tool_name"] in business_tools],
    "fallbackAssignments": [n["node_id"] for n in progress["nodes"] if n["assignee"] == "credit-generalist"],
    "allRequiredNodesDone": len(progress["nodes"]) == 8 and len(accepted) == 8,
    "deliveredCount": sum(d["status"] == "DELIVERED" for d in progress["deliverables"]),
}
(OUT / "diagnostic-progress.json").write_text(json.dumps(progress, ensure_ascii=False, indent=2) + "\n")
print(json.dumps({"task": progress["task"], "nodes": progress["nodes"],
                  "checks": progress["checks"],
                  "pendingUserRequests": len(progress["pendingUserRequests"]),
                  "artifactCounts": dict(collections.Counter(a["kind"] for a in progress["artifacts"])),
                  "recentCalls": progress["recentCalls"][:3]},
                 ensure_ascii=False))
