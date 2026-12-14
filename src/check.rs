use crate::{
    Result,
    cancel::ProcessGroup,
    config::{Check, Execution},
    history::History,
};
use serde_json::{Value, json};
use std::{
    collections::hash_map::DefaultHasher,
    fs::{self, File},
    hash::Hasher,
    io::{self, Read},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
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
    history.cancellation().check()?;
    let id: String = history
        .db
        .query_row("SELECT hex(randomblob(16))", [], |r| r.get(0))?;
    let relative = format!("artifacts/{id}.log");
    let log = history.state.join(&relative);
    fs::create_dir_all(log.parent().ok_or("artifact path without parent")?)?;
    let file = File::create(&log)?;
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
    let status = registration.wait(&mut child)?;
    history.cancellation().check()?;
    let size = fs::metadata(&log)?.len();
    history
        .cancellation()
        .while_running(|| history.register(&id, &relative, size))?;
    Ok(Run {
        ok: status.success(),
        exit: status.code().unwrap_or(-1) as i64,
        output_id: id,
        log,
    })
}

/// A digest of what the workspace looks like right now. In a repository it
/// covers the HEAD commit, the index and the content of every modified,
/// deleted or untracked file, so that a later edit of a file that was already
/// dirty is noticed. Outside a repository the directory tree is walked
/// instead. The state directory is left out either way, so the logs and the
/// database of a session never count as a project change.
pub(crate) fn fingerprint(workspace: &Path, state: &Path) -> String {
    let mut hasher = DefaultHasher::new();
    match repository(workspace, state) {
        Some(repository) => {
            hasher.write(b"repository");
            hasher.write(&repository.fixed);
            for path in &repository.changed {
                hasher.write(path.as_os_str().as_encoded_bytes());
                entry(&repository.top.join(path), &mut hasher);
            }
        }
        None => {
            hasher.write(b"tree");
            tree(workspace, state, &mut hasher);
        }
    }
    format!("{:016x}", hasher.finish())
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

/// Walk the workspace without Git. The state directory and the metadata of
/// Git are left out, links are never followed and the order is fixed, so two
/// walks of the same tree give the same digest.
fn tree(workspace: &Path, state: &Path, hasher: &mut DefaultHasher) {
    let mut pending = vec![workspace.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            hasher.write(b"unreadable");
            continue;
        };
        let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
        paths.sort();
        for path in paths {
            if path == state || path.file_name().is_some_and(|name| name == ".git") {
                continue;
            }
            if let Ok(relative) = path.strip_prefix(workspace) {
                hasher.write(relative.as_os_str().as_encoded_bytes());
            }
            entry(&path, hasher);
            if fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_dir()) {
                pending.push(path);
            }
        }
    }
}

/// What one path contributes to a digest. A link is recorded by its own
/// target and never followed, and anything that is not a regular file or a
/// directory is recorded by its kind and never opened.
fn entry(path: &Path, hasher: &mut DefaultHasher) {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            hasher.write(b"missing");
            return;
        }
        Err(_) => {
            hasher.write(b"unreadable");
            return;
        }
    };
    let kind = meta.file_type();
    if kind.is_symlink() {
        hasher.write(b"link");
        match fs::read_link(path) {
            Ok(target) => hasher.write(target.as_os_str().as_encoded_bytes()),
            Err(_) => hasher.write(b"?"),
        }
    } else if kind.is_dir() {
        hasher.write(b"dir");
    } else if !kind.is_file() {
        hasher.write(b"special");
    } else {
        hasher.write(b"file");
        content(path, hasher);
    }
}

/// The content digest of a regular file. It streams through a fixed buffer,
/// so a large file is never held in memory, and it depends on the bytes
/// alone, never on the size or the modification time of the file.
fn content(path: &Path, hasher: &mut DefaultHasher) {
    let Ok(mut file) = File::open(path) else {
        hasher.write(b"unreadable");
        return;
    };
    let mut buffer = [0u8; 8192];
    loop {
        match file.read(&mut buffer) {
            Ok(0) => return,
            Ok(read) => hasher.write(&buffer[..read]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => {
                hasher.write(b"unreadable");
                return;
            }
        }
    }
}

/// Run one Git command in the workspace and return its output. The index is
/// not refreshed, so reading the state never competes with another writer.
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
