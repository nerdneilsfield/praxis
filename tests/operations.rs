mod common;

use std::process::Command;

struct Cli(common::Scratch);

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

#[test]
fn version_and_local_diagnostics_without_a_model() {
    let cli = Cli(common::Scratch::new("praxis-ops-"));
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
    assert_eq!(cli.run(&["daemon", "status", "--json"]).trim(), "null");
}

#[test]
fn detached_daemon_lifecycle() {
    let cli = Cli(common::Scratch::new("praxis-ops-"));
    let daemon = |action| cli.run(&["daemon", action]);
    let started = daemon("start");
    assert!(started.contains("started"));
    let first_pid = started
        .split("pid=")
        .nth(1)
        .unwrap()
        .split(' ')
        .next()
        .unwrap()
        .to_owned();
    let first = daemon("status");
    assert!(
        first.contains("daemon running") && first.contains(&first_pid),
        "{first}"
    );
    // A second start reuses the daemon already running, so its pid is unchanged.
    assert!(daemon("start").contains(&first_pid));
    assert!(cli.run(&["doctor"]).contains(&first_pid));
    let restarted = daemon("restart");
    let restarted_pid = restarted
        .split("pid=")
        .nth(1)
        .unwrap()
        .split(' ')
        .next()
        .unwrap();
    assert_ne!(restarted_pid, first_pid);
    assert!(daemon("status").contains(restarted_pid));
    assert!(daemon("stop").contains("stopped"));
    assert!(daemon("status").contains("not running"));
}

#[test]
fn a_new_installation_replaces_the_idle_daemon() {
    use std::{
        io::{BufRead, BufReader, Write},
        os::unix::net::UnixListener,
    };

    let cli = Cli(common::Scratch::new("praxis-ops-"));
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
                        "started_at": 0,
                        "uptime_ms": 0,
                        "busy_ms": 0,
                        "last_activity_at": null,
                        "process": {
                            "resident_bytes": 0, "virtual_bytes": 0, "cpu_time_ms": 0,
                            "cpu_percent": 0.0,
                            "children": {
                                "count": 0, "resident_bytes": 0, "virtual_bytes": 0,
                                "cpu_time_ms": 0,
                            },
                        },
                        "counts": {
                            "workspaces": 0, "trusted_projects": 0, "sessions_loaded": 0,
                            "sessions_running": 0, "sessions_auto": 0, "sessions_waiting": 0,
                            "schedules_pending": 0, "subscribers": 0,
                        },
                        "usage": [],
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
    let cli = Cli(common::Scratch::new("praxis-ops-"));
    for args in [&["mcp"][..], &["skills"], &["models"], &["help"]] {
        assert!(!cli.run(args).trim().is_empty(), "{args:?}");
    }
}
