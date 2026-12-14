use std::process::Command;
use tempfile::TempDir;

struct Cli(TempDir);

impl Cli {
    fn run(&self, args: &[&str]) -> String {
        let out = Command::new(env!("CARGO_BIN_EXE_praxis"))
            .env_clear()
            .env("HOME", self.0.path())
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("PRAXIS_API_KEY", "test-only-secret")
            .current_dir(self.0.path())
            .args(["--state-dir", "state"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }
}
impl Drop for Cli {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            return;
        }
        let _ = Command::new(env!("CARGO_BIN_EXE_praxis"))
            .arg("--state-dir")
            .arg(self.0.path().join("state"))
            .args(["daemon", "stop"])
            .output();
    }
}

#[test]
fn version_and_local_diagnostics_without_a_model() {
    let cli = Cli(tempfile::tempdir().unwrap());
    for arg in ["version", "--version", "-V"] {
        assert_eq!(
            cli.run(&[arg]).trim(),
            concat!("praxis ", env!("CARGO_PKG_VERSION"))
        );
    }
    for arg in ["status", "doctor"] {
        let report = cli.run(&[arg]);
        assert!(report.contains("not configured"), "{report}");
        assert!(!report.contains("test-only-secret"));
        assert!(report.contains("not running"));
    }
}

#[test]
fn detached_daemon_lifecycle() {
    let cli = Cli(tempfile::tempdir().unwrap());
    let daemon = |action| cli.run(&["daemon", action]);
    assert!(daemon("start").contains("started"));
    let first = daemon("status");
    assert!(first.contains("running pid="));
    assert_eq!(daemon("start"), first);
    assert!(cli.run(&["doctor"]).contains(first.trim()));
    daemon("restart");
    assert_ne!(daemon("status"), first);
    assert!(daemon("stop").contains("stopped"));
    assert!(daemon("status").contains("not running"));
}

#[test]
fn a_new_installation_replaces_the_idle_daemon() {
    let cli = Cli(tempfile::tempdir().unwrap());
    let installed = cli.0.path().join("praxis");
    std::fs::copy(env!("CARGO_BIN_EXE_praxis"), &installed).unwrap();
    let initial = Command::new(installed)
        .current_dir(cli.0.path())
        .env_clear()
        .env("HOME", cli.0.path())
        .args(["--state-dir", "state", "daemon", "start"])
        .output()
        .unwrap();
    assert!(initial.status.success());
    assert!(cli.run(&["doctor"]).contains("build_match=false"));
    assert!(cli.run(&["daemon", "start"]).contains("build_match=true"));
    cli.run(&["daemon", "stop"]);
}

#[test]
fn workspace_commands_run_without_credentials() {
    let cli = Cli(tempfile::tempdir().unwrap());
    for args in [&["mcp", "list"][..], &["skills"], &["models"], &["help"]] {
        assert!(!cli.run(args).trim().is_empty(), "{args:?}");
    }
}
