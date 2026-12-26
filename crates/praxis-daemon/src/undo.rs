use crate::{Result, history::History, rpc::types::TurnRange};
use praxis_workspace::restore::{
    Change, Journal, Mark, Op, Pending, RecordedFile, Report, apply_files, changed_payload,
    conflicts as file_conflicts, mark, recover as settle_interrupted, settle as settle_journal,
};
use praxis_workspace::snapshot::{Scan, Version, scan};
use rusqlite::{OptionalExtension, params};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

pub use praxis_workspace::restore::Approver;
#[cfg(test)]
pub(crate) use praxis_workspace::restore::crash_point;

const MAX_CHANGE_BYTES: usize = 16 * 1024 * 1024;
const MAX_SNAPSHOTS: i64 = 16;

struct Prepared {
    turn: String,
    changes: Vec<Change>,
    paths: Vec<String>,
    preview: String,
}

/// Per-turn workspace snapshots. Nothing is scanned until the first real
/// execute call, and only completed turns with actual changes remain stored.
#[derive(Default)]
pub(crate) struct Workspace {
    baseline: Option<Scan>,
    disabled: bool,
}

impl Workspace {
    pub(crate) fn begin(&mut self, history: &mut History) -> Result<()> {
        if self.baseline.is_some() || self.disabled {
            return Ok(());
        }
        // The turn must not build on files an interrupted restore left half written.
        drop(recover(history)?);
        match scan(&history.workspace, &history.state) {
            Ok(baseline) => {
                self.baseline = Some(baseline);
                Ok(())
            }
            Err(error) => {
                self.disabled = true;
                Err(error)
            }
        }
    }

    /// Record the reverted paths with the versions the revert restored in the
    /// baseline, so the revert itself does not count as a change of this turn
    /// and later writes in the same program still do.
    pub(crate) fn rebase(&mut self, reverted: Vec<(String, Option<Version>)>) {
        let Some(baseline) = &mut self.baseline else {
            return;
        };
        for (path, version) in reverted {
            match version {
                Some(version) => baseline.included.insert(path, version),
                None => baseline.included.remove(&path),
            };
        }
    }

    pub(crate) fn finish(&mut self, history: &mut History) -> Result<()> {
        let result = match self.baseline.take() {
            Some(before) => self.complete(history, before),
            None => Ok(()),
        };
        self.disabled = false;
        result
    }

    fn complete(&self, history: &mut History, mut before: Scan) -> Result<()> {
        let turn = history.turn_id().to_owned();
        let mut after = scan(&history.workspace, &history.state)?;
        let changed_paths: BTreeSet<String> = before
            .included
            .iter()
            .filter(|(path, old)| {
                !after.excludes(path.as_str()) && after.included.get(*path) != Some(*old)
            })
            .map(|(path, _)| path.clone())
            .chain(
                after
                    .included
                    .keys()
                    .filter(|path| {
                        !before.included.contains_key(*path) && !before.excludes(path.as_str())
                    })
                    .cloned(),
            )
            .collect();
        let changes: Vec<Change> = changed_paths
            .into_iter()
            .map(|path| Change {
                before: before.included.remove(&path),
                after: after.included.remove(&path),
                path,
            })
            .collect();
        if changes.is_empty() {
            return Ok(());
        }
        let bytes: usize = changes
            .iter()
            .map(|change| {
                change.before.as_ref().map_or(0, |v| v.data.len())
                    + change.after.as_ref().map_or(0, |v| v.data.len())
            })
            .sum();
        if bytes > MAX_CHANGE_BYTES {
            return Err(format!(
                "undo snapshot for {turn} would retain {bytes} bytes, over the {MAX_CHANGE_BYTES}-byte limit"
            )
            .into());
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        let tx = history.db.transaction()?;
        tx.execute(
            "INSERT INTO workspace_turns(session_id,turn_id,status,created_at) VALUES (?1,?2,'complete',?3)",
            params![history.session, turn, now],
        )?;
        {
            let mut insert_file = tx.prepare(
                "INSERT INTO workspace_files(session_id,turn_id,side,path,mode,size,data) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7)",
            )?;
            for change in &changes {
                for (side, version) in [
                    ("before", change.before.as_ref()),
                    ("after", change.after.as_ref()),
                ] {
                    let Some(version) = version else {
                        continue;
                    };
                    insert_file.execute(params![
                        history.session,
                        turn,
                        side,
                        change.path,
                        version.mode as i64,
                        version.data.len() as i64,
                        version.data
                    ])?;
                }
            }
        }
        tx.execute(
            "DELETE FROM workspace_files WHERE session_id=?1 AND turn_id NOT IN (\
             SELECT turn_id FROM workspace_turns WHERE session_id=?1 ORDER BY rowid DESC LIMIT ?2)",
            params![history.session, MAX_SNAPSHOTS],
        )?;
        tx.execute(
            "DELETE FROM workspace_turns WHERE session_id=?1 AND rowid NOT IN (\
             SELECT rowid FROM workspace_turns WHERE session_id=?1 ORDER BY rowid DESC LIMIT ?2)",
            params![history.session, MAX_SNAPSHOTS],
        )?;
        tx.commit()?;
        history.event_in(
            &turn,
            "workspace_changed",
            &changed_payload(&turn, &changes),
        )
    }
}

/// Show and, after approval and a fresh conflict check, apply the newest
/// turn that recorded workspace changes.
pub(crate) fn undo(history: &mut History, approver: &mut impl Approver) -> Result<String> {
    let recovered = recover(history)?;
    let prepared = prepare(history)?;
    let blocked = conflicts(history, &prepared.changes)?;
    if !blocked.is_empty() {
        return Err(format!(
            "undo blocked; no files were changed:\n{}",
            blocked.join("\n")
        )
        .into());
    }
    if !approver.confirm(&prepared.paths, &prepared.preview)? {
        return Ok("undo cancelled; no files were changed".into());
    }

    let blocked = conflicts(history, &prepared.changes)?;
    if !blocked.is_empty() {
        return Err(format!(
            "undo blocked after confirmation; no files were changed:\n{}",
            blocked.join("\n")
        )
        .into());
    }
    let op = begin(history, "undo", &prepared.changes)?;
    let committed = (|| {
        apply_files(&history.workspace, &prepared.changes)?;
        let tx = history.db.transaction()?;
        forget(&tx, &history.session, &prepared.turn)?;
        finish(&tx, &op.id)?;
        commit(tx)
    })();
    if let Err(error) = committed {
        return Err(failed(history, &op, error));
    }
    history.note_reverted(
        prepared
            .changes
            .iter()
            .map(|change| (change.path.clone(), change.before.clone()))
            .collect(),
    );
    Ok(format!(
        "{}undid {} ({} file{})",
        recovered
            .map(|note| format!("{note}\n"))
            .unwrap_or_default(),
        prepared.turn,
        prepared.changes.len(),
        if prepared.changes.len() == 1 { "" } else { "s" }
    ))
}

/// Restore all recorded changes from the selected turn and continue in a new
/// branch. The original conversation and its evidence remain available.
pub(crate) fn revert_fork(
    history: &History,
    turn: &str,
    approver: &mut dyn Approver,
) -> Result<crate::rpc::types::SessionForkResult> {
    drop(recover(history)?);
    let changes = range_changes(history, turn)?;
    confirm(history, turn, &changes, approver, false)?;
    let op = begin(history, "revert", &changes)?;
    history
        .fork_with_files(
            None,
            &[],
            Some(turn.to_owned()),
            Some(crate::rpc::types::ForkBoundary::Before),
            None,
            Some(&|tx| {
                restore(history, &changes)?;
                finish(tx, &op.id)
            }),
        )
        .map_err(|error| failed(history, &op, error))
}

fn range_changes(history: &History, turn: &str) -> Result<Vec<Change>> {
    let start:i64=history.db.query_row(
        "SELECT min(seq) FROM events WHERE session_id=?1 AND turn_id=?2 AND kind IN ('turn_started','user_message') HAVING count(*)>0",
        params![history.session, turn], |r|r.get(0))?;
    let mut stmt = history.db.prepare(
        "SELECT turn_id,kind FROM events WHERE session_id=?1 AND seq>=?2
         AND kind IN ('workspace_changed','workspace_snapshot_unavailable') ORDER BY seq",
    )?;
    let mut net = BTreeMap::<String, Change>::new();
    for row in stmt.query_map(params![history.session, start], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })? {
        let (id, kind) = row?;
        if kind == "workspace_snapshot_unavailable" {
            return Err(format!("回合 {id} 缺少快照，未修改文件").into());
        }
        for change in turn_changes(history, &id)? {
            if let Some(previous) = net.get_mut(&change.path) {
                if previous.after != change.before {
                    return Err(format!("{} 在回合间被修改，未回退", change.path).into());
                }
                previous.after = change.after;
            } else {
                net.insert(change.path.clone(), change);
            }
        }
    }
    Ok(net.into_values().filter(|c| c.before != c.after).collect())
}

fn confirm(
    history: &History,
    turn: &str,
    changes: &[Change],
    approver: &mut dyn Approver,
    redo: bool,
) -> Result<()> {
    if !changes.is_empty() {
        let blocked = conflicts(history, changes)?;
        if !blocked.is_empty() {
            return Err(format!("回退冲突，未修改文件：\n{}", blocked.join("\n")).into());
        }
        let paths: Vec<_> = changes.iter().map(|c| c.path.clone()).collect();
        let preview = format!(
            "{}，恢复 {} 个文件并保留原对话\n{}",
            if redo {
                "恢复到原会话".to_owned()
            } else {
                format!("回退到 {turn} 前")
            },
            paths.len(),
            changes.iter().map(describe).collect::<Vec<_>>().join("\n")
        );
        if !approver.confirm(&paths, &preview)? {
            return Err("已取消回退，未修改文件".into());
        }
    }
    Ok(())
}

fn restore(history: &History, changes: &[Change]) -> Result<()> {
    let blocked = conflicts(history, changes)?;
    if !blocked.is_empty() {
        return Err(blocked.join("\n").into());
    }
    apply_files(&history.workspace, changes)
}

fn preview_files(
    history: &History,
    turn: &str,
    changes: &mut [Change],
) -> Result<serde_json::Value> {
    let blocked = conflicts(history, changes)?;
    // apply writes before, while changed_payload displays before → after.
    for change in changes.iter_mut() {
        std::mem::swap(&mut change.before, &mut change.after);
    }
    Ok(json!({
        "turn_id": turn,
        "files": changed_payload(turn, changes)["files"],
        "conflicts": blocked,
        "source_session_id": history.session,
        "target_session_id": null,
        "expected_seq": history.last_seq(),
        "can_apply": blocked.is_empty()
    }))
}

pub(crate) fn revert_preview(history: &History, turn: &str) -> Result<serde_json::Value> {
    let recovered = recover(history)?;
    let mut preview = preview_files(history, turn, &mut range_changes(history, turn)?)?;
    if let Some(note) = recovered {
        preview["recovered"] = json!(note);
    }
    Ok(preview)
}

pub(crate) fn redo(
    branch: &History,
    approver: Option<&mut dyn Approver>,
) -> Result<serde_json::Value> {
    let recovered = recover(branch)?;
    let workspace = branch.workspace.to_string_lossy();
    let (id, turn): (String, String) = branch
        .db
        .query_row(
            "SELECT source, turn FROM workspace_redo_ready WHERE workspace=?1 AND branch=?2",
            params![workspace, branch.session],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .ok_or("没有可重做的回退，或会话已有新进展")?;
    let source = History::open(&branch.workspace, &branch.state, &id, approver.is_some())?;
    let mut changes = range_changes(&source, &turn)?;
    for change in &mut changes {
        std::mem::swap(&mut change.before, &mut change.after);
    }
    if let Some(approver) = approver {
        confirm(&source, &turn, &changes, approver, true)?;
        let op = begin(branch, "redo", &changes)?;
        let committed = (|| {
            let tx = branch.db.unchecked_transaction()?;
            if tx.execute(
                "DELETE FROM workspace_redo WHERE workspace=?1 AND branch=?2
                 AND EXISTS (SELECT 1 FROM workspace_redo_ready WHERE workspace=?1 AND branch=?2)",
                params![workspace, branch.session],
            )? != 1
            {
                return Err("回退记录已变更".into());
            }
            restore(&source, &changes)?;
            finish(&tx, &op.id)?;
            commit(tx)
        })();
        return match committed {
            Ok(()) => Ok(json!({"session_id": id})),
            Err(error) => Err(failed(branch, &op, error)),
        };
    }
    let mut preview = preview_files(&source, &turn, &mut changes)?;
    preview["source_session_id"] = json!(branch.session);
    preview["target_session_id"] = json!(id);
    if let Some(note) = recovered {
        preview["recovered"] = json!(note);
    }
    Ok(preview)
}

fn latest_turn(history: &History) -> Result<Option<String>> {
    history
        .db
        .query_row(
            "SELECT t.turn_id FROM workspace_turns t \
             WHERE t.session_id=?1 AND t.status='complete' \
               AND EXISTS(SELECT 1 FROM workspace_files f \
                          WHERE f.session_id=t.session_id AND f.turn_id=t.turn_id) \
             ORDER BY t.rowid DESC LIMIT 1",
            [&history.session],
            |row| row.get(0),
        )
        .optional()
        .map_err(Into::into)
}

fn turn_changes(history: &History, turn: &str) -> Result<Vec<Change>> {
    let before = load_side(history, turn, "before", None)?;
    let after = load_side(history, turn, "after", None)?;
    let mut paths = BTreeSet::new();
    paths.extend(before.keys().cloned());
    paths.extend(after.keys().cloned());
    let changes: Vec<Change> = paths
        .into_iter()
        .map(|path| Change {
            before: before.get(&path).cloned(),
            after: after.get(&path).cloned(),
            path,
        })
        .collect();
    if changes.is_empty() {
        return Err(format!("回合 {turn} 的文件快照已过期或已撤销，未修改文件").into());
    }
    Ok(changes)
}

fn prepare(history: &History) -> Result<Prepared> {
    let turn = latest_turn(history)?.ok_or("no recorded workspace changes")?;
    let changes = turn_changes(history, &turn)?;
    let mut preview = format!("Undo {turn} ({})", changes.len());
    preview.push_str(if changes.len() == 1 {
        " file:\n"
    } else {
        " files:\n"
    });
    for change in &changes {
        preview.push_str(&describe(change));
        preview.push('\n');
    }
    Ok(Prepared {
        turn,
        paths: changes.iter().map(|change| change.path.clone()).collect(),
        changes,
        preview,
    })
}

/// A path may hold a newline or a control character; it is escaped, so that
/// it cannot add lines to the preview.
fn describe(change: &Change) -> String {
    let path = crate::refine::visible(&change.path);
    match (&change.before, &change.after) {
        (None, Some(after)) => format!(
            "delete {} (recorded {}, {})",
            path,
            bytes(after.data.len()),
            mode(after.mode)
        ),
        (Some(before), None) => format!(
            "restore deleted {} ({}, {})",
            path,
            bytes(before.data.len()),
            mode(before.mode)
        ),
        (Some(before), Some(after)) => format!(
            "restore {} (before {} {}, after {} {})",
            path,
            bytes(before.data.len()),
            mode(before.mode),
            bytes(after.data.len()),
            mode(after.mode),
        ),
        (None, None) => format!("ignore incomplete evidence for {path}"),
    }
}

fn bytes(size: usize) -> String {
    format!("{size} bytes")
}

fn mode(mode: u32) -> String {
    format!("{mode:04o}")
}

fn load_side(
    history: &History,
    turn: &str,
    side: &str,
    path: Option<&str>,
) -> Result<BTreeMap<String, Version>> {
    fn map_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<(String, i64, i64, Vec<u8>)> {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
    }
    let rows = match path {
        Some(path) => history
            .db
            .prepare_cached(
                "SELECT path,mode,size,data FROM workspace_files \
                 WHERE session_id=?1 AND turn_id=?2 AND side=?3 AND path=?4 ORDER BY path",
            )?
            .query_map(params![history.session, turn, side, path], map_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?,
        None => history
            .db
            .prepare_cached(
                "SELECT path,mode,size,data FROM workspace_files \
                 WHERE session_id=?1 AND turn_id=?2 AND side=?3 ORDER BY path",
            )?
            .query_map(params![history.session, turn, side], map_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?,
    };
    let mut files = BTreeMap::new();
    for (path, stored_mode, size, data) in rows {
        if size < 0 || size as usize != data.len() {
            return Err(format!("undo evidence for {path} has an invalid size").into());
        }
        files.insert(
            path,
            Version {
                mode: stored_mode as u32,
                data,
            },
        );
    }
    Ok(files)
}

/// The files of this session's workspace against the versions a restore expects.
fn conflicts(history: &History, changes: &[Change]) -> Result<Vec<String>> {
    file_conflicts(&history.workspace, &history.state, changes)
}

fn forget(tx: &rusqlite::Transaction<'_>, session: &str, turn: &str) -> Result<()> {
    tx.execute(
        "DELETE FROM workspace_files WHERE session_id=?1 AND turn_id=?2",
        params![session, turn],
    )?;
    tx.execute(
        "DELETE FROM workspace_turns WHERE session_id=?1 AND turn_id=?2",
        params![session, turn],
    )?;
    Ok(())
}

fn begin(history: &History, kind: &str, changes: &[Change]) -> Result<Op> {
    praxis_workspace::restore::begin(history, &history.state, &history.workspace, kind, changes)
}

fn settle(history: &History, id: &str) -> Result<Report> {
    settle_journal(history, &history.workspace, id)
}

/// Settle an interrupted restore of this workspace before the files are read.
/// A restore that is still running in another session is left alone.
pub(crate) fn recover(history: &History) -> Result<Option<String>> {
    let Some(recovered) = settle_interrupted(history, &history.state, &history.workspace)? else {
        return Ok(None);
    };
    let kind = match recovered.kind.as_str() {
        "undo" => "撤销",
        "revert" => "回退",
        "redo" => "重做",
        _ => "文件恢复",
    };
    let note = crate::refine::visible(&format!("上次{kind}中断：{}", recovered.report));
    tracing::warn!(
        session = %history.session,
        workspace = %history.workspace.display(),
        "{note}"
    );
    Ok(Some(note))
}

/// Drop the journal in the transaction that records the outcome.
fn finish(tx: &rusqlite::Transaction<'_>, id: &str) -> Result<()> {
    tx.execute("DELETE FROM workspace_op_files WHERE op_id=?1", [id])?;
    tx.execute("DELETE FROM workspace_ops WHERE id=?1", [id])?;
    Ok(())
}

/// Record the outcome. A commit that fails leaves the transaction to roll back.
pub(crate) fn commit(tx: rusqlite::Transaction<'_>) -> Result<()> {
    #[cfg(test)]
    if FAIL_COMMIT.replace(false) {
        return Err("injected commit failure".into());
    }
    Ok(tx.commit()?)
}

#[cfg(test)]
thread_local! {
    /// Test-only: fail the next outcome commit, as a busy or full database
    /// would, after the files were already written.
    static FAIL_COMMIT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn read_mark(row: &rusqlite::Row<'_>, at: usize) -> rusqlite::Result<Option<Mark>> {
    let (Some(mode), Some(size), Some(sha256)) = (
        row.get::<_, Option<i64>>(at)?,
        row.get::<_, Option<i64>>(at + 1)?,
        row.get::<_, Option<String>>(at + 2)?,
    ) else {
        return Ok(None);
    };
    Ok(Some(Mark {
        mode: mode as u32,
        size: size as usize,
        sha256,
    }))
}

/// The journal and snapshots of a session's store.
impl Journal for History {
    fn pending(&self, workspace: &str) -> Result<Option<Pending>> {
        Ok(self
            .db
            .query_row(
                "SELECT id,kind FROM workspace_ops WHERE workspace=?1",
                [workspace],
                |row| {
                    Ok(Pending {
                        id: row.get(0)?,
                        kind: row.get(1)?,
                    })
                },
            )
            .optional()?)
    }

    fn files(&self, op: &str) -> Result<Vec<RecordedFile>> {
        let mut stmt = self.db.prepare_cached(
            "SELECT path,pre_mode,pre_size,pre_sha256,post_mode,post_size,post_sha256 \
             FROM workspace_op_files WHERE op_id=?1 ORDER BY path",
        )?;
        let rows = stmt.query_map([op], |row| {
            Ok((
                row.get::<_, String>(0)?,
                read_mark(row, 1)?,
                read_mark(row, 4)?,
            ))
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    fn begin(&self, op: &str, kind: &str, workspace: &str, changes: &[Change]) -> Result<()> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        let tx = self.db.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO workspace_ops(id,workspace,kind,created_at) VALUES (?1,?2,?3,?4)",
            params![op, workspace, kind, now],
        )?;
        for change in changes {
            let pre = mark(change.after.as_ref());
            let post = mark(change.before.as_ref());
            tx.execute(
                "INSERT INTO workspace_op_files(op_id,path,pre_mode,pre_size,pre_sha256,post_mode,post_size,post_sha256) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
                params![
                    op,
                    change.path,
                    pre.as_ref().map(|mark| mark.mode as i64),
                    pre.as_ref().map(|mark| mark.size as i64),
                    pre.as_ref().map(|mark| mark.sha256.clone()),
                    post.as_ref().map(|mark| mark.mode as i64),
                    post.as_ref().map(|mark| mark.size as i64),
                    post.as_ref().map(|mark| mark.sha256.clone()),
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    fn finish(&self, op: &str) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        finish(&tx, op)?;
        tx.commit()?;
        Ok(())
    }

    /// The recorded version with this mark, whichever turn kept it.
    fn version(&self, path: &str, mark: &Mark) -> Result<Option<Version>> {
        let mut stmt = self.db.prepare_cached(
            "SELECT mode,data FROM workspace_files WHERE path=?1 AND size=?2 AND mode=?3",
        )?;
        let rows = stmt.query_map(params![path, mark.size as i64, mark.mode as i64], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, Vec<u8>>(1)?))
        })?;
        for row in rows {
            let (mode, data) = row?;
            if crate::sha256_hex(&data) == mark.sha256 {
                return Ok(Some(Version {
                    mode: mode as u32,
                    data,
                }));
            }
        }
        Ok(None)
    }
}

/// The outcome did not commit: put back what the restore wrote, then report
/// both in one message.
/// The outcome did not commit: put back what the restore wrote, then report
/// both in one message.
fn failed(
    history: &History,
    op: &Op,
    error: Box<dyn std::error::Error>,
) -> Box<dyn std::error::Error> {
    let message = match settle(history, &op.id) {
        Ok(report) => format!("{error}；{report}"),
        Err(rollback) => format!("{error}；部分文件未能恢复，下次撤销时继续：{rollback}"),
    };
    crate::refine::visible(&message).into()
}

pub(crate) fn peer_diff(state: &Path, id: &str, range: &TurnRange) -> Result<serde_json::Value> {
    let root = crate::history::workspace(state, id)?.ok_or("unknown session")?;
    diff(&History::open(Path::new(&root), state, id, false)?, range)
}

pub(crate) fn diff(history: &History, range: &TurnRange) -> Result<serde_json::Value> {
    let mut stmt = history.db.prepare(
        // Local Session::turn records the user message without daemon registration.
        "SELECT turn_id FROM events WHERE session_id=?1
         AND kind IN ('turn_started','user_message','workspace_changed','workspace_snapshot_unavailable')
         GROUP BY turn_id ORDER BY min(seq)",
    )?;
    let ids = stmt
        .query_map([&history.session], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let index = |id: &str| {
        ids.iter()
            .position(|t| t == id)
            .ok_or_else(|| format!("unknown turn {id}"))
    };
    let start = index(&range.from_turn)?;
    let end = index(range.to_turn.as_ref().unwrap_or(&range.from_turn))?;
    if start > end {
        return Err("reversed turn range".into());
    }
    let turns = &ids[start..=end];
    let mut net = BTreeMap::<String, Change>::new();
    let mut missing = Vec::new();
    let mut gaps = Vec::new();
    let mut summaries = Vec::new();
    let mut changed = history.db.prepare(
        "SELECT payload FROM events WHERE session_id=?1 AND turn_id=?2 AND kind='workspace_changed'",
    )?;
    let mut unavailable = BTreeSet::new();
    for turn in turns {
        let payload: Option<String> = changed
            .query_row(params![history.session, turn], |r| r.get(0))
            .optional()?;
        let Some(payload) = payload else {
            missing.push(turn);
            continue;
        };
        let event: serde_json::Value = serde_json::from_str(&payload)?;
        let mut before = load_side(history, turn, "before", range.path.as_deref())?;
        let mut after = load_side(history, turn, "after", range.path.as_deref())?;
        for file in event["files"]
            .as_array()
            .ok_or("invalid snapshot summary")?
        {
            let path = file["path"].as_str().ok_or("missing snapshot path")?;
            if range.path.as_deref().is_some_and(|p| p != path) {
                continue;
            }
            let old = before.remove(path);
            let new = after.remove(path);
            if old.is_none() != (file["status"] == "added")
                || new.is_none() != (file["status"] == "deleted")
            {
                if missing.last() != Some(&turn) {
                    missing.push(turn);
                }
                unavailable.insert(path.to_owned());
                summaries.push(json!({"turn_id":turn,"path":path,"added":file["added"],"removed":file["removed"]}));
                continue;
            }
            if let Some(change) = net.get_mut(path) {
                if change.after != old {
                    gaps.push(json!({"before_turn":turn,"path":path}));
                }
                change.after = new;
            } else {
                net.insert(
                    path.into(),
                    Change {
                        path: path.into(),
                        before: old,
                        after: new,
                    },
                );
            }
        }
    }
    // Never present a later retained version as the start of an evicted interval.
    net.retain(|path, _| !unavailable.contains(path));
    let changes: Vec<_> = net.into_values().collect();
    let blocked = conflicts(history, &changes)?;
    let complete = missing.is_empty() && gaps.is_empty();
    let can_revert = complete
        && blocked.is_empty()
        && turns.len() == 1
        && range.path.is_none()
        && latest_turn(history).ok().flatten().as_deref() == Some(turns[0].as_str());
    let net: Vec<_> = changes
        .into_iter()
        .filter(|c| c.before != c.after)
        .collect();
    let mut files = changed_payload(&ids[end], &net)["files"].take();
    for f in files.as_array_mut().unwrap() {
        let fields = f.as_object_mut().unwrap();
        let kind = fields.remove("status").unwrap();
        fields.insert("kind".into(), kind);
    }
    Ok(json!({
        "turns": turns, "complete": complete, "missing": missing, "gaps": gaps,
        "source": "unknown", "conflicts": blocked, "can_revert": can_revert,
        "files": files, "summaries": summaries
    }))
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        path::{Path, PathBuf},
        process::Command,
    };

    #[test]
    fn revert_fork_restores_range_and_keeps_source() -> crate::Result<()> {
        use serde_json::json;
        struct Consent(bool);
        impl super::Approver for Consent {
            fn confirm(&mut self, paths: &[String], _: &str) -> crate::Result<bool> {
                assert_eq!(paths, ["example.txt"]);
                Ok(self.0)
            }
        }
        let dir = tempfile::tempdir()?;
        let ws = dir.path().join("ws");
        fs::create_dir(&ws)?;
        let state = dir.path().join("state");
        let path = ws.join("example.txt");
        let mut h = super::History::create(
            &ws,
            &state,
            &crate::config::SessionConfig::default(),
            &json!({}),
            None,
        )?;
        fs::write(&path, "before")?;
        for body in ["first", "second", "third"] {
            h.begin_turn()?;
            h.event("turn_started", &json!({"kind":"message"}))?;
            h.event("user_message", &json!({"role":"user","content":body}))?;
            let mut snapshot = super::Workspace::default();
            snapshot.begin(&mut h)?;
            fs::write(&path, body)?;
            snapshot.finish(&mut h)?;
            h.event("turn_finished", &json!({"text":"ok"}))?;
        }
        assert!(super::revert_fork(&h, "t2", &mut Consent(false)).is_err());
        assert_eq!(fs::read_to_string(&path)?, "third");
        fs::write(&path, "manual")?;
        assert!(super::revert_fork(&h, "t2", &mut Consent(true)).is_err());
        assert_eq!(fs::read_to_string(&path)?, "manual");
        fs::write(&path, "third")?;
        let preview = super::revert_preview(&h, "t2")?;
        assert!(
            preview["files"][0]["diff"]
                .as_str()
                .unwrap()
                .contains("+first")
        );
        let branch = super::revert_fork(&h, "t2", &mut Consent(true))?;
        assert_eq!(fs::read_to_string(&path)?, "first");
        assert_eq!(branch.draft.unwrap().content, "second");
        assert_eq!(
            crate::history::read(&state, &h.session, 0)?
                .iter()
                .filter(|e| e.kind == "user_message")
                .count(),
            3
        );
        assert_eq!(
            crate::history::read(&state, &branch.session_id, 0)?
                .iter()
                .filter(|e| e.kind == "user_message")
                .count(),
            1
        );
        drop(h);
        let mut fork = super::History::open(&ws, &state, &branch.session_id, true)?;
        fork.event("decision_opened", &json!({}))?;
        fork.event("decision_resolved", &json!({}))?;
        let preview = super::redo(&fork, None)?;
        assert!(
            preview["files"][0]["diff"]
                .as_str()
                .unwrap()
                .contains("+third")
        );
        fs::write(&path, "manual")?;
        assert_eq!(super::redo(&fork, None)?["can_apply"], false);
        assert!(super::redo(&fork, Some(&mut Consent(true))).is_err());
        fs::write(&path, "first")?;
        assert_eq!(
            super::redo(&fork, Some(&mut Consent(true)))?["session_id"],
            preview["target_session_id"]
        );
        assert_eq!(fs::read_to_string(&path)?, "third");
        assert!(super::redo(&fork, None).is_err());
        fs::write(&path, "first")?;
        let copy = fork.fork_at(None, &[], Some("t1".into()), None, None)?;
        let copy = super::History::open(&ws, &state, &copy.session_id, true)?;
        let empty = super::revert_fork(&copy, "t1", &mut Consent(true))?;
        let mut empty = super::History::open(&ws, &state, &empty.session_id, true)?;
        assert!(super::redo(&empty, None).is_ok());
        empty.begin_turn()?;
        empty.event("turn_started", &json!({"kind":"message"}))?;
        assert!(super::redo(&empty, Some(&mut Consent(true))).is_err());
        assert_eq!(fs::read_to_string(&path)?, "before");
        Ok(())
    }

    struct Approve;
    impl super::Approver for Approve {
        fn confirm(&mut self, _: &[String], _: &str) -> crate::Result<bool> {
            Ok(true)
        }
    }

    const NAMES: [&str; 3] = ["a.txt", "b.txt", "c.txt"];

    /// A workspace of three files, all changed from "v0" to "v1" by turn t1.
    fn three_files(dir: &Path) -> crate::Result<(PathBuf, PathBuf, super::History)> {
        let ws = dir.join("ws");
        fs::create_dir(&ws)?;
        let state = dir.join("state");
        let mut h = super::History::create(
            &ws,
            &state,
            &crate::config::SessionConfig::default(),
            &serde_json::json!({}),
            None,
        )?;
        for name in NAMES {
            fs::write(ws.join(name), "v0")?;
        }
        h.begin_turn()?;
        h.event("turn_started", &serde_json::json!({"kind":"message"}))?;
        h.event(
            "user_message",
            &serde_json::json!({"role":"user","content":"go"}),
        )?;
        let mut snapshot = super::Workspace::default();
        snapshot.begin(&mut h)?;
        for name in NAMES {
            fs::write(ws.join(name), "v1")?;
        }
        snapshot.finish(&mut h)?;
        h.event("turn_finished", &serde_json::json!({"text":"ok"}))?;
        Ok((ws, state, h))
    }

    #[test]
    fn review_is_bound_to_snapshot_and_authenticated_device() -> crate::Result<()> {
        use crate::history::review;
        use crate::platform::identity::Principal;
        use crate::rpc::types::SessionReviewParams;
        let root = tempfile::tempdir()?;
        let (_, _, mut h) = three_files(root.path())?;
        let mut value = serde_json::json!({"complete":true});
        review::attach(&h, h.turn_id(), &mut value)?;
        let mut request = SessionReviewParams {
            session_id: h.session.clone(),
            turn_id: h.turn_id().into(),
            version: value["review_version"].as_i64().unwrap(),
            note: "looks good".into(),
            origin: None,
        };
        let actor = Principal::Owner {
            device: Some("device-a".into()),
        };
        assert!(review::add(&mut h.db, &request, &actor)?.is_some());
        request.version += 1;
        assert!(review::add(&mut h.db, &request, &actor)?.is_none());
        review::attach(&h, h.turn_id(), &mut value)?;
        let reviews = value["reviews"].as_array().unwrap();
        assert_eq!(reviews.len(), 1);
        assert_eq!(reviews[0]["actor"]["device"], "device-a");
        Ok(())
    }

    fn bodies(ws: &Path) -> crate::Result<Vec<String>> {
        NAMES
            .iter()
            .map(|name| Ok(fs::read_to_string(ws.join(name))?))
            .collect()
    }

    fn count(state: &Path, sql: &str) -> crate::Result<i64> {
        let db = rusqlite::Connection::open(state.join("history.db"))?;
        Ok(db.query_row(sql, [], |row| row.get(0))?)
    }

    /// The journal rows an interrupted restore left: how many, and how many
    /// bytes of path and digest text they hold.
    fn journal(state: &Path) -> crate::Result<(i64, i64)> {
        let db = rusqlite::Connection::open(state.join("history.db"))?;
        Ok(db.query_row(
            "SELECT count(*), coalesce(sum(length(path) + coalesce(length(pre_sha256), 0) \
             + coalesce(length(post_sha256), 0)), 0) FROM workspace_op_files",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?)
    }

    fn session_id(state: &Path) -> crate::Result<String> {
        let db = rusqlite::Connection::open(state.join("history.db"))?;
        Ok(db.query_row("SELECT id FROM sessions", [], |row| row.get(0))?)
    }

    /// Kill a restore in a child process at `point`.
    fn crash(dir: &Path, point: &str, op: &str) -> crate::Result<()> {
        let output = Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "undo::tests::crash_child",
                "--ignored",
                "--test-threads=1",
            ])
            .env("PRAXIS_UNDO_CRASH", point)
            .env("PRAXIS_UNDO_CRASH_OP", op)
            .env("PRAXIS_UNDO_CRASH_DIR", dir)
            .output()?;
        let survived = fs::read_to_string(dir.join("survived")).ok();
        assert!(
            !output.status.success() && survived.is_none(),
            "the restore was supposed to die at {point}: {:?}, returned {:?}, stderr {}",
            output.status,
            survived,
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(())
    }

    /// Runs one restore in its own process, which dies at `PRAXIS_UNDO_CRASH`.
    #[test]
    #[ignore = "child process of the interrupted restore tests"]
    fn crash_child() -> crate::Result<()> {
        let Some(dir) = std::env::var_os("PRAXIS_UNDO_CRASH_DIR") else {
            return Ok(());
        };
        let dir = PathBuf::from(dir);
        let (_, _, mut h) = three_files(&dir)?;
        let outcome = match std::env::var("PRAXIS_UNDO_CRASH_OP").as_deref() {
            Ok("undo") => super::undo(&mut h, &mut Approve),
            _ => super::revert_fork(&h, "t1", &mut Approve).map(|fork| fork.session_id),
        };
        fs::write(dir.join("survived"), format!("{outcome:?}"))?;
        Ok(())
    }

    #[test]
    fn an_interrupted_revert_is_rolled_back_without_losing_later_edits() -> crate::Result<()> {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir()?;
        let (ws, state) = (dir.path().join("ws"), dir.path().join("state"));
        crash(dir.path(), "renamed-2", "revert")?;
        assert_eq!(bodies(&ws)?, ["v0", "v0", "v1"]);
        assert_eq!(count(&state, "SELECT count(*) FROM sessions")?, 1);
        assert_eq!(count(&state, "SELECT count(*) FROM workspace_ops")?, 1);
        let rows = journal(&state)?;
        assert_eq!(rows.0, 3);
        eprintln!(
            "journal of the interrupted revert: {rows:?} (rows, bytes of path and digest text)"
        );

        // The user edits a file the interrupted restore had already written.
        fs::write(ws.join("a.txt"), "manual")?;
        let h = super::History::open(&ws, &state, &session_id(&state)?, true)?;

        // A transient read failure must keep the interrupted restore available for retry.
        let b = ws.join("b.txt");
        let permissions = fs::metadata(&b)?.permissions();
        fs::set_permissions(&b, fs::Permissions::from_mode(0o000))?;
        let result = super::revert_preview(&h, "t1");
        fs::set_permissions(&b, permissions)?;
        let error = result.unwrap_err().downcast::<std::io::Error>()?;
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        assert_eq!(count(&state, "SELECT count(*) FROM workspace_ops")?, 1);
        assert_eq!(journal(&state)?, rows);
        assert_eq!(bodies(&ws)?, ["manual", "v0", "v1"]);

        super::revert_preview(&h, "t1")?;
        assert_eq!(bodies(&ws)?, ["manual", "v1", "v1"]);
        assert_eq!(count(&state, "SELECT count(*) FROM workspace_ops")?, 0);

        // The later edit is a conflict now, and a retry does not overwrite it.
        assert!(super::revert_fork(&h, "t1", &mut Approve).is_err());
        assert_eq!(bodies(&ws)?, ["manual", "v1", "v1"]);
        fs::write(ws.join("a.txt"), "v1")?;
        super::revert_fork(&h, "t1", &mut Approve)?;
        assert_eq!(bodies(&ws)?, ["v0", "v0", "v0"]);
        assert_eq!(count(&state, "SELECT count(*) FROM sessions")?, 2);
        Ok(())
    }

    #[test]
    fn a_crash_before_the_commit_rolls_every_file_back() -> crate::Result<()> {
        let dir = tempfile::tempdir()?;
        let (ws, state) = (dir.path().join("ws"), dir.path().join("state"));
        crash(dir.path(), "fork-commit", "revert")?;
        assert_eq!(bodies(&ws)?, ["v0", "v0", "v0"]);
        assert_eq!(count(&state, "SELECT count(*) FROM sessions")?, 1);
        assert_eq!(count(&state, "SELECT count(*) FROM workspace_ops")?, 1);

        let h = super::History::open(&ws, &state, &session_id(&state)?, true)?;
        super::revert_preview(&h, "t1")?;
        assert_eq!(bodies(&ws)?, ["v1", "v1", "v1"]);
        assert_eq!(count(&state, "SELECT count(*) FROM workspace_ops")?, 0);
        super::revert_fork(&h, "t1", &mut Approve)?;
        assert_eq!(bodies(&ws)?, ["v0", "v0", "v0"]);
        assert_eq!(count(&state, "SELECT count(*) FROM sessions")?, 2);
        Ok(())
    }

    #[test]
    fn a_file_without_its_earlier_version_is_reported_not_blamed_on_the_user() -> crate::Result<()>
    {
        let dir = tempfile::tempdir()?;
        let (ws, state) = (dir.path().join("ws"), dir.path().join("state"));
        crash(dir.path(), "renamed-2", "revert")?;
        // b.txt loses the snapshot of the version the restore found; a.txt is
        // replaced by something the restore refuses to read.
        rusqlite::Connection::open(state.join("history.db"))?.execute(
            "DELETE FROM workspace_files WHERE side='after' AND path='b.txt'",
            [],
        )?;
        fs::remove_file(ws.join("a.txt"))?;
        std::os::unix::fs::symlink("c.txt", ws.join("a.txt"))?;

        let h = super::History::open(&ws, &state, &session_id(&state)?, false)?;
        let note = super::recover(&h)?.unwrap();
        assert!(
            note.contains("1 个文件停在回退后的内容，原版本快照已淘汰，未能恢复：b.txt"),
            "{note}"
        );
        assert!(note.contains("1 个文件无法核对，保持现状：a.txt"), "{note}");
        assert!(!note.contains("之后被修改"), "{note}");
        assert!(
            ws.join("a.txt")
                .symlink_metadata()?
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read_to_string(ws.join("b.txt"))?, "v0");
        assert_eq!(fs::read_to_string(ws.join("c.txt"))?, "v1");
        assert_eq!(count(&state, "SELECT count(*) FROM workspace_ops")?, 0);
        Ok(())
    }

    #[test]
    fn begin_settles_the_journal_it_finds_under_the_lock() -> crate::Result<()> {
        let dir = tempfile::tempdir()?;
        let (ws, state) = (dir.path().join("ws"), dir.path().join("state"));
        crash(dir.path(), "renamed-2", "revert")?;
        let h = super::History::open(&ws, &state, &session_id(&state)?, true)?;
        let changes = super::range_changes(&h, "t1")?;
        let op = super::begin(&h, "revert", &changes)?;
        assert_eq!(bodies(&ws)?, ["v1", "v1", "v1"]);
        assert_eq!(count(&state, "SELECT count(*) FROM workspace_ops")?, 1);
        drop(op);
        // Nothing was written under the new journal, so it closes empty.
        assert!(
            super::revert_preview(&h, "t1")?["recovered"]
                .as_str()
                .is_some_and(|note| note.ends_with("没有文件被改动"))
        );
        assert_eq!(count(&state, "SELECT count(*) FROM workspace_ops")?, 0);
        Ok(())
    }

    #[test]
    fn a_turn_does_not_build_on_an_interrupted_restore() -> crate::Result<()> {
        let dir = tempfile::tempdir()?;
        let (ws, state) = (dir.path().join("ws"), dir.path().join("state"));
        crash(dir.path(), "renamed-2", "revert")?;
        let mut h = super::History::open(&ws, &state, &session_id(&state)?, true)?;
        super::Workspace::default().begin(&mut h)?;
        assert_eq!(bodies(&ws)?, ["v1", "v1", "v1"]);
        assert_eq!(count(&state, "SELECT count(*) FROM workspace_ops")?, 0);
        Ok(())
    }

    #[test]
    fn a_failed_commit_puts_the_files_back() -> crate::Result<()> {
        let dir = tempfile::tempdir()?;
        let (ws, state, h) = three_files(dir.path())?;
        super::FAIL_COMMIT.set(true);
        let started = std::time::Instant::now();
        let error = super::revert_fork(&h, "t1", &mut Approve)
            .unwrap_err()
            .to_string();
        eprintln!(
            "a failed revert and its rollback took {:?}",
            started.elapsed()
        );
        assert!(
            error.contains("injected commit failure") && error.contains("已恢复 3 个文件"),
            "{error}"
        );
        assert_eq!(bodies(&ws)?, ["v1", "v1", "v1"]);
        assert_eq!(count(&state, "SELECT count(*) FROM sessions")?, 1);
        assert_eq!(count(&state, "SELECT count(*) FROM workspace_ops")?, 0);

        let fork = super::revert_fork(&h, "t1", &mut Approve)?;
        assert_eq!(bodies(&ws)?, ["v0", "v0", "v0"]);
        drop(h);
        let branch = super::History::open(&ws, &state, &fork.session_id, true)?;
        super::FAIL_COMMIT.set(true);
        let error = super::redo(&branch, Some(&mut Approve))
            .unwrap_err()
            .to_string();
        assert!(error.contains("已恢复 3 个文件"), "{error}");
        assert_eq!(bodies(&ws)?, ["v0", "v0", "v0"]);
        assert_eq!(count(&state, "SELECT count(*) FROM workspace_redo")?, 1);
        super::redo(&branch, Some(&mut Approve))?;
        assert_eq!(bodies(&ws)?, ["v1", "v1", "v1"]);
        Ok(())
    }

    #[test]
    fn a_failed_undo_commit_keeps_the_snapshot_and_the_files() -> crate::Result<()> {
        let dir = tempfile::tempdir()?;
        let (ws, state, mut h) = three_files(dir.path())?;
        super::FAIL_COMMIT.set(true);
        let error = super::undo(&mut h, &mut Approve).unwrap_err().to_string();
        assert!(error.contains("已恢复 3 个文件"), "{error}");
        assert_eq!(bodies(&ws)?, ["v1", "v1", "v1"]);
        assert_eq!(count(&state, "SELECT count(*) FROM workspace_turns")?, 1);
        assert_eq!(count(&state, "SELECT count(*) FROM workspace_ops")?, 0);
        assert!(super::undo(&mut h, &mut Approve)?.starts_with("undid t1"));
        assert_eq!(bodies(&ws)?, ["v0", "v0", "v0"]);
        Ok(())
    }
}
