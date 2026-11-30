//! Permanent task deletion, including append-only history and recovery state.
//! Only an explicit deletion fence permits erasure; ordinary history stays immutable.
use crate::db::{now_iso, Db};
use crate::runtime::AppState;
use crate::store::{BlobStore, TaskFs};
use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::BTreeSet;

fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// Discover ownership from the schema so new task tables cannot silently escape deletion.
pub(crate) fn task_tables(conn: &Connection) -> rusqlite::Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT m.name FROM sqlite_master m WHERE m.type='table' AND m.name<>'deleted_tasks'
         AND EXISTS (SELECT 1 FROM pragma_table_info(m.name) WHERE name='task_id') ORDER BY m.name",
    )?;
    let rows = stmt.query_map([], |r| r.get(0))?;
    rows.collect()
}

pub fn ensure_guards(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "DROP TRIGGER IF EXISTS audit_events_no_delete;
         CREATE TRIGGER audit_events_no_delete BEFORE DELETE ON audit_events
         WHEN NOT EXISTS (SELECT 1 FROM deleted_tasks WHERE task_id=OLD.task_id)
         BEGIN SELECT RAISE(ABORT, 'audit_events are append-only'); END;",
    )?;
    for (table, column) in task_tables(conn)?
        .into_iter()
        .map(|t| (t, "task_id"))
        .chain(std::iter::once(("tasks".into(), "id")))
    {
        for operation in ["INSERT", "UPDATE"] {
            let old_guard = if operation == "UPDATE" {
                format!(" OR task_id=OLD.{}", column)
            } else {
                String::new()
            };
            conn.execute_batch(&format!(
                "CREATE TRIGGER IF NOT EXISTS {} BEFORE {} ON {}
                 WHEN EXISTS (SELECT 1 FROM deleted_tasks WHERE task_id=NEW.{}{})
                 BEGIN SELECT RAISE(ABORT, 'task was permanently deleted'); END;",
                quoted(&format!(
                    "deleted_task_{}_{}",
                    table,
                    operation.to_lowercase()
                )),
                operation,
                quoted(&table),
                column,
                old_guard,
            ))?;
        }
    }
    // The create response contains a complete snapshot. A late cache write must
    // not reintroduce it after the task has been deleted.
    for operation in ["INSERT", "UPDATE"] {
        conn.execute_batch(&format!(
            "CREATE TRIGGER IF NOT EXISTS deleted_task_cache_{} BEFORE {} ON idempotency_keys
             WHEN json_valid(NEW.response) AND EXISTS (SELECT 1 FROM deleted_tasks
                WHERE task_id=json_extract(NEW.response,'$.task.id'))
             BEGIN SELECT RAISE(ABORT, 'task was permanently deleted'); END;",
            operation.to_lowercase(),
            operation,
        ))?;
    }
    Ok(())
}

pub fn require_live_task(db: &Db, task_id: &str) -> Result<()> {
    let live: bool = db.read(|c| {
        c.query_row(
            "SELECT EXISTS(SELECT 1 FROM tasks WHERE id=? AND NOT EXISTS
          (SELECT 1 FROM deleted_tasks WHERE task_id=tasks.id))",
            params![task_id],
            |r| r.get(0),
        )
    })?;
    anyhow::ensure!(live, "task not found or permanently deleted");
    Ok(())
}

pub fn retry_owner(db: &Db, task_id: &str) -> Result<Option<String>> {
    db.read(|c| {
        c.query_row(
            "SELECT requested_by FROM deleted_tasks WHERE task_id=?",
            params![task_id],
            |r| r.get(0),
        )
        .optional()
    })
}

/// Fence first, then terminate processes. Pending cleanup survives any failure
/// or server restart; no user content is retained once erasure completes.
fn begin(db: &Db, task_id: &str, requested_by: &str) -> Result<()> {
    db.write(|tx| {
        let pending: bool = tx.tx.query_row("SELECT EXISTS(SELECT 1 FROM deleted_tasks WHERE task_id=?)", params![task_id], |r| r.get(0))?;
        if pending { return Ok(()); }
        let mut stmt = tx.tx.prepare("SELECT DISTINCT blob_digest FROM artifact_versions WHERE task_id=?")?;
        let digests: Vec<String> = stmt.query_map(params![task_id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        drop(stmt);
        tx.tx.execute("UPDATE tasks SET status='STOPPED', stop_epoch=stop_epoch+1, updated_at=? WHERE id=?", params![now_iso(), task_id])?;
        tx.tx.execute("UPDATE executions SET status='STOPPED', run_state='IDLE', cleanup_state='RELEASED' WHERE task_id=?", params![task_id])?;
        tx.tx.execute("INSERT INTO deleted_tasks(task_id,requested_by,blob_digests) VALUES (?,?,?)", params![task_id, requested_by, serde_json::to_string(&digests)?])?;
        Ok(())
    })
}

fn purge_rows(db: &Db, task_id: &str) -> Result<()> {
    db.write(|tx| {
        let fenced: bool = tx.tx.query_row("SELECT EXISTS(SELECT 1 FROM deleted_tasks WHERE task_id=?)", params![task_id], |r| r.get(0))?;
        anyhow::ensure!(fenced, "task deletion requires a durable fence");
        // All FK checks run at commit: artifact_versions/artifacts and future
        // task tables are erased together regardless of discovery order.
        tx.tx.execute_batch("PRAGMA defer_foreign_keys=ON")?;
        for table in task_tables(&tx.tx)? {
            tx.tx.execute(&format!("DELETE FROM {} WHERE task_id=?", quoted(&table)), params![task_id])?;
        }
        tx.tx.execute("DELETE FROM idempotency_keys WHERE json_valid(response) AND json_extract(response,'$.task.id')=?", params![task_id])?;
        tx.tx.execute("DELETE FROM tasks WHERE id=?", params![task_id])?;
        Ok(())
    })
}

pub(crate) fn referenced_blobs(conn: &Connection) -> Result<BTreeSet<String>> {
    let mut keep = BTreeSet::new();
    for sql in [
        "SELECT blob_digest FROM artifact_versions",
        "SELECT blob_digest FROM scenario_source_versions UNION SELECT extracted_digest FROM scenario_source_versions WHERE extracted_digest IS NOT NULL",
        "SELECT blob_digest FROM extension_versions",
    ] {
        let mut stmt = conn.prepare(sql)?;
        for item in stmt.query_map([], |r| r.get::<_, String>(0))? { keep.insert(item?); }
    }
    // Revisions persist their editable/effective closure in the same store.
    let mut stmt = conn.prepare("SELECT editable,effective FROM scenario_revisions")?;
    for item in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
        let (editable, effective) = item?;
        keep.insert(crate::scenario::digest_text(&editable));
        keep.insert(crate::scenario::digest_text(&effective));
    }
    Ok(keep)
}

fn finish(db: &Db, blobs: &BlobStore, task_fs: &TaskFs, task_id: &str) -> Result<()> {
    purge_rows(db, task_id)?;
    let dir = task_fs.task_dir(task_id);
    match std::fs::remove_dir_all(&dir) {
        Ok(()) => (),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => return Err(e).context("任务已停止，任务文件清理失败，请重试删除"),
    }
    let raw: String = db.read(|c| {
        c.query_row(
            "SELECT blob_digests FROM deleted_tasks WHERE task_id=?",
            params![task_id],
            |r| r.get(0),
        )
    })?;
    let digests: Vec<String> = serde_json::from_str(&raw)?;
    let keep = referenced_blobs(&db.read_conn())?;
    for digest in digests {
        if !keep.contains(&digest) {
            blobs.remove(&digest)?;
        }
    }
    db.write(|tx| {
        tx.tx.execute(
            "UPDATE deleted_tasks SET blob_digests='[]',completed=1 WHERE task_id=?",
            params![task_id],
        )?;
        Ok(())
    })
}

pub fn delete(state: &AppState, task_id: &str, requested_by: &str) -> Result<()> {
    let _lifecycle = state
        .real
        .lifecycle
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _erasure = state.blobs.erasure();
    begin(&state.db, task_id, requested_by)?;
    crate::real::stop_task(state, task_id);
    finish(&state.db, &state.blobs, &state.task_fs, task_id)
}

/// Complete interrupted erasures before startup recovery can see the tasks.
pub fn resume_pending(db: &Db, blobs: &BlobStore, task_fs: &TaskFs) -> Result<()> {
    let _erasure = blobs.erasure();
    let ids = db.read(|c| {
        let mut stmt = c.prepare("SELECT task_id FROM deleted_tasks WHERE completed=0")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
    })?;
    for id in ids {
        finish(db, blobs, task_fs, &id)?;
    }
    Ok(())
}

/// Repair the earlier DELETE implementation's proven orphans only. System
/// histories (e.g. "runtime") and every extant task remain outside this scope.
pub fn repair_legacy(db: &Db, blobs: &BlobStore, task_fs: &TaskFs) -> Result<()> {
    let _erasure = blobs.erasure();
    let mut ids = BTreeSet::new();
    {
        let conn = db.read_conn();
        for table in task_tables(&conn)? {
            let mut stmt = conn.prepare(&format!(
                "SELECT DISTINCT task_id FROM {} WHERE task_id LIKE 'task_%' AND NOT EXISTS (SELECT 1 FROM tasks WHERE id=task_id)", quoted(&table)))?;
            for id in stmt.query_map([], |r| r.get::<_, String>(0))? {
                let id = id?;
                if generated_task_id(&id) {
                    ids.insert(id);
                }
            }
        }
        let mut stmt = conn.prepare("SELECT json_extract(response,'$.task.id') FROM idempotency_keys WHERE json_valid(response)")?;
        for id in stmt.query_map([], |r| r.get::<_, Option<String>>(0))? {
            if let Some(id) = id? {
                if generated_task_id(&id)
                    && !conn.query_row(
                        "SELECT EXISTS(SELECT 1 FROM tasks WHERE id=?)",
                        params![id],
                        |r| r.get::<_, bool>(0),
                    )?
                {
                    ids.insert(id);
                }
            }
        }
    }
    if task_fs.tasks_dir().is_dir() {
        for entry in std::fs::read_dir(task_fs.tasks_dir())? {
            let id = entry?.file_name().to_string_lossy().into_owned();
            if generated_task_id(&id) && db.get_task(&id)?.is_none() {
                ids.insert(id);
            }
        }
    }
    if ids.is_empty() {
        return Ok(());
    }
    let mut erased_rows = 0usize;
    for id in &ids {
        erased_rows += db.read(|conn| {
            let mut count = 0i64;
            for table in task_tables(conn)? {
                count += conn.query_row(
                    &format!("SELECT COUNT(*) FROM {} WHERE task_id=?", quoted(&table)),
                    params![id],
                    |r| r.get::<_, i64>(0),
                )?;
            }
            Ok(count as usize)
        })?;
        begin(db, id, "legacy-deletion-repair")?;
        finish(db, blobs, task_fs, id)?;
    }
    // Old DELETE already discarded artifact rows, so their blobs can no longer
    // be attributed to one task. Collect only content with no live reference,
    // protecting materials, source extractions, extensions and ALL revisions.
    let keep = referenced_blobs(&db.read_conn())?;
    let root = task_fs.data_dir.join("blobs/sha256");
    let mut erased_blobs = 0usize;
    if root.is_dir() {
        for prefix in std::fs::read_dir(root)? {
            let prefix = prefix?;
            if !prefix.file_type()?.is_dir() {
                continue;
            }
            for entry in std::fs::read_dir(prefix.path())? {
                let entry = entry?;
                if !entry.file_type()?.is_file() {
                    continue;
                }
                let digest = format!(
                    "{}{}",
                    prefix.file_name().to_string_lossy(),
                    entry.file_name().to_string_lossy()
                );
                if digest.len() == 64
                    && digest.bytes().all(|b| b.is_ascii_hexdigit())
                    && !keep.contains(&digest)
                {
                    blobs.remove(&digest)?;
                    erased_blobs += 1;
                }
            }
        }
    }
    db.set_setting("task-deletion-legacy-repair", &serde_json::json!({"tasks":ids.len(),"rows":erased_rows,"unreferencedBlobs":erased_blobs,"at":now_iso()}).to_string())?;
    Ok(())
}

fn generated_task_id(id: &str) -> bool {
    id.strip_prefix("task_")
        .is_some_and(|suffix| suffix.len() == 12 && suffix.bytes().all(|b| b.is_ascii_hexdigit()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::types::Value as SqlValue;
    use std::path::PathBuf;

    struct Fixture {
        dir: PathBuf,
        db: Db,
        blobs: BlobStore,
        fs: TaskFs,
    }
    impl Fixture {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("af-delete-{}", uuid::Uuid::new_v4()));
            let db = Db::open(&dir.join("af.sqlite")).unwrap();
            Self {
                blobs: BlobStore::new(&dir),
                fs: TaskFs::new(&dir),
                dir,
                db,
            }
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    pub(super) fn seed(db: &Db, task: &str) {
        db.write(|tx| {
            tx.tx.execute("INSERT INTO tasks(id,title,goal,owner_id,status,scenario_id,scenario_snapshot_id,created_at,updated_at) VALUES (?, 'delete test','delete test','owner','ACTIVE','scenario','snapshot','now','now')", params![task])?;
            tx.tx.execute_batch("PRAGMA defer_foreign_keys=ON")?;
            for table in task_tables(&tx.tx)? {
                let mut stmt = tx.tx.prepare(&format!("PRAGMA table_info({})", quoted(&table)))?;
                let columns = stmt.query_map([], |r| Ok((r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, i64>(3)?, r.get::<_, Option<String>>(4)?, r.get::<_, i64>(5)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
                let mut names = vec![];
                let mut values = vec![];
                for (name, ty, required, default, pk) in columns {
                    if name != "task_id" && pk == 0 && (required == 0 || default.is_some()) { continue; }
                    names.push(quoted(&name));
                    let value = if name == "task_id" { SqlValue::Text(task.into()) }
                        else if name == "artifact_id" { SqlValue::Text(format!("artifacts-{task}-id")) }
                        else if ty == "INTEGER" { SqlValue::Integer(1) }
                        else { SqlValue::Text(format!("{table}-{task}-{name}")) };
                    values.push(value);
                }
                let sql = format!("INSERT INTO {} ({}) VALUES ({})", quoted(&table), names.join(","), vec!["?"; values.len()].join(","));
                tx.tx.execute(&sql, rusqlite::params_from_iter(values)).with_context(|| table.clone())?;
            }
            tx.tx.execute("INSERT INTO idempotency_keys VALUES ('create-task:owner', ?, 'hash', ?, 'now')", params![task, serde_json::json!({"task":{"id":task},"messages":["secret"]}).to_string()])?;
            Ok(())
        }).unwrap();
    }

    #[test]
    fn deletion_erases_all_task_tables_cache_and_files_without_touching_others() {
        let f = Fixture::new();
        seed(&f.db, "task_delete");
        seed(&f.db, "task_keep");
        f.fs.prepare_task_dirs("task_delete").unwrap();
        std::fs::write(
            f.fs.task_dir("task_delete").join("materials/private.txt"),
            "private",
        )
        .unwrap();
        begin(&f.db, "task_delete", "owner").unwrap();
        finish(&f.db, &f.blobs, &f.fs, "task_delete").unwrap_err(); // malformed seeded digest must not be silently accepted
        f.db.write(|tx| {
            tx.tx.execute(
                "UPDATE deleted_tasks SET blob_digests='[]' WHERE task_id='task_delete'",
                [],
            )?;
            Ok(())
        })
        .unwrap();
        finish(&f.db, &f.blobs, &f.fs, "task_delete").unwrap();
        let conn = f.db.read_conn();
        let tables = task_tables(&conn).unwrap();
        assert!(tables.len() >= 29);
        for table in tables {
            let count: i64 = conn
                .query_row(
                    &format!("SELECT COUNT(*) FROM {} WHERE task_id=?", quoted(&table)),
                    ["task_delete"],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(count, 0, "{table}");
            let count: i64 = conn
                .query_row(
                    &format!("SELECT COUNT(*) FROM {} WHERE task_id=?", quoted(&table)),
                    ["task_keep"],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(count, 1, "{table}");
        }
        assert!(!f.fs.task_dir("task_delete").exists());
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM idempotency_keys", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
        for table in ["audit_events", "result_reviews"] {
            assert!(conn
                .execute(
                    &format!("DELETE FROM {table} WHERE task_id='task_keep'"),
                    []
                )
                .is_err());
            assert!(conn
                .execute(
                    &format!("UPDATE {table} SET task_id='task_keep' WHERE task_id='task_keep'"),
                    []
                )
                .is_err());
        }
    }

    #[test]
    fn deletion_fences_late_results_cache_and_task_recreation() {
        let f = Fixture::new();
        seed(&f.db, "task_deleted");
        begin(&f.db, "task_deleted", "owner").unwrap();
        let tables = task_tables(&f.db.read_conn()).unwrap();
        for table in tables {
            assert!(
                f.db.write(|tx| {
                    tx.tx.execute(
                        &format!(
                            "UPDATE {} SET task_id=task_id WHERE task_id='task_deleted'",
                            quoted(&table)
                        ),
                        [],
                    )?;
                    Ok(())
                })
                .is_err(),
                "late update accepted for {table}"
            );
        }
        purge_rows(&f.db, "task_deleted").unwrap();
        assert!(f.db.write(|tx| {
            tx.tx.execute("INSERT INTO tasks(id,title,goal,owner_id,status,scenario_id,scenario_snapshot_id,created_at,updated_at) VALUES ('task_deleted','','','owner','ACTIVE','s','s','','')", [])?;
            Ok(())
        }).is_err());
        assert!(f
            .db
            .write(|tx| {
                tx.audit(
                    "task_deleted",
                    None,
                    crate::models::Actor::af(),
                    "late",
                    serde_json::json!({}),
                )?;
                Ok(())
            })
            .is_err());
        assert!(f.db.write(|tx| { tx.tx.execute("INSERT INTO idempotency_keys VALUES ('s','k','h','{\"task\":{\"id\":\"task_deleted\"}}','now')",[])?; Ok(()) }).is_err());
        // System audit entries have no corresponding business task and remain valid.
        f.db.write(|tx| {
            tx.audit(
                "runtime",
                None,
                crate::models::Actor::af(),
                "system",
                serde_json::json!({}),
            )?;
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn purge_rolls_back_and_restart_finishes_pending_erasure() {
        let f = Fixture::new();
        seed(&f.db, "task_retry");
        begin(&f.db, "task_retry", "owner").unwrap();
        f.db.write(|tx| {
            tx.tx.execute_batch("CREATE TRIGGER test_purge_failure BEFORE DELETE ON messages BEGIN SELECT RAISE(ABORT,'injected failure'); END;")?;
            Ok(())
        })
        .unwrap();
        assert!(purge_rows(&f.db, "task_retry").is_err());
        assert!(f.db.get_task("task_retry").unwrap().is_some());
        assert_eq!(f.db.read(|c| c.query_row("SELECT COUNT(*) FROM artifacts",[],|r| r.get::<_,i64>(0))).unwrap(),1);
        f.db.write(|tx| {
            tx.tx.execute_batch("DROP TRIGGER test_purge_failure")?;
            Ok(())
        })
        .unwrap();
        f.db.write(|tx| {
            tx.tx
                .execute("UPDATE deleted_tasks SET blob_digests='[]'", [])?;
            Ok(())
        })
        .unwrap();
        let reopened = Db::open(&f.dir.join("af.sqlite")).unwrap();
        resume_pending(&reopened, &f.blobs, &f.fs).unwrap();
        assert!(reopened.get_task("task_retry").unwrap().is_none());
        assert_eq!(
            reopened
                .read(
                    |c| c.query_row("SELECT completed FROM deleted_tasks", [], |r| r
                        .get::<_, i64>(0))
                )
                .unwrap(),
            1
        );
    }

    #[test]
    fn filesystem_failure_is_retryable_and_shared_blobs_survive() {
        let f = Fixture::new();
        seed(&f.db, "task_file");
        seed(&f.db, "task_other");
        let (shared, _) = f.blobs.put_text("shared content").unwrap();
        let (private, _) = f.blobs.put_text("private content").unwrap();
        f.db.write(|tx| {
            tx.tx.execute(
                "UPDATE artifact_versions SET blob_digest=? WHERE task_id='task_file'",
                params![shared],
            )?;
            tx.tx.execute(
                "UPDATE artifact_versions SET blob_digest=? WHERE task_id='task_other'",
                params![shared],
            )?;
            Ok(())
        })
        .unwrap();
        begin(&f.db, "task_file", "owner").unwrap();
        f.db.write(|tx| {
            tx.tx.execute(
                "UPDATE deleted_tasks SET blob_digests=?",
                params![serde_json::json!([shared, private]).to_string()],
            )?;
            Ok(())
        })
        .unwrap();
        std::fs::create_dir_all(f.fs.tasks_dir()).unwrap();
        std::fs::write(f.fs.task_dir("task_file"), "blocked by file").unwrap();
        assert!(finish(&f.db, &f.blobs, &f.fs, "task_file").is_err());
        assert_eq!(
            f.db.read(
                |c| c.query_row("SELECT completed FROM deleted_tasks", [], |r| r
                    .get::<_, i64>(0))
            )
            .unwrap(),
            0
        );
        std::fs::remove_file(f.fs.task_dir("task_file")).unwrap();
        resume_pending(&f.db, &f.blobs, &f.fs).unwrap();
        assert!(f.blobs.read(&private).is_err());
        assert!(f.blobs.read(&shared).is_ok());
    }
    #[test]
    fn legacy_repair_erases_only_missing_tasks_and_protects_shared_domain_assets() {
        let f = Fixture::new();
        let gone = "task_123456789abc";
        let live = "task_abcdef123456";
        seed(&f.db, gone);
        seed(&f.db, live);
        let (garbage, _) = f.blobs.put_text("deleted task material").unwrap();
        let (shared, _) = f.blobs.put_text("another task material").unwrap();
        let (source, _) = f.blobs.put_text("source extraction").unwrap();
        let (revision, _) = f.blobs.put_text("frozen revision closure").unwrap();
        f.db.write(|tx| {
            tx.tx.execute("UPDATE artifact_versions SET blob_digest=? WHERE task_id=?", params![garbage,gone])?;
            tx.tx.execute("UPDATE artifact_versions SET blob_digest=? WHERE task_id=?", params![shared,live])?;
            tx.tx.execute("INSERT INTO scenario_source_versions(id,source_id,blob_digest,mime,size,extraction_state,extracted_digest,uploaded_by,created_at) VALUES ('source','source',?,'text/plain',1,'READY',?,'owner','now')",params![shared,source])?;
            tx.tx.execute("INSERT INTO scenario_revisions(id,scenario_id,schema_version,editable,effective,digest,effective_digest,actor_id,created_at) VALUES ('rev','s',1,'frozen revision closure','effective','digest','effective','owner','now')", [])?;
            tx.tx.execute_batch("PRAGMA defer_foreign_keys=ON")?;
            for table in ["artifact_versions","artifacts","executions","agent_sessions"] {
                tx.tx.execute(&format!("DELETE FROM {table} WHERE task_id=?"),params![gone])?;
            }
            tx.tx.execute("DELETE FROM tasks WHERE id=?",params![gone])?;
            tx.audit("runtime",None,crate::models::Actor::af(),"system",serde_json::json!({}))?;
            Ok(())
        }).unwrap();
        repair_legacy(&f.db, &f.blobs, &f.fs).unwrap();
        let tables = task_tables(&f.db.read_conn()).unwrap();
        for table in tables {
            let count =
                f.db.read(|c| {
                    c.query_row(
                        &format!("SELECT COUNT(*) FROM {} WHERE task_id=?", quoted(&table)),
                        params![gone],
                        |r| r.get::<_, i64>(0),
                    )
                })
                .unwrap();
            assert_eq!(count, 0, "{table}");
        }
        assert!(f.db.get_task(live).unwrap().is_some());
        assert!(f.blobs.read(&garbage).is_err());
        for digest in [shared, source, revision] {
            assert!(f.blobs.read(&digest).is_ok());
        }
        assert_eq!(
            f.db.read(|c| c.query_row(
                "SELECT COUNT(*) FROM audit_events WHERE task_id='runtime'",
                [],
                |r| r.get::<_, i64>(0)
            ))
            .unwrap(),
            1
        );
        // Running the repair again changes nothing.
        repair_legacy(&f.db, &f.blobs, &f.fs).unwrap();
    }

    #[test]
    fn deletion_waits_for_blob_publication_before_checking_shared_references() {
        let f = Fixture::new();
        seed(&f.db, "task_a");
        seed(&f.db, "task_b");
        let blobs = std::sync::Arc::new(BlobStore::new(&f.dir));
        let lease = blobs.publication();
        let (digest, _) = blobs.put_text("publication racing deletion").unwrap();
        f.db.write(|tx| {
            tx.tx.execute(
                "UPDATE artifact_versions SET blob_digest=? WHERE task_id='task_a'",
                params![digest],
            )?;
            Ok(())
        })
        .unwrap();
        begin(&f.db, "task_a", "owner").unwrap();
        let (send, receive) = std::sync::mpsc::channel();
        let worker_db = f.db.clone();
        let worker_blobs = blobs.clone();
        let dir = f.dir.clone();
        let worker = std::thread::spawn(move || {
            send.send(()).unwrap();
            let _erasure = worker_blobs.erasure();
            finish(&worker_db, &worker_blobs, &TaskFs::new(&dir), "task_a").unwrap();
        });
        receive.recv().unwrap();
        f.db.write(|tx| {
            tx.tx.execute(
                "UPDATE artifact_versions SET blob_digest=? WHERE task_id='task_b'",
                params![digest],
            )?;
            Ok(())
        })
        .unwrap();
        drop(lease);
        worker.join().unwrap();
        assert!(blobs.read(&digest).is_ok());
    }
}
