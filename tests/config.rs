use praxis::{
    Session,
    config::{Config, Options},
};
use std::{env, fs, process::Command};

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
    let state = root.join("state");
    fs::write(
        &config_path,
        "[model]\nname='alpha'\neffort='low'\n\
         [models.alpha]\nbase_url='http://127.0.0.1:1/v1'\napi_key_env=''\n\
         context_window=64000\nreserve_output_tokens=1000\n\
         [models.alpha.pricing]\ninput=1.5\ncached_input=0.15\noutput=6\n\
         [models.beta]\nbase_url='http://127.0.0.1:1/v1'\napi_key_env=''\n\
         context_window=128000\nreserve_output_tokens=8192\n\
         [models.beta.pricing]\ninput=3\ncached_input=0.3\noutput=12\n",
    )
    .unwrap();
    let options = || Options {
        workspace: Some(root.clone()),
        config: Some(config_path.clone()),
        state_dir: Some(state.clone()),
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
    let empty_usage = cli(&["--session", &id, "usage"]);
    assert!(empty_usage.contains("first token unknown"), "{empty_usage}");
    let shown = cli(&["config", "show", "--sources"]);
    for key in [
        "model.api_key_env",
        "model.context_window",
        "model.reserve_output_tokens",
    ] {
        let line = shown
            .lines()
            .find(|line| line.starts_with(key))
            .unwrap_or_else(|| panic!("missing {key}: {shown}"));
        assert!(
            line.ends_with(&format!("({})", config_path.display())),
            "{line}"
        );
    }
    let listed = cli(&["/models"]);
    assert!(
        listed.contains("* alpha")
            && listed.contains("cached 0.15 /M")
            && listed.contains(" beta "),
        "{listed}"
    );
    assert_eq!(
        cli(&["--session", &id, "/model", "beta"]).trim(),
        "model beta"
    );
    assert_eq!(
        cli(&["--session", &id, "/effort", "high"]).trim(),
        "effort high"
    );
    let resumed = Session::resume(&Config::load(options()).unwrap(), &id).unwrap();
    assert_eq!(resumed.fixed().model.name.as_deref(), Some("beta"));
    assert_eq!(resumed.fixed().model.effort.as_deref(), Some("high"));
    assert_eq!(resumed.fixed().model.pricing.output, Some(12.0));
}
