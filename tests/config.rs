mod common;

use praxis::{
    Session,
    config::{Config, Options},
};
use std::{
    env, fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::net::UnixStream,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

struct Daemon(Child);

impl Daemon {
    fn start(root: &std::path::Path, config: &std::path::Path, state: &std::path::Path) -> Self {
        let child = Command::new(env!("CARGO_BIN_EXE_praxis"))
            .env_clear()
            .env("HOME", root)
            .env("PATH", env::var_os("PATH").unwrap())
            .arg("--workspace")
            .arg(root)
            .arg("--config")
            .arg(config)
            .arg("--state-dir")
            .arg(state)
            .args(["daemon", "run"])
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let socket = praxis::daemon::socket_path(state);
        let deadline = Instant::now() + Duration::from_secs(10);
        while UnixStream::connect(&socket).is_err() {
            assert!(
                Instant::now() < deadline,
                "daemon did not listen on {}",
                socket.display()
            );
            thread::sleep(Duration::from_millis(20));
        }
        Self(child)
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn config_sources_and_project_boundary() {
    let root_dir = common::Scratch::new("praxis-config-");
    let root = root_dir.path().to_path_buf();
    fs::create_dir_all(root.join(".praxis")).unwrap();
    let global = root.join("global.toml");
    let project = root.join(".praxis/project.toml");
    let cli = || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_praxis"));
        cmd.env_clear()
            .env("HOME", &root)
            .arg("--workspace")
            .arg(&root);
        cmd
    };
    let show = |cmd: &mut Command| {
        let out = cmd.args(["config", "show", "--sources"]).output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    let trusted = cli().args(["trust", "allow"]).output().unwrap();
    assert!(
        trusted.status.success(),
        "{}",
        String::from_utf8_lossy(&trusted.stderr)
    );
    let defaults = show(&mut cli());
    assert!(defaults.contains("execution.shell"));
    assert!(!defaults.contains("execution.bun"));
    assert!(root.join(".config/praxis/config.toml").exists());
    assert!(!root.join(".config/praxis/auth.json").exists());
    assert!(!root.join(".config/praxis/models.json").exists());
    fs::write(
        &global,
        "[model]\nname='file-model'\nbase_url='https://file.invalid'\napi_key_env='TEST_KEY'",
    )
    .unwrap();
    let mut cmd = cli();
    cmd.env("PRAXIS_CONFIG", &global)
        .env("PRAXIS_MODEL", "env-model")
        .env("PRAXIS_BASE_URL", "https://env.invalid")
        .env("TEST_KEY", "private-token");
    let shown = show(&mut cmd);
    for value in [
        "env-model",
        "https://env.invalid",
        "PRAXIS_BASE_URL",
        "TEST_KEY",
    ] {
        assert!(shown.contains(value), "{shown}");
    }
    for value in ["private-token", "file-model", "file.invalid"] {
        assert!(!shown.contains(value), "{shown}");
    }
    fs::write(
        &global,
        format!(
            "[workspaces.'{}']\nmemory_dir='global-notes'",
            root.display()
        ),
    )
    .unwrap();
    fs::write(&project, "[memory]\ndir='project-notes'").unwrap();
    let mapped = show(cli().arg("--config").arg(&global));
    assert!(mapped.contains("global-notes"), "{mapped}");
    for key in ["model", "execution", "unknown"] {
        fs::write(
            &project,
            format!("[{key}]\nbase_url='https://project.invalid'"),
        )
        .unwrap();
        // Unknown or global-only sections in project.toml are ignored with a warning
        // and must never override global model/execution settings.
        let out = cli().args(["config", "show"]).output().unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{key}: {err}");
        assert!(
            !stdout.contains("project.invalid"),
            "{key} leaked into config: {stdout}"
        );
    }
}

#[test]
fn model_catalog_switch_and_effort_persist() {
    let root_dir = tempfile::Builder::new()
        .prefix("praxis-model-")
        .tempdir()
        .unwrap();
    let state_dir = tempfile::Builder::new()
        .prefix("praxis-state-")
        .tempdir()
        .unwrap();
    let root = root_dir.path().to_path_buf();
    let state = state_dir.path().to_path_buf();
    let config_path = root.join("config.toml");
    let models_path = root.join("models.json");
    let override_url = "http://127.0.0.1:2/v1";
    let model_url = "http://127.0.0.1:3/v1";
    fs::write(
        &config_path,
        format!("[model]\nname='real-alpha'\neffort='low'\nbase_url='{model_url}'\n"),
    )
    .unwrap();
    fs::write(
        &models_path,
        r#"{
          "providers": {
            "primary": {
              "baseUrl": "http://127.0.0.1:1/v1",
              "api": "openai-responses",
              "apiKey": "$PRAXIS_TEST_KEY",
              "headers": {"x-provider": "$PRAXIS_TEST_HEADER"},
              "models": [
                {
                  "id": "real-alpha",
                  "name": "Alpha",
                  "contextWindow": 64000,
                  "maxTokens": 1000,
                  "cost": {"input": 1.5, "cacheRead": 0.15, "output": 6}
                },
                {
                  "id": "real-beta",
                  "contextWindow": 128000,
                  "maxTokens": 8192,
                  "cost": {"input": 3, "cacheRead": 0.3, "output": 12}
                }
              ]
            }
          }
        }"#,
    )
    .unwrap();
    let without_override = Config::load(Options {
        workspace: Some(root.clone()),
        config: Some(config_path.clone()),
        state_dir: Some(state.clone()),
        ..Default::default()
    })
    .unwrap();
    assert_eq!(
        without_override.base_url.as_deref(),
        Some("http://127.0.0.1:1/v1")
    );
    let options = || Options {
        workspace: Some(root.clone()),
        config: Some(config_path.clone()),
        state_dir: Some(state.clone()),
        base_url: Some(override_url.into()),
        ..Default::default()
    };
    let config = Config::load(options()).unwrap();
    let created = Session::create(&config).unwrap();
    let id = created.id().to_owned();
    drop(created);
    let cli = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_praxis"))
            .env_clear()
            .env("HOME", &root)
            .arg("--workspace")
            .arg(&root)
            .arg("--config")
            .arg(&config_path)
            .arg("--state-dir")
            .arg(&state)
            .env("PRAXIS_BASE_URL", override_url)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    };
    let _daemon = Daemon::start(&root, &config_path, &state);
    let empty_usage = cli(&["session", &id, "usage"]);
    assert!(empty_usage.contains("first token unknown"), "{empty_usage}");
    let shown = cli(&["config", "show", "--sources"]);
    for key in [
        "model.context_window",
        "model.reserve_output_tokens",
        "model.id",
        "model.api",
    ] {
        let line = shown
            .lines()
            .find(|line| line.starts_with(key))
            .unwrap_or_else(|| panic!("missing {key}: {shown}"));
        assert!(
            line.ends_with(&format!("({})", models_path.display())),
            "{line}"
        );
    }
    let listed = cli(&["models"]);
    assert!(
        listed.contains("* primary/real-alpha (Alpha)")
            && listed.contains("cached 0.15 /M")
            && listed.contains(" primary/real-beta "),
        "{listed}"
    );
    assert_eq!(
        cli(&["session", &id, "model", "primary/real-beta"]).trim(),
        "model primary/real-beta"
    );
    assert_eq!(
        cli(&["session", &id, "effort", "high"]).trim(),
        "effort high"
    );
    assert_eq!(
        cli(&["session", &id, "model", "real-alpha"]).trim(),
        "model real-alpha"
    );
    assert_eq!(
        cli(&["session", &id, "model", "primary/real-beta"]).trim(),
        "model primary/real-beta"
    );
    let resumed = Session::resume(&Config::load(options()).unwrap(), &id).unwrap();
    assert_eq!(
        resumed.fixed().model.name.as_deref(),
        Some("primary/real-beta")
    );
    assert_eq!(resumed.fixed().model.key, "primary/real-beta");
    assert_eq!(resumed.fixed().model.id, "real-beta");
    assert_eq!(
        resumed.fixed().model.base_url.as_deref(),
        Some(override_url)
    );
    assert_eq!(resumed.fixed().model.effort.as_deref(), Some("high"));
    assert_eq!(resumed.fixed().model.pricing.output, Some(12.0));

    fs::write(
        &models_path,
        r#"{
          "providers": {
            "primary": {
              "baseUrl": "http://127.0.0.1:1/v1",
              "api": "openai-responses",
              "models": [{"id": "real-alpha"}]
            },
            "secondary": {
              "baseUrl": "http://127.0.0.1:1/v1",
              "api": "openai-responses",
              "models": [{"id": "real-alpha"}]
            }
          }
        }"#,
    )
    .unwrap();
    let error = Config::load(options()).err().unwrap().to_string();
    assert!(error.contains("ambiguous"), "{error}");
    assert!(error.contains("primary/real-alpha"), "{error}");
    assert!(error.contains("secondary/real-alpha"), "{error}");
}

fn scratch(name: &str) -> (common::Scratch, std::path::PathBuf) {
    let dir = common::Scratch::new(&format!("praxis-{name}-"));
    let path = dir.path().to_path_buf();
    (dir, path)
}

fn praxis(root: &std::path::Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_praxis"))
        .env_clear()
        .env("HOME", root)
        .env("PATH", env::var_os("PATH").unwrap())
        .current_dir(root)
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn selecting_a_model_or_effort_never_creates_a_session() {
    let (_dir, root) = scratch("model-no-session");
    let config_path = root.join("config.toml");
    let state = root.join("state");
    fs::write(&config_path, "").unwrap();
    fs::write(
        root.join("models.json"),
        r#"{"providers":{"primary":{"baseUrl":"http://127.0.0.1:1/v1","api":"openai-responses",
            "models":[{"id":"real-alpha"},{"id":"real-beta"}]}}}"#,
    )
    .unwrap();
    let options = || Options {
        workspace: Some(root.clone()),
        config: Some(config_path.clone()),
        state_dir: Some(state.clone()),
        ..Default::default()
    };
    let first = Session::create(&Config::load(options()).unwrap())
        .unwrap()
        .id()
        .to_owned();
    let _daemon = Daemon::start(&root, &config_path, &state);
    let cli = |args: &[&str]| {
        let mut all = vec![
            "--workspace",
            root.to_str().unwrap(),
            "--config",
            config_path.to_str().unwrap(),
            "--state-dir",
            state.to_str().unwrap(),
        ];
        all.extend_from_slice(args);
        praxis(&root, &all)
    };
    let sessions = || {
        let out = cli(&["sessions", "--json"]);
        assert!(out.status.success());
        let listed: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        listed["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|session| session["session_id"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };

    let out = cli(&["session", &first, "model", "primary/real-beta"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "model primary/real-beta"
    );
    assert!(!String::from_utf8_lossy(&out.stderr).contains("session "));
    assert_eq!(sessions(), std::slice::from_ref(&first));

    let out = cli(&["session", &first, "effort", "high"]);
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "effort high");
    assert!(!String::from_utf8_lossy(&out.stderr).contains("session "));
    assert_eq!(sessions(), std::slice::from_ref(&first));

    // Without a name the same operations only read.
    let shown = cli(&["session", &first, "model"]);
    assert_eq!(
        String::from_utf8_lossy(&shown.stdout).trim(),
        "model primary/real-beta"
    );
    let shown = cli(&["session", &first, "effort", "--json"]);
    let shown: serde_json::Value = serde_json::from_slice(&shown.stdout).unwrap();
    assert_eq!(shown["effort"], "high");

    let stored = Session::resume(&Config::load(options()).unwrap(), &first).unwrap();
    assert_eq!(stored.fixed().model.key, "primary/real-beta");
    assert_eq!(stored.fixed().model.effort.as_deref(), Some("high"));
    drop(stored);

    // A bad level and an unknown session fail and leave no new session behind.
    assert_eq!(
        cli(&["session", &first, "effort", "bogus"]).status.code(),
        Some(1)
    );
    for args in [
        ["session", "no-such-session", "model", "primary/real-beta"],
        ["session", "no-such-session", "effort", "high"],
    ] {
        assert_eq!(cli(&args).status.code(), Some(1), "{args:?}");
    }
    assert_eq!(sessions(), std::slice::from_ref(&first));
}

#[test]
fn bad_configuration_names_file_and_key_and_leaves_help_and_daemon_status_usable() {
    let (_dir, root) = scratch("bad-config");
    let state = root.join("state");
    let config_path = root.join("config.toml");
    let cli = |args: &[&str]| {
        let mut all = vec![
            "--workspace",
            root.to_str().unwrap(),
            "--config",
            config_path.to_str().unwrap(),
            "--state-dir",
            state.to_str().unwrap(),
        ];
        all.extend_from_slice(args);
        praxis(&root, &all)
    };
    // Unknown keys in user config files are tolerated rather than blocking startup.
    for text in [
        "[model]\nbogus_key=1",
        "[execution]\nbogus_key=1",
        "bogus_key=1",
    ] {
        fs::write(&config_path, text).unwrap();
        let out = cli(&["config", "show"]);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{text}: {err}");
    }
    fs::write(&config_path, "").unwrap();
    for text in [
        r#"{"providers":{"p":{"baseUrl":"http://127.0.0.1:1/v1","api":"openai-completions","bogus_key":1}}}"#,
        r#"{"providers":{"p":{"baseUrl":"http://127.0.0.1:1/v1","api":"openai-completions","models":[{"id":"m","bogus_key":1}]}}}"#,
    ] {
        fs::write(root.join("models.json"), text).unwrap();
        let out = cli(&["config", "show"]);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{text}: {err}");
    }

    // Syntax and type errors still fail clearly and name the broken file.
    for text in ["[model]\nname=123\n", "not valid toml =="] {
        fs::write(&config_path, text).unwrap();
        let out = cli(&["config", "show"]);
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{text}: {err}");
        assert!(out.stdout.is_empty());
        assert!(err.contains("config.toml"), "{text}: {err}");
    }
    fs::write(&config_path, "").unwrap();
    for text in [r#"{"providers":{"p":{"models":"bad"}}}"#, "{broken json"] {
        fs::write(root.join("models.json"), text).unwrap();
        let out = cli(&["config", "show"]);
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{text}: {err}");
        assert!(err.contains("models.json"), "{text}: {err}");
    }
    fs::remove_file(root.join("models.json")).unwrap();

    // Help, version and background management work with a broken config.
    fs::write(&config_path, "[model]\nname=123\n").unwrap();
    for args in [&["--help"][..], &["--version"], &["daemon", "status"]] {
        let out = cli(args);
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!out.stdout.is_empty());
    }
    // Usage errors exit 2 and execution failures exit 1.
    for args in [
        &["session", "only-id"][..],
        &["session", "only-id", "cancel", "--bogus"],
        &["trust", "nope"],
        &["no-such-command"],
    ] {
        assert_eq!(cli(args).status.code(), Some(2), "{args:?}");
    }
    assert_eq!(cli(&["sessions"]).status.code(), Some(1));
}

#[test]
fn credentials_never_reach_configuration_or_diagnostic_output() {
    let (_dir, root) = scratch("credential-leak");
    let state = root.join("state");
    fs::write(root.join("config.toml"), "[model]\nname='gw/m1'\n").unwrap();
    fs::write(
        root.join("models.json"),
        r#"{"providers":{
            "gw":{"baseUrl":"http://127.0.0.1:1/v1","api":"openai-responses",
                  "apiKey":"LITERAL-MODELS-SECRET","headers":{"x-token":"LITERAL-HEADER-SECRET"},
                  "models":[{"id":"m1"}]},
            "cmd":{"baseUrl":"http://127.0.0.1:1/v1","api":"openai-responses",
                   "apiKey":"!echo COMMAND-SECRET","models":[{"id":"m2"}]}}}"#,
    )
    .unwrap();
    fs::write(
        root.join("auth.json"),
        r#"{"openai":{"type":"api_key","key":"AUTHJSON-KEY-SECRET"},
            "openai-codex":{"type":"oauth","access":"ACCESS-SECRET","refresh":"REFRESH-SECRET","expires":1,"accountId":"acct-1"}}"#,
    )
    .unwrap();
    let config_path = root.join("config.toml");
    for model in [
        "gw/m1",
        "cmd/m2",
        "openai/gpt-6.2-sol",
        "openai-codex/gpt-6.2-sol",
    ] {
        for args in [
            &["config", "show", "--sources"][..],
            &["doctor"],
            &["doctor", "--json"],
            &["auth", "status"],
            &["auth", "status", "--json"],
            &["models"],
            &["models", "--json"],
        ] {
            let mut all = vec![
                "--workspace",
                root.to_str().unwrap(),
                "--config",
                config_path.to_str().unwrap(),
                "--state-dir",
                state.to_str().unwrap(),
            ];
            all.extend_from_slice(args);
            let out = Command::new(env!("CARGO_BIN_EXE_praxis"))
                .env_clear()
                .env("HOME", &root)
                .env("PATH", env::var_os("PATH").unwrap())
                .env("PRAXIS_API_KEY", "ENV-KEY-SECRET")
                .env("PRAXIS_MODEL", model)
                .args(&all)
                .output()
                .unwrap();
            assert!(out.status.success(), "{model} {args:?}");
            let text = format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            assert!(!text.contains("SECRET"), "{model} {args:?}: {text}");
        }
    }
}

#[test]
fn state_dir_follows_cli_then_environment_then_default() {
    let (_dir, root) = scratch("state-precedence");
    fs::write(root.join("config.toml"), "").unwrap();
    let show = |cli: Option<&str>, env_dir: Option<&str>| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_praxis"));
        command
            .env_clear()
            .env("HOME", &root)
            .args(["--workspace"])
            .arg(&root)
            .arg("--config")
            .arg(root.join("config.toml"));
        if let Some(dir) = cli {
            command.args(["--state-dir", dir]);
        }
        if let Some(dir) = env_dir {
            command.env("PRAXIS_STATE_DIR", dir);
        }
        let out = command
            .args(["config", "show", "--sources"])
            .output()
            .unwrap();
        String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .find(|line| line.starts_with("state_dir"))
            .unwrap()
            .to_owned()
    };
    let cli_state = root.join("cli-state");
    let env_state = root.join("env-state");
    let (cli_state, env_state) = (cli_state.to_str().unwrap(), env_state.to_str().unwrap());
    assert_eq!(
        show(Some(cli_state), Some(env_state)),
        format!("state_dir = {cli_state} (CLI)")
    );
    assert_eq!(
        show(None, Some(env_state)),
        format!("state_dir = {env_state} (PRAXIS_STATE_DIR)")
    );
    assert_eq!(
        show(None, None),
        format!(
            "state_dir = {}/.local/state/praxis (default)",
            root.display()
        )
    );
}

#[test]
fn auth_login_use_and_logout_ignore_broken_config_and_models_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let config_path = root.join("config.toml");
    fs::write(&config_path, "bogus_unknown_key = 123\n").unwrap();
    fs::write(root.join("models.json"), "{not valid json").unwrap();
    fs::write(
        root.join("auth.json"),
        r#"{"openai":{"type":"api_key","key":"sk-1"},"openai@work":{"type":"api_key","key":"sk-2"}}"#,
    )
    .unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_praxis"))
            .env_clear()
            .env("HOME", root)
            .env("PATH", env::var_os("PATH").unwrap())
            .arg("--config")
            .arg(&config_path)
            .args(args)
            .output()
            .unwrap()
    };

    let use_work = run(&["auth", "use", "openai", "--account", "work"]);
    assert!(
        use_work.status.success(),
        "{}",
        String::from_utf8_lossy(&use_work.stderr)
    );
    let logout = run(&["auth", "logout", "openai"]);
    assert!(
        logout.status.success(),
        "{}",
        String::from_utf8_lossy(&logout.stderr)
    );
    let store = praxis::auth::AuthStore::new(&config_path);
    assert_eq!(store.api_key("openai").unwrap().as_deref(), Some("sk-2"));
}

fn read_responses_request(stream: &mut TcpStream) -> serde_json::Value {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut line = String::new();
    let mut length = 0;
    loop {
        line.clear();
        assert!(reader.read_line(&mut line).unwrap() > 0);
        let text = line.trim_end();
        if text.is_empty() {
            break;
        }
        if let Some((name, value)) = text.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().unwrap();
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    serde_json::from_slice(&body).unwrap()
}

#[test]
fn instructions_include_home_config_project_and_local_agents_in_order() {
    let (_dir, root) = scratch("agents-files");
    let home = root.join("home");
    let workspace = root.join("workspace");
    let config_dir = root.join("settings");
    let state = root.join("state");
    fs::create_dir_all(home.join(".agents")).unwrap();
    fs::create_dir_all(workspace.join(".praxis/memories")).unwrap();
    fs::create_dir_all(&config_dir).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    fs::write(
        config_dir.join("config.toml"),
        format!("[model]\nname='local'\nbase_url='{base_url}'\napi_key_env=''\n"),
    )
    .unwrap();
    // Shared between tools, this file is often a link into dotfiles.
    fs::create_dir_all(root.join("dotfiles")).unwrap();
    fs::write(root.join("dotfiles/AGENTS.md"), "HOME_AGENTS_INSTRUCTION").unwrap();
    std::os::unix::fs::symlink(
        root.join("dotfiles/AGENTS.md"),
        home.join(".agents/AGENTS.md"),
    )
    .unwrap();
    fs::write(config_dir.join("AGENTS.md"), "CONFIG_AGENTS_INSTRUCTION").unwrap();
    fs::write(workspace.join("AGENTS.md"), "PROJECT_AGENTS_INSTRUCTION").unwrap();
    fs::write(
        workspace.join("AGENTS.local.md"),
        "PROJECT_LOCAL_INSTRUCTION",
    )
    .unwrap();
    praxis::config::set_project_trust(&state, &workspace, true).unwrap();

    let gateway = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let request = read_responses_request(&mut stream);
        let instructions = request["instructions"].as_str().unwrap().to_owned();
        let output = serde_json::json!([{
            "type": "message",
            "role": "assistant",
            "content": [{"type": "output_text", "text": "done"}]
        }]);
        let body = format!(
            "{}{}",
            common::text_delta("done"),
            common::completed("local", &output, None)
        );
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        stream.flush().unwrap();
        instructions
    });
    let command = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_praxis"));
        command
            .env_clear()
            .env("HOME", &home)
            .env("PATH", env::var_os("PATH").unwrap())
            .arg("--workspace")
            .arg(&workspace)
            .arg("--config")
            .arg(config_dir.join("config.toml"))
            .arg("--state-dir")
            .arg(&state);
        command
    };
    let out = command()
        .args(["exec", "--foreground", "hello"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let instructions = gateway.join().unwrap();
    let find = |needle: &str| {
        instructions
            .find(needle)
            .unwrap_or_else(|| panic!("missing {needle}: {instructions}"))
    };
    let order = [
        find("HOME_AGENTS_INSTRUCTION"),
        find("CONFIG_AGENTS_INSTRUCTION"),
        find("PROJECT_AGENTS_INSTRUCTION"),
        find("PROJECT_LOCAL_INSTRUCTION"),
    ];
    assert!(
        order.windows(2).all(|pair| pair[0] < pair[1]),
        "{instructions}"
    );
    assert!(
        instructions.contains("AGENTS.local.md") && instructions.contains(".agents/AGENTS.md"),
        "{instructions}"
    );

    let session = String::from_utf8_lossy(&out.stderr)
        .lines()
        .find_map(|line| line.strip_prefix("session ").map(str::trim))
        .unwrap()
        .to_owned();
    let context = command()
        .args(["session", &session, "context", "--json"])
        .output()
        .unwrap();
    assert!(
        context.status.success(),
        "{}",
        String::from_utf8_lossy(&context.stderr)
    );
    let context: serde_json::Value = serde_json::from_slice(&context.stdout).unwrap();
    let documents = context["documents"].as_array().unwrap();
    assert_eq!(documents.len(), 4, "{documents:?}");
    assert_eq!(documents[0]["scope"], "global");
    assert_eq!(documents[0]["kind"], "agents");
    assert!(
        documents[0]["path"]
            .as_str()
            .unwrap()
            .ends_with("home/.agents/AGENTS.md")
    );
    assert!(
        documents[1]["path"]
            .as_str()
            .unwrap()
            .ends_with("settings/AGENTS.md")
    );
    assert_eq!(documents[2]["scope"], "project");
    assert_eq!(documents[2]["kind"], "agents");
    assert_eq!(documents[3]["scope"], "project");
    assert_eq!(documents[3]["kind"], "agents-local");
    assert!(
        documents[3]["path"]
            .as_str()
            .unwrap()
            .ends_with("workspace/AGENTS.local.md")
    );

    let report = command()
        .args(["session", &session, "context"])
        .output()
        .unwrap();
    assert!(
        report.status.success(),
        "{}",
        String::from_utf8_lossy(&report.stderr)
    );
    let report = String::from_utf8_lossy(&report.stdout);
    assert!(
        report.contains("AGENTS.local.md") && report.contains(".agents/AGENTS.md"),
        "{report}"
    );
    let reloaded = command()
        .args(["session", &session, "reload"])
        .output()
        .unwrap();
    assert!(
        reloaded.status.success(),
        "{}",
        String::from_utf8_lossy(&reloaded.stderr)
    );
    let reloaded = String::from_utf8_lossy(&reloaded.stdout);
    assert!(
        reloaded.contains("project agents-local")
            && reloaded.contains("global agents")
            && reloaded.contains("AGENTS.local.md"),
        "{reloaded}"
    );
}
