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
    let output = git(config, &["diff", "HEAD"])?;
    if output.status.success() {
        let mut diff = String::from_utf8(output.stdout)?;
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
            let added = git(config, &["diff", "--no-index", "--", "/dev/null", &path])?;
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

fn git(config: &Config, args: &[&str]) -> Result<Output> {
    Ok(Command::new("git")
        .arg("--no-optional-locks")
        .args(args)
        .current_dir(&config.workspace)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()?)
}
