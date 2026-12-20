mod common;

use std::process::Command;

struct Cli(common::Scratch);

impl Cli {
    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_praxis"));
        cmd.env_clear()
            .env("HOME", self.0.path())
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("PRAXIS_API_KEY", "test-only-secret")
            .current_dir(self.0.path())
            .args(["--state-dir", "state"])
            .args(args);
        cmd
    }

    fn run(&self, args: &[&str]) -> String {
        let out = self.command(args).output().unwrap();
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
    assert!(started.contains("started"), "{started}");
    assert!(started.contains("build    "), "{started}");
    assert!(started.contains("socket   "), "{started}");
    assert!(started.contains("bridges  none"), "{started}");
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
    assert!(
        restarted.contains(&format!("stopped  pid={first_pid}")),
        "{restarted}"
    );
    assert!(restarted.contains("socket   "), "{restarted}");
    let restarted_pid = restarted
        .split("pid=")
        .nth(1)
        .unwrap()
        .split(' ')
        .next()
        .unwrap();
    assert_ne!(restarted_pid, first_pid);
    assert!(daemon("status").contains(restarted_pid));
    let stopped = daemon("stop");
    assert!(stopped.contains("daemon stopped"), "{stopped}");
    assert!(stopped.contains(restarted_pid), "{stopped}");
    assert!(stopped.contains("socket   "), "{stopped}");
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
    let started = cli.run(&["daemon", "start"]);
    assert!(started.contains("build_match=true"), "{started}");
    assert!(started.contains("replaced pid="), "{started}");
    assert!(started.contains("build=old-build"), "{started}");
    let _ = mock.join();
    cli.run(&["daemon", "stop"]);
}

#[test]
fn daemon_run_replaces_outdated_idle_daemon_and_refuses_current() {
    use std::{
        io::{BufRead, BufReader, Write},
        os::unix::net::UnixListener,
        process::Stdio,
        time::{Duration, Instant},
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
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap_or(0) > 0 {
                let req: serde_json::Value = serde_json::from_str(&line).unwrap();
                line.clear();
                let id = req["id"].clone();
                let mut stop_now = false;
                let result = match req["method"].as_str() {
                    // Intentionally claim build_match=true with a stale build id
                    // to verify the client checks build identity itself.
                    Some("initialize") => serde_json::json!({
                        "protocol": praxis::rpc::PROTOCOL_VERSION,
                        "version": "0.0.0-old",
                        "build": "0.0.0-old+stale",
                        "build_match": true,
                        "pid": std::process::id(),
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

    let mut runner = cli
        .command(&["daemon", "run"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    mock.join().unwrap();

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut ready = false;
    while Instant::now() < deadline {
        if let Some(exit) = runner.try_wait().unwrap() {
            let mut err = String::new();
            let _ = std::io::Read::read_to_string(runner.stderr.as_mut().unwrap(), &mut err);
            panic!("daemon run exited early ({exit}): {err}");
        }
        let status = cli.run(&["daemon", "status"]);
        if status.contains("daemon running") && status.contains("build_match true") {
            ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(ready, "new daemon run did not take over in time");

    // A second `daemon run` against the current build must still be refused.
    let dup = cli.command(&["daemon", "run"]).output().unwrap();
    assert!(!dup.status.success());
    let dup_err = String::from_utf8_lossy(&dup.stderr);
    assert!(
        dup_err.contains("already served by a running daemon"),
        "{dup_err}"
    );

    assert!(cli.run(&["daemon", "stop"]).contains("stopped"));
    assert!(runner.wait().unwrap().success());
}

#[test]
fn concurrent_daemon_start_replaces_slow_stopping_outdated_daemon() {
    use std::{
        io::{BufRead, BufReader, Write},
        os::unix::net::UnixListener,
        process::Stdio,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        time::Duration,
    };

    let cli = Cli(common::Scratch::new("praxis-ops-"));
    let state = cli.0.path().join("state");
    std::fs::create_dir_all(&state).unwrap();
    let socket = praxis::daemon::socket_path(&state);
    let listener = UnixListener::bind(&socket).unwrap();
    let stopping = Arc::new(AtomicBool::new(false));
    let mock = std::thread::spawn(move || {
        // Hold the listener open during simulated shutdown (like stopping bridges),
        // matching real daemon::serve ordering.
        while !stopping.load(Ordering::Acquire) {
            let Ok((stream, _)) = listener.accept() else {
                break;
            };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut writer = stream;
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap_or(0) > 0 {
                let req: serde_json::Value = serde_json::from_str(&line).unwrap();
                line.clear();
                let id = req["id"].clone();
                let result = match req["method"].as_str() {
                    Some("initialize") => serde_json::json!({
                        "protocol": praxis::rpc::PROTOCOL_VERSION,
                        "version": "0.0.0-old",
                        "build": "old-slow-build",
                        "build_match": false,
                        "pid": std::process::id(),
                    }),
                    Some("daemon/stop") => {
                        stopping.store(true, Ordering::Release);
                        serde_json::json!({})
                    }
                    other => panic!("unexpected method {other:?}"),
                };
                let resp = serde_json::json!({"jsonrpc": "2.0", "id": id, "result": result});
                writeln!(writer, "{resp}").unwrap();
                writer.flush().unwrap();
                if stopping.load(Ordering::Acquire) {
                    break;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(300));
        let _ = std::fs::remove_file(&socket);
        drop(listener);
    });

    let p1 = cli
        .command(&["daemon", "start"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(50));
    let p2 = cli
        .command(&["daemon", "start"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let out1 = p1.wait_with_output().unwrap();
    let out2 = p2.wait_with_output().unwrap();
    assert!(
        out1.status.success(),
        "p1 failed: {}",
        String::from_utf8_lossy(&out1.stderr)
    );
    assert!(
        out2.status.success(),
        "p2 failed: {}",
        String::from_utf8_lossy(&out2.stderr)
    );
    let s1 = String::from_utf8(out1.stdout).unwrap();
    let s2 = String::from_utf8(out2.stdout).unwrap();
    assert!(s1.contains("build_match=true"), "{s1}");
    assert!(s2.contains("build_match=true"), "{s2}");
    let pid1 = s1.split("pid=").nth(1).unwrap().split(' ').next().unwrap();
    let pid2 = s2.split("pid=").nth(1).unwrap().split(' ').next().unwrap();
    assert_eq!(pid1, pid2, "s1={s1:?} s2={s2:?}");

    mock.join().unwrap();
    cli.run(&["daemon", "stop"]);
}

#[test]
fn busy_outdated_daemon_blocks_restart_but_allows_client_commands() {
    use std::{
        io::{BufRead, BufReader, Write},
        os::unix::net::UnixListener,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        time::Duration,
    };

    let cli = Cli(common::Scratch::new("praxis-ops-"));
    let state = cli.0.path().join("state");
    std::fs::create_dir_all(&state).unwrap();
    let socket = praxis::daemon::socket_path(&state);
    let listener = UnixListener::bind(&socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    let done = Arc::new(AtomicBool::new(false));
    let done_srv = Arc::clone(&done);
    let mock = std::thread::spawn(move || {
        while !done_srv.load(Ordering::Acquire) {
            let stream = match listener.accept() {
                Ok((stream, _)) => stream,
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10));
                    continue;
                }
                Err(_) => break,
            };
            stream.set_nonblocking(false).unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut writer = stream;
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap_or(0) > 0 {
                let req: serde_json::Value = serde_json::from_str(&line).unwrap();
                line.clear();
                let id = req["id"].clone();
                let resp = match req["method"].as_str() {
                    Some("initialize") => serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "protocol": praxis::rpc::PROTOCOL_VERSION,
                            "version": "0.0.0-old",
                            "build": "old-busy-build",
                            "build_match": false,
                            "pid": std::process::id(),
                        }
                    }),
                    Some("daemon/stop") => serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": {
                            "code": -32000,
                            "message": "active work: s1 t1",
                            "data": { "code": "busy" }
                        }
                    }),
                    Some("sessions/list") => serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "sessions": [] }
                    }),
                    other => panic!("unexpected method {other:?}"),
                };
                writeln!(writer, "{resp}").unwrap();
                writer.flush().unwrap();
            }
        }
        let _ = std::fs::remove_file(&socket);
    });

    for args in [&["daemon", "start"][..], &["daemon", "run"][..]] {
        let out = cli.command(args).output().unwrap();
        assert!(!out.status.success(), "{args:?} should fail while busy");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("active work: s1 t1"), "{args:?}: {err}");
    }

    // Regular client commands stay connected to the busy old daemon so the user
    // can inspect or cancel the active turn instead of being locked out.
    let listed: serde_json::Value =
        serde_json::from_str(&cli.run(&["sessions", "--json"])).unwrap();
    assert_eq!(listed["sessions"], serde_json::json!([]));

    done.store(true, Ordering::Release);
    mock.join().unwrap();
}

#[test]
fn log_alias_short_flags_and_praxis_local_name() {
    use std::os::unix::fs::symlink;

    let cli = Cli(common::Scratch::new("praxis-ops-"));
    let logs_dir = cli.0.path().join("state").join("logs");
    std::fs::create_dir_all(&logs_dir).unwrap();
    std::fs::write(
        logs_dir.join("praxis.2026-12-20.log"),
        "2026-12-20T10:00:00Z  INFO praxis::daemon: info-line\n\
         2026-12-20T10:01:00Z  WARN praxis::daemon: warn-line\n\
         2026-12-20T10:02:00Z DEBUG praxis::rpc: debug-line\n\
         2026-12-20T10:03:00Z ERROR praxis::daemon: err-line\n",
    )
    .unwrap();

    // `praxis log -n 2 -l warn` works and stays plain when piped.
    let out = cli.run(&["log", "-n", "2", "-l", "warn"]);
    assert!(
        !out.contains('\x1b'),
        "piped log must not contain ANSI: {out:?}"
    );
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(
        lines,
        vec![
            "2026-12-20T10:01:00Z  WARN praxis::daemon: warn-line",
            "2026-12-20T10:03:00Z ERROR praxis::daemon: err-line",
        ]
    );
    let tail_one = cli.run(&["log", "-n", "1"]);
    assert_eq!(
        tail_one.trim(),
        "2026-12-20T10:03:00Z ERROR praxis::daemon: err-line"
    );

    // Filter by `-t` (target), `-g` (grep), `-v` (exclude), `--since` / `--until`.
    let rpc_only = cli.run(&["log", "-t", "rpc"]);
    assert_eq!(
        rpc_only.trim(),
        "2026-12-20T10:02:00Z DEBUG praxis::rpc: debug-line"
    );
    let filtered = cli.run(&[
        "log",
        "-l",
        "warn",
        "-g",
        "line",
        "-v",
        "warn-line",
        "--since",
        "2026-12-20T10:00:30Z",
        "--until",
        "2026-12-20T10:05:00Z",
    ]);
    assert_eq!(
        filtered.trim(),
        "2026-12-20T10:03:00Z ERROR praxis::daemon: err-line"
    );

    // Unstructured stderr log supports `-g` and `-v`.
    std::fs::write(
        cli.0.path().join("state").join("daemon.stderr"),
        "noise line\nfatal: bind failed\n",
    )
    .unwrap();
    let stderr_filtered = cli.run(&["log", "--stderr", "-g", "bind", "-v", "noise"]);
    assert_eq!(stderr_filtered.trim(), "fatal: bind failed");

    // Invoking via `praxis-local` preserves the binary name in diagnostics and manages the daemon.
    let local_bin = cli.0.path().join("praxis-local");
    symlink(env!("CARGO_BIN_EXE_praxis"), &local_bin).unwrap();
    let bad = Command::new(&local_bin)
        .env_clear()
        .env("HOME", cli.0.path())
        .env("PATH", std::env::var_os("PATH").unwrap())
        .current_dir(cli.0.path())
        .args(["--state-dir", "state", "log", "-l", "bogus"])
        .output()
        .unwrap();
    assert!(!bad.status.success());
    let err = String::from_utf8_lossy(&bad.stderr);
    assert!(err.starts_with("praxis-local:"), "{err}");

    let started = Command::new(&local_bin)
        .env_clear()
        .env("HOME", cli.0.path())
        .env("PATH", std::env::var_os("PATH").unwrap())
        .current_dir(cli.0.path())
        .args(["--state-dir", "state", "daemon", "start"])
        .output()
        .unwrap();
    assert!(
        started.status.success(),
        "{}",
        String::from_utf8_lossy(&started.stderr)
    );
    let start_out = String::from_utf8(started.stdout).unwrap();
    assert!(start_out.contains("started pid="), "{start_out}");
    cli.run(&["daemon", "stop"]);
}

#[test]
fn workspace_commands_run_without_credentials() {
    let cli = Cli(common::Scratch::new("praxis-ops-"));
    for args in [&["mcp"][..], &["skills"], &["models"], &["help"]] {
        assert!(!cli.run(args).trim().is_empty(), "{args:?}");
    }
}

#[test]
fn search_and_history_around_cli_against_real_daemon() {
    let cli = Cli(common::Scratch::new("praxis-ops-"));
    let state = cli.0.path().join("state");
    let ws = cli.0.path().join("ws");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::create_dir_all(&ws).unwrap();
    let ws_str = ws.canonicalize().unwrap().display().to_string();

    // Seed a v20 history.db; the daemon migrates it to v21 and backfills events_fts.
    {
        let db = rusqlite::Connection::open(state.join("history.db")).unwrap();
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
        for i in 1..=18 {
            let sql = std::fs::read_to_string(manifest.join(format!("{i:03}.sql"))).unwrap();
            db.execute_batch(&sql).unwrap();
        }
        db.execute(
            "INSERT INTO sessions(id,workspace,project,config,snapshot_id,name)
             VALUES ('sess-ops-1',?1,?1,'{}','snap','ops-demo')",
            [&ws_str],
        )
        .unwrap();
        db.execute_batch(
            "INSERT INTO events(session_id,seq,turn_id,kind,payload,at) VALUES
               ('sess-ops-1',1,'t1','user_message','{\"content\":\"cache eviction lock timeout\"}','2026-12-20T10:00:00Z'),
               ('sess-ops-1',2,'t1','turn_finished','{\"text\":\"cache eviction fixed without noise\"}','2026-12-20T10:00:05Z'),
               ('sess-ops-1',3,'t2','user_message','{\"content\":\"cache eviction noise debug\"}','2026-12-20T10:01:00Z'),
               ('sess-ops-1',4,'t2','turn_failed','{\"reason\":\"timeout error noise\"}','2026-12-20T10:01:05Z');",
        )
        .unwrap();
    }

    cli.run(&["daemon", "start"]);

    // Human output (piped => zero ANSI) + multi-term FTS5 + --kind + --exclude.
    let plain = cli.run(&[
        "search",
        "cache",
        "eviction",
        "--kind",
        "answer",
        "--exclude",
        "noise",
    ]);
    // seq=2 contains "noise", so excluding "noise" yields no matches.
    assert!(plain.contains("no matches"), "{plain}");

    let ans = cli.run(&[
        "search",
        "cache",
        "eviction",
        "--kind",
        "answer",
        "--sort",
        "relevance",
    ]);
    assert!(
        !ans.contains('\x1b'),
        "piped search must not contain ANSI: {ans:?}"
    );
    assert!(ans.contains("answer ops-demo (sess-ops-1) seq=2"), "{ans}");
    assert!(ans.contains("score="), "{ans}");

    // --json output is pure JSON with match_ranges and score.
    let json_raw = cli.run(&["search", "cache eviction", "--sort", "relevance", "--json"]);
    let parsed: serde_json::Value = serde_json::from_str(&json_raw).unwrap();
    let items = parsed["items"].as_array().unwrap();
    assert_eq!(items.len(), 3, "{json_raw}");
    assert!(items[0]["score"].as_f64().unwrap() > 0.0);
    assert!(!items[0]["match_ranges"].as_array().unwrap().is_empty());

    // --jsonl output emits one SearchHit JSON object per line.
    let jsonl_raw = cli.run(&["search", "eviction", "-v", "noise", "--jsonl"]);
    let lines: Vec<serde_json::Value> = jsonl_raw
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 1, "{jsonl_raw}");
    assert_eq!(lines[0]["seq"], 1);

    // `praxis history around <nickname> <seq>` works in both plain and --json modes.
    let around_plain = cli.run(&[
        "history", "around", "ops-demo", "2", "--before", "1", "--after", "1",
    ]);
    assert!(
        !around_plain.contains('\x1b'),
        "piped history around must not contain ANSI: {around_plain:?}"
    );
    assert!(around_plain.contains("▶ seq=2"), "{around_plain}");
    assert!(
        around_plain.contains("later events truncated"),
        "{around_plain}"
    );

    let around_json: serde_json::Value = serde_json::from_str(&cli.run(&[
        "history",
        "around",
        "sess-ops-1",
        "2",
        "--before",
        "1",
        "--after",
        "1",
        "--json",
    ]))
    .unwrap();
    assert_eq!(around_json["center_seq"], 2);
    assert_eq!(around_json["before_truncated"], false);
    assert_eq!(around_json["after_truncated"], true);
    let seqs: Vec<i64> = around_json["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["seq"].as_i64().unwrap())
        .collect();
    assert_eq!(seqs, vec![1, 2, 3]);

    cli.run(&["daemon", "stop"]);
}
