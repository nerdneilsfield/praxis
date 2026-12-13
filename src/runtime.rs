use crate::{
    Result,
    cancel::ProcessGroup,
    config::Execution,
    history::{History, text_of},
};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::{BufRead, BufReader, BufWriter, Write},
    process::{Child, ChildStdin, Command, Stdio},
};
use std::{os::unix::process::CommandExt, sync::mpsc, thread, time::Duration};

struct Worker<'a> {
    history: &'a History,
    options: &'a Execution,
    key_env: &'a str,
    group: i32,
}

fn command(program: &str, key_env: &str) -> Command {
    let mut cmd = Command::new(program);
    if !key_env.is_empty() {
        cmd.env_remove(key_env);
    }
    cmd
}

pub(crate) fn execute(
    history: &History,
    code: &str,
    options: &Execution,
    key_env: &str,
) -> Result<Value> {
    let cancellation = history.cancellation().clone();
    cancellation.check()?;
    let mut child = command(&options.bun, key_env)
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
    let timeout = Duration::from_millis(options.timeout_ms);
    let (stop, rx) = mpsc::channel();
    // Keep the group leader unreaped until the deadline watcher has stopped.
    let watcher = thread::spawn(move || {
        if rx.recv_timeout(timeout) == Err(mpsc::RecvTimeoutError::Timeout) {
            unsafe {
                libc::killpg(group, libc::SIGKILL);
            }
            true
        } else {
            false
        }
    });
    let worker = Worker {
        history,
        options,
        key_env,
        group,
    };
    let outcome = converse(&worker, code, &mut child);
    let _ = stop.send(());
    let expired = watcher.join().unwrap();
    if outcome.is_err() && !expired {
        registration.kill();
    }
    registration.wait(&mut child)?;
    cancellation.check()?;
    if expired {
        return Err(format!("execute timeout after {} ms", options.timeout_ms).into());
    }
    bounded(history, outcome?, options.result_bytes)
}

fn bounded(history: &History, value: Value, limit: usize) -> Result<Value> {
    let full = value.to_string();
    if full.len() <= limit {
        return Ok(value);
    }
    let cancellation = history.cancellation();
    let id = cancellation.while_running(|| -> Result<String> {
        let id: String = history
            .db
            .query_row("SELECT hex(randomblob(16))", [], |r| r.get(0))?;
        let path = format!("artifacts/{id}.json");
        fs::create_dir_all(history.state.join("artifacts"))?;
        fs::write(history.state.join(&path), &full)?;
        history.register(&id, &path, full.len() as u64)?;
        Ok(id)
    })?;
    let mut summary = json!({"outputId":id,"preview":"","truncated":true});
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

fn converse(worker: &Worker, code: &str, child: &mut Child) -> Result<Value> {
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
                let reply = match dispatch(worker, &message) {
                    Ok(value) => json!({"type": "result", "id": id, "value": value}),
                    Err(error) => json!({"type": "result", "id": id, "error": error.to_string()}),
                };
                send(&mut input, &reply)?;
            }
            Some("done") => return Ok(message.get("value").cloned().unwrap_or(Value::Null)),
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

fn dispatch(worker: &Worker, call: &Value) -> Result<Value> {
    worker.history.cancellation().check()?;
    let method = call["method"].as_str().ok_or("call without method")?;
    let args = call["args"].as_array().ok_or("call without args")?;
    match method {
        "shell" => shell(worker, args),
        "output.lines" => output_lines(worker.history, args),
        "history.read" => history_read(worker.history, args),
        other => Err(format!("unsupported method {other}").into()),
    }
}

fn history_read(history: &History, args: &[Value]) -> Result<Value> {
    history.cancellation().check()?;
    let after = args
        .first()
        .and_then(Value::as_i64)
        .filter(|n| *n >= 0)
        .ok_or("history.read requires a non-negative integer after")?;
    let limit = args
        .get(1)
        .and_then(Value::as_i64)
        .filter(|n| *n >= 0)
        .ok_or("history.read requires a non-negative integer limit")?;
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
    history.cancellation().check()?;
    let script = args
        .first()
        .and_then(Value::as_str)
        .ok_or("shell requires a command string")?;
    let id: String = history
        .db
        .query_row("SELECT hex(randomblob(16))", [], |r| r.get(0))?;
    let relative = format!("artifacts/{id}.log");
    let path = history.state.join(&relative);
    fs::create_dir_all(path.parent().ok_or("artifact path without parent")?)?;
    let file = File::create(&path)?;
    let errors = file.try_clone()?;
    let mut child = command(&worker.options.shell, worker.key_env)
        .process_group(worker.group)
        .arg("-c")
        .arg(script)
        .current_dir(&history.workspace)
        .stdin(Stdio::null())
        .stdout(Stdio::from(file))
        .stderr(Stdio::from(errors))
        .spawn()?;
    let status = child.wait()?;
    history.cancellation().check()?;
    let size = fs::metadata(&path)?.len();
    history
        .cancellation()
        .while_running(|| history.register(&id, &relative, size))?;
    Ok(json!({"exitCode": status.code().unwrap_or(-1), "outputId": id}))
}

fn output_lines(history: &History, args: &[Value]) -> Result<Value> {
    let id = args
        .first()
        .and_then(Value::as_str)
        .ok_or("output.lines requires an output id")?;
    let opts = args.get(1).ok_or("output.lines requires options")?;
    let limit = opts["limit"]
        .as_u64()
        .ok_or("output.lines requires a non-negative integer limit")?;
    let contains = opts.get("contains").and_then(Value::as_str);
    let file = File::open(history.artifact(id)?)?;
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
