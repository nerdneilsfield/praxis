//! Git worktrees for a spawned session. The daemon shells out to `git`.

use crate::Result;
use std::{path::Path, process::Command};

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git").current_dir(dir).args(args).output()?;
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
    let inside = Command::new("git")
        .current_dir(workspace)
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
