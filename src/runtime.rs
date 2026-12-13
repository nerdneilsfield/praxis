use crate::Result;
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::{BufRead, BufReader, BufWriter, Write},
    process::{Child, ChildStdin, Command, Stdio},
};

pub(crate) fn execute(history: &crate::history::History, code: &str) -> Result<Value> {
    let mut child = Command::new("bun")
        .args(["-e", include_str!("../runtime/worker.mjs")])
        .current_dir(&history.workspace)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()?;
    let outcome = converse(history, code, &mut child);
    if outcome.is_err() {
        let _ = child.kill();
    }
    let _ = child.wait();
    outcome
}

fn converse(history: &crate::history::History, code: &str, child: &mut Child) -> Result<Value> {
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
                let reply = match dispatch(history, &message) {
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

fn dispatch(history: &crate::history::History, call: &Value) -> Result<Value> {
    let method = call["method"].as_str().ok_or("call without method")?;
    let args = call["args"].as_array().ok_or("call without args")?;
    match method {
        "shell" => shell(history, args),
        "output.lines" => output_lines(history, args),
        other => Err(format!("unsupported method {other}").into()),
    }
}

fn shell(history: &crate::history::History, args: &[Value]) -> Result<Value> {
    let command = args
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
    let status = Command::new("/bin/bash")
        .arg("-c")
        .arg(command)
        .current_dir(&history.workspace)
        .stdin(Stdio::null())
        .stdout(Stdio::from(file))
        .stderr(Stdio::from(errors))
        .status()?;
    let size = fs::metadata(&path)?.len();
    history.register(&id, &relative, size)?;
    Ok(json!({"exitCode": status.code().unwrap_or(-1), "outputId": id}))
}

fn output_lines(history: &crate::history::History, args: &[Value]) -> Result<Value> {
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
