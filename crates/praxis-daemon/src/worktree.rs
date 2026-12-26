//! Git worktrees for a spawned session. The git calls live in
//! `praxis-workspace`; what a worktree session records stays here with the store.
use crate::Result;
use praxis_workspace::worktree::git;
use std::path::Path;

pub(crate) use praxis_workspace::worktree::{
    add, commits_ahead, commits_since, delete_branch, delete_clean_branch, dirty, git_command,
    head_commits_ahead, remove, require_head,
};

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
    let parent = record.parent;
    let project = history::project(state, id)?;
    let parent_ws = match parent.as_deref() {
        Some(parent) => history::workspace(state, parent)?.ok_or("unknown parent")?,
        None => project
            .clone()
            .ok_or("worktree session has no parent or project")?,
    };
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
        "session_id":id,"parent":parent,"project":project,
        "workspace":record.workspace,"branch":branch,"head":head,"base":base,
        "unmerged":commits.lines().collect::<Vec<_>>(),"dirty":!status.is_empty(),
        "status":status,"changes":changes,"jobs":occupants(state,root)?
    }))
}
