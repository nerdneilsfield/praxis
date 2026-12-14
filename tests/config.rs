use praxis::{
    Session,
    config::{Config, Options},
};
use std::{
    env, fs,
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
            .args(["daemon", "start"])
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let socket = state.join("daemon.sock");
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
    let root = env::temp_dir().join(format!(
        "praxis-config-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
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
    let trusted = cli().arg("trust").output().unwrap();
    assert!(
        trusted.status.success(),
        "{}",
        String::from_utf8_lossy(&trusted.stderr)
    );
    let defaults = show(&mut cli());
    assert!(defaults.contains("execution.bun") && defaults.contains("120000"));
    assert!(!root.join(".config").exists());
    fs::write(
        &global,
        "[model]\nname='file-model'\nbase_url='https://file.invalid'\napi_key_env='TEST_KEY'",
    )
    .unwrap();
    fs::write(&project, "[check]\ncommand=['false']").unwrap();
    let mut cmd = cli();
    cmd.env("PRAXIS_CONFIG", &global)
        .env("PRAXIS_MODEL", "env-model")
        .env("PRAXIS_BASE_URL", "https://env.invalid")
        .env("TEST_KEY", "private-token")
        .args(["--model", "cli-model"]);
    let shown = show(&mut cmd);
    for value in [
        "cli-model",
        "https://env.invalid",
        "PRAXIS_BASE_URL",
        "TEST_KEY",
        "false",
    ] {
        assert!(shown.contains(value), "{shown}");
    }
    for value in ["private-token", "env-model", "file-model", "file.invalid"] {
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
    fs::write(&project, "[check]\ncommand=['false']\nrepair_rounds=2").unwrap();
    assert!(
        !cli()
            .args(["config", "show"])
            .output()
            .unwrap()
            .status
            .success()
    );
    for key in ["model", "execution", "unknown"] {
        fs::write(
            &project,
            format!("[{key}]\nbase_url='https://project.invalid'"),
        )
        .unwrap();
        let out = cli().args(["config", "show"]).output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && err.contains("project.toml") && err.contains(key),
            "{err}"
        );
    }
}

#[test]
fn model_catalog_switch_and_effort_persist() {
    let root = env::temp_dir().join(format!(
        "praxis-model-config-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&root).unwrap();
    let config_path = root.join("config.toml");
    let models_path = root.join("models.json");
    let state = std::path::PathBuf::from("/tmp").join(format!(
        "praxis-state-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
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
    let empty_usage = cli(&["--session", &id, "usage"]);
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
    let listed = cli(&["/models"]);
    assert!(
        listed.contains("* primary/real-alpha (Alpha)")
            && listed.contains("cached 0.15 /M")
            && listed.contains(" primary/real-beta "),
        "{listed}"
    );
    assert_eq!(
        cli(&["--session", &id, "/model", "primary/real-beta"]).trim(),
        "model primary/real-beta"
    );
    assert_eq!(
        cli(&["--session", &id, "/effort", "high"]).trim(),
        "effort high"
    );
    assert_eq!(
        cli(&["--session", &id, "/model", "real-alpha"]).trim(),
        "model real-alpha"
    );
    assert_eq!(
        cli(&["--session", &id, "/model", "primary/real-beta"]).trim(),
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
