use praxis::{
    Provider, ProviderResponse, Result, Session,
    config::{Config, Options},
};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    env, fs,
    path::{Path, PathBuf},
};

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

fn root(name: &str) -> PathBuf {
    env::temp_dir().join(format!(
        "praxis-context-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}

fn config(root: &Path, window: Option<usize>) -> Result<Config> {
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
        format!("[model]\nname='local'\nbase_url='http://127.0.0.1:1/v1'\napi_key_env=''{budget}"),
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
fn small_budget_trims_then_compacts_complete_turns() -> Result<()> {
    let root = root("budget");
    let default = config(&root, None)?;
    let baseline = Session::create(&default)?.context_stats()?.estimated_tokens;
    let config = config(&root, Some(baseline + 500))?;
    let mut model = Fixture {
        replies: VecDeque::from([
            call("c1", "return {outputId:'keep-1', blob:'1'.repeat(8000)}"),
            reply(&format!("one {}", "a".repeat(900))),
            call("c2", "return {outputId:'keep-2', blob:'2'.repeat(8000)}"),
            reply(&format!("two {}", "b".repeat(900))),
            call("c3", "return {outputId:'keep-3', blob:'3'.repeat(1200)}"),
            reply(&format!("three {}", "c".repeat(900))),
            reply("four"),
        ]),
        compactions: VecDeque::new(),
        requests: vec![],
    };
    let mut session = Session::create(&config)?;
    session.turn(&mut model, "first task")?;
    session.turn(&mut model, "second task")?;
    session.turn(&mut model, "third task")?;
    session.turn(&mut model, "current request")?;

    let current = model
        .requests
        .iter()
        .find(|request| last_user(request) == Some("current request"))
        .ok_or("current request missing")?;
    let input = values(current);
    assert_eq!(input[0]["role"], "user");
    let hinted = input
        .iter()
        .filter_map(|item| item["content"][0]["text"].as_str())
        .find(|text| text.starts_with("Earlier complete turns were omitted"))
        .ok_or("history range hint missing")?;
    assert!(hinted.contains("first task"), "{hinted}");
    assert!(!current.to_string().contains("用户要求摘录"));
    assert_eq!(last_user(current), Some("current request"));

    let mut calls = input
        .iter()
        .filter(|item| item["type"] == "function_call")
        .filter_map(|item| item["call_id"].as_str())
        .collect::<Vec<_>>();
    let mut outputs = input
        .iter()
        .filter(|item| item["type"] == "function_call_output")
        .filter_map(|item| item["call_id"].as_str())
        .collect::<Vec<_>>();
    calls.sort_unstable();
    outputs.sort_unstable();
    assert_eq!(calls, outputs);
    Ok(())
}

#[test]
fn long_secondary_compaction_keeps_initial_recent_and_source() -> Result<()> {
    let root = root("secondary-summary");
    let config = config(&root, None)?;
    let mut model = Fixture {
        replies: VecDeque::from([
            reply("short one"),
            reply("short two"),
            reply("short three"),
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
    session.turn(&mut model, "second request")?;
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
    session.turn(&mut model, "fifth request")?;
    let second = session.compact(&mut model)?;
    assert!(second.compacted_through_seq > first.compacted_through_seq);
    let usage = session.usage_report()?;
    assert!(usage.contains("7 requests · 2 compact"), "{usage}");
    assert!(usage.contains("cached unknown"), "{usage}");
    let second_request = model.requests.last().unwrap();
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
    assert_eq!(keys, ["from_seq", "summary", "tail_start_seq", "to_seq"]);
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
    assert!(restored.to_string().contains("second handoff"));
    assert_eq!(values(restored)[0]["role"], "user");
    assert_eq!(last_user(restored), Some("after reopen"));
    Ok(())
}

#[test]
fn repeated_tool_trimming_keeps_ids_from_original_output() -> Result<()> {
    let root = root("tool-originals");
    let default = config(&root, None)?;
    let baseline = Session::create(&default)?.context_stats()?.estimated_tokens;
    let config = config(&root, Some(baseline + 800))?;
    let mut model = Fixture {
        replies: VecDeque::from([
            call(
                "big-1",
                "return {head:'a'.repeat(5200), middle:{outputId:'middle-original-id'}, tail:'z'.repeat(5200)}",
            ),
            reply("first done"),
            call(
                "big-2",
                "return {head:'b'.repeat(5200), middle:{outputId:'second-original-id'}, tail:'y'.repeat(5200)}",
            ),
            reply("second done"),
        ]),
        compactions: VecDeque::new(),
        requests: vec![],
    };
    let mut session = Session::create(&config)?;
    session.turn(&mut model, "first task")?;
    session.turn(&mut model, "second task")?;

    let input = values(model.requests.last().unwrap());
    for (call_id, output_id) in [
        ("big-1", "middle-original-id"),
        ("big-2", "second-original-id"),
    ] {
        let output = input
            .iter()
            .find(|item| item["type"] == "function_call_output" && item["call_id"] == call_id)
            .and_then(|item| item["output"].as_str())
            .ok_or("trimmed tool output missing")?;
        assert!(output.contains(output_id), "{output}");
        assert_eq!(
            output
                .matches("chars omitted from historical tool output")
                .count(),
            1,
            "{output}"
        );
    }
    Ok(())
}

#[test]
fn explicit_compaction_persists_boundaries_without_changing_events() -> Result<()> {
    let root = root("explicit");
    let config = config(&root, None)?;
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
    let error = session.compact(&mut model).unwrap_err().to_string();
    assert!(error.contains("does not run tools"), "{error}");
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
    let root = root("no-benefit");
    let config = config(&root, None)?;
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
