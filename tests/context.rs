use praxis::{
    Provider, ProviderResponse, Result, Session,
    config::{Config, Options},
};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{collections::VecDeque, fs, path::Path};

struct Fixture {
    replies: VecDeque<Value>,
    compactions: VecDeque<Value>,
    requests: Vec<Value>,
}

impl Provider for Fixture {
    fn respond(&mut self, request: Value) -> Result<ProviderResponse> {
        self.requests.push(request.clone());
        let queue = if request["tool_choice"] == "none" {
            &mut self.compactions
        } else {
            &mut self.replies
        };
        let reply = queue.pop_front().ok_or("unexpected model request")?;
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

fn root(name: &str) -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix(&format!("praxis-context-{name}-"))
        .tempdir()
        .unwrap()
}

fn config(root: &Path, window: Option<usize>) -> Result<Config> {
    config_auto(root, window, 0.0)
}

fn config_auto(root: &Path, window: Option<usize>, auto_compact: f64) -> Result<Config> {
    let workspace = root.join("work");
    let config_dir = root.join("config");
    fs::create_dir_all(&workspace)?;
    fs::create_dir_all(config_dir.join("memories"))?;
    fs::write(config_dir.join("memories/MEMORY.md"), "memory")?;
    let budget = window.map_or_else(String::new, |window| {
        format!("\ncontext_window={window}\nreserve_output_tokens=0")
    });
    fs::write(
        config_dir.join("config.toml"),
        format!(
            "[model]\nname='local'\nbase_url='http://127.0.0.1:1/v1'\napi_key_env=''{budget}\n[context]\nauto_compact={auto_compact}"
        ),
    )?;
    Config::load(Options {
        workspace: Some(workspace),
        config: Some(config_dir.join("config.toml")),
        state_dir: Some(root.join("state")),
        ..Default::default()
    })
}

fn values(input: &Value) -> &[Value] {
    input["input"].as_array().expect("request input")
}

fn last_user(input: &Value) -> Option<&str> {
    values(input)
        .iter()
        .rev()
        .find(|item| item["role"] == "user")
        .and_then(|item| item["content"].as_str())
}

#[test]
fn fold_and_unfold_keep_raw_outputs_and_session_state() -> Result<()> {
    let dir = root("fold");
    let root = dir.path();
    let config = config(root, Some(1000))?;
    let mut model = Fixture {
        replies: VecDeque::from([
            call("big", "printf '%08000d' 0"),
            reply("done"),
            reply("folded"),
            reply("expanded"),
        ]),
        compactions: VecDeque::new(),
        requests: vec![],
    };
    let mut session = Session::create(&config)?;
    session.turn(&mut model, "first")?;
    let original = model.requests[1]["input"][2]["output"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(original.len() > 8000);
    assert!(
        model.requests[1]["meter"]
            .as_str()
            .unwrap()
            .contains("context ~")
    );
    let id = session.id().to_owned();
    session.fold(None)?;
    drop(session);
    let mut session = Session::resume(&config, &id)?;
    session.turn(&mut model, "inspect")?;
    let folded: Value =
        serde_json::from_str(model.requests[2]["input"][2]["output"].as_str().unwrap())?;
    assert_eq!(
        folded["outputId"],
        serde_json::from_str::<Value>(&original)?["outputId"]
    );
    assert!(folded["seq"].is_number());
    session.fold(Some(0))?;
    session.turn(&mut model, "continue")?;
    assert_eq!(model.requests[3]["input"][2]["output"], original);
    Ok(())
}

#[test]
fn long_secondary_compaction_keeps_initial_recent_and_source() -> Result<()> {
    let constraint = "Keep the wire format unchanged.";
    let assert_constraint = |request: &Value| {
        assert_eq!(
            values(request)
                .iter()
                .filter(|item| item["role"] == "user" && item["content"] == constraint)
                .count(),
            1
        );
    };
    let dir = root("secondary-summary");
    let root = dir.path();
    let config = config(root, None)?;
    let mut model = Fixture {
        replies: VecDeque::from([
            reply(&long("first analysis")),
            reply("short two"),
            reply(&long("more analysis")),
            reply("short four"),
            reply("short five"),
            reply("short six"),
        ]),
        compactions: VecDeque::from([
            reply("GOAL initial goal\nDECISIONS first handoff\nNEXT continue"),
            reply("GOAL initial goal\nDECISIONS second handoff\nNEXT finish"),
        ]),
        requests: vec![],
    };
    let mut session = Session::create(&config)?;
    let id = session.id().to_owned();
    session.turn(&mut model, "initial goal")?;
    session.turn(&mut model, constraint)?;
    session.turn(&mut model, "third request")?;

    let first = session.compact(&mut model)?;
    let previous_request = &model.requests[model.requests.len() - 2];
    let first_request = model.requests.last().unwrap();
    assert_eq!(first_request["tool_choice"], "none");
    assert_eq!(
        first_request["instructions"],
        previous_request["instructions"]
    );
    assert_eq!(first_request["tools"], previous_request["tools"]);
    assert!(
        values(first_request).starts_with(values(previous_request)),
        "compaction did not reuse the previous request history prefix"
    );
    assert_eq!(values(first_request).last().unwrap()["role"], "user");
    assert!(
        last_user(first_request)
            .unwrap()
            .contains("handoff summary")
    );
    assert!(first.compacted_through_seq.is_some());

    session.turn(&mut model, "fourth request")?;
    assert_constraint(model.requests.last().unwrap());
    session.turn(&mut model, "fifth request")?;
    let second = session.compact(&mut model)?;
    assert!(second.compacted_through_seq > first.compacted_through_seq);
    let usage = session.usage_report()?;
    assert!(
        usage.contains("7 requests incl. subagents · 2 local compactions"),
        "{usage}"
    );
    assert!(usage.contains("cached unknown"), "{usage}");
    let second_request = model.requests.last().unwrap();
    assert_constraint(second_request);
    assert!(second_request.to_string().contains("first handoff"));
    assert!(second_request.to_string().contains("fourth request"));

    let db = Connection::open(root.join("state/history.db"))?;
    let payload_json: String = db.query_row(
        "SELECT payload FROM events WHERE session_id=?1 AND kind='context_compact' ORDER BY seq DESC LIMIT 1",
        [&id],
        |row| row.get(0),
    )?;
    let payload: Value = serde_json::from_str(&payload_json)?;
    let mut keys = payload
        .as_object()
        .expect("checkpoint payload")
        .keys()
        .map(String::as_str)
        .collect::<Vec<_>>();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "auto",
            "duration_ms",
            "emergency",
            "estimated_after",
            "estimated_before",
            "from_seq",
            "reason",
            "retained_user_seqs",
            "start_seq",
            "summary",
            "tail_start_seq",
            "to_seq"
        ]
    );
    assert!(
        payload["summary"]
            .as_str()
            .unwrap()
            .contains("second handoff")
    );
    drop(db);
    drop(session);

    let mut resumed = Session::resume(&config, &id)?;
    resumed.turn(&mut model, "after reopen")?;
    let restored = model.requests.last().unwrap();
    assert_constraint(restored);
    assert!(restored.to_string().contains("second handoff"));
    assert_eq!(
        values(restored)
            .iter()
            .filter(|item| item["content"] == "fourth request")
            .count(),
        1
    );
    assert_eq!(values(restored)[0]["role"], "user");
    assert_eq!(last_user(restored), Some("after reopen"));
    Ok(())
}

#[test]
fn model_can_fold_previous_outputs_and_set_one_call_timeout() -> Result<()> {
    let dir = root("model-fold");
    let root = dir.path();
    let config = config(root, None)?;
    let mut wait = call("wait", "");
    wait["output"][0]["arguments"]=json!({"timeout_ms":2500,"command":concat!(env!("CARGO_BIN_EXE_praxis")," host session fold >/dev/null; echo partial; sleep 20")}).to_string().into();
    let mut model = Fixture {
        replies: VecDeque::from([call("one", "echo earlier"), wait, reply("continued")]),
        compactions: VecDeque::new(),
        requests: vec![],
    };
    let mut session = Session::create(&config)?;
    assert_eq!(session.turn(&mut model, "start")?, "continued");
    let input = values(&model.requests[2]);
    let folded: Value = serde_json::from_str(input[2]["output"].as_str().unwrap())?;
    let timeout: Value = serde_json::from_str(input[4]["output"].as_str().unwrap())?;
    assert_eq!(timeout["timedOut"], true);
    assert_eq!(folded["folded"], true);
    let db = Connection::open(root.join("state/history.db"))?;
    let path: String = db.query_row(
        "SELECT path FROM artifacts WHERE id=?1",
        [timeout["outputId"].as_str().unwrap()],
        |r| r.get(0),
    )?;
    assert_eq!(
        fs::read_to_string(root.join("state").join(path))?,
        "partial\n"
    );
    Ok(())
}

#[test]
fn explicit_compaction_persists_boundaries_without_changing_events() -> Result<()> {
    let dir = root("explicit");
    let root = dir.path();
    let config = config(root, None)?;
    let mut model = Fixture {
        replies: VecDeque::from([reply("one"), reply("two")]),
        compactions: VecDeque::from([call("bad", "return 'must not run'")]),
        requests: vec![],
    };
    let mut session = Session::create(&config)?;
    let id = session.id().to_owned();
    session.turn(&mut model, "only turn")?;
    let requests = model.requests.len();
    let before = session.context_stats()?;
    assert_eq!(session.compact(&mut model)?, before);
    assert_eq!(model.requests.len(), requests);

    session.turn(&mut model, "second turn")?;
    // The tool call goes back to the model; the script then runs out.
    let error = session.compact(&mut model).unwrap_err().to_string();
    assert!(error.contains("unexpected model request"), "{error}");
    assert!(
        model
            .requests
            .last()
            .unwrap()
            .to_string()
            .contains("Tools cannot run during compaction"),
        "{:?}",
        model.requests.last()
    );
    let db = Connection::open(root.join("state/history.db"))?;
    let count: i64 = db.query_row(
        "SELECT COUNT(*) FROM events WHERE session_id=?1 AND kind='context_compact'",
        [&id],
        |row| row.get(0),
    )?;
    assert_eq!(count, 0);
    Ok(())
}

#[test]
fn compaction_that_does_not_shorten_context_is_not_recorded() -> Result<()> {
    let dir = root("no-benefit");
    let root = dir.path();
    let config = config(root, None)?;
    let mut model = Fixture {
        replies: VecDeque::from([reply("one"), reply("two")]),
        compactions: VecDeque::from([reply(&"x".repeat(10_000))]),
        requests: vec![],
    };
    let mut session = Session::create(&config)?;
    let id = session.id().to_owned();
    session.turn(&mut model, "a")?;
    session.turn(&mut model, "b")?;
    let before = session.context_stats()?;
    let after = session.compact(&mut model)?;
    assert_eq!(before, after);
    let db = Connection::open(root.join("state/history.db"))?;
    let count: i64 = db.query_row(
        "SELECT COUNT(*) FROM events WHERE session_id=?1 AND kind='context_compact'",
        [&id],
        |row| row.get(0),
    )?;
    assert_eq!(count, 0);
    Ok(())
}

fn long(label: &str) -> String {
    format!("{label} {}", "filler ".repeat(600))
}

fn tool_output<'a>(request: &'a Value, call_id: &str) -> &'a str {
    values(request)
        .iter()
        .find(|item| item["type"] == "function_call_output" && item["call_id"] == call_id)
        .and_then(|item| item["output"].as_str())
        .unwrap_or_else(|| panic!("no output for {call_id}"))
}

#[test]
fn compaction_after_a_fold_restores_the_kept_turn_unfolded() -> Result<()> {
    let dir = root("fold-compact");
    let root = dir.path();
    let config = config(root, None)?;
    let mut model = Fixture {
        replies: VecDeque::from([
            reply("r1"),
            reply("r2"),
            call("tail", "printf '%03000d' 0"),
            reply("r3"),
            reply("r4"),
            reply("r5"),
        ]),
        compactions: VecDeque::from([reply("SUMMARY of the first two requests")]),
        requests: vec![],
    };
    let mut session = Session::create(&config)?;
    session.turn(&mut model, &long("first"))?;
    session.turn(&mut model, &long("second"))?;
    session.turn(&mut model, "third")?;
    let original = tool_output(&model.requests[3], "tail").to_owned();
    assert!(original.len() > 3000);

    // Compaction reads the working view, where the kept turn is folded.
    session.fold(None)?;
    assert!(session.context_report()?.contains("folded through"));
    session.compact(&mut model)?;
    let folded: Value = serde_json::from_str(tool_output(model.requests.last().unwrap(), "tail"))?;
    assert_eq!(folded["folded"], true);

    // The checkpoint covers the older turns and ends the fold: the kept turn
    // comes back verbatim.
    assert!(session.context_report()?.contains("compacted through seq"));
    assert!(!session.context_report()?.contains("folded through"));
    session.turn(&mut model, "fourth")?;
    let request = model.requests.last().unwrap();
    assert!(request.to_string().contains("SUMMARY of the first two"));
    assert!(!request["input"].to_string().contains("filler"));
    assert_eq!(tool_output(request, "tail"), original);

    // A later fold applies to the new window only.
    session.fold(None)?;
    session.turn(&mut model, "fifth")?;
    let folded: Value = serde_json::from_str(tool_output(model.requests.last().unwrap(), "tail"))?;
    assert_eq!(folded["folded"], true);
    Ok(())
}

#[test]
fn a_failed_compaction_keeps_the_previous_checkpoint() -> Result<()> {
    let dir = root("failed-compact");
    let root = dir.path();
    let config = config(root, None)?;
    let mut model = Fixture {
        replies: VecDeque::from([
            reply("r1"),
            reply("r2"),
            reply("r3"),
            reply("r4"),
            reply("r5"),
            reply("r6"),
        ]),
        compactions: VecDeque::from([
            reply("FIRST checkpoint"),
            call("bad", "return 'must not run'"),
            reply(""),
        ]),
        requests: vec![],
    };
    let mut session = Session::create(&config)?;
    session.turn(&mut model, &long("one"))?;
    session.turn(&mut model, &long("two"))?;
    session.turn(&mut model, "three")?;
    session.compact(&mut model)?;
    let kept = session.context_stats()?;
    session.turn(&mut model, &long("four"))?;
    session.turn(&mut model, &long("five"))?;
    let before = session.context_stats()?.compacted_through_seq;
    assert_eq!(before, kept.compacted_through_seq);

    // A tool call and an empty reply each go back to the model, then the
    // script runs out and the compaction fails.
    let error = session.compact(&mut model).unwrap_err().to_string();
    assert!(error.contains("unexpected model request"), "{error}");
    assert!(
        model
            .requests
            .last()
            .unwrap()
            .to_string()
            .contains("Your reply had no text")
    );
    let db = Connection::open(root.join("state/history.db"))?;
    let (starts,failures):(i64,i64)=db.query_row("SELECT sum(kind='compact_started'),sum(kind='compact_failed' AND payload->>'duration_ms' IS NOT NULL) FROM events WHERE session_id=?1",[session.id()],|r|Ok((r.get(0)?,r.get(1)?)))?;
    assert_eq!((starts, failures), (2, 1));
    assert_eq!(session.context_stats()?.compacted_through_seq, before);
    session.turn(&mut model, "six")?;
    let request = model.requests.last().unwrap();
    assert_eq!(values(request)[0]["role"], "user");
    assert!(values(request)[0].to_string().contains("FIRST checkpoint"));
    assert!(request.to_string().contains("five"));
    Ok(())
}

#[test]
fn pinned_user_message_survives_compaction_once_until_unpinned() -> Result<()> {
    let dir = root("pin");
    let root = dir.path();
    let config = config(root, None)?;
    let mut model = Fixture {
        replies: VecDeque::from([
            reply("r1"),
            reply("r2"),
            reply("r3"),
            reply("r4"),
            reply("r5"),
            reply("r6"),
        ]),
        compactions: VecDeque::from([reply("SUMMARY of the early turns"), reply("SECOND SUMMARY")]),
        requests: vec![],
    };
    let mut session = Session::create(&config)?;
    session.turn(&mut model, &long("first"))?;
    session.turn(&mut model, &long("RULE-ALWAYS-FRENCH"))?;
    session.turn(&mut model, "third")?;
    let db = Connection::open(root.join("state/history.db"))?;
    let seq_of = |kind: &str, text: &str| -> rusqlite::Result<i64> {
        db.query_row(
            "SELECT seq FROM events WHERE kind=?1 AND payload LIKE ?2 ORDER BY seq LIMIT 1",
            [kind, &format!("%{text}%")],
            |row| row.get(0),
        )
    };
    let rule = seq_of("user_message", "RULE-ALWAYS-FRENCH")?;
    let count = |request: &Value| request.to_string().matches("RULE-ALWAYS-FRENCH").count();

    // Only a user message of this session can be pinned.
    assert!(session.pin(seq_of("model_output", "r2")?, true).is_err());
    assert!(session.pin(9999, true).is_err());

    // In the kept window the pinned text is shown once, where it already is.
    let report = session.pin(rule, true)?;
    assert!(
        report.contains(&format!("pinned seq {rule}: RULE-ALWAYS-FRENCH")),
        "{report}"
    );
    session.turn(&mut model, "fourth")?;
    assert_eq!(count(model.requests.last().unwrap()), 1);

    // Once a summary covers it, the original text and its seq stay beside the summary.
    session.compact(&mut model)?;
    session.turn(&mut model, &long("fifth"))?;
    let request = model.requests.last().unwrap();
    assert!(request.to_string().contains("SUMMARY of the early turns"));
    assert_eq!(count(request), 1);
    assert!(request.to_string().contains(&format!("seq {rule}")));

    model.replies.push_back(reply("r7"));
    session.turn(&mut model, "sixth")?;
    session.compact(&mut model)?;
    let id = session.id().to_owned();
    drop(session);
    let mut session = Session::resume(&config, &id)?;
    let restored = session.context_stats()?;
    assert!(restored.compacted_through_seq.is_some());
    model.replies.push_back(reply("r8"));
    session.turn(&mut model, "after restart")?;
    let request = model.requests.last().unwrap();
    assert!(request.to_string().contains("SECOND SUMMARY"));
    assert_eq!(count(request), 1);

    // Unpinning changes only later views.
    let report = session.pin(rule, false)?;
    assert!(!report.contains("pinned seq"), "{report}");
    session.turn(&mut model, "after unpin")?;
    assert_eq!(count(model.requests.last().unwrap()), 0);

    // Pin events belong to no turn, so turn numbering does not skip.
    let mut statement =
        db.prepare("SELECT turn_id FROM events WHERE kind='user_message' ORDER BY seq")?;
    let turns = statement
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    assert_eq!(turns, ["t1", "t2", "t3", "t4", "t5", "t6", "t7", "t8"]);
    let pins: i64 = db.query_row(
        "SELECT COUNT(*) FROM events WHERE turn_id='context-pin' AND kind IN ('message_pinned','message_unpinned')",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(pins, 2);
    Ok(())
}

#[test]
fn compaction_checks_unfolded_tail_and_pinned_messages_against_budget() -> Result<()> {
    let dir = root("budget-pinned");
    let root = dir.path();
    let cfg = config(root, Some(2200))?;
    let mut model = Fixture {
        replies: VecDeque::from([
            reply("r1"),
            reply("r2"),
            call("tail", "printf '%04000d' 0"),
            reply("r3"),
        ]),
        compactions: VecDeque::from([reply("SUMMARY"), reply("SUMMARY")]),
        requests: vec![],
    };
    let mut session = Session::create(&cfg)?;
    let pinned_text = "x".repeat(4000);
    // Replacing the first turn must save more than unfolding the 4K tail costs.
    session.turn(&mut model, &long("first").repeat(2))?;
    session.turn(&mut model, &pinned_text)?;
    let db = Connection::open(root.join("state/history.db"))?;
    let seq: i64 = db.query_row(
        "SELECT seq FROM events WHERE kind='user_message' ORDER BY seq DESC LIMIT 1",
        [],
        |row| row.get(0),
    )?;
    session.pin(seq, true)?;
    session.turn(&mut model, "tail")?;
    session.fold(None)?;

    let error = session.compact(&mut model).unwrap_err().to_string();
    assert!(
        error.contains("exceeding the 2.2K-token input budget"),
        "{error}"
    );
    let count: i64 = db.query_row(
        "SELECT COUNT(*) FROM events WHERE session_id=?1 AND kind='context_compact'",
        [session.id()],
        |row| row.get(0),
    )?;
    assert_eq!(count, 0);
    Ok(())
}

fn compact_events(root: &Path, id: &str) -> Result<Vec<Value>> {
    let db = Connection::open(root.join("state/history.db"))?;
    let mut statement = db.prepare(
        "SELECT payload FROM events WHERE session_id=?1 AND kind='context_compact' ORDER BY seq",
    )?;
    let rows = statement.query_map([id], |row| row.get::<_, String>(0))?;
    rows.map(|row| Ok(serde_json::from_str(&row?)?)).collect()
}

#[test]
fn model_requested_compaction_runs_before_the_next_request_of_the_turn() -> Result<()> {
    let dir = root("model-compact");
    let root = dir.path();
    let config = config(root, None)?;
    let mut model = Fixture {
        replies: VecDeque::from([
            reply("one"),
            call(
                "c",
                "praxis host session compact --instructions 'keep the codename'",
            ),
            reply("done"),
        ]),
        compactions: VecDeque::from([reply("SUMMARY-OF-FIRST")]),
        requests: vec![],
    };
    let mut session = Session::create(&config)?;
    let id = session.id().to_owned();
    session.turn(&mut model, &long("first"))?;
    session.turn(&mut model, "second")?;
    let handoff = model
        .requests
        .iter()
        .find(|request| request["tool_choice"] == "none")
        .expect("compaction request");
    assert!(last_user(handoff).unwrap().contains("keep the codename"));
    assert!(!handoff["input"].to_string().contains("second"));
    let last = model.requests.last().unwrap().to_string();
    assert!(last.contains("SUMMARY-OF-FIRST"));
    assert!(!last.contains("first filler"));
    assert!(last.contains("second"));
    let events = compact_events(root, &id)?;
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["reason"], "model_request");
    Ok(())
}

#[test]
fn context_nearly_full_compacts_automatically_once() -> Result<()> {
    let dir = root("auto-compact");
    let root = dir.path();
    let config = config_auto(root, Some(2500), 0.1)?;
    let mut model = Fixture {
        replies: VecDeque::from([reply("one"), reply("two")]),
        compactions: VecDeque::from([reply("SUMMARY-OF-FIRST")]),
        requests: vec![],
    };
    let mut session = Session::create(&config)?;
    let id = session.id().to_owned();
    session.turn(&mut model, &long("first"))?;
    assert!(compact_events(root, &id)?.is_empty());
    session.turn(&mut model, "second")?;
    let events = compact_events(root, &id)?;
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["auto"], true);
    assert!(events[0]["duration_ms"].is_number());
    assert_eq!(events[0]["summary"], "SUMMARY-OF-FIRST");
    assert!(
        model
            .requests
            .last()
            .unwrap()
            .to_string()
            .contains("SUMMARY-OF-FIRST")
    );
    Ok(())
}

#[test]
fn recap_reads_compacted_command_without_an_extra_request() -> Result<()> {
    let dir = root("recap");
    let config = config(dir.path(), None)?;
    let mut session = Session::create(&config)?;
    let code = r#"archive, = await praxis.self.compactions()
p = archive["payload"]
assert p["summary"] == "saved handoff", archive
assert not await praxis.self.compactions(before=archive["seq"])
calls = await praxis.self.calls(after=p["from_seq"]-1, before=p["to_seq"]+1)
assert "lookup" in (await praxis.self.recap())
print("retrieved:", calls[0].command)"#;
    let mut model = Fixture {
        replies: VecDeque::from([
            call("original", "printf archived"),
            reply("done"),
            reply("second"),
            json!({"output":[{"type":"function_call","name":"python","call_id":"lookup","arguments":json!({"code":code}).to_string()}]}),
            reply("ok"),
        ]),
        compactions: VecDeque::from([reply("saved handoff")]),
        requests: vec![],
    };
    session.turn(&mut model, &long("first"))?;
    session.turn(&mut model, "second")?;
    session.compact(&mut model)?;
    session.turn(&mut model, "lookup")?;
    let output = tool_output(model.requests.last().unwrap(), "lookup");
    assert!(output.contains("retrieved: printf archived"), "{output}");
    assert_eq!(model.requests.len(), 6);
    Ok(())
}

#[test]
fn recap_preserves_the_automatic_checkpoint_after_a_failed_retry() -> Result<()> {
    let dir = root("recap-sequence");
    let config = config_auto(dir.path(), Some(8000), 0.1)?;
    let mut session = Session::create(&config)?;
    let mut model = Fixture {
        replies: VecDeque::from([reply("one"), reply("two"), reply("three")]),
        compactions: VecDeque::from([reply("manual"), reply("automatic")]),
        requests: vec![],
    };
    session.turn(&mut model, &long("first"))?;
    session.turn(&mut model, &long("second"))?;
    session.compact(&mut model)?;
    session.turn(&mut model, &long("third").repeat(8))?;
    let kept = session.context_stats()?.compacted_through_seq;
    assert!(session.turn(&mut model, "fourth").is_err());
    assert_eq!(session.context_stats()?.compacted_through_seq, kept);
    let events = compact_events(dir.path(), session.id())?;
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["reason"], "manual");
    assert_eq!(events[1]["reason"], "threshold");
    assert_eq!(events[1]["summary"], "automatic");
    Ok(())
}

#[test]
fn large_window_does_not_compact_at_140k_or_on_empty_replies() -> Result<()> {
    let dir = root("large-window-c1-c4");
    let root = dir.path();
    let workspace = root.join("work");
    let config_dir = root.join("config");
    fs::create_dir_all(&workspace)?;
    fs::create_dir_all(config_dir.join("memories"))?;
    fs::write(
        config_dir.join("config.toml"),
        "[model]\nname='local'\nbase_url='http://127.0.0.1:1/v1'\napi_key_env=''\ncontext_window=400000\nreserve_output_tokens=128000\n[context]\nauto_compact=0.1\n",
    )?;
    let cfg = Config::load(Options {
        workspace: Some(workspace),
        config: Some(config_dir.join("config.toml")),
        state_dir: Some(root.join("state")),
        ..Default::default()
    })?;
    assert_eq!(cfg.context_window, 400_000);
    assert_eq!(cfg.reserve_output_tokens, 128_000);
    assert_eq!(cfg.context.auto_compact, 0.1);

    let mut session = Session::create(&cfg)?;
    let id = session.id().to_owned();
    let big_140k = "a".repeat(560_000);
    let mut model = Fixture {
        replies: VecDeque::from([
            reply("first ok"),
            json!({"output":[]}),
            json!({"output":[]}),
            json!({"output":[]}),
        ]),
        compactions: VecDeque::new(),
        requests: vec![],
    };
    session.turn(&mut model, &big_140k)?;
    let err = session.turn(&mut model, "empty follow-up").unwrap_err();
    assert!(
        err.to_string().contains("empty responses repeatedly"),
        "{err}"
    );
    let db = Connection::open(root.join("state/history.db"))?;
    let starts: i64 = db.query_row(
        "SELECT COUNT(*) FROM events WHERE session_id=?1 AND kind='compact_started'",
        [&id],
        |row| row.get(0),
    )?;
    assert_eq!(starts, 0);
    Ok(())
}

#[test]
fn context_status_is_ephemeral_updates_after_compact_and_stays_out_of_history() -> Result<()> {
    let dir = root("ephem-c7");
    let root = dir.path();
    let workspace = root.join("work");
    let config_dir = root.join("config");
    fs::create_dir_all(&workspace)?;
    fs::create_dir_all(config_dir.join("memories"))?;
    fs::write(
        config_dir.join("config.toml"),
        "[model]\nname='local'\nbase_url='http://127.0.0.1:1/v1'\napi_key_env=''\ncontext_window=400000\nreserve_output_tokens=128000\n[context]\nauto_compact=0.1\n",
    )?;
    let cfg = Config::load(Options {
        workspace: Some(workspace),
        config: Some(config_dir.join("config.toml")),
        state_dir: Some(root.join("state")),
        ..Default::default()
    })?;
    let mut session = Session::create(&cfg)?;
    let id = session.id().to_owned();
    let mut model = Fixture {
        replies: VecDeque::from([
            reply("one"),
            call(
                "c",
                "praxis host session compact --instructions 'keep marker'",
            ),
            reply("two"),
        ]),
        compactions: VecDeque::from([reply("COMPACTED-SUMMARY")]),
        requests: vec![],
    };
    session.turn(&mut model, &long("first").repeat(20))?;
    session.turn(&mut model, "second")?;

    let first_status = &model.requests[0]["context_status"];
    assert_eq!(first_status["window"], 400_000);
    assert_eq!(first_status["auto_compact_at"], 360_000);
    assert_eq!(first_status["max_output"], 128_000);
    assert!(first_status.get("measured_input").is_none());

    let compact_req = model
        .requests
        .iter()
        .find(|r| r["tool_choice"] == "none")
        .expect("compaction request");
    assert!(compact_req.get("context_status").is_none());
    assert!(
        !compact_req["input"].to_string().contains("context_status"),
        "context_status leaked into compaction input"
    );

    let after_status = &model.requests.last().unwrap()["context_status"];
    assert!(
        after_status["estimated_input"].as_u64().unwrap()
            < first_status["estimated_input"].as_u64().unwrap(),
        "expected status to reflect smaller context after compaction: before={first_status} after={after_status}"
    );
    assert!(after_status.get("measured_input").is_none());

    let db = Connection::open(root.join("state/history.db"))?;
    let mut stmt = db.prepare(
        "SELECT kind, payload FROM events WHERE session_id=?1 AND (instr(payload, '[context_status ') > 0 OR instr(payload, '\"context_status\"') > 0)",
    )?;
    let leaked: Vec<(String, String)> = stmt
        .query_map([&id], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    assert!(leaked.is_empty(), "leaked events: {leaked:?}");
    Ok(())
}

#[test]
fn python_context_status_is_readonly_and_returns_budget_fields() -> Result<()> {
    let dir = root("py-status-c8");
    let root = dir.path();
    let workspace = root.join("work");
    let config_dir = root.join("config");
    fs::create_dir_all(&workspace)?;
    fs::create_dir_all(config_dir.join("memories"))?;
    fs::write(
        config_dir.join("config.toml"),
        "[model]\nname='local'\nbase_url='http://127.0.0.1:1/v1'\napi_key_env=''\ncontext_window=400000\nreserve_output_tokens=128000\n[context]\nauto_compact=0.1\n",
    )?;
    let cfg = Config::load(Options {
        workspace: Some(workspace),
        config: Some(config_dir.join("config.toml")),
        state_dir: Some(root.join("state")),
        ..Default::default()
    })?;
    let mut session = Session::create(&cfg)?;
    let id = session.id().to_owned();
    let code = r#"import json
s = await praxis.context.status()
assert s.window == 400000, s
assert s.auto_compact_at == 360000, s
assert s.max_output == 128000, s
assert s.current_output_budget == 128000, s
assert s.measured_input is None, s
assert s.remaining_before_compact == 360000 - s.estimated_input, s
assert s.last_compaction is None, s
print("STATUS_OK", s.estimated_input)"#;
    let mut model = Fixture {
        replies: VecDeque::from([
            json!({"output":[{"type":"function_call","name":"python","call_id":"st","arguments":json!({"code":code}).to_string()}]}),
            reply("done"),
        ]),
        compactions: VecDeque::new(),
        requests: vec![],
    };
    session.turn(&mut model, "check status")?;
    let output = tool_output(model.requests.last().unwrap(), "st");
    assert!(output.contains("STATUS_OK"), "{output}");
    assert_eq!(model.requests.len(), 2);
    let db = Connection::open(root.join("state/history.db"))?;
    let compacts: i64 = db.query_row(
        "SELECT COUNT(*) FROM events WHERE session_id=?1 AND kind IN ('compact_started','context_compact')",
        [&id],
        |row| row.get(0),
    )?;
    assert_eq!(compacts, 0);
    Ok(())
}
