use super::{History, Result, insert_event_db, new_id, params};
use crate::rpc::types::{ForkBoundary, SessionForkResult};
use serde_json::json;

/// Runs inside the fork's transaction: restores the files and drops the
/// journal of that restore, so a commit that never happens leaves it to be
/// rolled back.
type Restore<'a> = &'a dyn Fn(&rusqlite::Transaction<'_>) -> Result<()>;

impl History {
    pub(crate) fn fork_at(
        &self,
        parent: Option<&str>,
        btw_turns: &[crate::rpc::types::BtwTurn],
        turn: Option<String>,
        requested: Option<crate::rpc::types::ForkBoundary>,
        name: Option<&str>,
    ) -> Result<crate::rpc::types::SessionForkResult> {
        self.fork_with_files(parent, btw_turns, turn, requested, name, None)
    }

    /// `restore` runs inside the transaction, after the branch is written: it
    /// restores the files and drops its journal, so a commit that never
    /// happens leaves the restore to be rolled back.
    pub(crate) fn fork_with_files(
        &self,
        parent: Option<&str>,
        btw_turns: &[crate::rpc::types::BtwTurn],
        turn: Option<String>,
        requested: Option<ForkBoundary>,
        name: Option<&str>,
        restore: Option<Restore<'_>>,
    ) -> Result<SessionForkResult> {
        let tx = rusqlite::Transaction::new_unchecked(
            &self.db,
            rusqlite::TransactionBehavior::Immediate,
        )?;
        let result = self.prepare_fork(turn, requested, restore.is_some())?;
        self.insert_fork(&tx, &result, parent, btw_turns, name, restore)?;
        #[cfg(test)]
        crate::undo::crash_point("fork-commit");
        crate::undo::commit(tx)?;
        Ok(result)
    }

    pub(crate) fn prepare_fork(
        &self,
        turn: Option<String>,
        requested: Option<ForkBoundary>,
        restoring: bool,
    ) -> Result<SessionForkResult> {
        let (source_workspace, source_project, worktree_branch): (
            String,
            Option<String>,
            Option<String>,
        ) = self.db.query_row(
            "SELECT workspace, project, worktree_branch FROM sessions WHERE id=?1",
            [&self.session],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let project = source_project.unwrap_or_else(|| source_workspace.clone());
        // Ordinary forks leave the isolated worktree. Revert continues where it restored files.
        let target_workspace = if worktree_branch.is_some() && !restoring {
            project.clone()
        } else {
            source_workspace
        };
        let mut result = self.fork_position(turn, requested)?;
        result.workspace = target_workspace;
        result.project = project;
        Ok(result)
    }

    pub(crate) fn bind_acp_fork(
        &self,
        result: &SessionForkResult,
        name: Option<&str>,
        profile: &str,
        external_id: &str,
    ) -> Result<()> {
        let tx = rusqlite::Transaction::new_unchecked(
            &self.db,
            rusqlite::TransactionBehavior::Immediate,
        )?;
        let changed: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM events WHERE session_id=?1 AND seq>?2)",
            params![self.session, result.through_seq],
            |r| r.get(0),
        )?;
        if changed {
            return Err("ACP session changed during fork".into());
        }
        self.insert_fork(&tx, result, None, &[], name, None)?;
        let bound = tx.execute(
            "UPDATE sessions SET backend='acp', backend_profile=?2, acp_session_id=?3
             WHERE id=?1 AND NOT EXISTS (SELECT 1 FROM sessions
             WHERE backend='acp' AND backend_profile=?2 AND acp_session_id=?3)",
            params![result.session_id, profile, external_id],
        )?;
        if bound != 1 {
            return Err("ACP fork returned an already bound session ID".into());
        }
        tx.commit()?;
        Ok(())
    }

    fn insert_fork(
        &self,
        tx: &rusqlite::Transaction<'_>,
        result: &SessionForkResult,
        parent: Option<&str>,
        btw_turns: &[crate::rpc::types::BtwTurn],
        name: Option<&str>,
        restore: Option<Restore<'_>>,
    ) -> Result<()> {
        let target_workspace = &result.workspace;
        let project = &result.project;
        let session = &result.session_id;
        let manual_name = name.is_some();
        let generated = if name.is_none() {
            crate::nickname::allocate(tx, None)?
        } else {
            None
        };
        let name = name.or(generated.as_deref());
        let inserted = tx.execute(
            "INSERT INTO sessions(id,workspace,project,config,snapshot_id,parent_session,name,manual_name) \
             SELECT ?1,?2,?3,config,snapshot_id,NULL,?5,?6 FROM sessions WHERE id=?4 \
             ON CONFLICT(name) WHERE name IS NOT NULL DO NOTHING",
            params![session, target_workspace, project, self.session, name, manual_name],
        )?;
        if let Some(name) = name
            && inserted == 0
        {
            return Err(format!("name {name} is already in use").into());
        }
        if let Some(parent) = parent {
            tx.execute(
                "INSERT INTO session_forks(child,parent) VALUES (?1,?2)",
                params![session, parent],
            )?;
        }
        tx.execute(
            "INSERT INTO events(session_id,seq,turn_id,kind,payload,at) \
             SELECT ?1,seq,turn_id,kind,payload,at FROM events WHERE session_id=?2
             AND seq<=?3 AND (kind IN ('context_fold','context_compact','goal_set','goal_done','goal_cleared','todo_updated','mode_changed','sandbox_changed') OR turn_id IN
                 (SELECT turn_id FROM events WHERE session_id=?2 AND seq<=?3 AND (kind IN ('turn_finished','turn_cancelled','turn_failed') OR (kind='execution_finished' AND json_extract(payload,'$.unknown')=1))))
             AND kind NOT IN ('inbox_queued','inbox_steered','inbox_redirected','inbox_dismissed','model_usage','auto_started','auto_stopped','process_started','process_exited','progress_updated','job_started','job_exited')",
            params![session, self.session, result.through_seq],
        )?;
        // User branches can revert inherited turns only in the same workspace.
        if restore.is_some()
            || (self.worktree_branch().is_none() && parent.is_none() && btw_turns.is_empty())
        {
            tx.execute(
                "INSERT INTO workspace_turns(session_id,turn_id,status,created_at)
                 SELECT ?1,turn_id,status,created_at FROM workspace_turns WHERE session_id=?2
                 AND turn_id IN (SELECT turn_id FROM events WHERE session_id=?1 AND kind='workspace_changed') ORDER BY rowid",
                params![session, self.session],
            )?;
            tx.execute(
                "INSERT INTO workspace_files(session_id,turn_id,side,path,mode,size,data)
                 SELECT ?1,turn_id,side,path,mode,size,data FROM workspace_files WHERE session_id=?2
                 AND turn_id IN (SELECT turn_id FROM workspace_turns WHERE session_id=?1)",
                params![session, self.session],
            )?;
        }
        // Pins open no turn; keep those whose message the fork has.
        tx.execute(
            "INSERT INTO events(session_id,seq,turn_id,kind,payload,at) \
             SELECT ?1,seq,turn_id,kind,payload,at FROM events WHERE session_id=?2
             AND seq<=?3 AND kind IN ('message_pinned','message_unpinned')
             AND json_extract(payload,'$.source_seq') IN (SELECT seq FROM events WHERE session_id=?1)",
            params![session, self.session, result.through_seq],
        )?;
        super::search::index_session_events(tx, session)?;
        tx.execute(
            "INSERT INTO artifacts(id,session_id,path,size,name,mime,turn_id,sha256,created_at) SELECT id,?1,path,size,name,mime,turn_id,sha256,created_at FROM artifacts WHERE session_id=?2
             AND (?3 OR id IN (SELECT json_extract(payload,'$.id') FROM events WHERE session_id=?1 AND kind='artifact_added') OR id IN (SELECT json_extract(json_extract(payload,'$.output'),'$.outputId')
             FROM events WHERE session_id=?1 AND kind='execution_finished' AND json_valid(json_extract(payload,'$.output'))))",
            params![session, self.session, result.turn_id.is_none()],
        )?;
        for turn in btw_turns {
            let turn_id = new_id();
            insert_event_db(
                tx,
                session,
                &turn_id,
                "turn_started",
                &json!({"kind": "message"}),
            )?;
            insert_event_db(
                tx,
                session,
                &turn_id,
                "user_message",
                &json!({"role": "user", "content": turn.question}),
            )?;
            insert_event_db(
                tx,
                session,
                &turn_id,
                "model_output",
                &json!([{
                    "type": "message",
                    "role": "assistant",
                    "content": [{"type": "output_text", "text": turn.answer}],
                }]),
            )?;
            insert_event_db(
                tx,
                session,
                &turn_id,
                "turn_finished",
                &json!({"text": turn.answer}),
            )?;
        }
        tx.execute(
            "UPDATE sessions SET read_through=COALESCE((SELECT MAX(seq) FROM events WHERE session_id=?1),0) WHERE id=?1",
            [session],
        )?;
        // Prepare the branch first. A conflict applying the files rolls back the fork.
        if let Some(restore) = restore {
            tx.execute(
                "INSERT OR REPLACE INTO workspace_redo
                 SELECT ?1,?2,?3,?4,
                    (SELECT max(seq) FROM events WHERE session_id=?2 AND kind NOT IN ('decision_opened','decision_resolved')),
                    (SELECT coalesce(max(seq),0) FROM events WHERE session_id=?3 AND kind NOT IN ('decision_opened','decision_resolved'))",
                params![target_workspace, self.session, session, result.turn_id],
            )?;
            restore(tx)?;
        }
        Ok(())
    }

    fn fork_position(
        &self,
        turn_id: Option<String>,
        requested: Option<ForkBoundary>,
    ) -> Result<SessionForkResult> {
        let mut result = SessionForkResult {
            session_id: new_id(),
            turn_id,
            boundary: None,
            through_seq: self.last_seq(),
            draft: None,
            workspace: String::new(),
            project: String::new(),
        };
        let Some(turn) = &result.turn_id else {
            return Ok(result);
        };
        let (start, end): (i64, Option<i64>) = self.db.query_row(
            "SELECT min(seq) FILTER (WHERE kind IN ('turn_started','user_message')),
                    max(seq) FILTER (WHERE kind IN ('turn_finished','turn_cancelled','turn_failed'))
             FROM events WHERE session_id=?1 AND turn_id=?2 HAVING count(*)>0",
            params![self.session, turn],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if let Some(end) = end
            && requested != Some(ForkBoundary::Before)
        {
            result.boundary = Some(ForkBoundary::After);
            result.through_seq = end;
        } else {
            result.boundary = Some(ForkBoundary::Before);
            result.through_seq = start - 1;
            if requested == Some(ForkBoundary::Before) {
                let raw: String = self.db.query_row(
                    "SELECT payload FROM events WHERE session_id=?1 AND turn_id=?2
                     AND kind='user_message' ORDER BY seq LIMIT 1",
                    params![self.session, turn],
                    |r| r.get(0),
                )?;
                result.draft = Some(serde_json::from_str(&raw)?);
            }
        }
        Ok(result)
    }
}

#[test]
fn acp_fork_binding_is_atomic_and_unique_per_profile() -> Result<()> {
    let root = tempfile::tempdir()?;
    let state = root.path().join("state");
    let h = History::create(
        root.path(),
        &state,
        &super::SessionConfig::default(),
        &json!({}),
        None,
    )?;
    let child = h.prepare_fork(None, None, false)?;
    h.bind_acp_fork(&child, None, "fixture", "upstream")?;
    assert_eq!(
        super::session_backend(&state, &child.session_id)?,
        (
            "acp".into(),
            Some("fixture".into()),
            Some("upstream".into())
        )
    );
    let duplicate = h.prepare_fork(None, None, false)?;
    assert!(
        h.bind_acp_fork(&duplicate, None, "fixture", "upstream")
            .is_err()
    );
    assert!(super::workspace(&state, &duplicate.session_id)?.is_none());
    Ok(())
}

#[test]
fn duplicate_fork_name_leaves_no_anonymous_session() -> Result<()> {
    let root = tempfile::tempdir()?;
    let h = History::create(
        root.path(),
        &root.path().join("state"),
        &super::SessionConfig::default(),
        &json!({}),
        None,
    )?;
    let fork = || h.fork_at(None, &[], None, None, Some("branch"));
    fork()?;
    assert!(fork().is_err());
    let count: i64 =
        h.db.query_row("SELECT count(*) FROM sessions", [], |r| r.get(0))?;
    assert_eq!(count, 2);
    Ok(())
}

#[test]
fn historical_fork_scopes_tools_pins_and_compaction() -> Result<()> {
    use super::{SessionConfig, call_artifact, read};
    use std::fs;
    let root = tempfile::tempdir()?;
    let state = root.path().join("state");
    let file = root.path().join("work.txt");
    let mut h = History::create(
        root.path(),
        &state,
        &SessionConfig::default(),
        &json!({}),
        None,
    )?;
    let mut published = Vec::new();
    for id in ["one", "two", "three"] {
        h.event_in(id, "turn_started", &json!({"kind":"message"}))?;
        h.event_in(id, "user_message", &json!({"content":id}))?;
        if id == "two" {
            h.event_in(id, "user_message", &json!({"content":"steer"}))?;
        }
        if id == "three" {
            h.event_in(id, "context_compact", &json!({"summary":"future"}))?;
            h.event_in("pin", "message_pinned", &json!({"source_seq":2}))?;
        }
        h.event_in(id, "execution_started", &json!({"call_id":id}))?;
        fs::write(state.join(id), id)?;
        h.register(id, id, id.len() as u64)?;
        let row = h.archive_artifact("csv", "结果.csv", "text/csv", id.as_bytes())?;
        h.event_in(id, "artifact_added", &json!({"id":row.id}))?;
        published.push(row);
        h.event_in(
            id,
            "execution_finished",
            &json!({"call_id":id,"output":json!({"outputId":id}).to_string()}),
        )?;
        h.event_in(id, "turn_finished", &json!({"text":"done"}))?;
    }
    fs::write(&file, "future")?;
    h.event_in("live", "turn_started", &json!({}))?;
    h.event_in("live", "execution_started", &json!({}))?;
    let live = h.fork_at(None, &[], Some("live".into()), None, None)?;
    assert_eq!(live.boundary, Some(ForkBoundary::Before));
    assert!(
        read(&state, &live.session_id, 0)?
            .iter()
            .all(|e| e.turn != "live")
    );
    let branch = h.fork_at(None, &[], Some("two".into()), None, None)?;
    let events = read(&state, &branch.session_id, 0)?;
    assert!(
        events
            .iter()
            .all(|e| matches!(e.turn.as_str(), "one" | "two"))
    );
    let calls: Vec<_> = events
        .iter()
        .filter(|e| e.turn == "two" && e.kind.starts_with("execution_"))
        .collect();
    assert_eq!(calls.len(), 2);
    assert_eq!(
        fs::read_to_string(call_artifact(&state, &branch.session_id, calls[1].seq)?)?,
        "two"
    );
    assert!(super::artifact_path(&h.db, &state, &branch.session_id, "three")?.is_none());
    for (index, row) in published.iter().enumerate() {
        let copy = super::get_artifact(&state, &branch.session_id, &row.id)?;
        if index == 2 {
            assert!(copy.is_none());
        } else {
            let copy = copy.unwrap();
            assert_eq!(copy.name, row.name);
            assert_eq!(copy.sha256, row.sha256);
        }
    }
    let rewind = h.fork_at(
        None,
        &[],
        Some("two".into()),
        Some(ForkBoundary::Before),
        None,
    )?;
    assert_eq!(rewind.draft.unwrap().content, "two");
    assert!(
        read(&state, &rewind.session_id, 0)?
            .iter()
            .all(|e| e.turn == "one")
    );
    assert!(
        read(&state, &h.session, 0)?
            .iter()
            .any(|e| e.kind == "context_compact")
    );
    assert_eq!(fs::read_to_string(file)?, "future");
    Ok(())
}

#[test]
fn fork_normal_session_inherits_workspace_and_project() -> Result<()> {
    use super::SessionConfig;
    let root = tempfile::tempdir()?;
    let state = root.path().join("state");
    let h = History::create(
        root.path(),
        &state,
        &SessionConfig::default(),
        &json!({}),
        None,
    )?;
    let (src_workspace, src_project): (String, String) = h.db.query_row(
        "SELECT workspace, project FROM sessions WHERE id=?1",
        [&h.session],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;

    let forked = h.fork_at(None, &[], None, None, None)?;
    let copy = History::open(root.path(), &state, &forked.session_id, false)?;
    let name = copy.name()?.unwrap();
    assert_ne!(Some(&name), h.name()?.as_ref());
    assert_eq!(name.split('-').count(), 2);
    assert_eq!(forked.workspace, src_workspace);
    assert_eq!(forked.project, src_project);

    let (fork_workspace, fork_project, fork_branch): (String, String, Option<String>) =
        h.db.query_row(
            "SELECT workspace, project, worktree_branch FROM sessions WHERE id=?1",
            [&forked.session_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
    assert_eq!(fork_workspace, src_workspace);
    assert_eq!(fork_project, src_project);
    assert_eq!(fork_branch, None);
    Ok(())
}

#[test]
fn fork_worktree_session_falls_back_to_project_workspace() -> Result<()> {
    use super::SessionConfig;
    use std::fs;
    let root = tempfile::tempdir()?;
    let state = root.path().join("state");
    let worktree_dir = state.join("worktrees").join("wt-src");
    fs::create_dir_all(&worktree_dir)?;

    let mut h = History::create(
        root.path(),
        &state,
        &SessionConfig::default(),
        &json!({}),
        None,
    )?;
    let project: String = h.db.query_row(
        "SELECT project FROM sessions WHERE id=?1",
        [&h.session],
        |r| r.get(0),
    )?;
    h.set_worktree(&worktree_dir, "praxis/wt-src", "HEAD")?;
    assert_ne!(h.workspace.to_string_lossy(), project);

    let forked = h.fork_at(None, &[], None, None, None)?;
    assert_eq!(forked.workspace, project);
    assert_eq!(forked.project, project);

    let (fork_workspace, fork_project, fork_branch): (String, String, Option<String>) =
        h.db.query_row(
            "SELECT workspace, project, worktree_branch FROM sessions WHERE id=?1",
            [&forked.session_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
    assert_eq!(fork_workspace, project);
    assert_eq!(fork_project, project);
    assert_eq!(fork_branch, None);
    Ok(())
}
