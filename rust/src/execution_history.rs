//! Task-scoped plan history. Index reads are small; a selected graph is loaded
//! separately. Archived graphs never consult the current task's plan/results.
use crate::db::{get_all_json, get_json, Db};
use anyhow::{anyhow, Result};
use rusqlite::{params, Connection};
use serde_json::{json, Value};

fn parsed(v: &Value, fallback: Value) -> Value {
    v.as_str().and_then(|s| serde_json::from_str(s).ok()).unwrap_or(fallback)
}

pub fn index(db: &Db, task: &str) -> Result<Value> {
    let conn = db.read_conn();
    let plans = get_all_json(&conn, "WITH plans AS (
        SELECT p.version,p.created_at AS createdAt,p.source_message_id,
          COALESCE(p.source_message_id,(SELECT m.id FROM messages m WHERE m.task_id=p.task_id AND m.sender='user' AND m.created_at<=p.created_at ORDER BY m.created_at DESC,m.rowid DESC LIMIT 1)) AS messageId,
          (SELECT COUNT(*) FROM plan_nodes n WHERE n.task_id=p.task_id AND n.plan_version=p.version) AS nodeCount,
          (SELECT COUNT(*) FROM plan_nodes n WHERE n.task_id=p.task_id AND n.plan_version=p.version AND n.status='DONE') AS doneCount
        FROM plan_versions p WHERE p.task_id=?)
        SELECT p.version,p.createdAt,p.messageId,p.nodeCount,p.doneCount,
          substr(m.content,1,240) AS question,m.created_at AS messageAt,
          CASE WHEN p.source_message_id IS NULL THEN 'time_inferred' ELSE 'recorded_context' END AS association
        FROM plans p LEFT JOIN messages m ON m.task_id=? AND m.id=p.messageId AND m.sender='user' ORDER BY p.version",params![task,task])?;
    Ok(json!({"currentVersion":plans.last().map(|p|&p["version"]),"plans":plans}))
}

/// Called in the same transaction that replaces a plan, before any statuses
/// are changed. Does not alter business execution or review decisions.
pub fn archive_current(conn: &Connection, task: &str, at: &str) -> Result<()> {
    let current = get_json(conn,"SELECT version FROM plan_versions WHERE task_id=? AND graph_snapshot IS NULL AND version=(SELECT MAX(version) FROM plan_versions WHERE task_id=?)",params![task,task])?;
    if let Some(row) = current {
        let version = row["version"].as_i64().unwrap_or(0);
        let graph = project(conn,task,version,at,true)?;
        conn.execute("UPDATE plan_versions SET graph_snapshot=? WHERE task_id=? AND version=? AND graph_snapshot IS NULL",params![serde_json::to_string(&graph)?,task,version])?;
    }
    Ok(())
}

pub fn record_context(conn: &Connection, task: &str, version: i64) -> Result<()> {
    conn.execute("UPDATE plan_versions SET source_message_id=(SELECT id FROM messages WHERE task_id=? AND sender='user' ORDER BY created_at DESC,rowid DESC LIMIT 1) WHERE task_id=? AND version=?",params![task,task,version])?;
    Ok(())
}

pub fn graph(db: &Db, task: &str, version: i64) -> Result<Value> {
    let conn = db.read_conn();
    let row = get_json(&conn,"SELECT graph_snapshot,COALESCE((SELECT created_at FROM plan_versions n WHERE n.task_id=p.task_id AND n.version>p.version ORDER BY n.version LIMIT 1),?) AS until FROM plan_versions p WHERE task_id=? AND version=?",params![crate::db::now_iso(),task,version])?.ok_or_else(||anyhow!("执行记录不存在"))?;
    if let Some(saved) = row["graph_snapshot"].as_str() { return Ok(serde_json::from_str(saved)?); }
    project(&conn,task,version,row["until"].as_str().unwrap_or(""),false)
}

fn project(conn: &Connection, task: &str, version: i64, at: &str, captured: bool) -> Result<Value> {
    let rows = get_all_json(conn,"SELECT n.*,s.module_id,s.scope,s.expected_output,s.standards,s.standard_digest FROM plan_nodes n LEFT JOIN task_specs s ON s.task_id=n.task_id AND s.plan_version=n.plan_version AND s.node_id=n.node_id WHERE n.task_id=? AND n.plan_version=? ORDER BY n.rowid",params![task,version])?;
    let nodes: Vec<Value> = rows.iter().map(|n|json!({"nodeId":n["node_id"],"title":n["title"],"assignee":n["assignee"],"status":n["status"],"deps":parsed(&n["deps"],json!([])),"executionId":n["execution_id"],"spec":{"scope":n["scope"],"expectedOutput":n["expected_output"],"standards":parsed(&n["standards"],json!([])),"standardDigest":n["standard_digest"],"moduleId":n["module_id"]}})).collect();
    // Contract and execution identities distinguish reused node IDs in later conversations.
    let execs = get_all_json(conn,"SELECT e.id,e.role,e.plan_node_id,e.status,e.run_state,e.progress,e.created_at,e.updated_at FROM executions e WHERE e.task_id=? AND e.created_at<=? AND (e.id IN (SELECT execution_id FROM plan_nodes WHERE task_id=? AND plan_version=?) OR e.task_contract_id IN (SELECT contract_id FROM task_specs WHERE task_id=? AND plan_version=? AND contract_id IS NOT NULL)) ORDER BY e.created_at,e.rowid",params![task,at,task,version,task,version])?;
    let ids: Vec<&str> = execs.iter().filter_map(|e|e["id"].as_str()).collect();
    let raw_results = get_all_json(conn,"SELECT r.id,r.execution_id,r.plan_node_id,r.version,r.review_state,substr(r.summary,1,3000) AS summary,json_extract(r.frozen,'$.candidate.findings') AS frozen_findings,json_extract(r.frozen,'$.candidate.evidence') AS frozen_evidence,r.finding_refs,r.unresolved,r.created_at,
        (SELECT json_object('decision',rr.decision,'feedback',rr.feedback,'standardReviews',json(rr.standard_reviews),'reworkItems',json(rr.rework_items),'at',rr.created_at) FROM result_reviews rr WHERE rr.task_id=r.task_id AND rr.result_id=r.id AND rr.created_at<=? ORDER BY rr.created_at DESC,rr.rowid DESC LIMIT 1) AS review
        FROM execution_results r WHERE r.task_id=? AND r.created_at<=? AND r.execution_id IN (SELECT value FROM json_each(?)) ORDER BY r.created_at,r.rowid",params![at,task,at,serde_json::to_string(&ids)?])?;
    let results: Vec<Value> = raw_results.iter().map(|r| {
        let review=parsed(&r["review"],Value::Null);
        let state=if captured {r["review_state"].as_str().unwrap_or("PENDING")} else {match review["decision"].as_str(){Some("accept")=>"ACCEPTED",Some("self_verify")=>"VERIFIED",Some("rework")=>"REWORK",_=>"PENDING"}};
        json!({"id":r["id"],"executionId":r["execution_id"],"planNodeId":r["plan_node_id"],"version":r["version"],"summary":r["summary"],"findingRefs":parsed(&r["finding_refs"],json!([])),"unresolved":parsed(&r["unresolved"],json!([])),"createdAt":r["created_at"],"reviewState":state,"currentApplicable":state=="ACCEPTED"||state=="VERIFIED","review":review})
    }).collect();
    let mut findings = Vec::new();
    for r in &raw_results {
        let frozen = parsed(&r["frozen_findings"],json!([]));
        let evidence = parsed(&r["frozen_evidence"],json!([]));
        for finding in frozen.as_array().into_iter().flatten() {
            let refs = finding["evidenceRefs"].as_array();
            let adopted: Vec<Value> = evidence.as_object().into_iter().flat_map(|m|m.iter()).filter(|(id,_)|refs.is_some_and(|ids|ids.iter().any(|v|v.as_str()==Some(id.as_str())))).map(|(id,e)|json!({"id":id,"materialName":e["name"].as_str().or(e["sourceTitle"].as_str()).unwrap_or("留存原文"),"quote":e["quote"],"locator":e["locator"],"materialVersionId":e["materialVersionId"]})).collect();
            findings.push(json!({"id":finding["id"],"resultId":r["id"],"executionId":r["execution_id"],"state":"CONFIRMED","title":finding["key"],"statement":finding["statement"],"claims":finding["claims"],"evidence":adopted,"verdicts":[],"citations":[]}));
        }
    }
    let executions: Vec<Value> = execs.iter().map(|e| {
        let node=nodes.iter().find(|n|n["executionId"]==e["id"]);
        let state=node.map(|n|n["status"].as_str().unwrap_or("UNKNOWN")).unwrap_or("SUPERSEDED");
        let stage=match state {"DONE"=>"COMPLETED","RUNNING"=>"RUNNING","FAILED"=>"FAILED","PENDING"|"READY"=>"NOT_STARTED",_=>"SUPERSEDED"};
        json!({"id":e["id"],"role":e["role"],"planNodeId":e["plan_node_id"],"status":state,"stage":stage,"runState":if state=="RUNNING"{"RUNNING"}else{"IDLE"},"progress":if captured{parsed(&e["progress"],Value::Null)}else{Value::Null},"activity":[],"createdAt":e["created_at"],"updatedAt":at})
    }).collect();
    let requests = get_all_json(conn,"SELECT r.id,r.execution_id AS executionId,r.kind,r.title,r.body,r.created_at AS createdAt,
        CASE WHEN r.answered_at IS NOT NULL AND r.answered_at<=? THEN r.status ELSE 'PENDING' END AS status
        FROM human_requests r WHERE r.task_id=? AND r.created_at<=? AND r.execution_id IN (SELECT value FROM json_each(?)) ORDER BY r.created_at,r.rowid",params![at,task,at,serde_json::to_string(&ids)?])?;
    Ok(json!({"plan":{"version":version,"nodes":nodes},"executions":executions,"results":results,"findings":findings,"requests":requests,"artifacts":[],"reportReview":null,"historicalGraph":true,"captured":captured,"asOf":at}))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn setup() -> (Db,std::path::PathBuf) {
        let dir=std::env::temp_dir().join(format!("af-plan-history-{}",uuid::Uuid::new_v4()));
        let db=Db::open(&dir.join("af.sqlite")).unwrap();
        db.write(|tx| {
            for task in ["t","other"] {
                tx.tx.execute("INSERT INTO tasks(id,title,goal,owner_id,status,scenario_id,scenario_snapshot_id,created_at,updated_at) VALUES (?,'task','goal','u','ACTIVE','s','s','2026-01-01','2026-01-01')",params![task])?;
            }
            for (id,content,at) in [("m1","介绍主营业务","2026-01-01"),("m2","现在进度如何","2026-01-03"),("m3","分析盈利能力","2026-01-04")] {
                tx.tx.execute("INSERT INTO messages(id,task_id,session_id,sender,role,content,created_at) VALUES (?,'t','s','user','user',?,?)",params![id,content,at])?;
            }
            for (version,at) in [(1,"2026-01-02"),(2,"2026-01-05")] {
                tx.tx.execute("INSERT INTO plan_versions(id,task_id,version,created_by,created_at) VALUES (?,'t',?,'main',?)",params![format!("p{version}"),version,at])?;
                tx.tx.execute("INSERT INTO plan_nodes(id,task_id,plan_version,node_id,title,assignee,status,deps,requirement_version,execution_id,updated_at) VALUES (?,'t',?,'same','节点','specialist','DONE','[]',1,?,?)",params![format!("n{version}"),version,format!("e{version}"),at])?;
                tx.tx.execute("INSERT INTO executions(id,task_id,session_id,plan_node_id,role,status,run_state,cleanup_state,created_at,updated_at) VALUES (?,'t','s','same','specialist','ACCEPTED','IDLE','PRESENT',?,?)",params![format!("e{version}"),at,at])?;
                tx.tx.execute("INSERT INTO execution_results(id,task_id,execution_id,version,requirement_version,summary,findings,artifact_refs,evidence_refs,unresolved,review_state,plan_node_id,created_at) VALUES (?,'t',?,1,1,?,'[]','[]','[]','[]','ACCEPTED','same',?)",params![format!("r{version}"),format!("e{version}"),format!("第{version}次成果"),at])?;
                tx.tx.execute("INSERT INTO result_reviews(id,task_id,result_id,reviewer_execution_id,decision,standard_digest,standard_reviews,rework_items,feedback,created_at) VALUES (?,'t',?,'main','accept','digest','[]','[]','已核对',?)",params![format!("rv{version}"),format!("r{version}"),at])?;
            }
            Ok(())
        }).unwrap();
        (db,dir)
    }
    #[test]
    fn index_groups_work_by_context_without_turns_for_progress_questions() {
        let (db,dir)=setup();
        let listing=index(&db,"t").unwrap();
        assert_eq!(listing["plans"].as_array().unwrap().len(),2);
        assert_eq!(listing["plans"][0]["question"],"介绍主营业务");
        assert_eq!(listing["plans"][1]["question"],"分析盈利能力");
        assert_eq!(listing["plans"][0]["association"],"time_inferred");
        db.write(|tx|record_context(&tx.tx,"t",2)).unwrap();
        assert_eq!(index(&db,"t").unwrap()["plans"][1]["association"],"recorded_context");
        assert_eq!(index(&db,"other").unwrap()["plans"],json!([]));
        drop(db);std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn historical_plan_never_picks_later_result_with_reused_node_id() {
        let (db,dir)=setup();
        db.write(|tx| {
            tx.tx.execute("INSERT INTO result_reviews(id,task_id,result_id,reviewer_execution_id,decision,standard_digest,standard_reviews,rework_items,feedback,created_at) VALUES ('later','t','r1','main','rework','digest','[]','[]','后续修订','2026-01-06')",[])?;
            Ok(())
        }).unwrap();
        let old=graph(&db,"t",1).unwrap();
        assert_eq!(old["results"].as_array().unwrap().len(),1);
        assert_eq!(old["results"][0]["summary"],"第1次成果");
        assert_eq!(old["results"][0]["reviewState"],"ACCEPTED");
        assert_eq!(old["executions"][0]["id"],"e1");
        assert_eq!(old["captured"],false);
        assert!(graph(&db,"other",1).is_err());
        assert!(graph(&db,"t",99).is_err());
        drop(db);std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn archived_graph_is_immutable_after_later_changes() {
        let (db,dir)=setup();
        db.write(|tx|archive_current(&tx.tx,"t","2026-01-05T12:00:00Z")).unwrap();
        let before=graph(&db,"t",2).unwrap();
        assert_eq!(before["captured"],true);
        db.write(|tx| {
            tx.tx.execute("UPDATE plan_nodes SET status='RUNNING' WHERE task_id='t'",[])?;
            tx.tx.execute("UPDATE execution_results SET review_state='REWORK' WHERE id='r2'",[])?;
            archive_current(&tx.tx,"t","2026-01-06")?;
            Ok(())
        }).unwrap();
        assert_eq!(graph(&db,"t",2).unwrap(),before);
        drop(db);std::fs::remove_dir_all(dir).unwrap();
    }
}
