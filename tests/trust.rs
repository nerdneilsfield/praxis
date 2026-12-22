mod common;

use praxis::{
    Approver, Provider, ProviderResponse, Result, Session,
    config::{Config, Options, set_project_trust},
};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    env, fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    process::{Command, Stdio},
    thread,
};

fn root(name: &str) -> common::Scratch {
    common::Scratch::new(&format!("praxis-{name}-"))
}

fn cli(home: &Path, workspace: &Path, state: &Path, config: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_praxis"));
    command
        .env_clear()
        .env("HOME", home)
        .env("PATH", env::var_os("PATH").unwrap())
        .arg("--workspace")
        .arg(workspace)
        .arg("--state-dir")
        .arg(state)
        .arg("--config")
        .arg(config);
    command
}

fn output(command: &mut Command, args: &[&str]) -> Result<std::process::Output> {
    let out = command.args(args).output()?;
    if !out.status.success() {
        return Err(format!(
            "praxis {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        )
        .into());
    }
    Ok(out)
}

#[test]
fn cli_trust_status_is_independent_of_project_config() -> Result<()> {
    let dir = root("trust-cli");
    let root = dir.path();
    let home = root.join("home");
    let workspace = root.join("work");
    let state = root.join("state");
    let config = home.join(".config/praxis/config.toml");
    fs::create_dir_all(workspace.join("project-memory"))?;
    fs::create_dir_all(config.parent().unwrap())?;
    fs::write(
        &config,
        "[model]\nname='local'\nbase_url='http://127.0.0.1:1/v1'\napi_key_env=''\n",
    )?;
    let project = workspace.join(".praxis/project.toml");
    fs::create_dir_all(project.parent().unwrap())?;
    let project_text = "[memory]\ndir='project-memory'\n";
    fs::write(&project, project_text)?;

    let status = output(
        &mut cli(&home, &workspace, &state, &config),
        &["trust", "status"],
    )?;
    assert!(String::from_utf8(status.stdout)?.starts_with("unset:"));
    let shown = output(
        &mut cli(&home, &workspace, &state, &config),
        &["config", "show"],
    )?;
    let shown = String::from_utf8(shown.stdout)?;
    for expected in [
        "project.trust = unset",
        "project.enabled = false",
        "project.memory.dir = project-memory",
    ] {
        assert!(shown.contains(expected), "{shown}");
    }
    assert!(!state.join("trust.toml").exists());
    assert_eq!(fs::read_to_string(&project)?, project_text);

    output(
        &mut cli(&home, &workspace, &state, &config),
        &["trust", "allow"],
    )?;
    let status = output(
        &mut cli(&home, &workspace, &state, &config),
        &["trust", "status"],
    )?;
    assert!(String::from_utf8(status.stdout)?.starts_with("trusted:"));
    let shown = output(
        &mut cli(&home, &workspace, &state, &config),
        &["config", "show"],
    )?;
    let shown = String::from_utf8(shown.stdout)?;
    assert!(
        shown.contains("project.trust = trusted") && shown.contains("project.enabled = true"),
        "{shown}"
    );
    assert!(state.join("trust.toml").exists());
    assert_eq!(fs::read_to_string(&project)?, project_text);

    output(
        &mut cli(&home, &workspace, &state, &config),
        &["trust", "deny"],
    )?;
    let status = output(
        &mut cli(&home, &workspace, &state, &config),
        &["trust", "status"],
    )?;
    assert!(String::from_utf8(status.stdout)?.starts_with("untrusted:"));
    fs::write(&project, "[model]\nbase_url='https://invalid.invalid'")?;
    let shown = output(
        &mut cli(&home, &workspace, &state, &config),
        &["config", "show"],
    )?;
    assert!(
        String::from_utf8(shown.stdout)?.contains("project.enabled = false"),
        "an invalid project config blocked an untrusted workspace"
    );
    Ok(())
}

fn read_request(stream: &mut TcpStream) -> Result<Value> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    let mut length = 0;
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            return Err("gateway connection closed before the request ended".into());
        }
        let text = line.trim_end();
        if text.is_empty() {
            break;
        }
        if let Some((name, value)) = text.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse()?;
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    Ok(serde_json::from_slice(&body)?)
}

fn respond(stream: &mut TcpStream, output: Value) -> Result<()> {
    let text = common::text(&output);
    let body = if text.is_empty() {
        common::completed("local", &output, None)
    } else {
        format!(
            "{}{}",
            common::text_delta(&text),
            common::completed("local", &output, None)
        )
    };
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )?;
    stream.flush()?;
    Ok(())
}

#[test]
fn non_tty_run_skips_project_inputs_but_keeps_shell() -> Result<()> {
    let dir = root("trust-nontty");
    let root = dir.path();
    let home = root.join("home");
    let workspace = root.join("work");
    let state = root.join("state");
    let config = home.join(".config/praxis/config.toml");
    fs::create_dir_all(config.parent().unwrap().join("memories"))?;
    fs::create_dir_all(workspace.join(".praxis/memories"))?;
    fs::write(
        &config,
        "[model]\nname='local'\nbase_url='http://127.0.0.1:1/v1'\napi_key_env='TEST_MODEL_KEY'\n",
    )?;
    fs::write(
        config.parent().unwrap().join("AGENTS.md"),
        "GLOBAL_USER_INSTRUCTION",
    )?;
    fs::write(
        config.parent().unwrap().join("memories/MEMORY.md"),
        "GLOBAL_USER_MEMORY",
    )?;
    fs::write(workspace.join("AGENTS.md"), "PROJECT_ONLY_INSTRUCTION")?;
    fs::write(
        workspace.join(".praxis/memories/MEMORY.md"),
        "PROJECT_ONLY_MEMORY",
    )?;

    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base_url = format!("http://{}/v1", listener.local_addr()?);
    let gateway = thread::spawn(move || {
        let (mut first, _) = listener.accept().unwrap();
        let request = read_request(&mut first).unwrap();
        let instructions = request["instructions"].as_str().unwrap_or_default();
        assert!(
            instructions.contains("GLOBAL_USER_INSTRUCTION"),
            "{instructions}"
        );
        assert!(
            instructions.contains("GLOBAL_USER_MEMORY"),
            "{instructions}"
        );
        assert!(!instructions.contains("PROJECT_ONLY"), "{instructions}");
        assert!(
            instructions.contains("Programs run in a sandbox"),
            "{instructions}"
        );
        respond(
            &mut first,
            json!([{
                "type": "function_call",
                "name": "shell",
                "call_id": "shell",
                "arguments": json!({
                    "command": "printf ran > shell-ran"
                }).to_string()
            }]),
        )
        .unwrap();

        let (mut second, _) = listener.accept().unwrap();
        let request = read_request(&mut second).unwrap();
        assert_eq!(request["input"].as_array().map(Vec::len), Some(3));
        respond(
            &mut second,
            json!([{
                "type": "message",
                "role": "assistant",
                "content": [{"type": "output_text", "text": "done"}]
            }]),
        )
        .unwrap();
    });

    let run = cli(&home, &workspace, &state, &config)
        .env("TEST_MODEL_KEY", "test-key")
        .args(["exec", "--foreground", "--model", "local", "--base-url"])
        .arg(base_url)
        .arg("test")
        .stdin(Stdio::null())
        .output()?;
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(String::from_utf8(run.stdout)?.trim(), "done");
    assert!(String::from_utf8(run.stderr)?.contains("under the [sandbox] setting"));
    assert_eq!(fs::read_to_string(workspace.join("shell-ran"))?, "ran");
    assert!(!state.join("trust.toml").exists());
    gateway.join().unwrap();
    Ok(())
}

struct Fixture {
    replies: VecDeque<Value>,
    requests: Vec<Value>,
}

impl Provider for Fixture {
    fn respond(&mut self, request: Value) -> Result<ProviderResponse> {
        self.requests.push(request);
        let output = self.replies.pop_front().ok_or("unexpected model request")?["output"]
            .as_array()
            .cloned()
            .ok_or("reply without output")?;
        Ok(output.into())
    }
}

fn answer(text: &str) -> Value {
    json!({"output": [{
        "type": "message",
        "role": "assistant",
        "content": [{"type": "output_text", "text": text}]
    }]})
}

struct Unused;

impl Approver for Unused {
    fn confirm(&mut self, _path: &str, _diff: &str) -> Result<bool> {
        Err("refine should not ask for confirmation on an untrusted project".into())
    }
}

#[test]
fn revocation_protects_resume_reload_and_refine() -> Result<()> {
    let dir = root("trust-revoke");
    let root = dir.path();
    let home = root.join("home");
    let workspace = root.join("work");
    let state = root.join("state");
    let config_path = home.join(".config/praxis/config.toml");
    fs::create_dir_all(config_path.parent().unwrap().join("memories"))?;
    fs::create_dir_all(workspace.join(".praxis/memories"))?;
    fs::write(
        &config_path,
        "[model]\nname='local'\nbase_url='http://127.0.0.1:1/v1'\napi_key_env=''\n",
    )?;
    fs::write(
        config_path.parent().unwrap().join("AGENTS.md"),
        "GLOBAL_USER_INSTRUCTION",
    )?;
    fs::write(workspace.join("AGENTS.md"), "PROJECT_ONLY_INSTRUCTION")?;

    let options = |trusted: bool| -> Result<Config> {
        set_project_trust(&state, &workspace, trusted)?;
        Config::load(Options {
            workspace: Some(workspace.clone()),
            config: Some(config_path.clone()),
            state_dir: Some(state.clone()),
            ..Default::default()
        })
    };
    let trusted = options(true)?;
    let stale = Session::create(&trusted)?;
    let id = stale.id().to_owned();
    drop(stale);
    let mut session = Session::create(&trusted)?;

    let untrusted = options(false)?;
    let error = Session::resume(&untrusted, &id)
        .err()
        .ok_or("an untrusted resume was accepted")?
        .to_string();
    assert!(
        error.contains("trust") && error.contains("Reopen"),
        "{error}"
    );

    let reloaded = session.reload(&untrusted)?;
    assert!(reloaded.contains("project files disabled"), "{reloaded}");
    let mut model = Fixture {
        replies: VecDeque::from([answer("ok")]),
        requests: Vec::new(),
    };
    assert_eq!(session.turn(&mut model, "hello")?, "ok");
    let instructions = model.requests[0]["instructions"]
        .as_str()
        .unwrap_or_default();
    assert!(instructions.contains("GLOBAL_USER_INSTRUCTION"));
    assert!(!instructions.contains("PROJECT_ONLY_INSTRUCTION"));

    let mut unused = Unused;
    let mut refine = Fixture {
        replies: VecDeque::new(),
        requests: Vec::new(),
    };
    let error = session
        .refine(&untrusted, &mut refine, false, &mut unused)
        .err()
        .ok_or("untrusted project refine was accepted")?
        .to_string();
    assert!(error.contains("project trust"), "{error}");
    assert!(refine.requests.is_empty());

    let mut model = Fixture {
        replies: VecDeque::from([answer("still ok")]),
        requests: Vec::new(),
    };
    assert_eq!(session.turn(&mut model, "again")?, "still ok");
    let instructions = model.requests[0]["instructions"]
        .as_str()
        .unwrap_or_default();
    assert!(!instructions.contains("PROJECT_ONLY_INSTRUCTION"));
    Ok(())
}

#[test]
fn project_skills_and_mcp_servers_load_only_while_the_workspace_is_trusted() -> Result<()> {
    let dir = root("trust-extensions");
    let root = dir.path();
    let home = root.join("home");
    let workspace = root.join("work");
    let state = root.join("state");
    let config = home.join(".config/praxis/config.toml");
    fs::create_dir_all(config.parent().unwrap())?;
    fs::write(&config, "")?;
    fs::create_dir_all(home.join(".agents/skills/mine"))?;
    fs::write(
        home.join(".agents/skills/mine/SKILL.md"),
        "---\nname: mine\ndescription: user skill\n---\nbody\n",
    )?;
    fs::create_dir_all(workspace.join(".agents/skills/shared"))?;
    fs::write(
        workspace.join(".agents/skills/shared/SKILL.md"),
        "---\nname: shared\ndescription: project skill\n---\nbody\n",
    )?;
    fs::create_dir_all(workspace.join(".praxis"))?;
    fs::write(
        workspace.join(".praxis/mcp.json"),
        r#"{"mcpServers":{"project-server":{"command":"true"}}}"#,
    )?;
    let listing = |args: &[&str]| -> Result<String> {
        let out = output(&mut cli(&home, &workspace, &state, &config), args)?;
        Ok(String::from_utf8(out.stdout)?)
    };

    for status in [None, Some("deny")] {
        if let Some(command) = status {
            output(
                &mut cli(&home, &workspace, &state, &config),
                &["trust", command],
            )?;
        }
        let skills = listing(&["skills"])?;
        assert!(
            skills.contains("mine") && !skills.contains("shared"),
            "{skills}"
        );
        assert!(!listing(&["mcp"])?.contains("project-server"));
    }

    output(
        &mut cli(&home, &workspace, &state, &config),
        &["trust", "allow"],
    )?;
    let skills = listing(&["skills"])?;
    assert!(
        skills.contains("mine") && skills.contains("shared"),
        "{skills}"
    );
    assert!(listing(&["mcp"])?.contains("project-server"));
    Ok(())
}

#[test]
fn editing_project_config_and_skills_keeps_existing_trust() -> Result<()> {
    let dir = root("trust-persist");
    let root = dir.path();
    let home = root.join("home");
    let workspace = root.join("work");
    let state = root.join("state");
    let config = home.join(".config/praxis/config.toml");
    fs::create_dir_all(config.parent().unwrap())?;
    fs::write(&config, "")?;
    fs::create_dir_all(workspace.join(".praxis"))?;
    let project = workspace.join(".praxis/project.toml");
    fs::write(&project, "[[hooks]]\nevent='turn_end'\ncommand='true'\n")?;
    fs::create_dir_all(workspace.join(".agents/skills/demo"))?;
    let skill = workspace.join(".agents/skills/demo/SKILL.md");
    fs::write(&skill, "---\nname: demo\ndescription: initial\n---\nbody\n")?;
    let run = |args: &[&str]| -> Result<String> {
        let out = output(&mut cli(&home, &workspace, &state, &config), args)?;
        Ok(String::from_utf8(out.stdout)?)
    };

    run(&["trust", "allow"])?;
    assert!(run(&["trust", "status"])?.starts_with("trusted:"));
    assert!(run(&["config", "show"])?.contains("project.enabled = true"));

    fs::write(&project, "[[hooks]]\nevent='turn_end'\ncommand='false'\n")?;
    fs::write(
        &skill,
        "---\nname: demo\ndescription: edited\n---\nupdated body\n",
    )?;
    assert!(run(&["trust", "status"])?.starts_with("trusted:"));
    let shown = run(&["config", "show"])?;
    assert!(
        shown.contains("project.trust = trusted") && shown.contains("project.enabled = true"),
        "{shown}"
    );
    Ok(())
}
