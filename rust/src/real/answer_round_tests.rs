// A round the user asked as a plain question is finished by the answer itself.
// These tests pin the boundary: what settles an answer round, and what must
// never be masked by one.

fn answer_db() -> Db {
    let dir = std::env::temp_dir().join(format!(
        "af-answer-round-{}",
        uuid::Uuid::new_v4().simple()
    ));
    Db::open(&dir.join("af.sqlite")).unwrap()
}

fn seed(db: &Db, intent: &str) {
    db.write(|tx| {
        tx.tx.execute(
            "INSERT INTO tasks(id,title,goal,owner_id,status,scenario_id,scenario_snapshot_id,created_at,updated_at,round_intent)
             VALUES ('t','t','g','u','ACTIVE','s','s','2026-01-01','2026-01-01',?)",
            params![intent],
        )?;
        tx.tx.execute(
            "INSERT INTO executions(id,task_id,session_id,role,status,run_state,cleanup_state,created_at,updated_at)
             VALUES ('main','t','s','main','ACTIVE','IDLE','PRESENT','2026-01-01','2026-01-01')",
            [],
        )?;
        tx.tx.execute(
            "INSERT INTO messages(id,task_id,session_id,sender,role,content,created_at)
             VALUES ('m_user','t','s','user','user','最终给他的授信额度是多少？','2026-01-01T00:00:00Z')",
            [],
        )?;
        Ok(())
    })
    .unwrap();
}

fn assistant_message(db: &Db, id: &str, content: &str, at: &str) {
    db.write(|tx| {
        tx.tx.execute(
            "INSERT INTO messages(id,task_id,session_id,sender,role,content,created_at)
             VALUES (?,'t','s','assistant','main',?,?)",
            params![id, content, at],
        )?;
        Ok(())
    })
    .unwrap();
}

fn deliverable(db: &Db, id: &str, status: &str, source_message: &str) {
    db.write(|tx| {
        tx.tx.execute(
            "INSERT INTO deliverables(id,task_id,form,status,title,content,result_refs,snapshot,digest,created_by_execution_id,created_at)
             VALUES (?,'t','document',?,'报告','{}','[]',?,'d','main','2026-01-01T00:00:00Z')",
            params![id, status, json!({"sourceMessageId": source_message}).to_string()],
        )?;
        Ok(())
    })
    .unwrap();
}

fn refresh(db: &Db) -> String {
    db.write(|tx| refresh_task_status_from_deliveries(&tx.tx, "t")).unwrap()
}

fn stored(db: &Db) -> String {
    db.read(|c| c.query_row("SELECT status FROM tasks WHERE id='t'", [], |r| r.get(0)))
        .unwrap()
}

#[test]
fn answered_question_round_is_delivered_without_a_deliverable() {
    let db = answer_db();
    seed(&db, "answer");
    assistant_message(&db, "m_answer", "本次建议新增额度 20 亿元。", "2026-01-01T00:01:00Z");
    assert_eq!(refresh(&db), "DELIVERED");
    assert_eq!(stored(&db), "DELIVERED");
}

#[test]
fn unanswered_question_round_stays_active() {
    let db = answer_db();
    seed(&db, "answer");
    // Only an earlier round's reply exists; this round has no answer yet.
    assistant_message(&db, "m_old", "上一轮的报告正文。", "2025-12-31T23:59:00Z");
    assert_eq!(refresh(&db), "ACTIVE");
}

#[test]
fn reply_recorded_before_the_request_does_not_settle() {
    let db = answer_db();
    seed(&db, "answer");
    db.write(|tx| {
        tx.tx.execute("DELETE FROM messages WHERE id='m_user'", [])?;
        Ok(())
    })
    .unwrap();
    // Same timestamp as the request, but written before it.
    assistant_message(&db, "m_old", "上一轮的报告正文。", "2026-01-01T00:00:00Z");
    db.write(|tx| {
        tx.tx.execute(
            "INSERT INTO messages(id,task_id,session_id,sender,role,content,created_at)
             VALUES ('m_user','t','s','user','user','最终给他的授信额度是多少？','2026-01-01T00:00:00Z')",
            [],
        )?;
        Ok(())
    })
    .unwrap();
    assert_eq!(refresh(&db), "ACTIVE");
}

#[test]
fn thinking_only_message_does_not_settle_a_question() {
    let db = answer_db();
    seed(&db, "answer");
    assistant_message(&db, "m_thinking", "   ", "2026-01-01T00:01:00Z");
    assert_eq!(refresh(&db), "ACTIVE");
}

#[test]
fn running_coordinator_stays_active() {
    let db = answer_db();
    seed(&db, "answer");
    assistant_message(&db, "m_answer", "本次建议新增额度 20 亿元。", "2026-01-01T00:01:00Z");
    db.write(|tx| {
        tx.tx.execute("UPDATE executions SET run_state='RUNNING' WHERE id='main'", [])?;
        Ok(())
    })
    .unwrap();
    assert_eq!(refresh(&db), "ACTIVE");
}

#[test]
fn lost_coordinator_is_supervision_work_not_a_finished_answer() {
    let db = answer_db();
    seed(&db, "answer");
    assistant_message(&db, "m_answer", "本次建议新增额度 20 亿元。", "2026-01-01T00:01:00Z");
    db.write(|tx| {
        tx.tx.execute("UPDATE executions SET status='UNKNOWN' WHERE id='main'", [])?;
        Ok(())
    })
    .unwrap();
    assert_eq!(refresh(&db), "ACTIVE");
}

#[test]
fn pending_user_question_stays_active() {
    let db = answer_db();
    seed(&db, "answer");
    assistant_message(&db, "m_answer", "本次建议新增额度 20 亿元。", "2026-01-01T00:01:00Z");
    db.write(|tx| {
        tx.tx.execute(
            "INSERT INTO human_requests(id,task_id,execution_id,kind,status,title,body,expires_at,created_at)
             VALUES ('r','t','main','question','PENDING','确认口径','请确认','9999-12-31','2026-01-01T00:01:00Z')",
            [],
        )?;
        Ok(())
    })
    .unwrap();
    assert_eq!(refresh(&db), "ACTIVE");
}

#[test]
fn open_specialist_execution_stays_active() {
    let db = answer_db();
    seed(&db, "answer");
    assistant_message(&db, "m_answer", "本次建议新增额度 20 亿元。", "2026-01-01T00:01:00Z");
    db.write(|tx| {
        tx.tx.execute(
            "INSERT INTO executions(id,task_id,session_id,role,status,run_state,cleanup_state,created_at,updated_at)
             VALUES ('child','t','s','financial-analyst','ACTIVE','IDLE','PRESENT','2026-01-01','2026-01-01')",
            [],
        )?;
        Ok(())
    })
    .unwrap();
    assert_eq!(refresh(&db), "ACTIVE");
}

#[test]
fn document_awaiting_review_is_never_masked_by_an_answer() {
    let db = answer_db();
    seed(&db, "answer");
    assistant_message(&db, "m_answer", "本次建议新增额度 20 亿元。", "2026-01-01T00:01:00Z");
    // A document from an earlier round is still waiting for the user.
    deliverable(&db, "d_report", "READY", "m_previous_request");
    assert_ne!(refresh(&db), "DELIVERED");
}

#[test]
fn report_round_still_owes_its_document() {
    let db = answer_db();
    seed(&db, "report");
    assistant_message(&db, "m_answer", "本次建议新增额度 20 亿元。", "2026-01-01T00:01:00Z");
    assert_eq!(refresh(&db), "ACTIVE");
}

#[test]
fn unclear_round_keeps_the_deliverable_rule() {
    let db = answer_db();
    seed(&db, "unclear");
    assistant_message(&db, "m_answer", "本次建议新增额度 20 亿元。", "2026-01-01T00:01:00Z");
    assert_eq!(refresh(&db), "ACTIVE");
}

#[test]
fn stopped_task_is_never_resettled() {
    let db = answer_db();
    seed(&db, "answer");
    assistant_message(&db, "m_answer", "本次建议新增额度 20 亿元。", "2026-01-01T00:01:00Z");
    db.write(|tx| {
        tx.tx.execute("UPDATE tasks SET status='STOPPED' WHERE id='t'", [])?;
        Ok(())
    })
    .unwrap();
    assert_eq!(refresh(&db), "STOPPED");
}
