//! A task is independent of the session transcript. Forking a chat never copies its claims.
use super::{Result, connect};
use praxis_protocol::protocol::{SharedTask, TaskAction, TaskChange, TaskListParams, TaskStatus};
use rusqlite::{Connection, TransactionBehavior, params};
use std::path::Path;

pub fn list(state: &Path, actor: &str, filter: &TaskListParams) -> Result<Vec<SharedTask>> {
    let db = connect(state)?;
    let workspace = super::bot_workspace(state, actor)?;
    query(&db, filter, workspace.as_deref())
}

fn query(db: &Connection, p: &TaskListParams, workspace: Option<&str>) -> Result<Vec<SharedTask>> {
    let mut stmt = db.prepare_cached("SELECT id,parent_id,title,notes,creator,assignee,status,start_date,due_date,version,updated_at FROM tasks
        WHERE (?1 IS NULL OR id=?1) AND (?2 IS NULL OR parent_id=?2)
          AND (?3 IS NULL OR assignee=?3) AND (?4 IS NULL OR status=?4)
          AND (?5 IS NULL OR EXISTS(SELECT 1 FROM sessions s WHERE s.workspace=?5 AND s.id IN(tasks.assignee,tasks.creator)))
          ORDER BY id DESC")?;
    let mut rows = stmt.query(params![
        p.id,
        p.parent_id,
        p.assignee,
        p.status.map(status_name),
        workspace
    ])?;
    let mut tasks = vec![];
    while let Some(r) = rows.next()? {
        tasks.push(SharedTask {
            id: r.get(0)?,
            parent_id: r.get(1)?,
            title: r.get(2)?,
            notes: r.get(3)?,
            creator: r.get(4)?,
            assignee: r.get(5)?,
            status: serde_json::from_value(serde_json::Value::String(r.get(6)?))?,
            start_date: r.get(7)?,
            due_date: r.get(8)?,
            version: r.get(9)?,
            updated_at: r.get(10)?,
        });
    }
    Ok(tasks)
}
fn status_name(status: TaskStatus) -> String {
    serde_json::to_value(status)
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned()
}
fn date(raw: Option<String>) -> Result<Option<String>> {
    raw.filter(|s| !s.is_empty())
        .map(|s| {
            Ok(chrono::NaiveDate::parse_from_str(&s, "%Y-%m-%d")
                .map_err(|_| "invalid task date")?
                .to_string())
        })
        .transpose()
}

pub fn change(state: &Path, actor: &str, p: TaskChange) -> Result<SharedTask> {
    let workspace = super::bot_workspace(state, actor)?;
    let mut db = connect(state)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let now = chrono::Utc::now().timestamp_millis();
    let creating = matches!(p.action, TaskAction::Create);
    let get = |id| -> Result<SharedTask> {
        query(
            &tx,
            &TaskListParams {
                id: Some(id),
                ..Default::default()
            },
            workspace.as_deref(),
        )?
        .pop()
        .ok_or_else(|| "unknown task".into())
    };
    let mut t = if creating {
        if let Some(parent) = p.parent_id {
            let parent = get(parent)?;
            if actor != "owner"
                && actor != parent.creator
                && parent.assignee.as_deref() != Some(actor)
            {
                return Err("claim this task before editing it".into());
            }
            if matches!(parent.status, TaskStatus::Done | TaskStatus::Cancelled) {
                return Err("reopen the parent first".into());
            }
        }
        SharedTask {
            id: 0,
            parent_id: p.parent_id,
            title: String::new(),
            notes: String::new(),
            creator: actor.into(),
            assignee: None,
            status: TaskStatus::Pending,
            start_date: None,
            due_date: None,
            version: 1,
            updated_at: now,
        }
    } else {
        let id = p.id.ok_or("task id required")?;
        let task = get(id)?;
        if p.version.is_some_and(|v| v != task.version) {
            return Err("task changed, refresh before editing".into());
        }
        if p.parent_id.is_some() {
            return Err("parent is set at creation".into());
        }
        task
    };
    let closed = |s| matches!(s, TaskStatus::Done | TaskStatus::Cancelled);
    match p.action {
        TaskAction::Claim => {
            if closed(t.status) || t.assignee.as_deref().is_some_and(|a| a != actor) {
                return Err("task is closed or already assigned".into());
            }
            t.assignee = Some(actor.into());
            t.status = TaskStatus::InProgress;
        }
        TaskAction::Assign | TaskAction::Update | TaskAction::Create => {
            if matches!(p.action, TaskAction::Assign) && p.assignee.is_none() {
                return Err("task assignee required".into());
            }
            if actor != "owner" && actor != t.creator && t.assignee.as_deref() != Some(actor) {
                return Err("claim this task before editing it".into());
            }
            if let Some(a) = p.assignee {
                t.assignee = Some(a).filter(|a| !a.is_empty());
            }
            if let Some(title) = p.title {
                t.title = title.trim().to_owned()
            }
            if t.title.is_empty() {
                return Err("task title required".into());
            }
            if let Some(notes) = p.notes {
                t.notes = notes
            }
            if p.start_date.is_some() {
                t.start_date = date(p.start_date)?
            }
            if p.due_date.is_some() {
                t.due_date = date(p.due_date)?
            }
            if matches!((&t.start_date,&t.due_date),(Some(s),Some(d)) if d<s) {
                return Err("due date precedes start date".into());
            }
            if let Some(status) = p.status {
                if !creating && closed(status) && tx.query_row("SELECT EXISTS(SELECT 1 FROM tasks WHERE parent_id=? AND status NOT IN ('done','cancelled'))",[t.id],|r|r.get::<_,bool>(0))? {return Err("finish or cancel open subtasks first".into())}
                if closed(t.status)
                    && !closed(status)
                    && let Some(parent) = t.parent_id
                    && tx.query_row(
                        "SELECT status IN ('done','cancelled') FROM tasks WHERE id=?",
                        [parent],
                        |r| r.get::<_, bool>(0),
                    )?
                {
                    return Err("reopen the parent first".into());
                }
                t.status = status;
            }
        }
    }
    t.updated_at = now;
    if creating {
        tx.execute("INSERT INTO tasks(parent_id,title,notes,creator,assignee,status,start_date,due_date,updated_at) VALUES (?,?,?,?,?,?,?,?,?)",params![t.parent_id,t.title,t.notes,t.creator,t.assignee,status_name(t.status),t.start_date,t.due_date,now])?;
        t.id = tx.last_insert_rowid();
    } else {
        t.version += 1;
        tx.execute("UPDATE tasks SET title=?,notes=?,assignee=?,status=?,start_date=?,due_date=?,version=?,updated_at=? WHERE id=?",params![t.title,t.notes,t.assignee,status_name(t.status),t.start_date,t.due_date,t.version,now,t.id])?;
    }
    tx.commit()?;
    Ok(t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn concurrent_claim_and_subtask_completion() -> Result<()> {
        let root = tempfile::tempdir()?;
        let state = root.path();
        let op = |a, p| change(state, a, serde_json::from_value(p).unwrap());
        let parent = op("owner", json!({"action":"create","title":"Review"}))?;
        assert!(
            op(
                "stranger",
                json!({"action":"create","title":"block","parent_id":parent.id})
            )
            .is_err()
        );
        let sub = op(
            "owner",
            json!({"action":"create","title":"Evidence","parent_id":parent.id}),
        )?;
        let claim = || json!({"action":"claim","id":sub.id});
        let barrier = std::sync::Barrier::new(2);
        let worker = |actor| {
            barrier.wait();
            op(actor, claim()).is_ok()
        };
        std::thread::scope(|s| {
            let first = s.spawn(|| worker("bot"));
            let second = worker("chat");
            assert_ne!(first.join().unwrap(), second);
        });
        let done = |id| json!({"action":"update","id":id,"status":"done"});
        assert!(op("owner", done(parent.id)).is_err());
        assert!(
            op(
                "owner",
                json!({"action":"update","id":sub.id,"version":1,"notes":"stale"})
            )
            .is_err()
        );
        op("owner", done(sub.id))?;
        op("owner", done(parent.id))?;
        assert!(op("bot", claim()).is_err());
        assert_eq!(
            list(
                state,
                "owner",
                &TaskListParams {
                    status: Some(TaskStatus::Done),
                    ..Default::default()
                }
            )?
            .len(),
            2
        );
        Ok(())
    }
}
