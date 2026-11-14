//! Package-defined business obligations. This checks evidence/coverage, never declares
//! an analyst's prose or a pending bank policy to be substantively approved.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use crate::scenario::schema::EffectiveScenario;
use crate::calculation::canonical_scope;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Obligation {
    pub id: String,
    pub title: String,
    pub section: String,
    pub owner: String,
    pub source_ref: String,
    #[serde(default)] pub package_id: String,
    #[serde(default)] pub dimension: String,
    #[serde(default)] pub knowledge_refs: Vec<String>,
    /// Alternative metrics with equivalent meaning, not additive requirements.
    #[serde(default)] pub metrics: Vec<String>,
    #[serde(default = "one")] pub min_periods: usize,
    #[serde(default)] pub require_all_scopes: bool,
    #[serde(default)] pub policy_required: bool,
    #[serde(default)] pub decision_critical: bool,
    #[serde(default)] pub instruction: String,
    /// Package-defined assessment fields; empty choices require a nonempty string.
    #[serde(default)] pub assessment_fields: BTreeMap<String, Vec<String>>,
    #[serde(default)] pub supported_review: BTreeMap<String, Vec<String>>,
}
fn one() -> usize { 1 }

pub fn lint(o: &Obligation, sections: &BTreeSet<String>, metrics: &BTreeSet<String>, knowledge: &BTreeSet<String>, roles: &BTreeSet<String>) -> Vec<String> {
    let mut errors=Vec::new();
    if o.id.is_empty() || o.title.is_empty() || o.source_ref.is_empty() || o.owner.is_empty() || o.knowledge_refs.is_empty() || o.instruction.is_empty() { errors.push("履约事项必须有 ID、标题、出处、责任角色、知识依据及验收说明".into()); }
    if !sections.contains(&o.section) { errors.push(format!("章节 {} 不存在",o.section)); }
    if !roles.is_empty() && !roles.contains(&o.owner) { errors.push(format!("责任角色 {} 不存在",o.owner)); }
    if o.min_periods == 0 || o.min_periods > 10 { errors.push("期间数量必须在一至十之间".into()); }
    for m in &o.metrics { if !metrics.contains(m) { errors.push(format!("指标 {} 未声明",m)); } }
    for k in &o.knowledge_refs { if !knowledge.contains(k) { errors.push(format!("知识 {} 未声明",k)); } }
    for field in o.assessment_fields.keys() {
        if field.is_empty() || ["obligationId", "status", "findingIds"].contains(&field.as_str()) { errors.push(format!("履约扩展字段 {} 无效", field)); }
    }
    for (field, choices) in &o.supported_review {
        if choices.is_empty() || o.assessment_fields.get(field).is_none_or(|allowed| choices.iter().any(|v| !allowed.contains(v))) { errors.push(format!("有证据支持状态的字段 {} 必须声明有效允许值",field)); }
    }
    errors
}
fn array(row: &Value, key: &str) -> Vec<Value> {
    row[key].as_array().cloned().unwrap_or_else(|| serde_json::from_str(row[key].as_str().unwrap_or("[]")).unwrap_or_default())
}
fn text<'a>(v: &'a Value, key: &str) -> &'a str { v[key].as_str().unwrap_or("").trim() }
fn identity(c: &Value) -> String { format!("{}\u{1f}{}\u{1f}{}\u{1f}{}",text(c,"metric"),text(c,"entity"),text(c,"period"),canonical_scope(text(c,"scope"))) }
fn context(c: &Value) -> String { format!("{}\u{1f}{}\u{1f}{}",text(c,"entity"),text(c,"period"),canonical_scope(text(c,"scope"))) }
fn period_count(claims: &[Value]) -> usize {
    let mut groups: BTreeMap<String,BTreeSet<String>>=BTreeMap::new();
    for c in claims {
        if ["entity","period","scope"].iter().any(|k|text(c,k).is_empty()) { continue; }
        groups.entry(format!("{}\u{1f}{}\u{1f}{}",text(c,"metric"),text(c,"entity"),canonical_scope(text(c,"scope")))).or_default().insert(text(c,"period").into());
    }
    groups.values().map(BTreeSet::len).max().unwrap_or(0)
}

/// Finds formulas that can actually run with consistent, non-conflicting inputs.
/// Zero divisors, undefined bands and mismatched units are NOT counted as ready.
fn ready_calculations(o: &Obligation, claims: &[Value], effective: &EffectiveScenario) -> Vec<Value> {
    let mut contexts:BTreeMap<String,Vec<&Value>>=BTreeMap::new();
    for c in claims { contexts.entry(context(c)).or_default().push(c); }
    let mut out=Vec::new();
    for rule in effective.rules.iter().filter(|r| r.check=="formula" && o.metrics.contains(&r.claim)) {
        for group in contexts.values() {
            if group.iter().any(|c|o.metrics.iter().any(|m|m==text(c,"metric"))) { continue; }
            let mut inputs=BTreeMap::new();
            for (name,input) in &rule.inputs {
                let matches:Vec<_>=group.iter().filter(|c|text(c,"metric")==input.metric).collect();
                if let Some(first)=matches.first() {
                    if matches.iter().all(|c|c["value"]==first["value"] && c["unit"]==first["unit"]) { inputs.insert(name.clone(),(***first).clone()); }
                }
            }
            if let Ok(computed)=crate::calculation::compute(rule,&inputs) {
                out.push(json!({"ruleId":rule.id,"metric":rule.claim,"entity":computed["entity"],"period":computed["period"],"scope":computed["scope"]}));
            }
        }
    }
    out
}

/// Pure assessment used by preflight and publication. Rows are frozen into report
/// metadata, so subsequent findings or package upgrades cannot rewrite that audit.
pub fn assess(effective: &EffectiveScenario, findings: &[Value], sections: &[Value], final_report: bool) -> Value {
    let confirmed:Vec<_>=findings.iter().filter(|f| f["state"]=="CONFIRMED").collect();
    let all_claims:Vec<Value>=confirmed.iter().flat_map(|f|array(f,"claims")).collect();
    let mut errors=Vec::<String>::new();
    let mut rows=Vec::new();
    let mut seen=BTreeSet::new();
    for section in sections { for a in array(section,"assessments") {
        let oid=text(&a,"obligationId");
        if !seen.insert(oid.to_string()) { errors.push(format!("重复履约评估 {}",oid)); }
        if !effective.delivery.obligations.iter().any(|o|o.id==oid && o.section==text(section,"key")) { errors.push(format!("履约评估 {} 不属于章节 {}",oid,text(section,"key"))); }
    }}
    for o in &effective.delivery.obligations {
        let section=sections.iter().find(|s|text(s,"key")==o.section);
        let assessment=section.and_then(|s|array(s,"assessments").into_iter().find(|a|text(a,"obligationId")==o.id)).unwrap_or(Value::Null);
        let assessment_ids=array(&assessment,"findingIds");
        let bound:Vec<_>=confirmed.iter().filter(|f|assessment_ids.contains(&f["id"])).copied().collect();
        let binding_valid=assessment_ids.len()==bound.len() && !bound.is_empty() && bound.iter().all(|f|!array(f,"evidence_refs").is_empty());
        let knowledge_linked=o.knowledge_refs.iter().all(|k|bound.iter().any(|f|array(f,"citations").contains(&json!(k))));
        let selected:Vec<_>=section.map(|s|array(s,"findingIds")).unwrap_or_default();
        let section_findings:Vec<_>=confirmed.iter().filter(|f|selected.contains(&f["id"])).copied().collect();
        let section_claims=crate::report::claims(&section_findings);
        let rendered:Vec<Value>=section.map(|s| {
            let mut body=s.clone();body.as_object_mut().map(|o|o.remove("assessments"));
            crate::report::metric_selectors(&body).iter().filter_map(|m|crate::report::resolve_claim(m,&section_claims).ok().cloned()).collect()
        }).unwrap_or_default();
        let matching:Vec<_>=all_claims.iter().filter(|c|o.metrics.iter().any(|m|m==text(c,"metric"))).cloned().collect();
        let used:Vec<_>=rendered.iter().filter(|c|o.metrics.iter().any(|m|m==text(c,"metric"))).cloned().collect();
        let available_periods=period_count(&matching);
        let reported_periods=period_count(&used);
        let calculations=ready_calculations(o,&all_claims,effective);
        let policy_pending=o.policy_required && o.knowledge_refs.iter().any(|k|effective.knowledge.iter().find(|e|&e.id==k).is_none_or(|e|e.status!="confirmed"));
        let mut issues=Vec::new();
        for (field, choices) in &o.assessment_fields {
            let value=text(&assessment["review"],field);
            if value.is_empty() || (!choices.is_empty() && !choices.iter().any(|choice| choice==value)) {
                issues.push(format!("评估字段 {} 必须{}",field,if choices.is_empty(){"明确填写".into()}else{format!("为 {}",choices.join(" / "))}));
            }
        }
        let decision=text(&assessment,"status");
        if decision=="supported" { for (field,choices) in &o.supported_review {
            if !choices.iter().any(|v|v==text(&assessment["review"],field)) { issues.push(format!("有证据支持时 {} 必须为 {}",field,choices.join(" / "))); }
        } }
        let explained=["analysis","creditImpact","nextAction"].iter().all(|f|!text(&assessment,f).is_empty());
        let covered=if o.metrics.is_empty() { binding_valid && knowledge_linked && (!o.policy_required || ["meets","violates"].contains(&text(&assessment,"conclusion"))) } else { reported_periods>=o.min_periods };
        let can_fill=!o.metrics.is_empty() && (available_periods>=o.min_periods || !calculations.is_empty());
        // A missing-data declaration cannot suppress metrics already collected.
        let known_omitted=matching.iter().any(|c|!used.iter().any(|u|identity(c)==identity(u))) && (reported_periods<o.min_periods || o.require_all_scopes);
        let status=match decision {
            "supported" if explained && covered => if policy_pending { "policy_pending" } else { "supported" },
            "gap" if explained && !text(&assessment,"reason").is_empty() && !can_fill && !known_omitted => "gap",
            "not_applicable" if explained && !text(&assessment,"reason").is_empty() && binding_valid && knowledge_linked && matching.is_empty() && calculations.is_empty() => "not_applicable_review",
            _ => "unaddressed",
        };
        if !calculations.is_empty() { issues.push(format!("已有同主体同期间同口径输入，可执行 {}，不得以缺资料替代计算",calculations.iter().map(|c|text(c,"ruleId")).collect::<Vec<_>>().join("、"))); }
        if known_omitted { issues.push("已核实指标未充分写入本章；应引用已有结果而不是登记缺口".into()); }
        if decision=="supported" && !covered { issues.push(if o.metrics.is_empty() {"缺本任务已确认的证据结论及规定知识引用".into()} else {format!("需要同主体同口径至少 {} 个期间，正文实际覆盖 {}",o.min_periods,reported_periods)}); }
        if status=="unaddressed" { issues.push("必须逐项提交 assessments：supported/gap/not_applicable，说明分析、信用影响、下一步；缺口另需具体 reason".into()); }
        if section.is_some() || final_report { errors.extend(issues.iter().map(|e|format!("{} {}：{}",o.id,o.title,e))); }
        let evidence_ids:BTreeSet<String>=bound.iter().flat_map(|f|array(f,"evidence_refs")).chain(used.iter().flat_map(|c|crate::calculation::evidence_ids(c).into_iter().map(Value::String))).filter_map(|v|v.as_str().map(str::to_string)).collect();
        let metric_findings:Vec<_>=confirmed.iter().filter(|f|array(f,"claims").iter().any(|c|used.iter().any(|u|identity(c)==identity(u)))).map(|f|f["id"].clone()).collect();
        rows.push(json!({"id":o.id,"title":o.title,"section":o.section,"owner":o.owner,"ownerName":effective.roles.get(&o.owner).map(|r|r.name.as_str()).unwrap_or(&o.owner),"dimension":o.dimension,"packageId":o.package_id,"sourceRef":o.source_ref,"knowledgeRefs":o.knowledge_refs,"metrics":o.metrics,"requiredPeriods":o.min_periods,"availablePeriods":available_periods,"reportedPeriods":reported_periods,"status":status,"policyPending":policy_pending,"decisionCritical":o.decision_critical,"findingIds":if o.metrics.is_empty(){assessment_ids}else{metric_findings},"evidenceIds":evidence_ids,"calculationsReady":calculations,"issues":issues,"assessment":assessment}));
    }
    let counts=|status:&str|rows.iter().filter(|r|r["status"]==status).count();
    let critical:Vec<_>=rows.iter().filter(|r|r["decisionCritical"]==true && r["status"]!="supported").map(|r|r["id"].clone()).collect();
    json!({"schemaVersion":1,"revisionId":effective.revision_id,"configDigest":effective.digest,"packages":effective.domain_packages,"obligationCount":rows.len(),"supported":counts("supported"),"gaps":counts("gap"),"policyPending":counts("policy_pending"),"unaddressed":counts("unaddressed"),"decisionBoundary":if critical.is_empty(){"human_review_required"}else{"research_only"},"criticalOpenItems":critical,"rows":rows,"errors":errors,"canPublish":errors.is_empty(),"meaning":"履约覆盖表示证据及交付完整性，不等于实质合规、政策授权或授信审批"})
}

pub fn markdown(assurance: &Value) -> String {
    if assurance["obligationCount"].as_u64().unwrap_or(0)==0 { return String::new(); }
    let mut out=String::from("## 业务履约与决策边界\n\n");
    out.push_str(if assurance["decisionBoundary"]=="research_only" {"**当前仅可作为研究意见。关键取证或政策条件尚未闭环，不形成完整评分、正式准入或审批额度。**\n\n"} else {"**取证与交付清单已完成，仍须人工复核业务判断和授信审批。**\n\n"});
    out.push_str("| 必查事项 | 覆盖状态 | 责任方 | 结论影响与下一步 |\n|---|---|---|---|\n");
    for row in array(assurance,"rows") {
        let label=match text(&row,"status") {"supported"=>"有证据支持，待业务复核","policy_pending"=>"已取证，政策待确认","gap"=>"存在明确缺口","not_applicable_review"=>"申请不适用，待人工确认",_=>"尚未完成"};
        let a=&row["assessment"];
        let mut detail=if text(a,"reason").is_empty(){format!("{}；{}",text(a,"creditImpact"),text(a,"nextAction"))}else{format!("{}；{}；{}",text(a,"reason"),text(a,"creditImpact"),text(a,"nextAction"))};
        if let Some(review)=a["review"].as_object() { for (label,value) in review { if let Some(value)=value.as_str() {detail.push_str(&format!("；{}：{}",label,value));} } }
        out.push_str(&format!("| {} | {} | {} | {} |\n",crate::report::cell(text(&row,"title")),label,crate::report::cell(text(&row,"ownerName")),crate::report::cell(&detail)));
    }
    out.push_str("\n清单按本报告生成时冻结；完整规范出处、知识引用、结论和证据定位见该报告版本的审计记录。覆盖状态不等于信用评级。\n\n");out
}

pub fn overview(assurance: &Value) -> String {
    if assurance["obligationCount"].as_u64().unwrap_or(0)==0 { return String::new(); }
    let mut out=String::from("## 维度概览\n\n| 维度 | 已有证据支持 | 待补证或待确认 | 评分与判断边界 |\n|---|---|---|---|\n");
    let rows=array(assurance,"rows");
    for dimension in ["行业风险","企业经营","财务健康度","信用行为","供应链稳定性"] {
        let group:Vec<_>=rows.iter().filter(|r|r["dimension"]==dimension).collect();
        let supported=group.iter().filter(|r|r["status"]=="supported").map(|r|text(r,"title")).collect::<Vec<_>>().join("、");
        let open=group.iter().filter(|r|r["status"]!="supported").map(|r|text(r,"title")).collect::<Vec<_>>().join("、");
        out.push_str(&format!("| {dimension} | {} | {} | {} |\n", if supported.is_empty(){"尚无完整覆盖项"}else{&supported},if open.is_empty(){"清单范围内已覆盖"}else{&open},if assurance["decisionBoundary"]=="research_only"{"仅列已核实指标与局部试算，不形成完整维度分数"}else{"已核对交付覆盖，评级与授信仍待人工复核"}));
    }
    out.push_str("\n上述为业务取证与交付状态，不是信用评分。各维度结论、趋势、风险成因与管理建议见对应章节。\n\n");out
}

pub fn policy_markdown(assurance: &Value) -> String {
    let rows:Vec<_>=array(assurance,"rows").into_iter().filter(|r|r["dimension"]=="合规准入").collect();
    if rows.is_empty(){return String::new();}
    let mut out=String::from("### 合规准入逐项核查\n\n| 条款 | 事实核查 | 政策效力 | 依据、影响与下一步 |\n|---|---|---|---|\n");
    for r in rows {
        let a=&r["assessment"];
        let conclusion=match text(a,"conclusion") {"meets"=>"证据支持满足","violates"=>"证据支持不满足","not_applicable"=>"申请不适用，待复核",_=>"未核实"};
        out.push_str(&format!("| {} | {} | {} | {} |\n",crate::report::cell(text(&r,"title")),conclusion,if r["policyPending"]==true{"待授权确认"}else{"按任务冻结版本"},crate::report::cell(&format!("{}；{}",text(a,"analysis"),text(a,"nextAction")))));
    }
    out.push_str("\n事实核查与政策效力分别记录；未知不按通过处理，满足某条正面条件也不覆盖否决项或替代正式准入。\n\n");out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture()->(EffectiveScenario,Vec<Value>,Vec<Value>){
        let mut e=EffectiveScenario::default();
        e.delivery.obligations=vec![serde_json::from_value(json!({"id":"coverage","title":"偿债比率","section":"financial","owner":"financial","sourceRef":"test original","metrics":["ratio"],"minPeriods":2,"decisionCritical":true})).unwrap()];
        let claim=|year:&str|json!({"metric":"ratio","value":1.5,"unit":"times","entity":"company","period":year,"scope":"consolidated","evidenceId":"ev"});
        let f=vec![json!({"id":"f","state":"CONFIRMED","claims":[claim("2024"),claim("2025")],"evidence_refs":["ev"],"citations":["policy"]})];
        let s=vec![json!({"key":"financial","findingIds":["f"],"body":"{{claim:ratio@2024}} {{claim:ratio@2025}}","assessments":[{"obligationId":"coverage","status":"supported","analysis":"变化已核对","creditImpact":"需考察债务到期","nextAction":"核实现金预算","findingIds":["f"]}]})];(e,f,s)
    }
    #[test]
    fn known_numbers_cannot_be_hidden_as_a_gap(){
        let(e,f,mut s)=fixture();assert_eq!(assess(&e,&f,&s,true)["canPublish"],true);
        s[0]["body"]=json!("资料不足");s[0]["assessments"][0]["status"]=json!("gap");s[0]["assessments"][0]["reason"]=json!("无法取得");
        let result=assess(&e,&f,&s,true);assert_eq!(result["canPublish"],false);assert!(result["errors"].to_string().contains("已核实指标"));
    }
    #[test]
    fn periods_cannot_be_assembled_from_different_entities_or_scopes(){
        let(e,mut f,s)=fixture();f[0]["claims"][1]["entity"]=json!("other");assert_eq!(assess(&e,&f,&s,true)["canPublish"],false);
        f[0]["claims"][1]["entity"]=json!("company");f[0]["claims"][1]["scope"]=json!("parent");assert_eq!(assess(&e,&f,&s,true)["canPublish"],false);
    }
    #[test]
    fn scope_aliases_count_periods_consistently_and_do_not_hide_ready_calculations(){
        let (mut e, mut f, mut s)=fixture();
        f[0]["claims"][0]["scope"]=json!("合并");
        assert_eq!(assess(&e,&f,&s,true)["canPublish"],true);
        e.delivery.obligations[0].min_periods=3;
        let mut third=f[0]["claims"][0].clone();third["period"]=json!("2023");third["scope"]=json!("合并口径");
        f[0]["claims"].as_array_mut().unwrap().push(third);
        s[0]["body"]=json!("{{claim:ratio@2023}} {{claim:ratio@2024}} {{claim:ratio@2025}}");
        let assessed=assess(&e,&f,&s,true);
        assert_eq!(assessed["canPublish"],true);assert_eq!(assessed["rows"][0]["reportedPeriods"],3);

        e.rules=vec![serde_json::from_value(json!({"id":"formula","check":"formula","claim":"ratio","expr":"A / B","inputs":{"A":{"metric":"a"},"B":{"metric":"b"}},"params":{"inputUnits":{"A":"cny","B":"cny"}},"constraints":["B > 0"],"unit":"times"})).unwrap()];
        f[0]["claims"].as_array_mut().unwrap().truncate(2);
        for (i,m) in ["a","b"].iter().enumerate(){f[0]["claims"][i]["metric"]=json!(m);f[0]["claims"][i]["period"]=json!("2025");f[0]["claims"][i]["unit"]=json!("cny");}
        assert_eq!(ready_calculations(&e.delivery.obligations[0],&array(&f[0],"claims"),&e).len(),1);
        f[0]["claims"][1]["scope"]=json!("parent");
        assert!(ready_calculations(&e.delivery.obligations[0],&array(&f[0],"claims"),&e).is_empty());
    }
    #[test]
    fn available_inputs_require_computation_but_zero_denominator_is_a_real_gap(){
        let(mut e,mut f,mut s)=fixture();e.delivery.obligations[0].min_periods=1;
        e.rules=vec![serde_json::from_value(json!({"id":"formula","check":"formula","claim":"ratio","expr":"A / B","inputs":{"A":{"metric":"a"},"B":{"metric":"b"}},"params":{"inputUnits":{"A":"cny","B":"cny"}},"constraints":["B > 0"],"unit":"times"})).unwrap()];
        for(i,m)in ["a","b"].iter().enumerate(){f[0]["claims"][i]["metric"]=json!(m);f[0]["claims"][i]["period"]=json!("2025");f[0]["claims"][i]["unit"]=json!("cny");}
        s[0]["body"]=json!("");s[0]["assessments"][0]["status"]=json!("gap");s[0]["assessments"][0]["reason"]=json!("分母无效");
        assert_eq!(assess(&e,&f,&s,true)["canPublish"],false);
        f[0]["claims"][1]["value"]=json!(0);let result=assess(&e,&f,&s,true);assert_eq!(result["canPublish"],true);assert_eq!(result["decisionBoundary"],"research_only");
    }
    #[test]
    fn pending_policy_cannot_become_approved_by_a_supported_assessment(){
        let(mut e,f,mut s)=fixture();let o=&mut e.delivery.obligations[0];o.metrics.clear();o.policy_required=true;o.knowledge_refs=vec!["policy".into()];
        e.knowledge=vec![crate::scenario::schema::KnowledgeDef{id:"policy".into(),status:"pending".into(),..Default::default()}];
        s[0]["assessments"][0]["conclusion"]=json!("meets");
        let result=assess(&e,&f,&s,true);assert_eq!(result["rows"][0]["status"],"policy_pending");assert_eq!(result["decisionBoundary"],"research_only");
        s[0]["assessments"][0]["findingIds"]=json!(["other-task-finding"]);assert_eq!(assess(&e,&f,&s,true)["canPublish"],false);
    }
    #[test]
    fn partial_periods_can_publish_only_with_known_values_and_specific_disclosure(){
        let(mut e,f,mut s)=fixture();e.delivery.obligations[0].min_periods=3;
        s[0]["assessments"][0]["status"]=json!("gap");s[0]["assessments"][0]["reason"]=json!("最早年度付息分母未单独披露");
        let result=assess(&e,&f,&s,true);assert_eq!(result["canPublish"],true);assert_eq!(result["gaps"],1);
        s[0]["body"]=json!("{{claim:ratio@2025}}");assert_eq!(assess(&e,&f,&s,true)["canPublish"],false);
    }
    #[test]
    fn unknown_duplicate_or_silently_missing_obligations_are_rejected(){
        let(e,f,mut s)=fixture();let a=s[0]["assessments"][0].clone();s[0]["assessments"].as_array_mut().unwrap().push(a);
        assert_eq!(assess(&e,&f,&s,true)["canPublish"],false);
        s[0]["assessments"]=json!([]);assert_eq!(assess(&e,&f,&s,true)["canPublish"],false);
        s[0]["assessments"]=json!([{"obligationId":"unknown"}]);assert_eq!(assess(&e,&f,&s,true)["canPublish"],false);
        assert_eq!(assess(&e,&f,&[],false)["canPublish"],true);
    }
    #[test]
    fn package_review_fields_require_valid_values_and_cannot_promote_unknowns(){
        let(mut e,f,mut s)=fixture();
        e.delivery.obligations[0].assessment_fields.insert("数值状态".into(),vec!["已计算".into(),"未核实".into()]);
        e.delivery.obligations[0].assessment_fields.insert("观察窗口".into(),vec![]);
        e.delivery.obligations[0].supported_review.insert("数值状态".into(),vec!["已计算".into()]);
        assert_eq!(assess(&e,&f,&s,true)["canPublish"],false);
        s[0]["assessments"][0]["review"]=json!({"数值状态":"未核实","观察窗口":"完整年度"});
        assert_eq!(assess(&e,&f,&s,true)["canPublish"],false);
        s[0]["assessments"][0]["review"]["数值状态"]=json!("已计算");
        assert_eq!(assess(&e,&f,&s,true)["canPublish"],true);
        s[0]["assessments"][0]["review"]["数值状态"]=json!("完全合规");
        assert_eq!(assess(&e,&f,&s,true)["canPublish"],false);
    }
}

/// Compact tool response; full evidence and assessments live in version metadata.
pub fn summary(value: &Value) -> Value {
    let mut out=serde_json::Map::new();
    for key in ["schemaVersion","revisionId","configDigest","obligationCount","supported","gaps","policyPending","unaddressed","decisionBoundary","criticalOpenItems","canPublish","meaning"] {out.insert(key.into(),value[key].clone());}
    Value::Object(out)
}
