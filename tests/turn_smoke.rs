use praxis::{
    Provider, Result,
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
        Ok(self.replies.next().unwrap()["output"]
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
