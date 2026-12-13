use praxis::{
    Approver, Provider, Result, Session,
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

struct NoopApprover;

impl Approver for NoopApprover {
    fn confirm(&mut self, _path: &str, _diff: &str) -> Result<bool> {
        Ok(false)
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

#[test]
fn small_budget_trims_then_compacts_complete_turns() -> Result<()> {
    let root = root("budget");
    let default = config(&root, None)?;
    let baseline = Session::create(&default)?.context_stats()?.estimated_tokens;
    let config = config(&root, Some(baseline + 800))?;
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
        requests: vec![],
    };
    let mut session = Session::create(&config)?;
    session.turn(&mut model, "first task")?;
    session.turn(&mut model, "second task")?;

    let second = values(&model.requests[2]);
    let old_output = second
        .iter()
        .find(|item| item["type"] == "function_call_output" && item["call_id"] == "c1")
        .ok_or("old tool output missing")?;
    assert_eq!(old_output["call_id"], "c1");
    assert!(old_output["output"].as_str().unwrap().contains("keep-1"));
    assert!(!model.requests[2].to_string().contains("用户要求摘录"));

    session.turn(&mut model, "third task")?;
    session.turn(&mut model, "current request")?;
    let input = values(model.requests.last().unwrap());
    let summary = input
        .iter()
        .find(|item| {
            item["role"] == "assistant"
                && item["content"][0]["text"]
                    .as_str()
                    .is_some_and(|text| text.starts_with("Historical context excerpt."))
        })
        .and_then(|item| item["content"][0]["text"].as_str())
        .ok_or("checkpoint missing")?;
    assert_eq!(
        input
            .iter()
            .find(|item| item["content"][0]["text"]
                .as_str()
                .is_some_and(|text| text.starts_with("Historical context excerpt.")))
            .unwrap()["role"],
        "assistant"
    );
    assert!(summary.contains("用户要求摘录"), "{summary}");
    assert!(summary.contains("first task"), "{summary}");
    assert!(summary.contains("来源 seq"), "{summary}");
    assert!(!summary.contains("Done") && !summary.contains("none recorded"));
    assert_eq!(input.last().unwrap()["content"], "current request");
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
fn explicit_compaction_persists_boundaries_without_changing_events() -> Result<()> {
    let root = root("explicit");
    let config = config(&root, None)?;
    let mut model = Fixture {
        replies: VecDeque::from([
            reply(&format!("first goal response {}", "x".repeat(3000))),
            reply("second response"),
            reply("third response"),
            reply("resumed response"),
            reply("fourth response"),
        ]),
        requests: vec![],
    };
    let mut session = Session::create(&config)?;
    let id = session.id().to_owned();
    session.turn(&mut model, "initial user goal")?;
    session.turn(&mut model, "second request")?;
    session.turn(&mut model, "third request")?;
    let db = Connection::open(root.join("state/history.db"))?;
    let original = {
        let mut stmt = db.prepare(
            "SELECT seq,turn_id,kind,payload FROM events WHERE session_id=?1 AND kind!='context_compact' ORDER BY seq",
        )?;
        stmt.query_map([&id], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
    };

    let stats = session.compact()?;
    let payload: Value = serde_json::from_str(&db.query_row(
        "SELECT payload FROM events WHERE session_id=?1 AND kind='context_compact'",
        [&id],
        |row| row.get::<_, String>(0),
    )?)?;
    assert!(payload.get("input").is_none());
    assert_eq!(stats.compacted_through_seq, payload["to_seq"].as_i64());
    assert!(payload["tail_start_seq"].as_i64().is_some());
    assert!(
        payload["summary"]
            .as_str()
            .unwrap()
            .contains("initial user goal")
    );
    let after = {
        let mut stmt = db.prepare(
            "SELECT seq,turn_id,kind,payload FROM events WHERE session_id=?1 AND kind!='context_compact' ORDER BY seq",
        )?;
        stmt.query_map([&id], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
    };
    assert_eq!(after, original);
    drop(db);
    drop(session);

    let mut resumed = Session::resume(&config, &id)?;
    assert_eq!(
        resumed.context_stats()?.compacted_through_seq,
        stats.compacted_through_seq
    );
    resumed.turn(&mut model, "after reopen")?;
    let last = resumed.context_stats()?;
    assert_eq!(last.compacted_through_seq, stats.compacted_through_seq);
    let request = model.requests.last().unwrap();
    let summary = values(request)
        .iter()
        .find(|item| {
            item["role"] == "assistant"
                && item["content"][0]["text"]
                    .as_str()
                    .is_some_and(|text| text.starts_with("Historical context excerpt."))
        })
        .ok_or("restored checkpoint missing")?;
    assert_eq!(summary["role"], "assistant");
    assert!(summary.to_string().contains("initial user goal"));
    assert_eq!(values(request).last().unwrap()["content"], "after reopen");

    resumed.turn(&mut model, "for second compact")?;
    let second = resumed.compact()?;
    let db = Connection::open(root.join("state/history.db"))?;
    let latest: String = db.query_row(
        "SELECT payload FROM events WHERE session_id=?1 AND kind='context_compact' ORDER BY seq DESC LIMIT 1",
        [&id],
        |row| row.get(0),
    )?;
    let latest: Value = serde_json::from_str(&latest)?;
    assert!(
        latest["summary"]
            .as_str()
            .unwrap()
            .contains("initial user goal")
    );
    assert!(second.compacted_through_seq > stats.compacted_through_seq);

    let mut refine = Fixture {
        replies: VecDeque::from([json!({"output": [{
            "type": "message",
            "role": "assistant",
            "content": [{"type": "output_text", "text": "{\"files\":[]}"}]
        }]})]),
        requests: vec![],
    };
    resumed.refine(&config, &mut refine, true, &mut NoopApprover)?;
    let request = refine.requests.last().unwrap();
    assert!(request.to_string().contains("initial user goal"));
    assert!(
        values(request).last().unwrap()["content"]
            .as_str()
            .unwrap()
            .contains("Reply with one JSON object")
    );
    Ok(())
}

#[test]
fn compaction_that_does_not_shorten_context_is_not_recorded() -> Result<()> {
    let root = root("no-benefit");
    let config = config(&root, None)?;
    let mut model = Fixture {
        replies: VecDeque::from([reply("one"), reply("two")]),
        requests: vec![],
    };
    let mut session = Session::create(&config)?;
    let id = session.id().to_owned();
    session.turn(&mut model, "a")?;
    session.turn(&mut model, "b")?;
    let before = session.context_stats()?;
    let after = session.compact()?;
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
