use praxis::{
    Provider, Result, Session,
    config::{Config, Options},
};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    env, fs,
    path::Path,
    process::{Command, Output},
};

struct Fixture {
    replies: VecDeque<Value>,
    requests: Vec<Value>,
}

impl Provider for Fixture {
    fn respond(&mut self, request: Value) -> Result<Vec<Value>> {
        self.requests.push(request);
        let reply = self.replies.pop_front().ok_or("unexpected model request")?;
        Ok(reply["output"]
            .as_array()
            .cloned()
            .ok_or("reply without output")?)
    }
}

fn call(id: &str, code: &str) -> Value {
    json!({"output": [{
        "type": "function_call",
        "name": "execute",
        "call_id": id,
        "arguments": json!({"code": code}).to_string()
    }]})
}

fn reply(text: &str) -> Value {
    json!({"output": [{
        "type": "message",
        "role": "assistant",
        "content": [{"type": "output_text", "text": text}]
    }]})
}

fn instructions(request: &Value) -> &str {
    request["instructions"]
        .as_str()
        .expect("request without instructions")
}

#[test]
fn a1_restore_reload_history_scope_and_no_replay() -> Result<()> {
    let root = env::temp_dir().join(format!(
        "praxis-session-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    let workspace = root.join("work");
    let other = root.join("other");
    let global = root.join("config");
    let state = root.join("state");
    fs::create_dir_all(workspace.join(".praxis/memories"))?;
    fs::create_dir_all(&other)?;
    fs::create_dir_all(global.join("memories"))?;
    fs::write(
        global.join("config.toml"),
        "[model]\nname='local'\nbase_url='http://127.0.0.1:1/v1'\napi_key_env=''\n\
         [memory]\nwarn_lines=2\nwarn_tokens=4\n",
    )?;
    fs::write(global.join("AGENTS.md"), "global agents v1")?;
    fs::write(global.join("memories/MEMORY.md"), "global memory v1")?;
    fs::write(workspace.join("AGENTS.md"), "project agents v1")?;
    fs::write(
        workspace.join(".praxis/memories/MEMORY.md"),
        "project memory v1",
    )?;
    let options = |workspace: &Path| Options {
        workspace: Some(workspace.to_path_buf()),
        config: Some(global.join("config.toml")),
        state_dir: Some(state.clone()),
        ..Default::default()
    };
    let config = Config::load(options(&workspace))?;

    // A new session takes the entry files as they are now.
    let mut model = Fixture {
        replies: VecDeque::from([
            call(
                "c1",
                "const r = await praxis.shell('printf ran >> runs.txt; cat runs.txt');\
                 return await praxis.output.lines(r.outputId, {limit: 1})",
            ),
            reply("done"),
        ]),
        requests: vec![],
    };
    let mut first = Session::create(&config)?;
    let id = first.id().to_owned();
    assert_eq!(first.turn(&mut model, "alpha")?, "done");
    let sent = instructions(&model.requests[0]);
    for expected in [
        "global agents v1",
        "global memory v1",
        "project agents v1",
        "project memory v1",
    ] {
        assert!(sent.contains(expected), "{sent}");
    }
    assert_eq!(model.requests[0]["tools"][0]["name"], "execute");
    drop(first);

    // Reopening after the documents changed keeps the recorded snapshot.
    fs::write(workspace.join("AGENTS.md"), "project agents v2")?;
    fs::write(global.join("memories/MEMORY.md"), "global memory v2")?;
    let mut second = Session::resume(&config, &id)?;
    let mut model = Fixture {
        replies: VecDeque::from([reply("second")]),
        requests: vec![],
    };
    assert_eq!(second.turn(&mut model, "beta")?, "second");
    let sent = instructions(&model.requests[0]);
    assert!(
        sent.contains("project agents v1") && sent.contains("global memory v1"),
        "{sent}"
    );
    assert!(!sent.contains("v2"), "{sent}");
    let input = model.requests[0]["input"].as_array().unwrap();
    assert_eq!(input.len(), 5);
    assert_eq!(input[0]["content"], "alpha");
    assert_eq!(input[1]["type"], "function_call");
    assert_eq!(input[2]["type"], "function_call_output");
    assert_eq!(input[2]["call_id"], "c1");
    let restored: Value = serde_json::from_str(input[2]["output"].as_str().unwrap())?;
    assert_eq!(restored, json!(["ran"]));
    assert_eq!(input[3]["content"][0]["text"], "done");
    assert_eq!(input[4]["content"], "beta");
    assert_eq!(fs::read_to_string(workspace.join("runs.txt"))?, "ran");

    // /reload switches the prefix and reports both memory entries.
    let report = second.reload(&config)?;
    assert!(report.contains("created"), "{report}");
    assert!(
        report.contains("project memory") && report.contains("estimated"),
        "{report}"
    );
    assert!(report.contains("warning"), "{report}");
    let db = Connection::open(state.join("history.db"))?;
    let snapshots = db.query_row(
        "SELECT COUNT(*) FROM snapshots WHERE session_id=?1",
        [&id],
        |r| r.get::<_, i64>(0),
    )?;
    assert_eq!(snapshots, 2);
    let mut model = Fixture {
        replies: VecDeque::from([reply("third")]),
        requests: vec![],
    };
    assert_eq!(second.turn(&mut model, "gamma")?, "third");
    let sent = instructions(&model.requests[0]);
    assert!(
        sent.contains("project agents v2") && sent.contains("global memory v2"),
        "{sent}"
    );
    let report = second.reload(&config)?;
    assert!(report.contains("unchanged"), "{report}");
    let snapshots = db.query_row(
        "SELECT COUNT(*) FROM snapshots WHERE session_id=?1",
        [&id],
        |r| r.get::<_, i64>(0),
    )?;
    assert_eq!(snapshots, 2);

    // history.read stays inside the session that asks for it.
    let mut third = Session::create(&config)?;
    let third_id = third.id().to_owned();
    let mut model = Fixture {
        replies: VecDeque::from([
            call(
                "c1",
                "return {all: await praxis.history.read(0, 100),\
                 tail: await praxis.history.read(2, 1)}",
            ),
            reply("read"),
        ]),
        requests: vec![],
    };
    assert_eq!(third.turn(&mut model, "delta")?, "read");
    let read: Value = serde_json::from_str(
        model.requests[1]["input"][2]["output"]
            .as_str()
            .expect("tool result"),
    )?;
    let all = read["all"].as_array().expect("all events");
    let seqs: Vec<i64> = all.iter().map(|e| e["seq"].as_i64().unwrap()).collect();
    assert_eq!(seqs, vec![1, 2, 3]);
    let texts: Vec<&str> = all.iter().map(|e| e["text"].as_str().unwrap()).collect();
    assert!(texts.contains(&"delta"), "{texts:?}");
    assert!(
        !texts
            .iter()
            .any(|t| t.contains("alpha") || t.contains("beta") || t.contains("gamma")),
        "{texts:?}"
    );
    let tail = read["tail"].as_array().expect("tail events");
    assert_eq!(tail.len(), 1);
    assert_eq!(tail[0]["seq"], 3);
    drop(third);

    // An execution that started and never finished is closed as unknown and
    // never rerun; a call that never started stays unmarked.
    let crashed = Session::create(&config)?;
    let crashed_id = crashed.id().to_owned();
    drop(crashed);
    let next: i64 = db.query_row(
        "SELECT COALESCE(MAX(seq),0)+1 FROM events WHERE session_id=?1",
        [&crashed_id],
        |r| r.get(0),
    )?;
    let code = "await praxis.shell('printf crashed >> runs.txt')";
    let items = json!([
        {
            "type": "function_call",
            "name": "execute",
            "call_id": "u1",
            "arguments": json!({"code": code}).to_string()
        },
        {
            "type": "function_call",
            "name": "execute",
            "call_id": "u2",
            "arguments": json!({"code": code}).to_string()
        }
    ]);
    for (offset, kind, payload) in [
        (
            0,
            "user_message",
            json!({"role": "user", "content": "zeta"}),
        ),
        (1, "model_output", items),
        (
            2,
            "execution_started",
            json!({"execution_id": "e1", "call_id": "u1"}),
        ),
    ] {
        db.execute(
            "INSERT INTO events(session_id,seq,turn_id,kind,payload) VALUES (?1,?2,'t1',?3,?4)",
            params![crashed_id, next + offset, kind, payload.to_string()],
        )?;
    }
    let mut resumed = Session::resume(&config, &crashed_id)?;
    let mut model = Fixture {
        replies: VecDeque::from([reply("recovered")]),
        requests: vec![],
    };
    assert_eq!(resumed.turn(&mut model, "eta")?, "recovered");
    // The unfinished turn stays in the history and is not sent again.
    let input = model.requests[0]["input"].as_array().unwrap();
    assert_eq!(input.len(), 1);
    assert_eq!(input[0]["content"], "eta");
    assert_eq!(fs::read_to_string(workspace.join("runs.txt"))?, "ran");
    let marked: String = db.query_row(
        "SELECT payload FROM events WHERE session_id=?1 AND kind='execution_finished'",
        [&crashed_id],
        |r| r.get(0),
    )?;
    let marked: Value = serde_json::from_str(&marked)?;
    assert_eq!(marked["execution_id"], "e1");
    assert_eq!(marked["call_id"], "u1");
    assert_eq!(marked["unknown"], true);
    let closed: i64 = db.query_row(
        "SELECT COUNT(*) FROM events WHERE session_id=?1 AND kind='execution_finished'",
        [&crashed_id],
        |r| r.get(0),
    )?;
    assert_eq!(closed, 1);
    let started: i64 = db.query_row(
        "SELECT COUNT(*) FROM events WHERE session_id=?1 AND kind='execution_started'",
        [&crashed_id],
        |r| r.get(0),
    )?;
    assert_eq!(started, 1);
    drop(resumed);
    drop(second);
    drop(db);

    // The CLI lists and reopens sessions of the current workspace only.
    let other_config = Config::load(options(&other))?;
    let elsewhere = Session::create(&other_config)?;
    let other_id = elsewhere.id().to_owned();
    drop(elsewhere);
    let cli = |workspace: &Path, args: &[&str]| -> Result<Output> {
        Ok(Command::new(env!("CARGO_BIN_EXE_praxis"))
            .env_clear()
            .env("HOME", &root)
            .arg("--workspace")
            .arg(workspace)
            .arg("--config")
            .arg(global.join("config.toml"))
            .arg("--state-dir")
            .arg(&state)
            .args(args)
            .output()?)
    };
    let listed = cli(&workspace, &["sessions"])?;
    assert!(
        listed.status.success(),
        "{}",
        String::from_utf8_lossy(&listed.stderr)
    );
    let listed = String::from_utf8(listed.stdout)?;
    for known in [&id, &third_id, &crashed_id] {
        assert!(listed.contains(known), "{listed}");
    }
    assert!(!listed.contains(&other_id), "{listed}");
    let elsewhere = cli(&other, &["sessions"])?;
    let elsewhere = String::from_utf8(elsewhere.stdout)?;
    assert!(
        elsewhere.contains(&other_id) && !elsewhere.contains(&id),
        "{elsewhere}"
    );
    let refused = cli(&other, &["--session", &id, "run", "/reload"])?;
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("workspace"));
    let reloaded = cli(&workspace, &["--session", &id, "run", "/reload"])?;
    assert!(
        reloaded.status.success(),
        "{}",
        String::from_utf8_lossy(&reloaded.stderr)
    );
    assert!(String::from_utf8(reloaded.stdout)?.contains("unchanged"));

    // A new session reports its id on stderr before any model call.
    let failed = cli(&workspace, &["run", "hello"])?;
    assert!(!failed.status.success());
    let stderr = String::from_utf8(failed.stderr)?;
    assert!(
        stderr.lines().any(|line| line.starts_with("session "))
            && stderr.contains("tokens (estimated)"),
        "{stderr}"
    );
    Ok(())
}
