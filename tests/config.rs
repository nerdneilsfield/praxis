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
