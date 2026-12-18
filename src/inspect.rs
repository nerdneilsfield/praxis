use crate::config::Config;

pub fn mcp_json(config: &Config) -> serde_json::Value {
    crate::mcp::report_json(&config.mcp)
}

pub fn skills_json(config: &Config) -> serde_json::Value {
    crate::skills::Skills::from_config(config).report_json()
}

mod diff;
pub(crate) use diff::workspace_diff;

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
        let diff = super::workspace_diff(&config.workspace, Default::default(), None, Some("f"))
            .unwrap()
            .diff;
        assert!(diff.contains("+b"));
        assert!(!marker.exists());
    }
}
