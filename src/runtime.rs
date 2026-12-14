use crate::{
    Result,
    agent::Delegation,
    cancel::ProcessGroup,
    config::Execution,
    history::{History, text_of},
    mcp::Mcp,
    skills::Skills,
};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::{BufRead, BufReader, BufWriter, Write},
    os::unix::process::{CommandExt, ExitStatusExt},
    process::{Child, ChildStdin, Command, ExitStatus, Stdio},
    time::Instant,
};
use std::{sync::mpsc, thread, time::Duration};

mod workspace;

struct Worker<'a> {
    history: &'a History,
    options: &'a Execution,
    env_references: &'a [String],
    group: i32,
    cancellation: &'a crate::cancel::Cancellation,
    mcp: &'a mut Mcp,
    skills: &'a Skills,
    deadline: Instant,
    delegation: Option<&'a Delegation>,
}

pub(crate) enum ExecutionResult {
    Returned(Value),
    Threw(Value),
}

#[derive(Debug)]
struct CallError(String);

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CallError {}

pub(crate) fn call_error<T>(message: impl Into<String>) -> Result<T> {
    Err(Box::new(CallError(message.into())))
}

pub(crate) fn exit_code(status: ExitStatus) -> i32 {
    status
        .code()
        .or_else(|| status.signal().map(|signal| 128 + signal))
        .unwrap_or(-1)
}

fn command(program: &str, options: &Execution, env_references: &[String]) -> Command {
    let mut cmd = Command::new(program);
    options.filter_env(&mut cmd, env_references);
    cmd
}

fn pre_execute(
    workspace: &std::path::Path,
    cancellation: &crate::cancel::Cancellation,
    code: &str,
    options: &Execution,
    env_references: &[String],
    deadline: Instant,
) -> Result<()> {
    let Some((program, args)) = options.pre_execute.split_first() else {
        return Ok(());
    };
    cancellation.check()?;
    let mut command = Command::new(program);
    options.filter_env(&mut command, env_references);
    let mut child = command
        .args(args)
        .process_group(0)
        .current_dir(workspace)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let group = child.id() as i32;
    let registration = match ProcessGroup::new(cancellation, group) {
        Ok(registration) => registration,
        Err(error) => {
            drop(child.stdin.take());
            child.wait()?;
            return Err(error);
        }
    };
    let mut stdin = child.stdin.take().ok_or("pre_execute stdin unavailable")?;
    let code = code.as_bytes().to_vec();
    let writer = thread::spawn(move || stdin.write_all(&code));
    let outcome = loop {
        if cancellation.is_cancelled() {
            break None;
        }
        match registration.observe_exit(&child) {
            Ok(Some(_)) => break Some(true),
            Ok(None) => {}
            Err(error) => {
                registration.stop(&mut child)?;
                let _ = writer.join();
                return Err(error.into());
            }
        }
        if Instant::now() >= deadline {
            break Some(false);
        }
        thread::sleep(Duration::from_millis(5));
    };
    let status = registration.stop(&mut child);
    let _ = writer.join();
    cancellation.check()?;
    if outcome.is_none() {
        return Err("turn cancelled".into());
    }
    if outcome == Some(false) {
        return Err(format!(
            "execute timeout after {} ms in pre_execute hook",
            options.timeout_ms
        )
        .into());
    }
    let status = status?;
    if status.success() {
        return Ok(());
    }
    Err(format!(
        "pre_execute hook rejected execution with exit code {}",
        exit_code(status)
    )
    .into())
}

pub(crate) fn execute(
    history: &History,
    code: &str,
    options: &Execution,
    env_references: &[String],
    mcp: &mut Mcp,
    skills: &Skills,
    delegation: Option<&Delegation>,
) -> Result<ExecutionResult> {
    let requested_deadline = Instant::now()
        .checked_add(Duration::from_millis(options.timeout_ms))
        .ok_or("execute timeout is too large")?;
    let (cancellation, deadline) = history
        .cancellation()
        .follow_with_deadline(requested_deadline);
    cancellation.check()?;
    mcp.set_env_references(env_references);
    pre_execute(
        &history.workspace,
        &cancellation,
        code,
        options,
        env_references,
        deadline,
    )?;
    let timeout = deadline.saturating_duration_since(Instant::now());
    if timeout.is_zero() {
        return Err(format!("execute timeout after {} ms", options.timeout_ms).into());
    }
    let mut child = command(&options.bun, options, env_references)
        .args(["--no-env-file", "-e", include_str!("../runtime/worker.mjs")])
        .process_group(0)
        .current_dir(&history.workspace)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let group = child.id() as i32;
    let registration = match ProcessGroup::new(&cancellation, group) {
        Ok(registration) => registration,
        Err(error) => {
            child.wait()?;
            return Err(error);
        }
    };
    let (stop, rx) = mpsc::channel();
    let watcher_cancellation = cancellation.clone();
    // Keep the group leader unreaped until the deadline watcher has stopped.
    let watcher = thread::spawn(move || {
        if rx.recv_timeout(timeout) == Err(mpsc::RecvTimeoutError::Timeout) {
            watcher_cancellation.cancel();
            unsafe {
                libc::killpg(group, libc::SIGKILL);
            }
            true
        } else {
            false
        }
    });
    let mut worker = Worker {
        history,
        options,
        env_references,
        group,
        cancellation: &cancellation,
        mcp,
        skills,
        deadline,
        delegation,
    };
    let outcome = converse(&mut worker, code, &mut child);
    let _ = stop.send(());
    let expired = watcher.join().unwrap();
    if outcome.is_err() && !expired {
        registration.kill();
    }
    registration.wait(&mut child)?;
    if expired {
        return Err(format!("execute timeout after {} ms", options.timeout_ms).into());
    }
    cancellation.check()?;
    match outcome? {
        ExecutionResult::Returned(value) => Ok(ExecutionResult::Returned(bounded(
            history,
            value,
            options.result_bytes,
            false,
            &cancellation,
        )?)),
        ExecutionResult::Threw(error) => Ok(ExecutionResult::Threw(bounded(
            history,
            error,
            options.result_bytes,
            true,
            &cancellation,
        )?)),
    }
}

fn bounded(
    history: &History,
    value: Value,
    limit: usize,
    javascript_error: bool,
    cancellation: &crate::cancel::Cancellation,
) -> Result<Value> {
    let full = value.to_string();
    if full.len() <= limit {
        return Ok(value);
    }
    let id = cancellation.while_running(|| store(history, &full))?;
    let mut summary = json!({"outputId":id,"preview":"","truncated":true});
    if javascript_error {
        summary["error"] = Value::String("javascript".into());
    }
    let mut remaining = limit.saturating_sub(summary.to_string().len());
    let mut preview = String::new();
    for ch in full.chars() {
        // The serialized JSON has already escaped control characters.
        let cost = ch.len_utf8() + usize::from(matches!(ch, '"' | '\\'));
        if cost > remaining {
            break;
        }
        remaining -= cost;
        preview.push(ch);
    }
    summary["preview"] = Value::String(preview);
    Ok(summary)
}

fn store(history: &History, full: &str) -> Result<String> {
    let id: String = history
        .db
        .query_row("SELECT hex(randomblob(16))", [], |r| r.get(0))?;
    let path = format!("artifacts/{id}.json");
    fs::create_dir_all(history.state.join("artifacts"))?;
    fs::write(history.state.join(&path), full)?;
    history.register(&id, &path, full.len() as u64)?;
    Ok(id)
}

fn converse(worker: &mut Worker, code: &str, child: &mut Child) -> Result<ExecutionResult> {
    let mut input = BufWriter::new(child.stdin.take().ok_or("worker stdin unavailable")?);
    let mut output = BufReader::new(child.stdout.take().ok_or("worker stdout unavailable")?);
    send(&mut input, &json!({"type": "run", "code": code}))?;
    let mut line = String::new();
    loop {
        line.clear();
        if output.read_line(&mut line)? == 0 {
            return Err("worker exited before done".into());
        }
        let message: Value = serde_json::from_str(&line)?;
        match message["type"].as_str() {
            Some("call") => {
                let id = message["id"].clone();
                match dispatch(worker, &message) {
                    Ok(value) => {
                        send(
                            &mut input,
                            &json!({"type": "result", "id": id, "value": value}),
                        )?;
                    }
                    Err(error) => {
                        send(
                            &mut input,
                            &json!({"type": "result", "id": id, "error": error.to_string()}),
                        )?;
                        if error.downcast_ref::<CallError>().is_none() {
                            return Err(error);
                        }
                    }
                }
            }
            Some("done") => {
                return Ok(ExecutionResult::Returned(
                    message.get("value").cloned().unwrap_or(Value::Null),
                ));
            }
            Some("throw") => {
                let error = message
                    .get("error")
                    .and_then(Value::as_object)
                    .ok_or("worker throw without error details")?;
                let name = error
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or("worker throw without error name")?;
                let message = error
                    .get("message")
                    .and_then(Value::as_str)
                    .ok_or("worker throw without error message")?;
                return Ok(ExecutionResult::Threw(json!({
                    "error": {
                        "type": "javascript",
                        "name": name,
                        "message": message
                    }
                })));
            }
            Some("error") => {
                let reason = message["message"].as_str().unwrap_or("unknown error");
                return Err(format!("worker error: {reason}").into());
            }
            other => return Err(format!("unexpected worker message type {other:?}").into()),
        }
    }
}

fn send(input: &mut BufWriter<ChildStdin>, message: &Value) -> Result<()> {
    serde_json::to_writer(&mut *input, message)?;
    input.write_all(b"\n")?;
    input.flush()?;
    Ok(())
}

fn dispatch(worker: &mut Worker, call: &Value) -> Result<Value> {
    worker.cancellation.check()?;
    let Some(method) = call["method"].as_str() else {
        return call_error("call without method");
    };
    let Some(args) = call["args"].as_array() else {
        return call_error("call without args");
    };
    match method {
        "shell" => shell(worker, args),
        "output.lines" => output_lines(worker.history, worker.cancellation, args),
        "history.read" => history_read(worker.history, worker.cancellation, args),
        "agent.delegate" => {
            let Some(prompt) = args.first().and_then(Value::as_str) else {
                return call_error("agent.delegate requires a prompt");
            };
            let Some(delegation) = worker.delegation else {
                return call_error("nested delegation is not allowed");
            };
            call_result(
                worker,
                delegation
                    .run(prompt, worker.cancellation)
                    .map(Value::String),
            )
        }
        "skills.list" => Ok(worker.skills.list()),
        "skills.read" => {
            let Some(name) = args.first().and_then(Value::as_str) else {
                return call_error("skills.read requires a skill name");
            };
            call_result(worker, worker.skills.read(name))
        }
        "mcp.servers" => Ok(worker.mcp.servers()),
        "mcp.tools" => {
            let Some(server) = args.first().and_then(Value::as_str) else {
                return call_error("mcp.tools requires a server name");
            };
            let cancellation = worker.cancellation.clone();
            let result = worker.mcp.tools(server, &cancellation, worker.deadline);
            call_result(worker, result)
        }
        "mcp.call" => {
            let Some(server) = args.first().and_then(Value::as_str) else {
                return call_error("mcp.call requires a server name");
            };
            let Some(tool) = args.get(1).and_then(Value::as_str) else {
                return call_error("mcp.call requires a tool name");
            };
            let arguments = args.get(2).unwrap_or(&Value::Null);
            let cancellation = worker.cancellation.clone();
            let result = worker
                .mcp
                .call(server, tool, arguments, &cancellation, worker.deadline);
            call_result(worker, result)
        }
        "fs.read" => workspace::read(worker, args),
        "fs.write" => workspace::write(worker, args),
        "fs.patch" => workspace::patch(worker, args),
        "search.text" => workspace::search_text(worker, args),
        "search.files" => workspace::search_files(worker, args),
        "git.status" => workspace::git_status(worker),
        "git.diff" => workspace::git_diff(worker, args),
        "process.start" => worker.history.processes().start(
            worker.history,
            worker.options,
            worker.env_references,
            args,
        ),
        "process.read" => worker.history.processes().read(worker.history, args),
        "process.stop" => worker.history.processes().stop(worker.history, args),
        other => call_error(format!("unsupported method {other}")),
    }
}

fn call_result(worker: &Worker, result: Result<Value>) -> Result<Value> {
    match result {
        Ok(value) => Ok(value),
        Err(error) => {
            worker.cancellation.check()?;
            if error
                .downcast_ref::<crate::mcp::Timeout>()
                .is_some_and(|timeout| timeout.execute)
            {
                return Err(
                    format!("execute timeout after {} ms", worker.options.timeout_ms).into(),
                );
            }
            call_error(error.to_string())
        }
    }
}

fn history_read(
    history: &History,
    cancellation: &crate::cancel::Cancellation,
    args: &[Value],
) -> Result<Value> {
    cancellation.check()?;
    let Some(after) = args.first().and_then(Value::as_i64).filter(|n| *n >= 0) else {
        return call_error("history.read requires a non-negative integer after");
    };
    let Some(limit) = args.get(1).and_then(Value::as_i64).filter(|n| *n >= 0) else {
        return call_error("history.read requires a non-negative integer limit");
    };
    Ok(Value::Array(
        history
            .events(after, limit)?
            .into_iter()
            .map(|event| {
                json!({
                    "seq": event.seq,
                    "kind": event.kind,
                    "text": text_of(&event.kind, &event.payload)
                })
            })
            .collect(),
    ))
}

fn shell(worker: &Worker, args: &[Value]) -> Result<Value> {
    let history = worker.history;
    worker.cancellation.check()?;
    let Some(script) = args.first().and_then(Value::as_str) else {
        return call_error("shell requires a command string");
    };
    let id: String = history
        .db
        .query_row("SELECT hex(randomblob(16))", [], |r| r.get(0))?;
    let relative = format!("artifacts/{id}.log");
    let path = history.state.join(&relative);
    fs::create_dir_all(path.parent().ok_or("artifact path without parent")?)?;
    let file = File::create(&path)?;
    let errors = file.try_clone()?;
    let mut child = command(&worker.options.shell, worker.options, worker.env_references)
        .process_group(worker.group)
        .arg("-c")
        .arg(script)
        .current_dir(&history.workspace)
        .stdin(Stdio::null())
        .stdout(Stdio::from(file))
        .stderr(Stdio::from(errors))
        .spawn()?;
    let status = child.wait()?;
    worker.cancellation.check()?;
    let size = fs::metadata(&path)?.len();
    worker
        .cancellation
        .while_running(|| history.register(&id, &relative, size))?;
    Ok(json!({"exitCode": exit_code(status), "outputId": id}))
}

fn output_lines(
    history: &History,
    cancellation: &crate::cancel::Cancellation,
    args: &[Value],
) -> Result<Value> {
    cancellation.check()?;
    let Some(id) = args.first().and_then(Value::as_str) else {
        return call_error("output.lines requires an output id");
    };
    let Some(opts) = args.get(1) else {
        return call_error("output.lines requires options");
    };
    let Some(limit) = opts["limit"].as_u64() else {
        return call_error("output.lines requires a non-negative integer limit");
    };
    let contains = opts.get("contains").and_then(Value::as_str);
    let path = match history.artifact(id) {
        Ok(path) => path,
        Err(error)
            if error
                .downcast_ref::<rusqlite::Error>()
                .is_some_and(|error| matches!(error, rusqlite::Error::QueryReturnedNoRows)) =>
        {
            return call_error(format!("unknown output id {id}"));
        }
        Err(error) => return Err(error),
    };
    let file = File::open(path)?;
    let mut selected = Vec::new();
    let mut lines = BufReader::new(file).split(b'\n');
    while (selected.len() as u64) < limit {
        let Some(bytes) = lines.next().transpose()? else {
            break;
        };
        let line = String::from_utf8_lossy(&bytes);
        let line = line.strip_suffix('\r').unwrap_or(&line);
        if contains.is_none_or(|needle| line.contains(needle)) {
            selected.push(Value::from(line));
        }
    }
    Ok(Value::Array(selected))
}

#[cfg(test)]
mod tests {
    use super::{exit_code, pre_execute};
    use crate::{cancel::Cancellation, config::Execution};
    use std::{
        env, fs,
        os::unix::process::ExitStatusExt,
        path::PathBuf,
        process::{Command, ExitStatus},
        time::Duration,
    };

    #[test]
    fn exit_code_maps_exit_and_signal() {
        assert_eq!(exit_code(ExitStatus::from_raw(7 << 8)), 7);
        assert_eq!(
            exit_code(ExitStatus::from_raw(libc::SIGTERM)),
            128 + libc::SIGTERM
        );
    }

    fn temp_dir(name: &str) -> PathBuf {
        let root = env::temp_dir().join(format!(
            "praxis-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn pre_execute_rejects_nonzero_and_timeout() {
        let root = temp_dir("pre-execute-reject");
        let cancellation = Cancellation::new();
        let mut options = Execution {
            pre_execute: vec![
                "/bin/sh".into(),
                "-c".into(),
                "printf rejected >&2; exit 7".into(),
            ],
            timeout_ms: 1000,
            ..Execution::default()
        };
        let error = pre_execute(
            &root,
            &cancellation,
            "return 1",
            &options,
            &[],
            std::time::Instant::now() + Duration::from_millis(options.timeout_ms),
        )
        .unwrap_err();
        assert!(error.to_string().contains("exit code 7"), "{error}");
        assert!(error.to_string().contains("rejected"), "{error}");

        options.pre_execute = vec!["/bin/sh".into(), "-c".into(), "sleep 30".into()];
        options.timeout_ms = 25;
        let error = pre_execute(
            &root,
            &cancellation,
            "return 1",
            &options,
            &[],
            std::time::Instant::now() + Duration::from_millis(options.timeout_ms),
        )
        .unwrap_err();
        assert!(error.to_string().contains("timeout"), "{error}");
    }

    #[test]
    fn pre_execute_cancellation_kills_its_process_group() {
        let root = temp_dir("pre-execute-cancel");
        let pid_file = root.join("pid");
        let options = Execution {
            pre_execute: vec![
                "/bin/sh".into(),
                "-c".into(),
                format!("echo $$ > '{}'; sleep 30", pid_file.display()),
            ],
            timeout_ms: 5000,
            ..Execution::default()
        };
        let cancellation = Cancellation::new();
        let cancelling = cancellation.clone();
        let waiting_for = pid_file.clone();
        let waiter = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            while !waiting_for.exists() {
                assert!(std::time::Instant::now() < deadline, "hook did not start");
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(cancelling.cancel());
        });
        let error = pre_execute(
            &root,
            &cancellation,
            "return 1",
            &options,
            &[],
            std::time::Instant::now() + Duration::from_millis(options.timeout_ms),
        )
        .unwrap_err();
        waiter.join().unwrap();
        assert!(error.to_string().contains("turn cancelled"), "{error}");

        let pid = fs::read_to_string(&pid_file).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while Command::new("kill")
            .args(["-0", pid.trim()])
            .status()
            .unwrap()
            .success()
        {
            assert!(
                std::time::Instant::now() < deadline,
                "hook process {pid} is still alive"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
