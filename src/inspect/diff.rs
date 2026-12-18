use crate::{
    Result,
    rpc::types::{DiffFile, DiffScope, WorkspaceDiffResult, WorkspaceDiffStatus as Status},
    worktree::git_command,
};
use std::path::Path;

pub(crate) fn workspace_diff(
    dir: &Path,
    scope: DiffScope,
    revision: Option<&str>,
    path: Option<&str>,
) -> Result<WorkspaceDiffResult> {
    let git = |args: &[&str]| -> Result<String> {
        let out = git_command(dir)
            .args(["--no-optional-locks", "--literal-pathspecs"])
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()?;
        if !(out.status.success() || args.contains(&"--no-index") && out.status.code() == Some(1)) {
            return Err(String::from_utf8_lossy(&out.stderr)
                .trim()
                .to_owned()
                .into());
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    };
    let mut result = WorkspaceDiffResult {
        branch: String::new(),
        base: String::new(),
        target: String::new(),
        files: vec![],
        remaining_bytes: 0,
        diff: String::new(),
        status: Status::NotRepository,
    };
    if git(&["rev-parse", "--is-inside-work-tree"]).as_deref().ok() != Some("true\n") {
        return Ok(result);
    }
    let head = git(&["rev-parse", "--verify", "HEAD"]).unwrap_or_default();
    result.branch = git(&["symbolic-ref", "--short", "HEAD"])
        .unwrap_or_else(|_| head.clone())
        .trim()
        .into();
    result.status = if head.is_empty() {
        Status::EmptyRepository
    } else {
        Status::Clean
    };
    let flags = [
        "--no-ext-diff",
        "--no-textconv",
        "--no-color",
        "--no-renames",
    ];
    let mut args = vec!["diff"];
    args.extend(flags);
    args.push("--relative");
    result.base = head.trim().into();
    result.target = "工作区".into();
    match scope {
        DiffScope::Head => args.push("HEAD"),
        DiffScope::Staged => {
            args.push("--cached");
            result.target = "暂存区".into()
        }
        DiffScope::Unstaged => result.base = "暂存区".into(),
        DiffScope::Untracked => result.base = "未跟踪".into(),
        DiffScope::Commit => {
            let rev = revision.ok_or("缺少提交")?;
            let id = git(&[
                "rev-parse",
                "--verify",
                "--end-of-options",
                &format!("{rev}^{{commit}}"),
            ])?;
            result.target = id.trim().into();
            let parents = git(&["rev-list", "--parents", "-1", &result.target])?;
            result.base = parents.split_whitespace().nth(1).unwrap_or("空树").into();
            args[0] = "show";
            args.extend(["--format=", "--root", "--first-parent", &result.target]);
        }
    }
    let mut patch = String::new();
    if scope != DiffScope::Untracked && !(scope == DiffScope::Head && head.is_empty()) {
        let mut stats = args.clone();
        stats.extend(["--raw", "--numstat", "-z", "--", "."]);
        let data = git(&stats)?;
        let mut fields = data.split_terminator('\0').peekable();
        // With -z Git emits raw header/path pairs first, then numstat rows in order.
        let mut kinds = vec![];
        while fields.peek().is_some_and(|v| v.starts_with(':')) {
            let raw = fields.next().unwrap();
            let mut parts = raw.split_whitespace();
            let old = parts.next().unwrap().trim_start_matches(':');
            let new = parts.next().unwrap();
            kinds.push((parts.next_back().unwrap(), old != new));
            fields.next();
        }
        for ((kind, mode_changed), row) in kinds.into_iter().zip(fields) {
            let mut cols = row.splitn(3, '\t');
            let a = cols.next().unwrap();
            let d = cols.next().ok_or("invalid numstat")?;
            let name = cols.next().ok_or("missing path")?;
            let kind = if mode_changed && kind == "M" && a == "0" && d == "0" {
                "mode"
            } else {
                kind
            };
            result.files.push(file(name, kind, a, d));
        }
        if let Some(name) = path
            && result.files.iter().any(|f| f.path == name)
        {
            args.extend(["--", name]);
            patch = git(&args)?;
        }
    }
    if matches!(scope, DiffScope::Head | DiffScope::Untracked) {
        for name in git(&[
            "ls-files",
            "--others",
            "--exclude-standard",
            "-z",
            "--",
            ".",
        ])?
        .split_terminator('\0')
        {
            let mut cmd = vec!["diff"];
            cmd.extend(flags);
            let relative = format!("./{name}");
            cmd.extend(["--no-index", "--", "/dev/null", &relative]);
            if path == Some(name) {
                patch = git(&cmd)?;
            }
            cmd.insert(1, "--numstat");
            let stats = git(&cmd)?;
            result
                .files
                .push(file(name, "?", stats.split('\t').next().unwrap(), "0"));
        }
    }
    if !result.files.is_empty() {
        result.status = Status::Changes
    }
    let end = patch.floor_char_boundary(256 * 1024);
    result.remaining_bytes = patch.len() - end;
    patch.truncate(end);
    result.diff = patch;
    Ok(result)
}
fn file(path: &str, kind: &str, a: &str, d: &str) -> DiffFile {
    DiffFile {
        path: path.into(),
        kind: kind.into(),
        added: a.parse().unwrap_or_default(),
        removed: d.parse().unwrap_or_default(),
        binary: a == "-",
    }
}
