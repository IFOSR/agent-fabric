// Split from `api.rs` by resource (F-16).
use super::*;

pub(super) async fn events(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Sse<impl Stream<Item = Result<Event, Infallible>>>> {
    let user = require_user_async(&state, &headers).await?;
    let perms = require_task_perm(&state, &user, &task_id, "view")?;
    let can_audit = perms.iter().any(|p|p=="audit");
    let cursor_only = q.get("mode").map(String::as_str) == Some("live");
    let after: i64 = q.get("after").and_then(|v| v.parse().ok()).unwrap_or(0);
    let mut rx = state.hub.subscribe();
    let mut delta_rx = state.delta_hub.subscribe();
    // Snapshot consumers subscribe first and fetch authoritative state on ready.
    // Other consumers retain the replay contract.
    let history = if !can_audit || cursor_only {
        Vec::new()
    } else {
        let history_task = task_id.clone();
        state.db.read_async(move |c| get_all_json(
            c,
            "SELECT * FROM audit_events WHERE task_id=? AND seq>? ORDER BY seq LIMIT 2000",
            params![history_task, after],
        )).await?
    };
    let task = task_id.clone();
    let mut last_sent = history
        .iter()
        .filter_map(|row| row["seq"].as_i64())
        .max()
        .unwrap_or(after);
    let stream = async_stream::stream! {
        yield Ok(Event::default().event("ready").data(json!({ "cursor": after, "taskId": task }).to_string()));
        for row in history {
            let seq = row["seq"].as_i64().unwrap_or(0);
            let payload = audit_row_to_event(&row);
            yield Ok(Event::default().event("af.event").id(seq.to_string()).data(payload.to_string()));
        }
        loop {
            tokio::select! {
                event = rx.recv() => match event {
                    Ok(ev) if ev.task_id == task => {
                        if ev.seq > last_sent {
                            last_sent = ev.seq;
                            let public_event = if can_audit && !cursor_only { serde_json::to_value(&ev).unwrap_or(Value::Null) } else { json!({"taskId":ev.task_id,"seq":ev.seq}) };
                            if let Ok(text) = serde_json::to_string(&public_event) {
                                yield Ok(Event::default().event("af.event").id(ev.seq.to_string()).data(text));
                            }
                        }
                    }
                    Ok(_) => {}
                    // A dropped event is a gap, not a no-op: tell the client so it
                    // refetches authoritative state instead of silently diverging.
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                        let payload = resync_payload(&task, last_sent, skipped);
                        yield Ok(Event::default().event("resync").data(payload.to_string()));
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                },
                delta = delta_rx.recv() => match delta {
                    Ok(delta) if delta["taskId"].as_str() == Some(task.as_str()) => {
                        yield Ok(Event::default().event("message.delta").data(delta.to_string()));
                    }
                    Ok(_) => {}
                    // A dropped event is a gap, not a no-op: tell the client so it
                    // refetches authoritative state instead of silently diverging.
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                        let payload = resync_payload(&task, last_sent, skipped);
                        yield Ok(Event::default().event("resync").data(payload.to_string()));
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                },
            }
        }
    };
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

/// Wire payload for a gap notice. The client must refetch; `cursor` is the
/// last event this stream actually delivered.
pub(crate) fn resync_payload(task_id: &str, cursor: i64, skipped: u64) -> Value {
    json!({
        "taskId": task_id,
        "cursor": cursor,
        "skipped": skipped,
        "reason": "lagged",
    })
}

pub(super) fn audit_row_to_event(row: &Value) -> Value {
    json!({
        "recordId": row["record_id"],
        "taskId": row["task_id"],
        "seq": row["seq"],
        "executionId": row["execution_id"],
        "actor": { "type": row["actor_type"], "id": row["actor_id"], "role": row["actor_role"] },
        "type": row["type"],
        "occurredAt": row["occurred_at"],
        "payload": row.get("payload").and_then(Value::as_str).and_then(|s| serde_json::from_str::<Value>(s).ok()).unwrap_or_else(|| json!({})),
        "causationId": row["causation_id"],
        "payloadRef": row["payload_ref"],
    })
}
