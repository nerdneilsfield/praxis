use crate::{
    Result,
    cancel::ProcessGroup,
    config::{Check, Execution},
    history::History,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::SystemTime,
};

/// One run of the configured check, with the log it left behind.
pub(crate) struct Run {
    ok: bool,
    exit: i64,
    output_id: String,
    log: PathBuf,
}

impl Run {
    pub(crate) fn ok(&self) -> bool {
        self.ok
    }

    /// The record of this run, kept in the history of the session.
    pub(crate) fn event(&self, round: u8) -> Value {
        json!({
            "round": round,
            "exit_code": self.exit,
            "output_id": self.output_id,
            "log": self.log.display().to_string()
        })
    }

    /// What the user is shown: the outcome, the exit code and the log.
    pub(crate) fn line(&self) -> String {
        format!(
            "check {}: exit code {}, log {}",
            if self.ok { "passed" } else { "failed" },
            self.exit,
            self.log.display()
        )
    }

    /// What the model is told when one repair round is allowed.
    pub(crate) fn feedback(&self) -> String {
        format!(
            "The project check failed before this turn: exit code {}. \
             Read its log with praxis.output.lines('{}', {{limit: 200}}) or the file {}. \
             Fix the cause, then answer.",
            self.exit,
            self.output_id,
            self.log.display()
        )
    }
}

/// Run the configured check in the workspace. The argument array is executed
/// directly, without a shell, and without the credential variable of the
/// session. Both streams go to a log in the artifacts of the state directory.
pub(crate) fn run(
    history: &History,
    check: &Check,
    options: &Execution,
    env_references: &[String],
) -> Result<Run> {
    let (id, log, status) = history.archive("log", |file| {
        let errors = file.try_clone()?;
        let mut command = Command::new(&check.command[0]);
        options.filter_env(&mut command, env_references);
        command
            .args(&check.command[1..])
            .process_group(0)
            .current_dir(&history.workspace)
            .stdin(Stdio::null())
            .stdout(Stdio::from(file))
            .stderr(Stdio::from(errors));
        let mut child = command.spawn()?;
        let registration = match ProcessGroup::new(history.cancellation(), child.id() as i32) {
            Ok(registration) => registration,
            Err(error) => {
                child.wait()?;
                return Err(error);
            }
        };
        Ok(registration.wait(&mut child)?)
    })?;
    Ok(Run {
        ok: status.success(),
        exit: i64::from(crate::runtime::exit_code(status)),
        output_id: id,
        log,
    })
}

// Only projects with a configured check need change detection.
#[derive(PartialEq)]
pub(crate) struct Changes {
    git: Vec<u8>,
    modified: BTreeMap<PathBuf, SystemTime>,
}

pub(crate) fn changes(workspace: &Path, state: &Path) -> Changes {
    let (git, paths) = match repository(workspace, state) {
        Some(repo) => (
            repo.fixed,
            repo.changed
                .into_iter()
                .map(|p| repo.top.join(p))
                .collect::<Vec<_>>(),
        ),
        None => (
            Vec::new(),
            walkdir::WalkDir::new(workspace)
                .into_iter()
                .filter_entry(|e| e.path() != state && e.file_name() != ".git")
                .filter_map(|e| e.ok())
                .filter(|e| !e.file_type().is_dir())
                .map(|e| e.into_path())
                .collect(),
        ),
    };
    let modified = paths
        .into_iter()
        .filter_map(|path| {
            let time = fs::symlink_metadata(&path).ok()?.modified().ok()?;
            Some((path, time))
        })
        .collect();
    Changes { git, modified }
}

/// What a repository contributes: the commit and the index as they are now,
/// and the paths whose content on disk differs from the index or is new.
struct Repository {
    top: PathBuf,
    fixed: Vec<u8>,
    changed: Vec<PathBuf>,
}

fn repository(workspace: &Path, state: &Path) -> Option<Repository> {
    let top = git(workspace, &["rev-parse", "--show-toplevel"])?;
    let top = PathBuf::from(String::from_utf8(top).ok()?.trim_end_matches('\n'));
    let mut scope = vec![".".to_owned()];
    if let Ok(relative) = state.strip_prefix(workspace) {
        scope.push(format!(":(exclude,literal){}", relative.display()));
    }
    let scope: Vec<&str> = scope.iter().map(String::as_str).collect();
    let mut index = vec!["ls-files", "--stage", "-z", "--full-name", "--"];
    index.extend_from_slice(&scope);
    let mut changed = vec![
        "ls-files",
        "--modified",
        "--others",
        "--deleted",
        "--exclude-standard",
        "-z",
        "--full-name",
        "--",
    ];
    changed.extend_from_slice(&scope);
    let mut fixed = git(workspace, &["rev-parse", "HEAD"]).unwrap_or_default();
    fixed.push(0);
    fixed.extend(git(workspace, &index)?);
    let changed = git(workspace, &changed)?
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .map(|path| PathBuf::from(String::from_utf8_lossy(path).into_owned()))
        .collect();
    Some(Repository {
        top,
        fixed,
        changed,
    })
}

fn git(dir: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let out = Command::new("git")
        .arg("--no-optional-locks")
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    out.status.success().then_some(out.stdout)
}
