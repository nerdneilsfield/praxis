use crate::{Result, history::History, rpc::types::TurnRange};
use rusqlite::{OptionalExtension, params};
use serde_json::json;
use similar::{ChangeTag, TextDiff};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    env, fs,
    io::{self, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{SystemTime, UNIX_EPOCH},
};

const MAX_FILE_BYTES: usize = 1024 * 1024;
const MAX_FILES: usize = 4096;
const MAX_WORKSPACE_BYTES: usize = 64 * 1024 * 1024;
const MAX_CHANGE_BYTES: usize = 16 * 1024 * 1024;
const MAX_SNAPSHOTS: i64 = 16;
/// Diff text of one `workspace_changed` event.
const MAX_DIFF_BYTES: usize = 256 * 1024;
const MAX_GIT_OUTPUT: usize = 64 * 1024 * 1024;

/// Confirms one complete undo plan: the files it touches and what the user
/// gets to see. A rejection leaves every file untouched.
pub trait Approver {
    fn confirm(&mut self, paths: &[String], preview: &str) -> Result<bool>;
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Version {
    mode: u32,
    data: Vec<u8>,
}

#[derive(Clone)]
struct Change {
    path: String,
    before: Option<Version>,
    after: Option<Version>,
}

struct Prepared {
    turn: String,
    changes: Vec<Change>,
    paths: Vec<String>,
    preview: String,
}

#[derive(Default)]
struct Scan {
    included: BTreeMap<String, Version>,
    excluded: BTreeSet<PathBuf>,
}

impl Scan {
    fn excludes(&self, path: &str) -> bool {
        !self.included.contains_key(path)
            && Path::new(path)
                .ancestors()
                .any(|p| self.excluded.contains(p))
    }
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

fn text(version: &Option<Version>) -> Option<&str> {
    match version {
        None => Some(""),
        Some(version) => std::str::from_utf8(&version.data)
            .ok()
            .filter(|text| !text.contains('\0')),
    }
}

/// The `workspace_changed` payload: per file the status, the line counts and
/// a unified diff, with the diff text of all files capped.
fn changed_payload(turn: &str, changes: &[Change]) -> serde_json::Value {
    let mut room = MAX_DIFF_BYTES;
    let files: Vec<_> = changes
        .iter()
        .map(|change| {
            let status = match (&change.before, &change.after) {
                (None, _) => "added",
                (_, None) => "deleted",
                (Some(old), Some(new)) if old.data == new.data => "mode",
                _ => "modified",
            };
            let (Some(old), Some(new)) = (text(&change.before), text(&change.after)) else {
                return json!({"path": change.path, "status": status, "added": 0,
                    "removed": 0, "binary": true, "diff": null, "truncated": false});
            };
            if room == 0 {
                return json!({"path": change.path, "status": status, "added": 0,
                    "removed": 0, "binary": false, "diff": null, "truncated": true});
            }
            let lines = TextDiff::from_lines(old, new);
            let (mut added, mut removed) = (0, 0);
            for line in lines.iter_all_changes() {
                match line.tag() {
                    ChangeTag::Insert => added += 1,
                    ChangeTag::Delete => removed += 1,
                    ChangeTag::Equal => {}
                }
            }
            let name = |side: &str, present: bool| {
                if present {
                    format!("{side}/{}", change.path)
                } else {
                    "/dev/null".to_owned()
                }
            };
            let diff = lines
                .unified_diff()
                .context_radius(3)
                .header(
                    &name("a", change.before.is_some()),
                    &name("b", change.after.is_some()),
                )
                .to_string();
            let fits = diff.len() <= room;
            if fits {
                room -= diff.len();
            }
            json!({"path": change.path, "status": status, "added": added,
                "removed": removed, "binary": false,
                "diff": fits.then_some(diff), "truncated": !fits})
        })
        .collect();
    json!({"turn_id": turn, "files": files})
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

fn conflicts(history: &History, changes: &[Change]) -> Result<Vec<String>> {
    let current: Vec<_> = changes
        .iter()
        .map(|change| inspect(&history.workspace, Path::new(&change.path)))
        .collect();
    // git refuses a path beyond a symbolic link; such a path is a conflict.
    let ignored = ignored_paths(
        &history.workspace,
        changes
            .iter()
            .zip(&current)
            .filter(|(_, current)| current.is_ok())
            .map(|(change, _)| change.path.as_str()),
    )?;
    let state = history
        .state
        .strip_prefix(&history.workspace)
        .ok()
        .map(Path::to_path_buf);
    let mut conflicts = Vec::new();
    for (change, current) in changes.iter().zip(current) {
        validate_relative(&change.path)?;
        if state
            .as_ref()
            .is_some_and(|state| Path::new(&change.path).starts_with(state))
        {
            return Err(format!("undo refuses state path {}", change.path).into());
        }
        if ignored.contains(Path::new(&change.path)) {
            conflicts.push(format!("{} is now ignored", change.path));
            continue;
        }
        match current {
            Ok(current) if current == change.after => {}
            Ok(_) => conflicts.push(format!(
                "{} changed after {}",
                change.path, "the recorded turn"
            )),
            Err(error) => {
                conflicts.push(format!("{} cannot be checked safely: {error}", change.path))
            }
        }
    }
    Ok(conflicts)
}

/// Stage every file first, check the versions once more, then replace them.
/// An error leaves the written files as they are: the journal of the restore
/// puts them back.
fn apply_files(root: &Path, changes: &[Change]) -> Result<()> {
    let mut staged = Vec::new();
    let mut stage = || -> Result<()> {
        let mut counter = 0u64;
        for change in changes {
            let Some(before) = &change.before else {
                continue;
            };
            let target = root.join(&change.path);
            let parent = target
                .parent()
                .ok_or_else(|| format!("{} has no parent", change.path))?;
            ensure_parents(root, parent)?;
            loop {
                let name = format!(
                    ".praxis-undo-{}-{}-{}",
                    std::process::id(),
                    counter,
                    Path::new(&change.path)
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or("file")
                );
                counter += 1;
                let path = parent.join(name);
                match fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&path)
                {
                    Ok(mut file) => {
                        staged.push((path, target, change));
                        file.write_all(&before.data)?;
                        file.set_permissions(fs::Permissions::from_mode(before.mode))?;
                        break;
                    }
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(error) => return Err(error.into()),
                }
            }
        }
        recheck_current(root, changes)
    };
    if let Err(error) = stage() {
        for (temporary, _, _) in &staged {
            let _ = fs::remove_file(temporary);
        }
        return Err(error);
    }
    #[cfg(test)]
    let mut renamed = 0;
    let mut staged = staged.into_iter();
    while let Some((temporary, target, _)) = staged.next() {
        if let Err(error) = fs::rename(&temporary, target) {
            let _ = fs::remove_file(temporary);
            for (temporary, _, _) in staged {
                let _ = fs::remove_file(temporary);
            }
            return Err(error.into());
        }
        #[cfg(test)]
        {
            renamed += 1;
            crash_point(&format!("renamed-{renamed}"));
        }
    }
    for change in changes.iter().filter(|change| change.before.is_none()) {
        let target = root.join(&change.path);
        match fs::remove_file(target) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

fn recheck_current(root: &Path, changes: &[Change]) -> Result<()> {
    let conflicts: Vec<String> = changes
        .iter()
        .filter_map(|change| match inspect(root, Path::new(&change.path)) {
            Ok(current) if current == change.after => None,
            Ok(_) => Some(format!("{} changed after confirmation", change.path)),
            Err(error) => Some(format!("{}: {error}", change.path)),
        })
        .collect();
    if conflicts.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "undo blocked after confirmation; no files were changed:\n{}",
            conflicts.join("\n")
        )
        .into())
    }
}

fn ensure_parents(root: &Path, parent: &Path) -> Result<()> {
    let relative = parent.strip_prefix(root)?;
    let mut current = root.to_path_buf();
    for component in relative.components() {
        let Component::Normal(part) = component else {
            return Err(format!("unsafe undo parent {}", parent.display()).into());
        };
        current.push(part);
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_dir() => {}
            Ok(_) => {
                return Err(format!("undo parent {} is not a directory", current.display()).into());
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => fs::create_dir(&current)?,
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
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

/// What one file looked like: enough to tell the versions of a restore apart.
#[derive(Clone, Debug, Eq, PartialEq)]
struct Mark {
    mode: u32,
    size: usize,
    sha256: String,
}

fn mark(version: Option<&Version>) -> Option<Mark> {
    version.map(|version| Mark {
        mode: version.mode,
        size: version.data.len(),
        sha256: crate::sha256_hex(&version.data),
    })
}

/// One restore in flight. Its journal rows are committed before the first
/// file changes and deleted by the transaction that records the outcome, so
/// rows that outlive the lock belong to a restore that was interrupted.
struct Op {
    id: String,
    _lock: OpLock,
}

/// Held for the whole restore. The kernel drops it when the process dies,
/// which is what tells an interrupted restore from one that is still running.
struct OpLock(fs::File);

impl Drop for OpLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// `None` while another session is restoring files of this workspace.
fn lock(history: &History) -> Result<Option<OpLock>> {
    let dir = history.state.join("locks");
    fs::create_dir_all(&dir)?;
    let key = crate::sha256_hex(workspace_key(history).as_bytes());
    let file = fs::File::create(dir.join(format!("undo-{key}.lock")))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(OpLock(file))),
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(fs::TryLockError::Error(error)) => Err(error.into()),
    }
}

fn workspace_key(history: &History) -> String {
    history.workspace.to_string_lossy().into_owned()
}

/// Commit what the restore is about to write, before the first file changes.
fn begin(history: &History, kind: &str, changes: &[Change]) -> Result<Op> {
    let lock = lock(history)?.ok_or("该工作区已有一次文件恢复在进行，未修改文件")?;
    // A restore of another session that could not be put back left its journal.
    if let Some((id, _)) = pending(history)? {
        settle(history, &id)?;
    }
    let id = crate::history::new_id();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let tx = history.db.unchecked_transaction()?;
    tx.execute(
        "INSERT INTO workspace_ops(id,workspace,kind,created_at) VALUES (?1,?2,?3,?4)",
        params![id, workspace_key(history), kind, now],
    )?;
    for change in changes {
        let pre = mark(change.after.as_ref());
        let post = mark(change.before.as_ref());
        tx.execute(
            "INSERT INTO workspace_op_files(op_id,path,pre_mode,pre_size,pre_sha256,post_mode,post_size,post_sha256) \
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            params![
                id,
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
    Ok(Op { id, _lock: lock })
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

/// Test-only: die at a named point of a restore, the way a killed process does.
#[cfg(test)]
pub(crate) fn crash_point(point: &str) {
    if env::var("PRAXIS_UNDO_CRASH").is_ok_and(|want| want == point) {
        std::process::abort();
    }
}

/// What an interrupted restore left behind.
#[derive(Default)]
struct Report {
    restored: Vec<String>,
    /// Changed after the restore was interrupted: left as the user left it.
    kept: Vec<String>,
    /// Still holds what the restore wrote, but its earlier version is gone.
    unrestorable: Vec<String>,
    /// Cannot be read now, so neither version can be confirmed.
    unknown: Vec<String>,
}

impl std::fmt::Display for Report {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let list = |paths: &[String]| {
            paths
                .iter()
                .map(|path| crate::refine::visible(path))
                .collect::<Vec<_>>()
                .join("、")
        };
        let parts: Vec<_> = [
            (!self.restored.is_empty()).then(|| format!("已恢复 {} 个文件", self.restored.len())),
            (!self.kept.is_empty()).then(|| {
                format!(
                    "保留之后被修改的 {} 个文件：{}",
                    self.kept.len(),
                    list(&self.kept)
                )
            }),
            (!self.unrestorable.is_empty()).then(|| {
                format!(
                    "{} 个文件停在回退后的内容，原版本快照已淘汰，未能恢复：{}",
                    self.unrestorable.len(),
                    list(&self.unrestorable)
                )
            }),
            (!self.unknown.is_empty()).then(|| {
                format!(
                    "{} 个文件无法核对，保持现状：{}",
                    self.unknown.len(),
                    list(&self.unknown)
                )
            }),
        ]
        .into_iter()
        .flatten()
        .collect();
        if parts.is_empty() {
            return f.write_str("没有文件被改动");
        }
        f.write_str(&parts.join("，"))
    }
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

/// The recorded version with this mark, whichever turn kept it.
fn snapshot(history: &History, path: &str, mark: &Mark) -> Result<Option<Version>> {
    let mut stmt = history.db.prepare_cached(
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

/// Put back what an interrupted restore wrote. A file that holds neither the
/// version the restore found nor the one it wrote was changed afterwards and
/// stays as it is. The journal goes once nothing is left to put back.
fn settle(history: &History, id: &str) -> Result<Report> {
    let rows = {
        let mut stmt = history.db.prepare_cached(
            "SELECT path,pre_mode,pre_size,pre_sha256,post_mode,post_size,post_sha256 \
             FROM workspace_op_files WHERE op_id=?1 ORDER BY path",
        )?;
        let rows = stmt.query_map([id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                read_mark(row, 1)?,
                read_mark(row, 4)?,
            ))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut report = Report::default();
    for (path, pre, post) in rows {
        let Ok(current) = inspect(&history.workspace, Path::new(&path)) else {
            report.unknown.push(path);
            continue;
        };
        let found = mark(current.as_ref());
        if found == pre {
            continue;
        }
        if found != post {
            report.kept.push(path);
            continue;
        }
        let before = match &pre {
            Some(pre) => match snapshot(history, &path, pre)? {
                Some(version) => Some(version),
                None => {
                    report.unrestorable.push(path);
                    continue;
                }
            },
            None => None,
        };
        apply_files(
            &history.workspace,
            &[Change {
                path: path.clone(),
                before,
                after: current,
            }],
        )?;
        report.restored.push(path);
    }
    let tx = history.db.unchecked_transaction()?;
    finish(&tx, id)?;
    tx.commit()?;
    Ok(report)
}

fn pending(history: &History) -> Result<Option<(String, String)>> {
    Ok(history
        .db
        .query_row(
            "SELECT id,kind FROM workspace_ops WHERE workspace=?1",
            [workspace_key(history)],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?)
}

/// Settle an interrupted restore of this workspace before the files are read.
/// A restore that is still running in another session is left alone.
pub(crate) fn recover(history: &History) -> Result<Option<String>> {
    let Some(_lock) = lock(history)? else {
        return Ok(None);
    };
    let Some((id, kind)) = pending(history)? else {
        return Ok(None);
    };
    let kind = match kind.as_str() {
        "undo" => "撤销",
        "revert" => "回退",
        "redo" => "重做",
        _ => "文件恢复",
    };
    let note = format!("上次{kind}中断：{}", settle(history, &id)?);
    tracing::warn!(
        session = %history.session,
        workspace = %history.workspace.display(),
        "{note}"
    );
    Ok(Some(note))
}

/// The outcome did not commit: put back what the restore wrote, then report
/// both in one message.
fn failed(
    history: &History,
    op: &Op,
    error: Box<dyn std::error::Error>,
) -> Box<dyn std::error::Error> {
    match settle(history, &op.id) {
        Ok(report) => format!("{error}；{report}").into(),
        Err(rollback) => format!("{error}；部分文件未能恢复，下次撤销时继续：{rollback}").into(),
    }
}

fn validate_relative(path: &str) -> Result<()> {
    if path.is_empty() || path.contains(['\0', '\n', '\r']) {
        return Err("undo path is invalid".into());
    }
    let path = Path::new(path);
    if path.is_absolute()
        || path
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
        || path.components().any(|part| part.as_os_str() == ".git")
    {
        return Err("undo path is outside the allowed workspace files".into());
    }
    Ok(())
}

fn inspect(root: &Path, relative: &Path) -> Result<Option<Version>> {
    validate_relative(relative.to_str().ok_or("undo path is not UTF-8")?)?;
    let mut current = root.to_path_buf();
    let parts: Vec<_> = relative.components().collect();
    for part in &parts[..parts.len().saturating_sub(1)] {
        let Component::Normal(name) = part else {
            return Err("unsafe undo path".into());
        };
        current.push(name);
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_dir() => {}
            Ok(_) => {
                return Err(format!("undo parent {} is not a directory", current.display()).into());
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        }
    }
    current.push(
        parts
            .last()
            .and_then(|part| part.as_os_str().to_str())
            .ok_or("undo file name is not UTF-8")?,
    );
    read_version(&current)
}

fn read_version(path: &Path) -> Result<Option<Version>> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let kind = metadata.file_type();
    if kind.is_symlink() {
        return Err(format!("undo refuses symbolic link {}", path.display()).into());
    }
    if !kind.is_file() {
        return Err(format!("undo refuses special file {}", path.display()).into());
    }
    if metadata.len() > MAX_FILE_BYTES as u64 {
        return Err(format!(
            "undo refuses file over {MAX_FILE_BYTES} bytes: {}",
            path.display()
        )
        .into());
    }
    read_checked(path, &metadata).map(Some)
}

fn read_checked(path: &Path, metadata: &fs::Metadata) -> Result<Version> {
    let mut file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let opened = file.metadata()?;
    if !opened.file_type().is_file()
        || opened.dev() != metadata.dev()
        || opened.ino() != metadata.ino()
        || opened.len() > MAX_FILE_BYTES as u64
    {
        return Err(format!("undo file changed while it was checked: {}", path.display()).into());
    }
    let mut data = Vec::with_capacity(opened.len() as usize);
    (&mut file)
        .take(MAX_FILE_BYTES as u64 + 1)
        .read_to_end(&mut data)?;
    if data.len() > MAX_FILE_BYTES || opened.len() as usize != data.len() {
        return Err(format!("undo file changed while it was read: {}", path.display()).into());
    }
    Ok(Version {
        mode: opened.mode() & 0o7777,
        data,
    })
}

fn scan(root: &Path, state: &Path) -> Result<Scan> {
    let home = env::var_os("HOME")
        .and_then(|home| fs::canonicalize(home).ok())
        .filter(|home| home == root);
    if home.is_some() || root == Path::new("/") {
        return Err(
            "undo snapshots are disabled when the workspace is the home directory or root".into(),
        );
    }
    let state = state.strip_prefix(root).ok().map(Path::to_path_buf);
    let mut safe_dirs = HashSet::new();
    let RepositoryPaths { paths, ignored } = match repository_paths(root, &mut safe_dirs)? {
        Some(paths) => paths,
        None => walk_paths(root, state.as_deref(), &mut safe_dirs)?,
    };
    let mut scan = Scan::default();
    let mut total = 0usize;
    for relative in paths {
        let Some(relative) = relative.to_str() else {
            continue;
        };
        if validate_relative(relative).is_err()
            || state
                .as_ref()
                .is_some_and(|state| Path::new(relative).starts_with(state))
        {
            continue;
        }
        let rel_path = Path::new(relative);
        let path = root.join(rel_path);
        let metadata = if parent_is_safe(root, rel_path, &mut safe_dirs)? {
            match fs::symlink_metadata(&path) {
                Ok(metadata) => Some(metadata),
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.into()),
            }
        } else {
            None
        };
        if scan.included.len() + scan.excluded.len() == MAX_FILES {
            return Err(format!("undo snapshot has more than {MAX_FILES} files").into());
        }
        let Some(metadata) = metadata else {
            scan.excluded.insert(relative.into());
            continue;
        };
        if !metadata.file_type().is_file() || metadata.len() > MAX_FILE_BYTES as u64 {
            scan.excluded.insert(relative.into());
            continue;
        }
        // A file the user cannot read is left out like any other unsupported file.
        let version = match read_checked(&path, &metadata) {
            Ok(version) => version,
            Err(error)
                if error
                    .downcast_ref::<io::Error>()
                    .is_some_and(|error| error.kind() == io::ErrorKind::PermissionDenied) =>
            {
                scan.excluded.insert(relative.into());
                continue;
            }
            Err(error) => return Err(error),
        };
        total = total.saturating_add(version.data.len());
        if total > MAX_WORKSPACE_BYTES {
            return Err(format!(
                "undo snapshot exceeds the {MAX_WORKSPACE_BYTES}-byte workspace limit"
            )
            .into());
        }
        scan.included.insert(relative.to_owned(), version);
    }
    scan.excluded.extend(ignored);
    Ok(scan)
}

fn parent_is_safe(root: &Path, relative: &Path, safe_dirs: &mut HashSet<PathBuf>) -> Result<bool> {
    let mut current = root.to_path_buf();
    let mut parts = relative.components().peekable();
    while let Some(part) = parts.next() {
        if parts.peek().is_none() {
            break;
        }
        let Component::Normal(name) = part else {
            return Ok(false);
        };
        current.push(name);
        if safe_dirs.contains(&current) {
            continue;
        }
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_dir() => {
                safe_dirs.insert(current.clone());
            }
            Ok(_) => return Ok(false),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error.into()),
        }
    }
    Ok(true)
}

fn walk_paths(
    root: &Path,
    state: Option<&Path>,
    safe_dirs: &mut HashSet<PathBuf>,
) -> Result<RepositoryPaths> {
    let mut ignored = BTreeSet::new();
    let mut pending = vec![root.to_path_buf()];
    let mut paths = Vec::new();
    while let Some(directory) = pending.pop() {
        let entries = match fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => continue,
            Err(error) => return Err(error.into()),
        };
        let mut entries: Vec<_> = entries.flatten().map(|entry| entry.path()).collect();
        entries.sort();
        for path in entries {
            let relative = path.strip_prefix(root)?;
            if state.is_some_and(|state| relative.starts_with(state))
                || relative.components().any(|part| part.as_os_str() == ".git")
            {
                continue;
            }
            let metadata = match fs::symlink_metadata(&path) {
                Ok(metadata) => metadata,
                Err(_) => continue,
            };
            if metadata.file_type().is_dir() {
                safe_dirs.insert(path.clone());
                if path.join(".git").exists()
                    && let Some(repo) = repository_paths(&path, safe_dirs)?
                {
                    paths.extend(repo.paths.into_iter().map(|p| relative.join(p)));
                    ignored.extend(repo.ignored.into_iter().map(|p| relative.join(p)));
                } else {
                    pending.push(path);
                }
            } else {
                paths.push(relative.to_path_buf());
                if paths.len() > MAX_FILES {
                    return Err(format!("undo snapshot has more than {MAX_FILES} files").into());
                }
            }
        }
    }
    Ok(RepositoryPaths { paths, ignored })
}

struct RepositoryPaths {
    paths: Vec<PathBuf>,
    ignored: BTreeSet<PathBuf>,
}

fn repository_paths(
    root: &Path,
    safe_dirs: &mut HashSet<PathBuf>,
) -> Result<Option<RepositoryPaths>> {
    let Some(normal) = git_paths(
        root,
        &[
            "--no-optional-locks",
            "-c",
            "core.fsmonitor=false",
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
            "--",
            ".",
        ],
    )?
    else {
        return Ok(None);
    };
    let hidden = git_paths(
        root,
        &[
            "--no-optional-locks",
            "-c",
            "core.fsmonitor=false",
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
            "-z",
            "--",
            ".",
        ],
    )?
    .ok_or("Git ignored-path listing disappeared")?;
    // --exclude-standard already filters untracked files. A tracked file
    // matching an ignore rule still belongs to the snapshot.
    let mut ignored: BTreeSet<PathBuf> = hidden.into_iter().collect();
    let mut paths = BTreeSet::new();
    for path in normal {
        if parent_is_safe(root, &path, safe_dirs)? {
            paths.insert(path);
        } else {
            ignored.insert(path);
        }
    }
    Ok(Some(RepositoryPaths {
        paths: paths.into_iter().collect(),
        ignored,
    }))
}

fn git_paths(root: &Path, args: &[&str]) -> Result<Option<Vec<PathBuf>>> {
    let Some(output) = git(root, args, None)? else {
        return Ok(None);
    };
    if !output.status.success() {
        return Ok(None);
    }
    if output.truncated {
        return Err(format!("undo file list exceeds {MAX_GIT_OUTPUT} bytes").into());
    }
    Ok(Some(
        output
            .stdout
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
            .map(|path| PathBuf::from(String::from_utf8_lossy(path).into_owned()))
            .collect(),
    ))
}

fn ignored_paths<'a>(
    root: &Path,
    paths: impl Iterator<Item = &'a str>,
) -> Result<BTreeSet<PathBuf>> {
    let input = paths
        .flat_map(|path| [path.as_bytes(), &[0]].concat())
        .collect::<Vec<_>>();
    if input.is_empty() {
        return Ok(BTreeSet::new());
    }
    let Some(output) = git(
        root,
        &[
            "--no-optional-locks",
            "-c",
            "core.fsmonitor=false",
            "check-ignore",
            "-z",
            "--stdin",
        ],
        Some(&input),
    )?
    else {
        return Ok(BTreeSet::new());
    };
    if output.status.code() == Some(1) {
        return Ok(BTreeSet::new());
    }
    if output.status.code() == Some(128)
        && String::from_utf8_lossy(&output.stderr).contains("not a git repository")
    {
        return Ok(BTreeSet::new());
    }
    if !output.status.success() || output.truncated {
        return Err(format!(
            "cannot check ignored paths: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )
        .into());
    }
    Ok(output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .map(|path| PathBuf::from(String::from_utf8_lossy(path).into_owned()))
        .collect())
}

struct GitOutput {
    status: std::process::ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    truncated: bool,
}

fn git(root: &Path, args: &[&str], input: Option<&[u8]>) -> Result<Option<GitOutput>> {
    let mut command = Command::new("git");
    command
        .args(args)
        .current_dir(root)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    // Read while writing: git answers check-ignore input as it goes, so a
    // full stdout pipe would otherwise block both sides.
    let stdout = child.stdout.take().ok_or("git stdout unavailable")?;
    let stderr = child.stderr.take().ok_or("git stderr unavailable")?;
    let stdout = thread::spawn(move || read_limited(stdout, MAX_GIT_OUTPUT));
    let stderr = thread::spawn(move || read_limited(stderr, MAX_GIT_OUTPUT));
    if let Some(input) = input {
        let mut stdin = child.stdin.take().ok_or("git stdin unavailable")?;
        // git may exit before reading, for instance outside a repository. Its
        // exit status and stderr report that.
        match stdin.write_all(input) {
            Err(error) if error.kind() != io::ErrorKind::BrokenPipe => return Err(error.into()),
            _ => {}
        }
    }
    let status = child.wait()?;
    let (stdout, a) = stdout.join().map_err(|_| "git stdout reader failed")??;
    let (stderr, b) = stderr.join().map_err(|_| "git stderr reader failed")??;
    Ok(Some(GitOutput {
        status,
        stdout,
        stderr,
        truncated: a || b,
    }))
}

fn read_limited(mut reader: impl Read, limit: usize) -> io::Result<(Vec<u8>, bool)> {
    let mut data = Vec::new();
    let mut buffer = [0u8; 8192];
    let mut truncated = false;
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        let room = limit.saturating_sub(data.len());
        let copied = room.min(read);
        data.extend_from_slice(&buffer[..copied]);
        truncated |= copied < read;
    }
    Ok((data, truncated))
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

    #[test]
    fn check_ignore_handles_output_larger_than_a_pipe() {
        let root = tempfile::tempdir().unwrap();
        assert!(
            Command::new("git")
                .arg("init")
                .arg("-q")
                .current_dir(root.path())
                .status()
                .unwrap()
                .success()
        );
        fs::write(root.path().join(".gitignore"), "*.txt\n").unwrap();
        let paths: Vec<String> = (0..4000)
            .map(|i| format!("a_directory_name_long_enough_to_fill_pipes/file_{i:05}.txt"))
            .collect();
        let ignored = super::ignored_paths(root.path(), paths.iter().map(String::as_str)).unwrap();
        assert_eq!(ignored.len(), paths.len());
        assert!(ignored.contains(Path::new(&paths[0])));
    }

    #[test]
    fn an_unreadable_file_is_left_out_of_the_snapshot() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("kept"), "a").unwrap();
        let locked = root.path().join("locked");
        fs::write(&locked, "b").unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let scan = super::scan(root.path(), &root.path().join("state")).unwrap();
        assert!(scan.included.contains_key("kept"));
        assert!(scan.excluded.contains(Path::new("locked")));
    }

    #[test]
    fn hard_links_are_included_while_symlinks_remain_excluded() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source.txt");
        let hard = root.path().join("hard.txt");
        let link = root.path().join("sym.txt");
        fs::write(&source, "shared").unwrap();
        fs::hard_link(&source, &hard).unwrap();
        std::os::unix::fs::symlink(&source, &link).unwrap();

        let scan = super::scan(root.path(), &root.path().join("state")).unwrap();
        assert!(scan.included.contains_key("source.txt"));
        assert!(scan.included.contains_key("hard.txt"));
        assert!(scan.excluded.contains(Path::new("sym.txt")));
        assert!(super::read_version(&hard).unwrap().is_some());
        assert!(super::read_version(&link).is_err());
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
