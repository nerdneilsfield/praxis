mod common;

use httpmock::prelude::*;
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{BufRead, BufReader, Write},
    process::{Command, Output, Stdio},
    time::{Duration, Instant},
};

struct Fixture {
    root: tempfile::TempDir,
    server: MockServer,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let root = tempfile::Builder::new()
            .prefix(&format!("praxis-cli-{name}-"))
            .tempdir()
            .unwrap();
        let server = MockServer::start();
        fs::write(root.path().join("config.toml"), "[model]\nname='local/m'\n").unwrap();
        fs::write(
            root.path().join("models.json"),
            json!({"providers": {"local": {
                "baseUrl": format!("{}/v1", server.base_url()),
                "api": "openai-completions",
                "apiKey": "key",
                "models": [{"id": "m", "contextWindow": 128000, "maxTokens": 4096}]
            }}})
            .to_string(),
        )
        .unwrap();
        Self { root, server }
    }

    fn command(&self) -> Command {
        let root = self.root.path();
        let mut command = Command::new(env!("CARGO_BIN_EXE_praxis"));
        command
            .env_clear()
            .env("PATH", env::var_os("PATH").unwrap())
            .env("HOME", root)
            .args(["--workspace"])
            .arg(root)
            .arg("--config")
            .arg(root.join("config.toml"))
            .arg("--state-dir")
            .arg(root);
        command
    }

    fn exec(&self, args: &[&str]) -> Output {
        self.command().arg("exec").args(args).output().unwrap()
    }

    fn reply(&self, text: &str) {
        self.server.mock(|when, then| {
            when.method(POST).path("/v1/chat/completions");
            then.status(200)
                .header("content-type", "text/event-stream")
                .body(sse(text));
        });
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        common::stop_daemons(self.root.path());
    }
}

fn sse(text: &str) -> String {
    let chunks = [
        json!({"choices":[{"index":0,"delta":{"content":text},"finish_reason":"stop"}]}),
        json!({"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":2}}),
    ];
    let mut body: String = chunks.iter().map(|c| format!("data: {c}\n\n")).collect();
    body.push_str("data: [DONE]\n\n");
    body
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn exec_prints_the_answer_or_the_event_sequence() {
    let fixture = Fixture::new("output");
    fixture.reply("hello there");
    let output = fixture.exec(&["--foreground", "greet"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "hello there"
    );
    assert!(stderr(&output).contains("session "));

    let output = fixture.exec(&["--foreground", "--json", "greet"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let events: Vec<Value> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let kinds: Vec<&str> = events.iter().map(|e| e["type"].as_str().unwrap()).collect();
    assert_eq!(kinds.first(), Some(&"session.started"));
    assert_eq!(kinds[1], "turn.started");
    assert!(kinds.contains(&"message.delta"));
    assert_eq!(
        &kinds[kinds.len() - 2..],
        ["message.completed", "turn.completed"]
    );
}

#[test]
fn exit_codes_distinguish_failure_and_usage() {
    let fixture = Fixture::new("exit");
    // 2: usage errors, including an empty prompt and a root command without a terminal.
    assert_eq!(fixture.exec(&["--foreground", ""]).status.code(), Some(2));
    assert_eq!(fixture.exec(&["--bogus"]).status.code(), Some(2));
    let root = fixture.command().stdin(Stdio::null()).output().unwrap();
    assert_eq!(root.status.code(), Some(2));
    // 1: the turn failed.
    fixture.server.mock(|when, then| {
        when.method(POST).path("/v1/chat/completions");
        then.status(400).body("boom");
    });
    let failed = fixture.exec(&["--foreground", "x"]);
    assert_eq!(failed.status.code(), Some(1), "{}", stderr(&failed));
}

#[test]
fn merged_start_options_reject_session_and_last_together() {
    let fixture = Fixture::new("start-conflict");
    for args in [
        &["--last", "chat", "--session", "abc"][..],
        &["--session", "abc", "chat", "--last"],
        &["--last", "grill", "--session", "abc", "topic"],
        &["--session", "abc", "grill", "--last", "topic"],
    ] {
        let output = fixture.command().args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        let err = stderr(&output);
        assert!(
            err.contains("--session") && err.contains("--last"),
            "{args:?}: {err}"
        );
    }
}

#[test]
fn foreground_exec_rejects_other_terminals_and_exits_130_on_interrupt() {
    let fixture = Fixture::new("foreground");
    fixture.server.mock(|when, then| {
        when.method(POST).path("/v1/chat/completions");
        then.status(200)
            .header("content-type", "text/event-stream")
            .delay(Duration::from_secs(30))
            .body(sse("late"));
    });
    let mut child = fixture
        .command()
        .args(["exec", "--foreground", "wait"])
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
    let session = loop {
        let line = lines.next().expect("exec exited early").unwrap();
        if let Some(id) = line.strip_prefix("session ") {
            break id.trim().to_owned();
        }
    };
    for args in [
        vec!["queue", "more"],
        vec!["steer", "more"],
        vec!["redirect", "more"],
        vec!["dismiss", "1"],
        vec!["cancel"],
    ] {
        let output = fixture
            .command()
            .args(["session", &session])
            .args(&args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        assert!(
            stderr(&output).contains("foreground"),
            "{args:?}: {}",
            stderr(&output)
        );
    }
    // Queries still work against the committed records.
    let show = fixture
        .command()
        .args(["session", &session, "show", "--json"])
        .output()
        .unwrap();
    assert_eq!(show.status.code(), Some(0), "{}", stderr(&show));

    let pid = child.id().to_string();
    assert!(
        Command::new("kill")
            .args(["-INT", &pid])
            .status()
            .unwrap()
            .success()
    );
    let deadline = Instant::now() + Duration::from_secs(20);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "exec did not stop after SIGINT");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(status.code(), Some(130));
}

#[test]
fn host_namespace_only_works_inside_a_turn() {
    let fixture = Fixture::new("host");
    let output = fixture
        .command()
        .args(["host", "history", "read"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains("only works inside"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn programs_in_a_turn_run_the_user_cli_for_exec_and_sessions() {
    let fixture = Fixture::new("program");
    let command = "praxis sessions --json; praxis exec --foreground ''; echo code=$?";
    let tool = json!({"choices":[{"index":0,"delta":{"tool_calls":[{
        "index":0,"id":"call_1","type":"function",
        "function":{"name":"shell","arguments":json!({"command":command}).to_string()}
    }]}}]});
    let first = format!(
        "data: {tool}\n\ndata: {}\n\ndata: [DONE]\n\n",
        json!({"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]})
    );
    fixture.server.mock(|when, then| {
        when.method(POST)
            .path("/v1/chat/completions")
            .body_excludes("tool_call_id");
        then.status(200)
            .header("content-type", "text/event-stream")
            .body(first);
    });
    let second = fixture.server.mock(|when, then| {
        when.method(POST)
            .path("/v1/chat/completions")
            .body_includes("tool_call_id")
            .body_includes("code=2");
        then.status(200)
            .header("content-type", "text/event-stream")
            .body(sse("done"));
    });
    let output = fixture.exec(&["--foreground", "go"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    second.assert();
}

#[test]
fn doctor_lists_a_config_error_as_a_failed_check() {
    let fixture = Fixture::new("doctor");
    fs::write(
        fixture.root.path().join("config.toml"),
        "[model]\nname=123\n",
    )
    .unwrap();
    let output = fixture.command().arg("doctor").output().unwrap();
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("FAIL config"), "{text}");
    assert!(
        text.contains("config.toml") && text.contains("name"),
        "{text}"
    );
    assert!(text.contains("workspace"), "{text}");
}

#[test]
fn exec_exits_3_when_another_terminal_cancels_the_turn() {
    let fixture = Fixture::new("cancel");
    fixture.server.mock(|when, then| {
        when.method(POST).path("/v1/chat/completions");
        then.status(200)
            .header("content-type", "text/event-stream")
            .delay(Duration::from_secs(30))
            .body(sse("late"));
    });
    let mut child = fixture
        .command()
        .args(["exec", "wait"])
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
    let session = loop {
        let line = lines.next().expect("exec exited early").unwrap();
        if let Some(id) = line.strip_prefix("session ") {
            break id.trim().to_owned();
        }
    };
    let cancel = fixture
        .command()
        .args(["session", &session, "cancel"])
        .output()
        .unwrap();
    assert_eq!(cancel.status.code(), Some(0), "{}", stderr(&cancel));
    let deadline = Instant::now() + Duration::from_secs(20);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "exec did not stop after cancel");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(status.code(), Some(3));
}

#[test]
fn custom_provider_login_writes_auth_and_models_and_refresh_resyncs() {
    let fixture = Fixture::new("custom-provider");
    fs::remove_file(fixture.root.path().join("models.json")).unwrap();
    fs::write(fixture.root.path().join("config.toml"), "").unwrap();

    let mut initial = fixture.server.mock(|when, then| {
        when.method(GET)
            .path("/v1/models")
            .header("authorization", "Bearer sk-custom-1");
        then.status(200)
            .header("content-type", "application/json")
            .body(json!({"data": [{"id": "alpha-1"}, {"id": "alpha-2"}]}).to_string());
    });

    let mut login = fixture
        .command()
        .args(["auth", "login", "--custom"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = login.stdin.take().unwrap();
        writeln!(
            stdin,
            "my-gw\n{}/v1\nopenai-completions\nsk-custom-1",
            fixture.server.base_url()
        )
        .unwrap();
    }
    let login = login.wait_with_output().unwrap();
    assert_eq!(login.status.code(), Some(0), "{}", stderr(&login));
    initial.assert();

    let auth: Value =
        serde_json::from_str(&fs::read_to_string(fixture.root.path().join("auth.json")).unwrap())
            .unwrap();
    assert_eq!(auth["my-gw"]["type"], "api_key");
    assert_eq!(auth["my-gw"]["key"], "sk-custom-1");

    let models_file: Value =
        serde_json::from_str(&fs::read_to_string(fixture.root.path().join("models.json")).unwrap())
            .unwrap();
    assert_eq!(
        models_file["providers"]["my-gw"]["baseUrl"],
        format!("{}/v1", fixture.server.base_url())
    );
    assert_eq!(
        models_file["providers"]["my-gw"]["api"],
        "openai-completions"
    );
    assert_eq!(
        models_file["providers"]["my-gw"]["models"][0]["id"],
        "alpha-1"
    );
    assert_eq!(
        models_file["providers"]["my-gw"]["models"][1]["id"],
        "alpha-2"
    );

    let listed = fixture.command().arg("models").output().unwrap();
    assert_eq!(listed.status.code(), Some(0), "{}", stderr(&listed));
    let listed_text = String::from_utf8_lossy(&listed.stdout);
    assert!(listed_text.contains("my-gw/alpha-1"), "{listed_text}");
    assert!(listed_text.contains("my-gw/alpha-2"), "{listed_text}");

    let mut configured = models_file;
    configured["providers"]["my-gw"]["fast"] = json!(true);
    configured["providers"]["my-gw"]["models"][0]["fast"] = json!(false);
    fs::write(
        fixture.root.path().join("models.json"),
        configured.to_string(),
    )
    .unwrap();
    initial.delete();
    let updated = fixture.server.mock(|when, then| {
        when.method(GET)
            .path("/v1/models")
            .header("authorization", "Bearer sk-custom-1");
        then.status(200)
            .header("content-type", "application/json")
            .body(json!({"data": [{"id": "alpha-1"}, {"id": "alpha-3"}]}).to_string());
    });

    let refreshed = fixture
        .command()
        .args(["models", "--refresh"])
        .output()
        .unwrap();
    assert_eq!(refreshed.status.code(), Some(0), "{}", stderr(&refreshed));
    updated.assert();
    let refreshed_text = String::from_utf8_lossy(&refreshed.stdout);
    let line = |key: &str| {
        refreshed_text
            .lines()
            .find(|line| line.contains(key))
            .unwrap()
    };
    assert!(!line("my-gw/alpha-1").contains(" · fast"));
    assert!(line("my-gw/alpha-3").contains(" · fast"));
    assert!(
        !refreshed_text.contains("my-gw/alpha-2"),
        "{refreshed_text}"
    );
}

#[test]
fn gateway_fast_follows_the_selected_model() {
    let fixture = Fixture::new("gateway-fast");
    fs::write(fixture.root.path().join("config.toml"), "").unwrap();
    fs::write(
        fixture.root.path().join("models.json"),
        json!({"providers": {"magpie": {
            "baseUrl": fixture.server.url("/v1"),
            "api": "openai-completions",
            "apiKey": "test",
            "fast": true,
            "models": [{"id": "group/coding"}, {"id": "group/standard", "fast": false}]
        }}})
        .to_string(),
    )
    .unwrap();
    for (id, fast) in [("group/coding", true), ("group/standard", false)] {
        let expected = fixture.server.mock(|when, then| {
            when.method(POST)
                .path("/v1/chat/completions")
                .is_true(move |req| {
                    let body: Value = serde_json::from_slice(req.body_ref()).unwrap();
                    body["model"] == id
                        && if fast {
                            body["service_tier"] == "priority"
                        } else {
                            body.get("service_tier").is_none()
                        }
                });
            then.status(200)
                .header("content-type", "text/event-stream")
                .body(sse("ok"));
        });
        let output = fixture.exec(&["--model", &format!("magpie/{id}"), "--foreground", "hi"]);
        assert!(output.status.success(), "{}", stderr(&output));
        expected.assert();
    }
}

#[test]
fn multiple_accounts_switch_which_key_is_sent() {
    let dir = common::Scratch::new("praxis-cli-accounts-");
    let root = dir.path();
    let server = MockServer::start();
    fs::write(root.join("config.toml"), "[model]\nname = \"local/m\"\n").unwrap();
    fs::write(
        root.join("models.json"),
        json!({"providers": {"local": {
            "baseUrl": format!("{}/v1", server.base_url()),
            "api": "openai-completions",
            "models": [{"id": "m", "contextWindow": 128000, "maxTokens": 4096}]
        }}})
        .to_string(),
    )
    .unwrap();

    let cmd = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_praxis"));
        command
            .env_clear()
            .env("PATH", env::var_os("PATH").unwrap())
            .env("HOME", root)
            .args(["--workspace"])
            .arg(root)
            .arg("--config")
            .arg(root.join("config.toml"))
            .arg("--state-dir")
            .arg(root);
        command
    };

    let run_stdin = |args: &[&str], line: &str| {
        let mut child = cmd()
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(child.stdin.take().unwrap(), "{line}").unwrap();
        let output = child.wait_with_output().unwrap();
        assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    };

    run_stdin(&["auth", "login", "local"], "sk-default-key");
    run_stdin(
        &["auth", "login", "local", "--account", "work"],
        "sk-work-key",
    );

    let status = cmd().args(["auth", "status"]).output().unwrap();
    assert_eq!(status.status.code(), Some(0), "{}", stderr(&status));
    let status_text = String::from_utf8_lossy(&status.stdout);
    assert!(
        status_text.contains("local: logged in [default, *work]"),
        "{status_text}"
    );

    let mut work_mock = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/chat/completions")
            .header("authorization", "Bearer sk-work-key");
        then.status(200)
            .header("content-type", "text/event-stream")
            .body(sse("from-work"));
    });
    let out = cmd().args(["exec", "--foreground", "hi"]).output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    work_mock.assert();
    work_mock.delete();

    let switched = cmd().args(["auth", "use", "local"]).output().unwrap();
    assert_eq!(switched.status.code(), Some(0), "{}", stderr(&switched));
    let status = cmd().args(["auth", "status"]).output().unwrap();
    assert_eq!(status.status.code(), Some(0), "{}", stderr(&status));
    let status_text = String::from_utf8_lossy(&status.stdout);
    assert!(
        status_text.contains("local: logged in [*default, work]"),
        "{status_text}"
    );

    let default_mock = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/chat/completions")
            .header("authorization", "Bearer sk-default-key");
        then.status(200)
            .header("content-type", "text/event-stream")
            .body(sse("from-default"));
    });
    let out = cmd().args(["exec", "--foreground", "hi"]).output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    default_mock.assert();

    let logged_out = cmd()
        .args(["auth", "logout", "local", "--account", "work"])
        .output()
        .unwrap();
    assert_eq!(logged_out.status.code(), Some(0), "{}", stderr(&logged_out));
    let auth: Value =
        serde_json::from_str(&fs::read_to_string(root.join("auth.json")).unwrap()).unwrap();
    assert!(auth.get("local@work").is_none(), "{auth}");
    assert_eq!(auth["local"]["key"], "sk-default-key");
}

#[test]
fn session_goal_commands_set_show_and_clear() {
    let fixture = Fixture::new("goal");
    fixture.reply("hi");
    let output = fixture.exec(&["hello"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let session = stderr(&output)
        .lines()
        .find_map(|line| line.strip_prefix("session "))
        .expect("exec printed no session id")
        .trim()
        .to_owned();

    let set = fixture
        .command()
        .args([
            "session",
            &session,
            "goal",
            "--check",
            "echo check ok",
            "ship it",
        ])
        .output()
        .unwrap();
    assert_eq!(set.status.code(), Some(0), "{}", stderr(&set));
    assert!(String::from_utf8_lossy(&set.stdout).contains("goal ship it"));

    let shown = fixture
        .command()
        .args(["session", &session, "goal", "--json"])
        .output()
        .unwrap();
    assert_eq!(shown.status.code(), Some(0), "{}", stderr(&shown));
    let value: Value = serde_json::from_slice(&shown.stdout).unwrap();
    assert_eq!(value["goal"]["text"], "ship it");
    assert_eq!(value["goal"]["check"], "echo check ok");
    assert_eq!(value["goal"]["done"], false);

    let cleared = fixture
        .command()
        .args(["session", &session, "goal", "clear"])
        .output()
        .unwrap();
    assert_eq!(cleared.status.code(), Some(0), "{}", stderr(&cleared));
    let shown = fixture
        .command()
        .args(["session", &session, "goal"])
        .output()
        .unwrap();
    assert_eq!(shown.status.code(), Some(0), "{}", stderr(&shown));
    assert_eq!(String::from_utf8_lossy(&shown.stdout).trim(), "no goal");
}

#[test]
fn session_todo_set_does_not_fetch_history() {
    let fixture = Fixture::new("todo-set");
    let sock = fixture.root.path().join("daemon.sock");
    let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
    let seen = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut writer = stream;
        let mut methods = Vec::new();
        let mut line = String::new();
        while reader.read_line(&mut line).unwrap() > 0 {
            let req: Value = serde_json::from_str(&line).unwrap();
            let id = req["id"].clone();
            let method = req["method"].as_str().unwrap_or_default().to_owned();
            let result = match method.as_str() {
                "initialize" => json!({
                    "protocol": praxis::rpc::PROTOCOL_VERSION,
                    "version": env!("CARGO_PKG_VERSION"),
                    "build": praxis::rpc::build_id(),
                    "build_match": true,
                    "pid": std::process::id(),
                }),
                "session/resolve" => json!({"session_id": "s1"}),
                "control/apply" => json!({"report": "todo 0/1"}),
                other => {
                    let resp = json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": {"code": -32000, "message": format!("unexpected {other}")}
                    });
                    writeln!(writer, "{resp}").unwrap();
                    methods.push(method);
                    break;
                }
            };
            methods.push(method);
            writeln!(
                writer,
                "{}",
                json!({"jsonrpc": "2.0", "id": id, "result": result})
            )
            .unwrap();
            line.clear();
        }
        methods
    });

    let set = fixture
        .command()
        .args(["session", "s1", "todo", "set", "one"])
        .output()
        .unwrap();
    let methods = seen.join().unwrap();
    assert_eq!(set.status.code(), Some(0), "{}", stderr(&set));
    assert!(
        !methods.iter().any(|m| m == "session/history"),
        "{methods:?}"
    );
    assert_eq!(String::from_utf8_lossy(&set.stdout).trim(), "todo 0/1");
}
