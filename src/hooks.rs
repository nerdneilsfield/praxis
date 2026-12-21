//! Hooks: commands and Python functions the user asks Praxis to run when
//! something happens in a session. A command hook is one `[[hooks]]` entry of
//! the configuration. A Python hook is a function named after the event, in a
//! file of a hooks directory. Both get the event as JSON, and what they report
//! goes to the model as a note. A `before_execution` hook can stop the program
//! instead, and a `turn_end` hook can send the model on.
//!
//! A hook process is an ordinary child for now. Every one is prepared by
//! [`prepare`]; the Python hooks around an execution additionally run in one
//! of the session's interpreters, which the session starts as it starts them
//! for the model. A sandbox wraps those starts.
use crate::{
    Result,
    cancel::{Cancellation, ProcessGroup, set_pdeathsig},
    config::{Config, Hook, HookEvent, SessionConfig},
};
use serde_json::{Value, json};
use std::{
    io::{Read, Seek, SeekFrom, Write},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant, SystemTime},
};

/// A hook that has not ended by then is stopped.
pub(crate) const TIMEOUT: Duration = Duration::from_secs(60);

/// The Python hooks of one event. The host puts the event in `EVENT`, the
/// files in `FILES` and the result file in `RESULT` before it.
const RUNNER: &str = include_str!("python/hooks_runner.py");

/// How a hook's end reaches the session.
#[derive(Debug, Eq, PartialEq)]
pub(crate) enum Verdict {
    /// Text for the model, appended to its next input as a note.
    Note(String),
    /// The model goes on instead, and gets the reason.
    Block(String),
}

#[derive(Debug)]
struct FileStamp {
    path: PathBuf,
    modified: Option<SystemTime>,
    len: u64,
}

#[derive(Debug)]
struct DirStamp {
    dir: PathBuf,
    exists: bool,
    modified: Option<SystemTime>,
    files: Vec<FileStamp>,
}

#[derive(Debug, Default)]
struct PlanCache {
    initialized: bool,
    dirs: Vec<DirStamp>,
    files: Vec<(PathBuf, String)>,
}

/// The hooks of a session: the `[[hooks]]` of the configuration, and the
/// directories Python hooks are looked for in.
#[derive(Clone, Debug, Default)]
pub(crate) struct Hooks {
    commands: Vec<Hook>,
    python: Vec<PathBuf>,
    cache: Arc<Mutex<PlanCache>>,
}

/// The hooks to run for one event: the command hooks, and the Python files
/// that define the function of the event.
#[derive(Default)]
pub(crate) struct Plan {
    pub commands: Vec<String>,
    pub files: Vec<PathBuf>,
}

impl Plan {
    pub(crate) fn is_empty(&self) -> bool {
        self.commands.is_empty() && self.files.is_empty()
    }
}

impl Hooks {
    pub(crate) fn from_config(config: &Config) -> Self {
        // Python hooks live next to the user's configuration, and in the
        // project's `.praxis/hooks` when the project is trusted.
        let mut python = vec![
            config
                .config_path
                .parent()
                .unwrap_or(Path::new(""))
                .join("hooks"),
        ];
        if config.project_trusted {
            python.push(config.project_root.join(".praxis/hooks"));
        }
        Self {
            commands: config.hooks.clone(),
            python,
            cache: Arc::new(Mutex::new(PlanCache::default())),
        }
    }

    pub(crate) fn plan(&self, event: HookEvent) -> Plan {
        // A file counts when its text has the definition. Whether the
        // function is really there is for the interpreter to say.
        let definition = format!("def {}(", event.as_str());
        let mut cache = self.cache.lock().unwrap();
        if !cache.initialized || !dirs_fresh(&cache.dirs) {
            let (dirs, files) = scan_python_dirs(&self.python);
            cache.initialized = true;
            cache.dirs = dirs;
            cache.files = files;
        }
        let files = cache
            .files
            .iter()
            .filter(|(_, text)| text.contains(&definition))
            .map(|(path, _)| path.clone())
            .collect();
        drop(cache);
        Plan {
            commands: self
                .commands
                .iter()
                .filter(|hook| hook.event == event)
                .map(|hook| hook.command.clone())
                .collect(),
            files,
        }
    }
}

fn dirs_fresh(dirs: &[DirStamp]) -> bool {
    for stamp in dirs {
        match std::fs::metadata(&stamp.dir) {
            Err(_) if !stamp.exists => continue,
            Ok(meta) if stamp.exists => {
                let Some(modified) = stamp.modified else {
                    return false;
                };
                if meta.modified().ok() != Some(modified) {
                    return false;
                }
                for file in &stamp.files {
                    let Some(file_modified) = file.modified else {
                        return false;
                    };
                    let Ok(file_meta) = std::fs::metadata(&file.path) else {
                        return false;
                    };
                    if file_meta.modified().ok() != Some(file_modified)
                        || file_meta.len() != file.len
                    {
                        return false;
                    }
                }
            }
            _ => return false,
        }
    }
    true
}

fn scan_python_dirs(dirs: &[PathBuf]) -> (Vec<DirStamp>, Vec<(PathBuf, String)>) {
    let mut stamps = Vec::with_capacity(dirs.len());
    let mut files = Vec::new();
    for dir in dirs {
        let Ok(dir_meta) = std::fs::metadata(dir) else {
            stamps.push(DirStamp {
                dir: dir.clone(),
                exists: false,
                modified: None,
                files: Vec::new(),
            });
            continue;
        };
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(error) => {
                tracing::warn!(
                    dir = %dir.display(),
                    error = %error,
                    "failed to read Python hooks directory"
                );
                stamps.push(DirStamp {
                    dir: dir.clone(),
                    exists: true,
                    modified: None,
                    files: Vec::new(),
                });
                continue;
            }
        };
        let mut dir_files = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|extension| extension == "py") {
                let meta = std::fs::metadata(&path).ok();
                dir_files.push(FileStamp {
                    modified: meta.as_ref().and_then(|m| m.modified().ok()),
                    len: meta.as_ref().map_or(0, std::fs::Metadata::len),
                    path: path.clone(),
                });
                match std::fs::read_to_string(&path) {
                    Ok(text) => files.push((path, text)),
                    Err(error) => {
                        tracing::warn!(
                            hook = %path.display(),
                            error = %error,
                            "failed to read Python hook file"
                        );
                    }
                }
            }
        }
        stamps.push(DirStamp {
            dir: dir.clone(),
            exists: true,
            modified: dir_meta.modified().ok(),
            files: dir_files,
        });
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    (stamps, files)
}

/// Prepare a hook process: in the session's sandbox and workspace, with the
/// environment of a program of the model, and in a process group of its
/// own, so that stopping the hook stops what it started. `artifacts` is the
/// output archive the sandbox keeps writable.
fn prepare(
    program: &str,
    workspace: &Path,
    artifacts: &Path,
    config: &SessionConfig,
) -> Result<Command> {
    let mut process = crate::sandbox::command(&config.sandbox, workspace, artifacts, program)?;
    process.current_dir(workspace).process_group(0);
    config
        .execution
        .filter_env(&mut process, &config.env_references());
    set_pdeathsig(&mut process);
    Ok(process)
}

/// A command hook: `[execution].shell -c COMMAND`, with the event to read on
/// its standard input.
pub(crate) fn command(
    hook: &str,
    workspace: &Path,
    artifacts: &Path,
    config: &SessionConfig,
) -> Result<Command> {
    let mut process = prepare(&config.execution.shell, workspace, artifacts, config)?;
    process.args(["-c", hook]);
    Ok(process)
}

/// A `python3` that reads its program from standard input, for Python hooks
/// that run outside an execution.
pub(crate) fn python(
    workspace: &Path,
    artifacts: &Path,
    config: &SessionConfig,
) -> Result<Command> {
    let mut process = prepare("python3", workspace, artifacts, config)?;
    process.arg("-");
    Ok(process)
}

/// What a hook process ended with. `code` is `None` when it was stopped
/// before it ended.
pub(crate) struct Output {
    pub stdout: String,
    pub stderr: String,
    pub code: Option<i64>,
}

/// Run one process with `input` on its standard input, and wait for it for
/// at most `timeout`. Cancelling the turn stops it.
pub(crate) fn run(
    mut process: Command,
    input: &str,
    cancellation: &Cancellation,
    limit: usize,
    timeout: Duration,
) -> Result<Output> {
    // Output goes to files, not pipes: a hook that leaves a process behind
    // would otherwise keep the pipes open for good.
    let stdout = tempfile::tempfile()?;
    let stderr = tempfile::tempfile()?;
    process
        .stdin(Stdio::piped())
        .stdout(Stdio::from(stdout.try_clone()?))
        .stderr(Stdio::from(stderr.try_clone()?));
    let mut child = process.spawn()?;
    let group = ProcessGroup::new(cancellation, child.id() as i32)?;
    let mut stdin = child.stdin.take().ok_or("hook stdin unavailable")?;
    let input = input.to_owned();
    // The hook may exit without reading all of it.
    thread::spawn(move || {
        let _ = stdin.write_all(input.as_bytes());
    });
    const POLL_BACKOFF_MS: [u64; 3] = [2, 5, 20];
    let mut idle_step = 0usize;
    let deadline = Instant::now() + timeout;
    let code = loop {
        if let Some(code) = group.observe_exit(&child)? {
            break Some(code);
        }
        let wait = Duration::from_millis(POLL_BACKOFF_MS[idle_step]);
        idle_step = (idle_step + 1).min(POLL_BACKOFF_MS.len() - 1);
        if cancellation.wait(wait) || Instant::now() >= deadline {
            break None;
        }
    };
    // Reaps the hook and kills anything it left in its group.
    group.stop(child)?;
    Ok(Output {
        stdout: read(stdout, limit)?,
        stderr: read(stderr, limit)?,
        code,
    })
}

/// The last `limit` bytes of the file as text: a summary usually comes last.
fn read(mut file: std::fs::File, limit: usize) -> Result<String> {
    let start = file.seek(SeekFrom::End(0))?.saturating_sub(limit as u64);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    file.take(limit as u64).read_to_end(&mut bytes)?;
    let text = String::from_utf8_lossy(&bytes);
    Ok(if start > 0 {
        format!("[truncated]\n{text}")
    } else {
        text.into_owned()
    })
}

/// The text of a stream that is not blank.
fn text(stream: &str) -> Option<String> {
    (!stream.trim().is_empty()).then(|| stream.trim().to_owned())
}

impl Output {
    /// What the session makes of how the command hook ended. Nothing, when
    /// it ended well and printed nothing.
    fn verdict(self, event: HookEvent, hook: &str) -> Option<Verdict> {
        let said = |text: String| {
            Verdict::Note(format!(
                "Hook `{hook}` ({}) says:\n{}",
                event.as_str(),
                text.trim_end()
            ))
        };
        match self.code {
            Some(0) if self.stdout.trim().is_empty() => None,
            Some(0) => Some(said(self.stdout)),
            // Exit code 2 stops what was about to happen: the program, or
            // the end of the turn. After an execution it is feedback.
            Some(2) => {
                let reason =
                    text(&self.stderr).unwrap_or_else(|| format!("blocked by hook `{hook}`"));
                Some(if event == HookEvent::AfterExecution {
                    said(reason)
                } else {
                    Verdict::Block(reason)
                })
            }
            Some(code) => {
                tracing::warn!(
                    event = %event.as_str(),
                    hook = %hook,
                    exit_code = code,
                    "hook exited with non-zero status"
                );
                Some(match text(&self.stderr).or_else(|| text(&self.stdout)) {
                    Some(detail) => Verdict::Note(format!(
                        "Hook `{hook}` ({}) failed with exit code {code}:\n{detail}",
                        event.as_str()
                    )),
                    None => Verdict::Note(format!(
                        "Hook `{hook}` ({}) failed with exit code {code}.",
                        event.as_str()
                    )),
                })
            }
            None => {
                tracing::warn!(
                    event = %event.as_str(),
                    hook = %hook,
                    timeout_secs = TIMEOUT.as_secs(),
                    "hook timed out or was stopped"
                );
                Some(Verdict::Note(format!(
                    "Hook `{hook}` ({}) did not end within {} seconds and was stopped.",
                    event.as_str(),
                    TIMEOUT.as_secs()
                )))
            }
        }
    }
}

/// Run one command hook and return what the session makes of how it ended.
pub(crate) fn run_command(
    process: Result<Command>,
    event: HookEvent,
    hook: &str,
    payload: &Value,
    cancellation: &Cancellation,
    limit: usize,
) -> Option<Verdict> {
    let failed = |error: String| {
        Some(Verdict::Note(format!(
            "Hook `{hook}` ({}) could not run: {error}",
            event.as_str()
        )))
    };
    match process
        .and_then(|process| run(process, &payload.to_string(), cancellation, limit, TIMEOUT))
    {
        Ok(output) => output.verdict(event, hook),
        Err(error) => {
            tracing::warn!(
                event = %event.as_str(),
                hook = %hook,
                error = %error,
                "command hook execution failed"
            );
            failed(error.to_string())
        }
    }
}

/// What one Python hook returned.
#[derive(serde::Deserialize)]
struct Entry {
    file: PathBuf,
    #[serde(default)]
    value: Value,
    #[serde(default)]
    error: Option<String>,
}

/// The program that runs the Python hooks of one event in a `python3` of
/// their own. It calls the function of the event in every file and writes
/// what each returned to `result`, as JSON.
pub(crate) fn python_program(event: &Value, files: &[PathBuf], result: &Path) -> String {
    // A JSON array of strings and a JSON string are Python literals. The
    // event is not (`false`, `null`), so it travels as text.
    format!(
        "import json\nEVENT = json.loads({})\nFILES = {}\nRESULT = {}\n{RUNNER}",
        json!(event.to_string()),
        json!(files),
        json!(result.display().to_string())
    )
}

/// The verdicts of the Python hooks of one event, from what their `python3`
/// ended with: whether it was stopped, what it printed, and the file it was
/// to write its result to. A hook of the workspace is named by its path
/// there.
pub(crate) fn python_verdicts(
    event: HookEvent,
    workspace: &Path,
    stopped: bool,
    log: &str,
    result: &Path,
) -> Vec<Verdict> {
    let entries: std::result::Result<Vec<Entry>, String> = if stopped {
        tracing::warn!(
            event = %event.as_str(),
            timeout_secs = TIMEOUT.as_secs(),
            "Python hooks timed out or were stopped"
        );
        Err("they did not end in time and were stopped".into())
    } else {
        std::fs::read_to_string(result)
            .map_err(|error| error.to_string())
            .and_then(|text| serde_json::from_str(&text).map_err(|error| error.to_string()))
            .inspect_err(|error| {
                tracing::warn!(
                    event = %event.as_str(),
                    result = %result.display(),
                    error = %error,
                    "failed to read or parse Python hook result"
                );
            })
    };
    let mut verdicts = Vec::new();
    match entries {
        Ok(entries) => {
            for entry in entries {
                let file = entry
                    .file
                    .strip_prefix(workspace)
                    .unwrap_or(&entry.file)
                    .display()
                    .to_string();
                let said = |text: &str| {
                    Verdict::Note(format!(
                        "Hook `{file}` ({}) says:\n{}",
                        event.as_str(),
                        text.trim_end()
                    ))
                };
                let Entry { value, error, .. } = entry;
                match (error, value) {
                    (Some(error), _) => {
                        tracing::warn!(
                            event = %event.as_str(),
                            hook = %file,
                            error = %error.trim_end(),
                            "Python hook raised error"
                        );
                        verdicts.push(Verdict::Note(format!(
                            "Hook `{file}` ({}) raised:\n{}",
                            event.as_str(),
                            error.trim_end()
                        )));
                    }
                    (None, Value::String(text)) => verdicts.push(said(&text)),
                    // `{"block": reason}` stops what was about to happen. After
                    // an execution it is feedback.
                    (None, value @ Value::Object(_)) if value["block"].is_string() => {
                        let reason = value["block"].as_str().unwrap_or_default();
                        if event == HookEvent::AfterExecution {
                            verdicts.push(said(reason));
                        } else {
                            verdicts.push(Verdict::Block(format!(
                                "blocked by hook `{file}`: {reason}"
                            )));
                        }
                    }
                    (None, Value::Null) => {}
                    (None, value) => {
                        tracing::warn!(
                            event = %event.as_str(),
                            hook = %file,
                            "Python hook returned unexpected value type"
                        );
                        verdicts.push(Verdict::Note(format!(
                            "Hook `{file}` ({}) returned {value}, expected a string or {{\"block\": reason}}.",
                            event.as_str()
                        )));
                    }
                }
            }
        }
        Err(why) => verdicts.push(Verdict::Note(match text(log) {
            Some(log) => format!(
                "The Python hooks ({}) could not report: {why}. Interpreter output:\n{log}",
                event.as_str()
            ),
            None => format!(
                "The Python hooks ({}) could not report: {why}.",
                event.as_str()
            ),
        })),
    }
    verdicts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn verdict(
        event: HookEvent,
        hook: &str,
        code: Option<i64>,
        stdout: &str,
        stderr: &str,
    ) -> Option<Verdict> {
        Output {
            stdout: stdout.into(),
            stderr: stderr.into(),
            code,
        }
        .verdict(event, hook)
    }

    #[test]
    fn exit_code_2_stops_what_was_about_to_happen_and_is_feedback_after_an_execution() {
        use HookEvent::{AfterExecution, BeforeExecution, TurnEnd};
        assert_eq!(verdict(BeforeExecution, "ok", Some(0), "", ""), None);
        assert_eq!(
            verdict(BeforeExecution, "notes", Some(0), "checked\n", ""),
            Some(Verdict::Note(
                "Hook `notes` (before_execution) says:\nchecked".into()
            ))
        );
        assert_eq!(
            verdict(BeforeExecution, "guard", Some(2), "", "not here\n"),
            Some(Verdict::Block("not here".into()))
        );
        assert_eq!(
            verdict(BeforeExecution, "mute", Some(2), "", ""),
            Some(Verdict::Block("blocked by hook `mute`".into()))
        );
        assert_eq!(
            verdict(TurnEnd, "finish", Some(2), "", "tests fail"),
            Some(Verdict::Block("tests fail".into()))
        );
        assert_eq!(
            verdict(AfterExecution, "late", Some(2), "", "watch out"),
            Some(Verdict::Note(
                "Hook `late` (after_execution) says:\nwatch out".into()
            ))
        );
        assert_eq!(
            verdict(BeforeExecution, "broken", Some(1), "partial", "boom"),
            Some(Verdict::Note(
                "Hook `broken` (before_execution) failed with exit code 1:\nboom".into()
            ))
        );
        assert_eq!(
            verdict(BeforeExecution, "hang", None, "", ""),
            Some(Verdict::Note(
                "Hook `hang` (before_execution) did not end within 60 seconds and was stopped."
                    .into()
            ))
        );
    }
}
