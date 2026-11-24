//! Material catalogue: compact, task-scoped projections, frozen delivery usage,
//! SQL pagination and lazily loaded version/quote details.
use crate::db::{get_all_json, get_json, Db};
use crate::source::AuthorityPolicy;
use anyhow::{anyhow, Result};
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
fn text(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}
fn parsed(v: &Value) -> Value {
    v.as_str()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_else(|| v.clone())
}
fn list(v: &Value) -> Vec<Value> {
    parsed(v).as_array().cloned().unwrap_or_default()
}
fn clip(s: &str, n: usize) -> String {
    let mut s2 = s.chars().take(n).collect::<String>();
    if s.chars().count() > n {
        s2.push('…')
    }
    s2
}
fn task_context(conn: &Connection, task: &str) -> Result<(Value, Value, AuthorityPolicy)> {
    let row = get_json(
        conn,
        "SELECT event_seq,effective_config FROM tasks WHERE id=?",
        params![task],
    )?
    .ok_or_else(|| anyhow!("任务不存在"))?;
    let effective = parsed(&row["effective_config"]);
    let policy = serde_json::from_value(effective["authority"].clone()).unwrap_or_default();
    Ok((row, effective, policy))
}
fn delivery(conn: &Connection, task: &str) -> Result<Value> {
    Ok(get_json(conn,"SELECT id,title,status,created_at,artifact_version_id,form FROM deliverables WHERE task_id=? ORDER BY CASE WHEN status='SUPERSEDED' THEN 1 ELSE 0 END,created_at DESC,rowid DESC LIMIT 1",params![task])?.unwrap_or(Value::Null))
}
// Only frozen candidate evidence adopted by a task delivery qualifies as adopted.
// Rejected/stale findings contribute solely to the separate history count.
const USAGE: &str = r#"WITH
adopted AS MATERIALIZED (
 SELECT DISTINCT e.material_version_id AS vid,r.id AS result_id
 FROM deliverables d,json_each(d.snapshot,'$.adopted') a
 JOIN execution_results r ON r.id=json_extract(a.value,'$.resultId') AND r.task_id=d.task_id
 CROSS JOIN json_each(r.frozen,'$.candidate.evidence') ce
 CROSS JOIN evidence e ON e.id=ce.key AND e.task_id=d.task_id
  AND e.digest=json_extract(ce.value,'$.digest') AND e.authority=json_extract(ce.value,'$.authority')
 WHERE d.task_id=?1 AND (?2='' OR d.id=?2)
), finding_use AS (
 SELECT e.material_version_id AS vid,COUNT(DISTINCT CASE WHEN f.state='CONFIRMED' THEN f.id END) AS active_count,
 COUNT(DISTINCT CASE WHEN f.state<>'CONFIRMED' THEN f.id END) AS history_count
 FROM findings f CROSS JOIN json_each(f.evidence_refs) refs CROSS JOIN evidence e ON e.id=refs.value AND e.task_id=f.task_id
 WHERE f.task_id=?1 GROUP BY e.material_version_id
), version_use AS (
 SELECT v.artifact_id,v.id,v.version,
 EXISTS(SELECT 1 FROM adopted a WHERE a.vid=v.id) AS adopted,
 COALESCE(f.active_count,0) AS active_count,COALESCE(f.history_count,0) AS history_count
 FROM artifact_versions v LEFT JOIN finding_use f ON f.vid=v.id WHERE v.task_id=?1
), totals AS (
 SELECT artifact_id,COUNT(*) AS version_count,SUM(adopted) AS adopted_versions,SUM(active_count) AS active_count,SUM(history_count) AS history_count,
 GROUP_CONCAT(CASE WHEN adopted=1 THEN version END) AS adopted_list, MAX(CASE WHEN adopted=1 THEN version END) AS adopted_version FROM version_use GROUP BY artifact_id
), catalogue AS (
 SELECT a.id,a.kind,a.name AS original_name,v.id AS version_id,v.version,v.name,v.mime,v.size,v.created_at,v.meta,
 t.version_count,t.adopted_versions,t.adopted_version,t.adopted_list,t.active_count,t.history_count,
 CASE WHEN json_extract(v.meta,'$.scenarioAssumption') IS NOT NULL OR json_extract(v.meta,'$.calculationParameter') IS NOT NULL THEN 'generated'
 WHEN json_extract(v.meta,'$.uploadedByActor.type')='agent' OR (a.kind<>'material' AND a.kind<>'web_source') THEN 'generated'
 WHEN a.kind='web_source' THEN 'public'
 WHEN json_extract(v.meta,'$.uploadedByActor.type')='user' OR (json_extract(v.meta,'$.uploadedByActor.type') IS NULL AND json_extract(v.meta,'$.uploadedBy') IS NOT NULL) THEN 'user'
 ELSE 'unknown' END AS source,
 CASE WHEN t.adopted_versions>0 THEN 'adopted' WHEN t.active_count>0 THEN 'analysis' WHEN t.history_count>0 THEN 'history' ELSE 'unused' END AS usage
 FROM artifacts a JOIN artifact_versions v ON v.artifact_id=a.id AND v.task_id=a.task_id AND v.version=a.current_version
 JOIN totals t ON t.artifact_id=a.id WHERE a.task_id=?1 AND a.kind<>'report'
) "#;
fn source_title(kind: &str, meta: &Value) -> &'static str {
    if meta["scenarioAssumption"].is_object() {
        "Agent 情景假设"
    } else if meta["calculationParameter"].is_object() {
        "Agent 测算参数"
    } else if meta["uploadedByActor"]["type"] == "agent" {
        "Agent 工作文件"
    } else if kind == "web_source" {
        "公开资料"
    } else if meta["uploadedByActor"]["type"] == "user"
        || (meta["uploadedByActor"]["type"].is_null() && meta["uploadedBy"].is_string())
    {
        "用户提供"
    } else if kind == "material" {
        "来源未记录"
    } else {
        "Agent 工作文件"
    }
}
fn name(row: &Value, meta: &Value, effective: &Value) -> String {
    let parameter = if meta["scenarioAssumption"].is_object() {
        &meta["scenarioAssumption"]
    } else {
        &meta["calculationParameter"]
    };
    if parameter.is_object() {
        let metric = text(&parameter["claim"]["metric"]);
        let label = list(&effective["metrics"])
            .iter()
            .find(|m| m["id"] == metric || m["key"] == metric)
            .and_then(|m| m["name"].as_str().or_else(|| m["title"].as_str()))
            .map(str::to_string);
        return label
            .map(|s| {
                format!(
                    "{} · {s}",
                    if meta["scenarioAssumption"].is_object() {
                        "情景假设"
                    } else {
                        "测算参数"
                    }
                )
            })
            .unwrap_or_else(|| {
                let reason = text(&parameter["rationale"]);
                if !reason.is_empty() {
                    format!(
                        "{} · {}",
                        source_title(text(&row["kind"]), meta),
                        clip(reason, 65)
                    )
                } else {
                    source_title(text(&row["kind"]), meta).into()
                }
            });
    }
    for candidate in [
        meta["title"].as_str(),
        meta["pageTitle"].as_str(),
        row["name"].as_str(),
    ]
    .into_iter()
    .flatten()
    {
        let stem = candidate.split('.').next().unwrap_or(candidate);
        if !candidate.is_empty()
            && !candidate.starts_with("http")
            && !(stem.len() >= 10 && stem.chars().all(|c| c.is_ascii_hexdigit()))
        {
            return candidate.into();
        }
    }
    let host = source_url(meta)
        .and_then(|s| reqwest::Url::parse(s).ok())
        .and_then(|u| u.host_str().map(str::to_string));
    host.map(|s| format!("公开文件 · {s}"))
        .unwrap_or_else(|| text(&row["name"]).to_string())
}
fn source_url(meta: &Value) -> Option<&str> {
    meta["url"]
        .as_str()
        .or_else(|| meta["originUrl"].as_str())
        .filter(|s| s.starts_with("https://") || s.starts_with("http://"))
}
fn summary(row: &Value, effective: &Value, policy: &AuthorityPolicy) -> Value {
    let meta = parsed(&row["meta"]);
    let generated =
        meta["scenarioAssumption"].is_object() || meta["calculationParameter"].is_object();
    json!({"id":row["id"],"title":name(row,&meta,effective),"originalName":row["original_name"],"versionId":row["version_id"],"version":row["version"],"versionCount":row["version_count"],"source":row["source"],"sourceLabel":source_title(text(&row["kind"]),&meta),"sourceUrl":source_url(&meta),"authority":if generated{Value::Null}else{json!(crate::source::authority_with(policy,text(&row["kind"]),&meta,text(&row["name"])))},"usage":row["usage"],"adoptedVersion":row["adopted_version"],"adoptedVersions":text(&row["adopted_list"]).split(',').filter_map(|n|n.parse::<i64>().ok()).collect::<BTreeSet<_>>(),"metric":meta["scenarioAssumption"]["claim"]["metric"].as_str().or(meta["calculationParameter"]["claim"]["metric"].as_str()),"period":meta["period"].as_str().or(meta["scenarioAssumption"]["claim"]["period"].as_str()).or(meta["calculationParameter"]["claim"]["period"].as_str()),"size":row["size"],"at":row["created_at"]})
}
#[derive(Default)]
pub struct Filter {
    pub search: String,
    pub source: String,
    pub usage: String,
    pub offset: i64,
}
pub fn overview(db: &Db, task: &str, filter: &Filter) -> Result<Value> {
    let conn = db.read_conn();
    let (context, effective, policy) = task_context(&conn, task)?;
    let selected = delivery(&conn, task)?;
    let did = text(&selected["id"]);
    let counts = get_all_json(
        &conn,
        &format!(
            "{USAGE} SELECT source,usage,COUNT(*) AS count FROM catalogue GROUP BY source,usage"
        ),
        params![task, ""],
    )?;
    let mut clauses = vec!["1=1"];
    let mut values: Vec<rusqlite::types::Value> =
        vec![task.to_string().into(), String::new().into()];
    if !filter.source.is_empty() {
        clauses.push("source=?");
        values.push(filter.source.clone().into());
    }
    if !filter.usage.is_empty() {
        clauses.push("usage=?");
        values.push(filter.usage.clone().into());
    }
    if !filter.search.is_empty() {
        clauses.push("(instr(lower(name),lower(?))>0 OR instr(lower(meta),lower(?))>0)");
        values.push(filter.search.clone().into());
        values.push(filter.search.clone().into());
    }
    let clause = clauses.join(" AND ");
    let total: i64 = conn.query_row(
        &format!("{USAGE} SELECT COUNT(*) FROM catalogue WHERE {clause}"),
        rusqlite::params_from_iter(values.iter()),
        |r| r.get(0),
    )?;
    values.push(filter.offset.max(0).into());
    let rows=get_all_json(&conn,&format!("{USAGE} SELECT * FROM catalogue WHERE {clause} ORDER BY CASE usage WHEN 'adopted' THEN 0 WHEN 'analysis' THEN 1 WHEN 'history' THEN 2 ELSE 3 END,CASE source WHEN 'generated' THEN 1 ELSE 0 END,created_at DESC,id LIMIT 20 OFFSET ?"),rusqlite::params_from_iter(values.iter()))?;
    let limitations=get_all_json(&conn,"SELECT DISTINCT r.id,json_extract(r.frozen,'$.candidate.presentationRequirements.title') AS title,json_extract(r.frozen,'$.candidate.contract.scope') AS scope,json_extract(r.frozen,'$.candidate.unresolved') AS limitations FROM deliverables d,json_each(d.snapshot,'$.adopted') a JOIN execution_results r ON r.task_id=d.task_id AND r.id=json_extract(a.value,'$.resultId') WHERE d.task_id=? AND d.id=? AND json_array_length(r.frozen,'$.candidate.unresolved')>0",params![task,did])?.into_iter().map(|r|json!({"id":r["id"],"title":r["title"].as_str().unwrap_or(text(&r["scope"])),"items":list(&r["limitations"])})).collect::<Vec<_>>();
    let checks = if selected["form"] == "material_check" {
        let content=get_json(&conn,"SELECT json_extract(content,'$.checks') AS checks FROM deliverables WHERE task_id=? AND id=?",params![task,did])?.unwrap_or(Value::Null);
        list(&content["checks"]).into_iter().filter(|v|matches!(v["result"].as_str().or(v["status"].as_str()),Some("缺失"|"需补充"|"待补充"|"missing"|"incomplete"))).map(|v|json!({"title":v["item"].as_str().or(v["title"].as_str()).unwrap_or("材料检查项"),"detail":v["note"].as_str().or(v["detail"].as_str()).unwrap_or("")})).collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let pending: i64 = conn.query_row(
        "SELECT COUNT(*) FROM human_requests WHERE task_id=? AND status='PENDING' AND expires_at>?",
        params![task, crate::db::now_iso()],
        |r| r.get(0),
    )?;
    Ok(
        json!({"cursor":context["event_seq"],"delivery":if selected.is_null(){Value::Null}else{json!({"id":selected["id"],"title":selected["title"],"status":selected["status"],"at":selected["created_at"]})},"counts":counts,"items":rows.iter().map(|r|summary(r,&effective,&policy)).collect::<Vec<_>>(),"total":total,"offset":filter.offset.max(0),"pageSize":20,"limitations":limitations,"gaps":checks,"pendingRequests":pending,"authorityPolicy":policy}),
    )
}

pub fn detail(db: &Db, task: &str, artifact: &str, version: Option<&str>) -> Result<Value> {
    let conn = db.read_conn();
    let (_, effective, policy) = task_context(&conn, task)?;
    let a = get_json(
        &conn,
        "SELECT * FROM artifacts WHERE task_id=? AND id=? AND kind<>'report'",
        params![task, artifact],
    )?
    .ok_or_else(|| anyhow!("本任务没有该材料"))?;
    let versions=get_all_json(&conn,"SELECT id,version,name,mime,size,created_at,blob_digest,meta FROM artifact_versions WHERE task_id=? AND artifact_id=? ORDER BY version DESC",params![task,artifact])?;
    let v = versions
        .iter()
        .find(|v| {
            version
                .map(|id| v["id"] == id)
                .unwrap_or(v["version"] == a["current_version"])
        })
        .ok_or_else(|| anyhow!("本材料没有该版本"))?;
    let vid = text(&v["id"]);
    let meta = parsed(&v["meta"]);
    let usage=get_all_json(&conn,&format!("{USAGE} SELECT v.id,v.version,v.adopted,v.active_count,v.history_count FROM version_use v WHERE v.artifact_id=?3 ORDER BY version DESC"),params![task,"",artifact])?;
    let read=get_json(&conn,"SELECT state,error,completed_at,created_at FROM tool_calls WHERE task_id=? AND tool_name IN ('af.material_read','af.material_parse_table') AND json_extract(args,'$.materialVersionId')=? ORDER BY rowid DESC LIMIT 1",params![task,vid])?;
    let mut adopted = Vec::new();
    let mut notices = Vec::new();
    let refs=get_all_json(&conn,"SELECT DISTINCT r.*,d.id AS delivery_id,d.status AS delivery_status,d.title AS delivery_title,d.created_at AS delivery_at,d.content AS delivery_content FROM deliverables d,json_each(d.snapshot,'$.adopted') a JOIN execution_results r ON r.id=json_extract(a.value,'$.resultId') AND r.task_id=d.task_id WHERE d.task_id=? AND EXISTS(SELECT 1 FROM json_each(r.frozen,'$.candidate.evidence') ce CROSS JOIN evidence e ON e.id=ce.key AND e.task_id=r.task_id WHERE e.material_version_id=?) ORDER BY d.created_at DESC",params![task,vid])?;
    let mut seen = BTreeSet::new();
    let mut checked = BTreeMap::new();
    for r in refs {
        let rid = text(&r["id"]).to_string();
        if !checked.contains_key(&rid) {
            checked.insert(
                rid.clone(),
                crate::real::frozen_result_for_read(&conn, task, &r)?,
            );
        }
        let Some(candidate) = checked.get(&rid).and_then(|v| v.as_ref()) else {
            notices.push("某份历史成果未保留可还原的完整依据快照。".to_string());
            continue;
        };
        let sections = list(&parsed(&r["delivery_content"])["sections"])
            .into_iter()
            .enumerate()
            .filter(|(_, s)| list(&s["resultIds"]).iter().any(|id| id == &r["id"]))
            .map(|(index, s)| json!({"index":index,"title":s["title"]}))
            .collect::<Vec<_>>();
        for finding in list(&candidate["findings"]) {
            let mut quotes = Vec::new();
            for eid in list(&finding["evidenceRefs"]) {
                if let Some(e)=get_json(&conn,"SELECT id,digest,authority,quote,locator FROM evidence WHERE task_id=? AND id=? AND material_version_id=?",params![task,text(&eid),vid])? {
                    let frozen=&candidate["evidence"][text(&eid)];
                    if frozen["digest"]!=e["digest"]||frozen["authority"]!=e["authority"] {notices.push("引用证据与当时快照不一致，未展示为可核验的原文。".into());continue;}
                    quotes.push(json!({"id":eid,"quote":e["quote"],"locator":parsed(&e["locator"])}));
                }
            }
            if !quotes.is_empty()
                && seen.insert((
                    text(&r["delivery_id"]).to_string(),
                    text(&finding["id"]).to_string(),
                ))
            {
                adopted.push(json!({"deliveryId":r["delivery_id"],"deliveryTitle":r["delivery_title"],"at":r["delivery_at"],"current":r["delivery_status"]!="SUPERSEDED","statement":finding["statement"],"sections":sections,"quotes":quotes}));
            }
        }
    }
    let analysis=get_all_json(&conn,"SELECT DISTINCT f.id,f.title,f.statement,f.state FROM findings f CROSS JOIN json_each(f.evidence_refs) refs CROSS JOIN evidence e ON e.id=refs.value AND e.task_id=f.task_id WHERE f.task_id=? AND e.material_version_id=? ORDER BY f.created_at DESC LIMIT 101",params![task,vid])?;
    let source = source_title(text(&a["kind"]), &meta);
    let author = if meta["uploadedByActor"]["type"] == "agent" {
        effective["roles"][text(&meta["uploadedByActor"]["role"])]["name"]
            .as_str()
            .unwrap_or("专业 Agent")
            .to_string()
    } else if meta["uploadedByActor"]["type"] == "user" || meta["uploadedBy"].is_string() {
        let uid = meta["uploadedByActor"]["id"]
            .as_str()
            .unwrap_or(text(&meta["uploadedBy"]));
        get_json(
            &conn,
            "SELECT display_name FROM local_users WHERE id=?",
            params![uid],
        )?
        .and_then(|r| r["display_name"].as_str().map(str::to_string))
        .unwrap_or_else(|| "任务协作者".into())
    } else {
        "未记录提供者".into()
    };
    let may_replace = a["kind"] == "material" && source == "用户提供";
    let title = name(
        &json!({"kind":a["kind"],"name":v["name"]}),
        &meta,
        &effective,
    );
    notices.sort();
    notices.dedup();
    Ok(
        json!({"id":artifact,"title":title,"originalName":meta["filename"].as_str().unwrap_or(text(&v["name"])),"sourceLabel":source,"sourceUrl":source_url(&meta),"author":author,"canReplace":may_replace,"latestVersion":a["current_version"],"selected":{"id":v["id"],"version":v["version"],"mime":v["mime"],"size":v["size"],"at":v["created_at"],"digest":v["blob_digest"]},"versions":versions.iter().map(|v|json!({"id":v["id"],"version":v["version"],"at":v["created_at"],"size":v["size"]})).collect::<Vec<_>>(),"usage":usage,"adopted":adopted,"analysis":analysis.iter().take(100).collect::<Vec<_>>(),"analysisTruncated":analysis.len()>100,"read":read,"assumption":meta["scenarioAssumption"],"parameter":meta["calculationParameter"],"authority":if meta["scenarioAssumption"].is_object()||meta["calculationParameter"].is_object(){Value::Null}else{json!(crate::source::authority_with(&policy,text(&a["kind"]),&meta,text(&v["name"])))},"notices":notices}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{materials, models::Actor, store::BlobStore};
    #[test]
    fn material_versions_source_and_adoption_are_independent() {
        let dir = std::env::temp_dir().join(format!("af-materials-{}", uuid::Uuid::new_v4()));
        let db = Db::open(&dir.join("db.sqlite")).unwrap();
        let blobs = BlobStore::new(&dir);
        db.write(|tx|{for task in ["t","other"]{tx.tx.execute("INSERT INTO tasks(id,title,goal,owner_id,status,scenario_id,scenario_snapshot_id,created_at,updated_at) VALUES (?,'材料','核对','u','REVIEWING','s','s','now','now')",params![task])?;}Ok(())}).unwrap();
        let original = materials::upload(
            &db,
            &blobs,
            "t",
            "u",
            "年报.txt",
            Some("text/plain"),
            b"one",
            Some("one"),
            None,
            None,
        )
        .unwrap();
        let original_id = text(&original["materialVersionId"]);
        materials::upload_by_actor(
            &db,
            &blobs,
            "t",
            Actor::agent("e", "analyst"),
            "年报.txt",
            None,
            b"assumptions",
            None,
            None,
            None,
        )
        .unwrap();
        let mut data = overview(&db, "t", &Filter::default()).unwrap();
        assert_eq!(data["total"], 2);
        let rows = list(&data["items"]);
        let aid = text(&rows.iter().find(|r| r["source"] == "user").unwrap()["id"]);
        let agent = text(&rows.iter().find(|r| r["source"] == "generated").unwrap()["id"]);
        assert!(materials::upload_target(
            &db,
            &blobs,
            "t",
            Actor::user("u"),
            "new.txt",
            None,
            b"two",
            None,
            None,
            None,
            Some(agent)
        )
        .is_err());
        assert!(materials::upload_target(
            &db,
            &blobs,
            "other",
            Actor::user("u"),
            "new.txt",
            None,
            b"two",
            None,
            None,
            None,
            Some(aid)
        )
        .is_err());
        let revised = materials::upload_target(
            &db,
            &blobs,
            "t",
            Actor::user("u"),
            "新版.txt",
            None,
            b"two",
            Some("retry-id"),
            None,
            None,
            Some(aid),
        )
        .unwrap();
        let retry = materials::upload_target(
            &db,
            &blobs,
            "t",
            Actor::user("u"),
            "新版.txt",
            None,
            b"two",
            Some("retry-id"),
            None,
            None,
            Some(aid),
        )
        .unwrap();
        assert_eq!(revised["materialVersionId"], retry["materialVersionId"]);
        db.write(|tx|{
            tx.tx.execute("INSERT INTO evidence(id,task_id,material_version_id,locator,quote,digest,authority,created_at) VALUES ('e1','t',?,'{}','原文','dg','C','now')",params![original_id])?;
            tx.tx.execute("INSERT INTO findings(id,task_id,execution_id,key,title,statement,state,evidence_refs,created_at) VALUES ('f','t','e','k','旧结论','历史判断','REJECTED','[\"e1\"]','now')",[])?;
            Ok(())}).unwrap();
        data = overview(
            &db,
            "t",
            &Filter {
                usage: "history".into(),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(data["total"], 1);
        assert_eq!(data["items"][0]["version"], 2);
        let old = detail(&db, "t", aid, Some(original_id)).unwrap();
        assert_eq!(old["versions"].as_array().unwrap().len(), 2);
        assert_eq!(old["analysis"][0]["state"], "REJECTED");
        assert!(old["adopted"].as_array().unwrap().is_empty());
        assert!(detail(&db, "other", aid, None).is_err());
        assert!(detail(&db, "t", agent, Some(original_id)).is_err());
        db.write(|tx|{
            let frozen=json!({"candidate":{"evidence":{"e1":{"digest":"dg","authority":"C"}}}});
            tx.tx.execute("INSERT INTO execution_results(id,task_id,execution_id,version,requirement_version,summary,findings,artifact_refs,evidence_refs,unresolved,review_state,frozen,created_at) VALUES ('r','t','e',1,1,'','','[]','[]','[]','ACCEPTED',?,'now')",params![frozen.to_string()])?;
            tx.tx.execute("INSERT INTO deliverables(id,task_id,form,status,title,content,result_refs,snapshot,digest,created_by_execution_id,created_at) VALUES ('d','t','material_check','DELIVERED','材料检查',?,'[]',?,'dg','exec','now')",params![json!({"checks":[{"item":"授权书","result":"缺失","note":"请补充签字页"},{"item":"年报","result":"齐全"}]}).to_string(),json!({"adopted":[{"resultId":"r"}]}).to_string()])?;Ok(())}).unwrap();
        let current = overview(
            &db,
            "t",
            &Filter {
                usage: "adopted".into(),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(current["total"], 1);
        assert_eq!(current["items"][0]["adoptedVersions"], json!([1]));
        assert_eq!(current["items"][0]["version"], 2);
        assert_eq!(current["gaps"].as_array().unwrap().len(), 1);
        assert_eq!(current["gaps"][0]["detail"], "请补充签字页");
        db.write(|tx| {
            tx.tx.execute("INSERT INTO deliverables(id,task_id,form,status,title,content,result_refs,snapshot,digest,created_by_execution_id,created_at) VALUES ('independent','t','answer','DELIVERED','另一问题的答复','{}','[]','{}','independent','exec','zz-later')",[])?;
            Ok(())
        }).unwrap();
        let all = overview(&db,"t",&Filter { usage:"adopted".into(),..Default::default() }).unwrap();
        assert_eq!(all["total"],1,"later independent answer cannot hide earlier adopted materials");
        assert_eq!(all["items"][0]["adoptedVersions"],json!([1]));
        drop(db);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
