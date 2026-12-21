//! Git worktrees for a spawned session. The daemon shells out to `git`.

use crate::Result;
use std::{path::Path, process::Command};

/// The model can write the repository, so its configuration must not start
/// a program: no hook, no fsmonitor.
pub(crate) fn git_command(dir: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.args([
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "core.fsmonitor=false",
    ])
    .env("GIT_TERMINAL_PROMPT", "0")
    .current_dir(dir);
    cmd
}

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let output = git_command(dir).args(args).output()?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        let err = err.trim();
        return Err(if err.is_empty() {
            format!("git {} failed", args.join(" "))
        } else {
            err.to_owned()
        }
        .into());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// `HEAD` of a git workspace. A directory that is not a repository is an error.
pub(crate) fn require_head(workspace: &Path) -> Result<String> {
    let inside = git_command(workspace)
        .args(["rev-parse", "--is-inside-work-tree"])
        .output()?;
    if !inside.status.success() || String::from_utf8_lossy(&inside.stdout).trim() != "true" {
        return Err("workspace is not a git repository".into());
    }
    git(workspace, &["rev-parse", "HEAD"])
        .map_err(|_| "workspace has no commit to start a worktree from".into())
}

/// `git worktree add -b <branch> <dest> HEAD`, run from the parent workspace.
pub(crate) fn add(parent: &Path, dest: &Path, branch: &str) -> Result<()> {
    if let Some(dir) = dest.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let path = dest.to_str().ok_or("non UTF-8 worktree path")?;
    git(parent, &["worktree", "add", "-b", branch, path, "HEAD"])?;
    Ok(())
}

/// Delete a branch that is not checked out. Call it after `remove`.
pub(crate) fn delete_branch(parent: &Path, branch: &str) -> Result<()> {
    git(parent, &["branch", "-D", branch])?;
    Ok(())
}

pub(crate) fn remove(parent: &Path, dest: &Path, force: bool) -> Result<()> {
    let path = dest.to_str().ok_or("non UTF-8 worktree path")?;
    if force {
        git(parent, &["worktree", "remove", "--force", path])?;
    } else {
        git(parent, &["worktree", "remove", path])?;
    }
    Ok(())
}

pub(crate) fn dirty(dest: &Path) -> Result<bool> {
    Ok(!git(dest, &["status", "--porcelain"])?.is_empty())
}

/// Commits on `branch` that are not in `HEAD` of `repo`.
pub(crate) fn commits_ahead(repo: &Path, branch: &str) -> Result<u64> {
    let spec = format!("HEAD..{branch}");
    Ok(git(repo, &["rev-list", "--count", &spec])?.parse()?)
}

/// Commits in `dest` after `base`.
pub(crate) fn commits_since(dest: &Path, base: &str) -> Result<u64> {
    let spec = format!("{base}..HEAD");
    Ok(git(dest, &["rev-list", "--count", &spec])?.parse()?)
}

/// A completed turn can leave a persistent job in this checkout.
pub(crate) fn occupants(state: &Path, root: &Path) -> Result<Vec<serde_json::Value>> {
    let db = crate::history::open_state(state)?;
    let mut stmt = db.prepare(
        "SELECT id, session_id, name, cwd, state FROM jobs
         WHERE state IN ('starting','running') ORDER BY created_at, id",
    )?;
    let mut rows = stmt.query([])?;
    let mut jobs = Vec::new();
    while let Some(row) = rows.next()? {
        let cwd: String = row.get(3)?;
        if Path::new(&cwd).starts_with(root) {
            jobs.push(serde_json::json!({
                "id":row.get::<_,String>(0)?, "session_id":row.get::<_,String>(1)?,
                "name":row.get::<_,Option<String>>(2)?, "cwd":cwd, "state":row.get::<_,String>(4)?
            }));
        }
    }
    Ok(jobs)
}

pub(crate) fn details(state: &Path, id: &str) -> Result<serde_json::Value> {
    use crate::history;
    let record = history::worktree_record(state, id)?.ok_or("unknown session")?;
    let (_, base) = history::worktree_tip(state, id)?.ok_or("session has no worktree")?;
    let parent = record.parent.ok_or("worktree session has no parent")?;
    let parent_ws = history::workspace(state, &parent)?.ok_or("unknown parent")?;
    let root = Path::new(&record.workspace);
    let parent_head = require_head(Path::new(&parent_ws))?;
    let head = require_head(root)?;
    let branch = git(root, &["branch", "--show-current"])?;
    let commits = git(root, &["rev-list", &format!("{parent_head}..{head}")])?;
    let status = git(root, &["--no-optional-locks", "status", "--porcelain"])?;
    let changes = git(
        root,
        &[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--stat",
            &base,
            "--",
        ],
    )?;
    Ok(serde_json::json!({
        "session_id":id,"parent":parent,"project":history::project(state,id)?,
        "workspace":record.workspace,"branch":branch,"head":head,"base":base,
        "unmerged":commits.lines().collect::<Vec<_>>(),"dirty":!status.is_empty(),
        "status":status,"changes":changes,"jobs":occupants(state,root)?
    }))
}

#[cfg(test)]
mod tests {
    use super::{add, dirty};
    use std::{
        fs,
        os::unix::fs::PermissionsExt,
        path::{Path, PathBuf},
        process::Command,
    };

    /// A repository with one commit whose `post-checkout` hook and fsmonitor
    /// each run `program`. The model can write both, so the daemon's git must
    /// not run them.
    fn repository(root: &Path, program: &str) -> PathBuf {
        let repo = root.join("repo");
        fs::create_dir(&repo).unwrap();
        let git = |args: &[&str]| {
            assert!(
                Command::new("git")
                    .current_dir(&repo)
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            );
        };
        git(&["init", "-q"]);
        git(&[
            "-c",
            "user.name=a",
            "-c",
            "user.email=a@b",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "i",
        ]);
        let git_dir = repo.join(".git");
        let hook = format!("#!/bin/sh\n{program}\n");
        let scripts = [
            git_dir.join("hooks/post-checkout"),
            git_dir.join("fsmonitor"),
        ];
        for script in &scripts {
            fs::write(script, &hook).unwrap();
            fs::set_permissions(script, fs::Permissions::from_mode(0o755)).unwrap();
        }
        // Absolute, so a global hooksPath does not hide them.
        git(&[
            "config",
            "core.hooksPath",
            git_dir.join("hooks").to_str().unwrap(),
        ]);
        git(&["config", "core.fsmonitor", scripts[1].to_str().unwrap()]);
        repo
    }

    #[test]
    fn the_daemons_git_runs_no_program_of_the_repository() {
        let root = tempfile::tempdir().unwrap();
        let marker = root.path().join("ran");
        let repo = repository(root.path(), &format!("touch '{}'", marker.display()));
        let dest = root.path().join("wt");
        add(&repo, &dest, "praxis/wt").unwrap();
        assert!(!dirty(&dest).unwrap());
        assert!(!marker.exists(), "git ran the repository's program");
    }
}
