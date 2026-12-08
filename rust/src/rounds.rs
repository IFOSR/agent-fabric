//! The current round is the latest user request. Earlier rounds are frozen
//! history: their deliverables stay reviewable and downloadable, but a later
//! question never rewrites them and never waits on them.
//!
//! This module is the single implementation of that rule. Every call site that
//! needs "which round is current" or "is this delivery bound to it" goes
//! through here instead of re-writing the message query.
//!
//! Wire contract (see `docs/round-contract.md`):
//! - a deliverable's `snapshot.sourceMessageId` is written once at creation and
//!   is immutable (SQLite trigger `deliverables_immutable`);
//! - legacy deliverables without a binding are treated as current so frozen
//!   historical work stays reachable;
//! - a report/answer/receipt belongs to exactly one round.

use anyhow::Result;
use rusqlite::{params, OptionalExtension};
use serde_json::Value;

use crate::db::get_json;

/// ID of the latest user message for a task, or JSON null when none exists.
pub fn latest_user_message_id(conn: &rusqlite::Connection, task_id: &str) -> Result<Value> {
    Ok(get_json(
        conn,
        "SELECT id FROM messages WHERE task_id=? AND sender='user' ORDER BY created_at DESC,rowid DESC LIMIT 1",
        params![task_id],
    )?
    .map(|row| row["id"].clone())
    .unwrap_or(Value::Null))
}

/// Whether a delivery's bound request is still the task's latest request.
/// Unbound (legacy) deliveries are current by definition.
pub fn is_current_source(
    conn: &rusqlite::Connection,
    task_id: &str,
    source_message_id: Option<&str>,
) -> Result<bool> {
    let Some(bound) = source_message_id else {
        return Ok(true);
    };
    Ok(latest_user_message_id(conn, task_id)?.as_str() == Some(bound))
}

/// Round binding stored on a deliverable, if any.
pub fn deliverable_source(
    conn: &rusqlite::Connection,
    task_id: &str,
    deliverable_id: &str,
) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT json_extract(snapshot,'$.sourceMessageId') FROM deliverables WHERE id=? AND task_id=?",
            params![deliverable_id, task_id],
            |row| row.get(0),
        )
        .optional()?
        .flatten())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Db;

    #[test]
    fn unbound_deliveries_stay_current_and_bound_ones_follow_the_latest_request() {
        let dir = std::env::temp_dir().join(format!("af-rounds-{}", uuid::Uuid::new_v4().simple()));
        let db = Db::open(&dir.join("af.sqlite")).unwrap();
        db.write(|tx| {
            tx.tx.execute("INSERT INTO tasks (id,title,goal,owner_id,status,scenario_id,scenario_snapshot_id,created_at,updated_at) VALUES ('t','t','g','u','ACTIVE','s','snap','2026-01-01','2026-01-01')", [])?;
            tx.tx.execute("INSERT INTO messages (id,task_id,session_id,sender,role,content,created_at) VALUES ('m1','t','s','user','user','first','2026-01-01T00:00:00Z')", [])?;
            tx.tx.execute("INSERT INTO messages (id,task_id,session_id,sender,role,content,created_at) VALUES ('m2','t','s','user','user','second','2026-01-02T00:00:00Z')", [])?;
            Ok(())
        })
        .unwrap();
        let conn = db.read_conn();
        assert_eq!(latest_user_message_id(&conn, "t").unwrap(), serde_json::json!("m2"));
        assert!(is_current_source(&conn, "t", None).unwrap());
        assert!(is_current_source(&conn, "t", Some("m2")).unwrap());
        assert!(!is_current_source(&conn, "t", Some("m1")).unwrap());
        drop(conn);
        drop(db);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
