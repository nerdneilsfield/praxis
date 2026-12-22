use praxis::{
    Approver, Provider, ProviderResponse, Result, Session, accept_answer,
    config::{Config, Options, set_project_trust},
};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

struct Fixture {
    replies: VecDeque<Value>,
    requests: Vec<Value>,
}

impl Provider for Fixture {
    fn respond(&mut self, request: Value) -> Result<ProviderResponse> {
        self.requests.push(request);
        let reply = self.replies.pop_front().ok_or("unexpected model request")?;
        let output = reply["output"]
            .as_array()
            .cloned()
            .ok_or("reply without output")?;
        Ok(output.into())
    }
}

fn call(id: &str, code: &str) -> Value {
    let code = code.replace("praxis ", &format!("'{}' ", env!("CARGO_BIN_EXE_praxis")));
    json!({"output": [{
        "type": "function_call",
        "name": "shell",
        "call_id": id,
        "arguments": json!({"command": code}).to_string()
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

/// A model answer that proposes full new texts for memory files.
fn proposal(files: Value) -> Value {
    reply(&json!({"files": files}).to_string())
}

/// Stands in for the terminal: records every diff it is shown, answers from
/// a script, and can change a file behind the host's back on the first ask.
struct Script {
    answers: VecDeque<bool>,
    seen: Vec<(String, String)>,
    touch: Option<PathBuf>,
    swap: Option<(PathBuf, PathBuf)>,
}

impl Approver for Script {
    fn confirm(&mut self, path: &str, diff: &str) -> Result<bool> {
        self.seen.push((path.to_owned(), diff.to_owned()));
        if let Some(file) = self.touch.take() {
            fs::write(file, format!("changed by someone else {}", self.seen.len()))?;
        }
        if let Some((dir, outside)) = self.swap.take() {
            fs::rename(&dir, dir.with_extension("moved"))?;
            std::os::unix::fs::symlink(&outside, &dir)?;
        }
        Ok(self.answers.pop_front().unwrap_or(false))
    }
}

impl Script {
    fn new(answers: &[bool]) -> Self {
        Self {
            answers: VecDeque::from(answers.to_vec()),
            seen: Vec::new(),
            touch: None,
            swap: None,
        }
    }
}

fn root(name: &str) -> Result<tempfile::TempDir> {
    Ok(tempfile::Builder::new()
        .prefix(&format!("praxis-{name}-"))
        .tempdir()?)
}

fn once(reply: Value) -> Fixture {
    Fixture {
        replies: VecDeque::from([reply]),
        requests: vec![],
    }
}

#[test]
fn a1_restore_reload_history_scope_and_no_replay() -> Result<()> {
    let dir = root("session")?;
    let root = dir.path();
    let workspace = root.join("work");
    let other = root.join("other");
    let global = root.join("config");
    let state = root.join("state");
    fs::create_dir_all(workspace.join(".praxis/memories"))?;
    fs::create_dir_all(&other)?;
    fs::create_dir_all(global.join("memories"))?;
    fs::write(
        global.join("config.toml"),
        "[model]\nname='local'\nbase_url='http://127.0.0.1:1/v1'\napi_key_env=''\n",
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
    set_project_trust(&state, &workspace, true)?;
    let config = Config::load(options(&workspace))?;

    // A new session takes the entry files as they are now.
    let mut model = Fixture {
        replies: VecDeque::from([
            call("c1", "printf ran >> runs.txt; cat runs.txt"),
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
    assert_eq!(model.requests[0]["tools"][0]["name"], "shell");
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
    assert!(
        !sent.contains("project agents v2") && !sent.contains("global memory v2"),
        "{sent}"
    );
    let input = model.requests[0]["input"].as_array().unwrap();
    assert_eq!(input.len(), 5);
    assert_eq!(input[0]["content"], "alpha");
    assert_eq!(input[1]["type"], "function_call");
    assert_eq!(input[2]["type"], "function_call_output");
    assert_eq!(input[2]["call_id"], "c1");
    let restored: Value = serde_json::from_str(input[2]["output"].as_str().unwrap())?;
    assert_eq!(restored["output"], "ran");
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
                "praxis host history read --limit 100; praxis host history read --after 2 --limit 1",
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
    let parts: Vec<Value> = read["output"]
        .as_str()
        .unwrap()
        .lines()
        .map(serde_json::from_str)
        .collect::<serde_json::Result<_>>()?;
    let all = parts[0].as_array().expect("all events");
    let seqs: Vec<i64> = all.iter().map(|e| e["seq"].as_i64().unwrap()).collect();
    assert_eq!(seqs, vec![1, 2, 3, 4]);
    let texts: Vec<&str> = all.iter().map(|e| e["text"].as_str().unwrap()).collect();
    assert!(texts.contains(&"delta"), "{texts:?}");
    assert!(
        !texts
            .iter()
            .any(|t| t.contains("alpha") || t.contains("beta") || t.contains("gamma")),
        "{texts:?}"
    );
    let tail = parts[1].as_array().expect("tail events");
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
    let code = "printf crashed >> runs.txt";
    let items = json!([
        {
            "type": "function_call",
            "name": "shell",
            "call_id": "u1",
            "arguments": json!({"command": code}).to_string()
        },
        {
            "type": "function_call",
            "name": "shell",
            "call_id": "u2",
            "arguments": json!({"command": code}).to_string()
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
    let input = model.requests[0]["input"].as_array().unwrap();
    assert_eq!(input[0]["content"], "zeta");
    assert_eq!(input[3]["call_id"], "u1");
    assert!(input[3]["output"].as_str().unwrap().contains("unknown"));
    assert_eq!(input[4]["call_id"], "u2");
    assert!(input[4]["output"].as_str().unwrap().contains("interrupted"));
    assert_eq!(input[5]["content"], "eta");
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
            .env("HOME", std::env::var_os("HOME").unwrap())
            .arg("--workspace")
            .arg(workspace)
            .arg("--config")
            .arg(global.join("config.toml"))
            .arg("--state-dir")
            .arg(&state)
            .args(args)
            .output()?)
    };
    let listed = cli(&workspace, &["sessions", "--json"])?;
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
    let elsewhere = cli(&other, &["sessions", "--json"])?;
    let elsewhere = String::from_utf8(elsewhere.stdout)?;
    assert!(
        elsewhere.contains(&other_id) && !elsewhere.contains(&id),
        "{elsewhere}"
    );
    for args in [&["session", &id, "show"][..], &["session", &id, "context"]] {
        let output = cli(&other, args)?;
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("workspace"));
    }
    let refused = cli(&other, &["session", &id, "reload"])?;
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("workspace"));
    let reloaded = cli(&workspace, &["session", &id, "reload"])?;
    assert!(
        reloaded.status.success(),
        "{}",
        String::from_utf8_lossy(&reloaded.stderr)
    );
    assert!(String::from_utf8(reloaded.stdout)?.contains("unchanged"));

    // A new session reports its id on stderr before any model call.
    let failed = cli(&workspace, &["exec", "--foreground", "hello"])?;
    assert!(!failed.status.success());
    let stderr = String::from_utf8(failed.stderr)?;
    assert!(
        stderr.lines().any(|line| line.starts_with("session "))
            && stderr.contains("tokens (estimated)"),
        "{stderr}"
    );
    // `reload` started a daemon for this state directory.
    cli(&workspace, &["daemon", "stop"])?;
    Ok(())
}

#[test]
fn a2_refine_confirmation_scope_and_no_tools() -> Result<()> {
    let dir = root("refine")?;
    let root = dir.path();
    let workspace = root.join("work");
    let global = root.join("config");
    let state = root.join("state");
    let memories = workspace.join(".praxis/memories");
    fs::create_dir_all(&memories)?;
    fs::create_dir_all(global.join("memories"))?;
    fs::write(
        global.join("config.toml"),
        "[model]\nname='local'\nbase_url='http://127.0.0.1:1/v1'\napi_key_env=''\n",
    )?;
    fs::write(global.join("AGENTS.md"), "global agents v1")?;
    fs::write(global.join("memories/MEMORY.md"), "global memory v1")?;
    fs::write(workspace.join("AGENTS.md"), "project agents v1")?;
    fs::write(memories.join("MEMORY.md"), "project memory v1")?;
    set_project_trust(&state, &workspace, true)?;
    let config = Config::load(Options {
        workspace: Some(workspace.clone()),
        config: Some(global.join("config.toml")),
        state_dir: Some(state.clone()),
        ..Default::default()
    })?;
    let mut session = Session::create(&config)?;
    let memory = memories.join("MEMORY.md");

    // A refused diff is shown and leaves the file alone.
    let mut model = once(proposal(json!([
        {"path": "MEMORY.md", "content": "project memory v2"}
    ])));
    let mut script = Script::new(&[false]);
    let report = session.refine(&config, &mut model, false, &mut script)?;
    assert!(report.contains("rejected MEMORY.md"), "{report}");
    assert_eq!(fs::read_to_string(&memory)?, "project memory v1");
    assert_eq!(script.seen.len(), 1);
    assert_eq!(script.seen[0].0, "MEMORY.md");
    let shown = &script.seen[0].1;
    assert!(
        shown.contains("- project memory v1") && shown.contains("+ project memory v2"),
        "{shown}"
    );
    // Tools stay declared and are forbidden by tool_choice, and the request
    // carries the current text of the entry file.
    assert_eq!(model.requests[0]["tool_choice"], "none");
    assert_eq!(model.requests[0]["tools"][0]["name"], "shell");
    let asked = model.requests[0]["input"]
        .as_array()
        .and_then(|input| input.last())
        .and_then(|last| last["content"].as_str())
        .expect("refine request");
    assert!(
        asked.contains("project memory v1") && asked.contains("MEMORY.md"),
        "{asked}"
    );

    // An accepted diff writes the disk and only the disk.
    let mut model = once(proposal(json!([
        {"path": "MEMORY.md", "content": "project memory v2"},
        {"path": "topic.md", "content": "topic v1"}
    ])));
    let mut script = Script::new(&[true, true]);
    let report = session.refine(&config, &mut model, false, &mut script)?;
    assert!(
        report.contains("applied MEMORY.md") && report.contains("applied topic.md"),
        "{report}"
    );
    assert_eq!(script.seen.len(), 2);
    assert_eq!(fs::read_to_string(&memory)?, "project memory v2");
    assert_eq!(fs::read_to_string(memories.join("topic.md"))?, "topic v1");

    // A file that changed while it was shown is shown again; refusing the
    // second time keeps the edit that arrived in between.
    let mut model = once(proposal(json!([
        {"path": "MEMORY.md", "content": "project memory v3"}
    ])));
    let mut script = Script::new(&[true, false]);
    script.touch = Some(memory.clone());
    let report = session.refine(&config, &mut model, false, &mut script)?;
    assert!(report.contains("rejected MEMORY.md"), "{report}");
    assert_eq!(script.seen.len(), 2);
    assert!(
        script.seen[1].1.contains("- changed by someone else"),
        "{}",
        script.seen[1].1
    );
    assert_eq!(fs::read_to_string(&memory)?, "changed by someone else 1");

    // Accepting the second showing writes the proposal.
    fs::write(&memory, "project memory v2")?;
    let mut model = once(proposal(json!([
        {"path": "MEMORY.md", "content": "project memory v3"}
    ])));
    let mut script = Script::new(&[true, true]);
    script.touch = Some(memory.clone());
    let report = session.refine(&config, &mut model, false, &mut script)?;
    assert!(report.contains("applied MEMORY.md"), "{report}");
    assert_eq!(script.seen.len(), 2);
    assert_eq!(fs::read_to_string(&memory)?, "project memory v3");

    // Paths outside the memory directory, other file types, symlinks and
    // AGENTS.md are refused before anything is shown or written.
    std::os::unix::fs::symlink(workspace.join("AGENTS.md"), memories.join("link.md"))?;
    fs::hard_link(workspace.join("AGENTS.md"), memories.join("hard.md"))?;
    for name in [
        "AGENTS.md",
        "../AGENTS.md",
        "sub/MEMORY.md",
        "/etc/passwd",
        "notes.txt",
        "..",
        "link.md",
        "a\nb.md",
    ] {
        let mut model = once(proposal(json!([{"path": name, "content": "forged"}])));
        let mut script = Script::new(&[true]);
        let outcome = session.refine(&config, &mut model, false, &mut script);
        assert!(outcome.is_err(), "{name}");
        assert!(script.seen.is_empty(), "{name}");
    }
    // A regular hard link can be refined atomically (new inode) without altering its sibling link.
    let mut model = once(proposal(
        json!([{"path": "hard.md", "content": "detached memory"}]),
    ));
    let mut script = Script::new(&[true]);
    let report = session.refine(&config, &mut model, false, &mut script)?;
    assert!(report.contains("applied hard.md"), "{report}");
    assert_eq!(
        fs::read_to_string(memories.join("hard.md"))?,
        "detached memory"
    );
    assert_eq!(
        fs::read_to_string(workspace.join("AGENTS.md"))?,
        "project agents v1"
    );
    assert!(!memories.join("sub").exists());
    assert!(!memories.join("notes.txt").exists());

    // A tool call that arrives anyway is refused and never executed.
    let mut model = once(call("c1", "printf refine >> runs.txt"));
    let mut script = Script::new(&[true]);
    let outcome = session.refine(&config, &mut model, false, &mut script);
    assert!(outcome.is_err());
    assert!(script.seen.is_empty());
    assert!(!workspace.join("runs.txt").exists());

    // /refine global writes the global memory directory.
    let mut model = once(proposal(json!([
        {"path": "MEMORY.md", "content": "global memory v2"}
    ])));
    let mut script = Script::new(&[true]);
    let report = session.refine(&config, &mut model, true, &mut script)?;
    assert!(report.contains("applied MEMORY.md"), "{report}");
    assert!(report.contains("global memory"), "{report}");
    assert_eq!(
        fs::read_to_string(global.join("memories/MEMORY.md"))?,
        "global memory v2"
    );
    assert_eq!(fs::read_to_string(&memory)?, "project memory v3");

    // Only a plain yes accepts; a diff escapes control characters so that
    // proposed content cannot imitate the prompt.
    assert!(accept_answer("y\n") && accept_answer("yes") && accept_answer("Y"));
    assert!(!accept_answer("n\n") && !accept_answer("") && !accept_answer("y\r\n"));
    assert!(!accept_answer("y\u{1b}[1A") && !accept_answer("\u{1b}]0;y\u{7}"));
    let mut model = once(proposal(json!([{
        "path": "MEMORY.md",
        "content": "forged\u{1b}[2J\nwrite MEMORY.md? [y/N] y"
    }])));
    let mut script = Script::new(&[false]);
    session.refine(&config, &mut model, false, &mut script)?;
    let shown = &script.seen[0].1;
    assert!(!shown.contains('\u{1b}'), "{shown}");
    assert!(shown.contains("\\u{1b}"), "{shown}");
    assert_eq!(fs::read_to_string(&memory)?, "project memory v3");

    // A missing directory is created only after the user accepts.
    fs::remove_dir_all(&memories)?;
    let mut model = once(proposal(json!([
        {"path": "MEMORY.md", "content": "created after approval"}
    ])));
    let mut script = Script::new(&[false]);
    let report = session.refine(&config, &mut model, false, &mut script)?;
    assert!(report.contains("rejected MEMORY.md"), "{report}");
    assert!(script.seen[0].1.contains("+ created after approval"));
    assert!(!memories.exists());
    let mut model = once(proposal(json!([
        {"path": "MEMORY.md", "content": "created after approval"}
    ])));
    let mut script = Script::new(&[true]);
    session.refine(&config, &mut model, false, &mut script)?;
    assert_eq!(fs::read_to_string(&memory)?, "created after approval");

    // A final newline is a difference too.
    fs::write(&memory, "trailing\n")?;
    let mut model = once(proposal(json!([
        {"path": "MEMORY.md", "content": "trailing"}
    ])));
    let mut script = Script::new(&[false]);
    session.refine(&config, &mut model, false, &mut script)?;
    assert_eq!(script.seen[0].1, "  trailing\n- \n");
    assert_eq!(fs::read_to_string(&memory)?, "trailing\n");

    // A link in the directory chain would write outside the workspace.
    let outside = root.join("outside");
    fs::create_dir_all(outside.join("memories"))?;
    let kept = workspace.join(".praxis.kept");
    fs::rename(workspace.join(".praxis"), &kept)?;
    std::os::unix::fs::symlink(&outside, workspace.join(".praxis"))?;
    let mut model = once(proposal(json!([
        {"path": "MEMORY.md", "content": "escaped"}
    ])));
    let mut script = Script::new(&[true]);
    assert!(
        session
            .refine(&config, &mut model, false, &mut script)
            .is_err()
    );
    assert!(script.seen.is_empty());
    assert!(!outside.join("memories/MEMORY.md").exists());
    fs::remove_file(workspace.join(".praxis"))?;
    fs::rename(&kept, workspace.join(".praxis"))?;

    // The same replacement during the confirmation is refused before the
    // write, so the directory that was moved away keeps its content.
    let mut model = once(proposal(json!([
        {"path": "MEMORY.md", "content": "swapped"}
    ])));
    let mut script = Script::new(&[true]);
    script.swap = Some((memories.clone(), outside.clone()));
    assert!(
        session
            .refine(&config, &mut model, false, &mut script)
            .is_err()
    );
    assert_eq!(script.seen.len(), 1);
    assert!(!outside.join("MEMORY.md").exists());
    assert_eq!(
        fs::read_to_string(memories.with_extension("moved").join("MEMORY.md"))?,
        "trailing\n"
    );
    fs::remove_file(&memories)?;
    fs::rename(memories.with_extension("moved"), &memories)?;
    assert_eq!(fs::read_to_string(&memory)?, "trailing\n");

    // Accepted /refine writes auto-reload the snapshot so the next turn sees the latest
    // accepted memory immediately, while rejected/errored refines do not reload.
    let mut model = once(reply("after"));
    assert_eq!(session.turn(&mut model, "zeta")?, "after");
    let sent = instructions(&model.requests[0]);
    assert!(
        sent.contains("created after approval") && sent.contains("global memory v2"),
        "{sent}"
    );
    assert!(!sent.contains("trailing\n"), "{sent}");
    let input = model.requests[0]["input"].as_array().expect("input");
    assert!(
        input.iter().any(|item| item["content"]
            .as_str()
            .is_some_and(|text| text.contains("Refine the project memory"))),
        "{input:?}"
    );
    assert!(
        input.iter().any(|item| item["content"]
            .as_array()
            .is_some_and(|parts| parts.iter().any(|part| part["text"]
                .as_str()
                .is_some_and(|text| text.contains("\"files\""))))),
        "{input:?}"
    );
    let db = Connection::open(state.join("history.db"))?;
    let snapshots: i64 = db.query_row(
        "SELECT COUNT(*) FROM snapshots WHERE session_id=?1",
        [session.id()],
        |r| r.get(0),
    )?;
    assert!(
        snapshots > 1,
        "expected auto-reload snapshots, got {snapshots}"
    );
    Ok(())
}

#[test]
fn a4_linked_entry_is_refused_before_it_is_read() -> Result<()> {
    let dir = root("linked")?;
    let root = dir.path();
    let workspace = root.join("work");
    let global = root.join("config");
    let state = root.join("state");
    let memories = workspace.join(".praxis/memories");
    let memory = memories.join("MEMORY.md");
    fs::create_dir_all(&memories)?;
    fs::create_dir_all(global.join("memories"))?;
    fs::write(
        global.join("config.toml"),
        "[model]\nname='local'\nbase_url='http://127.0.0.1:1/v1'\napi_key_env=''\n",
    )?;
    fs::write(global.join("AGENTS.md"), "global agents v1")?;
    fs::write(global.join("memories/MEMORY.md"), "global memory v1")?;
    fs::write(workspace.join("AGENTS.md"), "project agents v1")?;
    fs::write(&memory, "project memory v1")?;
    set_project_trust(&state, &workspace, true)?;
    let config = Config::load(Options {
        workspace: Some(workspace.clone()),
        config: Some(global.join("config.toml")),
        state_dir: Some(state.clone()),
        ..Default::default()
    })?;
    let mut session = Session::create(&config)?;
    let id = session.id().to_owned();
    let db = Connection::open(state.join("history.db"))?;
    let events = || -> Result<i64> {
        Ok(db.query_row(
            "SELECT COUNT(*) FROM events WHERE session_id=?1",
            [&id],
            |r| r.get(0),
        )?)
    };

    // A real file outside the workspace that the session must never read.
    let secret = "fake secret outside the workspace";
    let outside_file = root.join("secret.txt");
    fs::write(&outside_file, secret)?;
    let outside_dir = root.join("outside");
    fs::create_dir_all(&outside_dir)?;
    fs::write(outside_dir.join("MEMORY.md"), secret)?;

    // The entry file itself becomes a link to it.
    fs::remove_file(&memory)?;
    std::os::unix::fs::symlink(&outside_file, &memory)?;
    let before = events()?;
    let mut model = once(proposal(json!([
        {"path": "MEMORY.md", "content": "forged"}
    ])));
    let mut script = Script::new(&[true]);
    let outcome = session.refine(&config, &mut model, false, &mut script);
    assert!(outcome.is_err(), "a linked entry file was accepted");
    assert!(
        model.requests.is_empty(),
        "the model was asked anyway: {}",
        model
            .requests
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    );
    assert!(script.seen.is_empty());
    assert_eq!(events()?, before, "the history gained events");
    // Reading symlinked instruction/memory entries (e.g. stow/dotfiles) must not break reload or session creation,
    // while `refine` above still refused to overwrite the symlinked target.
    assert!(
        session.reload(&config).is_ok(),
        "reload should read symlinked entry"
    );
    assert!(
        Session::create(&config).is_ok(),
        "create should read symlinked entry"
    );

    // The directory that holds it becomes a link instead.
    fs::remove_file(&memory)?;
    fs::write(&memory, "project memory v1")?;
    let kept = memories.with_extension("kept");
    fs::rename(&memories, &kept)?;
    std::os::unix::fs::symlink(&outside_dir, &memories)?;
    let before = events()?;
    let mut model = once(proposal(json!([
        {"path": "MEMORY.md", "content": "forged"}
    ])));
    let mut script = Script::new(&[true]);
    let outcome = session.refine(&config, &mut model, false, &mut script);
    assert!(outcome.is_err(), "a linked memory directory was accepted");
    assert!(
        model.requests.is_empty(),
        "the model was asked anyway: {}",
        model
            .requests
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    );
    assert!(script.seen.is_empty());
    assert_eq!(events()?, before, "the history gained events");
    // Reading symlinked instruction/memory entries (e.g. stow/dotfiles) must not break reload or session creation,
    // while `refine` above still refused to overwrite the symlinked target.
    assert!(
        session.reload(&config).is_ok(),
        "reload should read symlinked entry"
    );
    assert!(
        Session::create(&config).is_ok(),
        "create should read symlinked entry"
    );

    // With the real files back the session keeps working.
    fs::remove_file(&memories)?;
    fs::rename(&kept, &memories)?;
    let mut model = once(proposal(json!([
        {"path": "MEMORY.md", "content": "project memory v2"}
    ])));
    let mut script = Script::new(&[true]);
    let report = session.refine(&config, &mut model, false, &mut script)?;
    assert!(report.contains("applied MEMORY.md"), "{report}");
    assert_eq!(fs::read_to_string(&memory)?, "project memory v2");
    Ok(())
}
