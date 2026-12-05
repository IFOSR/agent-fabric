//! Read-only, version-bound projections for the delivery workspace.
use crate::db::{get_all_json, get_json, Db};
use anyhow::{anyhow, Result};
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::collections::BTreeSet;

fn parsed(value: &Value) -> Value {
    value
        .as_str()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_else(|| value.clone())
}
fn list(value: &Value) -> Vec<Value> {
    parsed(value).as_array().cloned().unwrap_or_default()
}
fn text(value: &Value) -> &str {
    value.as_str().unwrap_or("")
}
fn strings(value: &Value) -> Vec<String> {
    list(value)
        .iter()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect()
}

pub(crate) fn versions(conn: &Connection, task: &str) -> Result<Vec<Value>> {
    let mut rows = get_all_json(conn, "SELECT id,title,form,status,artifact_version_id AS artifactVersionId,created_at AS createdAt,revision_of AS revisionOf,digest AS fingerprint,NULL AS artifactId
        FROM deliverables WHERE task_id=?
        UNION ALL SELECT 'artifact:'||av.id,av.name,'report','LEGACY',av.id,av.created_at,NULL,av.blob_digest,av.artifact_id
        FROM artifact_versions av WHERE av.task_id=? AND av.kind='report'
        AND NOT EXISTS(SELECT 1 FROM deliverables d WHERE d.task_id=av.task_id AND d.artifact_version_id=av.id)
        ORDER BY createdAt,id", params![task,task])?;
    // Only explicit revision links (or versions of one legacy artifact) form
    // a series. Similar titles and chronological adjacency prove no lineage.
    let original = rows.clone();
    for row in &mut rows {
        let mut current = &*row;
        let mut seen = BTreeSet::new();
        let mut previous = None;
        while let Some(parent) = current["revisionOf"].as_str().and_then(|id|original.iter().find(|v|v["id"]==id)) {
            if !seen.insert(text(&parent["id"]).to_string()) { break; }
            if previous.is_none() { previous=Some(parent["id"].clone()); }
            current=parent;
        }
        let root = current["id"].clone();
        let artifact = row["artifactId"].as_str();
        let legacy: Vec<&Value> = original.iter().filter(|v|artifact.is_some() && v["artifactId"].as_str()==artifact).collect();
        let (series,number) = if artifact.is_some() {
            let n=legacy.iter().position(|v|v["id"]==row["id"]).unwrap_or(0);
            previous=n.checked_sub(1).map(|i|legacy[i]["id"].clone());
            (legacy.first().map(|v|v["id"].clone()).unwrap_or(root), n+1)
        } else { (root,seen.len()+1) };
        row["seriesId"]=series;
        row["number"]=json!(number);
        row["previousId"]=json!(previous);
    }
    for i in 0..rows.len() {
        let latest=rows.iter().rev().find(|v|v["seriesId"]==rows[i]["seriesId"]).map(|v|v["id"].clone());
        rows[i]["seriesCurrentId"]=json!(latest);
    }
    Ok(rows)
}

struct Edition {
    row: Value,
    snapshot: Value,
    content: Value,
    meta: Value,
    sections: Vec<Value>,
    effective: Value,
    revision: Option<Value>,
}
fn edition(conn: &Connection, task: &str, version: &Value) -> Result<Edition> {
    let row = if text(&version["id"]).starts_with("artifact:") {
        json!({"created_at":version["createdAt"]})
    } else {
        get_json(
            conn,
            "SELECT * FROM deliverables WHERE task_id=? AND id=?",
            params![task, text(&version["id"])],
        )?
        .ok_or_else(|| anyhow!("交付版本不存在"))?
    };
    let artifact = get_json(
        conn,
        "SELECT meta FROM artifact_versions WHERE task_id=? AND id=?",
        params![task, text(&version["artifactVersionId"])],
    )?
    .unwrap_or(Value::Null);
    let meta = parsed(&artifact["meta"]);
    let snapshot = parsed(&row["snapshot"]);
    let content = parsed(&row["content"]);
    let revision_id = snapshot["scenario"]["revisionId"]
        .as_str()
        .or_else(|| meta["assurance"]["revisionId"].as_str());
    // A missing historical binding is explicitly unavailable; never substitute
    // today's scenario for a historical delivery's rules.
    let revision = if let Some(id) = revision_id {
        get_json(conn,"SELECT r.id,r.created_at,r.effective,(SELECT COUNT(*) FROM scenario_revisions p WHERE p.scenario_id=r.scenario_id AND p.rowid<=r.rowid) AS version FROM scenario_revisions r WHERE r.id=?",params![id])?
    } else {
        None
    };
    let effective = revision
        .as_ref()
        .map(|r| parsed(&r["effective"]))
        .unwrap_or(Value::Null);
    let sections = if content["sections"].is_array() {
        list(&content["sections"])
    } else {
        list(&meta["sections"])
    };
    let sections = if sections.is_empty() {
        list(&snapshot["adopted"]).iter().enumerate().map(|(i,r)| json!({"key":format!("module-{i}"),"title":r["title"],"status":"done","resultIds":[r["resultId"]],"findingIds":r["findingIds"]})).collect()
    } else {
        sections
    };
    Ok(Edition {
        row,
        snapshot,
        content,
        meta,
        sections,
        effective,
        revision,
    })
}
fn selected<'a>(
    versions: &'a [Value],
    requested: Option<&str>,
) -> Result<Option<(usize, &'a Value)>> {
    if let Some(id) = requested {
        return versions
            .iter()
            .enumerate()
            .find(|(_, v)| v["id"] == id)
            .map(Some)
            .ok_or_else(|| anyhow!("交付版本不存在"));
    }
    Ok(versions
        .iter()
        .enumerate()
        .rev()
        .find(|(_, v)| v["status"] != "SUPERSEDED")
        .or_else(|| versions.iter().enumerate().next_back()))
}
fn readable(raw: &str, effective: &Value) -> String {
    let mut out = raw.to_string();
    for (field, label) in [("knowledge", "title"), ("rules", "businessMeaning")] {
        for item in effective[field].as_array().into_iter().flatten() {
            let (id, name) = (text(&item["id"]), text(&item[label]));
            if !id.is_empty() && !name.is_empty() {
                out = out.replace(id, name);
            }
        }
    }
    out
}
fn material_name(name: &str, meta: &Value, effective: &Value) -> String {
    let title = meta["title"].as_str().unwrap_or(name);
    let stem = title.split('.').next().unwrap_or(title);
    if stem.len() >= 24 && stem.chars().all(|c| c.is_ascii_hexdigit()) {
        let host = reqwest::Url::parse(text(&meta["url"]))
            .ok()
            .and_then(|u| u.host_str().map(str::to_string));
        let policy: crate::source::AuthorityPolicy =
            serde_json::from_value(effective["authority"].clone()).unwrap_or_default();
        return match host.as_deref() {
            Some(h) => match policy.host_label(h) {
                Some(label) => format!("{label} · 原始文件"),
                None => format!("{h} · 原始文件"),
            },
            None => "留存的原始材料".into(),
        };
    }
    if title.is_empty() {
        "留存的原始材料".into()
    } else {
        title.into()
    }
}

fn role_name(effective: &Value, role: &str) -> String {
    effective["roles"][role]["name"]
        .as_str()
        .unwrap_or(match role {
            "main" => "主 Agent",
            _ => "专业 Agent",
        })
        .to_string()
}
fn module_summaries(
    conn: &Connection,
    task: &str,
    edition: &Edition,
    section: &Value,
) -> Result<Vec<Value>> {
    let mut out = Vec::new();
    for id in strings(&section["resultIds"]) {
        let row=get_json(conn,"SELECT id,execution_id,created_at,
            json_extract(frozen,'$.candidate.findings[0].statement') AS conclusion,
            json_extract(frozen,'$.candidate.unresolved') AS limitations,
            json_extract(frozen,'$.candidate.contract.assignee') AS role,
            json_extract(frozen,'$.candidate.presentationRequirements.requirement') AS requirement,
            json_extract(frozen,'$.candidate.contract.scope') AS scope,
            json_extract(frozen,'$.contentDigest') AS contentDigest,candidate_digest AS candidateDigest
            FROM execution_results WHERE task_id=? AND id=?",params![task,id])?;
        if let Some(r) = row {
            let adopted = list(&edition.snapshot["adopted"])
                .into_iter()
                .find(|a| a["resultId"] == id)
                .or_else(|| {
                    list(&edition.meta["adoptedResults"])
                        .into_iter()
                        .find(|a| a["resultId"] == id)
                })
                .unwrap_or(Value::Null);
            out.push(json!({"id":id,"conclusion":readable(text(&r["conclusion"]),&edition.effective),
                "requirement":readable(r["requirement"].as_str().unwrap_or(text(&r["scope"])),&edition.effective),
                "owner":role_name(&edition.effective,text(&r["role"])),"ownerRole":r["role"],"reviewState":adopted["reviewState"],
                "contentDigest":r["contentDigest"],"candidateDigest":r["candidateDigest"],
                "limitations":list(&r["limitations"]).iter().map(|v|readable(text(v),&edition.effective)).collect::<Vec<_>>() }));
        }
    }
    Ok(out)
}
fn section_rows(conn: &Connection, task: &str, edition: &Edition) -> Result<Vec<Value>> {
    edition.sections.iter().enumerate().map(|(i,s)| {
        let modules=module_summaries(conn,task,edition,s)?;
        let accepted=!modules.is_empty() && modules.iter().all(|m| matches!(m["reviewState"].as_str(),Some("ACCEPTED"|"VERIFIED")));
        let conclusion=modules.iter().find_map(|m| m["conclusion"].as_str().filter(|s|!s.is_empty())).unwrap_or("");
        let contributors = modules.iter().map(|m| (text(&m["owner"]), text(&m["ownerRole"]))).collect::<BTreeSet<_>>();
        Ok(json!({"index":i,"key":s["key"],"title":s["title"],"status":s["status"],"accepted":accepted,
            "conclusion":conclusion,"requirement":modules.first().map(|m|&m["requirement"]),
            "owners":modules.iter().map(|m|text(&m["owner"]).to_string()).collect::<BTreeSet<_>>(),
            "contributors":contributors.iter().map(|(name, role)| json!({"name":name,"role":role})).collect::<Vec<_>>(),
            "limitationCount":modules.iter().map(|m|list(&m["limitations"]).len()).sum::<usize>(),
            "limitationPreview":modules.iter().flat_map(|m|list(&m["limitations"])).take(2).collect::<Vec<_>>(),
            "fingerprint":modules.iter().map(|m|json!([m["contentDigest"],m["candidateDigest"]])).collect::<Vec<_>>(),
            "findingCount":list(&s["findingIds"]).len()}))
    }).collect()
}

pub fn overview(db: &Db, task: &str, requested: Option<&str>) -> Result<Value> {
    overview_conn(&db.read_conn(), task, requested)
}

pub(crate) fn overview_conn(conn: &Connection, task: &str, requested: Option<&str>) -> Result<Value> {
    let task_row = get_json(
        &conn,
        "SELECT title,goal,status,event_seq FROM tasks WHERE id=?",
        params![task],
    )?
    .ok_or_else(|| anyhow!("任务不存在"))?;
    let versions = versions(&conn, task)?;
    let current = selected(&versions, None)?.map(|(_, v)| v["id"].clone());
    let requests=get_all_json(&conn,"SELECT id,title,body FROM human_requests WHERE task_id=? AND status='PENDING' ORDER BY created_at",params![task])?;
    let Some((_index, version)) = selected(&versions, requested)? else {
        return Ok(
            json!({"cursor":task_row["event_seq"],"versions":[],"selected":null,"sections":[],"requests":requests,"goal":task_row["goal"]}),
        );
    };
    let edition = edition(&conn, task, version)?;
    let mut sections = section_rows(&conn, task, &edition)?;
    let previous_version = version["previousId"].as_str().and_then(|id|versions.iter().find(|v|v["id"]==id));
    let previous = previous_version.map(|v|edition_at(&conn,task,v)).transpose()?;
    let mut changes = Vec::new();
    for s in &mut sections {
        let old = previous
            .as_ref()
            .and_then(|rows| rows.iter().find(|old| old["key"] == s["key"]));
        let change = match old {
            None if previous.is_some() => Some("added"),
            Some(old)
                if old["fingerprint"] != s["fingerprint"]
                    || old["conclusion"] != s["conclusion"]
                    || old["title"] != s["title"] =>
            {
                let content_same = list(&old["fingerprint"])
                    .iter()
                    .map(|f| f[0].clone())
                    .collect::<Vec<_>>()
                    == list(&s["fingerprint"])
                        .iter()
                        .map(|f| f[0].clone())
                        .collect::<Vec<_>>();
                Some(if content_same && old["conclusion"] == s["conclusion"] {
                    "basis"
                } else {
                    "content"
                })
            }
            _ => None,
        };
        s["change"] = json!(change);
        if let Some(kind) = change {
            changes.push(json!({"title":s["title"],"kind":kind,"before":old.map(|r|&r["conclusion"]),"after":s["conclusion"]}));
        }
        s.as_object_mut().unwrap().remove("fingerprint");
    }
    if let Some(previous) = previous {
        for old in previous {
            if !sections.iter().any(|s| s["key"] == old["key"]) {
                changes.push(
                    json!({"title":old["title"],"kind":"removed","before":old["conclusion"]}),
                );
            }
        }
    }
    if previous_version.is_some_and(|p|p["fingerprint"]!=version["fingerprint"])
        && changes.is_empty()
    {
        changes.push(json!({"title":"交付正文或附属内容","kind":"content","after":"该版本的完整交付内容已变化。可切换上一版阅读原文进行核对。"}));
    }
    let confirmation=get_json(&conn,"SELECT a.occurred_at AS at,a.actor_id AS actorId FROM audit_events a WHERE a.task_id=? AND ((a.type IN ('report.confirmed','report.archived') AND json_extract(a.payload,'$.reportVersionId')=?) OR (a.type IN ('delivery.confirmed','delivery.archived') AND json_extract(a.payload,'$.artifactVersionId')=?)) ORDER BY a.seq DESC LIMIT 1",params![task,text(&version["artifactVersionId"]),text(&version["artifactVersionId"])])?;
    let review = crate::snapshot::report_review_state(&conn, task)?;
    // Each deliverable carries its own review position: a report from an
    // earlier round must stay confirmable while a later round runs.
    let review_state = if confirmation.is_some() {
        "confirmed"
    } else if version["status"] == "READY"
        || review
            .as_ref()
            .is_some_and(|r| r["versionId"] == version["artifactVersionId"] && r["state"] == "pending")
    {
        "pending"
    } else {
        "unconfirmed"
    };
    Ok(
        json!({"cursor":task_row["event_seq"],"versions":versions,"currentId":current,"goal":task_row["goal"],"requests":requests,
        "selected":{"id":version["id"],"number":version["number"],"seriesId":version["seriesId"],"seriesCurrentId":version["seriesCurrentId"],"title":version["title"],"form":version["form"],"status":version["status"],"createdAt":version["createdAt"],"artifactVersionId":version["artifactVersionId"],
            "reviewState":review_state,"confirmedBy":confirmation,"reviewReason":edition.row["review_reason"],
            "summary":readable(text(&edition.content["note"]),&edition.effective),
            // The snapshot keeps structured {nodeId, reason} entries; the reader
            // only needs the sentence. Hand the client plain strings so it never
            // has to guess the shape per delivery.
            "limitedReasons":list(&edition.snapshot["limitedReasons"]).iter().filter_map(|reason| {
                reason["reason"].as_str().or_else(|| reason.as_str()).map(str::trim).filter(|text| !text.is_empty()).map(str::to_string)
            }).collect::<Vec<_>>(),
            "text":edition.content["text"],"data":edition.content["data"],"checks":edition.content["checks"],"explanations":edition.content["explanations"],"receiptState":edition.content["receipt"]["state"],
            "requirementVersion":edition.snapshot["requirementVersion"].as_i64().or_else(||edition.meta["requirementVersion"].as_i64()),
            "scenarioName":edition.effective["business"]["name"],"scenarioVersion":edition.revision.as_ref().map(|r|&r["version"]),
            "scenarioCreatedAt":edition.revision.as_ref().map(|r|&r["created_at"]),"basisAvailable":!edition.effective.is_null()},
        "sections":sections,"changes":changes,"previousNumber":previous_version.map(|v|&v["number"])}),
    )
}
fn edition_at(conn: &Connection, task: &str, version: &Value) -> Result<Vec<Value>> {
    section_rows(conn, task, &edition(conn, task, version)?)
}

fn collect_rule_ids(value: &Value, ids: &mut BTreeSet<String>) {
    match value {
        Value::Object(fields) => {
            for (key, v) in fields {
                if key == "ruleId" {
                    if let Some(id) = v.as_str() {
                        ids.insert(id.to_string());
                    }
                }
                collect_rule_ids(v, ids);
            }
        }
        Value::Array(items) => {
            for v in items {
                collect_rule_ids(v, ids);
            }
        }
        _ => {}
    }
}

pub fn basis(db: &Db, task: &str, version_id: &str, section_index: usize) -> Result<Value> {
    let conn = db.read_conn();
    let versions = versions(&conn, task)?;
    let (_, version) =
        selected(&versions, Some(version_id))?.ok_or_else(|| anyhow!("交付版本不存在"))?;
    let edition = edition(&conn, task, version)?;
    let section = edition
        .sections
        .get(section_index)
        .ok_or_else(|| anyhow!("本版没有该章节"))?;
    let mut modules = Vec::new();
    let mut findings = Vec::new();
    let mut seen = BTreeSet::new();
    let mut rule_ids = BTreeSet::new();
    let mut notices = Vec::new();
    for id in strings(&section["resultIds"]) {
        let row = get_json(
            &conn,
            "SELECT * FROM execution_results WHERE task_id=? AND id=?",
            params![task, id],
        )?
        .ok_or_else(|| anyhow!("本版采用的成果记录缺失"))?;
        // Integrity only: historical material is allowed to be superseded.
        let candidate = crate::real::frozen_result_for_read(&conn, task, &row)?;
        let frozen = parsed(&row["frozen"]);
        let Some(candidate) = candidate else {
            notices.push("该成果未保存完整依据快照，无法可靠还原当时的全部依据。");
            continue;
        };
        rule_ids.extend(strings(&frozen["ruleIds"]));
        collect_rule_ids(&candidate["findings"], &mut rule_ids);
        let review=get_json(&conn,"SELECT r.feedback,r.standard_reviews,r.created_at, e.role FROM result_reviews r LEFT JOIN executions e ON e.id=r.reviewer_execution_id WHERE r.task_id=? AND r.result_id=? AND r.created_at<=? ORDER BY r.created_at DESC,r.rowid DESC LIMIT 1",params![task,id,text(&version["createdAt"])])?;
        let owner_role = text(&candidate["contract"]["assignee"]);
        modules.push(json!({"id":id,"owner":role_name(&edition.effective,owner_role),"ownerRole":owner_role,
            "requirement":readable(text(&candidate["contract"]["scope"]),&edition.effective),
            "limitations":list(&candidate["unresolved"]).iter().map(|v|readable(text(v),&edition.effective)).collect::<Vec<_>>(),
            "revisionReason":readable(text(&row["revision_reason"]),&edition.effective),"producedAt":row["created_at"],"checks":candidate["semanticReview"],"review":review.as_ref().map(|r|json!({"feedback":readable(text(&r["feedback"]),&edition.effective),"at":r["created_at"],"reviewer":role_name(&edition.effective,text(&r["role"])),"reviewerRole":r["role"]}))}));
        for f in list(&candidate["findings"]) {
            if !seen.insert(text(&f["id"]).to_string()) {
                continue;
            }
            let mut evidence = Vec::new();
            for eid in strings(&f["evidenceRefs"]) {
                let expected = &candidate["evidence"][&eid];
                let e=get_json(&conn,"SELECT e.*,av.name AS material_name,av.meta AS material_meta,av.blob_digest AS material_digest FROM evidence e LEFT JOIN artifact_versions av ON av.id=e.material_version_id AND av.task_id=e.task_id WHERE e.task_id=? AND e.id=?",params![task,eid])?;
                match e {
                    Some(e) if !expected.is_null() && e["digest"]==expected["digest"] && e["authority"]==expected["authority"] => {
                        let meta=parsed(&e["material_meta"]);
                        evidence.push(json!({"id":eid,"name":material_name(text(&e["material_name"]),&meta,&edition.effective),"quote":e["quote"],"locator":parsed(&e["locator"]),"authority":expected["authority"],"sourceUrl":meta["url"],"materialVersionId":e["material_version_id"]}));
                    },
                    _=>evidence.push(json!({"id":eid,"unavailable":true,"name":"原始证据暂无法还原","reason":"原证据记录缺失或已变化，未用当前内容替代历史依据。"})),
                }
            }
            findings.push(json!({"id":f["id"],"statement":readable(text(&f["statement"]),&edition.effective),"claims":f["claims"],"evidence":evidence}));
        }
    }
    // Legacy reports may retain a report-level assurance snapshot even without
    // frozen modules. Only that immutable copy may supply historical findings.
    if modules.is_empty() && findings.is_empty() {
        let ids = strings(&section["findingIds"]);
        for f in list(&edition.meta["assurance"]["findings"]) {
            if ids.iter().any(|id| f["id"] == *id) {
                let eids = strings(&f["evidence_refs"]);
                let evidence=list(&edition.meta["assurance"]["evidence"]).into_iter().filter(|e|eids.iter().any(|id|e["id"]==*id)).map(|e|json!({"id":e["id"],"name":e["source_title"],"quote":e["quote"],"locator":parsed(&e["locator"]),"authority":e["authority"]})).collect::<Vec<_>>();
                findings.push(json!({"id":f["id"],"statement":f["statement"],"claims":parsed(&f["claims"]),"evidence":evidence}));
            }
        }
        if findings.is_empty() {
            notices.push("该历史版本没有保存可展开的结论依据，请结合报告原文与审计记录核查。");
        }
    }
    let rules=list(&edition.effective["rules"]).into_iter().filter(|r|rule_ids.contains(text(&r["id"]))).map(|r|{
        let source=list(&edition.effective["knowledge"]).into_iter().find(|k|k["id"]==r["sourceRef"]);
        json!({"id":r["id"],"title":r["businessMeaning"],"check":r["check"],"metric":r["metric"],"op":r["op"],"value":r["value"],"expr":r["expr"],"inputs":r["inputs"],"unit":r["unit"],"sourceTitle":source.as_ref().map(|k|&k["title"]),"sourceText":source.as_ref().map(|k|&k["text"]),"sourceRef":source.as_ref().map(|k|&k["sourceRef"]),"authority":r["authority"],"status":r["status"]})
    }).collect::<Vec<_>>();
    Ok(
        json!({"title":section["title"],"modules":modules,"findings":findings,"rules":rules,"authority":edition.effective["authority"],"notices":notices}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn independent_deliveries_are_not_revisions_and_diff_uses_explicit_parent() {
        let dir=std::env::temp_dir().join(format!("af-delivery-series-{}",uuid::Uuid::new_v4()));
        let db=Db::open(&dir.join("af.sqlite")).unwrap();
        db.write(|tx| {
            tx.tx.execute("INSERT INTO tasks(id,title,goal,owner_id,status,scenario_id,scenario_snapshot_id,created_at,updated_at) VALUES ('t','task','goal','u','ACTIVE','s','s','2026-01-01','2026-01-01')",[])?;
            for (id,parent,title,at) in [("a",None,"主营业务","2026-01-01"),("b",None,"盈利分析","2026-01-02"),("a2",Some("a"),"主营业务（修订）","2026-01-03")] {
                tx.tx.execute("INSERT INTO deliverables(id,task_id,form,status,title,content,result_refs,snapshot,digest,revision_of,created_by_execution_id,created_at) VALUES (?,'t','answer','DELIVERED',?,?,'[]','{}',?,?,'e',?)",params![id,title,json!({"text":title}).to_string(),id,parent,at])?;
            }
            Ok(())
        }).unwrap();
        let independent=overview(&db,"t",Some("b")).unwrap();
        assert_eq!(independent["selected"]["number"],1);
        assert_eq!(independent["selected"]["seriesId"],"b");
        assert!(independent["previousNumber"].is_null());
        assert_eq!(independent["changes"],json!([]));
        let revised=overview(&db,"t",Some("a2")).unwrap();
        assert_eq!(revised["selected"]["seriesId"],"a");
        assert_eq!(revised["selected"]["number"],2);
        assert_eq!(revised["previousNumber"],1);
        assert_eq!(revised["versions"][1]["seriesCurrentId"],"b");
        assert_eq!(revised["versions"][2]["previousId"],"a");
        drop(db);std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn delivery_versions_keep_frozen_legacy_evidence_and_reject_foreign_ids() {
        let dir = std::env::temp_dir().join(format!("af-delivery-view-{}", uuid::Uuid::new_v4()));
        let db = Db::open(&dir.join("af.sqlite")).unwrap();
        db.write(|tx| {
            for task in ["t","other"] {
                tx.tx.execute("INSERT INTO tasks(id,title,goal,owner_id,status,scenario_id,scenario_snapshot_id,created_at,updated_at) VALUES (?,'验收任务','核对原文','u','REVIEWING','s','s','2026-01-01','2026-01-01')",params![task])?;
            }
            tx.tx.execute("INSERT INTO artifacts(id,task_id,kind,name,current_version,created_at) VALUES ('a','t','report','报告',2,'2026-01-01')",[])?;
            for (n,statement) in [(1,"旧版结论"),(2,"新版结论")] {
                let meta=json!({"sections":[{"key":"a","title":"分析","findingIds":["f"]}],"assurance":{"findings":[{"id":"f","statement":statement,"claims":"[]","evidence_refs":"[\"ev\"]"}],"evidence":[{"id":"ev","source_title":format!("第{n}版原文"),"quote":statement,"authority":"A","locator":{"page":n}}]}});
                tx.tx.execute("INSERT INTO artifact_versions(id,artifact_id,task_id,version,kind,name,blob_digest,mime,size,meta,created_at) VALUES (?,'a','t',?,'report','报告',?,'text/markdown',10,?,?)",params![format!("v{n}"),n,format!("digest{n}"),meta.to_string(),format!("2026-01-0{n}")])?;
            }
            Ok(())
        }).unwrap();
        let latest = overview(&db, "t", None).unwrap();
        assert_eq!(latest["selected"]["id"], "artifact:v2");
        assert_eq!(latest["selected"]["number"], 2);
        assert_eq!(latest["previousNumber"], 1);
        assert_eq!(latest["changes"][0]["kind"], "content");
        let old = overview(&db, "t", Some("artifact:v1")).unwrap();
        assert_eq!(old["selected"]["number"], 1);
        assert_eq!(old["selected"]["basisAvailable"], false);
        let old_basis = basis(&db, "t", "artifact:v1", 0).unwrap();
        assert_eq!(old_basis["findings"][0]["statement"], "旧版结论");
        assert_eq!(old_basis["findings"][0]["evidence"][0]["quote"], "旧版结论");
        assert!(overview(&db, "other", Some("artifact:v1")).is_err());
        assert!(basis(&db, "other", "artifact:v1", 0).is_err());
        assert!(basis(&db, "t", "artifact:v1", 9).is_err());
        assert!(overview(&db, "other", None).unwrap()["selected"].is_null());
        db.write(|tx| {
            tx.tx.execute("INSERT INTO deliverables(id,task_id,form,status,title,content,result_refs,snapshot,digest,created_by_execution_id,created_at) VALUES ('check','other','material_check','DELIVERED','材料核对',?,'[]','{}','digest','exec','2026-01-03')",params![json!({"checks":[{"item":"授权书","result":"缺失","note":"需补充签字盖章页"}],"explanations":["按用户提交清单核查"]}).to_string()])?;
            Ok(())
        }).unwrap();
        let check = overview(&db, "other", None).unwrap();
        assert_eq!(check["selected"]["checks"][0]["result"], "缺失");
        assert_eq!(check["selected"]["explanations"][0], "按用户提交清单核查");
        assert!(check["selected"]["artifactVersionId"].is_null());
        drop(db);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
