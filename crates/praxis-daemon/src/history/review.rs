//! Review notes refer to an immutable workspace_changed event on this host.
use super::{Event, History, Result, insert_event_db};
use crate::rpc::types::SessionReviewParams;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::{Value, json};

pub(crate) fn current(db: &Connection, session: &str, turn: &str) -> Result<Option<i64>> {
    Ok(db
        .query_row(
            "SELECT seq FROM events WHERE session_id=?1 AND turn_id=?2 AND kind='workspace_changed'
         AND EXISTS (SELECT 1 FROM workspace_files WHERE session_id=?1 AND turn_id=?2)
         ORDER BY seq DESC LIMIT 1",
            params![session, turn],
            |r| r.get(0),
        )
        .optional()?)
}

pub(crate) fn attach(history: &History, turn: &str, diff: &mut Value) -> Result<()> {
    let mut stmt = history.db.prepare("SELECT payload FROM events WHERE session_id=?1 AND turn_id=?2 AND kind='review_added' ORDER BY seq")?;
    let mut notes = Vec::new();
    for row in stmt.query_map(params![history.session, turn], |r| r.get::<_, String>(0))? {
        notes.push(serde_json::from_str::<Value>(&row?)?);
    }
    diff["reviews"] = Value::Array(notes);
    if diff["complete"] == true {
        diff["review_version"] = json!(current(&history.db, &history.session, turn)?);
    }
    Ok(())
}

pub(crate) fn add(
    db: &mut Connection,
    request: &SessionReviewParams,
    principal: &crate::platform::identity::Principal,
) -> Result<Option<Event>> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if current(&tx, &request.session_id, &request.turn_id)? != Some(request.version) {
        return Ok(None);
    }
    let event = insert_event_db(
        &tx,
        &request.session_id,
        &request.turn_id,
        "review_added",
        &json!({
            "actor":principal, "version": request.version, "origin":request.origin, "note":request.note.trim(),
        }),
    )?;
    tx.commit()?;
    Ok(Some(event))
}
