//! Restoring recorded versions of files: the conflict check, atomic
//! replacement, and the journal that lets an interrupted restore be put back.
//! The records stay in the application's store through [`Journal`].
use crate::{
    Result,
    git::ignored_paths,
    snapshot::{Version, inspect, validate_relative},
};
use serde_json::json;
use similar::{ChangeTag, TextDiff};
use std::{
    fs,
    io::{self, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Component, Path},
};

const MAX_DIFF_BYTES: usize = 256 * 1024;

/// Confirms one complete restore plan: the files it touches and what the user
/// gets to see. A rejection leaves every file untouched.
pub trait Approver {
    fn confirm(&mut self, paths: &[String], preview: &str) -> Result<bool>;
}

/// One file of a restore: the version to write back, and the one it replaces.
pub struct Change {
    pub path: String,
    pub before: Option<Version>,
    pub after: Option<Version>,
}

/// The restore still recorded for a workspace.
pub struct Pending {
    pub id: String,
    pub kind: String,
}

/// One recorded file: its path, the mark the restore found and the one it wrote.
pub type RecordedFile = (String, Option<Mark>, Option<Mark>);

/// The store's records of restores. A journal is committed before the first
/// file changes and deleted by the transaction that records the outcome, so a
/// record that outlives its lock belongs to an interrupted restore.
pub trait Journal {
    /// The restore still recorded for `workspace`.
    fn pending(&self, workspace: &str) -> Result<Option<Pending>>;
    /// Every recorded file with the marks the restore found and wrote.
    fn files(&self, op: &str) -> Result<Vec<RecordedFile>>;
    /// Commit what the restore `op` is about to write.
    fn begin(&self, op: &str, kind: &str, workspace: &str, changes: &[Change]) -> Result<()>;
    /// Delete the journal once nothing is left to put back.
    fn finish(&self, op: &str) -> Result<()>;
    /// The recorded version with this mark, whichever turn kept it.
    fn version(&self, path: &str, mark: &Mark) -> Result<Option<Version>>;
}

/// Diff text of one `workspace_changed` event, with the diff of all files capped.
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
pub fn changed_payload(turn: &str, changes: &[Change]) -> serde_json::Value {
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

/// Files that no longer hold the version the restore expects to replace, and
/// paths that became ignored. `state` inside `workspace` is never touched.
pub fn conflicts(workspace: &Path, state: &Path, changes: &[Change]) -> Result<Vec<String>> {
    let current: Vec<_> = changes
        .iter()
        .map(|change| inspect(workspace, Path::new(&change.path)))
        .collect();
    // git refuses a path beyond a symbolic link; such a path is a conflict.
    let ignored = ignored_paths(
        workspace,
        changes
            .iter()
            .zip(&current)
            .filter(|(_, current)| current.is_ok())
            .map(|(change, _)| change.path.as_str()),
    )?;
    let state = state.strip_prefix(workspace).ok().map(Path::to_path_buf);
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
pub fn apply_files(root: &Path, changes: &[Change]) -> Result<()> {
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
    #[cfg(any(test, feature = "test-hooks"))]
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
        #[cfg(any(test, feature = "test-hooks"))]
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

/// What one file looked like: enough to tell the versions of a restore apart.
/// What one file looked like: enough to tell the versions of a restore apart.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Mark {
    pub mode: u32,
    pub size: usize,
    pub sha256: String,
}

pub fn mark(version: Option<&Version>) -> Option<Mark> {
    version.map(|version| Mark {
        mode: version.mode,
        size: version.data.len(),
        sha256: crate::sha256_hex(&version.data),
    })
}

/// One restore in flight. Its journal rows are committed before the first
/// file changes and deleted by the transaction that records the outcome, so
/// rows that outlive the lock belong to a restore that was interrupted.
/// One restore in flight. Its journal rows are committed before the first
/// file changes and deleted by the transaction that records the outcome, so
/// rows that outlive the lock belong to a restore that was interrupted.
pub struct Op {
    pub id: String,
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
/// `None` while another session is restoring files of this workspace.
fn lock(state: &Path, workspace: &Path) -> Result<Option<OpLock>> {
    let dir = state.join("locks");
    fs::create_dir_all(&dir)?;
    let key = crate::sha256_hex(workspace_key(workspace).as_bytes());
    let file = fs::File::create(dir.join(format!("undo-{key}.lock")))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(OpLock(file))),
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(fs::TryLockError::Error(error)) => Err(error.into()),
    }
}

pub(crate) fn workspace_key(workspace: &Path) -> String {
    workspace.to_string_lossy().into_owned()
}

/// Commit what the restore is about to write, before the first file changes.
pub fn begin(
    journal: &dyn Journal,
    state: &Path,
    workspace: &Path,
    kind: &str,
    changes: &[Change],
) -> Result<Op> {
    let lock = lock(state, workspace)?.ok_or("该工作区已有一次文件恢复在进行，未修改文件")?;
    // A restore of another session that could not be put back left its journal.
    if let Some(pending) = journal.pending(&workspace_key(workspace))? {
        settle(journal, workspace, &pending.id)?;
    }
    let id = uuid::Uuid::new_v4().to_string();
    journal.begin(&id, kind, &workspace_key(workspace), changes)?;
    Ok(Op { id, _lock: lock })
}

/// Test-only: die at a named point of a restore, the way a killed process does.
#[cfg(any(test, feature = "test-hooks"))]
pub fn crash_point(point: &str) {
    if std::env::var("PRAXIS_UNDO_CRASH").is_ok_and(|want| want == point) {
        std::process::abort();
    }
}

/// What an interrupted restore left behind.
#[derive(Default)]
pub struct Report {
    pub restored: Vec<String>,
    /// Changed after the restore was interrupted: left as the user left it.
    pub kept: Vec<String>,
    /// Still holds what the restore wrote, but its earlier version is gone.
    pub unrestorable: Vec<String>,
    /// Cannot be read now, so neither version can be confirmed.
    pub unknown: Vec<String>,
}

impl std::fmt::Display for Report {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let list = |paths: &[String]| paths.join("、");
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

/// Put back what an interrupted restore wrote. A file that holds neither the
/// version the restore found nor the one it wrote was changed afterwards and
/// stays as it is. The journal goes once nothing is left to put back.
pub fn settle(journal: &dyn Journal, root: &Path, id: &str) -> Result<Report> {
    let rows = journal.files(id)?;
    let mut report = Report::default();
    for (path, pre, post) in rows {
        let current = match inspect(root, Path::new(&path)) {
            Ok(current) => current,
            // A transient read error must leave the journal available for the next recovery.
            Err(error) if error.is::<io::Error>() => return Err(error),
            Err(_) => {
                report.unknown.push(path);
                continue;
            }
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
            Some(pre) => match journal.version(&path, pre)? {
                Some(version) => Some(version),
                None => {
                    report.unrestorable.push(path);
                    continue;
                }
            },
            None => None,
        };
        apply_files(
            root,
            &[Change {
                path: path.clone(),
                before,
                after: current,
            }],
        )?;
        report.restored.push(path);
    }
    journal.finish(id)?;
    Ok(report)
}

/// An interrupted restore that was settled: what kind it was, and what became
/// of its files.
pub struct Recovered {
    pub kind: String,
    pub report: Report,
}

/// Settle an interrupted restore of this workspace before the files are read.
/// A restore that is still running in another session is left alone.
pub fn recover(journal: &dyn Journal, state: &Path, workspace: &Path) -> Result<Option<Recovered>> {
    let Some(_lock) = lock(state, workspace)? else {
        return Ok(None);
    };
    let Some(pending) = journal.pending(&workspace_key(workspace))? else {
        return Ok(None);
    };
    let report = settle(journal, workspace, &pending.id)?;
    Ok(Some(Recovered {
        kind: pending.kind,
        report,
    }))
}
