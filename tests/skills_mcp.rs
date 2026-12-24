use praxis::{
    Provider, ProviderResponse, Result, Session,
    config::{Config, Options, set_project_trust},
    run_configured,
};
use rusqlite::Connection;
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

fn root(name: &str) -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix(&format!("praxis-{name}-"))
        .tempdir()
        .unwrap()
}

fn execute(call_id: &str, code: &str) -> Value {
    let code = code.replace("praxis ", &format!("'{}' ", env!("CARGO_BIN_EXE_praxis")));
    json!({"output": [{
        "type": "function_call",
        "name": "shell",
        "call_id": call_id,
        "arguments": json!({"command": code}).to_string()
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
    let value: Value = serde_json::from_str(output).unwrap();
    let Some(stdout) = value["output"].as_str() else {
        return value;
    };
    let lines: Vec<Value> = stdout
        .lines()
        .map(|s| serde_json::from_str(s).unwrap_or_else(|_| json!(s)))
        .collect();
    match call_id {
        "skills" => {
            let mut result = json!({"disabledRead":lines[1],"skill":lines[2]});
            for skill in lines[0].as_array().unwrap() {
                result[skill["name"].as_str().unwrap()] = skill.clone()
            }
            result
        }
        "mcp" => Value::Object(
            [
                "servers",
                "tools",
                "first",
                "ordinary",
                "afterError",
                "crash",
                "recoveredTools",
                "second",
            ]
            .into_iter()
            .map(String::from)
            .zip(lines)
            .collect(),
        ),
        _ => lines[0].clone(),
    }
}

#[test]
fn listed_project_skill_is_read_on_demand() -> Result<()> {
    let dir = root("skills-on-demand");
    let root = dir.path();
    let workspace = root.join("work");
    let state = root.join("state");
    let config_path = root.join("config.toml");
    fs::create_dir_all(workspace.join(".agents/skills/review"))?;
    fs::create_dir_all(root.join("skills/review"))?;
    fs::create_dir_all(root.join("skills/global-only"))?;
    fs::create_dir_all(root.join("skills/disabled"))?;
    fs::create_dir_all(root.join("linked-source/linked-skill"))?;
    fs::write(
        root.join("skills/review/SKILL.md"),
        "---\nname: review\ndescription: Global review\n---\nGlobal body.\n",
    )?;
    fs::write(
        root.join("skills/global-only/SKILL.md"),
        "---\nname: global-only\ndescription: Global only\n---\nGlobal only body.\n",
    )?;
    fs::write(
        root.join("skills/disabled/SKILL.md"),
        "---\nname: disabled\ndescription: Explicit only\ndisable-model-invocation: true\n---\nDisabled body.\n",
    )?;
    fs::write(
        root.join("linked-source/linked-skill/SKILL.md"),
        "---\nname: linked-skill\ndescription: Linked global skill\n---\nLinked body.\n",
    )?;
    std::os::unix::fs::symlink(
        root.join("linked-source/linked-skill"),
        root.join("skills/linked-skill"),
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
                "praxis host skills list; praxis host skills read disabled; praxis host skills read review",
            ),
            final_text("ok"),
        ]
        .into_iter(),
        requests: vec![],
    };
    run_configured(&mut model, &config, "use the review skill")?;
    let output = call_output(&model.requests[1], "skills");
    assert_eq!(output["review"]["scope"], "project", "{output}");
    assert_eq!(output["global-only"]["scope"], "global", "{output}");
    assert_eq!(output["linked-skill"]["scope"], "global", "{output}");
    assert!(output["disabled"].is_null(), "{output}");
    assert!(
        output["disabledRead"]
            .as_str()
            .is_some_and(|error| error.contains("unknown skill")),
        "{output}"
    );
    assert!(
        output["skill"]["text"]
            .as_str()
            .unwrap()
            .contains("Read the diff")
    );
    Ok(())
}

#[test]
fn stdio_mcp_reloads_and_reconnects_without_replaying() -> Result<()> {
    let dir = root("stdio-mcp");
    let root = dir.path();
    let workspace = root.join("work");
    let state = root.join("state");
    let config_path = root.join("config.toml");
    let mcp_path = root.join("mcp.json");
    let start_log = root.join("starts.log");
    fs::create_dir_all(&workspace)?;
    let server = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/stdio-mcp.mjs");
    fs::write(
        &config_path,
        "[model]\nname='fixture'\n\n[execution]\nresult_bytes=1000000\n",
    )?;
    let config = Config::load(Options {
        workspace: Some(workspace.clone()),
        config: Some(config_path.clone()),
        state_dir: Some(state.clone()),
        ..Default::default()
    })?;
    let mut session = Session::create(&config)?;
    let stored: String = Connection::open(state.join("history.db"))?.query_row(
        "SELECT config FROM sessions WHERE id=?1",
        [session.id()],
        |row| row.get(0),
    )?;
    assert!(!stored.contains("\"mcp\""), "{stored}");

    let mut before = Fixture {
        replies: vec![
            execute("before", "praxis host mcp list"),
            final_text("before"),
        ]
        .into_iter(),
        requests: vec![],
    };
    session.turn(&mut before, "list MCP servers")?;
    assert_eq!(call_output(&before.requests[1], "before"), json!([]));

    fs::write(
        &mcp_path,
        serde_json::to_string_pretty(&json!({
            "mcpServers": {
                "echo": {
                    "command": "bun",
                    "args": [server],
                    "env": {"START_LOG": start_log},
                    "cwd": workspace.display().to_string(),
                    "timeout": 5
                }
            }
        }))?,
    )?;
    let config = Config::load(Options {
        workspace: Some(workspace.clone()),
        config: Some(config_path.clone()),
        state_dir: Some(state.clone()),
        ..Default::default()
    })?;
    session.reload(&config)?;
    let shown = session.show_json()?;
    assert!(
        shown["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .any(|op| op["name"] == "mcp.tools" && op["available"] == true)
    );
    assert!(!start_log.exists(), "discovery must not launch the server");
    let mut model = Fixture {
        replies: vec![
            execute("search", "praxis host mcp search TEXT --limit 1"),
            execute(
                "mcp",
                "praxis host mcp list; praxis host mcp tools echo; praxis host mcp call echo echo '{\"text\":\"hello\"}'; praxis host mcp call echo error; praxis host mcp call echo echo '{\"text\":\"still connected\"}'; praxis host mcp call echo crash; praxis host mcp tools echo; praxis host mcp call echo echo '{\"text\":\"recovered\"}' ",
            ),
            final_text("ok"),
        ]
        .into_iter(),
        requests: vec![],
    };
    session.turn(&mut model, "use and recover the echo server")?;
    assert_eq!(
        call_output(&model.requests[1], "search"),
        json!({
            "tools": [{"server": "echo", "name": "echo", "description": "Echo a text value"}],
            "errors": {}
        })
    );
    let output = call_output(&model.requests[2], "mcp");
    assert_eq!(output["servers"], json!(["echo"]), "{output}");
    assert_eq!(output["tools"][0]["name"], "echo", "{output}");
    assert_eq!(output["first"]["content"][0]["text"], "hello", "{output}");
    assert!(
        output["ordinary"]
            .as_str()
            .is_some_and(|error| error.contains("intentional tool error")),
        "{output}"
    );
    assert_eq!(
        output["afterError"]["content"][0]["text"], "still connected",
        "{output}"
    );
    assert!(
        output["crash"]
            .as_str()
            .is_some_and(|error| error.contains("Transport closed")),
        "{output}"
    );
    assert_eq!(output["recoveredTools"][1]["name"], "crash", "{output}");
    assert_eq!(
        output["second"]["content"][0]["text"], "recovered",
        "{output}"
    );
    assert_eq!(fs::read_to_string(start_log)?.lines().count(), 2);
    Ok(())
}

#[test]
fn execute_timeout_cancels_stdio_mcp_request() -> Result<()> {
    let dir = root("stdio-mcp-cancel");
    let root = dir.path();
    let workspace = root.join("work");
    let state = root.join("state");
    let config_path = root.join("config.toml");
    let mcp_path = root.join("mcp.json");
    let cancel_log = root.join("cancels.log");
    fs::create_dir_all(&workspace)?;
    let server = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/stdio-mcp.mjs");
    fs::write(
        &config_path,
        "[model]\nname='fixture'\n\n\
         [execution]\ntimeout_ms=1000\nresult_bytes=1000000\n",
    )?;
    fs::write(
        &mcp_path,
        serde_json::to_string_pretty(&json!({
            "mcpServers": {
                "echo": {
                    "command": "bun",
                    "args": [server, "", cancel_log]
                }
            }
        }))?,
    )?;
    let config = Config::load(Options {
        workspace: Some(workspace),
        config: Some(config_path),
        state_dir: Some(state),
        ..Default::default()
    })?;
    let mut model = Fixture {
        replies: vec![
            execute("wait", "praxis host mcp call echo wait"),
            final_text("continued"),
        ]
        .into_iter(),
        requests: vec![],
    };
    assert_eq!(
        run_configured(&mut model, &config, "wait forever")?,
        "continued"
    );
    assert_eq!(call_output(&model.requests[1], "wait")["timedOut"], true);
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

#[test]
fn mcp_json_merges_project_entries_only_when_trusted() -> Result<()> {
    let dir = root("mcp-json");
    let root = dir.path();
    let workspace = root.join("work");
    let state = root.join("state");
    let config_path = root.join("config.toml");
    fs::create_dir_all(&workspace)?;
    fs::create_dir_all(workspace.join(".praxis"))?;
    fs::write(&config_path, "[model]\nname='fixture'\n")?;
    fs::write(
        root.join("mcp.json"),
        serde_json::to_string(&json!({
            "mcpServers": {
                "shared": {"command": "old"},
                "replace": {"command": "global"},
                "remote": {
                    "url": "${PATH}",
                    "headers": {"Authorization": "Bearer ${MCP_TOKEN}"},
                    "type": "streamable-http"
                }
            }
        }))?,
    )?;
    fs::write(workspace.join(".praxis/mcp.json"), "{bad")?;
    let options = || Options {
        workspace: Some(workspace.clone()),
        config: Some(config_path.clone()),
        state_dir: Some(state.clone()),
        ..Default::default()
    };
    let untrusted = Config::load(options())?;
    assert!(!untrusted.project_trusted);
    assert_eq!(untrusted.mcp.servers.len(), 3);

    fs::write(
        workspace.join(".praxis/mcp.json"),
        serde_json::to_string(&json!({
            "mcpServers": {
                "shared": {"enabled": false},
                "replace": {"command": "project"},
                "project": {
                    "command": "${PATH}",
                    "args": ["${PATH}"],
                    "env": {"TOKEN": "${MCP_TOKEN}"},
                    "cwd": "~/mcp-work",
                    "timeout": 4
                }
            }
        }))?,
    )?;
    set_project_trust(&state, &workspace, true)?;
    let trusted = Config::load(options())?;
    assert!(trusted.project_trusted);
    assert_eq!(
        trusted.mcp.servers["shared"].command.as_deref(),
        Some("old")
    );
    assert_eq!(trusted.mcp.servers["shared"].enabled, Some(false));
    assert_eq!(
        trusted.mcp.servers["replace"].command.as_deref(),
        Some("project")
    );
    let project = &trusted.mcp.servers["project"];
    assert_eq!(project.timeout.map(std::num::NonZeroU64::get), Some(4));
    assert_eq!(project.env["TOKEN"], "${MCP_TOKEN}");
    assert_eq!(
        project.cwd.as_deref(),
        Some(
            std::path::PathBuf::from(env::var_os("HOME").unwrap())
                .join("mcp-work")
                .as_path()
        )
    );
    assert!(
        trusted
            .mcp_env_references
            .iter()
            .any(|name| name == "MCP_TOKEN")
    );
    let shown = trusted.show(true);
    assert!(!shown.contains("MCP_TOKEN"), "{shown}");
    assert!(!shown.contains("mcp.servers"), "{shown}");
    Ok(())
}

#[test]
fn a_pending_mcp_call_does_not_block_other_host_calls() -> Result<()> {
    let dir = root("mcp-concurrent");
    let root = dir.path();
    let workspace = root.join("work");
    let state = root.join("state");
    let config_path = root.join("config.toml");
    fs::create_dir_all(&workspace)?;
    let server = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/stdio-mcp.mjs");
    fs::write(
        &config_path,
        "[model]\nname='fixture'\n\n[execution]\ntimeout_ms=4000\nresult_bytes=1000000\n",
    )?;
    fs::write(
        root.join("mcp.json"),
        serde_json::to_string(
            &json!({"mcpServers": {"echo": {"command": "bun", "args": [server]}}}),
        )?,
    )?;
    let config = Config::load(Options {
        workspace: Some(workspace),
        config: Some(config_path),
        state_dir: Some(state),
        ..Default::default()
    })?;
    // `wait` never answers. Meanwhile an independent call must still complete.
    let mut model = Fixture {
        replies: vec![
            execute(
                "parallel",
                "praxis host mcp call echo wait >/dev/null 2>&1 &\nsleep 0.5\npraxis host mcp call echo echo '{\"text\":\"hi\"}'",
            ),
            final_text("ok"),
        ]
        .into_iter(),
        requests: vec![],
    };
    let started = std::time::Instant::now();
    run_configured(&mut model, &config, "parallel")?;
    let output: Value = serde_json::from_str(
        model.requests[1]["input"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["type"] == "function_call_output" && item["call_id"] == "parallel")
            .unwrap()["output"]
            .as_str()
            .unwrap(),
    )?;
    assert!(
        output["output"]
            .as_str()
            .is_some_and(|text| text.contains("hi")),
        "{output} after {:?}",
        started.elapsed()
    );
    Ok(())
}

#[test]
fn oversized_skill_catalog_lists_names_only() -> Result<()> {
    let dir = root("skills-budget");
    let root = dir.path();
    let workspace = root.join("work");
    let config_path = root.join("config.toml");
    fs::create_dir_all(&workspace)?;
    for i in 0..30 {
        let skill = root.join(format!("skills/skill-{i}"));
        fs::create_dir_all(&skill)?;
        fs::write(
            skill.join("SKILL.md"),
            format!(
                "---\nname: skill-{i}\ndescription: {}\n---\nBody.\n",
                "long description ".repeat(10)
            ),
        )?;
    }
    fs::write(
        &config_path,
        "[model]\nname='fixture'\ncontext_window=20000\nreserve_output_tokens=1000\n",
    )?;
    let config = Config::load(Options {
        workspace: Some(workspace),
        config: Some(config_path),
        state_dir: Some(root.join("state")),
        ..Default::default()
    })?;
    let mut model = Fixture {
        replies: vec![final_text("ok")].into_iter(),
        requests: vec![],
    };
    run_configured(&mut model, &config, "hi")?;
    let instructions = model.requests[0]["instructions"].as_str().unwrap();
    assert!(instructions.contains("\nSkill skill-29"), "{instructions}");
    assert!(!instructions.contains("long description"), "{instructions}");
    assert!(
        instructions.contains("praxis.skills.list()"),
        "{instructions}"
    );
    Ok(())
}
