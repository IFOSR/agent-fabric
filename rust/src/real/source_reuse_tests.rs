// The agent should not re-download a page it already has, and should not be
// told the document changed just because its review state moved on. These
// tests pin the three behaviours that used to force duplicate work: cached web
// sources visible up front with a source grade, one call for several windows,
// and a paging digest that only covers stable content.

fn web_source_fixture(
    state: &AppState,
    id: &ExecIdentity,
    artifact: &str,
    version: &str,
    url: &str,
    title: &str,
    text: &str,
) {
    let (digest, size) = state.blobs.put_text(text).unwrap();
    state
        .db
        .write(|tx| {
            tx.tx.execute(
                "INSERT INTO artifacts (id,task_id,kind,name,current_version,created_at) VALUES (?,?,'web_source',?,1,?)",
                params![artifact, id.task_id, title, now()],
            )?;
            tx.tx.execute(
                "INSERT INTO artifact_versions (id,artifact_id,task_id,version,kind,name,blob_digest,mime,size,created_by_execution_id,record_id,meta,created_at)
                 VALUES (?,?,?,1,'web_source',?,?,'text/plain',?,?,NULL,?,?)",
                params![
                    version,
                    artifact,
                    id.task_id,
                    title,
                    digest,
                    size as i64,
                    id.execution_id,
                    json!({"url":url,"title":title,"retrievedAt":"2026-01-02T03:04:05Z"}).to_string(),
                    now()
                ],
            )?;
            Ok(())
        })
        .unwrap();
}

#[test]
fn material_list_shows_cached_web_sources_with_authority() {
    let (state, id) = setup("credit-build-validation", "source_reuse_list");
    web_source_fixture(
        &state,
        &id,
        "art_list_web",
        "artv_list_web",
        "https://www.sec.gov/Archives/edgar/data/1090727/000109072725000001/q3.htm",
        "SEC filing",
        "Revenue 1,234 million",
    );
    let listed = tool_material_list(&state, &id).unwrap();
    let sources = listed["webSources"].as_array().expect("webSources");
    assert_eq!(sources.len(), 1, "{listed}");
    assert_eq!(sources[0]["materialVersionId"], "artv_list_web");
    assert_eq!(sources[0]["url"], json!("https://www.sec.gov/Archives/edgar/data/1090727/000109072725000001/q3.htm"));
    assert_eq!(
        sources[0]["authority"], "A",
        "exchange/regulator hosts are primary sources"
    );
    let hint = listed["hint"].as_str().unwrap_or("");
    assert!(hint.contains("不要重复"), "{hint}");
}

#[test]
fn web_fetch_reuses_the_cached_source_and_reports_authority() {
    let (state, id) = setup("credit-build-validation", "source_reuse_fetch");
    web_source_fixture(
        &state,
        &id,
        "art_fetch_web",
        "artv_fetch_web",
        "https://www.sec.gov/report.htm",
        "SEC report",
        "Net profit 88 million",
    );
    // No network access is configured for this state: a cache miss would fail,
    // so a successful read proves the cached copy was used.
    let fetched = tool_web_fetch(&state, &id, &json!({"url":"https://www.sec.gov/report.htm"})).unwrap();
    assert_eq!(fetched["cached"], true, "{fetched}");
    assert_eq!(fetched["engine"], "task_source_cache");
    assert_eq!(fetched["authority"], "A");
    assert_eq!(fetched["sourceArtifactVersionId"], "artv_fetch_web");
    assert!(fetched["text"].as_str().unwrap_or("").contains("Net profit"));
}

#[test]
fn material_read_returns_several_windows_in_one_call() {
    let (state, id) = setup("credit-build-validation", "source_reuse_ranges");
    let text = "封面：年报\n\n第一节 摘要\n收入 100\n\n表格\n项目 数值\n利润 20\n\n脚注：单位百万元";
    web_source_fixture(
        &state,
        &id,
        "art_ranges_web",
        "artv_ranges_web",
        "https://example.com/annual.txt",
        "年报",
        text,
    );
    let batched = tool_material_read(
        &state,
        &id,
        &json!({"materialVersionId":"artv_ranges_web","ranges":[
            {"offset":0,"maxChars":6},
            {"offset":18,"maxChars":8}
        ]}),
    )
    .unwrap();
    assert_eq!(batched["batched"], true, "{batched}");
    let segments = batched["segments"].as_array().unwrap();
    assert_eq!(segments.len(), 2);
    assert_eq!(segments[0]["requestedOffset"], 0);
    assert_eq!(segments[1]["requestedOffset"], 18);
    assert!(segments[1]["offset"].as_u64().unwrap() >= 18);
    assert!(segments[0]["text"].as_str().unwrap().contains("封面"));
    assert!(batched["hint"].as_str().unwrap().contains("不能拼成一段正文"));

    let too_many: Vec<Value> = (0..9).map(|i| json!({"offset":i,"maxChars":2})).collect();
    let error = tool_material_read(
        &state,
        &id,
        &json!({"materialVersionId":"artv_ranges_web","ranges":too_many}),
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("一次最多读取 8 段"), "{error}");
}

#[test]
fn paging_digest_ignores_lifecycle_but_not_content() {
    let base = json!({
        "resultId":"res_1",
        "content":{"body":"净利率 12.3%"},
        "reviewState":"PENDING",
        "counts":{"findings":2},
        "updatedAt":"2026-01-02T00:00:00Z",
        "progress":{"step":1}
    });
    let mut moved = base.clone();
    moved["reviewState"] = json!("ACCEPTED");
    moved["counts"] = json!({"findings":5});
    moved["updatedAt"] = json!("2026-01-03T00:00:00Z");
    moved["progress"] = json!({"step":4});
    assert_eq!(
        context_paging_digest(&base),
        context_paging_digest(&moved),
        "lifecycle fields must not invalidate a paging cursor"
    );
    let mut edited = base.clone();
    edited["content"]["body"] = json!("净利率 13.1%");
    assert_ne!(context_paging_digest(&base), context_paging_digest(&edited));
}
