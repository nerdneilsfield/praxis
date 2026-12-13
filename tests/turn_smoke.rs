use praxis::{
    Provider, Result, Session,
    config::{Config, Options},
    run_configured, run_turn,
};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{env, fs};

struct Fixture {
    replies: std::vec::IntoIter<Value>,
    requests: Vec<Value>,
}
impl Provider for Fixture {
    fn respond(&mut self, request: Value) -> Result<Vec<Value>> {
        self.requests.push(request);
        Ok(self
            .replies
            .next()
            .ok_or("scripted model replies exhausted")?["output"]
            .as_array()
            .unwrap()
            .clone())
    }
}

#[test]
fn turn_smoke() -> Result<()> {
    let root = env::temp_dir().join(format!(
        "praxis-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    let workspace = root.join("work");
    let state = root.join("state");
    fs::create_dir_all(&workspace)?;
    let replies: Vec<Value> = serde_json::from_str(include_str!(
        "../docs/design/starter-kit/fixtures/turn_smoke.json"
    ))?;
    let mut model = Fixture {
        replies: replies.into_iter(),
        requests: vec![],
    };
    assert_eq!(
        run_turn(&mut model, &workspace, &state, "Print praxis")?,
        "praxis"
    );
    assert_eq!(model.requests.len(), 2);
    let input = model.requests[1]["input"].as_array().unwrap();
    assert_eq!(input.len(), 3);
    assert_eq!(input[1]["type"], "function_call");
    assert_eq!(input[2]["type"], "function_call_output");
    assert_eq!(input[2]["call_id"], "c1");
    let output: Value = serde_json::from_str(input[2]["output"].as_str().unwrap())?;
    assert_eq!(output, json!(["praxis"]));

    let db = Connection::open(state.join("history.db"))?;
    let mut stmt = db.prepare("SELECT seq,kind,payload FROM events ORDER BY seq")?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let expected = [
        "user_message",
        "model_output",
        "execution_started",
        "execution_finished",
        "model_output",
        "turn_finished",
    ];
    assert_eq!(rows.len(), expected.len());
    for (i, (seq, kind, _)) in rows.iter().enumerate() {
        assert_eq!(*seq, i as i64 + 1);
        assert_eq!(kind, expected[i]);
    }
    let payload = |i: usize| serde_json::from_str::<Value>(&rows[i].2).unwrap();
    assert!(payload(2)["execution_id"].is_string());
    assert_eq!(payload(2)["execution_id"], payload(3)["execution_id"]);
    assert_eq!(payload(3)["call_id"], "c1");
    assert_eq!(payload(3)["output"], input[2]["output"]);
    assert_eq!(payload(5)["text"], "praxis");
    let path: String = db.query_row("SELECT path FROM artifacts WHERE size=6", [], |r| r.get(0))?;
    assert!(std::path::Path::new(&path).is_relative());
    assert_eq!(fs::read_to_string(state.join(path))?, "praxis");
    Ok(())
}

#[test]
fn configured_execution_limits() -> Result<()> {
    let root = env::temp_dir().join(format!(
        "praxis-limits-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    fs::create_dir_all(&root)?;
    let path = root.join("config.toml");
    fs::write(&path, "[execution]\nresult_bytes=100\ntimeout_ms=1000")?;
    let cfg = Config::load(Options {
        workspace: Some(root.clone()),
        config: Some(path),
        state_dir: Some(root.clone()),
        ..Default::default()
    })?;
    let fixture = |code: &str| {
        Fixture{
        replies:vec![
            json!({"output":[{"type":"function_call","name":"execute","call_id":"x","arguments":json!({"code":code}).to_string()}]}),
            json!({"output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"ok"}]}]})
        ].into_iter(),requests:vec![]
    }
    };
    let mut model = fixture("return '雪'.repeat(200)");
    run_configured(&mut model, &cfg, "large")?;
    let output = model.requests[1]["input"][2]["output"].as_str().unwrap();
    let summary: Value = serde_json::from_str(output)?;
    assert!(output.len() <= 100 && summary["truncated"] == true);
    let db = Connection::open(root.join("history.db"))?;
    let path: String = db.query_row(
        "SELECT path FROM artifacts WHERE id=?1",
        [summary["outputId"].as_str().unwrap()],
        |r| r.get(0),
    )?;
    assert_eq!(
        fs::read_to_string(root.join(path))?,
        json!("雪".repeat(200)).to_string()
    );
    let mut model = fixture("return {error: {type: 'domain', message: '雪'.repeat(200)}}");
    run_configured(&mut model, &cfg, "ordinary JSON")?;
    let output = model.requests[1]["input"][2]["output"].as_str().unwrap();
    let summary: Value = serde_json::from_str(output)?;
    assert!(output.len() <= 100 && summary["truncated"] == true);
    assert!(summary.get("error").is_none(), "{summary}");
    let mut model = fixture("await praxis.shell('echo $$ > pid; exec sleep 15')");
    let err = run_configured(&mut model, &cfg, "timeout").unwrap_err();
    assert!(err.to_string().contains("timeout"), "{err}");
    let pid = fs::read_to_string(root.join("pid"))?;
    assert!(
        !std::process::Command::new("kill")
            .args(["-0", pid.trim()])
            .output()?
            .status
            .success()
    );
    let events: i64 = db.query_row(
        "SELECT count(*) FROM events WHERE kind='execution_finished' AND payload LIKE '%timeout%'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(events, 1);
    Ok(())
}

#[test]
fn javascript_throw_is_returned_and_history_restores_it() -> Result<()> {
    let root = env::temp_dir().join(format!(
        "praxis-js-error-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    fs::create_dir_all(&root)?;
    let config_path = root.join("config.toml");
    fs::write(&config_path, "[execution]\nresult_bytes=100\n")?;
    let config = Config::load(Options {
        workspace: Some(root.clone()),
        config: Some(config_path),
        state_dir: Some(root.clone()),
        ..Default::default()
    })?;
    let call = |id: &str, code: &str| {
        json!({"output": [{
            "type": "function_call",
            "name": "execute",
            "call_id": id,
            "arguments": json!({"code": code}).to_string()
        }]})
    };
    let reply = |text: &str| {
        json!({"output": [{
            "type": "message",
            "role": "assistant",
            "content": [{"type": "output_text", "text": text}]
        }]})
    };
    fs::write(root.join("check.sh"), "#!/bin/sh\nprintf wrong\n")?;

    let mut model = Fixture {
        replies: vec![
            call("throw-1", "throw new Error('boom'.repeat(100))"),
            call(
                "retry-1",
                "await praxis.shell(\"printf '%s\\\\n' '#!/bin/sh' 'printf fixed' > check.sh\");\
                 const run = await praxis.shell('sh check.sh');\
                 return await praxis.output.lines(run.outputId, {limit: 1})",
            ),
            call(
                "catch-api-1",
                "try { await praxis.output.lines('missing', {limit: 1}); return 'unexpected'; }\
                 catch (error) { return error.message; }",
            ),
            reply("fixed"),
        ]
        .into_iter(),
        requests: vec![],
    };
    let mut session = Session::create(&config)?;
    let id = session.id().to_owned();
    assert_eq!(session.turn(&mut model, "repair the failure")?, "fixed");
    assert_eq!(model.requests.len(), 4);
    let instructions = model.requests[0]["instructions"].as_str().unwrap();
    for expected in [
        "execute tool",
        "praxis.shell",
        "praxis.output.lines",
        "praxis.history.read",
        "verify",
        "API argument",
        "irreversible actions",
    ] {
        assert!(instructions.contains(expected), "missing {expected:?}");
    }
    let failed_output = model.requests[1]["input"][2]["output"].as_str().unwrap();
    assert!(failed_output.len() <= 100);
    let failed: Value = serde_json::from_str(failed_output)?;
    assert_eq!(failed["error"], "javascript");
    assert!(failed["outputId"].is_string());
    assert_eq!(failed["truncated"], true);
    assert!(failed["preview"].is_string());
    let retried = model.requests[2]["input"].as_array().unwrap();
    assert_eq!(retried[1]["call_id"], "throw-1");
    assert_eq!(retried[2]["call_id"], "throw-1");
    assert_eq!(retried[2]["output"], failed_output);
    assert_eq!(retried[3]["call_id"], "retry-1");
    assert_eq!(retried[4]["call_id"], "retry-1");
    assert_eq!(retried[4]["output"], "[\"fixed\"]");
    let after_catch = model.requests[3]["input"].as_array().unwrap();
    assert_eq!(after_catch[5]["call_id"], "catch-api-1");
    assert_eq!(after_catch[6]["call_id"], "catch-api-1");
    assert!(
        after_catch[6]["output"]
            .as_str()
            .is_some_and(|output| output.contains("unknown output id missing"))
    );
    assert_eq!(
        fs::read_to_string(root.join("check.sh"))?,
        "#!/bin/sh\nprintf fixed\n"
    );

    drop(session);
    let mut resumed = Session::resume(&config, &id)?;
    let mut later = Fixture {
        replies: vec![reply("later")].into_iter(),
        requests: vec![],
    };
    assert_eq!(resumed.turn(&mut later, "continue")?, "later");
    let restored = later.requests[0]["input"].as_array().unwrap();
    assert_eq!(restored[0]["content"], "repair the failure");
    assert_eq!(restored[1]["call_id"], "throw-1");
    assert_eq!(restored[2]["call_id"], "throw-1");
    assert_eq!(restored[2]["output"], failed_output);
    assert_eq!(restored[3]["call_id"], "retry-1");
    assert_eq!(restored[4]["call_id"], "retry-1");
    assert_eq!(restored[5]["call_id"], "catch-api-1");
    assert_eq!(restored[6]["call_id"], "catch-api-1");
    assert_eq!(restored.last().unwrap()["content"], "continue");
    Ok(())
}

#[test]
fn stable_javascript_errors_and_turn_rounds_are_bounded() -> Result<()> {
    let root = env::temp_dir().join(format!(
        "praxis-loop-limit-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    let workspace = root.join("work");
    let state = root.join("state");
    fs::create_dir_all(&workspace)?;
    let reply = json!({"output": [{
        "type": "message",
        "role": "assistant",
        "content": [{"type": "output_text", "text": "ok"}]
    }]});
    let succeed = |index: usize| {
        json!({"output": [{
            "type": "function_call",
            "name": "execute",
            "call_id": format!("success-{index}"),
            "arguments": json!({"code": "return 1"}).to_string()
        }]})
    };
    let mut successes = Fixture {
        replies: (0..3)
            .map(succeed)
            .chain([reply.clone()])
            .collect::<Vec<_>>()
            .into_iter(),
        requests: vec![],
    };
    assert_eq!(
        run_turn(&mut successes, &workspace, &state, "repeat success")?,
        "ok"
    );
    assert_eq!(successes.requests.len(), 4);

    let fail = |index: usize| {
        json!({"output": [{
            "type": "function_call",
            "name": "execute",
            "call_id": format!("failure-{index}"),
            "arguments": json!({"code": "throw new Error('same')"}).to_string()
        }]})
    };
    let mut repeated = Fixture {
        replies: (0..8).map(fail).collect::<Vec<_>>().into_iter(),
        requests: vec![],
    };
    let error = run_turn(&mut repeated, &workspace, &state, "repeat")
        .unwrap_err()
        .to_string();
    assert!(error.contains("identical JavaScript error"), "{error}");
    assert_eq!(repeated.requests.len(), 3);

    let call = |index: usize| {
        json!({"output": [{
            "type": "function_call",
            "name": "execute",
            "call_id": format!("round-{index}"),
            "arguments": json!({"code": format!("return {index}")}).to_string()
        }]})
    };
    let mut budget = Fixture {
        replies: (0..70).map(call).collect::<Vec<_>>().into_iter(),
        requests: vec![],
    };
    let error = run_turn(&mut budget, &workspace, &state, "budget")
        .unwrap_err()
        .to_string();
    assert!(error.contains("model round limit"), "{error}");
    assert_eq!(budget.requests.len(), 64);
    Ok(())
}
