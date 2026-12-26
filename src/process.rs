use crate::{
    Result,
    cancel::{ProcessGroup, kill_group, set_pdeathsig},
    config::{Execution, Sandbox},
    history::{History, ProcessEmitter},
    runtime::call_error,
    runtime::exit_code,
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    os::unix::process::CommandExt,
    path::PathBuf,
    process::{Child, Stdio},
    sync::{Arc, Condvar, Mutex},
    thread::{self, JoinHandle},
    time::Duration,
};

const DEFAULT_READ_BYTES: usize = 8192;
const MAX_READ_BYTES: usize = 64 * 1024;
const WATCH_POLL: Duration = Duration::from_millis(100);

pub(crate) struct Registry {
    inner: Arc<Inner>,
    watcher: Mutex<Option<JoinHandle<()>>>,
}

struct Inner {
    state: Mutex<State>,
    wake: Condvar,
    emitter: ProcessEmitter,
}

struct State {
    tasks: HashMap<String, Task>,
    watcher_active: bool,
}

struct Task {
    child: Option<Child>,
    group: Option<ProcessGroup>,
    output_id: String,
    turn_id: String,
    log: PathBuf,
    exit_code: Option<i64>,
    exited_recorded: bool,
}

struct ExitNotice {
    turn_id: String,
    output_id: String,
    log: PathBuf,
    exit_code: i64,
}

impl Registry {
    pub(crate) fn new(emitter: ProcessEmitter) -> Self {
        Self {
            inner: Arc::new(Inner {
                state: Mutex::new(State {
                    tasks: HashMap::new(),
                    watcher_active: false,
                }),
                wake: Condvar::new(),
                emitter,
            }),
            watcher: Mutex::new(None),
        }
    }

    pub(crate) fn start(
        &self,
        history: &History,
        options: &Execution,
        sandbox: &Sandbox,
        env_references: &[String],
        args: &[Value],
    ) -> Result<Value> {
        let Some(script) = args.first().and_then(Value::as_str) else {
            return call_error("process.start requires a command string");
        };
        let turn_id = history.turn_id().to_owned();
        let started_at = crate::schedule::now_millis();
        let spawn = |stdout: File| {
            let stderr = stdout.try_clone()?;
            let mut command = crate::sandbox::command(
                sandbox,
                &history.workspace,
                &history.state.join("artifacts"),
                &options.shell,
            )?;
            options.filter_env(&mut command, env_references);
            command.process_group(0);
            set_pdeathsig(&mut command);
            let mut child = command
                .arg("-c")
                .arg(script)
                .current_dir(&history.workspace)
                .stdin(Stdio::null())
                .stdout(Stdio::from(stdout))
                .stderr(Stdio::from(stderr))
                .spawn()?;
            let group = match ProcessGroup::new(history.cancellation(), child.id() as i32) {
                Ok(group) => group,
                Err(error) => {
                    kill_group(child.id() as i32);
                    let _ = child.wait();
                    return Err(error);
                }
            };
            Ok((child, group))
        };
        let (output_id, log, (child, group)) =
            history.archive_with_cleanup("log", spawn, |(child, group)| {
                let _ = group.stop(child);
            })?;
        if let Err(error) = self.inner.emitter.emit(
            &turn_id,
            "process_started",
            &json!({
                "id": output_id,
                "command": script,
                "started_at": started_at,
            }),
            None,
        ) {
            let _ = group.stop(child);
            return Err(error);
        }
        let mut state = self.inner.state.lock().unwrap();
        state.tasks.insert(
            output_id.clone(),
            Task {
                child: Some(child),
                group: Some(group),
                output_id: output_id.clone(),
                turn_id,
                log,
                exit_code: None,
                exited_recorded: false,
            },
        );
        self.ensure_watcher(&mut state);
        Ok(json!({"taskId": output_id, "outputId": output_id}))
    }

    pub(crate) fn read(&self, history: &History, args: &[Value]) -> Result<Value> {
        let task_id = task_id(args)?;
        let options = args.get(1).and_then(Value::as_object);
        let offset = options
            .and_then(|options| options.get("offset"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let limit = options
            .and_then(|options| options.get("limit"))
            .and_then(Value::as_u64)
            .unwrap_or(DEFAULT_READ_BYTES as u64);
        if limit == 0 {
            return call_error("process.read limit must be positive");
        }
        let capped = limit > MAX_READ_BYTES as u64;
        let limit = usize::try_from(limit.min(MAX_READ_BYTES as u64))?;
        let (result, log_path, size, exited) = {
            let mut state = self.inner.state.lock().unwrap();
            let Some(task) = state.tasks.get_mut(task_id) else {
                return call_error(format!("unknown process task {task_id}"));
            };
            task.observe_exit()?;
            let exited = task.take_exit_notice();
            let mut file = File::open(&task.log)?;
            let size = file.metadata()?.len();
            file.seek(SeekFrom::Start(offset))?;
            let mut bytes = Vec::new();
            let available = size.saturating_sub(offset);
            file.take(available.min(limit.max(4) as u64))
                .read_to_end(&mut bytes)?;
            let finished = task.exit_code.is_some() && bytes.len() as u64 == available;
            let bytes = output_chunk(&bytes, limit, finished);
            let next_offset = offset + bytes.len() as u64;
            let exit_code = task.exit_code;
            let result = json!({
                "text": String::from_utf8_lossy(bytes),
                "nextOffset": next_offset,
                "eof": next_offset >= size,
                "exitCode": exit_code,
                "running": exit_code.is_none(),
                "capped": capped
            });
            (result, task.output_id.clone(), size, exited)
        };
        history.update_artifact_size(&log_path, size)?;
        if let Some(notice) = exited {
            self.emit_exit(notice)?;
        }
        Ok(result)
    }

    /// Whether the task's leader is still running, so its log may grow.
    pub(crate) fn writing(&self, id: &str) -> bool {
        let (writing, exited) = {
            let mut state = self.inner.state.lock().unwrap();
            let Some(task) = state.tasks.get_mut(id) else {
                return false;
            };
            let ok = task.observe_exit().is_ok();
            let exited = task.take_exit_notice();
            (ok && task.exit_code.is_none(), exited)
        };
        if let Some(notice) = exited {
            let _ = self.emit_exit(notice);
        }
        writing
    }

    pub(crate) fn stop(&self, history: &History, args: &[Value]) -> Result<Value> {
        let task_id = task_id(args)?;
        let (output_id, log, exit_code, exited) = {
            let mut state = self.inner.state.lock().unwrap();
            let Some(task) = state.tasks.get_mut(task_id) else {
                return call_error(format!("unknown process task {task_id}"));
            };
            task.finish()?;
            let exited = task.take_exit_notice();
            (
                task.output_id.clone(),
                task.log.clone(),
                task.exit_code.unwrap_or(-1),
                exited,
            )
        };
        let size = fs::metadata(&log)?.len();
        history.update_artifact_size(&output_id, size)?;
        if let Some(notice) = exited {
            self.emit_exit(notice)?;
        }
        Ok(json!({
            "taskId": output_id,
            "outputId": output_id,
            "exitCode": exit_code
        }))
    }

    pub(crate) fn cleanup(&self) -> Result<()> {
        let (exited, mut first_error) = {
            let mut state = self.inner.state.lock().unwrap();
            let mut first_error = None;
            let mut exited = Vec::new();
            for task in state.tasks.values_mut() {
                if let Err(error) = task.finish()
                    && first_error.is_none()
                {
                    first_error = Some(error);
                }
                if let Some(notice) = task.take_exit_notice() {
                    exited.push(notice);
                }
            }
            self.inner.wake.notify_all();
            (exited, first_error)
        };
        if let Some(handle) = self.watcher.lock().unwrap().take() {
            let _ = handle.join();
        }
        for notice in exited {
            if let Err(error) = self.emit_exit(notice)
                && first_error.is_none()
            {
                first_error = Some(error);
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn emit_exit(&self, notice: ExitNotice) -> Result<()> {
        emit_exit(&self.inner.emitter, notice)
    }

    fn ensure_watcher(&self, state: &mut State) {
        if state.watcher_active {
            return;
        }
        if let Some(handle) = self.watcher.lock().unwrap().take() {
            let _ = handle.join();
        }
        state.watcher_active = true;
        let inner = Arc::clone(&self.inner);
        let handle = thread::spawn(move || watch_processes(inner));
        *self.watcher.lock().unwrap() = Some(handle);
    }
}

impl Drop for Registry {
    fn drop(&mut self) {
        let _ = self.cleanup();
    }
}

fn watch_processes(inner: Arc<Inner>) {
    loop {
        let exited = {
            let mut state = inner.state.lock().unwrap();
            let mut exited = Vec::new();
            for task in state.tasks.values_mut() {
                if !task.exited_recorded {
                    let _ = task.observe_exit();
                    if let Some(notice) = task.take_exit_notice() {
                        exited.push(notice);
                    }
                }
            }
            if !state.tasks.values().any(|task| !task.exited_recorded) {
                state.watcher_active = false;
                drop(state);
                for notice in exited {
                    let _ = emit_exit(&inner.emitter, notice);
                }
                return;
            }
            exited
        };
        for notice in exited {
            let _ = emit_exit(&inner.emitter, notice);
        }
        let state = inner.state.lock().unwrap();
        if !state.tasks.values().any(|task| !task.exited_recorded) {
            continue;
        }
        let _ = inner.wake.wait_timeout(state, WATCH_POLL);
    }
}

fn emit_exit(emitter: &ProcessEmitter, notice: ExitNotice) -> Result<()> {
    emitter.emit(
        &notice.turn_id,
        "process_exited",
        &json!({
            "id": notice.output_id,
            "exitCode": notice.exit_code,
            "ended_at": crate::schedule::now_millis(),
        }),
        Some((&notice.output_id, &notice.log)),
    )
}

impl Task {
    /// Record the leader's exit. The group is left alone until the task is
    /// stopped or the turn ends, so processes it started keep running.
    fn observe_exit(&mut self) -> Result<()> {
        if self.exit_code.is_none()
            && let (Some(child), Some(group)) = (&self.child, &self.group)
        {
            self.exit_code = group.observe_exit(child)?;
        }
        Ok(())
    }

    fn finish(&mut self) -> Result<()> {
        let (Some(child), Some(group)) = (self.child.take(), self.group.take()) else {
            return Ok(());
        };
        let status = group.stop(child)?;
        self.exit_code
            .get_or_insert_with(|| status.map_or(-1, |status| i64::from(exit_code(status))));
        Ok(())
    }

    fn take_exit_notice(&mut self) -> Option<ExitNotice> {
        let exit_code = self.exit_code?;
        if self.exited_recorded {
            return None;
        }
        self.exited_recorded = true;
        Some(ExitNotice {
            turn_id: self.turn_id.clone(),
            output_id: self.output_id.clone(),
            log: self.log.clone(),
            exit_code,
        })
    }
}

fn task_id(args: &[Value]) -> Result<&str> {
    let Some(id) = args
        .first()
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
    else {
        return call_error("process task id must be a non-empty string");
    };
    Ok(id)
}

pub(crate) fn output_chunk(bytes: &[u8], limit: usize, finished: bool) -> &[u8] {
    let end = limit.min(bytes.len());
    if finished && end == bytes.len() {
        return bytes;
    }
    // Inspect only the last possible code point, even after invalid bytes.
    let start = bytes[..end].iter().rposition(|b| b & 0xc0 != 0x80);
    if let Some(start) = start
        && let Err(error) = std::str::from_utf8(&bytes[start..end])
        && error.error_len().is_none()
    {
        if start > 0 {
            return &bytes[..start];
        }
        // A small limit must still allow one complete character.
        let width = bytes[0].leading_ones() as usize;
        if bytes.len() >= width {
            return bytes
                .get(..width)
                .filter(|b| std::str::from_utf8(b).is_ok())
                .unwrap_or(&bytes[..1]);
        }
        return if finished { bytes } else { &[] };
    }
    &bytes[..end]
}

#[test]
fn output_chunks_preserve_utf8_and_advance_by_consumed_bytes() {
    let bytes = "中文".as_bytes();
    let first = output_chunk(&bytes[..4], 2, false);
    assert_eq!(first, "中".as_bytes());
    assert_eq!(
        output_chunk(&bytes[first.len()..], 2, true),
        "文".as_bytes()
    );
    assert_eq!(output_chunk(bytes, 5, false), first);
    assert!(output_chunk(&bytes[..2], 2, false).is_empty());
    assert_eq!(output_chunk(&bytes[..2], 2, true), &bytes[..2]);
}
