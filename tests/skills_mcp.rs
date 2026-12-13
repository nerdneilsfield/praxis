use praxis::{
    Provider, ProviderResponse, Result,
    config::{Config, Options, set_project_trust},
    run_configured,
};
use serde_json::{Value, json};
use std::{env, fs, thread, time::Duration};

struct Fixture {
    replies: std::vec::IntoIter<Value>,
    requests: Vec<Value>,
}

impl Provider for Fixture {
    fn respond(&mut self, request: Value) -> Result<ProviderResponse> {
        self.requests.push(request);
        let output = self
            .replies
            .next()
            .ok_or("scripted model replies exhausted")?["output"]
            .as_array()
            .unwrap()
            .clone();
        Ok(output.into())
    }
}

fn root(name: &str) -> std::path::PathBuf {
    env::temp_dir().join(format!(
        "praxis-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}

fn execute(call_id: &str, code: &str) -> Value {
    json!({"output": [{
        "type": "function_call",
        "name": "execute",
        "call_id": call_id,
        "arguments": json!({"code": code}).to_string()
    }]})
}

fn final_text(text: &str) -> Value {
    json!({"output": [{
        "type": "message",
        "role": "assistant",
        "content": [{"type": "output_text", "text": text}]
    }]})
}

fn call_output(request: &Value, call_id: &str) -> Value {
    let output = request["input"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["type"] == "function_call_output" && item["call_id"] == call_id)
        .and_then(|item| item["output"].as_str())
        .unwrap();
    serde_json::from_str(output).unwrap()
}

#[test]
fn listed_project_skill_is_read_on_demand() -> Result<()> {
    let root = root("skills-on-demand");
    let workspace = root.join("work");
    let state = root.join("state");
    let config_path = root.join("config.toml");
    fs::create_dir_all(workspace.join(".agents/skills/review"))?;
    fs::create_dir_all(root.join("skills/review"))?;
    fs::create_dir_all(root.join("skills/global-only"))?;
    fs::write(
        root.join("skills/review/SKILL.md"),
        "---\nname: review\ndescription: Global review\n---\nGlobal body.\n",
    )?;
    fs::write(
        root.join("skills/global-only/SKILL.md"),
        "---\nname: global-only\ndescription: Global only\n---\nGlobal only body.\n",
    )?;
    fs::write(
        workspace.join(".agents/skills/review/SKILL.md"),
        "---\nname: review\ndescription: Review a change carefully\n---\nRead the diff before judging.\n",
    )?;
    fs::write(
        &config_path,
        "[model]\nname='fixture'\n\n[execution]\nresult_bytes=1000000\n",
    )?;
    set_project_trust(&state, &workspace, true)?;
    let config = Config::load(Options {
        workspace: Some(workspace),
        config: Some(config_path),
        state_dir: Some(state),
        ..Default::default()
    })?;
    let mut model = Fixture {
        replies: vec![
            execute(
                "skills",
                "const listed = await praxis.skills.list();\
                 const review = listed.find((skill) => skill.name === 'review');\
                 const global = listed.find((skill) => skill.name === 'global-only');\
                 const skill = await praxis.skills.read(review.name);\
                 return {listed, review, global, skill};",
            ),
            final_text("ok"),
        ]
        .into_iter(),
        requests: vec![],
    };
    run_configured(&mut model, &config, "use the review skill")?;
    let output = call_output(&model.requests[1], "skills");
    assert_eq!(output["review"]["scope"], "project", "{output}");
    assert_eq!(output["global"]["scope"], "global", "{output}");
    assert!(
        output["skill"]["text"]
            .as_str()
            .unwrap()
            .contains("Read the diff")
    );
    Ok(())
}

#[test]
fn stdio_mcp_lists_calls_and_reuses_one_session_connection() -> Result<()> {
    let root = root("stdio-mcp");
    let workspace = root.join("work");
    let state = root.join("state");
    let config_path = root.join("config.toml");
    let start_log = root.join("starts.log");
    fs::create_dir_all(&workspace)?;
    let server = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/stdio-mcp.mjs");
    fs::write(
        &config_path,
        format!(
            "[model]\nname='fixture'\n\n\
             [execution]\nresult_bytes=1000000\n\n\
             [mcp.servers.echo]\ncommand='bun'\nargs=['{server}', '{}']\n",
            start_log.display()
        ),
    )?;
    let config = Config::load(Options {
        workspace: Some(workspace),
        config: Some(config_path),
        state_dir: Some(state),
        ..Default::default()
    })?;
    let mut model = Fixture {
        replies: vec![
            execute(
                "list",
                "return {servers: await praxis.mcp.servers(), tools: await praxis.mcp.tools('echo')};",
            ),
            execute(
                "call",
                "return await praxis.mcp.call('echo', 'echo', {text: 'hello'});",
            ),
            final_text("ok"),
        ]
        .into_iter(),
        requests: vec![],
    };
    run_configured(&mut model, &config, "use the echo server")?;
    let listed = call_output(&model.requests[1], "list");
    assert_eq!(listed["servers"], json!(["echo"]));
    assert_eq!(listed["tools"][0]["name"], "echo");
    let called = call_output(&model.requests[2], "call");
    assert_eq!(called["content"][0]["text"], "hello");
    assert_eq!(fs::read_to_string(start_log)?.lines().count(), 1);
    Ok(())
}

#[test]
fn execute_timeout_cancels_stdio_mcp_request() -> Result<()> {
    let root = root("stdio-mcp-cancel");
    let workspace = root.join("work");
    let state = root.join("state");
    let config_path = root.join("config.toml");
    let cancel_log = root.join("cancels.log");
    fs::create_dir_all(&workspace)?;
    let server = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/stdio-mcp.mjs");
    fs::write(
        &config_path,
        format!(
            "[model]\nname='fixture'\n\n\
             [execution]\ntimeout_ms=1000\nresult_bytes=1000000\n\n\
             [mcp.servers.echo]\ncommand='bun'\nargs=['{server}', '{}', '{}']\n",
            "",
            cancel_log.display()
        ),
    )?;
    let config = Config::load(Options {
        workspace: Some(workspace),
        config: Some(config_path),
        state_dir: Some(state),
        ..Default::default()
    })?;
    let mut model = Fixture {
        replies: vec![execute(
            "wait",
            "return await praxis.mcp.call('echo', 'wait', {});",
        )]
        .into_iter(),
        requests: vec![],
    };
    let error = run_configured(&mut model, &config, "wait forever")
        .err()
        .ok_or("MCP wait unexpectedly completed")?;
    assert!(error.to_string().contains("execute timeout"), "{error}");
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while !cancel_log.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "server missed cancellation"
        );
        thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}
