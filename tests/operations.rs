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
    for arg in ["--version", "-V"] {
        assert_eq!(
            cli.run(&[arg]).trim(),
            concat!("praxis ", env!("CARGO_PKG_VERSION"))
        );
    }
    let report = cli.run(&["doctor"]);
    assert!(report.contains("not configured"), "{report}");
    assert!(!report.contains("test-only-secret"));
    assert!(report.contains("not running"));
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
    use std::{
        io::{BufRead, BufReader, Write},
        os::unix::net::UnixListener,
    };

    let cli = Cli(tempfile::tempdir().unwrap());
    let state = cli.0.path().join("state");
    std::fs::create_dir_all(&state).unwrap();
    let socket = praxis::daemon::socket_path(&state);
    let listener = UnixListener::bind(&socket).unwrap();
    let mock = std::thread::spawn(move || {
        loop {
            let Ok((stream, _)) = listener.accept() else {
                break;
            };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut writer = stream;
            let mut stop_now = false;
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap_or(0) > 0 {
                let req: serde_json::Value = serde_json::from_str(&line).unwrap();
                line.clear();
                let id = req["id"].clone();
                let result = match req["method"].as_str() {
                    Some("initialize") => serde_json::json!({
                        "protocol": praxis::rpc::PROTOCOL_VERSION,
                        "version": "0.0.0-old",
                        "build": "old-build",
                        "build_match": false,
                        "pid": std::process::id(),
                    }),
                    Some("daemon/status") => serde_json::json!({
                        "pid": std::process::id(),
                        "version": "0.0.0-old",
                        "build": "old-build",
                        "build_match": false,
                        "sessions": [],
                    }),
                    Some("doctor/run") => serde_json::json!({
                        "version": "0.0.0-old",
                        "ok": true,
                        "checks": [{
                            "name": "daemon",
                            "status": "ok",
                            "detail": format!(
                                "running pid={} version=0.0.0-old build_match=false active=0",
                                std::process::id()
                            ),
                        }],
                    }),
                    Some("daemon/stop") => {
                        stop_now = true;
                        let _ = std::fs::remove_file(&socket);
                        serde_json::json!({})
                    }
                    other => panic!("unexpected method {other:?}"),
                };
                let resp = serde_json::json!({"jsonrpc": "2.0", "id": id, "result": result});
                writeln!(writer, "{resp}").unwrap();
                writer.flush().unwrap();
                if stop_now {
                    return;
                }
            }
        }
    });
    assert!(cli.run(&["doctor"]).contains("build_match=false"));
    assert!(cli.run(&["daemon", "start"]).contains("build_match=true"));
    let _ = mock.join();
    cli.run(&["daemon", "stop"]);
}

#[test]
fn workspace_commands_run_without_credentials() {
    let cli = Cli(tempfile::tempdir().unwrap());
    for args in [&["mcp"][..], &["skills"], &["models"], &["help"]] {
        assert!(!cli.run(args).trim().is_empty(), "{args:?}");
    }
}
