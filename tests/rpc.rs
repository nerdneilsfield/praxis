use praxis::{
    Result, Session,
    config::{Config, Options},
    daemon,
    rpc::{
        PROTOCOL_VERSION, build_id,
        client::RpcClient,
        types::{SessionNotification, SessionsListParams},
    },
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new() -> Result<Self> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let path = PathBuf::from(format!(
            "/tmp/prx-rpc-{}-{}-{}",
            std::process::id(),
            nanos,
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path)?;
        Ok(Self { path })
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

struct DaemonGuard {
    state: PathBuf,
}

impl Drop for DaemonGuard {
    fn drop(&mut self) {
        let _ = daemon::manage(&self.state, "stop", None);
    }
}

fn setup_config(root: &Path) -> Result<(PathBuf, Config)> {
    let workspace = root.join("ws");
    let state = root.join("state");
    fs::create_dir_all(&workspace)?;
    fs::create_dir_all(&state)?;
    let config_path = root.join("config.toml");
    fs::write(
        &config_path,
        "[execution]\nenv_exclude=['CARGO_PKG_*']\nresult_bytes=1024\n",
    )?;
    let config = Config::load(Options {
        workspace: Some(workspace),
        config: Some(config_path),
        state_dir: Some(state.clone()),
        ..Default::default()
    })?;
    Ok((state, config))
}

fn spawn_daemon(state: &Path, config: &Path) -> Result<DaemonGuard> {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_praxis"));
    cmd.arg("--state-dir")
        .arg(state)
        .arg("--config")
        .arg(config)
        .args(["daemon", "start"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let output = cmd.output()?;
    if !output.status.success() {
        return Err(format!(
            "daemon start failed: {}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(DaemonGuard {
        state: state.to_path_buf(),
    })
}

#[tokio::test]
async fn unix_socket_initialize_status_subscribe_and_unsubscribe() -> Result<()> {
    let root = TempDir::new()?;
    let (state, config) = setup_config(&root.path)?;
    let session_id = {
        let session = Session::create(&config)?;
        session.id().to_owned()
    };
    let _guard = spawn_daemon(&state, &config.config_path)?;
    let sock = daemon::socket_path(&state);

    // Calling a method before `initialize` must return -32600.
    {
        let mut raw = UnixStream::connect(&sock)?;
        writeln!(
            raw,
            r#"{{"jsonrpc":"2.0","id":1,"method":"daemon/status"}}"#
        )?;
        raw.flush()?;
        let mut line = String::new();
        BufReader::new(&raw).read_line(&mut line)?;
        let resp: Value = serde_json::from_str(&line)?;
        assert_eq!(resp["error"]["code"], -32600, "{resp}");
    }

    let client =
        RpcClient::connect_unix(&sock, "praxis-test", "0.1.0", Some(build_id().to_owned())).await?;
    assert_eq!(client.initialize_info().protocol, PROTOCOL_VERSION);
    assert!(client.initialize_info().build_match);

    let status = client.daemon_status().await?;
    assert!(status.build_match);
    assert!(status.sessions.is_empty());

    let list = client
        .sessions_list(SessionsListParams {
            workspace: Some(config.workspace.display().to_string()),
            ..Default::default()
        })
        .await?;
    assert_eq!(list.sessions.len(), 1);
    assert_eq!(list.sessions[0].session_id, session_id);

    let mut sub = client.subscribe_session(&session_id, 0).await?;
    let mut caught_up = false;
    while let Some(item) = sub.next().await {
        match item? {
            SessionNotification::State {
                caught_up: true,
                busy: false,
                ..
            } => {
                caught_up = true;
                break;
            }
            SessionNotification::Event { .. } => {}
            other => {
                return Err(format!("unexpected notification before caught_up: {other:?}").into());
            }
        }
    }
    assert!(caught_up);

    let during = client.daemon_status().await?;
    assert_eq!(during.sessions.len(), 1);
    assert_eq!(during.sessions[0].session_id, session_id);
    assert_eq!(during.sessions[0].subscribers, 1);

    // Trigger a live event via `praxis session <id> fold` and verify it arrives on the subscription.
    let ws = config.workspace.clone();
    let cfg_path = config.config_path.clone();
    let state_dir = state.clone();
    let sid = session_id.clone();
    let fold = tokio::task::spawn_blocking(move || {
        Command::new(env!("CARGO_BIN_EXE_praxis"))
            .arg("--workspace")
            .arg(&ws)
            .arg("--state-dir")
            .arg(&state_dir)
            .arg("--config")
            .arg(&cfg_path)
            .args(["session", &sid, "fold", "--through", "0"])
            .output()
    })
    .await??;
    assert!(
        fold.status.success(),
        "session fold failed: {}",
        String::from_utf8_lossy(&fold.stderr)
    );

    let live = tokio::time::timeout(Duration::from_secs(5), sub.next())
        .await?
        .ok_or("subscription closed unexpectedly")??;
    match live {
        SessionNotification::Event { kind, .. } => assert_eq!(kind, "context_fold"),
        other => return Err(format!("expected live context_fold event, got {other:?}").into()),
    }

    sub.unsubscribe().await?;

    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let after = client.daemon_status().await?;
        if after.sessions.is_empty() {
            break;
        }
        if Instant::now() >= deadline {
            return Err(format!("subscriber was not cleaned up: {:?}", after.sessions).into());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Unknown session returns -32000 with data.code == "not_found".
    let err = client
        .subscribe_session("missing-session", 0)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("not_found"),
        "expected not_found error, got: {err}"
    );

    Ok(())
}

#[tokio::test]
async fn daemon_proxy_stdio_initialize_and_schema() -> Result<()> {
    let root = TempDir::new()?;
    let (state, config) = setup_config(&root.path)?;
    let _guard = DaemonGuard {
        state: state.clone(),
    };

    let mut proxy_cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_praxis"));
    proxy_cmd
        .arg("--state-dir")
        .arg(&state)
        .arg("--config")
        .arg(&config.config_path)
        .args(["daemon", "proxy"])
        .stderr(Stdio::piped());

    let client = RpcClient::connect_stdio_command(
        &mut proxy_cmd,
        "praxis-proxy-test",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;
    assert_eq!(client.initialize_info().protocol, PROTOCOL_VERSION);
    assert!(client.initialize_info().build_match);

    let status = client.daemon_status().await?;
    assert_eq!(status.pid, client.initialize_info().pid);
    assert!(status.build_match);

    // Verify `praxis daemon schema` emits valid JSON Schema.
    let schema_out = Command::new(env!("CARGO_BIN_EXE_praxis"))
        .args(["daemon", "schema"])
        .output()?;
    assert!(schema_out.status.success());
    let schema: Value = serde_json::from_slice(&schema_out.stdout)?;
    assert_eq!(schema["protocol"], json!(PROTOCOL_VERSION));
    assert!(schema["methods"]["initialize"].is_object());
    assert!(schema["methods"]["daemon/status"].is_object());
    assert!(schema["methods"]["sessions/list"].is_object());
    assert!(schema["subscriptions"]["session/subscribe"].is_object());
    assert!(schema["$defs"].is_object());

    Ok(())
}
