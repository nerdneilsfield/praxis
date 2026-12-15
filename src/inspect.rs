use crate::{
    Result,
    config::{Config, ProjectTrust},
};
use std::process::{Command, Output};

pub fn mcp_json(config: &Config) -> serde_json::Value {
    crate::mcp::report_json(&config.mcp)
}

pub fn skills_json(config: &Config) -> serde_json::Value {
    crate::skills::Skills::from_config(config).report_json()
}

/// The effective configuration as a JSON object of key to value and source.
pub fn config_json(config: &Config) -> serde_json::Value {
    config.show_json()
}

pub fn report(config: &Config, command: &str) -> Result<String> {
    match command {
        "mcp" => Ok(crate::mcp::report(&config.mcp)),
        "skills" => Ok(crate::skills::Skills::from_config(config).report()),
        "diff" => diff_with_status(config).map(|(text, _)| text),
        "trust" => Ok(
            ProjectTrust::resolve(config.workspace.clone(), config.state_dir.clone())?
                .status
                .as_str()
                .into(),
        ),
        "config" => Ok(config_report(config)),
        _ => Err(format!("unknown command {command:?}").into()),
    }
}

fn config_report(config: &Config) -> String {
    let model = [
        config.model.as_deref(),
        Some(config.model_key.as_str()),
        Some(config.model_id.as_str()),
    ]
    .into_iter()
    .flatten()
    .find(|value| !value.is_empty())
    .unwrap_or("not configured");
    format!(
        "workspace {}\nmodel {model}\nprovider {}\napi {}\neffort {}\ncontext {} · reserve {}\ntrust {}",
        config.workspace.display(),
        config.model_provider.as_deref().unwrap_or("none"),
        config.api.as_str(),
        config.effort.as_deref().unwrap_or("default"),
        config.context_window,
        config.reserve_output_tokens,
        config.project_trusted,
    )
}

pub(crate) fn diff_with_status(config: &Config) -> Result<(String, &'static str)> {
    let output = git(config, &["diff", "--no-ext-diff", "--no-textconv", "HEAD"])?;
    if output.status.success() {
        let mut diff = String::from_utf8_lossy(&output.stdout).into_owned();
        let untracked = git(
            config,
            &["ls-files", "--others", "--exclude-standard", "-z"],
        )?;
        for path in untracked
            .stdout
            .split(|byte| *byte == 0)
            .filter(|p| !p.is_empty())
        {
            let path = String::from_utf8_lossy(path);
            // `--no-index` exits with 1 when the files differ.
            let added = git(
                config,
                &[
                    "diff",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--no-index",
                    "--",
                    "/dev/null",
                    &path,
                ],
            )?;
            diff.push_str(&String::from_utf8_lossy(&added.stdout));
        }
        return Ok(if diff.trim().is_empty() {
            ("no changes".into(), "clean")
        } else {
            (diff, "changes")
        });
    }

    let head = git(config, &["rev-parse", "--verify", "--quiet", "HEAD"])?;
    let repository = git(config, &["rev-parse", "--is-inside-work-tree"])?;
    if !head.status.success()
        && repository.status.success()
        && repository.stdout.trim_ascii() == b"true"
    {
        return Ok(("empty repository".into(), "empty_repository"));
    }
    Err(format!(
        "git diff HEAD failed: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    )
    .into())
}

/// Runs git in a workspace that may not be trusted, so repository config
/// must not start a program: no fsmonitor hook, external diff or textconv.
fn git(config: &Config, args: &[&str]) -> Result<Output> {
    Ok(Command::new("git")
        .args(["--no-optional-locks", "-c", "core.fsmonitor=false"])
        .args(args)
        .current_dir(&config.workspace)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()?)
}

#[cfg(test)]
mod tests {
    use crate::config::{Config, Options};
    use std::{fs, process::Command};

    #[test]
    fn diff_does_not_run_repository_diff_programs() {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("repo");
        let marker = root.path().join("ran");
        fs::create_dir(&repo).unwrap();
        let git = |args: &[&str]| {
            assert!(
                Command::new("git")
                    .current_dir(&repo)
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            );
        };
        git(&["init", "-q"]);
        fs::write(repo.join("f"), "a\n").unwrap();
        git(&["add", "f"]);
        git(&[
            "-c",
            "user.name=a",
            "-c",
            "user.email=a@b",
            "commit",
            "-qm",
            "i",
        ]);
        fs::write(repo.join("f"), "b\n").unwrap();
        let program = format!("sh -c 'touch {}' --", marker.display());
        git(&["config", "diff.external", &program]);
        let path = root.path().join("config.toml");
        fs::write(&path, "").unwrap();
        let config = Config::load(Options {
            workspace: Some(repo.clone()),
            config: Some(path),
            state_dir: Some(root.path().join("state")),
            ..Default::default()
        })
        .unwrap();
        let (diff, status) = super::diff_with_status(&config).unwrap();
        assert_eq!(status, "changes");
        assert!(diff.contains("+b"));
        assert!(!marker.exists());
    }
}
