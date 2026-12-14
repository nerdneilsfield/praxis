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

fn once(reply: Value) -> Fixture {
    Fixture {
        replies: VecDeque::from([reply]),
        requests: vec![],
    }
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
    set_project_trust(&state, &workspace, true)?;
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
    assert_eq!(seqs, vec![1, 2, 3, 4]);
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
    let listed = cli(&workspace, &["session", "list"])?;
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
    let elsewhere = cli(&other, &["session", "list"])?;
    let elsewhere = String::from_utf8(elsewhere.stdout)?;
    assert!(
        elsewhere.contains(&other_id) && !elsewhere.contains(&id),
        "{elsewhere}"
    );
    for args in [&["resume", &id][..], &["status", "--session", &id]] {
        let output = cli(&other, args)?;
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("workspace"));
    }
    let refused = cli(&other, &["session", "reload", &id])?;
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("workspace"));
    let reloaded = cli(&workspace, &["session", "reload", &id])?;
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

#[test]
fn a2_refine_confirmation_scope_and_no_tools() -> Result<()> {
    let root = env::temp_dir().join(format!(
        "praxis-refine-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    let workspace = root.join("work");
    let global = root.join("config");
    let state = root.join("state");
    let memories = workspace.join(".praxis/memories");
    fs::create_dir_all(&memories)?;
    fs::create_dir_all(global.join("memories"))?;
    fs::write(
        global.join("config.toml"),
        "[model]\nname='local'\nbase_url='http://127.0.0.1:1/v1'\napi_key_env=''\n\
         [memory]\nwarn_lines=2\nwarn_tokens=4\n",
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
    assert_eq!(model.requests[0]["tools"][0]["name"], "execute");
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

    // Paths outside the memory directory, other file types, links and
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
        "hard.md",
        "a\nb.md",
    ] {
        let mut model = once(proposal(json!([{"path": name, "content": "forged"}])));
        let mut script = Script::new(&[true]);
        let outcome = session.refine(&config, &mut model, false, &mut script);
        assert!(outcome.is_err(), "{name}");
        assert!(script.seen.is_empty(), "{name}");
    }
    assert_eq!(
        fs::read_to_string(workspace.join("AGENTS.md"))?,
        "project agents v1"
    );
    assert!(!memories.join("sub").exists());
    assert!(!memories.join("notes.txt").exists());

    // A tool call that arrives anyway is refused and never executed.
    let mut model = once(call(
        "c1",
        "await praxis.shell('printf refine >> runs.txt')",
    ));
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

    // The snapshot is untouched and the proposals stay in the conversation.
    let mut model = once(reply("after"));
    assert_eq!(session.turn(&mut model, "zeta")?, "after");
    let sent = instructions(&model.requests[0]);
    assert!(
        sent.contains("project memory v1") && sent.contains("global memory v1"),
        "{sent}"
    );
    assert!(!sent.contains("v2") && !sent.contains("v3"), "{sent}");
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
    assert_eq!(snapshots, 1);
    Ok(())
}

/// A model that changes the project while it answers its first request.
struct Touching {
    inner: Fixture,
    file: Option<PathBuf>,
}

impl Provider for Touching {
    fn respond(&mut self, request: Value) -> Result<ProviderResponse> {
        if let Some(file) = self.file.take() {
            fs::write(file, "changed while the model was answering\n")?;
        }
        self.inner.respond(request)
    }
}

fn touching(replies: Vec<Value>, file: Option<PathBuf>) -> Touching {
    Touching {
        inner: Fixture {
            replies: VecDeque::from(replies),
            requests: vec![],
        },
        file,
    }
}

#[test]
fn a3_project_check_runs_once_and_repairs_once() -> Result<()> {
    let root = env::temp_dir().join(format!(
        "praxis-check-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    let workspace = root.join("work");
    let global = root.join("config");
    // The state directory sits inside the project, so the logs and the
    // database of the session must not count as project changes.
    let state = workspace.join(".state");
    let counter = root.join("runs.txt");
    let script = root.join("fail.sh");
    fs::create_dir_all(workspace.join(".praxis/memories"))?;
    fs::create_dir_all(global.join("memories"))?;
    fs::write(&script, "#!/bin/sh\necho ran >> \"$1\"\nexit 1\n")?;
    fs::write(
        global.join("config.toml"),
        "[model]\nname='local'\nbase_url='http://127.0.0.1:1/v1'\napi_key_env=''\n",
    )?;
    fs::write(global.join("AGENTS.md"), "global agents")?;
    fs::write(global.join("memories/MEMORY.md"), "global memory")?;
    fs::write(workspace.join("AGENTS.md"), "project agents")?;
    fs::write(
        workspace.join(".praxis/memories/MEMORY.md"),
        "project memory",
    )?;

    // A repository with a file that is already dirty, a deleted file and an
    // untracked one.
    let git = |args: &[&str]| -> Result<()> {
        let out = Command::new("git")
            .args([
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "user.name=test",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(&workspace)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .output()?;
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(())
    };
    fs::write(workspace.join("tracked.txt"), "one\n")?;
    fs::write(workspace.join("gone.txt"), "bye\n")?;
    git(&["init", "-q"])?;
    git(&["add", "tracked.txt", "gone.txt"])?;
    git(&["commit", "-q", "-m", "init"])?;
    let tracked = workspace.join("tracked.txt");
    fs::write(&tracked, "two\n")?;
    fs::remove_file(workspace.join("gone.txt"))?;
    fs::write(workspace.join("untracked.txt"), "new\n")?;

    // A check that always fails and keeps its own count outside the project.
    let project = workspace.join(".praxis/project.toml");
    let check = |rounds: u8| {
        format!(
            "[check]\ncommand=['/bin/sh',{:?},{:?}]\nrepair_rounds={rounds}\n",
            script.display().to_string(),
            counter.display().to_string()
        )
    };
    fs::write(&project, check(0))?;
    set_project_trust(&state, &workspace, true)?;
    let config = Config::load(Options {
        workspace: Some(workspace.clone()),
        config: Some(global.join("config.toml")),
        state_dir: Some(state.clone()),
        ..Default::default()
    })?;
    let runs = || -> Result<usize> {
        Ok(fs::read_to_string(&counter)
            .unwrap_or_default()
            .lines()
            .count())
    };
    let mut session = Session::create(&config)?;
    let id = session.id().to_owned();

    // A turn that changes nothing never runs the check, not even the first one.
    let mut model = touching(vec![reply("one")], None);
    assert_eq!(session.turn(&mut model, "alpha")?, "one");
    assert_eq!(model.inner.requests.len(), 1);
    assert_eq!(runs()?, 0);

    // The file that was already dirty changes while the model answers: the
    // closing check runs once.
    let mut model = touching(vec![reply("two")], Some(tracked.clone()));
    let out = session.turn(&mut model, "beta")?;
    assert_eq!(model.inner.requests.len(), 1);
    assert!(
        out.starts_with("two") && out.contains("check failed: exit code 1"),
        "{out}"
    );
    let log = out.split("log ").nth(1).expect("log path").trim();
    assert!(Path::new(log).exists(), "{log}");
    assert_eq!(runs()?, 1);

    // An edit between two turns belongs to no turn, so nothing runs.
    fs::write(&tracked, "changed between turns\n")?;
    let mut model = touching(vec![reply("three")], None);
    assert_eq!(session.turn(&mut model, "gamma")?, "three");
    assert_eq!(runs()?, 1);

    // The repair round is read from the project file at the start of the turn.
    // The failure goes back to the model of this session once, with its tools,
    // and the check runs once more.
    fs::write(&project, check(1))?;
    let mut model = touching(
        vec![reply("four"), reply("repaired")],
        Some(tracked.clone()),
    );
    let out = session.turn(&mut model, "delta")?;
    assert_eq!(model.inner.requests.len(), 2);
    assert_eq!(runs()?, 3);
    assert_eq!(out.matches("check failed: exit code 1").count(), 2, "{out}");
    let asked = model.inner.requests[1]["input"].as_array().expect("input");
    assert!(
        asked
            .last()
            .and_then(|last| last["content"].as_str())
            .is_some_and(
                |text| text.contains("project check failed") && text.contains("exit code 1")
            ),
        "{asked:?}"
    );

    // Both runs stay in the turn of the prompt, and the turn ends once.
    let db = Connection::open(state.join("history.db"))?;
    let turn: String = db.query_row(
        "SELECT turn_id FROM events WHERE session_id=?1 ORDER BY seq DESC LIMIT 1",
        [&id],
        |r| r.get(0),
    )?;
    let kinds: Vec<String> = {
        let mut stmt =
            db.prepare("SELECT kind FROM events WHERE session_id=?1 AND turn_id=?2 ORDER BY seq")?;
        stmt.query_map(params![id, turn], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    assert_eq!(
        kinds.iter().filter(|kind| *kind == "project_check").count(),
        2,
        "{kinds:?}"
    );
    assert_eq!(
        kinds.iter().filter(|kind| *kind == "turn_finished").count(),
        1,
        "{kinds:?}"
    );
    let finished: i64 = db.query_row(
        "SELECT COUNT(*) FROM events WHERE session_id=?1 AND kind='turn_finished'",
        [&id],
        |r| r.get(0),
    )?;
    assert_eq!(finished, 4);
    // The record of the turn carries the text the turn returned.
    let recorded: String = db.query_row(
        "SELECT payload FROM events WHERE session_id=?1 AND kind='turn_finished' \
         ORDER BY seq DESC LIMIT 1",
        [&id],
        |r| r.get(0),
    )?;
    let recorded: Value = serde_json::from_str(&recorded)?;
    assert_eq!(recorded["text"], out);

    // The repair round is replayed with the conversation, the records of the
    // checks are not, and a turn without a change still runs nothing.
    drop(session);
    let mut resumed = Session::resume(&config, &id)?;
    let mut model = touching(vec![reply("resumed")], None);
    assert_eq!(resumed.turn(&mut model, "zeta")?, "resumed");
    let input = model.inner.requests[0]["input"].as_array().expect("input");
    assert!(
        input.iter().any(|item| item["content"]
            .as_str()
            .is_some_and(|text| text.contains("project check failed"))),
        "{input:?}"
    );
    assert!(
        input
            .iter()
            .any(|item| item["content"][0]["text"].as_str() == Some("repaired")),
        "{input:?}"
    );
    assert!(
        !input.iter().any(|item| item.get("round").is_some()),
        "{input:?}"
    );
    assert_eq!(runs()?, 3);

    // A directory that is not a repository is compared the same way. A link
    // is recorded by its own target and never followed, and a FIFO is never
    // opened, so the walk cannot block.
    let plain = root.join("plain");
    let outside = root.join("outside.txt");
    fs::create_dir_all(plain.join(".praxis/memories"))?;
    fs::write(plain.join(".praxis/project.toml"), check(0))?;
    fs::write(plain.join("notes.md"), "notes\n")?;
    fs::write(&outside, "outside\n")?;
    std::os::unix::fs::symlink(&outside, plain.join("link.md"))?;
    assert!(
        Command::new("mkfifo")
            .arg(plain.join("pipe"))
            .status()?
            .success()
    );
    set_project_trust(&plain.join(".state"), &plain, true)?;
    let plain_config = Config::load(Options {
        workspace: Some(plain.clone()),
        config: Some(global.join("config.toml")),
        state_dir: Some(plain.join(".state")),
        ..Default::default()
    })?;
    let mut session = Session::create(&plain_config)?;
    let mut model = touching(vec![reply("behind the link")], Some(outside));
    assert_eq!(session.turn(&mut model, "alpha")?, "behind the link");
    assert_eq!(runs()?, 3);
    let mut model = touching(vec![reply("in the tree")], Some(plain.join("notes.md")));
    let out = session.turn(&mut model, "beta")?;
    assert!(out.contains("check failed: exit code 1"), "{out}");
    assert_eq!(runs()?, 4);
    Ok(())
}

#[test]
fn a4_linked_entry_is_refused_before_it_is_read() -> Result<()> {
    let root = env::temp_dir().join(format!(
        "praxis-linked-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    let workspace = root.join("work");
    let global = root.join("config");
    let state = root.join("state");
    let memories = workspace.join(".praxis/memories");
    let memory = memories.join("MEMORY.md");
    fs::create_dir_all(&memories)?;
    fs::create_dir_all(global.join("memories"))?;
    fs::write(
        global.join("config.toml"),
        "[model]\nname='local'\nbase_url='http://127.0.0.1:1/v1'\napi_key_env=''\n\
         [memory]\nwarn_lines=2\nwarn_tokens=4\n",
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
    assert!(session.reload(&config).is_err(), "reload read the link");
    assert!(Session::create(&config).is_err(), "create read the link");
    assert_eq!(events()?, before, "the history gained events");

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
    assert!(session.reload(&config).is_err(), "reload read the link");
    assert!(Session::create(&config).is_err(), "create read the link");
    assert_eq!(events()?, before, "the history gained events");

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
