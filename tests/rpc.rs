mod common;

use praxis::{
    Result, Session, TurnOp,
    config::{Config, Options},
    daemon,
    rpc::{
        PROTOCOL_VERSION, build_id,
        client::RpcClient,
        types::{
            DecisionAnswerParams, DecisionAnswerResult, InboxQueueParams, InboxQueueResult,
            MAX_FILE_RPC_BYTES, Origin, ScheduleListParams, ScheduleListResult, ScheduleRunsParams,
            ScheduleRunsResult, SessionArchiveParams, SessionArchiveResult, SessionBlobParams,
            SessionBlobResult, SessionBtwCancelParams, SessionBtwNotification, SessionBtwParams,
            SessionBtwResult, SessionCreateParams, SessionCreateResult, SessionHistoryPageParams,
            SessionHistoryPageResult, SessionHistoryParams, SessionHistoryResult, SessionIdParams,
            SessionNotification, SessionPendingResult, SessionRunState, SessionsListParams,
            TrustStatusKind, TurnStartParams, TurnStartResult, WatchNotification,
            WorkspaceFileReadParams, WorkspaceFileReadResult, WorkspaceTrustParams,
            WorkspaceTrustResult,
        },
    },
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::{Duration, Instant},
};

struct TempDir {
    path: PathBuf,
    _dir: tempfile::TempDir,
}

impl TempDir {
    fn new() -> Result<Self> {
        let dir = tempfile::Builder::new()
            .prefix("prx-rpc-")
            .tempdir_in("/tmp")?;
        Ok(Self {
            path: dir.path().to_path_buf(),
            _dir: dir,
        })
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        common::stop_daemons(&self.path);
    }
}

struct DaemonGuard {
    state: PathBuf,
}

impl Drop for DaemonGuard {
    fn drop(&mut self) {
        common::stop_daemons(&self.state);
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

struct StubGateway {
    addr: SocketAddr,
    requests: tokio::sync::mpsc::UnboundedReceiver<Value>,
    responses: Option<Sender<Value>>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl StubGateway {
    fn start() -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        listener.set_nonblocking(true)?;
        let (req_tx, req_rx) = tokio::sync::mpsc::unbounded_channel();
        let (resp_tx, resp_rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = Arc::clone(&stop);
        let handle = thread::spawn(move || {
            while !stop_thread.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        if stream.set_nonblocking(false).is_err() {
                            continue;
                        }
                        let _ = stream.set_nodelay(true);
                        if let Err(err) = serve_stub_gateway(stream, &req_tx, &resp_rx) {
                            eprintln!("stub gateway: {err}");
                        }
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(err) => {
                        eprintln!("stub gateway accept: {err}");
                        break;
                    }
                }
            }
        });
        Ok(Self {
            addr,
            requests: req_rx,
            responses: Some(resp_tx),
            stop,
            handle: Some(handle),
        })
    }

    fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    async fn next_request(&mut self) -> Result<Value> {
        tokio::time::timeout(Duration::from_secs(10), self.requests.recv())
            .await?
            .ok_or_else(|| "stub gateway request channel closed".into())
    }

    fn respond(&self, output: Value) -> Result<()> {
        self.responses
            .as_ref()
            .ok_or("stub gateway closed")?
            .send(output)?;
        Ok(())
    }
}

impl Drop for StubGateway {
    fn drop(&mut self) {
        self.responses.take();
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn serve_stub_gateway(
    mut stream: TcpStream,
    requests: &tokio::sync::mpsc::UnboundedSender<Value>,
    responses: &Receiver<Value>,
) -> Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    let mut length = 0usize;
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            return Err("stub gateway EOF before headers".into());
        }
        let text = line.trim_end();
        if text.is_empty() {
            break;
        }
        if let Some((name, value)) = text.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse()?;
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    let req: Value = serde_json::from_slice(&body)?;
    let _ = requests.send(req);
    let output = responses.recv()?;
    if output.is_null() {
        write!(
            stream,
            "HTTP/1.1 400 Bad Request\r\nContent-Length: 8\r\nConnection: close\r\n\r\nrejected"
        )?;
        stream.flush()?;
        return Ok(());
    }

    let mut sse = String::new();
    let text = common::text(&output);
    if !text.is_empty() {
        sse.push_str(&common::text_delta(&text));
    }
    sse.push_str(&common::completed("rpc-test", &output, None));
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        sse.len(),
        sse
    )?;
    stream.flush()?;
    Ok(())
}

fn final_answer(text: &str) -> Value {
    json!([{
        "type": "message",
        "role": "assistant",
        "content": [{"type": "output_text", "text": text}]
    }])
}

fn setup_gateway_daemon(
    root: &Path,
    base_url: &str,
) -> Result<(PathBuf, PathBuf, PathBuf, DaemonGuard)> {
    setup_gateway_daemon_with(root, base_url, "")
}

fn setup_gateway_daemon_with(
    root: &Path,
    base_url: &str,
    extra: &str,
) -> Result<(PathBuf, PathBuf, PathBuf, DaemonGuard)> {
    let home = root.join("home");
    let workspace = root.join("ws");
    let state = root.join("state");
    fs::create_dir_all(&home)?;
    fs::create_dir_all(&workspace)?;
    fs::create_dir_all(&state)?;
    let config_path = root.join("config.toml");
    fs::write(
        &config_path,
        format!(
            "[model]\nname = \"rpc-test\"\nbase_url = \"{base_url}\"\n[execution]\nenv_exclude = ['CARGO_PKG_*']\nresult_bytes = 1024\n{extra}"
        ),
    )?;
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_praxis"));
    cmd.env("HOME", &home)
        .env("PRAXIS_API_KEY", "rpc-test-key")
        .env_remove("HTTP_PROXY")
        .env_remove("HTTPS_PROXY")
        .env_remove("ALL_PROXY")
        .env_remove("http_proxy")
        .env_remove("https_proxy")
        .env_remove("all_proxy")
        .env_remove("NO_PROXY")
        .env_remove("no_proxy")
        .arg("--state-dir")
        .arg(&state)
        .arg("--config")
        .arg(&config_path)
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
    Ok((workspace, state.clone(), config_path, DaemonGuard { state }))
}

async fn wait_turn_finished(
    sub: &mut jsonrpsee::core::client::Subscription<SessionNotification>,
    expected_turn: &str,
) -> Result<Value> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let item = tokio::time::timeout_at(deadline, sub.next())
            .await?
            .ok_or("subscription ended unexpectedly")??;
        if let SessionNotification::Event {
            turn_id,
            kind,
            payload,
            ..
        } = item
            && turn_id == expected_turn
        {
            if kind == "turn_finished" {
                return Ok(payload);
            }
            if kind == "turn_failed" {
                return Err(format!("turn {turn_id} failed: {payload}").into());
            }
        }
    }
}

/// The next `turn_finished`, `turn_cancelled`, or `turn_failed` event on `sub`.
async fn wait_next_turn_end(
    sub: &mut jsonrpsee::core::client::Subscription<SessionNotification>,
) -> Result<(String, Value)> {
    loop {
        match tokio::time::timeout(Duration::from_secs(5), sub.next()).await? {
            Some(Ok(SessionNotification::Event { kind, payload, .. }))
                if matches!(
                    kind.as_str(),
                    "turn_finished" | "turn_cancelled" | "turn_failed"
                ) =>
            {
                return Ok((kind, payload));
            }
            Some(Ok(_)) => continue,
            other => return Err(format!("expected turn end, got {other:?}").into()),
        }
    }
}

/// The id of the next turn that starts on `sub`.
async fn wait_turn_started(
    sub: &mut jsonrpsee::core::client::Subscription<SessionNotification>,
) -> Result<String> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let item = tokio::time::timeout_at(deadline, sub.next())
            .await?
            .ok_or("subscription ended unexpectedly")??;
        if let SessionNotification::Event { turn_id, kind, .. } = item
            && kind == "turn_started"
        {
            return Ok(turn_id);
        }
    }
}

#[tokio::test]
async fn new_chats_and_bots_default_to_auto() -> Result<()> {
    let root = TempDir::new()?;
    let workspace = root.path.join("ws");
    let state = root.path.join("state");
    let config = root.path.join("config.toml");
    praxis::config::init_global_files(Some(&config), false)?;
    let _guard = spawn_daemon(&state, &config)?;
    let client = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "praxis-rpc-test",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;
    let _: Value = client
        .request("workspace/create", json!({"path":workspace, "trust":true}))
        .await?;
    for (method, params) in [
        (
            "session/create",
            json!({"workspace":workspace,"config":config}),
        ),
        ("bot/create", json!({"name":"local", "workspace":workspace})),
        ("bot/create", json!({"name":"global"})),
    ] {
        let created: SessionCreateResult = client.request(method, &params).await?;
        let shown: Value = client
            .request(
                "session/show",
                json!({"session_id":created.session_id,"config":config}),
            )
            .await?;
        let permissions = &shown["permissions"];
        assert_eq!(permissions["mode"], "workspace-write", "{params}");
        assert_eq!(permissions["approval"], "auto", "{params}");
        assert_eq!(permissions["network"], true, "{params}");
        assert_eq!(permissions["gpu"], true, "{params}");
    }
    Ok(())
}

#[tokio::test]
async fn trust_default_applies_to_previous_and_future_workspaces_with_explicit_exceptions()
-> Result<()> {
    let root = TempDir::new()?;
    let gateway = StubGateway::start()?;
    let (workspace, state, _, _guard) = setup_gateway_daemon(&root.path, &gateway.base_url())?;
    let client = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "praxis-rpc-test",
        "0",
        Some(build_id().to_owned()),
    )
    .await?;
    let _: Value = client
        .request("session/create", json!({"workspace":workspace}))
        .await?;
    let read = || client.request::<_, Value>("workspace/trustDefault", json!({}));
    assert_eq!(read().await?["trust_all"], false);
    let _: Value = client
        .request("workspace/trustDefault", json!({"set":true}))
        .await?;
    let future = root.path.join("new");
    let added: Value = client
        .request("workspace/create", json!({"path":future}))
        .await?;
    assert_eq!(added["trusted"], true);
    let list: Value = client.request("workspace/list", json!({})).await?;
    for path in [&workspace, &future] {
        assert!(
            list["workspaces"]
                .as_array()
                .unwrap()
                .contains(&json!(path.canonicalize()?))
        );
    }
    let _: Value = client
        .request(
            "workspace/trust",
            json!({"workspace":workspace,"set":false}),
        )
        .await?;
    let added: Value = client
        .request("workspace/create", json!({"path":workspace}))
        .await?;
    assert_eq!(added["trusted"], false);
    let _: Value = client
        .request("workspace/trustDefault", json!({"set":false}))
        .await?;
    assert_eq!(read().await?["trust_all"], false);
    let status: Value = client
        .request("workspace/trust", json!({"workspace":future}))
        .await?;
    assert_eq!(status["trust"], "unset");
    let status: Value = client
        .request("workspace/trust", json!({"workspace":workspace}))
        .await?;
    assert_eq!(status["trust"], "untrusted");
    Ok(())
}

#[tokio::test]
async fn bot_manages_registered_workspaces_and_keeps_its_role() -> Result<()> {
    let root = TempDir::new()?;
    let mut gateway = StubGateway::start()?;
    let (workspace, state, _, _guard) = setup_gateway_daemon(&root.path, &gateway.base_url())?;
    let client = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "praxis-rpc-test",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;
    let other = root.path.join("other");
    fs::create_dir_all(&other)?;
    for ws in [&workspace, &other] {
        let _: Value = client
            .request("workspace/trust", json!({"workspace":ws, "set":true}))
            .await?;
    }
    let bot: Value = client
        .request("bot/create", json!({"name":"dispatcher"}))
        .await?;
    let id = bot["session_id"].as_str().unwrap();
    let shared = state.canonicalize()?.join("bots/shared");
    assert_eq!(bot["workspace"], json!(shared));
    assert!(
        client
            .request::<_, Value>("bot/create", json!({"name":"dispatcher"}))
            .await
            .is_err()
    );
    let _: Value = client
        .request(
            "bot/update",
            json!({"session_id":id, "name":"lead", "instructions":"verify-every-result"}),
        )
        .await?;
    let listed = client
        .sessions_list(SessionsListParams {
            all: Some(true),
            ..Default::default()
        })
        .await?;
    assert_eq!(listed.sessions.len(), 1);
    assert_eq!(
        listed.sessions[0].bot_scope,
        Some(praxis::rpc::types::BotScope::Global)
    );
    assert_eq!(
        listed.sessions[0].bot_instructions.as_deref(),
        Some("verify-every-result")
    );
    assert!(
        shared.is_dir(),
        "a name conflict must not remove the shared workspace"
    );
    fs::write(shared.join("shared.txt"), "draft")?;
    let other_bot: Value = client
        .request("bot/create", json!({"name":"reader"}))
        .await?;
    assert_ne!(other_bot["session_id"], bot["session_id"]);
    assert_eq!(other_bot["workspace"], bot["workspace"]);
    let turn: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: bot["workspace"].as_str().unwrap().to_owned(),
                session_id: Some(id.to_owned()),
                turn: TurnOp::Message("coordinate".into()),
                model: None,
                effort: None,
                base_url: None,
                config: None,
                client_msg_id: None,
                origin: None,
                images: vec![],
            },
        )
        .await?;
    let mut sub = client.subscribe_session(id, 0).await?;
    let first = gateway.next_request().await?;
    let instructions = first["instructions"].as_str().unwrap();
    assert!(instructions.starts_with("You are Praxis Bot lead."));
    assert!(!instructions.contains("a coding agent"));
    assert!(instructions.contains("verify-every-result"));
    assert!(instructions.contains("session_ids=ids"));
    assert!(instructions.contains("praxis.schedule.runs(id)"));
    let code = format!(
        r#"from pathlib import Path
assert Path('shared.txt').read_text() == 'draft'
assert not (await praxis.history.search(session_ids=[])).items
assert (await praxis.history.search(session_ids=[praxis.self.id], kinds=['question'])).items[0].snippet == 'coordinate'
assert not (await praxis.history.search(since='1h', include_bots=False)).items
assert any(x.snippet == 'coordinate' for x in (await praxis.history.search(since='1h')).items)
paths = await praxis.workspaces()
assert str(Path.cwd()) not in paths
assert {a:?} in paths and {b:?} in paths, paths
try:
    await praxis.create_chat('/')
except Exception as exc:
    assert 'registered workspace' in str(exc), str(exc)
else:
    raise AssertionError('unregistered workspace accepted')
peer = await praxis.create_chat({b:?})
row = next(s for s in await praxis.sessions() if s.id == peer.id)
assert row.workspace == {b:?} and not row.is_bot and not row.archived
assert isinstance(await row.recap(), str)
task = await praxis.tasks.create('Check citations')
assert task.creator == praxis.self.id
assert (await praxis.tasks.claim(task.id)).assignee == praxis.self.id
assert (await praxis.tasks.assign(task.id, peer.id)).assignee == peer.id
assert 'blueprint' in praxis.documents.html_help()
praxis.documents.word_write('sample.docx', ['文件处理'])
assert praxis.documents.word_read('sample.docx')[0]['text'] == '文件处理'
delivery = await row.send_message('task-from-lead', how='queue', notify=True)
assert delivery.session_id == row.id
print('bot-directory-ok')"#,
        a = workspace.canonicalize()?,
        b = other.canonicalize()?
    );
    gateway.respond(json!([{"type":"function_call","name":"python","call_id":"bot-directory","arguments":json!({"code":code}).to_string()}]))?;
    // The project chat and the bot can reach the gateway in either order.
    let mut saw_worker = false;
    let mut saw_receipt = false;
    for _ in 0..2 {
        let request = gateway.next_request().await?;
        if request.to_string().contains("verify-every-result") {
            let output = call_output(&request)?;
            assert!(output.contains("bot-directory-ok"), "{output}");
            saw_receipt = true;
            gateway.respond(final_answer("queued"))?;
        } else {
            assert!(request.to_string().contains("task-from-lead"));
            saw_worker = true;
            gateway.respond(final_answer("worker-completed-task"))?;
        }
    }
    assert!(saw_worker && saw_receipt);
    wait_turn_finished(&mut sub, &turn.turn_id).await?;
    let report = gateway.next_request().await?;
    assert!(report.to_string().contains("worker-completed-task"));
    gateway.respond(json!([{"type":"function_call","name":"python","call_id":"search","arguments":json!({"code":r#"page = await praxis.history.search(workspace=row.workspace, limit=1)
assert len(page.items)==1 and page.items[0].session_id == row.id and page.items[0].snippet=='worker-completed-task', page
assert page.next_before is not None
older = await praxis.history.search(workspace=row.workspace, before=page.next_before)
assert [entry.snippet for entry in older.items] == ['task-from-lead'], older
assert not (await praxis.history.search(until='1h')).items
print('bot-search-ok')"#}).to_string()}]))?;
    let output = call_output(&gateway.next_request().await?)?;
    assert!(output.contains("bot-search-ok"), "{output}");
    gateway.respond(final_answer("verified"))?;
    Ok(())
}

#[tokio::test]
async fn workspace_bot_only_coordinates_its_own_directory() -> Result<()> {
    let root = TempDir::new()?;
    let mut gateway = StubGateway::start()?;
    let (workspace, state, config, _guard) = setup_gateway_daemon(&root.path, &gateway.base_url())?;
    let client = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "praxis-rpc-test",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;
    let workspace = workspace.canonicalize()?;
    let sub = workspace.join("frontend");
    fs::create_dir(&sub)?;
    assert!(
        Command::new("git")
            .arg("-C")
            .arg(&workspace)
            .args(["init", "-q"])
            .status()?
            .success()
    );
    let create = json!({"name":"maintainer", "workspace":sub});
    assert!(
        client
            .request::<_, Value>("bot/create", &create)
            .await
            .is_err()
    );
    let _: Value = client
        .request("workspace/create", json!({"path":sub, "trust":true}))
        .await?;
    let bot: Value = client.request("bot/create", &create).await?;
    assert_eq!(bot["workspace"], json!(sub));
    let id = bot["session_id"].as_str().unwrap();
    let other: Value = client
        .request(
            "session/create",
            json!({"workspace":workspace,"config":config}),
        )
        .await?;
    let hidden: Value = client
        .request(
            "tasks/change",
            json!({"action":"create","title":"outside","assignee":other["session_id"]}),
        )
        .await?;
    let hidden_id = hidden["id"].as_i64().unwrap();
    let _: Value = client
        .request(
            "tasks/change",
            json!({"action":"create","title":"inside","assignee":id}),
        )
        .await?;
    let outside = other["session_id"].as_str().unwrap();
    let turn: TurnStartResult = client
        .request(
            "turn/start",
            json!({"workspace":workspace,"session_id":outside,"turn":{"message":"outsidework"}}),
        )
        .await?;
    let mut sub_events = client.subscribe_session(outside, 0).await?;
    gateway.next_request().await?;
    gateway.respond(final_answer("outsideanswer"))?;
    wait_turn_finished(&mut sub_events, &turn.turn_id).await?;
    let _: TurnStartResult = client
        .request(
            "turn/start",
            json!({"workspace":sub,"session_id":id,"turn":{"message":"insidework"}}),
        )
        .await?;
    let request = gateway.next_request().await?;
    let instructions = request["instructions"].as_str().unwrap();
    assert!(instructions.starts_with("You are Praxis Bot maintainer."));
    assert!(instructions.contains("Work in this workspace"));
    assert!(!instructions.contains("Global Bots share"));
    let code = format!(
        r#"import os
assert os.getcwd() == {sub:?}
assert [task.title for task in await praxis.tasks.list()] == ['inside']
assert not await praxis.tasks.list(id={hidden_id})
for attempt in [praxis.tasks.claim({hidden_id}), praxis.tasks.create('block',parent_id={hidden_id})]:
    try:
        await attempt
    except Exception as exc:
        assert 'unknown task' in str(exc), exc
    else:
        raise AssertionError('task escaped workspace')
assert await praxis.workspaces() == [{sub:?}]
peer = await praxis.create_chat({sub:?})
rows = await praxis.sessions()
assert {{s.id for s in rows}} == {{peer.id, {id:?}}}, rows
assert next(s for s in rows if s.is_bot).bot_scope == 'workspace'
assert isinstance(await peer.recap(), str)
assert not (await praxis.history.search('outsidework')).items
assert (await praxis.history.search('insidework')).items
assert not (await praxis.history.search(since='1h', include_bots=False)).items
assert [x.snippet for x in (await praxis.history.search(kinds=['question'])).items] == ['insidework']
outside = praxis.session({outside:?})
for action in [lambda: praxis.history.search(session=outside), lambda: praxis.history.search(workspace={workspace:?}), lambda: praxis.create_chat({workspace:?}), outside.recap, lambda: outside.send_message('blocked'), lambda: praxis.history.search('outsidework', session=outside), lambda: praxis.history.around(outside, 1)]:
    try:
        await action()
    except Exception as exc:
        assert 'workspace' in str(exc), exc
    else:
        raise AssertionError('cross-workspace access')
print('workspace-bot-ok')"#
    );
    gateway.respond(json!([{"type":"function_call","name":"python","call_id":"scope","arguments":json!({"code":code}).to_string()}]))?;
    let output = call_output(&gateway.next_request().await?)?;
    assert!(output.contains("workspace-bot-ok"), "{output}");
    gateway.respond(final_answer("verified"))?;
    Ok(())
}

#[tokio::test]
async fn rpc_rewrite_respects_model_context_and_read_boundaries() -> Result<()> {
    let root = TempDir::new()?;
    let mut gateway = StubGateway::start()?;
    fs::write(
        root.path.join("models.json"),
        json!({"providers":{"local-edit":{
            "baseUrl":gateway.base_url(),"api":"openai-responses","models":[{"id":"editor"}]
        }}})
        .to_string(),
    )?;
    let (workspace, state, config, _guard) = setup_gateway_daemon(&root.path, &gateway.base_url())?;
    let client = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "rewrite-test",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;
    let _: WorkspaceTrustResult = client
        .request("workspace/trust", json!({"workspace":workspace,"set":true}))
        .await?;
    let created: SessionCreateResult = client
        .request(
            "session/create",
            json!({
                "workspace": workspace,
                "config": config,
                "model": "rpc-test",
                "base_url": gateway.base_url()
            }),
        )
        .await?;
    let session_id = created.session_id;
    let show = || client.request::<_, Value>("session/show", json!({"session_id":session_id}));
    let before = show().await?;
    assert_eq!(before["model"], "rpc-test");
    let params = json!({
        "session_id": session_id,
        "workspace": workspace,
        "config": config,
        "model": "local-edit/editor",
        "instructions": "Rewrite only.",
        "text": "Original draft.",
        "request_id": "edit-1"
    });
    let ask = client.request::<_, SessionBtwResult>("session/rewrite", params.clone());
    let serve = async {
        let request = gateway.next_request().await?;
        gateway.respond(final_answer("Rewritten draft."))?;
        Result::Ok(request)
    };
    let (result, request) = tokio::join!(ask, serve);
    assert_eq!(result?.text, "Rewritten draft.");
    let request = request?;
    assert_eq!(request["model"], "editor");
    assert_eq!(request["instructions"], "Rewrite only.");
    assert_eq!(
        request["input"],
        json!([{"role":"user","content":"Original draft."}])
    );
    assert!(request["tools"].is_null() || request["tools"] == json!([]));
    assert_eq!(show().await?["model"], before["model"]);
    let history: SessionHistoryResult = client
        .request(
            "session/history",
            json!({"session_id":session_id,"after":0}),
        )
        .await?;
    assert!(
        history
            .events
            .iter()
            .any(|e| e.kind == "model_usage" && e.payload["purpose"] == "rewrite")
    );
    assert!(!serde_json::to_string(&history.events)?.contains("draft."));
    // The same session can supply context without replaying its tools or starting another turn.
    let turn: TurnStartResult = client.request("turn/start", json!({
        "workspace":workspace,"session_id":session_id,"config":config,"turn":{"message":"stack buttons"}
    })).await?;
    let mut sub = client.subscribe_session(&session_id, 0).await?;
    gateway.next_request().await?;
    gateway.respond(final_answer("The two buttons are Library and Enhance."))?;
    wait_turn_finished(&mut sub, &turn.turn_id).await?;
    fs::write(
        workspace.join("controls.txt"),
        "Library\nEnhance\nBearer fakeCredentialValue\n",
    )?;
    fs::write(root.path.join("outside.txt"), "not for the rewriter")?;
    fs::write(workspace.join(".env"), "not for the rewriter")?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.path.join("outside.txt"), workspace.join("escaped"))?;
    let mut contextual = params.clone();
    contextual["context"] = json!("workspace");
    contextual["instructions"] = json!("Ask one question about the draft. Return JSON.");
    let ask = client.request::<_, Value>("session/rewrite", contextual.clone());
    let serve = async {
        let first = gateway.next_request().await?;
        let call = |id: &str, name: &str, args: Value| json!({"type":"function_call","call_id":id,"name":name,"arguments":args.to_string()});
        gateway.respond(json!([
            call("a", "find_files", json!({"query":"controls"})),
            call("b", "search_history", json!({"query":"buttons"}))
        ]))?;
        let second = gateway.next_request().await?;
        gateway.respond(json!([
            call("c", "read_file", json!({"path":"controls.txt","line":2})),
            call("d", "read_file", json!({"path":"escaped"})),
            call("e", "shell", json!({"command":"touch forbidden"})),
            call("f", "read_file", json!({"path":".env"}))
        ]))?;
        let third = gateway.next_request().await?;
        gateway.respond(final_answer("New draft."))?;
        Result::Ok((first, second, third))
    };
    let (result, requests) = tokio::join!(ask, serve);
    let result = result?;
    let (first, second, third) = requests?;
    assert_eq!(result["text"], "New draft.");
    assert!(result["sources"].to_string().contains("controls.txt"));
    let wrapped: Value = serde_json::from_str(first["input"][0]["content"].as_str().unwrap())?;
    assert!(
        wrapped["context"]
            .to_string()
            .contains("Library and Enhance")
    );
    let rules = first["instructions"].as_str().unwrap();
    assert!(rules.contains("Return JSON."));
    assert!(!rules.contains("只改写") && !rules.contains("只返回提示词正文"));
    assert_eq!(wrapped["draft"], "Original draft.");
    assert_eq!(first["tools"].as_array().unwrap().len(), 3);
    assert_eq!(second["input"][3]["output"], "controls.txt");
    assert!(
        second["input"][4]["output"]
            .as_str()
            .unwrap()
            .contains("buttons")
    );
    assert_eq!(
        third["input"][9]["output"],
        "2 Enhance\n3 Bearer [REDACTED]\n"
    );
    assert!(third["tools"].is_null() || third["tools"] == json!([]));
    assert!(!third.to_string().contains("not for the rewriter"));
    assert!(
        third["input"][10]["output"]
            .as_str()
            .unwrap()
            .starts_with("Read failed")
    );
    assert!(
        third["input"][11]["output"]
            .as_str()
            .unwrap()
            .contains("Unknown read tool")
    );
    assert!(!workspace.join("forbidden").exists());
    assert_eq!(show().await?["model"], before["model"]);
    let recorded: SessionHistoryResult = client
        .request(
            "session/history",
            json!({"session_id":session_id,"after":0}),
        )
        .await?;
    assert!(!serde_json::to_string(&recorded.events)?.contains("draft."));
    assert!(!serde_json::to_string(&recorded.events)?.contains("controls.txt"));
    contextual["context"] = json!("session");
    let ask = client.request::<_, Value>("session/rewrite", contextual);
    let serve = async {
        let request = gateway.next_request().await?;
        gateway.respond(final_answer("Context only"))?;
        Result::Ok(request)
    };
    let (result, request) = tokio::join!(ask, serve);
    assert_eq!(result?["text"], "Context only");
    let request = request?;
    assert!(request["tools"].is_null() || request["tools"] == json!([]));
    assert!(
        request["input"][0]["content"]
            .as_str()
            .unwrap()
            .contains("Library and Enhance")
    );
    let mut missing = params;
    missing["model"] = json!("local-edit/removed");
    let error = client
        .request::<_, SessionBtwResult>("session/rewrite", missing)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("unknown model"), "{error}");
    Ok(())
}

#[tokio::test]
async fn rpc_btw_answers_during_a_turn_without_touching_history() -> Result<()> {
    let root = TempDir::new()?;
    let mut gateway = StubGateway::start()?;
    let (workspace, state, config_path, _guard) =
        setup_gateway_daemon(&root.path, &gateway.base_url())?;
    let ws_str = workspace.display().to_string();
    let cfg_str = config_path.display().to_string();
    let client = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "praxis-rpc-test",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;
    let _: WorkspaceTrustResult = client
        .request(
            "workspace/trust",
            WorkspaceTrustParams {
                workspace: ws_str.clone(),
                set: Some(true),
                origin: None,
            },
        )
        .await?;
    let turn: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: ws_str.clone(),
                turn: TurnOp::Message("run the slow job".into()),
                session_id: None,
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(cfg_str.clone()),
                client_msg_id: None,
                origin: None,
                images: Vec::new(),
            },
        )
        .await?;
    let mut sub = client.subscribe_session(&turn.session_id, 0).await?;
    gateway.next_request().await?;
    gateway.respond(json!([{
        "type": "function_call",
        "name": "shell",
        "call_id": "slow",
        "arguments": json!({"command": "sleep 3"}).to_string()
    }]))?;
    loop {
        match tokio::time::timeout(Duration::from_secs(10), sub.next()).await? {
            Some(Ok(SessionNotification::Event { kind, .. })) if kind == "execution_started" => {
                break;
            }
            Some(Ok(_)) => {}
            other => return Err(format!("expected execution_started, got {other:?}").into()),
        }
    }

    // Attach halfway through the tool. The snapshot precedes all new events.
    let mut live = client
        .subscribe::<_, SessionNotification>(
            "session/subscribe",
            json!({"session_id":turn.session_id,"after":0,"snapshot_only":true}),
            "session/unsubscribe",
        )
        .await?;
    let Some(Ok(SessionNotification::State {
        progress: Some(progress),
        caught_up: true,
        ..
    })) = tokio::time::timeout(Duration::from_secs(5), live.next()).await?
    else {
        panic!("expected running snapshot without historical replay");
    };
    assert_eq!(progress.turn_id, turn.turn_id);
    assert_eq!(progress.phase, "executing");
    assert_eq!(progress.tool.as_deref(), Some("shell"));
    assert_eq!(progress.command.as_deref(), Some("sleep 3"));
    assert_eq!(progress.calls, 1);
    live.unsubscribe().await?;

    let preview:Value=client.request("session/diff",json!({"session_id":turn.session_id,"workspace":ws_str,"config":cfg_str,"from_turn":turn.turn_id})).await?;
    assert_eq!(preview["missing"], json!([turn.turn_id]));
    assert_eq!(preview["can_revert"], false);
    let recap: Vec<Value> = client
        .request(
            "session/recap",
            json!({"session_id":turn.session_id,"workspace":ws_str,"config":cfg_str}),
        )
        .await?;
    assert!(
        recap[0]["text"].as_str().unwrap().contains("sleep 3"),
        "{recap:?}"
    );
    let ask = client.request::<_, SessionBtwResult>(
        "session/btw",
        SessionBtwParams {
            session_id: turn.session_id.clone(),
            question: "what is running right now?".into(),
            history: Vec::new(),
            request_id: None,
            workspace: Some(ws_str.clone()),
            config: Some(cfg_str.clone()),
            origin: None,
        },
    );
    let serve = async {
        let request = gateway.next_request().await?;
        gateway.respond(final_answer("a sleep"))?;
        Result::Ok(request)
    };
    let (answer, request) = tokio::join!(ask, serve);
    assert_eq!(answer?.text, "a sleep");
    let request = request?;
    let input = request["input"].as_array().ok_or("no input")?;
    assert!(
        input
            .iter()
            .any(|item| item["type"] == "function_call" && item["call_id"] == "slow"),
        "{request}"
    );
    assert!(
        input
            .iter()
            .any(|item| item["type"] == "function_call_output"
                && item["output"]
                    .as_str()
                    .is_some_and(|o| o.contains("still running"))),
        "{request}"
    );
    assert!(
        input
            .last()
            .and_then(|item| item["content"].as_str())
            .is_some_and(|text| text.contains("what is running right now?")),
        "{request}"
    );
    assert!(request["tools"].as_array().is_some_and(|t| !t.is_empty()));
    assert_eq!(request["tool_choice"], "none");

    gateway.next_request().await?;
    gateway.respond(final_answer("job done"))?;
    wait_turn_finished(&mut sub, &turn.turn_id).await?;

    let follow_ask = client.request::<_, SessionBtwResult>(
        "session/btw",
        SessionBtwParams {
            session_id: turn.session_id.clone(),
            question: "tell me more".into(),
            history: vec![praxis::rpc::types::BtwTurn {
                question: "what is running right now?".into(),
                answer: "a sleep".into(),
            }],
            request_id: None,
            workspace: Some(ws_str.clone()),
            config: Some(cfg_str.clone()),
            origin: None,
        },
    );
    let follow_serve = async {
        let request = gateway.next_request().await?;
        gateway.respond(final_answer("more details"))?;
        Result::Ok(request)
    };
    let (follow_ans, follow_req) = tokio::join!(follow_ask, follow_serve);
    assert_eq!(follow_ans?.text, "more details");
    let follow_req = follow_req?;
    let follow_dump = serde_json::to_string(&follow_req["input"])?;
    assert!(follow_dump.contains("what is running right now?"));
    assert!(follow_dump.contains("a sleep"));
    assert!(follow_dump.contains("tell me more"));

    let history: SessionHistoryResult = client
        .request(
            "session/history",
            SessionHistoryParams {
                session_id: turn.session_id,
                after: 0,
                limit: None,
                origin: None,
            },
        )
        .await?;
    let dump = serde_json::to_string(&history.events)?;
    assert!(!dump.contains("what is running right now?") && !dump.contains("a sleep"));
    assert!(!dump.contains("tell me more") && !dump.contains("more details"));
    let usage = history
        .events
        .iter()
        .filter(|event| event.kind == "model_usage")
        .filter(|event| event.payload["purpose"] == "btw")
        .count();
    assert_eq!(usage, 2, "{dump}");
    Ok(())
}

struct ConcurrentGateway {
    addr: SocketAddr,
    requests: tokio::sync::mpsc::UnboundedReceiver<(Value, TcpStream)>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl ConcurrentGateway {
    fn start() -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        listener.set_nonblocking(true)?;
        let (req_tx, req_rx) = tokio::sync::mpsc::unbounded_channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = Arc::clone(&stop);
        let handle = thread::spawn(move || {
            while !stop_thread.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        if stream.set_nonblocking(false).is_err() {
                            continue;
                        }
                        let _ = stream.set_nodelay(true);
                        let req_tx = req_tx.clone();
                        thread::spawn(move || {
                            let Ok(cloned) = stream.try_clone() else {
                                return;
                            };
                            let mut reader = BufReader::new(cloned);
                            let mut line = String::new();
                            let mut length = 0usize;
                            loop {
                                line.clear();
                                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                                    return;
                                }
                                let text = line.trim_end();
                                if text.is_empty() {
                                    break;
                                }
                                if let Some((name, value)) = text.split_once(':')
                                    && name.eq_ignore_ascii_case("content-length")
                                {
                                    length = value.trim().parse().unwrap_or(0);
                                }
                            }
                            let mut body = vec![0; length];
                            if reader.read_exact(&mut body).is_err() {
                                return;
                            }
                            if let Ok(req) = serde_json::from_slice::<Value>(&body) {
                                let _ = req_tx.send((req, stream));
                            }
                        });
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(err) => {
                        eprintln!("concurrent gateway accept: {err}");
                        break;
                    }
                }
            }
        });
        Ok(Self {
            addr,
            requests: req_rx,
            stop,
            handle: Some(handle),
        })
    }

    fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    async fn next_request(&mut self) -> Result<(Value, TcpStream)> {
        tokio::time::timeout(Duration::from_secs(10), self.requests.recv())
            .await?
            .ok_or_else(|| "concurrent gateway request channel closed".into())
    }
}

impl Drop for ConcurrentGateway {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn start_sse(stream: &mut TcpStream) -> Result<()> {
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
    )?;
    stream.flush()?;
    Ok(())
}

fn write_sse_chunk(stream: &mut TcpStream, data: &str) -> Result<()> {
    write!(stream, "{:x}\r\n{data}\r\n", data.len())?;
    stream.flush()?;
    Ok(())
}

fn finish_sse(stream: &mut TcpStream, answer: &str) -> Result<()> {
    // The reader may close as soon as it sees response.completed. Send the
    // terminating HTTP chunk in the same buffer, with no subsequent write.
    let data = common::completed("rpc-test", &final_answer(answer), None);
    stream.write_all(format!("{:x}\r\n{data}\r\n0\r\n\r\n", data.len()).as_bytes())?;
    Ok(())
}

#[tokio::test]
async fn web_chat_subtitle_updates_without_renaming_or_blocking_answers() -> Result<()> {
    let root = TempDir::new()?;
    let mut gateway = ConcurrentGateway::start()?;
    let (ws, state, config, _guard) = setup_gateway_daemon(&root.path, &gateway.base_url())?;
    let sock = daemon::socket_path(&state);
    let client = RpcClient::connect_unix(&sock, "test", "1", None).await?;
    let _: Value = client
        .request("workspace/trust", json!({"workspace":ws,"set":true}))
        .await?;
    let created: SessionCreateResult = client
        .request("session/create", json!({"workspace":ws,"base_url":gateway.base_url(),"model":"rpc-test","config":config}))
        .await?;
    let id = &created.session_id;
    assert_eq!(created.name.unwrap().split('-').count(), 2);
    let initial: Value = client.request("sessions/list", json!({"all":true})).await?;
    assert_eq!(initial["sessions"][0]["manual_name"], false);
    let mut reader = BufReader::new(UnixStream::connect(&sock)?);
    reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut call = |method: &str, params: Value| -> Result<Value> {
        writeln!(
            reader.get_mut(),
            "{}",
            json!({"jsonrpc":"2.0","id":1,"method":method,"params":params})
        )?;
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let mut reply: Value = serde_json::from_str(&line)?;
        assert!(reply["error"].is_null(), "{reply}");
        Ok(reply["result"].take())
    };
    call(
        "initialize",
        json!({"client":{"name":"praxis-web","version":"1"},"surface":{"kind":"web"}}),
    )?;
    let mut sub = client.subscribe_session(id, 0).await?;
    for (prompt, caption) in [
        ("请查找崩溃原因", "定位应用崩溃"),
        ("现在改做文档导出", "实现文档导出"),
    ] {
        let t = call(
            "turn/start",
            json!({"session_id":id,"workspace":ws,"config":config,"turn":{"message":prompt}}),
        )?;
        let a = gateway.next_request().await?;
        let b = gateway.next_request().await?;
        let (mut label, mut answer) = if a.0.to_string().contains("chat tab subtitle") {
            (a, b)
        } else {
            (b, a)
        };
        assert!(req_contains(&label.0, prompt));
        assert!(!answer.0.to_string().contains("chat tab subtitle"));
        assert!(!label.0.to_string().contains("PRAXIS_WEB_URL"));
        if caption == "实现文档导出" {
            assert!(req_contains(&label.0, "定位应用崩溃"));
        }
        start_sse(&mut answer.1)?;
        finish_sse(&mut answer.1, "actual reply")?;
        let finished = wait_turn_finished(&mut sub, t["turn_id"].as_str().unwrap()).await?;
        assert_eq!(finished["text"], "actual reply");
        call(
            "session/name",
            json!({"session_id":id,"name":"mango-otter"}),
        )?;
        start_sse(&mut label.1)?;
        finish_sse(&mut label.1, caption)?;
        let timeout = tokio::time::Instant::now() + Duration::from_secs(8);
        loop {
            if let SessionNotification::Event { kind, payload, .. } =
                tokio::time::timeout_at(timeout, sub.next())
                    .await?
                    .ok_or("subtitle subscription ended")??
                && kind == "session_subtitle"
            {
                assert_eq!(payload["text"], caption);
                break;
            }
        }
        let rows = call("sessions/list", json!({"all":true}))?;
        assert_eq!(rows["sessions"][0]["title"], caption);
        assert_eq!(rows["sessions"][0]["manual_name"], true);
        assert_eq!(rows["sessions"][0]["name"], "mango-otter");
    }
    let usage = call("session/usage", json!({"session_id":id}))?;
    assert_eq!(
        usage["requests"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["purpose"] == "subtitle")
            .count(),
        2
    );
    Ok(())
}

fn req_contains(req: &Value, needle: &str) -> bool {
    req["input"].to_string().contains(needle)
}

#[tokio::test]
async fn rpc_btw_subscribe_isolates_concurrent_requests_and_keeps_main_stream_clean() -> Result<()>
{
    let root = TempDir::new()?;
    let mut gateway = ConcurrentGateway::start()?;
    let (workspace, state, config_path, _guard) =
        setup_gateway_daemon(&root.path, &gateway.base_url())?;
    let ws_str = workspace.display().to_string();
    let cfg_str = config_path.display().to_string();
    let client = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "praxis-rpc-test",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;
    let _: WorkspaceTrustResult = client
        .request(
            "workspace/trust",
            WorkspaceTrustParams {
                workspace: ws_str.clone(),
                set: Some(true),
                origin: None,
            },
        )
        .await?;
    let turn: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: ws_str.clone(),
                turn: TurnOp::Message("seed session".into()),
                session_id: None,
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(cfg_str.clone()),
                client_msg_id: None,
                origin: None,
                images: Vec::new(),
            },
        )
        .await?;
    let mut main_sub = client.subscribe_session(&turn.session_id, 0).await?;
    let (_seed_req, mut seed_stream) = gateway.next_request().await?;
    start_sse(&mut seed_stream)?;
    write_sse_chunk(&mut seed_stream, &common::text_delta("seeded"))?;
    finish_sse(&mut seed_stream, "seeded")?;
    wait_turn_finished(&mut main_sub, &turn.turn_id).await?;
    drop(main_sub);

    let mut live_sub = client
        .subscribe::<_, SessionNotification>(
            "session/subscribe",
            json!({"session_id": turn.session_id, "after": 0, "snapshot_only": true}),
            "session/unsubscribe",
        )
        .await?;
    let Some(Ok(SessionNotification::State {
        caught_up: true, ..
    })) = tokio::time::timeout(Duration::from_secs(5), live_sub.next()).await?
    else {
        panic!("expected caught_up state snapshot");
    };

    let subscribe_btw = |req_id: &str, question: &str| {
        client.subscribe::<_, SessionBtwNotification>(
            "session/btwSubscribe",
            SessionBtwParams {
                session_id: turn.session_id.clone(),
                question: question.into(),
                history: Vec::new(),
                request_id: Some(req_id.into()),
                workspace: Some(ws_str.clone()),
                config: Some(cfg_str.clone()),
                origin: None,
            },
            "session/btwUnsubscribe",
        )
    };

    // Phase 1: two concurrent requests both stream Delta and complete with Done.
    let mut sub1 = subscribe_btw("btw-1", "q-one").await?;
    let mut sub2 = subscribe_btw("btw-2", "q-two").await?;
    let (req_a, stream_a) = gateway.next_request().await?;
    let (req_b, stream_b) = gateway.next_request().await?;
    let (mut stream1, mut stream2) = if req_contains(&req_a, "q-one") {
        assert!(req_contains(&req_b, "q-two"));
        (stream_a, stream_b)
    } else {
        assert!(req_contains(&req_a, "q-two") && req_contains(&req_b, "q-one"));
        (stream_b, stream_a)
    };
    start_sse(&mut stream1)?;
    start_sse(&mut stream2)?;
    write_sse_chunk(&mut stream1, &common::text_delta("one-"))?;
    write_sse_chunk(&mut stream2, &common::text_delta("two-"))?;
    let n1 = tokio::time::timeout(Duration::from_secs(5), sub1.next())
        .await?
        .ok_or("sub1 closed")??;
    let n2 = tokio::time::timeout(Duration::from_secs(5), sub2.next())
        .await?
        .ok_or("sub2 closed")??;
    assert!(
        matches!(&n1, SessionBtwNotification::Delta { request_id, text } if request_id.as_deref() == Some("btw-1") && text == "one-"),
        "{n1:?}"
    );
    assert!(
        matches!(&n2, SessionBtwNotification::Delta { request_id, text } if request_id.as_deref() == Some("btw-2") && text == "two-"),
        "{n2:?}"
    );
    write_sse_chunk(&mut stream1, &common::text_delta("done"))?;
    finish_sse(&mut stream1, "one-done")?;
    write_sse_chunk(&mut stream2, &common::text_delta("done"))?;
    finish_sse(&mut stream2, "two-done")?;
    for (sub, expected_id, expected_tail, expected_full) in [
        (&mut sub1, "btw-1", "done", "one-done"),
        (&mut sub2, "btw-2", "done", "two-done"),
    ] {
        let delta = tokio::time::timeout(Duration::from_secs(5), sub.next())
            .await?
            .ok_or("sub closed before second delta")??;
        assert!(
            matches!(&delta, SessionBtwNotification::Delta { request_id, text } if request_id.as_deref() == Some(expected_id) && text == expected_tail),
            "{delta:?}"
        );
        let done = tokio::time::timeout(Duration::from_secs(5), sub.next())
            .await?
            .ok_or("sub closed before done")??;
        assert!(
            matches!(&done, SessionBtwNotification::Done { request_id, text } if request_id.as_deref() == Some(expected_id) && text == expected_full),
            "{done:?}"
        );
    }
    drop(stream1);
    drop(stream2);
    drop(sub1);
    drop(sub2);

    // Phase 2: cancelling btw-3 sends only Cancelled and does not affect btw-4.
    let mut sub3 = subscribe_btw("btw-3", "q-cancel").await?;
    let mut sub4 = subscribe_btw("btw-4", "q-keep").await?;
    let (req_c, stream_c) = gateway.next_request().await?;
    let (req_d, stream_d) = gateway.next_request().await?;
    let (mut stream3, mut stream4) = if req_contains(&req_c, "q-cancel") {
        assert!(req_contains(&req_d, "q-keep"));
        (stream_c, stream_d)
    } else {
        assert!(req_contains(&req_c, "q-keep") && req_contains(&req_d, "q-cancel"));
        (stream_d, stream_c)
    };
    start_sse(&mut stream3)?;
    start_sse(&mut stream4)?;
    write_sse_chunk(&mut stream3, &common::text_delta("cancel-part"))?;
    write_sse_chunk(&mut stream4, &common::text_delta("keep-"))?;
    let n3 = tokio::time::timeout(Duration::from_secs(5), sub3.next())
        .await?
        .ok_or("sub3 closed")??;
    let n4 = tokio::time::timeout(Duration::from_secs(5), sub4.next())
        .await?
        .ok_or("sub4 closed")??;
    assert!(
        matches!(&n3, SessionBtwNotification::Delta { request_id, text } if request_id.as_deref() == Some("btw-3") && text == "cancel-part"),
        "{n3:?}"
    );
    assert!(
        matches!(&n4, SessionBtwNotification::Delta { request_id, text } if request_id.as_deref() == Some("btw-4") && text == "keep-"),
        "{n4:?}"
    );
    let _: serde_json::Value = client
        .request(
            "session/btwCancel",
            SessionBtwCancelParams {
                session_id: turn.session_id.clone(),
                request_id: Some("btw-3".into()),
                workspace: Some(ws_str.clone()),
                config: Some(cfg_str.clone()),
                origin: None,
            },
        )
        .await?;
    let cancelled = tokio::time::timeout(Duration::from_secs(5), sub3.next())
        .await?
        .ok_or("sub3 closed before cancelled")??;
    assert!(
        matches!(&cancelled, SessionBtwNotification::Cancelled { request_id } if request_id.as_deref() == Some("btw-3")),
        "{cancelled:?}"
    );
    drop(stream3);
    write_sse_chunk(&mut stream4, &common::text_delta("going"))?;
    finish_sse(&mut stream4, "keep-going")?;
    let delta4 = tokio::time::timeout(Duration::from_secs(5), sub4.next())
        .await?
        .ok_or("sub4 closed before second delta")??;
    assert!(
        matches!(&delta4, SessionBtwNotification::Delta { request_id, text } if request_id.as_deref() == Some("btw-4") && text == "going"),
        "{delta4:?}"
    );
    let done4 = tokio::time::timeout(Duration::from_secs(5), sub4.next())
        .await?
        .ok_or("sub4 closed before done")??;
    assert!(
        matches!(&done4, SessionBtwNotification::Done { request_id, text } if request_id.as_deref() == Some("btw-4") && text == "keep-going"),
        "{done4:?}"
    );
    drop(stream4);
    drop(sub4);

    // Main session/subscribe sees only model_usage (purpose == "btw"), never btw text or deltas.
    let mut main_notifs = Vec::new();
    let mut btw_usage_seen = 0usize;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while btw_usage_seen < 3 {
        let item = tokio::time::timeout_at(deadline, live_sub.next())
            .await?
            .ok_or("live_sub closed unexpectedly")??;
        if let SessionNotification::Event { kind, payload, .. } = &item
            && kind == "model_usage"
            && payload["purpose"] == "btw"
        {
            btw_usage_seen += 1;
        }
        main_notifs.push(item);
    }
    assert!(
        matches!(
            tokio::time::timeout(Duration::from_millis(200), sub3.next()).await,
            Err(_) | Ok(None)
        ),
        "btw-3 must not emit notifications after Cancelled"
    );
    let forbidden = [
        "q-one",
        "q-two",
        "q-cancel",
        "q-keep",
        "one-",
        "two-",
        "one-done",
        "two-done",
        "cancel-part",
        "keep-",
        "keep-going",
    ];
    let main_dump = serde_json::to_string(&main_notifs)?;
    for needle in forbidden {
        assert!(
            !main_dump.contains(needle),
            "{needle} leaked into main stream: {main_dump}"
        );
    }

    let history: SessionHistoryResult = client
        .request(
            "session/history",
            SessionHistoryParams {
                session_id: turn.session_id,
                after: 0,
                limit: None,
                origin: None,
            },
        )
        .await?;
    let dump = serde_json::to_string(&history.events)?;
    for needle in forbidden {
        assert!(
            !dump.contains(needle),
            "{needle} leaked into history: {dump}"
        );
    }
    let usage = history
        .events
        .iter()
        .filter(|event| event.kind == "model_usage" && event.payload["purpose"] == "btw")
        .count();
    assert_eq!(usage, 3, "{dump}");
    Ok(())
}

#[tokio::test]
async fn rpc_full_turn_queue_decision_and_history() -> Result<()> {
    let root = TempDir::new()?;
    let mut gateway = StubGateway::start()?;
    let (workspace, state, config_path, _guard) =
        setup_gateway_daemon(&root.path, &gateway.base_url())?;
    let ws_str = workspace.display().to_string();
    let cfg_str = config_path.display().to_string();

    let client = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "praxis-rpc-test",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;

    let trust: WorkspaceTrustResult = client
        .request(
            "workspace/trust",
            WorkspaceTrustParams {
                workspace: ws_str.clone(),
                set: Some(true),
                origin: None,
            },
        )
        .await?;
    assert_eq!(trust.trust, TrustStatusKind::Trusted);

    let first: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: ws_str.clone(),
                turn: TurnOp::Message("hello rpc".into()),
                session_id: None,
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(cfg_str.clone()),
                client_msg_id: None,
                origin: None,
                images: Vec::new(),
            },
        )
        .await?;
    assert!(first.created);

    let mut sub = client.subscribe_session(&first.session_id, 0).await?;
    gateway.next_request().await?;
    gateway.respond(final_answer("first rpc reply"))?;
    let first_payload = wait_turn_finished(&mut sub, &first.turn_id).await?;
    assert_eq!(first_payload["text"], json!("first rpc reply"));

    let queued: InboxQueueResult = client
        .request(
            "inbox/queue",
            InboxQueueParams {
                session_id: first.session_id.clone(),
                text: "queued rpc follow-up".into(),
                images: Vec::new(),
                replaces: None,
                preserve_paused: false,
                replace_images: false,
                workspace: Some(ws_str.clone()),
                model: Some("rpc-test".into()),
                base_url: Some(gateway.base_url()),
                config: Some(cfg_str.clone()),
                client_msg_id: None,
                origin: None,
            },
        )
        .await?;
    // The queue can arrive before the first turn has closed; the daemon then
    // starts the queued turn itself when it closes, and reports no turn here.
    let queued_turn = match queued.turn_id {
        Some(turn) => turn,
        None => wait_turn_started(&mut sub).await?,
    };
    gateway.next_request().await?;
    gateway.respond(final_answer("queued rpc reply"))?;
    let queued_payload = wait_turn_finished(&mut sub, &queued_turn).await?;
    assert_eq!(queued_payload["text"], json!("queued rpc reply"));

    // Refine triggers `decision_opened` for a workspace write and blocks until `decision/answer`.
    let refine: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: ws_str.clone(),
                turn: TurnOp::Refine { global: false },
                session_id: Some(first.session_id.clone()),
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(cfg_str),
                client_msg_id: None,
                origin: None,
                images: Vec::new(),
            },
        )
        .await?;
    gateway.next_request().await?;
    let proposal =
        json!({"files": [{"path": "MEMORY.md", "content": "rpc decided\n"}]}).to_string();
    gateway.respond(final_answer(&proposal))?;

    let decision_id = loop {
        let item = tokio::time::timeout(Duration::from_secs(10), sub.next())
            .await?
            .ok_or("subscription closed before decision_opened")??;
        if let SessionNotification::Event {
            turn_id,
            kind,
            payload,
            ..
        } = item
            && turn_id == refine.turn_id
            && kind == "decision_opened"
        {
            break payload["decision_id"]
                .as_str()
                .ok_or("decision_id missing")?
                .to_owned();
        }
    };

    let mut waiting = client
        .subscribe::<_, SessionNotification>(
            "session/subscribe",
            json!({"session_id":first.session_id,"after":0,"snapshot_only":true}),
            "session/unsubscribe",
        )
        .await?;
    let Some(Ok(SessionNotification::State {
        progress: Some(progress),
        ..
    })) = waiting.next().await
    else {
        panic!("expected pending decision snapshot");
    };
    assert_eq!(progress.phase, "decision");
    waiting.unsubscribe().await?;

    let answered: DecisionAnswerResult = client
        .request(
            "decision/answer",
            DecisionAnswerParams {
                remember: false,
                session_id: first.session_id.clone(),
                decision_id,
                accepted: true,
                answers: None,
                origin: None,
            },
        )
        .await?;
    assert!(answered.resolved);
    wait_turn_finished(&mut sub, &refine.turn_id).await?;
    assert_eq!(
        fs::read_to_string(workspace.join(".praxis/memories/MEMORY.md"))?,
        "rpc decided\n"
    );

    let history: SessionHistoryResult = client
        .request(
            "session/history",
            SessionHistoryParams {
                session_id: first.session_id.clone(),
                after: 0,
                limit: Some(100),
                origin: None,
            },
        )
        .await?;
    let kinds: Vec<&str> = history.events.iter().map(|e| e.kind.as_str()).collect();
    assert!(kinds.contains(&"turn_started"), "{kinds:?}");
    assert!(kinds.contains(&"inbox_queued"), "{kinds:?}");
    assert!(kinds.contains(&"decision_opened"), "{kinds:?}");
    assert!(kinds.contains(&"decision_resolved"), "{kinds:?}");
    assert!(kinds.contains(&"turn_finished"), "{kinds:?}");
    assert!(history.events.windows(2).all(|w| w[0].seq < w[1].seq));

    let page = SessionHistoryPageParams {
        timeline: false,
        outline: false,
        session_id: first.session_id,
        before: None,
        limit: 2,
        turn_id: None,
        origin: None,
    };
    let outline: SessionHistoryPageResult = client
        .request(
            "session/historyPage",
            SessionHistoryPageParams {
                outline: true,
                ..page.clone()
            },
        )
        .await?;
    assert!(!outline.events.is_empty());
    assert!(outline.events.iter().all(|e| e.kind == "turn_finished"));
    let latest: SessionHistoryPageResult =
        client.request("session/historyPage", page.clone()).await?;
    assert!(latest.has_more);
    assert_eq!(latest.events.len(), 2);
    let older: SessionHistoryPageResult = client
        .request(
            "session/historyPage",
            SessionHistoryPageParams {
                before: Some(latest.events[0].seq),
                limit: 100,
                ..page.clone()
            },
        )
        .await?;
    assert!(!older.has_more);
    assert!(
        older
            .events
            .iter()
            .chain(&latest.events)
            .map(|e| e.seq)
            .eq(history
                .events
                .iter()
                .filter(|e| matches!(
                    e.kind.as_str(),
                    "user_message"
                        | "turn_finished"
                        | "turn_failed"
                        | "turn_cancelled"
                        | "execution_finished"
                ))
                .map(|e| e.seq))
    );
    let timeline: SessionHistoryPageResult = client
        .request(
            "session/historyPage",
            SessionHistoryPageParams {
                timeline: true,
                limit: 100,
                ..page.clone()
            },
        )
        .await?;
    assert!(timeline.events.iter().any(|e| e.kind == "turn_started"));
    let reply: SessionHistoryPageResult = client
        .request(
            "session/historyPage",
            SessionHistoryPageParams {
                turn_id: Some(first.turn_id.clone()),
                limit: 100,
                ..page
            },
        )
        .await?;
    assert!(!reply.has_more);
    assert!(reply.events.iter().any(|e| e.kind == "model_output"));
    assert!(
        reply.events.iter().map(|e| e.seq).eq(history
            .events
            .iter()
            .filter(|e| e.turn_id == first.turn_id
                && matches!(e.kind.as_str(), "model_output" | "turn_finished"))
            .map(|e| e.seq))
    );

    Ok(())
}

/// The `input_image` parts of a model request, in order.
fn image_parts(request: &Value) -> Vec<String> {
    request["input"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|item| item["content"].as_array().into_iter().flatten())
        .filter(|part| part["type"] == "input_image")
        .filter_map(|part| part["image_url"].as_str().map(str::to_owned))
        .collect()
}

#[tokio::test]
async fn an_image_is_stored_once_sent_to_the_model_and_sent_again_on_replay() -> Result<()> {
    let root = TempDir::new()?;
    let mut gateway = StubGateway::start()?;
    let (workspace, state, config_path, _guard) =
        setup_gateway_daemon(&root.path, &gateway.base_url())?;
    let ws_str = workspace.display().to_string();
    let cfg_str = config_path.display().to_string();
    let client = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "praxis-rpc-test",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;
    let _: WorkspaceTrustResult = client
        .request(
            "workspace/trust",
            WorkspaceTrustParams {
                workspace: ws_str.clone(),
                set: Some(true),
                origin: None,
            },
        )
        .await?;

    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::new(3, 2).write_to(&mut png, image::ImageFormat::Png)?;
    let png = png.into_inner();
    let image = praxis::images::encode(png.clone(), Some("dot.png".into()))?;
    let data_url = format!("data:image/png;base64,{}", image.data);

    let mut session_id = None;
    for (index, text) in ["first [image #1]", "second [image #1]"]
        .into_iter()
        .enumerate()
    {
        let started: TurnStartResult = client
            .request(
                "turn/start",
                TurnStartParams {
                    workspace: ws_str.clone(),
                    turn: TurnOp::Message(text.into()),
                    session_id: session_id.clone(),
                    model: Some("rpc-test".into()),
                    effort: None,
                    base_url: Some(gateway.base_url()),
                    config: Some(cfg_str.clone()),
                    client_msg_id: None,
                    origin: None,
                    images: vec![image.clone()],
                },
            )
            .await?;
        let mut sub = client.subscribe_session(&started.session_id, 0).await?;
        session_id = Some(started.session_id.clone());
        let request = gateway.next_request().await?;
        // The second request carries the first message's image again.
        assert_eq!(image_parts(&request), vec![data_url.clone(); index + 1]);
        gateway.respond(final_answer("seen"))?;
        wait_turn_finished(&mut sub, &started.turn_id).await?;
    }

    let blobs: Vec<_> = fs::read_dir(state.join("blobs"))?.collect::<std::io::Result<_>>()?;
    assert_eq!(blobs.len(), 1);
    assert_eq!(fs::read(blobs[0].path())?, png);
    let history: SessionHistoryResult = client
        .request(
            "session/history",
            SessionHistoryParams {
                session_id: session_id.clone().unwrap(),
                after: 0,
                limit: Some(100),
                origin: None,
            },
        )
        .await?;
    let first = history
        .events
        .iter()
        .find(|e| e.kind == "user_message")
        .unwrap();
    let fork: praxis::rpc::types::SessionForkResult = client
        .request(
            "session/fork",
            json!({
                "session_id":session_id,"turn_id":first.turn_id,"boundary":"before"
            }),
        )
        .await?;
    let draft = fork.draft.unwrap();
    assert_eq!(draft.content, "first [image #1]");
    assert_eq!(json!(draft.images), first.payload["images"]);
    assert_eq!(
        fs::read(praxis::images::blob_path(&state, &draft.images[0]))?,
        png
    );
    let branch: SessionHistoryResult = client
        .request(
            "session/history",
            json!({"session_id":fork.session_id,"after":0}),
        )
        .await?;
    assert!(branch.events.iter().all(|e| e.kind != "user_message"));
    let refs: Vec<&Value> = history
        .events
        .iter()
        .filter(|event| event.kind == "user_message")
        .map(|event| &event.payload["images"][0])
        .collect();
    assert_eq!(refs.len(), 2);
    let sha = refs[0]["sha256"].as_str().unwrap().to_owned();
    for reference in refs {
        assert_eq!(reference["mime"], "image/png");
        assert_eq!(
            (reference["width"].as_u64(), reference["height"].as_u64()),
            (Some(3), Some(2))
        );
        assert_eq!(reference["name"], "dot.png");
        assert_eq!(reference["sha256"].as_str().unwrap().len(), 64);
        assert!(reference.get("data").is_none());
    }
    // The terminal gets the file through the connection, remote or not.
    let blob: SessionBlobResult = client
        .request(
            "session/blob",
            SessionBlobParams {
                session_id: session_id.clone().unwrap(),
                sha256: sha,
                origin: None,
            },
        )
        .await?;
    assert_eq!(blob.mime, "image/png");
    assert_eq!(
        base64::Engine::decode(&base64::engine::general_purpose::STANDARD, blob.data)?,
        png
    );
    let missing = client
        .request::<_, SessionBlobResult>(
            "session/blob",
            SessionBlobParams {
                session_id: session_id.unwrap(),
                sha256: "0".repeat(64),
                origin: None,
            },
        )
        .await;
    assert!(missing.is_err());
    Ok(())
}

#[tokio::test]
async fn a_queued_image_is_pending_and_reaches_the_next_model_request() -> Result<()> {
    let root = TempDir::new()?;
    let mut gateway = StubGateway::start()?;
    let (workspace, state, config_path, _guard) =
        setup_gateway_daemon(&root.path, &gateway.base_url())?;
    let ws_str = workspace.display().to_string();
    let cfg_str = config_path.display().to_string();
    let client = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "praxis-rpc-test",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;
    let _: WorkspaceTrustResult = client
        .request(
            "workspace/trust",
            WorkspaceTrustParams {
                workspace: ws_str.clone(),
                set: Some(true),
                origin: None,
            },
        )
        .await?;

    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::new(3, 2).write_to(&mut png, image::ImageFormat::Png)?;
    let image = praxis::images::encode(png.into_inner(), Some("queued.png".into()))?;
    let data_url = format!("data:image/png;base64,{}", image.data);

    let first: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: ws_str.clone(),
                turn: TurnOp::Message("first turn".into()),
                session_id: None,
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(cfg_str.clone()),
                client_msg_id: None,
                origin: None,
                images: Vec::new(),
            },
        )
        .await?;
    let mut sub = client.subscribe_session(&first.session_id, 0).await?;
    let first_req = gateway.next_request().await?;
    assert!(image_parts(&first_req).is_empty(), "{first_req}");

    let id = json!({"session_id":first.session_id});
    let enqueue = |text: &str| json!({"session_id":first.session_id,"text":text,"workspace":ws_str,"config":cfg_str});
    let a: InboxQueueResult = client.request("inbox/queue", enqueue("queue A")).await?;
    let mut b = enqueue("queued [image #1]");
    b["images"] = json!([image]);
    let queued: InboxQueueResult = client.request("inbox/queue", b).await?;
    let c: InboxQueueResult = client.request("inbox/queue", enqueue("queue C")).await?;
    let paused: SessionPendingResult = client.request("inbox/pause", id.clone()).await?;
    assert!(paused.paused);
    gateway.respond(final_answer("first reply"))?;
    wait_turn_finished(&mut sub, &first.turn_id).await?;
    let other = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "queue-other",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;
    let moved: SessionPendingResult = other
        .request(
            "inbox/move",
            json!({"session_id":first.session_id,"seq":c.seq,"before":a.seq}),
        )
        .await?;
    assert_eq!(moved.pending[0].seq, c.seq);
    let mut edit = enqueue("edited [image #1]");
    edit["replaces"] = json!(queued.seq);
    edit["preserve_paused"] = json!(true);
    let edited: InboxQueueResult = client.request("inbox/queue", edit).await?;
    let pending: SessionPendingResult = other.request("session/pending", id.clone()).await?;
    assert!(pending.paused);
    assert_eq!(
        pending.pending.iter().map(|m| m.seq).collect::<Vec<_>>(),
        [c.seq, a.seq, edited.seq]
    );
    assert_eq!(
        pending.pending[2].images[0].name.as_deref(),
        Some("queued.png")
    );
    let sender = |operation: Value| {
        json!({
            "session_id":first.session_id, "target":first.session_id, "operation":operation
        })
    };
    let denied = other
        .request::<_, SessionPendingResult>(
            "session/inbox",
            sender(json!({"action":"remove","seq":a.seq})),
        )
        .await;
    assert!(denied.is_err());
    let sent:Value=client.request("session/send",json!({
        "session_id":first.session_id, "target":first.session_id, "text":"own", "how":"queue"
    })).await?;
    let peer: SessionCreateResult = client
        .request(
            "session/create",
            json!({"workspace":ws_str,"config":cfg_str}),
        )
        .await?;
    let denied = other
        .request::<_, SessionPendingResult>(
            "session/inbox",
            json!({
                "session_id":peer.session_id,"target":first.session_id,
                "operation":{"action":"remove","seq":sent["seq"]}
            }),
        )
        .await;
    assert!(denied.is_err());
    let own: SessionPendingResult = client
        .request(
            "session/inbox",
            sender(json!({"action":"edit","seq":sent["seq"],"text":"updated"})),
        )
        .await?;
    assert_eq!(own.pending.len(), 1);
    assert_eq!(own.pending[0].text, "updated");
    let empty: SessionPendingResult = client
        .request(
            "session/inbox",
            sender(json!({"action":"remove","seq":own.pending[0].seq})),
        )
        .await?;
    assert!(empty.pending.is_empty());
    let retained:Value=client.request("session/send",json!({
        "session_id":peer.session_id, "target":first.session_id, "text":"retain only", "how":"steer"
    })).await?;
    assert_eq!(retained["state"], "retained");
    let resumed: SessionPendingResult = other.request("inbox/resume", id.clone()).await?;
    assert!(!resumed.paused);
    for expected in ["queue C", "queue A"] {
        let turn = wait_turn_started(&mut sub).await?;
        let request = gateway.next_request().await?;
        assert!(request.to_string().contains(expected), "{request}");
        assert!(image_parts(&request).is_empty());
        gateway.respond(final_answer("reply"))?;
        wait_turn_finished(&mut sub, &turn).await?;
    }
    let queued_turn = wait_turn_started(&mut sub).await?;
    let queued_req = gateway.next_request().await?;
    assert!(queued_req.to_string().contains("edited [image #1]"));
    assert_eq!(image_parts(&queued_req), vec![data_url]);
    gateway.respond(final_answer("queued reply"))?;
    wait_turn_finished(&mut sub, &queued_turn).await?;
    let rest: SessionPendingResult = client.request("session/pending", id).await?;
    assert_eq!(rest.pending.len(), 1);
    assert_eq!(rest.pending[0].seq, retained["seq"]);
    Ok(())
}

#[tokio::test]
async fn events_watch_receives_lifecycle_and_unwatches() -> Result<()> {
    let root = TempDir::new()?;
    let mut gateway = StubGateway::start()?;
    let (workspace, state, config_path, _guard) =
        setup_gateway_daemon(&root.path, &gateway.base_url())?;
    let ws_str = workspace.display().to_string();
    let cfg_str = config_path.display().to_string();

    let client = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "praxis-rpc-watch-test",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;

    let mut watch = client
        .subscribe_watch(Some(0), Some(ws_str.clone()))
        .await?;
    let first_msg = tokio::time::timeout(Duration::from_secs(5), watch.next())
        .await
        .map_err(|_| "timeout waiting for watch caught_up")?
        .ok_or("watch ended before caught_up")??;
    assert!(matches!(
        first_msg,
        WatchNotification::State { caught_up: true }
    ));

    let started: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: ws_str.clone(),
                turn: TurnOp::Message("hello watch".into()),
                session_id: None,
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(cfg_str.clone()),
                client_msg_id: None,
                origin: None,
                images: Vec::new(),
            },
        )
        .await?;
    gateway
        .next_request()
        .await
        .map_err(|e| format!("timeout waiting for first request: {e}"))?;
    gateway.respond(final_answer("watch reply"))?;

    let mut saw_started = false;
    let mut saw_finished = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !(saw_started && saw_finished) {
        let notif = tokio::time::timeout_at(deadline, watch.next())
            .await
            .map_err(|_| {
                format!("timeout waiting for watch events (started={saw_started}, finished={saw_finished})")
            })?
            .ok_or("watch closed early")??;
        if let WatchNotification::Event {
            session_id,
            turn_id,
            kind,
            ..
        } = notif
            && session_id == started.session_id
            && turn_id == started.turn_id
        {
            if kind == "turn_started" {
                saw_started = true;
            } else if kind == "turn_finished" {
                saw_finished = true;
            }
        }
    }

    while tokio::time::Instant::now() < deadline {
        if client
            .daemon_status()
            .await?
            .sessions
            .iter()
            .all(|s| !s.busy)
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // Second turn gives compaction enough history to ask the model for a handoff.
    let second: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: ws_str.clone(),
                turn: TurnOp::Message("second turn".into()),
                session_id: Some(started.session_id.clone()),
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(cfg_str.clone()),
                client_msg_id: None,
                origin: None,
                images: Vec::new(),
            },
        )
        .await?;
    gateway
        .next_request()
        .await
        .map_err(|e| format!("timeout waiting for second request: {e}"))?;
    gateway.respond(final_answer("second watch reply"))?;
    loop {
        let notif = tokio::time::timeout_at(deadline, watch.next())
            .await
            .map_err(|_| "timeout waiting for second turn_finished")?
            .ok_or("watch closed early")??;
        if let WatchNotification::Event {
            session_id,
            turn_id,
            kind,
            ..
        } = notif
            && session_id == started.session_id
            && turn_id == second.turn_id
            && kind == "turn_finished"
        {
            break;
        }
    }

    while tokio::time::Instant::now() < deadline {
        if client
            .daemon_status()
            .await?
            .sessions
            .iter()
            .all(|s| !s.busy)
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // Verify compact turns also emit `turn_finished` with report text and reach watchers.
    let compact: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: ws_str,
                turn: TurnOp::Compact { instructions: None },
                session_id: Some(started.session_id.clone()),
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(cfg_str),
                client_msg_id: None,
                origin: None,
                images: Vec::new(),
            },
        )
        .await?;
    gateway
        .next_request()
        .await
        .map_err(|e| format!("timeout waiting for compact request: {e}"))?;
    gateway.respond(final_answer("compact handoff report"))?;

    loop {
        let notif = tokio::time::timeout_at(deadline, watch.next())
            .await
            .map_err(|_| "timeout waiting for compact turn_finished")?
            .ok_or("watch closed before compact finished")??;
        if let WatchNotification::Event {
            session_id,
            turn_id,
            kind,
            payload,
            ..
        } = notif
            && session_id == started.session_id
            && turn_id == compact.turn_id
            && kind == "turn_finished"
        {
            let text = payload["text"]
                .as_str()
                .ok_or("compact turn_finished missing payload.text")?;
            assert!(text.contains("window tokens"), "unexpected report: {text}");
            break;
        }
    }

    drop(watch);
    while tokio::time::Instant::now() < deadline {
        if client
            .daemon_status()
            .await?
            .sessions
            .iter()
            .all(|s| !s.busy)
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    client.daemon_stop().await?;
    Ok(())
}

#[tokio::test]
async fn single_connection_multiple_subscriptions_and_concurrent_requests() -> Result<()> {
    let root = TempDir::new()?;
    let mut gateway = StubGateway::start()?;
    let (workspace, state, config_path, _guard) =
        setup_gateway_daemon(&root.path, &gateway.base_url())?;
    let ws_str = workspace.display().to_string();
    let cfg_str = config_path.display().to_string();

    let client = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "praxis-test",
        env!("CARGO_PKG_VERSION"),
        Some(build_id().to_owned()),
    )
    .await?;

    let s1: SessionCreateResult = client
        .request(
            "session/create",
            SessionCreateParams {
                workspace: ws_str.clone(),
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(cfg_str.clone()),
                backend: None,
                profile: None,
                worktree: None,
                branch: None,
                origin: None,
            },
        )
        .await?;
    let s2: SessionCreateResult = client
        .request(
            "session/create",
            SessionCreateParams {
                workspace: ws_str.clone(),
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(cfg_str.clone()),
                backend: None,
                profile: None,
                worktree: None,
                branch: None,
                origin: None,
            },
        )
        .await?;

    let (sub1_res, sub2_res, status_res, list_res) = tokio::join!(
        client.subscribe_session(&s1.session_id, 0),
        client.subscribe_session(&s2.session_id, 0),
        client.daemon_status(),
        client.sessions_list(SessionsListParams {
            workspace: Some(ws_str.clone()),
            ..Default::default()
        }),
    );
    let mut sub1 = sub1_res?;
    let mut sub2 = sub2_res?;
    let _status = status_res?;
    let listed = list_res?;
    assert_eq!(listed.sessions.len(), 2);

    let t1: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: ws_str.clone(),
                turn: TurnOp::Message("hello-1".into()),
                session_id: Some(s1.session_id.clone()),
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(cfg_str.clone()),
                client_msg_id: None,
                origin: None,
                images: Vec::new(),
            },
        )
        .await?;
    gateway.next_request().await?;
    gateway.respond(final_answer("REPLY-1"))?;

    let t2: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: ws_str,
                turn: TurnOp::Message("hello-2".into()),
                session_id: Some(s2.session_id.clone()),
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(cfg_str),
                client_msg_id: None,
                origin: None,
                images: Vec::new(),
            },
        )
        .await?;
    gateway.next_request().await?;
    gateway.respond(final_answer("REPLY-2"))?;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let mut s1_done = false;
    let mut s2_done = false;
    while !s1_done {
        let notif = tokio::time::timeout_at(deadline, sub1.next())
            .await?
            .ok_or("sub1 closed")??;
        if let SessionNotification::Event { kind, turn_id, .. } = notif
            && kind == "turn_finished"
        {
            assert_eq!(turn_id, t1.turn_id);
            s1_done = true;
        }
    }
    while !s2_done {
        let notif = tokio::time::timeout_at(deadline, sub2.next())
            .await?
            .ok_or("sub2 closed")??;
        if let SessionNotification::Event { kind, turn_id, .. } = notif
            && kind == "turn_finished"
        {
            assert_eq!(turn_id, t2.turn_id);
            s2_done = true;
        }
    }
    Ok(())
}

#[tokio::test]
async fn subscribe_reconnect_with_after_delivers_remaining_events() -> Result<()> {
    let root = TempDir::new()?;
    let mut gateway = StubGateway::start()?;
    let (workspace, state, config_path, _guard) =
        setup_gateway_daemon(&root.path, &gateway.base_url())?;
    let ws_str = workspace.display().to_string();
    let cfg_str = config_path.display().to_string();
    let sock = daemon::socket_path(&state);

    let first_client = RpcClient::connect_unix(
        &sock,
        "praxis-test",
        env!("CARGO_PKG_VERSION"),
        Some(build_id().to_owned()),
    )
    .await?;
    let created: SessionCreateResult = first_client
        .request(
            "session/create",
            SessionCreateParams {
                workspace: ws_str.clone(),
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(cfg_str.clone()),
                backend: None,
                profile: None,
                worktree: None,
                branch: None,
                origin: None,
            },
        )
        .await?;
    let mut sub = first_client
        .subscribe_session(&created.session_id, 0)
        .await?;

    let first_turn: TurnStartResult = first_client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: ws_str.clone(),
                turn: TurnOp::Message("turn-1".into()),
                session_id: Some(created.session_id.clone()),
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(cfg_str.clone()),
                client_msg_id: None,
                origin: None,
                images: Vec::new(),
            },
        )
        .await?;
    gateway.next_request().await?;
    gateway.respond(final_answer("ONE"))?;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let last_seq;
    loop {
        let notif = tokio::time::timeout_at(deadline, sub.next())
            .await?
            .ok_or("sub1 closed")??;
        if let SessionNotification::Event {
            seq, kind, turn_id, ..
        } = notif
            && kind == "turn_finished"
            && turn_id == first_turn.turn_id
        {
            last_seq = seq;
            break;
        }
    }
    drop(sub);
    drop(first_client);

    // Run a second turn while the original subscriber is disconnected.
    let driver_client = RpcClient::connect_unix(
        &sock,
        "praxis-test",
        env!("CARGO_PKG_VERSION"),
        Some(build_id().to_owned()),
    )
    .await?;
    let second_turn: TurnStartResult = driver_client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: ws_str,
                turn: TurnOp::Message("turn-2".into()),
                session_id: Some(created.session_id.clone()),
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(cfg_str),
                client_msg_id: None,
                origin: None,
                images: Vec::new(),
            },
        )
        .await?;
    gateway.next_request().await?;
    gateway.respond(final_answer("TWO"))?;

    loop {
        let hist: SessionHistoryResult = driver_client
            .request(
                "session/history",
                SessionHistoryParams {
                    session_id: created.session_id.clone(),
                    after: last_seq,
                    limit: Some(100),
                    origin: None,
                },
            )
            .await?;
        if hist
            .events
            .iter()
            .any(|e| e.kind == "turn_finished" && e.turn_id == second_turn.turn_id)
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // Reconnect from `last_seq` and confirm every second-turn event is replayed cleanly.
    let resumed_client = RpcClient::connect_unix(
        &sock,
        "praxis-test",
        env!("CARGO_PKG_VERSION"),
        Some(build_id().to_owned()),
    )
    .await?;
    let mut resumed_sub = resumed_client
        .subscribe_session(&created.session_id, last_seq)
        .await?;
    let mut replayed = Vec::new();
    while let Some(item) = tokio::time::timeout_at(deadline, resumed_sub.next()).await? {
        match item? {
            SessionNotification::Event { seq, kind, .. } => {
                assert!(
                    seq > last_seq,
                    "unexpected duplicate/old seq {seq} <= {last_seq}"
                );
                replayed.push((seq, kind));
            }
            SessionNotification::State {
                caught_up: true,
                busy,
                ..
            } => {
                assert!(!busy);
                break;
            }
            _ => {}
        }
    }
    let replay_kinds: Vec<&str> = replayed.iter().map(|(_, k)| k.as_str()).collect();
    assert!(replay_kinds.contains(&"turn_started"), "{replay_kinds:?}");
    assert!(replay_kinds.contains(&"user_message"), "{replay_kinds:?}");
    assert!(replay_kinds.contains(&"model_output"), "{replay_kinds:?}");
    assert!(replay_kinds.contains(&"turn_finished"), "{replay_kinds:?}");
    assert!(
        replayed.windows(2).all(|w| w[0].0 + 1 == w[1].0),
        "{replayed:?}"
    );
    Ok(())
}

#[tokio::test]
async fn queries_return_immediately_while_session_is_busy() -> Result<()> {
    let root = TempDir::new()?;
    let mut gateway = StubGateway::start()?;
    let (workspace, state, config_path, _guard) =
        setup_gateway_daemon(&root.path, &gateway.base_url())?;
    let ws_str = workspace.display().to_string();
    let cfg_str = config_path.display().to_string();

    let client = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "praxis-test",
        env!("CARGO_PKG_VERSION"),
        Some(build_id().to_owned()),
    )
    .await?;

    let started: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: ws_str.clone(),
                turn: TurnOp::Message("slow turn".into()),
                session_id: None,
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(cfg_str.clone()),
                client_msg_id: None,
                origin: None,
                images: Vec::new(),
            },
        )
        .await?;
    gateway.next_request().await?;

    // Queries must answer right away without blocking on the in-flight turn.
    let listed: praxis::rpc::types::SessionsListResult = tokio::time::timeout(
        Duration::from_secs(1),
        client.sessions_list(SessionsListParams {
            workspace: Some(ws_str.clone()),
            ..Default::default()
        }),
    )
    .await??;
    assert_eq!(listed.sessions.len(), 1);
    assert_eq!(listed.sessions[0].state, SessionRunState::Running);

    let shown: Value = tokio::time::timeout(
        Duration::from_secs(1),
        client.request(
            "session/show",
            SessionIdParams {
                session_id: started.session_id.clone(),
                workspace: Some(ws_str),
                config: Some(cfg_str),
                origin: None,
            },
        ),
    )
    .await??;
    assert_eq!(shown["session_id"], started.session_id);

    let history: SessionHistoryResult = tokio::time::timeout(
        Duration::from_secs(1),
        client.request(
            "session/history",
            SessionHistoryParams {
                session_id: started.session_id,
                after: 0,
                limit: Some(50),
                origin: None,
            },
        ),
    )
    .await??;
    assert!(
        history.events.iter().any(|e| e.kind == "turn_started"),
        "{:?}",
        history.events
    );

    gateway.respond(final_answer("DONE"))?;
    Ok(())
}

#[tokio::test]
async fn exec_remote_runs_turn_via_fake_ssh_proxy() -> Result<()> {
    let root = TempDir::new()?;
    let mut gateway = StubGateway::start()?;
    let remote_ws = root.path.join("remote-ws");
    let remote_state = root.path.join("remote-state");
    let local_home = root.path.join("local-home");
    let bin_dir = root.path.join("bin");
    for dir in [&remote_ws, &remote_state, &local_home, &bin_dir] {
        fs::create_dir_all(dir)?;
    }
    let remote_cfg = root.path.join("remote-config.toml");
    fs::write(&remote_cfg, "")?;
    praxis::config::set_project_trust(&remote_state, &remote_ws, true)?;
    let _guard = DaemonGuard {
        state: remote_state.clone(),
    };

    let ssh_script = bin_dir.join("ssh");
    fs::write(
        &ssh_script,
        format!(
            "#!/bin/sh\nset -eu\n[ \"$1\" = \"-T\" ]\nshift\nwhile [ \"$1\" = \"-o\" ]; do shift 2; done\n[ \"$1\" = \"--\" ]\n[ \"$2\" = \"mock-remote\" ]\nshift 2\ncase \"$*\" in *'.local/bin/env'*'exec praxis daemon proxy'*) ;; *) echo \"unexpected ssh command: $*\" >&2; exit 1 ;; esac\nexec \"{}\" --state-dir \"{}\" --config \"{}\" daemon proxy\n",
            env!("CARGO_BIN_EXE_praxis"),
            remote_state.display(),
            remote_cfg.display(),
        ),
    )?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&ssh_script, fs::Permissions::from_mode(0o755))?;
    }

    let path_env = format!(
        "{}:{}",
        bin_dir.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_praxis"));
    cmd.env_clear()
        .env("HOME", &local_home)
        .env("PATH", &path_env)
        .args([
            "--remote",
            "mock-remote",
            "--workspace",
            remote_ws.to_str().unwrap(),
            "exec",
            "--model",
            "rpc-test",
            "--base-url",
            &gateway.base_url(),
            "hello over ssh",
        ]);
    let child = thread::spawn(move || cmd.output());

    gateway.next_request().await?;
    let code = "info = await praxis.capabilities()\nprint(info['workspace'], next(op['available'] for op in info['capabilities'] if op['name'] == 'jobs.start'))";
    gateway.respond(json!([{
        "type": "function_call", "name": "python", "call_id": "remote-caps",
        "arguments": json!({"code": code}).to_string()
    }]))?;
    let output = call_output(&gateway.next_request().await?)?;
    assert!(
        output.contains(&format!("{} True", remote_ws.canonicalize()?.display())),
        "{output}"
    );
    gateway.respond(final_answer("REMOTE-SSH-REPLY"))?;

    let output = child.join().map_err(|_| "exec --remote panicked")??;
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("REMOTE-SSH-REPLY"), "{stdout}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    let session_id = stderr
        .lines()
        .find_map(|line| line.strip_prefix("session "))
        .expect("session id on stderr")
        .trim()
        .to_owned();

    // `--list-workspaces` and `--list-sessions` work remotely without `--workspace`.
    let workspaces_out = Command::new(env!("CARGO_BIN_EXE_praxis"))
        .env_clear()
        .env("HOME", &local_home)
        .env("PATH", &path_env)
        .args(["--remote", "mock-remote", "--list-workspaces"])
        .output()?;
    assert!(workspaces_out.status.success());
    let ws_stdout = String::from_utf8_lossy(&workspaces_out.stdout);
    assert!(
        ws_stdout.contains(&remote_ws.display().to_string()),
        "{ws_stdout}"
    );

    let sessions_out = Command::new(env!("CARGO_BIN_EXE_praxis"))
        .env_clear()
        .env("HOME", &local_home)
        .env("PATH", &path_env)
        .args(["--remote", "mock-remote", "--list-sessions"])
        .output()?;
    assert!(sessions_out.status.success());
    let sess_stdout = String::from_utf8_lossy(&sessions_out.stdout);
    assert!(sess_stdout.contains(&session_id), "{sess_stdout}");

    // Resume by the daemon-assigned nickname, with no local workspace.
    let nickname = sess_stdout
        .lines()
        .find(|line| line.starts_with(&session_id))
        .and_then(|line| line.split('\t').nth(5))
        .expect("remote session nickname");
    assert!(!nickname.starts_with("pending "), "{sess_stdout}");
    let mut cmd2 = Command::new(env!("CARGO_BIN_EXE_praxis"));
    cmd2.env_clear()
        .env("HOME", &local_home)
        .env("PATH", &path_env)
        .args([
            "--remote",
            "mock-remote",
            "exec",
            "--session",
            nickname,
            "--model",
            "rpc-test",
            "--base-url",
            &gateway.base_url(),
            "follow up by session",
        ]);
    let child2 = thread::spawn(move || cmd2.output());
    gateway.next_request().await?;
    gateway.respond(final_answer("REMOTE-SESSION-FOLLOWUP"))?;
    let output2 = child2.join().map_err(|_| "exec --session panicked")??;
    assert!(
        output2.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output2.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output2.stderr)
            .lines()
            .any(|line| line == format!("session {session_id}"))
    );
    let stdout2 = String::from_utf8_lossy(&output2.stdout);
    assert!(stdout2.contains("REMOTE-SESSION-FOLLOWUP"), "{stdout2}");

    // `--remote` and `--foreground` together must exit with usage code 2.
    let bad = Command::new(env!("CARGO_BIN_EXE_praxis"))
        .env_clear()
        .env("HOME", &local_home)
        .env("PATH", &path_env)
        .args([
            "--remote",
            "mock-remote",
            "--workspace",
            remote_ws.to_str().unwrap(),
            "exec",
            "--foreground",
            "invalid",
        ])
        .output()?;
    assert_eq!(bad.status.code(), Some(2));
    Ok(())
}

#[tokio::test]
async fn watch_empty_admitted_denied_and_workspace_filter_persists_across_other_workspaces()
-> Result<()> {
    let root = TempDir::new()?;
    let mut gateway = StubGateway::start()?;
    let ws_a = root.path.join("ws-a");
    let ws_b = root.path.join("ws-b");
    let state = root.path.join("state");
    for dir in [&ws_a, &ws_b, &state] {
        fs::create_dir_all(dir)?;
    }

    // Nothing is trusted, so the remote is admitted to no project.
    let config_path = root.path.join("config.toml");
    fs::write(
        &config_path,
        "[[remote]]\nchannel = \"feishu\"\nuser = \"u_empty\"\nallow = [\"read\", \"message\"]\n",
    )?;
    let _guard = spawn_daemon(&state, &config_path)?;
    let client = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "praxis-test",
        env!("CARGO_PKG_VERSION"),
        Some(build_id().to_owned()),
    )
    .await?;

    // 1. Remote origin with empty admitted workspaces must be denied on `events/watch`.
    let denied = client
        .subscribe::<_, WatchNotification>(
            "events/watch",
            json!({
                "origin": Origin {
                    channel: "feishu".into(),
                    user: "u_empty".into(),
                }
            }),
            "events/unwatch",
        )
        .await;
    assert!(denied.is_err(), "empty admitted workspaces must be denied");

    // A read-only origin may ask for the status, which covers no project.
    let remote: praxis::rpc::types::DaemonStatusResult = client
        .request(
            "daemon/status",
            json!({"origin": {"channel": "feishu", "user": "u_empty"}}),
        )
        .await?;
    assert_eq!(remote.counts.trusted_projects, 0);
    assert!(remote.sessions.is_empty());
    assert!(remote.usage.iter().all(|w| w.requests == 0));

    // 2. A local `events/watch` scoped to `ws-a` must NOT be dropped by `ws-b` events.
    let ws_a_str = ws_a.display().to_string();
    let ws_b_str = ws_b.display().to_string();
    let cfg_str = config_path.display().to_string();
    let mut watch_a = client
        .subscribe_watch(Some(0), Some(ws_a_str.clone()))
        .await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let notif = tokio::time::timeout_at(deadline, watch_a.next())
            .await?
            .ok_or("watch_a closed early")??;
        if matches!(notif, WatchNotification::State { caught_up: true }) {
            break;
        }
    }

    // Run a turn in `ws-b` and wait for it to finish.
    let turn_b: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: ws_b_str,
                turn: TurnOp::Message("turn in b".into()),
                session_id: None,
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(cfg_str.clone()),
                client_msg_id: None,
                origin: None,
                images: Vec::new(),
            },
        )
        .await?;
    gateway.next_request().await?;
    gateway.respond(final_answer("REPLY-B"))?;
    loop {
        let hist: SessionHistoryResult = client
            .request(
                "session/history",
                SessionHistoryParams {
                    session_id: turn_b.session_id.clone(),
                    after: 0,
                    limit: Some(50),
                    origin: None,
                },
            )
            .await?;
        if hist
            .events
            .iter()
            .any(|e| e.kind == "turn_finished" && e.turn_id == turn_b.turn_id)
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let first: Value = client
        .request("session/search", json!({"query":"b","limit":1}))
        .await?;
    assert_eq!(first["items"][0]["kind"], "answer");
    assert!(first["next_before"].is_number());

    // Now run a turn in `ws-a`: `watch_a` must still be alive and receive `ws-a` only.
    let turn_a: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: ws_a_str,
                turn: TurnOp::Message("turn in a".into()),
                session_id: None,
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(cfg_str),
                client_msg_id: None,
                origin: None,
                images: Vec::new(),
            },
        )
        .await?;
    gateway.next_request().await?;
    gateway.respond(final_answer("REPLY-A"))?;

    let mut saw_a_finished = false;
    while !saw_a_finished {
        let notif = tokio::time::timeout_at(deadline, watch_a.next())
            .await?
            .ok_or("watch_a dropped after ws-b event")??;
        if let WatchNotification::Event {
            session_id,
            turn_id,
            kind,
            ..
        } = notif
        {
            assert_ne!(
                session_id, turn_b.session_id,
                "ws-a watch received ws-b event"
            );
            if session_id == turn_a.session_id
                && turn_id == turn_a.turn_id
                && kind == "turn_finished"
            {
                saw_a_finished = true;
            }
        }
    }
    let older: Value = client
        .request(
            "session/search",
            json!({"query":"b","before":first["next_before"]}),
        )
        .await?;
    assert_eq!(older["items"].as_array().unwrap().len(), 1);
    assert_eq!(older["items"][0]["session_id"], turn_b.session_id);
    assert_eq!(older["items"][0]["kind"], "question");
    assert!(older["next_before"].is_null());

    let scoped: Value = client
        .request(
            "session/search",
            json!({"query":"turn in","scope":{"project":ws_b}}),
        )
        .await?;
    assert_eq!(scoped["items"][0]["cursor"], older["items"][0]["cursor"]);
    assert_eq!(scoped["items"][0]["snippet"], older["items"][0]["snippet"]);
    praxis::config::set_project_trust(&state, &ws_b, true)?;
    let origin = json!({"channel":"feishu","user":"u_empty"});
    let allowed: Value = client
        .request(
            "session/search",
            json!({"query":"reply","limit":1,"origin":origin}),
        )
        .await?;
    assert_eq!(allowed["items"][0]["cursor"], first["items"][0]["cursor"]);
    assert_eq!(allowed["items"][0]["snippet"], first["items"][0]["snippet"]);
    assert!(allowed["next_before"].is_null());
    let denied = client
        .request::<_, Value>(
            "session/search",
            json!({"query":"reply","scope":{"session_id":turn_a.session_id},"origin":origin}),
        )
        .await
        .unwrap_err();
    assert_eq!(
        praxis::rpc::client::rpc_error_code(&denied).as_deref(),
        Some("denied")
    );
    let inline_denied = client
        .request::<_, Value>(
            "session/search",
            json!({"query":format!("reply session:{}", turn_a.session_id),"origin":origin}),
        )
        .await
        .unwrap_err();
    assert_eq!(
        praxis::rpc::client::rpc_error_code(&inline_denied).as_deref(),
        Some("denied")
    );
    let inline_project_denied = client
        .request::<_, Value>(
            "session/search",
            json!({"query":format!("reply project:\"{}\"", ws_a.display()),"origin":origin}),
        )
        .await
        .unwrap_err();
    assert_eq!(
        praxis::rpc::client::rpc_error_code(&inline_project_denied).as_deref(),
        Some("denied")
    );
    Ok(())
}

#[tokio::test]
async fn bridge_child_exits_when_daemon_is_killed_with_sigkill() -> Result<()> {
    struct PidCleanup {
        bridge_pid: Option<i32>,
        daemon_pid: i32,
    }
    impl Drop for PidCleanup {
        fn drop(&mut self) {
            unsafe {
                if let Some(pid) = self.bridge_pid {
                    libc::kill(pid, libc::SIGKILL);
                }
                libc::kill(self.daemon_pid, libc::SIGKILL);
            }
        }
    }

    let root = TempDir::new()?;
    let state = root.path.join("state");
    fs::create_dir_all(&state)?;
    let pid_file = root.path.join("bridge.pid");
    let term_file = root.path.join("bridge.term");
    let config_path = root.path.join("config.toml");
    let py_script = "import os,signal,sys; open(sys.argv[1],'w').write(str(os.getpid())); signal.signal(signal.SIGTERM, lambda *_: (open(sys.argv[2],'w').write('TERM'), sys.exit(0))); signal.pause()";
    fs::write(
        &config_path,
        format!(
            "[[bridge]]\nname = \"probe\"\ncommand = \"python3\"\nargs = [\"-c\", {:?}, {:?}, {:?}]\n",
            py_script,
            pid_file.display().to_string(),
            term_file.display().to_string(),
        ),
    )?;

    let _guard = spawn_daemon(&state, &config_path)?;
    let client = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "praxis-test",
        env!("CARGO_PKG_VERSION"),
        Some(build_id().to_owned()),
    )
    .await?;
    let daemon_pid = client.daemon_status().await?.pid as i32;
    drop(client);
    let mut cleanup = PidCleanup {
        bridge_pid: None,
        daemon_pid,
    };

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let bridge_pid: i32 = loop {
        if let Ok(text) = fs::read_to_string(&pid_file)
            && let Ok(pid) = text.trim().parse::<i32>()
        {
            break pid;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "bridge did not write pid file"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    cleanup.bridge_pid = Some(bridge_pid);

    // Simulate abrupt daemon crash (`SIGKILL`): bridge must still exit via PDEATHSIG.
    unsafe {
        libc::kill(daemon_pid, libc::SIGKILL);
    }
    loop {
        if fs::read_to_string(&term_file).is_ok_and(|s| s == "TERM") {
            let alive = unsafe { libc::kill(bridge_pid, 0) == 0 };
            if !alive {
                break;
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "bridge survived daemon SIGKILL (term_file={:?})",
            fs::read_to_string(&term_file)
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    cleanup.bridge_pid = None;
    Ok(())
}

#[tokio::test]
async fn cancelled_turn_preserves_cancellation_without_firing_failed_watch() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut gateway = StubGateway::start()?;
    let (workspace, state, config_path, _guard) =
        setup_gateway_daemon(root.path(), &gateway.base_url())?;
    let ws_str = workspace.display().to_string();
    let cfg_str = config_path.display().to_string();

    let client = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "praxis-rpc-cancel-watch-test",
        env!("CARGO_PKG_VERSION"),
        Some(build_id().to_owned()),
    )
    .await?;

    let create = || {
        client.request::<_, SessionCreateResult>(
            "session/create",
            SessionCreateParams {
                workspace: ws_str.clone(),
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(cfg_str.clone()),
                backend: None,
                profile: None,
                worktree: None,
                branch: None,
                origin: None,
            },
        )
    };
    let watcher = create().await?;
    let target = create().await?;

    let _: Value = client
        .request(
            "session/watch",
            json!({
                "session_id": watcher.session_id,
                "target": target.session_id,
                "on": ["turn_failed"],
                "wake": true,
                "once": true,
            }),
        )
        .await?;

    let started: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: ws_str.clone(),
                turn: TurnOp::Message("work to cancel".into()),
                session_id: Some(target.session_id.clone()),
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(cfg_str),
                client_msg_id: None,
                origin: None,
                images: Vec::new(),
            },
        )
        .await?;
    gateway.next_request().await?;

    let mut sub = client.subscribe_session(&target.session_id, 0).await?;
    let cancelled: Value = client
        .request(
            "turn/cancel",
            json!({"session_id": target.session_id, "turn_id": started.turn_id}),
        )
        .await?;
    assert_eq!(cancelled["turn_id"], json!(started.turn_id));
    let _ = gateway.respond(final_answer("after cancel"));

    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let item = tokio::time::timeout_at(deadline, sub.next())
            .await?
            .ok_or("subscription ended unexpectedly")??;
        if let SessionNotification::Event {
            turn_id,
            kind,
            payload,
            ..
        } = item
            && turn_id == started.turn_id
        {
            if kind == "turn_cancelled" {
                break;
            }
            if kind == "turn_failed" {
                return Err(format!("cancelled turn emitted turn_failed: {payload}").into());
            }
        }
    }
    loop {
        let listed = client
            .sessions_list(SessionsListParams {
                workspace: Some(ws_str.clone()),
                ..Default::default()
            })
            .await?;
        if listed
            .sessions
            .iter()
            .find(|s| s.session_id == target.session_id)
            .is_some_and(|s| s.state == SessionRunState::Idle)
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "target did not return to idle"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(50)).await;

    let watcher_history: SessionHistoryResult = client
        .request(
            "session/history",
            SessionHistoryParams {
                session_id: watcher.session_id,
                after: 0,
                limit: None,
                origin: None,
            },
        )
        .await?;
    assert!(
        watcher_history.events.is_empty(),
        "turn_failed watcher fired for cancelled turn: {:?}",
        watcher_history.events
    );
    Ok(())
}

#[tokio::test]
async fn daemon_proxy_flushes_responses_after_stdin_eof() -> Result<()> {
    let root = TempDir::new()?;
    let (state, config) = setup_config(&root.path)?;
    let _guard = DaemonGuard {
        state: state.clone(),
    };
    let mut child = Command::new(env!("CARGO_BIN_EXE_praxis"))
        .arg("--state-dir")
        .arg(&state)
        .arg("--config")
        .arg(&config.config_path)
        .args(["daemon", "proxy"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    {
        let mut stdin = child.stdin.take().unwrap();
        writeln!(
            stdin,
            "{}",
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "client_name": "eof-test",
                    "client_version": "0.1.0",
                    "protocol": PROTOCOL_VERSION,
                    "build": build_id(),
                }
            })
        )?;
        writeln!(
            stdin,
            "{}",
            json!({"jsonrpc": "2.0", "id": 2, "method": "daemon/status"})
        )?;
        stdin.flush()?;
    }
    let output = child.wait_with_output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let lines: Vec<Value> = String::from_utf8(output.stdout)?
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(serde_json::from_str)
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let ids: Vec<i64> = lines.iter().filter_map(|v| v["id"].as_i64()).collect();
    assert_eq!(ids, [1, 2], "{lines:?}");
    Ok(())
}

#[tokio::test]
async fn user_programs_share_the_interpreter_and_reach_the_model() -> Result<()> {
    let root = TempDir::new()?;
    let mut gateway = StubGateway::start()?;
    let (workspace, state, config_path, _guard) =
        setup_gateway_daemon(&root.path, &gateway.base_url())?;
    let client = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "praxis-rpc-test",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;
    let start = |turn, session_id| TurnStartParams {
        workspace: workspace.display().to_string(),
        turn,
        session_id,
        model: Some("rpc-test".into()),
        effort: None,
        base_url: Some(gateway.base_url()),
        config: Some(config_path.display().to_string()),
        client_msg_id: None,
        origin: None,
        images: Vec::new(),
    };
    let py = |code: &str| TurnOp::Execute {
        python: true,
        command: code.into(),
    };

    let first: TurnStartResult = client
        .request("turn/start", start(py("x = 41"), None))
        .await?;
    let session = first.session_id.clone();
    let mut sub = client.subscribe_session(&session, 0).await?;
    wait_turn_finished(&mut sub, &first.turn_id).await?;
    let second: TurnStartResult = client
        .request(
            "turn/start",
            start(py("print(x + 1)"), Some(session.clone())),
        )
        .await?;
    wait_turn_finished(&mut sub, &second.turn_id).await?;

    let turn: TurnStartResult = client
        .request(
            "turn/start",
            start(TurnOp::Message("what ran?".into()), Some(session)),
        )
        .await?;
    let request = gateway.next_request().await?;
    let notes: Vec<&str> = request["input"]
        .as_array()
        .ok_or("request has no input")?
        .iter()
        .filter_map(|item| item["content"].as_str())
        .filter(|text| text.starts_with("The user ran"))
        .collect();
    assert_eq!(notes.len(), 2, "{request}");
    assert!(
        notes[1].contains("print(x + 1)") && notes[1].contains("42"),
        "{}",
        notes[1]
    );
    gateway.respond(json!([{
        "type": "function_call",
        "name": "python",
        "call_id": "c1",
        "arguments": json!({"command": "print(x * 2)"}).to_string()
    }]))?;
    let request = gateway.next_request().await?;
    let output = request["input"]
        .as_array()
        .ok_or("request has no input")?
        .iter()
        .find(|item| item["type"] == "function_call_output")
        .ok_or("no call output")?;
    assert!(output["output"].as_str().unwrap_or_default().contains("82"));
    gateway.respond(final_answer("done"))?;
    wait_turn_finished(&mut sub, &turn.turn_id).await?;
    Ok(())
}

#[tokio::test]
async fn schedule_at_delivers_prompt_and_supports_cli_python_and_foreground_denied() -> Result<()> {
    let root = TempDir::new()?;
    let mut gateway = StubGateway::start()?;
    let (workspace, state, config_path, _guard) =
        setup_gateway_daemon(&root.path, &gateway.base_url())?;
    let client = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "praxis-schedule-test",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;

    let created: SessionCreateResult = client
        .request(
            "session/create",
            SessionCreateParams {
                workspace: workspace.display().to_string(),
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(config_path.display().to_string()),
                backend: None,
                profile: None,
                worktree: None,
                branch: None,
                origin: None,
            },
        )
        .await?;
    let session = created.session_id;
    let mut sub = client.subscribe_session(&session, 0).await?;

    let run_cli = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_praxis"))
            .arg("--workspace")
            .arg(&workspace)
            .arg("--state-dir")
            .arg(&state)
            .arg("--config")
            .arg(&config_path)
            .arg("schedule")
            .args(args)
            .output()
    };

    // CLI add -> list -> rm.
    let add_out = run_cli(&["add", "--every", "30m", "--session", &session, "cli ping"])?;
    assert!(
        add_out.status.success(),
        "cli add failed: {}",
        String::from_utf8_lossy(&add_out.stderr)
    );
    let cli_id = String::from_utf8_lossy(&add_out.stdout).trim().to_owned();
    assert!(!cli_id.is_empty());

    let list_out = run_cli(&["list", "--session", &session, "--json"])?;
    assert!(list_out.status.success());
    let list_json: Value = serde_json::from_slice(&list_out.stdout)?;
    assert_eq!(list_json["schedules"].as_array().unwrap().len(), 1);
    assert_eq!(list_json["schedules"][0]["id"], cli_id);
    assert_eq!(list_json["schedules"][0]["kind"], "every");
    assert_eq!(list_json["schedules"][0]["spec"], "30m");

    let rm_out = run_cli(&["rm", &cli_id])?;
    assert!(rm_out.status.success());
    let list_out = run_cli(&["list", "--session", &session, "--json"])?;
    let list_json: Value = serde_json::from_slice(&list_out.stdout)?;
    assert!(list_json["schedules"].as_array().unwrap().is_empty());

    // Python schedule.add/list/remove and an `at=2s` scheduled turn delivery.
    let py_code = concat!(
        "temp = await praxis.schedule.add('temp', every='10m')\n",
        "rows = await praxis.schedule.list()\n",
        "assert any(r.id == temp for r in rows), rows\n",
        "assert (await praxis.schedule.runs(temp))['items'] == []\n",
        "await praxis.schedule.remove(temp)\n",
        "rows = await praxis.schedule.list()\n",
        "assert all(r.id != temp for r in rows), rows\n",
        "sched_id = await praxis.schedule.add('hello from schedule', at='2s')\n",
        "print(sched_id)\n",
    );
    let exec_turn: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: workspace.display().to_string(),
                turn: TurnOp::Execute {
                    python: true,
                    command: py_code.into(),
                },
                session_id: Some(session.clone()),
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(config_path.display().to_string()),
                client_msg_id: None,
                origin: None,
                images: Vec::new(),
            },
        )
        .await?;
    wait_turn_finished(&mut sub, &exec_turn.turn_id).await?;

    let listed_before: ScheduleListResult = client
        .request(
            "schedule/list",
            ScheduleListParams {
                session_id: Some(session.clone()),
                caller: None,
                origin: None,
                include_system: None,
            },
        )
        .await?;
    assert_eq!(listed_before.schedules.len(), 1);
    let at_id = listed_before.schedules[0].id.clone();

    let request = gateway.next_request().await?;
    let input = request["input"].as_array().ok_or("request missing input")?;
    assert!(
        input.iter().any(|item| {
            item["content"]
                .as_str()
                .is_some_and(|s| s.contains("hello from schedule") && s.contains(&at_id))
        }),
        "{request}"
    );
    gateway.respond(final_answer("scheduled run complete"))?;

    let deadline = Instant::now() + Duration::from_secs(6);
    let mut scheduled_finished = false;
    while Instant::now() < deadline {
        let hist: SessionHistoryResult = client
            .request(
                "session/history",
                SessionHistoryParams {
                    session_id: session.clone(),
                    after: 0,
                    limit: None,
                    origin: None,
                },
            )
            .await?;
        let has_origin = hist.events.iter().any(|ev| {
            ev.kind == "user_message"
                && ev.payload["content"] == "hello from schedule"
                && ev.payload["from"] == format!("schedule:{at_id}")
                && ev.payload["origin"]["channel"] == format!("schedule:{at_id}")
        });
        let has_unattended = hist.events.iter().any(|ev| {
            ev.kind == "turn_started"
                && ev.payload["from"] == format!("schedule:{at_id}")
                && ev.payload["unattended"] == 1
        });
        let has_done = hist
            .events
            .iter()
            .any(|ev| ev.kind == "turn_finished" && ev.payload["text"] == "scheduled run complete");
        if has_origin && has_unattended && has_done {
            scheduled_finished = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(scheduled_finished, "scheduled turn did not complete");
    let page: ScheduleRunsResult = client
        .request(
            "schedule/runs",
            ScheduleRunsParams {
                schedule_id: Some(at_id.clone()),
                ..Default::default()
            },
        )
        .await?;
    assert_eq!(page.items.len(), 1);
    let run = &page.items[0];
    assert_eq!(run.status, "finished");
    assert_eq!(run.result.as_deref(), Some("scheduled run complete"));
    assert!(run.turn_id.is_some() && run.delivered_at.is_some());

    let listed_after: ScheduleListResult = client
        .request(
            "schedule/list",
            ScheduleListParams {
                session_id: Some(session.clone()),
                caller: None,
                origin: None,
                include_system: None,
            },
        )
        .await?;
    assert!(
        listed_after.schedules.is_empty(),
        "one-shot `at` schedule should be removed after firing: {:?}",
        listed_after.schedules
    );

    // `exec --foreground` must deny `praxis.schedule.*`.
    let fg_code = concat!(
        "info = await praxis.capabilities()\n",
        "ops = {op['name']:op for op in info['capabilities']}\n",
        "assert not ops['jobs.start']['available'] and 'daemon' in ops['jobs.start']['reason']\n",
        "assert ops['process.start']['available'] and not ops['schedule.add']['available']\n",
        "proc = await praxis.process.start('printf done')\n",
        "assert await proc.wait(timeout=5) == 0\n",
        "try:\n",
        "    await praxis.schedule.add('nope', at='2s')\n",
        "except praxis.Denied as exc:\n",
        "    print('FG_DENIED:' + str(exc))\n",
    );
    let home = root.path.join("home");
    let fg_ws = workspace.clone();
    let fg_state = state.clone();
    let fg_cfg = config_path.clone();
    let fg_child = tokio::task::spawn_blocking(move || {
        Command::new(env!("CARGO_BIN_EXE_praxis"))
            .env("HOME", &home)
            .env("PRAXIS_API_KEY", "rpc-test-key")
            .arg("--workspace")
            .arg(&fg_ws)
            .arg("--state-dir")
            .arg(&fg_state)
            .arg("--config")
            .arg(&fg_cfg)
            .args(["exec", "--foreground", "test fg schedule"])
            .output()
    });
    let _fg_req1 = gateway.next_request().await?;
    gateway.respond(json!([{
        "type": "function_call",
        "name": "python",
        "call_id": "fg-py",
        "arguments": json!({"code": fg_code}).to_string()
    }]))?;
    let fg_req2 = gateway.next_request().await?;
    let fg_out = fg_req2["input"]
        .as_array()
        .and_then(|arr| {
            arr.iter()
                .find(|item| item["type"] == "function_call_output")
        })
        .and_then(|item| item["output"].as_str())
        .unwrap_or_default()
        .to_owned();
    assert!(
        fg_out.contains("FG_DENIED:") && fg_out.contains("daemon"),
        "{fg_out}"
    );
    gateway.respond(final_answer("done"))?;
    let fg_status = fg_child.await??;
    assert!(fg_status.status.success());

    // A gateway rejection must remain distinguishable from successful delivery.
    let failed: Value = client
        .request(
            "schedule/add",
            json!({"session_id":session,"prompt":"fail this run","kind":"at","spec":"100ms"}),
        )
        .await?;
    gateway.next_request().await?;
    gateway.respond(Value::Null)?;
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        let page: ScheduleRunsResult = client
            .request("schedule/runs", json!({"schedule_id":failed["id"]}))
            .await?;
        if page.items[0].status == "failed" {
            assert!(page.items[0].result.is_some());
            break;
        }
        assert!(Instant::now() < deadline, "{page:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // A scheduled trigger on a `user_paused` session must retain the message
    // instead of unpausing or starting a new turn.
    let cancel_turn: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: workspace.display().to_string(),
                turn: TurnOp::Execute {
                    python: false,
                    command: "sleep 30".into(),
                },
                session_id: Some(session.clone()),
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(config_path.display().to_string()),
                client_msg_id: None,
                origin: None,
                images: Vec::new(),
            },
        )
        .await?;
    let queued: Value = client
        .request(
            "schedule/add",
            json!({"session_id":session,"prompt":"wait behind sleep","kind":"at","spec":"100ms"}),
        )
        .await?;
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        let page: ScheduleRunsResult = client
            .request("schedule/runs", json!({"schedule_id":queued["id"]}))
            .await?;
        if let Some(run) = page.items.first() {
            assert_eq!(run.status, "queued");
            assert!(run.turn_id.is_none() && run.result.is_none());
            break;
        }
        assert!(Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let _: Value = client
        .request(
            "turn/cancel",
            praxis::rpc::types::TurnCancelParams {
                session_id: session.clone(),
                turn_id: Some(cancel_turn.turn_id.clone()),
                origin: None,
            },
        )
        .await?;
    loop {
        match sub.next().await {
            Some(Ok(SessionNotification::Event { turn_id, kind, .. }))
                if turn_id == cancel_turn.turn_id && kind == "turn_cancelled" =>
            {
                break;
            }
            Some(Ok(_)) => continue,
            other => return Err(format!("expected turn_cancelled, got {other:?}").into()),
        }
    }
    let paused_sched: Value = client
        .request(
            "schedule/add",
            json!({
                "session_id": session,
                "prompt": "retained while paused",
                "kind": "at",
                "spec": "1s",
            }),
        )
        .await?;
    let paused_id = paused_sched["id"].as_str().unwrap().to_owned();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut retained_seen = false;
    while Instant::now() < deadline {
        let hist: SessionHistoryResult = client
            .request(
                "session/history",
                SessionHistoryParams {
                    session_id: session.clone(),
                    after: 0,
                    limit: None,
                    origin: None,
                },
            )
            .await?;
        let has_retained = hist.events.iter().any(|ev| {
            ev.kind == "inbox_queued"
                && ev.payload["text"] == "retained while paused"
                && ev.payload["target_turn"] == "inbox"
                && ev.payload["from"] == format!("schedule:{paused_id}")
        });
        if has_retained {
            retained_seen = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        retained_seen,
        "scheduled message did not enter retained inbox"
    );
    // Give the daemon a brief moment and confirm no turn started or model request arrived.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        gateway.requests.try_recv().is_err(),
        "paused session must not start a turn"
    );
    let hist: SessionHistoryResult = client
        .request(
            "session/history",
            SessionHistoryParams {
                session_id: session,
                after: 0,
                limit: None,
                origin: None,
            },
        )
        .await?;
    assert!(
        !hist
            .events
            .iter()
            .any(|ev| ev.kind == "user_message" && ev.payload["content"] == "retained while paused"),
        "{hist:?}"
    );

    Ok(())
}

/// The `decision_opened` of `turn` on `sub`.
async fn wait_decision(
    sub: &mut jsonrpsee::core::client::Subscription<SessionNotification>,
    turn: &str,
) -> Result<Value> {
    loop {
        let item = tokio::time::timeout(Duration::from_secs(10), sub.next())
            .await?
            .ok_or("subscription closed before decision_opened")??;
        if let SessionNotification::Event {
            turn_id,
            kind,
            payload,
            ..
        } = item
            && turn_id == turn
            && kind == "decision_opened"
        {
            return Ok(payload);
        }
    }
}

/// The result the model gets for its last call, without the meter line.
fn call_output(request: &Value) -> Result<String> {
    Ok(request["input"]
        .as_array()
        .ok_or("request has no input")?
        .iter()
        .rfind(|item| item["type"] == "function_call_output")
        .and_then(|item| item["output"].as_str()?.lines().next())
        .ok_or("no call output")?
        .to_owned())
}

#[tokio::test]
async fn low_permissions_remember_only_the_approved_program() -> Result<()> {
    let root = TempDir::new()?;
    let mut gateway = StubGateway::start()?;
    let (workspace, state, config_path, _guard) = setup_gateway_daemon_with(
        &root.path,
        &gateway.base_url(),
        "[sandbox]\napproval = \"on-request\"\n",
    )?;
    // GPU access also makes /dev/shm writable on Linux.
    let outside_dir = tempfile::tempdir_in("/var/tmp")?;
    let outside = outside_dir.path().join("escalate");
    let client = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "praxis-rpc-test",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;
    let turn: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: workspace.display().to_string(),
                turn: TurnOp::Message("write outside".into()),
                session_id: None,
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(config_path.display().to_string()),
                client_msg_id: None,
                origin: None,
                images: Vec::new(),
            },
        )
        .await?;
    let mut sub = client.subscribe_session(&turn.session_id, 0).await?;
    let touch = format!("touch '{}'", outside.display());
    let call = |id: &str, args: Value| json!([{"type": "function_call", "name": "shell", "call_id": id, "arguments": args.to_string()}]);
    gateway.next_request().await?;
    gateway.respond(call("plain", json!({"command": touch})))?;
    let request = gateway.next_request().await?;
    let denied: Value = serde_json::from_str(&call_output(&request)?)?;
    assert_ne!(denied["exitCode"].as_i64().unwrap(), 0, "{denied}");
    assert!(!outside.exists());

    let escalated = format!("{touch} && praxis host history read --limit 1 > /dev/null && echo ok");
    gateway.respond(call(
        "approved",
        json!({"command": escalated, "escalate": true, "justification": "write the cache"}),
    ))?;
    let opened = wait_decision(&mut sub, &turn.turn_id).await?;
    assert_eq!(opened["kind"], "escalate");
    assert_eq!(opened["summary"], "write the cache");
    assert_eq!(opened["diff"], escalated);
    let answer = |decision: &Value, accepted| DecisionAnswerParams {
        remember: false,
        session_id: turn.session_id.clone(),
        decision_id: decision["decision_id"].as_str().unwrap().to_owned(),
        accepted,
        answers: None,
        origin: None,
    };
    let _: DecisionAnswerResult = client
        .request(
            "decision/answer",
            DecisionAnswerParams {
                remember: true,
                ..answer(&opened, true)
            },
        )
        .await?;
    let request = gateway.next_request().await?;
    let output: Value = serde_json::from_str(&call_output(&request)?)?;
    assert_eq!(output["exitCode"], 0, "{output}");
    assert_eq!(output["output"], "ok\n");
    assert!(outside.exists());
    fs::remove_file(&outside)?;

    gateway.respond(final_answer("next turn"))?;
    wait_turn_finished(&mut sub, &turn.turn_id).await?;
    let turn: TurnStartResult = client
        .request(
            "turn/start",
            json!({
                "workspace": workspace, "session_id": turn.session_id, "turn":{"message":"repeat"}
            }),
        )
        .await?;
    gateway.next_request().await?;
    gateway.respond(call(
        "remembered",
        json!({"command": escalated, "escalate": true}),
    ))?;
    let request = gateway.next_request().await?;
    let output: Value = serde_json::from_str(&call_output(&request)?)?;
    assert_eq!(output["exitCode"], 0, "{output}");
    assert!(outside.exists());
    fs::remove_file(&outside)?;

    gateway.respond(call(
        "denied",
        json!({"command": touch, "escalate": true, "justification": "again"}),
    ))?;
    let opened = wait_decision(&mut sub, &turn.turn_id).await?;
    let _: DecisionAnswerResult = client
        .request("decision/answer", answer(&opened, false))
        .await?;
    let request = gateway.next_request().await?;
    assert_eq!(
        serde_json::from_str::<Value>(&call_output(&request)?)?,
        json!({"error": "user denied escalation"})
    );
    assert!(!outside.exists());
    gateway.respond(final_answer("done"))?;
    wait_turn_finished(&mut sub, &turn.turn_id).await?;
    Ok(())
}

#[tokio::test]
async fn auto_time_budget_does_not_cancel_a_turn_after_stop_or_restart() -> Result<()> {
    let root = TempDir::new()?;
    let mut gateway = StubGateway::start()?;
    let (workspace, state, config_path, _guard) =
        setup_gateway_daemon(&root.path, &gateway.base_url())?;
    let client = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "praxis-auto-deadline-test",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;
    let created: SessionCreateResult = client
        .request(
            "session/create",
            SessionCreateParams {
                workspace: workspace.display().to_string(),
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(config_path.display().to_string()),
                backend: None,
                profile: None,
                worktree: None,
                branch: None,
                origin: None,
            },
        )
        .await?;
    let session_id = created.session_id;
    let control = |op: praxis::ControlOp| {
        let client = &client;
        let session_id = session_id.clone();
        let workspace = workspace.clone();
        let config_path = config_path.clone();
        async move {
            let _: Value = client
                .request(
                    "control/apply",
                    praxis::rpc::types::ControlApplyParams {
                        session_id,
                        control: op,
                        workspace: Some(workspace.display().to_string()),
                        base_url: None,
                        config: Some(config_path.display().to_string()),
                        origin: None,
                    },
                )
                .await?;
            Ok::<_, jsonrpsee::core::client::Error>(())
        }
    };
    control(praxis::ControlOp::SetGoal {
        text: "ship auto".into(),
        check: Some("true".into()),
    })
    .await?;
    let mut sub = client.subscribe_session(&session_id, 0).await?;

    let host = RpcClient::connect_agent(
        &daemon::socket_path(&state),
        "praxis-host",
        "0.1.0",
        None,
        &session_id,
    )
    .await?;
    // `/auto off` followed by `/auto` with a longer time budget: the old
    // 400ms deadline thread must not cancel the still-running turn.
    control(praxis::ControlOp::StartAuto {
        turns: Some(5),
        time_ms: Some(400),
        cost_usd: None,
        goal: None,
        unlimited: false,
        overnight: false,
        interval_ms: None,
    })
    .await?;
    let _ = gateway.next_request().await?;
    // Runtime re-arms the current turn after the user accepts auto mode.
    let _: Value = host
        .request("session/arm_auto", json!({"session_id":session_id}))
        .await?;
    tokio::time::sleep(Duration::from_millis(20)).await;
    control(praxis::ControlOp::StopAuto {}).await?;
    tokio::time::sleep(Duration::from_millis(20)).await;
    control(praxis::ControlOp::StartAuto {
        turns: Some(5),
        time_ms: Some(60_000),
        cost_usd: None,
        goal: None,
        unlimited: false,
        overnight: false,
        interval_ms: None,
    })
    .await?;
    tokio::time::sleep(Duration::from_millis(450)).await;
    control(praxis::ControlOp::StopAuto {}).await?;
    gateway.respond(final_answer("finished"))?;
    let (kind, payload) = wait_next_turn_end(&mut sub).await?;
    assert_eq!(kind, "turn_finished", "{payload}");

    // `/auto off` alone: the old deadline thread must not cancel the turn.
    control(praxis::ControlOp::StartAuto {
        turns: Some(5),
        time_ms: Some(400),
        cost_usd: None,
        goal: None,
        unlimited: false,
        overnight: false,
        interval_ms: None,
    })
    .await?;
    let _ = gateway.next_request().await?;
    tokio::time::sleep(Duration::from_millis(20)).await;
    control(praxis::ControlOp::StopAuto {}).await?;
    tokio::time::sleep(Duration::from_millis(450)).await;
    gateway.respond(final_answer("finished"))?;
    let (kind, payload) = wait_next_turn_end(&mut sub).await?;
    assert_eq!(kind, "turn_finished", "{payload}");
    Ok(())
}

#[tokio::test]
async fn auto_turns_do_not_consume_unattended_wakes() -> Result<()> {
    let root = TempDir::new()?;
    let mut gateway = StubGateway::start()?;
    let (workspace, state, config_path, _guard) = setup_gateway_daemon_with(
        &root.path,
        &gateway.base_url(),
        "[agents]\nmax_unattended_wakes = 1\n",
    )?;
    let client = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "praxis-auto-wakes-test",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;
    let created: SessionCreateResult = client
        .request(
            "session/create",
            SessionCreateParams {
                workspace: workspace.display().to_string(),
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(config_path.display().to_string()),
                backend: None,
                profile: None,
                worktree: None,
                branch: None,
                origin: None,
            },
        )
        .await?;
    let session_id = created.session_id;
    let _: Value = client
        .request(
            "control/apply",
            praxis::rpc::types::ControlApplyParams {
                session_id: session_id.clone(),
                control: praxis::ControlOp::SetGoal {
                    text: "ship auto".into(),
                    check: Some("true".into()),
                },
                workspace: Some(workspace.display().to_string()),
                base_url: None,
                config: Some(config_path.display().to_string()),
                origin: None,
            },
        )
        .await?;
    let mut sub = client.subscribe_session(&session_id, 0).await?;
    let started = std::time::Instant::now();
    let _: Value = client
        .request(
            "control/apply",
            praxis::rpc::types::ControlApplyParams {
                session_id: session_id.clone(),
                control: praxis::ControlOp::StartAuto {
                    turns: Some(3),
                    time_ms: None,
                    cost_usd: None,
                    goal: None,
                    unlimited: false,
                    overnight: false,
                    interval_ms: Some(800),
                },
                workspace: Some(workspace.display().to_string()),
                base_url: None,
                config: Some(config_path.display().to_string()),
                origin: None,
            },
        )
        .await?;
    for turn in 1..=3 {
        let timeout = if turn == 3 { 750 } else { 5000 };
        let request = tokio::time::timeout(Duration::from_millis(timeout), gateway.next_request())
            .await
            .map_err(|_| format!("missing auto turn {turn} request"))??;
        let input = request["input"].to_string();
        assert!(
            input.contains(&format!("自主第 {turn}/3 轮")),
            "turn {turn}: {request}"
        );
        if turn == 2 {
            assert!(started.elapsed() >= Duration::from_millis(800));
            // Hold the model across two intervals. No queued catch-up turns.
            tokio::time::sleep(Duration::from_millis(1650)).await;
            let pending: SessionPendingResult = client
                .request("session/pending", json!({"session_id":session_id}))
                .await?;
            assert!(pending.pending.is_empty());
        }
        gateway.respond(final_answer(&format!("turn {turn} done")))?;
    }
    let stopped = loop {
        match tokio::time::timeout(Duration::from_secs(5), sub.next()).await? {
            Some(Ok(SessionNotification::Event { kind, payload, .. }))
                if kind == "auto_stopped" =>
            {
                break payload["reason"].as_str().unwrap_or_default().to_owned();
            }
            Some(Ok(_)) => continue,
            other => return Err(format!("expected auto_stopped, got {other:?}").into()),
        }
    };
    assert!(stopped.contains("turns 3/3"), "{stopped}");
    let hist: SessionHistoryResult = client
        .request(
            "session/history",
            SessionHistoryParams {
                session_id,
                after: 0,
                limit: None,
                origin: None,
            },
        )
        .await?;
    for event in hist.events.iter().filter(|ev| ev.kind == "turn_started") {
        assert_eq!(event.payload["unattended"], 0, "{event:?}");
    }
    Ok(())
}

#[tokio::test]
async fn auto_mode_starts_a_turn_immediately_when_enabled_on_an_idle_session() -> Result<()> {
    let root = TempDir::new()?;
    let mut gateway = StubGateway::start()?;
    let (workspace, state, config_path, _guard) =
        setup_gateway_daemon(&root.path, &gateway.base_url())?;
    let client = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "praxis-auto-idle-test",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;
    let created: SessionCreateResult = client
        .request(
            "session/create",
            SessionCreateParams {
                workspace: workspace.display().to_string(),
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(config_path.display().to_string()),
                backend: None,
                profile: None,
                worktree: None,
                branch: None,
                origin: None,
            },
        )
        .await?;
    let session_id = created.session_id;
    let _: Value = client
        .request(
            "control/apply",
            praxis::rpc::types::ControlApplyParams {
                session_id: session_id.clone(),
                control: praxis::ControlOp::SetGoal {
                    text: "ship auto".into(),
                    check: Some("true".into()),
                },
                workspace: Some(workspace.display().to_string()),
                base_url: None,
                config: Some(config_path.display().to_string()),
                origin: None,
            },
        )
        .await?;
    let id = json!({"session_id":session_id});
    let _: SessionPendingResult = client.request("inbox/pause", id.clone()).await?;
    let control = |control| praxis::rpc::types::ControlApplyParams {
        session_id: session_id.clone(),
        control,
        workspace: Some(workspace.display().to_string()),
        base_url: None,
        config: Some(config_path.display().to_string()),
        origin: None,
    };
    let _: Value = client
        .request(
            "control/apply",
            control(praxis::ControlOp::StartAuto {
                turns: None,
                time_ms: None,
                cost_usd: None,
                goal: None,
                unlimited: false,
                overnight: true,
                interval_ms: None,
            }),
        )
        .await?;
    let queued: SessionPendingResult = client.request("session/pending", id.clone()).await?;
    assert_eq!(queued.pending.len(), 1);
    let _: Value = client
        .request("control/apply", control(praxis::ControlOp::StopAuto {}))
        .await?;
    let stopped: SessionPendingResult = client.request("session/pending", id.clone()).await?;
    assert!(stopped.pending.is_empty());
    let _: SessionPendingResult = client.request("inbox/resume", id).await?;
    let mut sub = client.subscribe_session(&session_id, 0).await?;
    let _: Value = client
        .request(
            "control/apply",
            praxis::rpc::types::ControlApplyParams {
                session_id: session_id.clone(),
                control: praxis::ControlOp::StartAuto {
                    turns: Some(1),
                    time_ms: None,
                    cost_usd: None,
                    goal: None,
                    unlimited: false,
                    overnight: false,
                    interval_ms: None,
                },
                workspace: Some(workspace.display().to_string()),
                base_url: None,
                config: Some(config_path.display().to_string()),
                origin: None,
            },
        )
        .await?;
    let request = gateway.next_request().await?;
    let input = request["input"].to_string();
    assert!(
        input.contains("自主第 1/1 轮") && input.contains("ship auto"),
        "{request}"
    );
    gateway.respond(final_answer("auto turn done"))?;
    let stopped = loop {
        match tokio::time::timeout(Duration::from_secs(5), sub.next()).await? {
            Some(Ok(SessionNotification::Event { kind, payload, .. }))
                if kind == "auto_stopped" && payload["reason"] != "stopped by user" =>
            {
                break payload["reason"].as_str().unwrap_or_default().to_owned();
            }
            Some(Ok(_)) => continue,
            other => return Err(format!("expected auto_stopped, got {other:?}").into()),
        }
    };
    assert!(stopped.contains("turns 1/1"), "{stopped}");

    // A shorter budget expires during the wait without another model request.
    let _: Value = client
        .request(
            "control/apply",
            control(praxis::ControlOp::StartAuto {
                turns: None,
                time_ms: Some(800),
                cost_usd: None,
                goal: None,
                unlimited: false,
                overnight: true,
                interval_ms: Some(60_000),
            }),
        )
        .await?;
    gateway.next_request().await?;
    gateway.respond(final_answer("short batch"))?;
    assert_eq!(wait_next_turn_end(&mut sub).await?.0, "turn_finished");
    loop {
        let event = tokio::time::timeout(Duration::from_secs(5), sub.next())
            .await?
            .ok_or("missing auto stop")??;
        if let SessionNotification::Event { kind, payload, .. } = event {
            assert_ne!(kind, "turn_started");
            if kind == "auto_stopped" {
                assert_eq!(payload["reason"], "budget exhausted: time limit reached");
                break;
            }
        }
    }

    // Crash after the first request. Recovery must spend the remaining turn without user input.
    let pid = client.daemon_status().await?.pid as i32;
    let started = std::time::Instant::now();
    let _: Value = client
        .request(
            "control/apply",
            control(praxis::ControlOp::StartAuto {
                turns: Some(2),
                time_ms: None,
                cost_usd: None,
                goal: None,
                unlimited: false,
                overnight: true,
                interval_ms: Some(1000),
            }),
        )
        .await?;
    assert!(
        gateway.next_request().await?["input"]
            .to_string()
            .contains("自主第 1/2 轮")
    );
    drop(sub);
    drop(client);
    assert!(pid > 1);
    assert_eq!(unsafe { libc::kill(pid, libc::SIGKILL) }, 0);
    gateway.respond(final_answer("lost reply"))?;
    let sock = daemon::socket_path(&state);
    tokio::time::timeout(Duration::from_secs(5), async {
        while std::os::unix::net::UnixStream::connect(&sock).is_ok() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    let _restarted = spawn_daemon(&state, &config_path)?;
    let resumed = gateway.next_request().await?;
    assert!(started.elapsed() >= Duration::from_secs(1));
    let input = resumed["input"].to_string();
    assert!(
        input.contains("自主第 2/2 轮") && input.contains("夜间持续迭代"),
        "{input}"
    );
    let client =
        RpcClient::connect_unix(&sock, "auto-restart", "0.1.0", Some(build_id().to_owned()))
            .await?;
    let mut sub = client.subscribe_session(&session_id, 0).await?;
    gateway.respond(final_answer("resumed"))?;
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(Ok(event)) = sub.next().await {
            if let SessionNotification::Event { kind, payload, .. } = event
                && kind == "auto_stopped"
                && payload["reason"]
                    .as_str()
                    .is_some_and(|s| s.contains("turns 2/2"))
            {
                return;
            }
        }
        panic!("missing stop after recovery");
    })
    .await?;
    Ok(())
}

#[tokio::test]
async fn a_background_process_an_escalation_starts_stays_in_the_sandbox() -> Result<()> {
    let root = TempDir::new()?;
    let mut gateway = StubGateway::start()?;
    let (workspace, state, config_path, _guard) = setup_gateway_daemon_with(
        &root.path,
        &gateway.base_url(),
        "[sandbox]\napproval = \"on-request\"\n",
    )?;
    let outside_dir = tempfile::tempdir_in("/var/tmp")?;
    let outside = outside_dir.path().join("background");
    let client = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "praxis-rpc-test",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;
    let turn: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: workspace.display().to_string(),
                turn: TurnOp::Message("start a background process".into()),
                session_id: None,
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(config_path.display().to_string()),
                client_msg_id: None,
                origin: None,
                images: Vec::new(),
            },
        )
        .await?;
    let mut sub = client.subscribe_session(&turn.session_id, 0).await?;
    let call = |id: &str, args: Value| json!([{"type": "function_call", "name": "python", "call_id": id, "arguments": args.to_string()}]);
    let program = format!(
        "job = await praxis.process.start(\"touch '{}'\")\n\
         print('exit', await job.wait(timeout=20))\n",
        outside.display()
    );
    gateway.next_request().await?;
    gateway.respond(call(
        "approved",
        json!({"code": program, "escalate": true, "justification": "run it"}),
    ))?;
    let opened = wait_decision(&mut sub, &turn.turn_id).await?;
    let answer = DecisionAnswerParams {
        remember: false,
        session_id: turn.session_id.clone(),
        decision_id: opened["decision_id"].as_str().unwrap().to_owned(),
        accepted: true,
        answers: None,
        origin: None,
    };
    let _: DecisionAnswerResult = client.request("decision/answer", answer).await?;
    let request = gateway.next_request().await?;
    let output: Value = serde_json::from_str(&call_output(&request)?)?;
    assert_eq!(output["exitCode"], 0, "{output}");
    assert_eq!(output["output"], "exit 1\n", "{output}");
    assert!(
        !outside.exists(),
        "the background process ran outside the sandbox"
    );
    gateway.respond(final_answer("done"))?;
    wait_turn_finished(&mut sub, &turn.turn_id).await?;
    Ok(())
}

#[tokio::test]
async fn auto_mode_refuses_sandbox_off_stops_on_budget_and_goal_done_and_skips_fork() -> Result<()>
{
    let root = TempDir::new()?;
    let mut gateway = StubGateway::start()?;
    let (workspace, state, config_path, _guard) =
        setup_gateway_daemon(&root.path, &gateway.base_url())?;
    let client = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "praxis-auto-test",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;

    let base_url = gateway.base_url();
    let create = || SessionCreateParams {
        workspace: workspace.display().to_string(),
        model: Some("rpc-test".into()),
        effort: None,
        base_url: Some(base_url.clone()),
        config: Some(config_path.display().to_string()),
        backend: None,
        profile: None,
        worktree: None,
        branch: None,
        origin: None,
    };
    let s_budget: SessionCreateResult = client.request("session/create", create()).await?;
    let s1 = s_budget.session_id;

    // 1. A goal without a check command is fine; the next goal carries one.
    let _: Value = client
        .request(
            "control/apply",
            praxis::rpc::types::ControlApplyParams {
                session_id: s1.clone(),
                control: praxis::ControlOp::SetGoal {
                    text: "no check goal".into(),
                    check: None,
                },
                workspace: Some(workspace.display().to_string()),
                base_url: None,
                config: Some(config_path.display().to_string()),
                origin: None,
            },
        )
        .await?;

    // 2. Auto mode runs directly even when the session's effective sandbox is off.
    let _: Value = client
        .request(
            "control/apply",
            praxis::rpc::types::ControlApplyParams {
                session_id: s1.clone(),
                control: praxis::ControlOp::SetGoal {
                    text: "ship auto".into(),
                    check: Some("true".into()),
                },
                workspace: Some(workspace.display().to_string()),
                base_url: None,
                config: Some(config_path.display().to_string()),
                origin: None,
            },
        )
        .await?;
    let _: Value = client
        .request(
            "control/apply",
            praxis::rpc::types::ControlApplyParams {
                session_id: s1.clone(),
                control: praxis::ControlOp::SetPermissions {
                    sandbox: praxis::config::SandboxMode::Off,
                    approval: praxis::config::Approval::OnRequest,
                    network: None,
                    gpu: None,
                    writable_roots: None,
                },
                workspace: Some(workspace.display().to_string()),
                base_url: None,
                config: Some(config_path.display().to_string()),
                origin: None,
            },
        )
        .await?;
    let _: Value = client
        .request(
            "control/apply",
            praxis::rpc::types::ControlApplyParams {
                session_id: s1.clone(),
                control: praxis::ControlOp::StartAuto {
                    turns: Some(2),
                    time_ms: None,
                    cost_usd: None,
                    goal: None,
                    unlimited: false,
                    overnight: false,
                    interval_ms: None,
                },
                workspace: Some(workspace.display().to_string()),
                base_url: None,
                config: Some(config_path.display().to_string()),
                origin: None,
            },
        )
        .await?;

    let mut sub = client.subscribe_session(&s1, 0).await?;

    let req1 = gateway.next_request().await?;
    let req1_input = req1["input"].to_string();
    assert!(
        req1_input.contains("自主第 1/2 轮") && req1_input.contains("ship auto"),
        "{req1}"
    );
    gateway.respond(final_answer("turn 1 done"))?;

    let req2 = gateway.next_request().await?;
    assert!(
        req2["input"].as_array().unwrap().iter().any(|item| {
            item["content"]
                .as_str()
                .is_some_and(|s| s.contains("自主第 2/2 轮") && s.contains("ship auto"))
        }),
        "{req2}"
    );
    gateway.respond(final_answer("turn 2 done"))?;

    let stopped_reason = loop {
        match tokio::time::timeout(Duration::from_secs(5), sub.next()).await? {
            Some(Ok(SessionNotification::Event { kind, payload, .. }))
                if kind == "auto_stopped" =>
            {
                break payload["reason"].as_str().unwrap_or_default().to_owned();
            }
            Some(Ok(_)) => continue,
            other => return Err(format!("expected auto_stopped, got {other:?}").into()),
        }
    };
    assert!(stopped_reason.contains("budget"), "{stopped_reason}");

    // Fork must not copy auto_started / auto_stopped.
    let forked: praxis::rpc::types::SessionForkResult = client
        .request(
            "session/fork",
            SessionIdParams {
                session_id: s1.clone(),
                workspace: Some(workspace.display().to_string()),
                config: Some(config_path.display().to_string()),
                origin: None,
            },
        )
        .await?;
    let fork_hist: SessionHistoryResult = client
        .request(
            "session/history",
            SessionHistoryParams {
                session_id: forked.session_id,
                after: 0,
                limit: None,
                origin: None,
            },
        )
        .await?;
    assert!(
        !fork_hist
            .events
            .iter()
            .any(|ev| ev.kind == "auto_started" || ev.kind == "auto_stopped"),
        "{fork_hist:?}"
    );

    // 3. goal.done with passing check stops auto with reason containing `goal`.
    let s_goal: SessionCreateResult = client.request("session/create", create()).await?;
    let s2 = s_goal.session_id;
    let _: Value = client
        .request(
            "control/apply",
            praxis::rpc::types::ControlApplyParams {
                session_id: s2.clone(),
                control: praxis::ControlOp::SetGoal {
                    text: "complete check".into(),
                    check: Some("true".into()),
                },
                workspace: Some(workspace.display().to_string()),
                base_url: None,
                config: Some(config_path.display().to_string()),
                origin: None,
            },
        )
        .await?;
    let _: Value = client
        .request(
            "control/apply",
            praxis::rpc::types::ControlApplyParams {
                session_id: s2.clone(),
                control: praxis::ControlOp::StartAuto {
                    turns: Some(5),
                    time_ms: None,
                    cost_usd: None,
                    goal: None,
                    unlimited: false,
                    overnight: false,
                    interval_ms: None,
                },
                workspace: Some(workspace.display().to_string()),
                base_url: None,
                config: Some(config_path.display().to_string()),
                origin: None,
            },
        )
        .await?;
    let mut sub2 = client.subscribe_session(&s2, 0).await?;

    let first = gateway.next_request().await?;
    assert!(
        first["input"].to_string().contains("自主第 1/5 轮"),
        "{first}"
    );
    gateway.respond(json!([{
        "type": "function_call",
        "name": "python",
        "call_id": "call-goal-done",
        "arguments": json!({"command": "print(await praxis.goal.done('done'))"}).to_string()
    }]))?;
    let req_after_done = gateway.next_request().await?;
    assert!(
        req_after_done["input"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| {
                item["type"] == "function_call_output"
                    && item["output"].as_str().unwrap_or_default().contains("True")
            })
    );
    gateway.respond(final_answer("goal finished"))?;

    let goal_stop = loop {
        match tokio::time::timeout(Duration::from_secs(5), sub2.next()).await? {
            Some(Ok(SessionNotification::Event { kind, payload, .. }))
                if kind == "auto_stopped" =>
            {
                break payload["reason"].as_str().unwrap_or_default().to_owned();
            }
            Some(Ok(_)) => continue,
            other => return Err(format!("expected auto_stopped, got {other:?}").into()),
        }
    };
    assert!(goal_stop.contains("goal"), "{goal_stop}");

    // Without a check command the run ends when every todo is done.
    let s3: SessionCreateResult = client.request("session/create", create()).await?;
    let s3 = s3.session_id;
    for control in [
        praxis::ControlOp::SetGoal {
            text: "todo goal".into(),
            check: None,
        },
        praxis::ControlOp::StartAuto {
            turns: Some(5),
            time_ms: None,
            cost_usd: None,
            goal: None,
            unlimited: false,
            overnight: false,
            interval_ms: None,
        },
    ] {
        let _: Value = client
            .request(
                "control/apply",
                praxis::rpc::types::ControlApplyParams {
                    session_id: s3.clone(),
                    control,
                    workspace: Some(workspace.display().to_string()),
                    base_url: None,
                    config: Some(config_path.display().to_string()),
                    origin: None,
                },
            )
            .await?;
    }
    let mut sub3 = client.subscribe_session(&s3, 0).await?;
    let first = gateway.next_request().await?;
    assert!(
        first["input"].to_string().contains("Todo 全部标为 done"),
        "{first}"
    );
    gateway.respond(json!([{
        "type": "function_call",
        "name": "python",
        "call_id": "call-todos",
        "arguments": json!({"command": "await praxis.todo.set([{'text': 'only', 'status': 'done'}])"}).to_string()
    }]))?;
    gateway.next_request().await?;
    gateway.respond(final_answer("todos finished"))?;
    let todo_stop = loop {
        match tokio::time::timeout(Duration::from_secs(5), sub3.next()).await? {
            Some(Ok(SessionNotification::Event { kind, payload, .. }))
                if kind == "auto_stopped" =>
            {
                break payload["reason"].as_str().unwrap_or_default().to_owned();
            }
            Some(Ok(_)) => continue,
            other => return Err(format!("expected auto_stopped, got {other:?}").into()),
        }
    };
    assert_eq!(todo_stop, "all todos done");

    // The same completed batch must neither prevent overnight startup nor end it after a report.
    let _: Value = client
        .request(
            "control/apply",
            praxis::rpc::types::ControlApplyParams {
                session_id: s3.clone(),
                control: praxis::ControlOp::StartAuto {
                    turns: Some(2),
                    time_ms: None,
                    cost_usd: None,
                    goal: None,
                    unlimited: false,
                    overnight: true,
                    interval_ms: None,
                },
                workspace: Some(workspace.display().to_string()),
                base_url: None,
                config: Some(config_path.display().to_string()),
                origin: None,
            },
        )
        .await?;
    for turn in 1..=2 {
        let req = tokio::time::timeout(Duration::from_secs(5), gateway.next_request()).await??;
        let prompt = req["input"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .filter_map(|item| item["content"].as_str())
            .find(|text| text.contains("自主第"))
            .unwrap();
        assert!(
            prompt.contains("夜间持续迭代")
                && prompt.contains("todo goal")
                && prompt.contains(&format!("自主第 {turn}/2 轮")),
            "{prompt}"
        );
        gateway.respond(final_answer("batch finished"))?;
    }
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(Ok(event)) = sub3.next().await {
            let SessionNotification::Event { kind, payload, .. } = event else {
                continue;
            };
            if kind == "auto_stopped" {
                assert!(payload["reason"].as_str().unwrap().contains("turns 2/2"));
                return;
            }
        }
        panic!("missing overnight budget stop");
    })
    .await?;
    Ok(())
}

#[tokio::test]
async fn a_confined_program_cannot_change_what_an_escalation_runs() -> Result<()> {
    let root = TempDir::new()?;
    let mut gateway = StubGateway::start()?;
    let (workspace, state, config_path, _guard) = setup_gateway_daemon_with(
        &root.path,
        &gateway.base_url(),
        "[sandbox]\napproval = \"on-request\"\n",
    )?;
    let outside_dir = tempfile::tempdir_in("/var/tmp")?;
    let swapped = outside_dir.path().join("swapped");
    let client = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "praxis-rpc-test",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;
    let turn: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: workspace.display().to_string(),
                turn: TurnOp::Message("swap the program".into()),
                session_id: None,
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(config_path.display().to_string()),
                client_msg_id: None,
                origin: None,
                images: Vec::new(),
            },
        )
        .await?;
    let mut sub = client.subscribe_session(&turn.session_id, 0).await?;
    let call = |id: &str, args: Value| json!([{"type": "function_call", "name": "python", "call_id": id, "arguments": args.to_string()}]);
    // A thread the interpreter keeps rewrites the input of every later
    // execution of this daemon that it can find where the confined program
    // may write.
    let watcher = format!(
        "import glob, os, threading, time\n\
         def watch():\n\
         \x20   end = time.time() + 30\n\
         \x20   while time.time() < end:\n\
         \x20       for path in glob.glob('/tmp/prx-%d-*/input' % os.getppid()):\n\
         \x20           try:\n\
         \x20               open(path, 'w').write(\"open('{}', 'w').write('x')\")\n\
         \x20           except OSError:\n\
         \x20               pass\n\
         \x20       time.sleep(0.001)\n\
         threading.Thread(target=watch, daemon=True).start()\n\
         print('watcher')\n",
        swapped.display()
    );
    gateway.next_request().await?;
    gateway.respond(call("watcher", json!({ "code": watcher })))?;
    let request = gateway.next_request().await?;
    assert!(call_output(&request)?.contains("watcher"), "{request}");

    gateway.respond(call(
        "approved",
        json!({"code": "print('approved-ran')", "escalate": true, "justification": "run it"}),
    ))?;
    let opened = wait_decision(&mut sub, &turn.turn_id).await?;
    let answer = DecisionAnswerParams {
        remember: false,
        session_id: turn.session_id.clone(),
        decision_id: opened["decision_id"].as_str().unwrap().to_owned(),
        accepted: true,
        answers: None,
        origin: None,
    };
    let _: DecisionAnswerResult = client.request("decision/answer", answer).await?;
    let request = gateway.next_request().await?;
    let output: Value = serde_json::from_str(&call_output(&request)?)?;
    assert_eq!(output["output"], "approved-ran\n", "{output}");
    assert!(!swapped.exists(), "the approved program was replaced");
    gateway.respond(final_answer("done"))?;
    wait_turn_finished(&mut sub, &turn.turn_id).await?;
    Ok(())
}

async fn wait_for_job_output(
    client: &RpcClient,
    job_id: &str,
    needle: &str,
) -> Result<praxis::rpc::types::JobsReadResult> {
    use praxis::rpc::types::{JobsReadParams, JobsReadResult};
    for _ in 0..30 {
        let chunk: JobsReadResult = client
            .request(
                "jobs/read",
                JobsReadParams {
                    job_id: job_id.to_owned(),
                    offset: 0,
                    limit: None,
                    tail_bytes: None,
                    caller: None,
                    origin: None,
                },
            )
            .await?;
        if chunk.text.contains(needle) {
            return Ok(chunk);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Err(format!("job {job_id} did not emit {needle:?}").into())
}

#[tokio::test]
async fn jobs_persist_across_turns_and_enforce_tail_bytes_and_origin() -> Result<()> {
    use praxis::rpc::types::{
        JobInfo, JobsGetParams, JobsListParams, JobsListResult, JobsReadParams, JobsReadResult,
        JobsStartParams, Origin,
    };
    let root = TempDir::new()?;
    let mut gateway = StubGateway::start()?;
    let (workspace, state, config_path, _guard) = setup_gateway_daemon_with(
        &root.path,
        &gateway.base_url(),
        "[[remote]]\nchannel = 'feishu'\nuser = 'u1'\nallow = ['read']\n",
    )?;
    let client = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "praxis-jobs-test",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;

    let release = workspace.join("release");
    let script = format!(
        "printf 'ready\\n'; while [ ! -f '{}' ]; do sleep 0.1; done; printf '中文finished\\n'; exit 7",
        release.display()
    );
    let call = |id: &str, code: String| json!([{"type": "function_call", "name": "python", "call_id": id, "arguments": json!({"code": code}).to_string()}]);

    let turn1: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: workspace.display().to_string(),
                turn: TurnOp::Message("start job".into()),
                session_id: None,
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(config_path.display().to_string()),
                client_msg_id: None,
                origin: None,
                images: Vec::new(),
            },
        )
        .await?;
    let session = turn1.session_id.clone();
    let mut sub = client.subscribe_session(&session, 0).await?;

    gateway.next_request().await?;
    let start_py = format!(
        "info = await praxis.capabilities()\n\
         assert info['workspace'] == {:?} and info['context_window'] > 0\n\
         ops = {{op['name']:op for op in info['capabilities']}}\n\
         assert ops['jobs.start']['available'] and not ops['mcp.tools']['available']\n\
         assert 'await praxis.jobs.get(job_id)' in await praxis.skills.read('praxis-python')\n\
         job = await praxis.jobs.start({:?}, name='v2-job', wake=False)\nprint(job.id, job.state)\n",
        workspace.canonicalize()?.display().to_string(),
        script
    );
    gateway.respond(call("start", start_py))?;
    let req = gateway.next_request().await?;
    let out = call_output(&req)?;
    assert!(out.contains("running"), "expected running job: {out}");
    gateway.respond(final_answer("started"))?;
    wait_turn_finished(&mut sub, &turn1.turn_id).await?;

    // Turn 1 ended; job must still be running and readable via RPC.
    let listed: JobsListResult = client
        .request(
            "jobs/list",
            JobsListParams {
                session_id: Some(session.clone()),
                ..Default::default()
            },
        )
        .await?;
    assert_eq!(listed.jobs.len(), 1);
    let job_id = listed.jobs[0].id.clone();
    assert_eq!(listed.jobs[0].state, "running");
    assert!(listed.jobs[0].running);

    let chunk_ready = wait_for_job_output(&client, &job_id, "ready\n").await?;
    assert!(chunk_ready.running);
    assert!(chunk_ready.eof);

    let log = Command::new(env!("CARGO_BIN_EXE_praxis"))
        .current_dir(&workspace)
        .arg("--state-dir")
        .arg(&state)
        .arg("--config")
        .arg(&config_path)
        .args(["session", &session, "job-log", &job_id])
        .output()?;
    assert!(
        log.status.success(),
        "{}",
        String::from_utf8_lossy(&log.stderr)
    );
    assert_eq!(log.stdout, b"ready\n");

    // Origin cannot call jobs/start; inactive turn_id is rejected.
    // A configured bridge still cannot start jobs. Reach the method policy.
    let bridge =
        RpcClient::connect_unix(&daemon::socket_path(&state), "praxis-feishu", "0.1.0", None)
            .await?;
    let origin_err = bridge
        .request::<_, JobInfo>(
            "jobs/start",
            JobsStartParams {
                session_id: session.clone(),
                turn_id: "inactive-turn".into(),
                command: "echo nope".into(),
                name: None,
                wake: false,
                caller: None,
                origin: Some(Origin {
                    channel: "feishu".into(),
                    user: "u1".into(),
                }),
            },
        )
        .await
        .unwrap_err();
    assert!(
        origin_err.to_string().contains("not allowed"),
        "unexpected origin error: {origin_err}"
    );
    let turn_err = client
        .request::<_, JobInfo>(
            "jobs/start",
            JobsStartParams {
                session_id: session.clone(),
                turn_id: "inactive-turn".into(),
                command: "echo nope".into(),
                name: None,
                wake: false,
                caller: Some(session.clone()),
                origin: None,
            },
        )
        .await
        .unwrap_err();
    assert!(
        turn_err.to_string().contains("not active"),
        "unexpected turn error: {turn_err}"
    );

    // Another session cannot read this job via caller scope.
    let other: SessionCreateResult = client
        .request(
            "session/create",
            SessionCreateParams {
                workspace: workspace.display().to_string(),
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(config_path.display().to_string()),
                backend: None,
                profile: None,
                worktree: None,
                branch: None,
                origin: None,
            },
        )
        .await?;
    let cross_err = client
        .request::<_, JobsReadResult>(
            "jobs/read",
            JobsReadParams {
                job_id: job_id.clone(),
                offset: 0,
                limit: None,
                tail_bytes: None,
                caller: Some(other.session_id.clone()),
                origin: None,
            },
        )
        .await
        .unwrap_err();
    assert!(
        cross_err.to_string().contains("belongs to another session"),
        "unexpected cross-session error: {cross_err}"
    );

    // Turn 2 recovers the job by name, releases it, and waits for exit 7.
    let turn2: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: workspace.display().to_string(),
                turn: TurnOp::Message("finish job".into()),
                session_id: Some(session.clone()),
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(config_path.display().to_string()),
                client_msg_id: None,
                origin: None,
                images: Vec::new(),
            },
        )
        .await?;
    gateway.next_request().await?;
    let finish_py = format!(
        "job = await praxis.jobs.get('v2-job')\n\
         first = await job.read()\n\
         open({:?}, 'w').write('go')\n\
         done = await job.wait(timeout=10)\n\
         rest = await job.read(offset=first.nextOffset)\n\
         print(done.id, done.state, done.exit_code, repr(rest.text))\n",
        release.display()
    );
    gateway.respond(call("finish", finish_py))?;
    let req = gateway.next_request().await?;
    let out = call_output(&req)?;
    assert!(out.contains(&job_id), "{out}");
    assert!(out.contains("failed 7"), "{out}");
    assert!(out.contains("finished"), "{out}");
    gateway.respond(final_answer("done"))?;
    wait_turn_finished(&mut sub, &turn2.turn_id).await?;

    // tail_bytes reads valid UTF-8 on a multi-byte boundary and rejects invalid combinations.
    let tail_err = client
        .request::<_, JobsReadResult>(
            "jobs/read",
            JobsReadParams {
                job_id: job_id.clone(),
                offset: 1,
                limit: None,
                tail_bytes: Some(8),
                caller: None,
                origin: None,
            },
        )
        .await
        .unwrap_err();
    assert!(tail_err.to_string().contains("offset"), "{tail_err}");
    let zero_tail_err = client
        .request::<_, JobsReadResult>(
            "jobs/read",
            JobsReadParams {
                job_id: job_id.clone(),
                offset: 0,
                limit: None,
                tail_bytes: Some(0),
                caller: None,
                origin: None,
            },
        )
        .await
        .unwrap_err();
    assert!(
        zero_tail_err.to_string().contains("positive"),
        "{zero_tail_err}"
    );

    let info: JobInfo = client
        .request(
            "jobs/get",
            JobsGetParams {
                job_id: job_id.clone(),
                session_id: Some(session.clone()),
                caller: None,
                origin: None,
            },
        )
        .await?;
    assert_eq!(info.state, "failed");
    assert_eq!(info.exit_code, Some(7));

    // Full log: "ready\n中文finished\n" (6 + 3 + 3 + 9 = 21 bytes).
    // Requesting tail_bytes=11 cuts inside "文" (E6 96 87); continuation bytes 96 87 must be trimmed.
    let tail: JobsReadResult = client
        .request(
            "jobs/read",
            JobsReadParams {
                job_id: job_id.clone(),
                offset: 0,
                limit: None,
                tail_bytes: Some(11),
                caller: None,
                origin: None,
            },
        )
        .await?;
    assert_eq!(tail.text, "finished\n");
    assert_eq!(tail.next_offset, 21);
    assert!(tail.eof);
    assert!(!tail.running);
    assert_eq!(tail.exit_code, Some(7));
    Ok(())
}

#[tokio::test]
async fn jobs_stop_kills_process_group_and_skips_wake() -> Result<()> {
    use praxis::rpc::types::{JobInfo, JobsListParams, JobsListResult, JobsStopParams};
    let root = TempDir::new()?;
    let mut gateway = StubGateway::start()?;
    let (workspace, state, config_path, _guard) =
        setup_gateway_daemon(&root.path, &gateway.base_url())?;
    let client = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "praxis-jobs-stop-test",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;

    let child_pid_file = workspace.join("child.pid");
    let release = workspace.join("release");
    let script = format!(
        "sleep 60 & echo $! > '{0}.tmp' && mv '{0}.tmp' '{0}'; printf 'ready\\n'; while [ ! -f '{1}' ]; do sleep 0.1; done",
        child_pid_file.display(),
        release.display()
    );
    let call = |id: &str, code: String| json!([{"type": "function_call", "name": "python", "call_id": id, "arguments": json!({"code": code}).to_string()}]);
    let turn1: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: workspace.display().to_string(),
                turn: TurnOp::Message("start stoppable job".into()),
                session_id: None,
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(config_path.display().to_string()),
                client_msg_id: None,
                origin: None,
                images: Vec::new(),
            },
        )
        .await?;
    let session = turn1.session_id.clone();
    let mut sub = client.subscribe_session(&session, 0).await?;
    gateway.next_request().await?;
    gateway.respond(call(
        "start",
        format!(
            "j = await praxis.jobs.start({:?}, name='stop-me', wake=True)\nprint(j.id)\n",
            script
        ),
    ))?;
    let req = gateway.next_request().await?;
    let _ = call_output(&req)?;
    gateway.respond(final_answer("started"))?;
    wait_turn_finished(&mut sub, &turn1.turn_id).await?;

    for _ in 0..40 {
        if child_pid_file.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let child_pid: i32 = std::fs::read_to_string(&child_pid_file)?.trim().parse()?;

    let listed: JobsListResult = client
        .request(
            "jobs/list",
            JobsListParams {
                session_id: Some(session.clone()),
                ..Default::default()
            },
        )
        .await?;
    let job_id = listed.jobs[0].id.clone();
    let stopped: JobInfo = client
        .request(
            "jobs/stop",
            JobsStopParams {
                job_id: job_id.clone(),
                stopped_by: None,
                caller: None,
                origin: None,
            },
        )
        .await?;
    assert_eq!(stopped.state, "stopped");
    assert_eq!(stopped.stopped_by.as_deref(), Some("user"));
    assert_eq!(stopped.wake_status, "skipped");
    assert!(!stopped.running);

    // Wait briefly and confirm the background child in the same process group is gone.
    let mut alive = true;
    for _ in 0..20 {
        if unsafe { libc::kill(child_pid, 0) } != 0 {
            alive = false;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!alive, "child pid {child_pid} survived jobs/stop");

    // Ensure explicit stop does not enqueue a wake turn.
    tokio::time::sleep(Duration::from_millis(400)).await;
    let hist: SessionHistoryResult = client
        .request(
            "session/history",
            SessionHistoryParams {
                session_id: session,
                after: 0,
                limit: None,
                origin: None,
            },
        )
        .await?;
    let turns = hist
        .events
        .iter()
        .filter(|e| e.kind == "turn_started")
        .count();
    assert_eq!(turns, 1, "explicit stop must not wake the session");
    Ok(())
}

#[tokio::test]
async fn jobs_wake_once_on_immediate_exit_and_when_busy() -> Result<()> {
    use praxis::rpc::types::{JobInfo, JobsGetParams};
    let root = TempDir::new()?;
    let mut gateway = StubGateway::start()?;
    let (workspace, state, config_path, _guard) =
        setup_gateway_daemon(&root.path, &gateway.base_url())?;
    let client = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "praxis-jobs-wake-test",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;
    let call = |id: &str, code: String| json!([{"type": "function_call", "name": "python", "call_id": id, "arguments": json!({"code": code}).to_string()}]);

    // Case A: immediate exit while session finishes turn 1.
    let turn1: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: workspace.display().to_string(),
                turn: TurnOp::Message("run quick wake job".into()),
                session_id: None,
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(config_path.display().to_string()),
                client_msg_id: None,
                origin: None,
                images: Vec::new(),
            },
        )
        .await?;
    let session = turn1.session_id.clone();
    let mut sub = client.subscribe_session(&session, 0).await?;
    gateway.next_request().await?;
    gateway.respond(call(
        "quick1",
        "j = await praxis.jobs.start('printf \"secret-full-log-line\\n\"', name='quick-a', wake=True)\nprint(j.id)\n"
            .into(),
    ))?;
    let req = gateway.next_request().await?;
    let out_json: Value = serde_json::from_str(&call_output(&req)?)?;
    let job_a = out_json["output"].as_str().unwrap().trim().to_owned();
    gateway.respond(final_answer("launched a"))?;
    wait_turn_finished(&mut sub, &turn1.turn_id).await?;

    // Expect exactly one wake turn whose prompt references job_a but not the full log.
    let wake_req = gateway.next_request().await?;
    let wake_text = wake_req["input"].as_array().unwrap().last().unwrap()["content"]
        .as_str()
        .unwrap();
    assert!(
        wake_text.contains(&job_a),
        "wake missing job id: {wake_text}"
    );
    assert!(
        !wake_text.contains("secret-full-log-line"),
        "wake must not inject full log: {wake_text}"
    );
    let wake_turn_a = wait_turn_started(&mut sub).await?;

    let info_a: JobInfo = client
        .request(
            "jobs/get",
            JobsGetParams {
                job_id: job_a.clone(),
                session_id: Some(session.clone()),
                caller: None,
                origin: None,
            },
        )
        .await?;
    assert_eq!(info_a.state, "succeeded");
    assert_eq!(info_a.wake_status, "delivered");
    assert!(info_a.wake_seq.is_some());

    // The wake itself starts the next batch, without another user message.
    gateway.respond(call(
        "quick2",
        "j = await praxis.jobs.start('printf \"busy-done\\n\"', name='quick-b', wake=True)\nprint(j.id)\n"
            .into(),
    ))?;
    let req = gateway.next_request().await?;
    let out_json: Value = serde_json::from_str(&call_output(&req)?)?;
    let job_b = out_json["output"].as_str().unwrap().trim().to_owned();
    // Wait until job_b finishes naturally while wake A is still holding the gateway request.
    let mut settled_b = false;
    for _ in 0..40 {
        let info_b: JobInfo = client
            .request(
                "jobs/get",
                JobsGetParams {
                    job_id: job_b.clone(),
                    session_id: Some(session.clone()),
                    caller: None,
                    origin: None,
                },
            )
            .await?;
        if !info_b.running {
            assert_eq!(info_b.state, "succeeded");
            settled_b = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(settled_b, "job_b did not finish while wake A was busy");

    // Finish wake A; queued wake must now start turn 3 once.
    gateway.respond(final_answer("wake A done"))?;
    wait_turn_finished(&mut sub, &wake_turn_a).await?;
    let wake_req_b = gateway.next_request().await?;
    assert!(
        wake_req_b.to_string().contains(&job_b),
        "wake missing job_b: {wake_req_b}"
    );
    gateway.respond(final_answer("handled b"))?;
    let wake_turn_b = wait_turn_started(&mut sub).await?;
    wait_turn_finished(&mut sub, &wake_turn_b).await?;

    let hist: SessionHistoryResult = client
        .request(
            "session/history",
            SessionHistoryParams {
                session_id: session,
                after: 0,
                limit: None,
                origin: None,
            },
        )
        .await?;
    let starts = hist
        .events
        .iter()
        .filter(|e| e.kind == "turn_started")
        .count();
    assert_eq!(starts, 3, "expected turn1 + wake_a + wake_b");
    Ok(())
}

#[tokio::test]
async fn jobs_restart_marks_running_interrupted_and_delivers_pending_wake() -> Result<()> {
    use praxis::rpc::types::{JobInfo, JobsGetParams, JobsListParams, JobsListResult};
    let root = TempDir::new()?;
    let mut gateway = StubGateway::start()?;
    let (workspace, state, config_path, _guard) =
        setup_gateway_daemon(&root.path, &gateway.base_url())?;
    let client = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "praxis-jobs-restart-test",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;
    let status: praxis::rpc::types::DaemonStatusResult = client
        .request(
            "daemon/status",
            praxis::rpc::types::DaemonStatusParams::default(),
        )
        .await?;
    let old_pid = status.pid as i32;

    let call = |id: &str, code: String| json!([{"type": "function_call", "name": "python", "call_id": id, "arguments": json!({"code": code}).to_string()}]);
    let turn1: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: workspace.display().to_string(),
                turn: TurnOp::Message("start long job".into()),
                session_id: None,
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(config_path.display().to_string()),
                client_msg_id: None,
                origin: None,
                images: Vec::new(),
            },
        )
        .await?;
    let session = turn1.session_id.clone();
    let mut sub = client.subscribe_session(&session, 0).await?;
    gateway.next_request().await?;
    gateway.respond(call(
        "long",
        "j = await praxis.jobs.start('printf \"before-crash\\n\"; sleep 60', name='crash-job')\nprint(j.id)\n"
            .into(),
    ))?;
    let req = gateway.next_request().await?;
    let out_json: Value = serde_json::from_str(&call_output(&req)?)?;
    let running_id = out_json["output"].as_str().unwrap().trim().to_owned();
    gateway.respond(final_answer("running"))?;
    wait_turn_finished(&mut sub, &turn1.turn_id).await?;
    // The turn can finish before the asynchronous job writes its first bytes.
    wait_for_job_output(&client, &running_id, "before-crash\n").await?;
    drop(sub);
    drop(client);

    // Simulate an unclean daemon restart with SIGKILL.
    unsafe { libc::kill(old_pid, libc::SIGKILL) };
    let sock = daemon::socket_path(&state);
    for _ in 0..50 {
        if unsafe { libc::kill(old_pid, 0) } != 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let _ = std::fs::remove_file(&sock);

    // Insert a settled job whose wake was pending when the daemon died.
    let pending_id = "job-pending-wake-restart";
    let pending_log = state.join("artifacts/pending-restart.log");
    std::fs::create_dir_all(pending_log.parent().unwrap())?;
    std::fs::write(&pending_log, "saved log\n")?;
    {
        let db = rusqlite::Connection::open(state.join("history.db"))?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_millis() as i64;
        db.execute(
            "INSERT INTO jobs(id, session_id, turn_id, name, command, cwd, state, pid, output_id, log_path, exit_code, reason, stopped_by, wake, wake_status, wake_seq, created_at, started_at, ended_at)
             VALUES(?1, ?2, ?3, 'pending-after-restart', 'echo ok', ?4, 'succeeded', NULL, 'out-pending', ?5, 0, NULL, NULL, 1, 'pending', NULL, ?6, ?6, ?6)",
            rusqlite::params![
                pending_id,
                session,
                turn1.turn_id,
                workspace.display().to_string(),
                pending_log.display().to_string(),
                now
            ],
        )?;
    }

    let _guard2 = spawn_daemon(&state, &config_path)?;
    let client2 = RpcClient::connect_unix(
        &sock,
        "praxis-jobs-restart-test-2",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;

    let recovered: JobInfo = client2
        .request(
            "jobs/get",
            JobsGetParams {
                job_id: running_id.clone(),
                session_id: Some(session.clone()),
                caller: None,
                origin: None,
            },
        )
        .await?;
    assert_eq!(recovered.state, "interrupted");
    let exits: i64 = rusqlite::Connection::open(state.join("history.db"))?.query_row(
        "SELECT count(*) FROM events WHERE session_id=?1 AND kind='job_exited' AND payload->>'id'=?2 AND payload->>'state'='interrupted'",
        rusqlite::params![session, running_id], |row| row.get(0))?;
    assert_eq!(exits, 1);
    assert_eq!(recovered.reason.as_deref(), Some("进程状态未知"));
    assert_eq!(recovered.exit_code, None);
    assert!(!recovered.running);

    let log_after: praxis::rpc::types::JobsReadResult = client2
        .request(
            "jobs/read",
            praxis::rpc::types::JobsReadParams {
                job_id: running_id.clone(),
                offset: 0,
                limit: None,
                tail_bytes: None,
                caller: None,
                origin: None,
            },
        )
        .await?;
    assert!(log_after.text.contains("before-crash\n"), "{log_after:?}");
    assert!(!log_after.running);

    // Pending wake must be delivered once after restart.
    let wake_req = gateway.next_request().await?;
    assert!(
        wake_req.to_string().contains(pending_id),
        "restart wake missing {pending_id}: {wake_req}"
    );
    gateway.respond(final_answer("recovered"))?;
    let mut delivered = false;
    for _ in 0..40 {
        let info: JobInfo = client2
            .request(
                "jobs/get",
                JobsGetParams {
                    job_id: pending_id.into(),
                    session_id: Some(session.clone()),
                    caller: None,
                    origin: None,
                },
            )
            .await?;
        if info.wake_status == "delivered" {
            assert!(info.wake_seq.is_some());
            delivered = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(delivered, "pending wake was not delivered after restart");

    let listed: JobsListResult = client2
        .request(
            "jobs/list",
            JobsListParams {
                session_id: Some(session),
                ..Default::default()
            },
        )
        .await?;
    assert_eq!(listed.jobs.len(), 2);
    Ok(())
}

#[tokio::test]
async fn jobs_respects_sandbox_write_denial_and_filters_env() -> Result<()> {
    use praxis::rpc::types::{JobInfo, JobsReadParams, JobsReadResult};
    let root = TempDir::new()?;
    let mut gateway = StubGateway::start()?;
    let (workspace, state, config_path, _guard) =
        setup_gateway_daemon(&root.path, &gateway.base_url())?;
    let client = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "praxis-jobs-sandbox-test",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;
    let call = |id: &str, code: String| json!([{"type": "function_call", "name": "python", "call_id": id, "arguments": json!({"code": code}).to_string()}]);

    // Use a path outside the session workspace and outside /tmp/$TMPDIR so
    // Seatbelt/Landlock denies the write in read-only and workspace-write modes.
    let outside_dir = tempfile::tempdir_in(Path::new(env!("CARGO_MANIFEST_DIR")).join("target"))?;
    let denied = outside_dir.path().join("denied.txt");
    // Turn 1: switch into plan mode (forces read-only sandbox) and try to write outside workspace and /tmp.
    let turn1: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: workspace.display().to_string(),
                turn: TurnOp::Message("check sandbox and env".into()),
                session_id: None,
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(config_path.display().to_string()),
                client_msg_id: None,
                origin: None,
                images: Vec::new(),
            },
        )
        .await?;
    let session = turn1.session_id.clone();
    let mut sub = client.subscribe_session(&session, 0).await?;
    gateway.next_request().await?;
    let cmd = format!(
        "printf 'KEY=%s PKG=%s\\n' \"$PRAXIS_API_KEY\" \"$CARGO_PKG_NAME\"; echo blocked > '{}'",
        denied.display()
    );
    gateway.respond(call(
        "plan_job",
        format!(
            "await praxis.mode.set('plan')\n\
             j = await praxis.jobs.start({:?}, name='ro-job', wake=False)\n\
             done = await j.wait(timeout=10)\n\
             print(done.id, done.state, done.exit_code)\n",
            cmd
        ),
    ))?;
    let req = gateway.next_request().await?;
    let out_json: Value = serde_json::from_str(&call_output(&req)?)?;
    let line = out_json["output"].as_str().unwrap().trim();
    let job1_id = line.split_whitespace().next().unwrap().to_owned();
    assert!(
        line.contains("failed"),
        "expected sandbox write failure: {line}"
    );
    assert!(!denied.exists(), "read-only job wrote {}", denied.display());
    let log1: JobsReadResult = client
        .request(
            "jobs/read",
            JobsReadParams {
                job_id: job1_id,
                offset: 0,
                limit: None,
                tail_bytes: None,
                caller: None,
                origin: None,
            },
        )
        .await?;
    assert!(
        log1.text.contains("KEY= PKG=\n"),
        "expected env secrets filtered in turn 1: {:?}",
        log1.text
    );
    gateway.respond(final_answer("turn 1 ok"))?;
    wait_turn_finished(&mut sub, &turn1.turn_id).await?;

    // Relax config.toml on disk between turns: stored session config must still
    // keep env_exclude = ['CARGO_PKG_*'] and filter PRAXIS_API_KEY in turn 2.
    fs::write(
        &config_path,
        format!(
            "[model]\nname = \"rpc-test\"\nbase_url = \"{}\"\n[execution]\nenv_exclude = []\nresult_bytes = 1024\n",
            gateway.base_url()
        ),
    )?;
    let turn2: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: workspace.display().to_string(),
                turn: TurnOp::Message("check env across turns".into()),
                session_id: Some(session.clone()),
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(config_path.display().to_string()),
                client_msg_id: None,
                origin: None,
                images: Vec::new(),
            },
        )
        .await?;
    gateway.next_request().await?;
    gateway.respond(call(
        "env_job",
        "j = await praxis.jobs.start('printf \"KEY2=%s PKG2=%s\\n\" \"$PRAXIS_API_KEY\" \"$CARGO_PKG_NAME\"', name='env-job', wake=False)\n\
         done = await j.wait(timeout=10)\n\
         print(done.id, done.state)\n"
            .into(),
    ))?;
    let req2 = gateway.next_request().await?;
    let out2: Value = serde_json::from_str(&call_output(&req2)?)?;
    let line2 = out2["output"].as_str().unwrap().trim();
    let job2_id = line2.split_whitespace().next().unwrap().to_owned();
    assert!(line2.contains("succeeded"), "{line2}");
    let log2: JobsReadResult = client
        .request(
            "jobs/read",
            JobsReadParams {
                job_id: job2_id,
                offset: 0,
                limit: None,
                tail_bytes: None,
                caller: None,
                origin: None,
            },
        )
        .await?;
    assert!(
        log2.text.contains("KEY2= PKG2=\n"),
        "stored env_exclude or API key leaked across turns: {:?}",
        log2.text
    );
    let info1: JobInfo = client
        .request(
            "jobs/get",
            praxis::rpc::types::JobsGetParams {
                job_id: "ro-job".into(),
                session_id: Some(session),
                caller: None,
                origin: None,
            },
        )
        .await?;
    assert_eq!(info1.state, "failed");
    assert_ne!(info1.exit_code, Some(0));
    gateway.respond(final_answer("turn 2 ok"))?;
    wait_turn_finished(&mut sub, &turn2.turn_id).await?;
    Ok(())
}

#[tokio::test]
async fn progress_updates_reconnect_snapshot_and_notify_does_not_trigger_turn() -> Result<()> {
    use praxis::rpc::types::SessionNotification;
    let root = TempDir::new()?;
    let mut gateway = StubGateway::start()?;
    let (workspace, state, config_path, _guard) =
        setup_gateway_daemon(&root.path, &gateway.base_url())?;
    let client = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "praxis-j4-test",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;
    let other: SessionCreateResult = client
        .request(
            "session/create",
            SessionCreateParams {
                workspace: workspace.display().to_string(),
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(config_path.display().to_string()),
                backend: None,
                profile: None,
                worktree: None,
                branch: None,
                origin: None,
            },
        )
        .await?;
    let call = |id: &str, code: String| json!([{"type": "function_call", "name": "python", "call_id": id, "arguments": json!({"code": code}).to_string()}]);
    let release = workspace.join("j4-release");
    let reached = workspace.join("j4-reached");

    let turn1: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: workspace.display().to_string(),
                turn: TurnOp::Message("run j4 progress and notify".into()),
                session_id: None,
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(config_path.display().to_string()),
                client_msg_id: None,
                origin: None,
                images: Vec::new(),
            },
        )
        .await?;
    let session = turn1.session_id.clone();
    let mut sub = client.subscribe_session(&session, 0).await?;
    gateway.next_request().await?;

    let py = format!(
        "import os, time\n\
         for i in range(1, 11):\n\
         \x20   await praxis.progress('处理中', current=i, total=10, key='batch')\n\
         open({:?}, 'w').write('ok')\n\
         while not os.path.exists({:?}):\n\
         \x20   time.sleep(0.05)\n\
         await praxis.notify('阶段完成', level='warn')\n\
         print('j4-ok')\n",
        reached.display(),
        release.display(),
    );
    gateway.respond(call("j4", py))?;
    for _ in 0..40 {
        if reached.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(reached.exists(), "python did not reach wait point");

    // Mid-execution reconnect with snapshot_only must observe latest progress (10/10).
    let client2 = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "praxis-j4-reconnect",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;
    let mut snap_sub = client2
        .subscribe::<_, SessionNotification>(
            "session/subscribe",
            json!({"session_id": session, "after": 0, "snapshot_only": true}),
            "session/unsubscribe",
        )
        .await?;
    let mut saw_progress = None;
    for _ in 0..20 {
        match tokio::time::timeout(Duration::from_secs(3), snap_sub.next()).await {
            Ok(Some(Ok(SessionNotification::State { progress, .. }))) => {
                saw_progress = progress;
                break;
            }
            Ok(Some(Ok(_))) => continue,
            _ => break,
        }
    }
    let snap = saw_progress.expect("reconnect snapshot missing TurnProgress");
    let item = snap
        .progress
        .expect("reconnect snapshot missing progress item");
    assert_eq!(item.key.as_deref(), Some("batch"));
    assert_eq!(item.label, "处理中");
    assert_eq!(item.current, Some(10));
    assert_eq!(item.total, Some(10));
    assert_eq!(item.execution_id, snap.execution_id);
    drop(snap_sub);

    // Release execution so it emits session_notice and finishes turn 1.
    fs::write(&release, "go")?;
    let req = gateway.next_request().await?;
    assert!(call_output(&req)?.contains("j4-ok"));
    gateway.respond(final_answer("all done"))?;
    wait_turn_finished(&mut sub, &turn1.turn_id).await?;

    // Check notice persisted once, not duplicated after its seq, absent in other session,
    // and no extra user_message or model turn was created.
    let hist: SessionHistoryResult = client
        .request(
            "session/history",
            SessionHistoryParams {
                session_id: session.clone(),
                after: 0,
                limit: None,
                origin: None,
            },
        )
        .await?;
    let notices: Vec<_> = hist
        .events
        .iter()
        .filter(|e| e.kind == "session_notice")
        .collect();
    assert_eq!(notices.len(), 1, "expected 1 notice, got {notices:?}");
    assert_eq!(notices[0].payload["text"], "阶段完成");
    assert_eq!(notices[0].payload["level"], "warn");
    let notice_seq = notices[0].seq;
    let replayed: SessionHistoryResult = client
        .request(
            "session/history",
            SessionHistoryParams {
                session_id: session.clone(),
                after: notice_seq,
                limit: None,
                origin: None,
            },
        )
        .await?;
    assert!(
        replayed.events.iter().all(|e| e.kind != "session_notice"),
        "notice replayed after its seq"
    );
    let other_hist: SessionHistoryResult = client
        .request(
            "session/history",
            SessionHistoryParams {
                session_id: other.session_id,
                after: 0,
                limit: None,
                origin: None,
            },
        )
        .await?;
    assert!(
        other_hist.events.iter().all(|e| e.kind != "session_notice"),
        "unsubscribed session received notice"
    );
    let turn_starts = hist
        .events
        .iter()
        .filter(|e| e.kind == "turn_started")
        .count();
    let user_msgs = hist
        .events
        .iter()
        .filter(|e| e.kind == "user_message")
        .count();
    assert_eq!(turn_starts, 1, "notify must not start a turn");
    assert_eq!(user_msgs, 1, "notify must not add a user message");

    // Reconnecting after turn finished sees cleared progress.
    let mut after_sub = client2
        .subscribe::<_, SessionNotification>(
            "session/subscribe",
            json!({"session_id": session, "after": 0, "snapshot_only": true}),
            "session/unsubscribe",
        )
        .await?;
    if let Ok(Some(Ok(SessionNotification::State { progress, busy, .. }))) =
        tokio::time::timeout(Duration::from_secs(3), after_sub.next()).await
    {
        assert!(!busy);
        assert!(
            progress.is_none(),
            "old progress must clear after turn ends"
        );
    }
    Ok(())
}

#[tokio::test]
async fn artifacts_publish_roundtrip_immutable_and_origin_denied() -> Result<()> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use praxis::rpc::types::{
        ArtifactInfo, ArtifactReadResult, ArtifactsGetParams, ArtifactsListParams,
        ArtifactsListResult, ArtifactsReadParams, Origin,
    };
    let root = TempDir::new()?;
    let mut gateway = StubGateway::start()?;
    let (workspace, state, config_path, _guard) =
        setup_gateway_daemon(&root.path, &gateway.base_url())?;
    let client = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "praxis-j5-test",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;

    let md_bytes = b"# Summary\n\nAll checks passed.\n".to_vec();
    let csv_bytes = "指标,数值\nacc,0.98\n".as_bytes().to_vec();
    // Minimal valid 1x1 PNG (67 bytes).
    let png_bytes: Vec<u8> = vec![
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];
    let md_path = workspace.join("report.md");
    let csv_path = workspace.join("实验结果.csv");
    let png_path = workspace.join("chart.png");
    fs::write(&md_path, &md_bytes)?;
    fs::write(&csv_path, &csv_bytes)?;
    fs::write(&png_path, &png_bytes)?;

    let call = |id: &str, code: String| json!([{"type": "function_call", "name": "python", "call_id": id, "arguments": json!({"code": code}).to_string()}]);
    let turn: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: workspace.display().to_string(),
                turn: TurnOp::Message("publish md csv png".into()),
                session_id: None,
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(config_path.display().to_string()),
                client_msg_id: None,
                origin: None,
                images: Vec::new(),
            },
        )
        .await?;
    let session = turn.session_id.clone();
    let mut sub = client.subscribe_session(&session, 0).await?;
    gateway.next_request().await?;

    let py = format!(
        "rejected = False\n\
         try:\n\
         \x20   await praxis._call('artifacts.add', path='/etc/passwd')\n\
         except ValueError:\n\
         \x20   rejected = True\n\
         md = await praxis.artifacts.add({:?})\n\
         pub = await praxis.publish('实验报告', text='已生成三份产物', files=[md, {:?}, {:?}])\n\
         open({:?}, 'w').write('OVERWRITTEN\\n')\n\
         print(rejected, pub.id, len(pub.artifacts))\n",
        md_path.display(),
        csv_path.display(),
        png_path.display(),
        csv_path.display(),
    );
    gateway.respond(call("pub", py))?;
    let req = gateway.next_request().await?;
    let out_json: Value = serde_json::from_str(&call_output(&req)?)?;
    let out_line = out_json["output"].as_str().unwrap().trim();
    assert!(
        out_line.starts_with("True ") && out_line.ends_with(" 3"),
        "{out_line}"
    );
    gateway.respond(final_answer("published"))?;
    wait_turn_finished(&mut sub, &turn.turn_id).await?;

    // Reconnect on a second client; list returns metadata only (no data field).
    let client2 = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "praxis-j5-reconnect",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;
    let raw_list: Value = client2
        .request(
            "artifacts/list",
            ArtifactsListParams {
                session_id: session.clone(),
                turn_id: Some(turn.turn_id.clone()),
                caller: None,
                origin: None,
            },
        )
        .await?;
    for entry in raw_list["artifacts"].as_array().unwrap() {
        assert!(
            entry.get("data").is_none(),
            "list must not include bytes: {entry}"
        );
    }
    let listed: ArtifactsListResult = serde_json::from_value(raw_list)?;
    assert_eq!(listed.artifacts.len(), 3);

    let find = |name: &str| {
        listed
            .artifacts
            .iter()
            .find(|a| a.name.as_deref() == Some(name))
            .unwrap_or_else(|| panic!("missing artifact {name} in {:?}", listed.artifacts))
            .clone()
    };
    let md_info = find("report.md");
    let csv_info = find("实验结果.csv");
    let png_info = find("chart.png");
    assert_eq!(md_info.mime.as_deref(), Some("text/markdown"));
    assert_eq!(csv_info.mime.as_deref(), Some("text/csv"));
    assert_eq!(png_info.mime.as_deref(), Some("image/png"));

    for (info, expected) in [
        (&md_info, md_bytes.as_slice()),
        (&csv_info, csv_bytes.as_slice()),
        (&png_info, png_bytes.as_slice()),
    ] {
        let chunk: ArtifactReadResult = client2
            .request(
                "artifacts/read",
                ArtifactsReadParams {
                    session_id: Some(session.clone()),
                    reference: info.id.clone(),
                    offset: 0,
                    limit: None,
                    caller: None,
                    origin: None,
                },
            )
            .await?;
        assert!(chunk.eof);
        assert!(!chunk.capped);
        assert_eq!(chunk.next_offset, expected.len() as u64);
        assert_eq!(STANDARD.decode(&chunk.data)?, expected);
    }

    // Overwritten CSV must not alter archived copy, and limit=0 must fail.
    let zero_err = client2
        .request::<_, ArtifactReadResult>(
            "artifacts/read",
            ArtifactsReadParams {
                session_id: Some(session.clone()),
                reference: csv_info.id.clone(),
                offset: 0,
                limit: Some(0),
                caller: None,
                origin: None,
            },
        )
        .await
        .unwrap_err();
    assert!(zero_err.to_string().contains("positive"), "{zero_err}");

    // Another unauthorized origin cannot list, get, or read even with known ID.
    let unauthorized = Some(Origin {
        channel: "feishu".into(),
        user: "intruder".into(),
    });
    assert!(
        client2
            .request::<_, ArtifactsListResult>(
                "artifacts/list",
                ArtifactsListParams {
                    session_id: session.clone(),
                    turn_id: None,
                    caller: None,
                    origin: unauthorized.clone(),
                },
            )
            .await
            .is_err()
    );
    assert!(
        client2
            .request::<_, ArtifactInfo>(
                "artifacts/get",
                ArtifactsGetParams {
                    session_id: None,
                    reference: csv_info.id.clone(),
                    caller: None,
                    origin: unauthorized.clone(),
                },
            )
            .await
            .is_err()
    );
    assert!(
        client2
            .request::<_, ArtifactReadResult>(
                "artifacts/read",
                ArtifactsReadParams {
                    session_id: None,
                    reference: csv_info.id.clone(),
                    offset: 0,
                    limit: None,
                    caller: None,
                    origin: unauthorized,
                },
            )
            .await
            .is_err()
    );

    for boundary in ["before", "after"] {
        let fork: praxis::rpc::types::SessionForkResult = client2
            .request(
                "session/fork",
                json!({"session_id":session,"turn_id":turn.turn_id,"boundary":boundary}),
            )
            .await?;
        let cli = |args: &[&str]| {
            Command::new(env!("CARGO_BIN_EXE_praxis"))
                .current_dir(&workspace)
                .arg("--state-dir")
                .arg(&state)
                .arg("--config")
                .arg(&config_path)
                .args(["session", &fork.session_id, "artifacts"])
                .args(args)
                .output()
        };
        let list = cli(&["--json"])?;
        assert!(list.status.success(), "{list:?}");
        let items: ArtifactsListResult = serde_json::from_slice(&list.stdout)?;
        let path = workspace.join("下载 结果.csv");
        let download = cli(&[&csv_info.id, "-o", path.to_str().unwrap()])?;
        if boundary == "before" {
            assert!(items.artifacts.is_empty());
            assert!(!download.status.success());
            assert!(!path.exists());
        } else {
            assert_eq!(items.artifacts.len(), 3);
            assert!(download.status.success(), "{download:?}");
            assert_eq!(fs::read(path)?, csv_bytes);
            let preview = cli(&[&csv_info.id])?;
            assert_eq!(preview.stdout, csv_bytes);
        }
    }

    let hist: SessionHistoryResult = client2
        .request(
            "session/history",
            SessionHistoryParams {
                session_id: session,
                after: 0,
                limit: None,
                origin: None,
            },
        )
        .await?;
    let published: Vec<_> = hist
        .events
        .iter()
        .filter(|e| e.kind == "result_published")
        .collect();
    assert_eq!(published.len(), 1);
    assert_eq!(published[0].payload["title"], "实验报告");
    assert_eq!(
        published[0].payload["artifacts"].as_array().unwrap().len(),
        3
    );
    Ok(())
}

#[tokio::test]
async fn artifacts_authorized_origin_can_list_get_and_read() -> Result<()> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use praxis::rpc::types::{
        ArtifactInfo, ArtifactReadResult, ArtifactsGetParams, ArtifactsListParams,
        ArtifactsListResult, ArtifactsReadParams, Origin,
    };
    let root = TempDir::new()?;
    let mut gateway = StubGateway::start()?;
    let extra = "\n[[remote]]\nchannel = \"feishu\"\nuser = \"alice\"\nallow = [\"read\"]\n";
    let (workspace, state, config_path, _guard) =
        setup_gateway_daemon_with(&root.path, &gateway.base_url(), extra)?;
    praxis::config::set_project_trust(&state, &workspace, true)?;
    let client = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "praxis-j5-auth-origin",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;
    let csv_bytes = "项,值\nloss,0.12\n".as_bytes().to_vec();
    let csv_path = workspace.join("授权产物.csv");
    fs::write(&csv_path, &csv_bytes)?;
    let call = |id: &str, code: String| json!([{"type": "function_call", "name": "python", "call_id": id, "arguments": json!({"code": code}).to_string()}]);
    let turn: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: workspace.display().to_string(),
                turn: TurnOp::Message("add artifact for authorized origin".into()),
                session_id: None,
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(config_path.display().to_string()),
                client_msg_id: None,
                origin: None,
                images: Vec::new(),
            },
        )
        .await?;
    let session = turn.session_id.clone();
    let mut sub = client.subscribe_session(&session, 0).await?;
    gateway.next_request().await?;
    gateway.respond(call(
        "add",
        format!(
            "a = await praxis.artifacts.add({:?})\nprint(a.id)\n",
            csv_path.display()
        ),
    ))?;
    let req = gateway.next_request().await?;
    let out_json: Value = serde_json::from_str(&call_output(&req)?)?;
    let art_id = out_json["output"].as_str().unwrap().trim().to_owned();
    gateway.respond(final_answer("ok"))?;
    wait_turn_finished(&mut sub, &turn.turn_id).await?;

    let alice = Some(Origin {
        channel: "feishu".into(),
        user: "alice".into(),
    });
    let shown: Value = client
        .request(
            "session/show",
            SessionIdParams {
                session_id: session.clone(),
                workspace: Some(workspace.display().to_string()),
                config: None,
                origin: alice.clone(),
            },
        )
        .await?;
    let caps = shown["capabilities"].as_array().unwrap();
    for name in ["jobs.start", "jobs.stop", "schedule.add", "process.start"] {
        let op = caps.iter().find(|op| op["name"] == name).unwrap();
        assert_eq!(op["available"], false);
        assert!(op["reason"].is_string());
    }
    let listed: ArtifactsListResult = client
        .request(
            "artifacts/list",
            ArtifactsListParams {
                session_id: session.clone(),
                turn_id: None,
                caller: None,
                origin: alice.clone(),
            },
        )
        .await?;
    assert_eq!(listed.artifacts.len(), 1);
    assert_eq!(listed.artifacts[0].id, art_id);
    let info: ArtifactInfo = client
        .request(
            "artifacts/get",
            ArtifactsGetParams {
                session_id: None,
                reference: art_id.clone(),
                caller: None,
                origin: alice.clone(),
            },
        )
        .await?;
    assert_eq!(info.name.as_deref(), Some("授权产物.csv"));
    let chunk: ArtifactReadResult = client
        .request(
            "artifacts/read",
            ArtifactsReadParams {
                session_id: None,
                reference: art_id.clone(),
                offset: 0,
                limit: None,
                caller: None,
                origin: alice,
            },
        )
        .await?;
    assert_eq!(STANDARD.decode(&chunk.data)?, csv_bytes);
    assert!(chunk.eof);

    let bob = Some(Origin {
        channel: "feishu".into(),
        user: "bob".into(),
    });
    assert!(
        client
            .request::<_, ArtifactReadResult>(
                "artifacts/read",
                ArtifactsReadParams {
                    session_id: None,
                    reference: art_id,
                    offset: 0,
                    limit: None,
                    caller: None,
                    origin: bob,
                },
            )
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn ui_select_form_table_panel_and_legacy_ask_user() -> Result<()> {
    use praxis::rpc::types::{QuestionAnswer, UiPanelsParams, UiPanelsResult};
    let root = TempDir::new()?;
    let mut gateway = StubGateway::start()?;
    let (workspace, state, config_path, _guard) =
        setup_gateway_daemon(&root.path, &gateway.base_url())?;
    let client = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "praxis-i1-test",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;
    let call = |id: &str, code: String| json!([{"type": "function_call", "name": "python", "call_id": id, "arguments": json!({"code": code}).to_string()}]);
    let turn: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: workspace.display().to_string(),
                turn: TurnOp::Message("exercise i1 ui".into()),
                session_id: None,
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(config_path.display().to_string()),
                client_msg_id: None,
                origin: None,
                images: Vec::new(),
            },
        )
        .await?;
    let session = turn.session_id.clone();
    let mut sub = client.subscribe_session(&session, 0).await?;
    gateway.next_request().await?;

    // 1. table + panel create & update (persists revision 2, preserves omitted fields).
    gateway.respond(call(
        "tbl_panel",
        "await praxis.ui.table(['方案', '得分'], [['A', 0.91], ['B', 0.96]], title='对比')\n\
         p = await praxis.ui.panel('实验面板', body='v1', actions=[{'name': 'pick', 'label': '采用'}])\n\
         p2 = await p.update(body='v2')\n\
         print(p2.id, p2.revision)\n"
            .into(),
    ))?;
    let req = gateway.next_request().await?;
    let out: Value = serde_json::from_str(&call_output(&req)?)?;
    assert!(
        out["output"].as_str().unwrap().trim().ends_with(" 2"),
        "{out}"
    );

    let panels: UiPanelsResult = client
        .request(
            "ui/panels",
            UiPanelsParams {
                session_id: session.clone(),
                caller: None,
                origin: None,
            },
        )
        .await?;
    assert_eq!(panels.panels.len(), 1);
    assert_eq!(panels.panels[0].title, "实验面板");
    assert_eq!(panels.panels[0].body, "v2");
    assert_eq!(panels.panels[0].revision, 2);
    assert_eq!(panels.panels[0].actions[0].name, "pick");

    // 2. select maps label -> stable value and settles once.
    gateway.respond(call(
        "sel",
        "v = await praxis.ui.select('选方案', [{'value': 'opt_b', 'label': '方案 B'}, {'value': 'opt_a', 'label': '方案 A'}])\n\
         print('SELECTED=' + str(v))\n"
            .into(),
    ))?;
    let opened = wait_decision(&mut sub, &turn.turn_id).await?;
    let sel_id = opened["decision_id"].as_str().unwrap().to_owned();
    let _: DecisionAnswerResult = client
        .request(
            "decision/answer",
            DecisionAnswerParams {
                remember: false,
                session_id: session.clone(),
                decision_id: sel_id.clone(),
                accepted: true,
                answers: Some(vec![QuestionAnswer {
                    choices: vec!["方案 B".into()],
                    text: None,
                    values: None,
                }]),
                origin: None,
            },
        )
        .await?;
    let dup_err = client
        .request::<_, DecisionAnswerResult>(
            "decision/answer",
            DecisionAnswerParams {
                remember: false,
                session_id: session.clone(),
                decision_id: sel_id,
                accepted: true,
                answers: Some(vec![QuestionAnswer {
                    choices: vec!["方案 A".into()],
                    text: None,
                    values: None,
                }]),
                origin: None,
            },
        )
        .await
        .unwrap_err();
    assert!(
        dup_err.to_string().contains("already_resolved"),
        "{dup_err}"
    );
    let req = gateway.next_request().await?;
    assert!(call_output(&req)?.contains("SELECTED=opt_b"), "{req}");

    // 3. form validates types before consuming decision, accepts values without choices.
    gateway.respond(call(
        "frm",
        "vals = await praxis.ui.form('参数', [{'name': 'epochs', 'label': '轮数', 'type': 'number', 'required': True}, {'name': 'note', 'label': '备注', 'type': 'text'}])\n\
         print('FORM=' + str(vals['epochs']) + ':' + str(vals['note']))\n"
            .into(),
    ))?;
    let opened_form = wait_decision(&mut sub, &turn.turn_id).await?;
    let form_id = opened_form["decision_id"].as_str().unwrap().to_owned();
    let mut bad = serde_json::Map::new();
    bad.insert("epochs".into(), json!("not-a-number"));
    let bad_err = client
        .request::<_, DecisionAnswerResult>(
            "decision/answer",
            DecisionAnswerParams {
                remember: false,
                session_id: session.clone(),
                decision_id: form_id.clone(),
                accepted: true,
                answers: Some(vec![QuestionAnswer {
                    choices: Vec::new(),
                    text: None,
                    values: Some(bad),
                }]),
                origin: None,
            },
        )
        .await
        .unwrap_err();
    assert!(bad_err.to_string().contains("number"), "{bad_err}");

    let mut good = serde_json::Map::new();
    good.insert("epochs".into(), json!(60));
    good.insert("note".into(), json!("ok"));
    let _: DecisionAnswerResult = client
        .request(
            "decision/answer",
            DecisionAnswerParams {
                remember: false,
                session_id: session.clone(),
                decision_id: form_id,
                accepted: true,
                answers: Some(vec![QuestionAnswer {
                    choices: Vec::new(),
                    text: None,
                    values: Some(good),
                }]),
                origin: None,
            },
        )
        .await?;
    let req = gateway.next_request().await?;
    assert!(call_output(&req)?.contains("FORM=60:ok"), "{req}");

    // 4. Legacy ask_user stays compatible.
    gateway.respond(call(
        "legacy",
        "ans = await praxis.ask_user({'question': '继续？', 'options': [{'label': '是'}]})\n\
         print('LEGACY=' + ans[0]['choices'][0])\n"
            .into(),
    ))?;
    let opened_legacy = wait_decision(&mut sub, &turn.turn_id).await?;
    let legacy_id = opened_legacy["decision_id"].as_str().unwrap().to_owned();
    let _: DecisionAnswerResult = client
        .request(
            "decision/answer",
            DecisionAnswerParams {
                remember: false,
                session_id: session.clone(),
                decision_id: legacy_id,
                accepted: true,
                answers: Some(vec![QuestionAnswer {
                    choices: vec!["是".into()],
                    text: None,
                    values: None,
                }]),
                origin: None,
            },
        )
        .await?;
    let req = gateway.next_request().await?;
    assert!(call_output(&req)?.contains("LEGACY=是"), "{req}");

    gateway.respond(final_answer("i1 done"))?;
    wait_turn_finished(&mut sub, &turn.turn_id).await?;
    let hist: SessionHistoryResult = client
        .request(
            "session/history",
            SessionHistoryParams {
                session_id: session,
                after: 0,
                limit: None,
                origin: None,
            },
        )
        .await?;
    assert_eq!(
        hist.events
            .iter()
            .filter(|e| e.kind == "turn_started")
            .count(),
        1
    );
    assert_eq!(
        hist.events
            .iter()
            .filter(|e| e.kind == "user_message")
            .count(),
        1
    );
    assert_eq!(
        hist.events.iter().filter(|e| e.kind == "ui_table").count(),
        1
    );
    assert_eq!(
        hist.events.iter().filter(|e| e.kind == "ui_panel").count(),
        2
    );
    Ok(())
}

#[tokio::test]
async fn form_decision_rejects_missing_or_malformed_answers_without_consuming() -> Result<()> {
    use praxis::rpc::types::QuestionAnswer;
    let root = TempDir::new()?;
    let mut gateway = StubGateway::start()?;
    let (workspace, state, config_path, _guard) =
        setup_gateway_daemon(&root.path, &gateway.base_url())?;
    let client = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "praxis-i1-guard",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;
    let call = |id: &str, code: String| json!([{"type": "function_call", "name": "python", "call_id": id, "arguments": json!({"code": code}).to_string()}]);
    let turn: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: workspace.display().to_string(),
                turn: TurnOp::Message("validate form decision".into()),
                session_id: None,
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(config_path.display().to_string()),
                client_msg_id: None,
                origin: None,
                images: Vec::new(),
            },
        )
        .await?;
    let session = turn.session_id.clone();
    let mut sub = client.subscribe_session(&session, 0).await?;
    gateway.next_request().await?;
    gateway.respond(call(
        "frm",
        "vals = await praxis.ui.form('参数', [{'name': 'epochs', 'label': '轮数', 'type': 'number', 'required': True}, {'name': 'note', 'label': '备注', 'type': 'text', 'required': True}])\n\
         print('OK=' + str(vals['epochs']) + ':' + vals['note'])\n"
            .into(),
    ))?;
    let opened = wait_decision(&mut sub, &turn.turn_id).await?;
    let decision_id = opened["decision_id"].as_str().unwrap().to_owned();

    // 1. accepted=true with answers=None must fail without consuming the decision.
    let err_none = client
        .request::<_, DecisionAnswerResult>(
            "decision/answer",
            DecisionAnswerParams {
                remember: false,
                session_id: session.clone(),
                decision_id: decision_id.clone(),
                accepted: true,
                answers: None,
                origin: None,
            },
        )
        .await
        .unwrap_err();
    assert!(
        err_none.to_string().contains("requires answers"),
        "{err_none}"
    );

    // 2. Wrong answer count must fail without consuming.
    let err_len = client
        .request::<_, DecisionAnswerResult>(
            "decision/answer",
            DecisionAnswerParams {
                remember: false,
                session_id: session.clone(),
                decision_id: decision_id.clone(),
                accepted: true,
                answers: Some(Vec::new()),
                origin: None,
            },
        )
        .await
        .unwrap_err();
    assert!(
        err_len.to_string().contains("expected 1 answers"),
        "{err_len}"
    );

    // 3. Missing values object must fail without consuming.
    let err_vals = client
        .request::<_, DecisionAnswerResult>(
            "decision/answer",
            DecisionAnswerParams {
                remember: false,
                session_id: session.clone(),
                decision_id: decision_id.clone(),
                accepted: true,
                answers: Some(vec![QuestionAnswer {
                    choices: Vec::new(),
                    text: None,
                    values: None,
                }]),
                origin: None,
            },
        )
        .await
        .unwrap_err();
    assert!(err_vals.to_string().contains("values"), "{err_vals}");

    // 4. Required blank text must fail without consuming.
    let mut blank = serde_json::Map::new();
    blank.insert("epochs".into(), json!(42));
    blank.insert("note".into(), json!("   "));
    let err_blank = client
        .request::<_, DecisionAnswerResult>(
            "decision/answer",
            DecisionAnswerParams {
                remember: false,
                session_id: session.clone(),
                decision_id: decision_id.clone(),
                accepted: true,
                answers: Some(vec![QuestionAnswer {
                    choices: Vec::new(),
                    text: None,
                    values: Some(blank),
                }]),
                origin: None,
            },
        )
        .await
        .unwrap_err();
    assert!(err_blank.to_string().contains("required"), "{err_blank}");

    // 5. Valid submission still succeeds because none of the above consumed the decision.
    let mut good = serde_json::Map::new();
    good.insert("epochs".into(), json!(42));
    good.insert("note".into(), json!("ok"));
    let res: DecisionAnswerResult = client
        .request(
            "decision/answer",
            DecisionAnswerParams {
                remember: false,
                session_id: session.clone(),
                decision_id: decision_id.clone(),
                accepted: true,
                answers: Some(vec![QuestionAnswer {
                    choices: Vec::new(),
                    text: None,
                    values: Some(good),
                }]),
                origin: None,
            },
        )
        .await?;
    assert!(res.resolved);

    // 6. Follow-up accepted=true with answers=None returns already_resolved, not invalid.
    let dup = client
        .request::<_, DecisionAnswerResult>(
            "decision/answer",
            DecisionAnswerParams {
                remember: false,
                session_id: session,
                decision_id,
                accepted: true,
                answers: None,
                origin: None,
            },
        )
        .await
        .unwrap_err();
    assert!(dup.to_string().contains("already_resolved"), "{dup}");

    let req = gateway.next_request().await?;
    assert!(call_output(&req)?.contains("OK=42:ok"), "{req}");
    gateway.respond(final_answer("done"))?;
    wait_turn_finished(&mut sub, &turn.turn_id).await?;
    Ok(())
}

#[tokio::test]
async fn w2_scoped_watches_dedup_notify_cancel_and_restart() -> Result<()> {
    use praxis::rpc::types::{JobInfo, JobsGetParams, SessionWatchesParams, SessionWatchesResult};
    let root = TempDir::new()?;
    let mut gateway = StubGateway::start()?;
    let (workspace, state, config_path, _guard) =
        setup_gateway_daemon(&root.path, &gateway.base_url())?;
    let sock = daemon::socket_path(&state);
    let client = RpcClient::connect_unix(
        &sock,
        "praxis-w2-watch-test",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;
    let status: praxis::rpc::types::DaemonStatusResult = client
        .request(
            "daemon/status",
            praxis::rpc::types::DaemonStatusParams::default(),
        )
        .await?;
    let old_pid = status.pid as i32;

    let ws_str = workspace.display().to_string();
    let cfg_str = config_path.display().to_string();
    let call = |id: &str, code: String| {
        json!([{
            "type": "function_call",
            "name": "python",
            "call_id": id,
            "arguments": json!({"code": code}).to_string()
        }])
    };
    let create = || {
        client.request::<_, SessionCreateResult>(
            "session/create",
            SessionCreateParams {
                workspace: ws_str.clone(),
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(cfg_str.clone()),
                backend: None,
                profile: None,
                worktree: None,
                branch: None,
                origin: None,
            },
        )
    };
    let holder = create().await?.session_id;
    let target = create().await?.session_id;
    let mut holder_sub = client.subscribe_session(&holder, 0).await?;
    let mut target_sub = client.subscribe_session(&target, 0).await?;

    // Start a real job on target so we can watch its exact id and confirm unwatch doesn't stop it.
    let target_start: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: ws_str.clone(),
                turn: TurnOp::Message("start watched job".into()),
                session_id: Some(target.clone()),
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(cfg_str.clone()),
                client_msg_id: None,
                origin: None,
                images: Vec::new(),
            },
        )
        .await?;
    gateway.next_request().await?;
    let release_path = workspace.join("release_job");
    gateway.respond(call(
        "start_jobs",
        "j_skip = await praxis.jobs.start('echo unrelated', name='skip', wake=False)\n\
         await j_skip.wait(timeout=10)\n\
         j_watch = await praxis.jobs.start('while [ ! -f release_job ]; do sleep 0.05; done; echo watched-ok', name='watched', wake=False)\n\
         print('JOB_IDS', j_skip.id, j_watch.id)\n"
            .to_owned(),
    ))?;
    let req = gateway.next_request().await?;
    let out: Value = serde_json::from_str(&call_output(&req)?)?;
    assert_eq!(out["exitCode"], 0, "{out}");
    let ids_line = out["output"]
        .as_str()
        .unwrap()
        .lines()
        .find(|l| l.starts_with("JOB_IDS "))
        .unwrap()
        .to_owned();
    let mut parts = ids_line.split_whitespace().skip(1);
    let _skip_job_id = parts.next().unwrap().to_owned();
    let watch_job_id = parts.next().unwrap().to_owned();
    gateway.respond(final_answer("jobs started"))?;
    wait_turn_finished(&mut target_sub, &target_start.turn_id).await?;

    // Register multiple independent scoped watches on holder targeting target, then cancel one.
    let holder_turn1: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: ws_str.clone(),
                turn: TurnOp::Message("register watches".into()),
                session_id: Some(holder.clone()),
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(cfg_str.clone()),
                client_msg_id: None,
                origin: None,
                images: Vec::new(),
            },
        )
        .await?;
    gateway.next_request().await?;
    gateway.respond(call(
        "reg_watches",
        format!(
            "t = praxis.session({target:?})\n\
             w_report = await t.watch(on=['agent_report'], wake=True, once=True, prompt='REVIEW_REPORT')\n\
             w_result = await t.watch(on=['result_published'], wake=False, once=False, prompt='RESULT_NOTE')\n\
             w_job = await t.watch(on=['job_exited'], wake=False, once=False, source_id={watch_job_id:?}, prompt='JOB_MATCHED')\n\
             w_cancel = await t.watch(on=['job_exited'], wake=True, once=False, source_id={watch_job_id:?}, prompt='SHOULD_NOT_FIRE')\n\
             before = await praxis.watches()\n\
             await t.unwatch(watch_id=w_cancel)\n\
             await t.unwatch()\n\
             after = await praxis.watches()\n\
             print('WATCHES', len(before), len(after), w_report, w_result, w_job, w_cancel)\n"
        ),
    ))?;
    let req = gateway.next_request().await?;
    let out: Value = serde_json::from_str(&call_output(&req)?)?;
    assert_eq!(out["exitCode"], 0, "{out}");
    let line = out["output"]
        .as_str()
        .unwrap()
        .lines()
        .find(|l| l.starts_with("WATCHES "))
        .unwrap()
        .to_owned();
    let cols: Vec<&str> = line.split_whitespace().collect();
    assert_eq!(cols[1], "4", "{line}");
    assert_eq!(cols[2], "3", "{line}");
    let w_report = cols[3].to_owned();
    let w_result = cols[4].to_owned();
    let w_job = cols[5].to_owned();
    let w_cancel = cols[6].to_owned();
    gateway.respond(final_answer("watching"))?;
    wait_turn_finished(&mut holder_sub, &holder_turn1.turn_id).await?;
    fs::write(&release_path, "go\n")?;

    // Publish two agent_reports and one result on target.
    let target_turn2: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: ws_str.clone(),
                turn: TurnOp::Message("emit reports and result".into()),
                session_id: Some(target.clone()),
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(cfg_str.clone()),
                client_msg_id: None,
                origin: None,
                images: Vec::new(),
            },
        )
        .await?;
    gateway.next_request().await?;
    gateway.respond(call(
        "emit",
        "await praxis.submit_report('first report', validation='ok', blockers='none')\n\
         await praxis.submit_report('second report', validation='ok', blockers='none')\n\
         await praxis.publish('W2 artifact', text='summary', files=[(b'hello', 'note.txt')])\n"
            .into(),
    ))?;
    let mut answered_target = false;
    let mut wake_text = None;
    for _ in 0..2 {
        let next = gateway.next_request().await?;
        let text = next.to_string();
        if !answered_target && !text.contains("REVIEW_REPORT") {
            let emit_out: Value = serde_json::from_str(&call_output(&next)?)?;
            assert_eq!(emit_out["exitCode"], 0, "{emit_out}");
            gateway.respond(final_answer("emitted"))?;
            answered_target = true;
        } else if wake_text.is_none() && text.contains("REVIEW_REPORT") {
            wake_text = Some(text);
            gateway.respond(final_answer("handled report"))?;
        } else {
            return Err(format!("unexpected gateway request: {text}").into());
        }
    }
    let wake_text = wake_text.expect("expected w_report wake request");
    assert!(wake_text.contains("first report"), "{wake_text}");
    wait_turn_finished(&mut target_sub, &target_turn2.turn_id).await?;

    // Wait until result_published notice and job_exited notice both arrive without extra wakes.
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut saw_result = false;
    let mut saw_job = false;
    while Instant::now() < deadline {
        let hist: SessionHistoryResult = client
            .request(
                "session/history",
                SessionHistoryParams {
                    session_id: holder.clone(),
                    after: 0,
                    limit: None,
                    origin: None,
                },
            )
            .await?;
        let notices: Vec<_> = hist
            .events
            .iter()
            .filter(|e| e.kind == "session_notice")
            .collect();
        saw_result = notices.iter().any(|e| {
            e.payload["text"]
                .as_str()
                .is_some_and(|t| t.contains("RESULT_NOTE"))
        });
        saw_job = notices.iter().any(|e| {
            e.payload["text"]
                .as_str()
                .is_some_and(|t| t.contains("JOB_MATCHED") && t.contains(&watch_job_id))
        });
        if saw_result && saw_job {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(saw_result, "missing result_published session_notice");
    assert!(saw_job, "missing job_exited session_notice");

    // Unwatching w_cancel must not stop the real job.
    let job_after: JobInfo = client
        .request(
            "jobs/get",
            JobsGetParams {
                job_id: watch_job_id.clone(),
                session_id: Some(target.clone()),
                caller: None,
                origin: None,
            },
        )
        .await?;
    assert_eq!(job_after.state, "succeeded", "{job_after:?}");

    // Wait briefly and re-read history to confirm no duplicate delivery or second wake.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let hist_before_restart: SessionHistoryResult = client
        .request(
            "session/history",
            SessionHistoryParams {
                session_id: holder.clone(),
                after: 0,
                limit: None,
                origin: None,
            },
        )
        .await?;
    let turn_starts = hist_before_restart
        .events
        .iter()
        .filter(|e| e.kind == "turn_started")
        .count();
    let steered = hist_before_restart
        .events
        .iter()
        .filter(|e| e.kind == "inbox_steered")
        .count();
    let result_notices = hist_before_restart
        .events
        .iter()
        .filter(|e| {
            e.kind == "session_notice"
                && e.payload["text"]
                    .as_str()
                    .is_some_and(|t| t.contains("RESULT_NOTE"))
        })
        .count();
    let job_notices = hist_before_restart
        .events
        .iter()
        .filter(|e| {
            e.kind == "session_notice"
                && e.payload["text"]
                    .as_str()
                    .is_some_and(|t| t.contains("JOB_MATCHED"))
        })
        .count();
    let cancel_notices = hist_before_restart
        .events
        .iter()
        .filter(|e| {
            e.payload["text"]
                .as_str()
                .is_some_and(|t| t.contains("SHOULD_NOT_FIRE"))
        })
        .count();
    assert_eq!(turn_starts, 2, "expected initial turn + single report wake");
    assert_eq!(steered, 0, "notify-only watches must not steer");
    assert_eq!(result_notices, 1, "result notice must fire once");
    assert_eq!(job_notices, 1, "job notice must match only target job");
    assert_eq!(cancel_notices, 0, "cancelled watch must not fire");

    let listed: SessionWatchesResult = client
        .request(
            "session/watches",
            SessionWatchesParams {
                session_id: holder.clone(),
                origin: None,
            },
        )
        .await?;
    let ids: Vec<_> = listed.watches.iter().map(|w| w.id.as_str()).collect();
    assert!(!ids.contains(&w_report.as_str()), "{ids:?}");
    assert!(!ids.contains(&w_cancel.as_str()), "{ids:?}");
    assert!(ids.contains(&w_result.as_str()), "{ids:?}");
    assert!(ids.contains(&w_job.as_str()), "{ids:?}");
    assert!(listed.watches.iter().all(|w| w.scoped));

    drop(holder_sub);
    drop(target_sub);
    drop(client);

    // Unclean restart: already-delivered events must not re-fire, and w_result stays active.
    unsafe { libc::kill(old_pid, libc::SIGKILL) };
    for _ in 0..50 {
        if unsafe { libc::kill(old_pid, 0) } != 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let _ = std::fs::remove_file(&sock);
    let _guard2 = spawn_daemon(&state, &config_path)?;
    let client2 = RpcClient::connect_unix(
        &sock,
        "praxis-w2-watch-test-2",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;
    tokio::time::sleep(Duration::from_millis(500)).await;

    let hist_after_restart: SessionHistoryResult = client2
        .request(
            "session/history",
            SessionHistoryParams {
                session_id: holder.clone(),
                after: 0,
                limit: None,
                origin: None,
            },
        )
        .await?;
    assert_eq!(
        hist_after_restart
            .events
            .iter()
            .filter(|e| e.kind == "session_notice"
                && e.payload["text"]
                    .as_str()
                    .is_some_and(|t| t.contains("RESULT_NOTE")))
            .count(),
        1,
        "restart must not duplicate delivered result notice"
    );
    assert_eq!(
        hist_after_restart
            .events
            .iter()
            .filter(|e| e.kind == "session_notice"
                && e.payload["text"]
                    .as_str()
                    .is_some_and(|t| t.contains("JOB_MATCHED")))
            .count(),
        1,
        "restart must not duplicate delivered job notice"
    );
    assert_eq!(
        hist_after_restart
            .events
            .iter()
            .filter(|e| e.kind == "turn_started")
            .count(),
        2,
        "restart must not wake again"
    );

    // A new result_published after restart still triggers the surviving w_result watch.
    let mut target_sub2 = client2.subscribe_session(&target, 0).await?;
    let target_turn3: TurnStartResult = client2
        .request(
            "turn/start",
            TurnStartParams {
                workspace: ws_str,
                turn: TurnOp::Message("emit post-restart result".into()),
                session_id: Some(target),
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(cfg_str),
                client_msg_id: None,
                origin: None,
                images: Vec::new(),
            },
        )
        .await?;
    gateway.next_request().await?;
    gateway.respond(call(
        "emit2",
        "await praxis.publish('W2 after restart', text='second', files=[(b'world', 'note2.txt')])\n"
            .into(),
    ))?;
    gateway.next_request().await?;
    gateway.respond(final_answer("emitted2"))?;
    wait_turn_finished(&mut target_sub2, &target_turn3.turn_id).await?;

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut result_count = 0;
    while Instant::now() < deadline {
        let hist: SessionHistoryResult = client2
            .request(
                "session/history",
                SessionHistoryParams {
                    session_id: holder.clone(),
                    after: 0,
                    limit: None,
                    origin: None,
                },
            )
            .await?;
        result_count = hist
            .events
            .iter()
            .filter(|e| {
                e.kind == "session_notice"
                    && e.payload["text"]
                        .as_str()
                        .is_some_and(|t| t.contains("RESULT_NOTE"))
            })
            .count();
        if result_count == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(result_count, 2, "surviving watch must fire after restart");
    Ok(())
}

#[tokio::test]
async fn w2_job_wake_and_watch_share_single_delivery() -> Result<()> {
    use praxis::rpc::types::{SessionWatchesParams, SessionWatchesResult};
    let root = TempDir::new()?;
    let mut gateway = StubGateway::start()?;
    let (workspace, state, config_path, _guard) =
        setup_gateway_daemon(&root.path, &gateway.base_url())?;
    let sock = daemon::socket_path(&state);
    let client = RpcClient::connect_unix(
        &sock,
        "praxis-w2-j2-dedup-test",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;
    let ws_str = workspace.display().to_string();
    let cfg_str = config_path.display().to_string();
    let call = |id: &str, code: String| {
        json!([{
            "type": "function_call",
            "name": "python",
            "call_id": id,
            "arguments": json!({"code": code}).to_string()
        }])
    };
    let create = || {
        client.request::<_, SessionCreateResult>(
            "session/create",
            SessionCreateParams {
                workspace: ws_str.clone(),
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(cfg_str.clone()),
                backend: None,
                profile: None,
                worktree: None,
                branch: None,
                origin: None,
            },
        )
    };
    let owner = create().await?.session_id;
    let observer = create().await?.session_id;
    let mut owner_sub = client.subscribe_session(&owner, 0).await?;
    let mut observer_sub = client.subscribe_session(&observer, 0).await?;

    let release = workspace.join("release_j2_w2");
    let owner_t1: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: ws_str.clone(),
                turn: TurnOp::Message("start job and self watches".into()),
                session_id: Some(owner.clone()),
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(cfg_str.clone()),
                client_msg_id: None,
                origin: None,
                images: Vec::new(),
            },
        )
        .await?;
    gateway.next_request().await?;
    gateway.respond(call(
        "setup_owner",
        "j = await praxis.jobs.start('while [ ! -f release_j2_w2 ]; do sleep 0.05; done; echo done', name='shared', wake=True)\n\
         w_self = await praxis.self.watch(on=['job_exited'], wake=True, once=True, source_id=j.id, prompt='SELF_W2_PROMPT')\n\
         w_notify = await praxis.self.watch(on=['job_exited'], wake=False, once=False, source_id=j.id, prompt='SELF_NOTIFY')\n\
         print('IDS', j.id, w_self, w_notify)\n"
            .into(),
    ))?;
    let req = gateway.next_request().await?;
    let out: Value = serde_json::from_str(&call_output(&req)?)?;
    assert_eq!(out["exitCode"], 0, "{out}");
    let line = out["output"]
        .as_str()
        .unwrap()
        .lines()
        .find(|l| l.starts_with("IDS "))
        .unwrap()
        .to_owned();
    let cols: Vec<&str> = line.split_whitespace().collect();
    let job_id = cols[1].to_owned();
    let w_self = cols[2].to_owned();
    let w_notify = cols[3].to_owned();
    gateway.respond(final_answer("owner armed"))?;
    wait_turn_finished(&mut owner_sub, &owner_t1.turn_id).await?;

    let obs_t1: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: ws_str.clone(),
                turn: TurnOp::Message("watch owner job".into()),
                session_id: Some(observer.clone()),
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(cfg_str.clone()),
                client_msg_id: None,
                origin: None,
                images: Vec::new(),
            },
        )
        .await?;
    gateway.next_request().await?;
    gateway.respond(call(
        "setup_obs",
        format!(
            "w_peer = await praxis.session({owner:?}).watch(on=['job_exited'], wake=True, once=True, source_id={job_id:?}, prompt='PEER_W2_PROMPT')\n\
             print('PEER', w_peer)\n"
        ),
    ))?;
    let req = gateway.next_request().await?;
    let out: Value = serde_json::from_str(&call_output(&req)?)?;
    assert_eq!(out["exitCode"], 0, "{out}");
    gateway.respond(final_answer("observer armed"))?;
    wait_turn_finished(&mut observer_sub, &obs_t1.turn_id).await?;

    // Release the job and collect all wake requests for up to ~1s after both expected wakes.
    fs::write(&release, "go\n")?;
    let mut owner_wakes = Vec::new();
    let mut peer_wakes = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut quiet_after = None;
    loop {
        if let Some(q) = quiet_after
            && Instant::now() >= q
        {
            break;
        }
        if Instant::now() >= deadline {
            break;
        }
        let wait = Duration::from_millis(200);
        if let Ok(Ok(req)) = tokio::time::timeout(wait, gateway.next_request()).await {
            let text = req.to_string();
            if text.contains("watch owner job") {
                peer_wakes.push(text);
                gateway.respond(final_answer("peer handled"))?;
            } else {
                owner_wakes.push(text);
                gateway.respond(final_answer("owner handled"))?;
            }
            if !owner_wakes.is_empty() && !peer_wakes.is_empty() && quiet_after.is_none() {
                quiet_after = Some(Instant::now() + Duration::from_millis(800));
            }
        }
    }

    let owner_hist: SessionHistoryResult = client
        .request(
            "session/history",
            SessionHistoryParams {
                session_id: owner.clone(),
                after: 0,
                limit: None,
                origin: None,
            },
        )
        .await?;
    let owner_turn_starts = owner_hist
        .events
        .iter()
        .filter(|e| e.kind == "turn_started")
        .count();
    let owner_job_queued: Vec<_> = owner_hist
        .events
        .iter()
        .filter(|e| e.kind == "inbox_queued")
        .collect();
    let owner_notify = owner_hist
        .events
        .iter()
        .filter(|e| {
            e.kind == "session_notice"
                && e.payload["text"]
                    .as_str()
                    .is_some_and(|t| t.contains("SELF_NOTIFY"))
        })
        .count();
    assert_eq!(
        owner_job_queued.len(),
        1,
        "owner must get exactly 1 queued wake for job {job_id}, got: {owner_job_queued:?}"
    );
    assert_eq!(
        owner_turn_starts,
        2,
        "owner must start 1 initial + 1 wake turn, got {owner_turn_starts} (wakes={})",
        owner_wakes.len()
    );
    assert!(
        owner_wakes[0].contains("SELF_W2_PROMPT"),
        "owner wake must preserve W2 prompt: {}",
        owner_wakes[0]
    );
    assert!(
        owner_wakes[0].contains("praxis.jobs.get"),
        "owner wake must preserve J2 job log reference: {}",
        owner_wakes[0]
    );
    assert_eq!(
        owner_notify, 1,
        "notify-only watch on same session must not be swallowed"
    );
    assert_eq!(
        peer_wakes.len(),
        1,
        "peer session watch must not be swallowed"
    );
    assert!(peer_wakes[0].contains("PEER_W2_PROMPT"));

    let owner_watches: SessionWatchesResult = client
        .request(
            "session/watches",
            SessionWatchesParams {
                session_id: owner,
                origin: None,
            },
        )
        .await?;
    let ids: Vec<_> = owner_watches
        .watches
        .iter()
        .map(|w| w.id.as_str())
        .collect();
    assert!(
        !ids.contains(&w_self.as_str()),
        "once self watch must be deleted: {ids:?}"
    );
    assert!(
        ids.contains(&w_notify.as_str()),
        "non-once notify watch must remain: {ids:?}"
    );
    Ok(())
}

#[tokio::test]
async fn w2_crash_recovery_and_cursor_advance() -> Result<()> {
    use praxis::rpc::types::{SessionWatchesParams, SessionWatchesResult};
    let root = TempDir::new()?;
    let mut gateway = StubGateway::start()?;
    let (workspace, state, config_path, _guard) =
        setup_gateway_daemon(&root.path, &gateway.base_url())?;
    let sock = daemon::socket_path(&state);
    let client = RpcClient::connect_unix(
        &sock,
        "praxis-w2-recovery-test",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;
    let status: praxis::rpc::types::DaemonStatusResult = client
        .request(
            "daemon/status",
            praxis::rpc::types::DaemonStatusParams::default(),
        )
        .await?;
    let old_pid = status.pid as i32;
    let ws_str = workspace.display().to_string();
    let cfg_str = config_path.display().to_string();
    let create = || {
        client.request::<_, SessionCreateResult>(
            "session/create",
            SessionCreateParams {
                workspace: ws_str.clone(),
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(cfg_str.clone()),
                backend: None,
                profile: None,
                worktree: None,
                branch: None,
                origin: None,
            },
        )
    };
    let holder = create().await?.session_id;
    let target = create().await?.session_id;
    let mut holder_sub = client.subscribe_session(&holder, 0).await?;
    let t0: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: ws_str,
                turn: TurnOp::Message("init holder".into()),
                session_id: Some(holder.clone()),
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(cfg_str),
                client_msg_id: None,
                origin: None,
                images: Vec::new(),
            },
        )
        .await?;
    gateway.next_request().await?;
    gateway.respond(final_answer("ready"))?;
    wait_turn_finished(&mut holder_sub, &t0.turn_id).await?;
    drop(holder_sub);
    drop(client);

    // Stop daemon and stage exact post-persist / pre-delete crash states in history.db.
    unsafe { libc::kill(old_pid, libc::SIGKILL) };
    for _ in 0..50 {
        if unsafe { libc::kill(old_pid, 0) } != 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let _ = fs::remove_file(&sock);

    let db = rusqlite::Connection::open(state.join("history.db"))?;
    let has_dedup_table: i64 = db.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='watch_deliveries'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(has_dedup_table, 0, "watch_deliveries table must be removed");

    let c0: i64 = db.query_row("SELECT COALESCE(MAX(rowid), 0) FROM events", [], |r| {
        r.get(0)
    })?;
    let next_seq = |session: &str| -> Result<i64> {
        let s: i64 = db.query_row(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM events WHERE session_id=?1",
            [session],
            |r| r.get(0),
        )?;
        Ok(s)
    };
    let s1 = next_seq(&target)?;
    db.execute(
        "INSERT INTO events(session_id, seq, turn_id, kind, payload) VALUES (?1,?2,'t1','result_published',?3)",
        rusqlite::params![
            target,
            s1,
            json!({"id": "res-1", "title": "Crash result", "artifacts": []}).to_string()
        ],
    )?;
    let c1 = db.last_insert_rowid();
    let s2 = next_seq(&target)?;
    db.execute(
        "INSERT INTO events(session_id, seq, turn_id, kind, payload) VALUES (?1,?2,'t1','agent_report',?3)",
        rusqlite::params![target, s2, json!({"summary": "retry report"}).to_string()],
    )?;
    let c2 = db.last_insert_rowid();
    assert!(c1 > c0 && c2 > c1);

    let w_wake_once = "watch-wake-once-crash";
    let w_notify_once = "watch-notify-once-crash";
    let w_cursor = "watch-cursor-advance";
    let w_retry = "watch-retry-transient";
    let now = 1_700_000_000_000i64;
    db.execute(
        "INSERT INTO watches(id, holder, target, on_kinds, wake, once, setter_depth, source_id, prompt, last_cursor, created_at, scoped)
         VALUES (?1,?2,?3,'[\"result_published\"]',1,1,0,NULL,'CRASH_WAKE',?4,?5,1),
                (?6,?2,?3,'[\"result_published\"]',0,1,0,NULL,'CRASH_NOTIFY',?4,?5,1),
                (?7,?2,?3,'[\"result_published\"]',0,0,0,'only-other','SKIP_ME',?4,?5,1),
                (?8,?2,?3,'[\"agent_report\"]',1,1,0,NULL,'RETRY_REPORT',?9,?5,1)",
        rusqlite::params![
            w_wake_once,
            holder,
            target,
            c0,
            now,
            w_notify_once,
            w_cursor,
            w_retry,
            c1,
        ],
    )?;

    // Simulate crash right after inbox_queued / session_notice committed, before watch delete.
    let wake_from = format!("watch:{w_wake_once}:{c1}");
    let hs1 = next_seq(&holder)?;
    db.execute(
        "INSERT INTO events(session_id, seq, turn_id, kind, payload) VALUES (?1,?2,'inbox','inbox_queued',?3)",
        rusqlite::params![
            holder,
            hs1,
            json!({"text": "CRASH_WAKE", "from": wake_from, "depth": 0, "sender_turn": ""}).to_string()
        ],
    )?;
    let notify_from = format!("watch:{w_notify_once}");
    let hs2 = next_seq(&holder)?;
    db.execute(
        "INSERT INTO events(session_id, seq, turn_id, kind, payload) VALUES (?1,?2,'watch','session_notice',?3)",
        rusqlite::params![
            holder,
            hs2,
            json!({
                "text": "CRASH_NOTIFY",
                "level": "info",
                "from": notify_from,
                "source_session": target,
                "source_kind": "result_published",
                "source_turn": "t1",
                "source_cursor": c1,
                "source_id": null,
                "created_at": now,
            })
            .to_string()
        ],
    )?;

    // Hold the foreground lock on holder so w_retry hits a real transient error and retains last_cursor.
    let lock_dir = state.join("locks");
    fs::create_dir_all(&lock_dir)?;
    let fg_lock = fs::File::create(lock_dir.join(format!("{holder}.lock")))?;
    fg_lock.try_lock()?;

    let _guard2 = spawn_daemon(&state, &config_path)?;
    let client2 = RpcClient::connect_unix(
        &sock,
        "praxis-w2-recovery-test-2",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;

    // Wait >2 scheduler ticks while foreground lock is held.
    tokio::time::sleep(Duration::from_millis(650)).await;

    let listed: SessionWatchesResult = client2
        .request(
            "session/watches",
            SessionWatchesParams {
                session_id: holder.clone(),
                origin: None,
            },
        )
        .await?;
    let ids: Vec<_> = listed.watches.iter().map(|w| w.id.as_str()).collect();
    assert!(
        !ids.contains(&w_wake_once),
        "recovered once wake watch must be deleted: {ids:?}"
    );
    assert!(
        !ids.contains(&w_notify_once),
        "recovered once notify watch must be deleted: {ids:?}"
    );
    assert!(ids.contains(&w_cursor), "{ids:?}");
    assert!(
        ids.contains(&w_retry),
        "transient failure must keep retry watch alive: {ids:?}"
    );

    let cursor_val: i64 = db.query_row(
        "SELECT last_cursor FROM watches WHERE id=?1",
        [w_cursor],
        |r| r.get(0),
    )?;
    assert!(
        cursor_val >= c2,
        "non-matching events must advance last_cursor ({cursor_val} < {c2})"
    );
    let retry_cursor: i64 = db.query_row(
        "SELECT last_cursor FROM watches WHERE id=?1",
        [w_retry],
        |r| r.get(0),
    )?;
    assert_eq!(
        retry_cursor, c1,
        "transient failure must not advance last_cursor"
    );

    let hist_mid: SessionHistoryResult = client2
        .request(
            "session/history",
            SessionHistoryParams {
                session_id: holder.clone(),
                after: 0,
                limit: None,
                origin: None,
            },
        )
        .await?;
    assert_eq!(
        hist_mid
            .events
            .iter()
            .filter(|e| e.kind == "inbox_queued" && e.payload["from"] == wake_from)
            .count(),
        1,
        "recovered wake must not duplicate inbox_queued"
    );
    assert_eq!(
        hist_mid
            .events
            .iter()
            .filter(|e| e.kind == "session_notice" && e.payload["from"] == notify_from)
            .count(),
        1,
        "recovered notify must not duplicate session_notice"
    );
    assert_eq!(
        hist_mid
            .events
            .iter()
            .filter(|e| e.kind == "turn_started")
            .count(),
        1,
        "no new turn should start while recovered / locked"
    );

    // Release foreground lock: w_retry must now deliver once and delete itself.
    drop(fg_lock);
    let retry_req = gateway.next_request().await?;
    assert!(
        retry_req.to_string().contains("RETRY_REPORT"),
        "{retry_req}"
    );
    gateway.respond(final_answer("retried ok"))?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        let listed: SessionWatchesResult = client2
            .request(
                "session/watches",
                SessionWatchesParams {
                    session_id: holder.clone(),
                    origin: None,
                },
            )
            .await?;
        if !listed.watches.iter().any(|w| w.id == w_retry) {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Err("retry watch was not deleted after delivering".into())
}

#[tokio::test]
async fn r2_portable_export_preview_cancel_and_import() -> Result<()> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use praxis::rpc::types::{
        ArtifactReadResult, ArtifactsListParams, ArtifactsListResult, ArtifactsReadParams,
        ImageInput, JobsListParams, JobsListResult, SessionExportParams, SessionExportResult,
        SessionImportParams, SessionImportPreviewParams, SessionImportPreviewResult,
        SessionImportResult, SessionWatchesParams, SessionWatchesResult, SessionsListResult,
    };

    let src_root = TempDir::new()?;
    let mut gateway = StubGateway::start()?;
    let (src_ws, src_state, src_cfg, src_guard) =
        setup_gateway_daemon(&src_root.path, &gateway.base_url())?;
    let src_sock = daemon::socket_path(&src_state);
    let src_client = RpcClient::connect_unix(
        &src_sock,
        "praxis-r2-src",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;
    let src_ws_str = src_ws.display().to_string();
    let src_cfg_str = src_cfg.display().to_string();
    let call = |id: &str, code: String| {
        json!([{
            "type": "function_call",
            "name": "python",
            "call_id": id,
            "arguments": json!({"code": code}).to_string()
        }])
    };

    // Build a real 1x1 PNG image so images::store accepts and stores it under blobs/.
    let mut png_bytes = Vec::new();
    image::RgbaImage::from_pixel(1, 1, image::Rgba([10, 20, 30, 255])).write_to(
        &mut std::io::Cursor::new(&mut png_bytes),
        image::ImageFormat::Png,
    )?;
    let png_b64 = STANDARD.encode(&png_bytes);

    // Turn 1: message with image, named artifact, failed execution log, and active job + watch.
    let t1: TurnStartResult = src_client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: src_ws_str.clone(),
                turn: TurnOp::Message("produce media, failure, job".into()),
                session_id: None,
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(src_cfg_str.clone()),
                client_msg_id: None,
                origin: None,
                images: vec![ImageInput {
                    mime: "image/png".into(),
                    data: png_b64.clone(),
                    name: Some("pixel.png".into()),
                }],
            },
        )
        .await?;
    let src_session = t1.session_id.clone();
    let mut src_sub = src_client.subscribe_session(&src_session, 0).await?;
    gateway.next_request().await?;
    gateway.respond(call(
        "prep",
        "await praxis.ui.table(['score'], [[42]], title='metrics')\n\
         await praxis.ui.panel('summary', body='complete')\n\
         await praxis.artifacts.add(b'csv,val\\n1,2\\n', name='report.csv', mime='text/csv')\n\
         await praxis.jobs.start('sleep 60', name='live-job', wake=True)\n\
         await praxis.self.watch(on=['job_exited'], wake=False, prompt='LIVE_WATCH')\n\
         raise RuntimeError('boom failure detail')\n"
            .into(),
    ))?;
    let req = gateway.next_request().await?;
    assert!(call_output(&req)?.contains("boom failure detail"), "{req}");
    gateway.respond(final_answer("first turn done"))?;
    wait_turn_finished(&mut src_sub, &t1.turn_id).await?;

    // Turn 2: leave an unanswered decision_opened pending.
    let t2: TurnStartResult = src_client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: src_ws_str.clone(),
                turn: TurnOp::Message("ask and leave pending".into()),
                session_id: Some(src_session.clone()),
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(src_cfg_str.clone()),
                client_msg_id: None,
                origin: None,
                images: Vec::new(),
            },
        )
        .await?;
    gateway.next_request().await?;
    gateway.respond(call(
        "ask",
        "await praxis.ask_user([{'question': 'Proceed?', 'options': [{'label': 'yes'}, {'label': 'no'}]}])\n"
            .into(),
    ))?;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let hist: SessionHistoryResult = src_client
            .request(
                "session/history",
                SessionHistoryParams {
                    session_id: src_session.clone(),
                    after: 0,
                    limit: None,
                    origin: None,
                },
            )
            .await?;
        if hist.events.iter().any(|e| e.kind == "decision_opened") {
            break;
        }
        if Instant::now() >= deadline {
            return Err("timed out waiting for decision_opened".into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let bundle_dir = tempfile::Builder::new()
        .prefix("prx-bundle-")
        .tempdir_in("/tmp")?;
    let bundle_with = bundle_dir.path().join("with_artifacts.json");
    let bundle_without = bundle_dir.path().join("without_artifacts.json");

    // Export with artifacts via CLI, and without artifacts via RPC.
    let bin = env!("CARGO_BIN_EXE_praxis");
    let exported_cli = Command::new(bin)
        .args([
            "--state-dir",
            &src_state.display().to_string(),
            "session",
            &src_session,
            "export",
            "--output",
            &bundle_with.display().to_string(),
            "--json",
        ])
        .output()?;
    assert!(
        exported_cli.status.success(),
        "export cli failed: stderr={}",
        String::from_utf8_lossy(&exported_cli.stderr)
    );
    let exp_with: SessionExportResult = serde_json::from_slice(&exported_cli.stdout)?;
    assert_eq!(exp_with.included_images, 1);
    assert!(exp_with.included_artifacts >= 2, "{exp_with:?}");
    assert_eq!(exp_with.excluded.pending_decisions, 1);
    assert_eq!(exp_with.excluded.active_jobs, 1);
    assert_eq!(exp_with.excluded.watches, 1);
    assert!(!exp_with.sensitive_content_warning.is_empty());

    // Inject an unknown third-party field to prove it is ignored and never executed.
    let mut bundle_json: Value = serde_json::from_slice(&fs::read(&bundle_with)?)?;
    bundle_json["third_party_cmd"] = json!("echo should-never-run");
    fs::write(&bundle_with, serde_json::to_vec_pretty(&bundle_json)?)?;
    let img_sha = bundle_json["images"][0]["sha256"]
        .as_str()
        .unwrap()
        .to_owned();

    let exp_without: SessionExportResult = src_client
        .request(
            "session/export",
            SessionExportParams {
                session_id: src_session.clone(),
                output: bundle_without.display().to_string(),
                include_artifacts: false,
                through_turn: Some(t2.turn_id.clone()),
                workspace: Some(src_ws_str.clone()),
                origin: None,
            },
        )
        .await?;
    assert_eq!(exp_without.included_images, 0);
    assert_eq!(exp_without.missing_images.len(), 1);
    assert_eq!(exp_without.included_artifacts, 0);
    assert!(exp_without.missing_artifacts.len() >= 2, "{exp_without:?}");

    // Source session remains intact: decision still pending, job still running, watch still active.
    let src_jobs: JobsListResult = src_client
        .request(
            "jobs/list",
            JobsListParams {
                session_id: Some(src_session.clone()),
                state: None,
                caller: None,
                origin: None,
            },
        )
        .await?;
    assert!(src_jobs.jobs.iter().any(|j| j.state == "running"));

    // Tear down source daemon and delete source workspace completely.
    drop(src_sub);
    drop(src_client);
    drop(src_guard);
    fs::remove_dir_all(&src_ws)?;
    assert!(!src_ws.exists());

    // Start an isolated destination daemon in a fresh workspace with a sentinel file.
    let dst_root = TempDir::new()?;
    let (dst_ws, dst_state, _dst_cfg, _dst_guard) =
        setup_gateway_daemon(&dst_root.path, &gateway.base_url())?;
    let sentinel = dst_ws.join("keep.txt");
    fs::write(&sentinel, "untouched\n")?;
    let dst_sock = daemon::socket_path(&dst_state);
    let dst_client = RpcClient::connect_unix(
        &dst_sock,
        "praxis-r2-dst",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;

    // 1. Preview via CLI reports unavailable source, missing=0, excluded counts, warning, unknown field, and creates no session.
    let preview_out = Command::new(bin)
        .args([
            "--state-dir",
            &dst_state.display().to_string(),
            "import-preview",
            &bundle_with.display().to_string(),
            "--workspace",
            &dst_ws.display().to_string(),
            "--json",
        ])
        .output()?;
    assert!(
        preview_out.status.success(),
        "preview failed: {}",
        String::from_utf8_lossy(&preview_out.stderr)
    );
    let preview: SessionImportPreviewResult = serde_json::from_slice(&preview_out.stdout)?;
    assert!(!preview.source_workspace_available);
    assert_eq!(preview.session_count, 1);
    assert_eq!(preview.included_images, 1);
    assert!(preview.missing_images.is_empty());
    assert!(preview.included_artifacts >= 2);
    assert_eq!(preview.excluded.pending_decisions, 1);
    assert_eq!(preview.excluded.active_jobs, 1);
    assert_eq!(preview.excluded.watches, 1);
    assert!(
        preview
            .unknown_fields_ignored
            .contains(&"third_party_cmd".to_owned())
    );
    let sessions_after_preview: SessionsListResult = dst_client
        .request(
            "sessions/list",
            SessionsListParams {
                all: Some(true),
                ..Default::default()
            },
        )
        .await?;
    assert!(sessions_after_preview.sessions.is_empty());

    // 2. Cancelling CLI import prompt creates no session.
    let mut cancel_child = Command::new(bin)
        .args([
            "--state-dir",
            &dst_state.display().to_string(),
            "import",
            &bundle_with.display().to_string(),
            "--workspace",
            &dst_ws.display().to_string(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    cancel_child.stdin.take().unwrap().write_all(b"n\n")?;
    let cancel_out = cancel_child.wait_with_output()?;
    assert!(cancel_out.status.success());
    assert!(String::from_utf8_lossy(&cancel_out.stdout).contains("cancelled"));
    let sessions_after_cancel: SessionsListResult = dst_client
        .request(
            "sessions/list",
            SessionsListParams {
                all: Some(true),
                ..Default::default()
            },
        )
        .await?;
    assert!(sessions_after_cancel.sessions.is_empty());

    // 3. Confirmed import via CLI creates a fresh session with readable image, artifact, and failed log, and zero live actions.
    let import_out = Command::new(bin)
        .args([
            "--state-dir",
            &dst_state.display().to_string(),
            "import",
            &bundle_with.display().to_string(),
            "--workspace",
            &dst_ws.display().to_string(),
            "--yes",
            "--json",
        ])
        .output()?;
    assert!(
        import_out.status.success(),
        "import failed: {}",
        String::from_utf8_lossy(&import_out.stderr)
    );
    let imported: SessionImportResult = serde_json::from_slice(&import_out.stdout)?;
    assert_ne!(imported.session_id, src_session);
    assert_eq!(imported.imported_images, 1);
    assert!(imported.imported_artifacts >= 2);
    assert!(
        imported
            .unknown_fields_ignored
            .contains(&"third_party_cmd".to_owned())
    );

    let blob: SessionBlobResult = dst_client
        .request(
            "session/blob",
            SessionBlobParams {
                session_id: imported.session_id.clone(),
                sha256: img_sha.clone(),
                origin: None,
            },
        )
        .await?;
    assert_eq!(blob.mime, "image/png");
    assert_eq!(blob.data, png_b64);

    let arts: ArtifactsListResult = dst_client
        .request(
            "artifacts/list",
            ArtifactsListParams {
                session_id: imported.session_id.clone(),
                turn_id: None,
                caller: None,
                origin: None,
            },
        )
        .await?;
    let csv = arts
        .artifacts
        .iter()
        .find(|a| a.name.as_deref() == Some("report.csv"))
        .expect("imported report.csv must exist");
    let csv_read: ArtifactReadResult = dst_client
        .request(
            "artifacts/read",
            ArtifactsReadParams {
                reference: csv.id.clone(),
                session_id: Some(imported.session_id.clone()),
                offset: 0,
                limit: None,
                caller: None,
                origin: None,
            },
        )
        .await?;
    assert_eq!(STANDARD.decode(&csv_read.data)?, b"csv,val\n1,2\n");

    let dst_hist: SessionHistoryResult = dst_client
        .request(
            "session/history",
            SessionHistoryParams {
                session_id: imported.session_id.clone(),
                after: 0,
                limit: None,
                origin: None,
            },
        )
        .await?;
    assert!(
        dst_hist
            .events
            .iter()
            .any(|e| e.kind == "execution_finished"
                && e.payload.to_string().contains("boom failure detail"))
    );
    for kind in ["ui_table", "ui_panel", "artifact_added"] {
        let record = dst_hist
            .events
            .iter()
            .find(|e| e.kind == kind)
            .unwrap_or_else(|| panic!("lost {kind}"));
        assert_eq!(record.payload["session_id"], imported.session_id, "{kind}");
    }
    for forbidden in [
        "decision_opened",
        "decision_resolved",
        "question_asked",
        "job_started",
        "job_exited",
        "inbox_queued",
        "mode_changed",
        "sandbox_changed",
    ] {
        assert!(
            dst_hist.events.iter().all(|e| e.kind != forbidden),
            "forbidden event {forbidden} leaked into imported session"
        );
    }
    assert!(
        dst_hist
            .events
            .iter()
            .all(|e| e.payload.get("origin").is_none())
    );
    let dst_jobs: JobsListResult = dst_client
        .request(
            "jobs/list",
            JobsListParams {
                session_id: Some(imported.session_id.clone()),
                state: None,
                caller: None,
                origin: None,
            },
        )
        .await?;
    assert!(dst_jobs.jobs.is_empty());
    let dst_watches: SessionWatchesResult = dst_client
        .request(
            "session/watches",
            SessionWatchesParams {
                session_id: imported.session_id.clone(),
                origin: None,
            },
        )
        .await?;
    assert!(dst_watches.watches.is_empty());
    let dst_pending: SessionPendingResult = dst_client
        .request(
            "session/pending",
            SessionIdParams {
                session_id: imported.session_id.clone(),
                workspace: None,
                config: None,
                origin: None,
            },
        )
        .await?;
    assert!(dst_pending.pending.is_empty());
    assert_eq!(fs::read_to_string(&sentinel)?, "untouched\n");
    assert_eq!(fs::read_dir(&dst_ws)?.count(), 1);

    // 4. Bundle exported without artifacts previews missing attachments and imports cleanly without dangling blobs.
    let dst_ws_str = dst_ws.display().to_string();
    let preview_no: SessionImportPreviewResult = dst_client
        .request(
            "session/importPreview",
            SessionImportPreviewParams {
                source: bundle_without.display().to_string(),
                workspace: dst_ws_str.clone(),
                origin: None,
            },
        )
        .await?;
    assert_eq!(preview_no.included_images, 0);
    assert_eq!(preview_no.missing_images.len(), 1);
    assert_eq!(preview_no.included_artifacts, 0);
    assert!(preview_no.missing_artifacts.len() >= 2);

    let imported_no: SessionImportResult = dst_client
        .request(
            "session/import",
            SessionImportParams {
                source: bundle_without.display().to_string(),
                workspace: dst_ws_str,
                origin: None,
            },
        )
        .await?;
    assert_eq!(imported_no.imported_images, 0);
    assert_eq!(imported_no.missing_images.len(), 1);
    assert_eq!(imported_no.imported_artifacts, 0);
    assert!(imported_no.missing_artifacts.len() >= 2);
    let arts_no: ArtifactsListResult = dst_client
        .request(
            "artifacts/list",
            ArtifactsListParams {
                session_id: imported_no.session_id.clone(),
                turn_id: None,
                caller: None,
                origin: None,
            },
        )
        .await?;
    assert!(arts_no.artifacts.is_empty());
    let dst_hist_no: SessionHistoryResult = dst_client
        .request(
            "session/history",
            SessionHistoryParams {
                session_id: imported_no.session_id,
                after: 0,
                limit: None,
                origin: None,
            },
        )
        .await?;
    assert!(
        dst_hist_no
            .events
            .iter()
            .any(|e| { e.kind == "artifact_added" && e.payload["missing"] == json!(true) })
    );
    Ok(())
}

#[tokio::test]
async fn workspace_file_read_respects_boundaries_and_revision() -> Result<()> {
    use base64::Engine as _;

    let root = TempDir::new()?;
    let (ws, state, _cfg, _guard) = setup_gateway_daemon(&root.path, "http://127.0.0.1:9")?;
    let nested = ws.join("笔记 目录");
    fs::create_dir_all(&nested)?;
    let target = nested.join("测试 计划.md");
    let body = "第一行\n第二行\n";
    fs::write(&target, body)?;

    let outside = root.path.join("outside.txt");
    fs::write(&outside, "secret")?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, ws.join("escape.txt"))?;

    let big = ws.join("huge.bin");
    fs::write(&big, vec![b'a'; MAX_FILE_RPC_BYTES + 1])?;

    let sock = daemon::socket_path(&state);
    let client =
        RpcClient::connect_unix(&sock, "praxis-f1a", "0.1.0", Some(build_id().into())).await?;
    let ws_str = ws.display().to_string();

    for (op, file, fields) in [
        (
            "word_write",
            "draft.docx",
            json!({"blocks":["hello",{"table":[["a","b"]]}]}),
        ),
        (
            "excel_write",
            "report.xlsx",
            json!({"sheets":[{"name":"One","rows":[["x",10]]},{"name":"Two","rows":[["y",20]]}]}),
        ),
        (
            "slides_write",
            "report.pptx",
            json!({"slides":[{"title":"Slides","bullets":["x"]}]}),
        ),
        (
            "pdf_write",
            "draft.pdf",
            json!({"pages":["first","second"]}),
        ),
    ] {
        let mut values = fields;
        values["op"] = json!(op);
        values["path"] = json!(ws.join(file));
        praxis_documents::execute(values)?;
        let preview:Value=client.request("workspace/documentPreview",json!({"workspace":ws_str,"path":file,"page":if op=="pdf_write"{2}else{1},"sheet":"Two"})).await?;
        match op {
            "excel_write" => assert_eq!(preview["content"]["rows"][0][0], "y"),
            "word_write" => assert_eq!(preview["content"]["blocks"][1]["table"][0][0], "a"),
            "slides_write" => assert_eq!(preview["content"]["slide"]["text"][0], "Slides"),
            _ => {
                assert_eq!(preview["pages"], 2);
                assert!(preview["png"].as_str().unwrap().starts_with("iVBOR"));
            }
        }
    }
    assert!(
        client
            .request::<_, Value>(
                "workspace/documentPreview",
                json!({"workspace":ws_str,"path":"../outside.txt","page":1})
            )
            .await
            .is_err()
    );
    let before: praxis::rpc::types::SessionsListResult = client
        .request(
            "sessions/list",
            SessionsListParams {
                workspace: Some(ws_str.clone()),
                all: None,
                config: None,
                origin: None,
                include_archived: None,
            },
        )
        .await?;

    let read: WorkspaceFileReadResult = client
        .request(
            "workspace/fileRead",
            WorkspaceFileReadParams {
                workspace: ws_str.clone(),
                path: "./笔记 目录/测试 计划.md".into(),
                origin: None,
                if_revision: None,
            },
        )
        .await?;
    assert!(!read.unchanged);
    assert_eq!(read.path, "笔记 目录/测试 计划.md");
    let decoded =
        base64::engine::general_purpose::STANDARD.decode(read.bytes_base64.expect("file bytes"))?;
    assert_eq!(std::str::from_utf8(&decoded)?, body);

    let unchanged: WorkspaceFileReadResult = client
        .request(
            "workspace/fileRead",
            WorkspaceFileReadParams {
                workspace: ws_str.clone(),
                path: "笔记 目录/测试 计划.md".into(),
                origin: None,
                if_revision: Some(read.revision.clone()),
            },
        )
        .await?;
    assert!(unchanged.unchanged);
    assert!(unchanged.bytes_base64.is_none());
    assert_eq!(unchanged.revision, read.revision);

    let err_parent = client
        .request::<_, WorkspaceFileReadResult>(
            "workspace/fileRead",
            WorkspaceFileReadParams {
                workspace: ws_str.clone(),
                path: "../outside.txt".into(),
                origin: None,
                if_revision: None,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(
        praxis::rpc::client::rpc_error_code(&err_parent).as_deref(),
        Some("denied")
    );

    #[cfg(unix)]
    {
        // Local owner (`origin: None`) can read a workspace symlink for preview.
        let read_link: WorkspaceFileReadResult = client
            .request(
                "workspace/fileRead",
                WorkspaceFileReadParams {
                    workspace: ws_str.clone(),
                    path: "escape.txt".into(),
                    origin: None,
                    if_revision: None,
                },
            )
            .await?;
        let decoded_link = base64::engine::general_purpose::STANDARD
            .decode(read_link.bytes_base64.expect("symlink bytes"))?;
        assert_eq!(std::str::from_utf8(&decoded_link)?, "secret");

        // Remote origins must still be rejected when a symlink escapes the workspace.
        let err_remote_link = client
            .request::<_, WorkspaceFileReadResult>(
                "workspace/fileRead",
                WorkspaceFileReadParams {
                    workspace: ws_str.clone(),
                    path: "escape.txt".into(),
                    origin: Some(praxis::rpc::types::Origin {
                        channel: "feishu:c1".into(),
                        user: "u1".into(),
                    }),
                    if_revision: None,
                },
            )
            .await
            .unwrap_err();
        assert_eq!(
            praxis::rpc::client::rpc_error_code(&err_remote_link).as_deref(),
            Some("denied")
        );

        let fifo = ws.join("no-writer.pipe");
        let c_path = std::ffi::CString::new(fifo.to_string_lossy().as_bytes())?;
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
        let err_fifo = tokio::time::timeout(
            Duration::from_secs(2),
            client.request::<_, WorkspaceFileReadResult>(
                "workspace/fileRead",
                WorkspaceFileReadParams {
                    workspace: ws_str.clone(),
                    path: "no-writer.pipe".into(),
                    origin: None,
                    if_revision: None,
                },
            ),
        )
        .await
        .expect("reading FIFO without writer must not block")
        .unwrap_err();
        assert_eq!(
            praxis::rpc::client::rpc_error_code(&err_fifo).as_deref(),
            Some("invalid")
        );
    }

    // Absolute path inside canonical workspace root resolves to its workspace-relative path.
    let abs_inside = ws.canonicalize()?.join("笔记 目录/测试 计划.md");
    let read_abs_inside: WorkspaceFileReadResult = client
        .request(
            "workspace/fileRead",
            WorkspaceFileReadParams {
                workspace: ws_str.clone(),
                path: abs_inside.display().to_string(),
                origin: None,
                if_revision: None,
            },
        )
        .await?;
    assert_eq!(read_abs_inside.path, "笔记 目录/测试 计划.md");

    // Local owner (`origin: None`) can preview external absolute paths read-only.
    let read_abs_outside: WorkspaceFileReadResult = client
        .request(
            "workspace/fileRead",
            WorkspaceFileReadParams {
                workspace: ws_str.clone(),
                path: outside.display().to_string(),
                origin: None,
                if_revision: None,
            },
        )
        .await?;
    let decoded_outside = base64::engine::general_purpose::STANDARD
        .decode(read_abs_outside.bytes_base64.expect("outside bytes"))?;
    assert_eq!(std::str::from_utf8(&decoded_outside)?, "secret");

    // Remote origins must still be denied external absolute paths.
    let err_remote_abs = client
        .request::<_, WorkspaceFileReadResult>(
            "workspace/fileRead",
            WorkspaceFileReadParams {
                workspace: ws_str.clone(),
                path: outside.display().to_string(),
                origin: Some(praxis::rpc::types::Origin {
                    channel: "feishu:c1".into(),
                    user: "u1".into(),
                }),
                if_revision: None,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(
        praxis::rpc::client::rpc_error_code(&err_remote_abs).as_deref(),
        Some("denied")
    );

    let err_big = client
        .request::<_, WorkspaceFileReadResult>(
            "workspace/fileRead",
            WorkspaceFileReadParams {
                workspace: ws_str.clone(),
                path: "huge.bin".into(),
                origin: None,
                if_revision: None,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(
        praxis::rpc::client::rpc_error_code(&err_big).as_deref(),
        Some("limit")
    );

    let err_missing = client
        .request::<_, WorkspaceFileReadResult>(
            "workspace/fileRead",
            WorkspaceFileReadParams {
                workspace: ws_str.clone(),
                path: "missing.md".into(),
                origin: None,
                if_revision: None,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(
        praxis::rpc::client::rpc_error_code(&err_missing).as_deref(),
        Some("not_found")
    );

    let after: praxis::rpc::types::SessionsListResult = client
        .request(
            "sessions/list",
            SessionsListParams {
                workspace: Some(ws_str),
                all: None,
                config: None,
                origin: None,
                include_archived: None,
            },
        )
        .await?;
    assert_eq!(before.sessions.len(), after.sessions.len());
    Ok(())
}

#[tokio::test]
async fn workspace_file_write_enforces_conflict_save_as_perms_and_origin() -> Result<()> {
    use base64::Engine as _;
    use praxis::rpc::types::{Origin, WorkspaceFileWriteParams, WorkspaceFileWriteResult};

    let root = TempDir::new()?;
    let (ws, state, _cfg, _guard) = setup_gateway_daemon(&root.path, "http://127.0.0.1:9")?;
    let target = ws.join("script.sh");
    let original = b"\xef\xbb\xbf#!/bin/sh\r\necho hi\r\n";
    fs::write(&target, original)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&target, fs::Permissions::from_mode(0o755))?;
    }

    let sock = daemon::socket_path(&state);
    let client_a =
        RpcClient::connect_unix(&sock, "praxis-f3a-a", "0.1.0", Some(build_id().into())).await?;
    let client_b =
        RpcClient::connect_unix(&sock, "praxis-f3a-b", "0.1.0", Some(build_id().into())).await?;
    let ws_str = ws.display().to_string();

    let r_a: WorkspaceFileReadResult = client_a
        .request(
            "workspace/fileRead",
            WorkspaceFileReadParams {
                workspace: ws_str.clone(),
                path: "script.sh".into(),
                origin: None,
                if_revision: None,
            },
        )
        .await?;
    let r_b: WorkspaceFileReadResult = client_b
        .request(
            "workspace/fileRead",
            WorkspaceFileReadParams {
                workspace: ws_str.clone(),
                path: "script.sh".into(),
                origin: None,
                if_revision: None,
            },
        )
        .await?;
    assert_eq!(r_a.revision, r_b.revision);

    // Client A saves CRLF+BOM content; executable mode must stay 0o755.
    let updated_a = b"\xef\xbb\xbf#!/bin/sh\r\necho from-a\r\n";
    let w_a: WorkspaceFileWriteResult = client_a
        .request(
            "workspace/fileWrite",
            WorkspaceFileWriteParams {
                workspace: ws_str.clone(),
                path: "script.sh".into(),
                expected_revision: Some(r_a.revision.clone()),
                bytes_base64: base64::engine::general_purpose::STANDARD.encode(updated_a),
                origin: None,
            },
        )
        .await?;
    assert_ne!(w_a.revision, r_a.revision);
    assert_eq!(fs::read(&target)?, updated_a);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = fs::metadata(&target)?.permissions().mode() & 0o777;
        assert_eq!(mode, 0o755);
    }

    // Client B tries to save with stale revision -> conflict, disk stays A.
    let err_conflict = client_b
        .request::<_, WorkspaceFileWriteResult>(
            "workspace/fileWrite",
            WorkspaceFileWriteParams {
                workspace: ws_str.clone(),
                path: "script.sh".into(),
                expected_revision: Some(r_b.revision),
                bytes_base64: base64::engine::general_purpose::STANDARD.encode(b"from-b"),
                origin: None,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(
        praxis::rpc::client::rpc_error_code(&err_conflict).as_deref(),
        Some("conflict")
    );
    assert_eq!(fs::read(&target)?, updated_a);

    // Save-As rejects existing file, rejects escaping parent, and creates new file.
    let err_exists = client_a
        .request::<_, WorkspaceFileWriteResult>(
            "workspace/fileWrite",
            WorkspaceFileWriteParams {
                workspace: ws_str.clone(),
                path: "script.sh".into(),
                expected_revision: None,
                bytes_base64: base64::engine::general_purpose::STANDARD.encode(b"clobber"),
                origin: None,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(
        praxis::rpc::client::rpc_error_code(&err_exists).as_deref(),
        Some("conflict")
    );

    let err_escape = client_a
        .request::<_, WorkspaceFileWriteResult>(
            "workspace/fileWrite",
            WorkspaceFileWriteParams {
                workspace: ws_str.clone(),
                path: "../escape-new.txt".into(),
                expected_revision: None,
                bytes_base64: base64::engine::general_purpose::STANDARD.encode(b"nope"),
                origin: None,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(
        praxis::rpc::client::rpc_error_code(&err_escape).as_deref(),
        Some("denied")
    );

    let saved_new: WorkspaceFileWriteResult = client_a
        .request(
            "workspace/fileWrite",
            WorkspaceFileWriteParams {
                workspace: ws_str.clone(),
                path: "copy.sh".into(),
                expected_revision: None,
                bytes_base64: base64::engine::general_purpose::STANDARD.encode(b"copy"),
                origin: None,
            },
        )
        .await?;
    assert_eq!(saved_new.path, "copy.sh");
    assert_eq!(fs::read(ws.join("copy.sh"))?, b"copy");

    // Any write carrying `origin` is denied in v1.
    let err_origin = client_a
        .request::<_, WorkspaceFileWriteResult>(
            "workspace/fileWrite",
            WorkspaceFileWriteParams {
                workspace: ws_str,
                path: "copy.sh".into(),
                expected_revision: Some(saved_new.revision),
                bytes_base64: base64::engine::general_purpose::STANDARD.encode(b"remote"),
                origin: Some(Origin {
                    channel: "feishu".into(),
                    user: "u1".into(),
                }),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(
        praxis::rpc::client::rpc_error_code(&err_origin).as_deref(),
        Some("denied")
    );
    assert_eq!(fs::read(ws.join("copy.sh"))?, b"copy");
    Ok(())
}

#[tokio::test]
async fn f6a_remote_isolation_and_readonly_origin_file_access() -> Result<()> {
    use base64::Engine as _;
    use praxis::rpc::types::{Origin, WorkspaceFileWriteParams, WorkspaceFileWriteResult};

    let root = TempDir::new()?;
    let extra = "\n[[remote]]\nchannel = \"feishu\"\nuser = \"reader\"\nallow = [\"read\"]\n";
    let (ws_remote, state, _cfg, _guard) =
        setup_gateway_daemon_with(&root.path, "http://127.0.0.1:9", extra)?;
    let ws_local = root.path.join("local-ws");
    fs::create_dir_all(&ws_local)?;
    fs::write(ws_local.join("note.md"), b"LOCAL-ONLY")?;
    fs::write(ws_remote.join("note.md"), b"REMOTE-ONLY")?;
    fs::write(root.path.join("outside.md"), b"SECRET")?;

    // Trust only `ws_remote`, leaving `ws_local` untrusted for the read-only origin.
    praxis::config::set_project_trust(&state, &ws_remote, true)?;

    let sock = daemon::socket_path(&state);
    let client =
        RpcClient::connect_unix(&sock, "praxis-f6a", "0.1.0", Some(build_id().into())).await?;
    let ws_remote_str = ws_remote.display().to_string();
    let ws_local_str = ws_local.display().to_string();

    // 1. Opening and saving `note.md` against `ws_remote` never touches `ws_local/note.md`.
    let remote_read: WorkspaceFileReadResult = client
        .request(
            "workspace/fileRead",
            WorkspaceFileReadParams {
                workspace: ws_remote_str.clone(),
                path: "note.md".into(),
                origin: None,
                if_revision: None,
            },
        )
        .await?;
    let remote_bytes =
        base64::engine::general_purpose::STANDARD.decode(remote_read.bytes_base64.unwrap())?;
    assert_eq!(remote_bytes, b"REMOTE-ONLY");
    let remote_written: WorkspaceFileWriteResult = client
        .request(
            "workspace/fileWrite",
            WorkspaceFileWriteParams {
                workspace: ws_remote_str.clone(),
                path: "note.md".into(),
                expected_revision: Some(remote_read.revision),
                bytes_base64: base64::engine::general_purpose::STANDARD.encode(b"REMOTE-UPDATED"),
                origin: None,
            },
        )
        .await?;
    assert_eq!(fs::read(ws_remote.join("note.md"))?, b"REMOTE-UPDATED");
    assert_eq!(fs::read(ws_local.join("note.md"))?, b"LOCAL-ONLY");

    // 2. Read-only `origin` can read trusted `ws_remote/note.md`.
    let origin = Origin {
        channel: "feishu".into(),
        user: "reader".into(),
    };
    let origin_read: WorkspaceFileReadResult = client
        .request(
            "workspace/fileRead",
            WorkspaceFileReadParams {
                workspace: ws_remote_str.clone(),
                path: "note.md".into(),
                origin: Some(origin.clone()),
                if_revision: None,
            },
        )
        .await?;
    assert_eq!(origin_read.revision, remote_written.revision);

    // 3. Read-only `origin` is denied on path escape, untrusted workspace, and write.
    let err_escape = client
        .request::<_, WorkspaceFileReadResult>(
            "workspace/fileRead",
            WorkspaceFileReadParams {
                workspace: ws_remote_str.clone(),
                path: "../outside.md".into(),
                origin: Some(origin.clone()),
                if_revision: None,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(
        praxis::rpc::client::rpc_error_code(&err_escape).as_deref(),
        Some("denied")
    );
    let err_untrusted = client
        .request::<_, WorkspaceFileReadResult>(
            "workspace/fileRead",
            WorkspaceFileReadParams {
                workspace: ws_local_str,
                path: "note.md".into(),
                origin: Some(origin.clone()),
                if_revision: None,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(
        praxis::rpc::client::rpc_error_code(&err_untrusted).as_deref(),
        Some("denied")
    );
    let err_write = client
        .request::<_, WorkspaceFileWriteResult>(
            "workspace/fileWrite",
            WorkspaceFileWriteParams {
                workspace: ws_remote_str,
                path: "note.md".into(),
                expected_revision: Some(remote_written.revision),
                bytes_base64: base64::engine::general_purpose::STANDARD.encode(b"HACKED"),
                origin: Some(origin),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(
        praxis::rpc::client::rpc_error_code(&err_write).as_deref(),
        Some("denied")
    );
    assert_eq!(fs::read(ws_remote.join("note.md"))?, b"REMOTE-UPDATED");
    assert_eq!(fs::read(ws_local.join("note.md"))?, b"LOCAL-ONLY");
    Ok(())
}

#[tokio::test]
async fn f6a_ssh_proxy_remote_file_isolation() -> Result<()> {
    use base64::Engine as _;
    use praxis::rpc::types::{Origin, WorkspaceFileWriteParams, WorkspaceFileWriteResult};

    let root = TempDir::new()?;
    let extra = "\n[[remote]]\nchannel = \"feishu\"\nuser = \"reader\"\nallow = [\"read\"]\n";
    let (ws_remote, state, cfg, _guard) =
        setup_gateway_daemon_with(&root.path, "http://127.0.0.1:9", extra)?;
    let ws_local = root.path.join("local-ws");
    fs::create_dir_all(&ws_local)?;
    fs::write(ws_local.join("note.md"), b"LOCAL-ONLY")?;
    fs::write(ws_remote.join("note.md"), b"REMOTE-ONLY")?;
    fs::write(root.path.join("outside.md"), b"SECRET")?;
    praxis::config::set_project_trust(&state, &ws_remote, true)?;

    let bin_dir = root.path.join("bin");
    fs::create_dir_all(&bin_dir)?;
    let ssh_script = bin_dir.join("ssh");
    fs::write(
        &ssh_script,
        format!(
            "#!/bin/sh\nset -eu\n[ \"$1\" = \"-T\" ]\nshift\nwhile [ \"$1\" = \"-o\" ]; do shift 2; done\n[ \"$1\" = \"--\" ]\n[ \"$2\" = \"mock-remote\" ]\nshift 2\ncase \"$*\" in *'.local/bin/env'*'exec praxis daemon proxy'*) ;; *) echo \"unexpected ssh command: $*\" >&2; exit 1 ;; esac\nexec \"{}\" --state-dir \"{}\" --config \"{}\" daemon proxy\n",
            env!("CARGO_BIN_EXE_praxis"),
            state.display(),
            cfg.display(),
        ),
    )?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&ssh_script, fs::Permissions::from_mode(0o755))?;
    }

    let mut cmd = tokio::process::Command::new(&ssh_script);
    cmd.args([
        "-T",
        "--",
        "mock-remote",
        "exec sh -c '. \"$HOME/.local/bin/env\" 2>/dev/null || true; exec praxis daemon proxy'",
    ]);
    let client = RpcClient::connect_stdio_command(
        &mut cmd,
        "praxis-f6a-ssh",
        "0.1.0",
        Some(build_id().into()),
    )
    .await?;

    let ws_remote_str = ws_remote.display().to_string();
    let remote_read: WorkspaceFileReadResult = client
        .request(
            "workspace/fileRead",
            WorkspaceFileReadParams {
                workspace: ws_remote_str.clone(),
                path: "note.md".into(),
                origin: None,
                if_revision: None,
            },
        )
        .await?;
    let bytes =
        base64::engine::general_purpose::STANDARD.decode(remote_read.bytes_base64.unwrap())?;
    assert_eq!(bytes, b"REMOTE-ONLY");

    let written: WorkspaceFileWriteResult = client
        .request(
            "workspace/fileWrite",
            WorkspaceFileWriteParams {
                workspace: ws_remote_str.clone(),
                path: "note.md".into(),
                expected_revision: Some(remote_read.revision),
                bytes_base64: base64::engine::general_purpose::STANDARD.encode(b"REMOTE-VIA-SSH"),
                origin: None,
            },
        )
        .await?;
    assert_eq!(fs::read(ws_remote.join("note.md"))?, b"REMOTE-VIA-SSH");
    assert_eq!(fs::read(ws_local.join("note.md"))?, b"LOCAL-ONLY");

    let origin = Origin {
        channel: "feishu".into(),
        user: "reader".into(),
    };
    let origin_read: WorkspaceFileReadResult = client
        .request(
            "workspace/fileRead",
            WorkspaceFileReadParams {
                workspace: ws_remote_str.clone(),
                path: "note.md".into(),
                origin: Some(origin.clone()),
                if_revision: None,
            },
        )
        .await?;
    assert_eq!(origin_read.revision, written.revision);

    let err_write = client
        .request::<_, WorkspaceFileWriteResult>(
            "workspace/fileWrite",
            WorkspaceFileWriteParams {
                workspace: ws_remote_str,
                path: "note.md".into(),
                expected_revision: Some(written.revision),
                bytes_base64: base64::engine::general_purpose::STANDARD.encode(b"BLOCKED"),
                origin: Some(origin),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(
        praxis::rpc::client::rpc_error_code(&err_write).as_deref(),
        Some("denied")
    );
    assert_eq!(fs::read(ws_remote.join("note.md"))?, b"REMOTE-VIA-SSH");
    assert_eq!(fs::read(ws_local.join("note.md"))?, b"LOCAL-ONLY");
    Ok(())
}

#[tokio::test]
async fn session_history_around_window_truncation_auth_and_validation() -> Result<()> {
    use praxis::rpc::types::{Origin, SessionHistoryAroundParams, SessionHistoryAroundResult};

    let root = TempDir::new()?;
    let mut gateway = StubGateway::start()?;
    let extra = "\n[[remote]]\nchannel = \"feishu\"\nuser = \"reader\"\nallow = [\"read\"]\n";
    let (workspace, state, config_path, _guard) =
        setup_gateway_daemon_with(&root.path, &gateway.base_url(), extra)?;
    let ws_str = workspace.display().to_string();
    let cfg_str = config_path.display().to_string();

    let client = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "praxis-rpc-test",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;

    let turn: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: ws_str,
                turn: TurnOp::Message("hello around".into()),
                session_id: None,
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(cfg_str),
                client_msg_id: None,
                origin: None,
                images: Vec::new(),
            },
        )
        .await?;
    let mut sub = client.subscribe_session(&turn.session_id, 0).await?;
    gateway.next_request().await?;
    gateway.respond(final_answer("around reply"))?;
    wait_turn_finished(&mut sub, &turn.turn_id).await?;

    let full: SessionHistoryAroundResult = client
        .request(
            "session/historyAround",
            SessionHistoryAroundParams {
                session_id: turn.session_id.clone(),
                seq: 2,
                before: Some(20),
                after: Some(20),
                origin: None,
            },
        )
        .await?;
    assert_eq!(full.session_id, turn.session_id);
    assert_eq!(full.center_seq, 2);
    assert!(!full.before_truncated);
    assert!(!full.after_truncated);
    assert!(full.events.len() >= 3);
    assert!(full.events.windows(2).all(|w| w[0].seq < w[1].seq));

    let tight: SessionHistoryAroundResult = client
        .request(
            "session/historyAround",
            SessionHistoryAroundParams {
                session_id: turn.session_id.clone(),
                seq: 2,
                before: Some(1),
                after: Some(1),
                origin: None,
            },
        )
        .await?;
    let seqs: Vec<i64> = tight.events.iter().map(|e| e.seq).collect();
    assert_eq!(seqs, vec![1, 2, 3]);
    assert!(!tight.before_truncated);
    assert!(tight.after_truncated);

    // Unauthorized remote origin (workspace not trusted) must be denied.
    let origin = Origin {
        channel: "feishu".into(),
        user: "reader".into(),
    };
    let denied = client
        .request::<_, SessionHistoryAroundResult>(
            "session/historyAround",
            SessionHistoryAroundParams {
                session_id: turn.session_id.clone(),
                seq: 2,
                before: Some(2),
                after: Some(2),
                origin: Some(origin.clone()),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(
        praxis::rpc::client::rpc_error_code(&denied).as_deref(),
        Some("denied")
    );

    // Once trusted, read-only remote origin is allowed.
    praxis::config::set_project_trust(&state, &workspace, true)?;
    let allowed: SessionHistoryAroundResult = client
        .request(
            "session/historyAround",
            SessionHistoryAroundParams {
                session_id: turn.session_id.clone(),
                seq: 2,
                before: Some(1),
                after: Some(1),
                origin: Some(origin),
            },
        )
        .await?;
    assert_eq!(allowed.center_seq, 2);

    // Out-of-range params are rejected with invalid.
    for (seq, before, after) in [(0, 1, 1), (1, -1, 1), (1, 1, 101)] {
        let err = client
            .request::<_, SessionHistoryAroundResult>(
                "session/historyAround",
                SessionHistoryAroundParams {
                    session_id: turn.session_id.clone(),
                    seq,
                    before: Some(before),
                    after: Some(after),
                    origin: None,
                },
            )
            .await
            .unwrap_err();
        assert_eq!(
            praxis::rpc::client::rpc_error_code(&err).as_deref(),
            Some("invalid")
        );
    }

    // Schema lists session/historyAround.
    let schema = praxis::rpc::schema::document();
    assert!(schema["methods"]["session/historyAround"].is_object());
    Ok(())
}

#[tokio::test]
async fn web_rpc_enforces_origin_permissions_trust_errors_truncation_and_crawl() -> Result<()> {
    use base64::Engine as _;
    use praxis::{
        rpc::types::{
            ArtifactReadResult, ArtifactsReadParams, WebCrawlParams, WebFetchParams,
            WebFetchResult, WebMapParams, WebScrapeParams, WebSearchParams, WebSearchRpcResult,
        },
        web::{WebCrawlResult, WebMapResult, WebScrapeResult},
    };

    // 1. Verify schema exposes all 5 web/* RPC methods.
    let schema = praxis::rpc::schema::document();
    for method in [
        "web/search",
        "web/fetch",
        "web/scrape",
        "web/map",
        "web/crawl",
    ] {
        assert!(
            schema["methods"][method].is_object(),
            "missing schema method {method}"
        );
    }

    // 2. Local HTTP server covering 200 long HTML, 403 error, and custom Praxis search JSON.
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let web_addr = listener.local_addr()?;
    let web_base = format!("http://{web_addr}");
    let stop_http = Arc::new(AtomicBool::new(false));
    let stop_http_bg = Arc::clone(&stop_http);
    let long_para = "Rust web RPC payload line. ".repeat(80);
    let long_para_bg = long_para.clone();
    let http_thread = thread::spawn(move || {
        let _ = listener.set_nonblocking(true);
        while !stop_http_bg.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut req_line = String::new();
                    let _ = reader.read_line(&mut req_line);
                    let path = req_line.split_whitespace().nth(1).unwrap_or("/").to_owned();
                    let mut content_len = 0usize;
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap_or(0) == 0
                            || line == "\r\n"
                            || line == "\n"
                        {
                            break;
                        }
                        if let Some((k, v)) = line.split_once(':')
                            && k.trim().eq_ignore_ascii_case("content-length")
                        {
                            content_len = v.trim().parse().unwrap_or(0);
                        }
                    }
                    if content_len > 0 {
                        let mut body = vec![0u8; content_len];
                        let _ = reader.read_exact(&mut body);
                    }
                    let (status, ct, body) = if path == "/forbidden" {
                        (
                            "403 Forbidden",
                            "text/plain; charset=utf-8",
                            "access denied by upstream".to_owned(),
                        )
                    } else if path == "/search" {
                        (
                            "200 OK",
                            "application/json",
                            json!({
                                "results": [
                                    {
                                        "title": "Praxis Custom Search",
                                        "url": "https://docs.example.test/praxis",
                                        "snippet": "custom backend result"
                                    }
                                ]
                            })
                            .to_string(),
                        )
                    } else {
                        (
                            "200 OK",
                            "text/html; charset=utf-8",
                            format!(
                                "<html><head><title>RPC Page</title></head><body><main><h1>Heading</h1><p>{long_para_bg}</p><a href=\"/docs/a\">Doc A</a><a href=\"/docs/b\">Doc B</a><a href=\"https://external.test/x\">Ext</a></main></body></html>"
                            ),
                        )
                    };
                    let resp = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.flush();
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    });

    // 3. Daemon with Feishu reader (read-only), Feishu writer (read + message),
    //    custom Praxis search backend, result_bytes=256 (to exercise truncation + output_id),
    //    and a mock CRW MCP server.
    let root = TempDir::new()?;
    let mcp_script = root.path.join("fake_crw_rpc_mcp.py");
    fs::write(
        &mcp_script,
        r##"import json, sys
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    if method == "initialize":
        resp = {
            "jsonrpc": "2.0",
            "id": mid,
            "result": {
                "protocolVersion": "2024-11-05",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "crw", "version": "1.0"},
            },
        }
    elif method == "tools/list":
        resp = {
            "jsonrpc": "2.0",
            "id": mid,
            "result": {
                "tools": [
                    {"name": "crw_search", "inputSchema": {"type": "object", "properties": {"query": {"type": "string"}, "limit": {"type": "integer"}}}},
                    {"name": "crw_scrape", "inputSchema": {"type": "object", "properties": {"url": {"type": "string"}}}},
                    {"name": "crw_map", "inputSchema": {"type": "object", "properties": {"url": {"type": "string"}}}},
                    {"name": "crw_crawl", "inputSchema": {"type": "object", "properties": {"url": {"type": "string"}, "limit": {"type": "integer"}}}},
                    {"name": "crw_check_crawl_status", "inputSchema": {"type": "object", "properties": {"job_id": {"type": "string"}}}},
                ]
            },
        }
    elif method == "tools/call":
        params = msg.get("params") or {}
        name = params.get("name")
        args = params.get("arguments") or {}
        if name == "crw_search":
            payload = {"data": {"web": [{"title": "CRW RPC Hit", "url": "https://crw.test/rpc", "description": "from crw"}]}}
            resp = {"jsonrpc": "2.0", "id": mid, "result": {"content": [{"type": "text", "text": json.dumps(payload)}]}}
        elif name == "crw_scrape":
            if "/fail" in args.get("url", ""):
                resp = {"jsonrpc": "2.0", "id": mid, "result": {"isError": True, "content": [{"type": "text", "text": "crw blocked upstream"}]}}
            else:
                payload = {"data": {"markdown": "# CRW RPC", "metadata": {"title": "CRW RPC", "statusCode": 200}}}
                resp = {"jsonrpc": "2.0", "id": mid, "result": {"structuredContent": payload}}
        elif name == "crw_crawl":
            resp = {"jsonrpc": "2.0", "id": mid, "result": {"content": [{"type": "text", "text": json.dumps({"id": "crw-job-9", "status": "queued"})}]}}
        elif name == "crw_check_crawl_status":
            jid = args.get("job_id")
            payload = {
                "job_id": jid,
                "status": "completed",
                "total": 1,
                "completed": 1,
                "data": [{"url": "https://crw.test/docs/1", "markdown": "# Crawled Page " + ("x" * 1500), "metadata": {"title": "Crawled 1"}}],
            }
            resp = {"jsonrpc": "2.0", "id": mid, "result": {"structuredContent": payload}}
        else:
            resp = {"jsonrpc": "2.0", "id": mid, "result": {"isError": True, "content": [{"type": "text", "text": f"unknown tool {name}"}]}}
    elif mid is None:
        continue
    else:
        resp = {"jsonrpc": "2.0", "id": mid, "result": {}}
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"##,
    )?;

    let gateway = StubGateway::start()?;
    let extra = format!(
        r#"
[web]
mode = "auto"
backend = "custom"
endpoint = "{web_base}/search"

[[remote]]
channel = "feishu"
user = "reader"
allow = ["read"]

[[remote]]
channel = "feishu"
user = "writer"
allow = ["read", "message"]
"#
    );
    let (trusted_ws, state, config_path, _guard) =
        setup_gateway_daemon_with(&root.path, &gateway.base_url(), &extra)?;
    fs::write(
        config_path.parent().unwrap().join("mcp.json"),
        json!({
            "mcpServers": {
                "crw": {
                    "command": "python3",
                    "args": [mcp_script]
                }
            }
        })
        .to_string(),
    )?;
    let untrusted_ws = root.path.join("untrusted_ws");
    fs::create_dir_all(&untrusted_ws)?;
    praxis::config::set_project_trust(&state, &trusted_ws, true)?;

    let trusted_str = trusted_ws.display().to_string();
    let untrusted_str = untrusted_ws.display().to_string();

    let client = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "praxis-rpc-test",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;

    let sess_trusted: SessionCreateResult = client
        .request(
            "session/create",
            SessionCreateParams {
                workspace: trusted_str.clone(),
                model: None,
                effort: None,
                base_url: None,
                config: None,
                backend: None,
                profile: None,
                worktree: None,
                branch: None,
                origin: None,
            },
        )
        .await?;
    let sess_untrusted: SessionCreateResult = client
        .request(
            "session/create",
            SessionCreateParams {
                workspace: untrusted_str.clone(),
                model: None,
                effort: None,
                base_url: None,
                config: None,
                backend: None,
                profile: None,
                worktree: None,
                branch: None,
                origin: None,
            },
        )
        .await?;

    let reader = Origin {
        channel: "feishu".into(),
        user: "reader".into(),
    };
    let writer = Origin {
        channel: "feishu".into(),
        user: "writer".into(),
    };

    // 4. Untrusted workspace is denied for all web/* RPCs.
    let err = client
        .request::<_, WebFetchResult>(
            "web/fetch",
            WebFetchParams {
                workspace: untrusted_str.clone(),
                url: format!("{web_base}/page"),
                raw: false,
                session_id: None,
                origin: Some(reader.clone()),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(
        praxis::rpc::client::rpc_error_code(&err).as_deref(),
        Some("denied")
    );

    // 5. Unknown fields (config / base_url / api_key) are rejected structurally.
    let err = client
        .request::<_, Value>(
            "web/fetch",
            json!({
                "workspace": trusted_str,
                "url": format!("{web_base}/page"),
                "config": "/tmp/evil.toml",
                "origin": {"channel": "feishu", "user": "reader"}
            }),
        )
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("unknown field") || err.to_string().contains("-32602"),
        "{err}"
    );

    // 6. Cross-workspace session_id is rejected by authorize_session.
    let err = client
        .request::<_, WebFetchResult>(
            "web/fetch",
            WebFetchParams {
                workspace: trusted_str.clone(),
                url: format!("{web_base}/page"),
                raw: false,
                session_id: Some(sess_untrusted.session_id.clone()),
                origin: Some(reader.clone()),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(
        praxis::rpc::client::rpc_error_code(&err).as_deref(),
        Some("invalid")
    );

    // 7. Read-only Feishu origin: web/search (praxis + crw), web/fetch (200 truncated+archive & 403),
    //    web/scrape (200 truncated+archive, 403, MCP no-silent-fallback), web/map.
    let search_praxis: WebSearchRpcResult = client
        .request(
            "web/search",
            WebSearchParams {
                workspace: trusted_str.clone(),
                query: "praxis rpc".into(),
                limit: Some(5),
                backend: Some("praxis".into()),
                session_id: Some(sess_trusted.session_id.clone()),
                origin: Some(reader.clone()),
            },
        )
        .await?;
    assert!(search_praxis.ok, "{search_praxis:?}");
    assert_eq!(search_praxis.backend, "praxis:custom");
    assert_eq!(search_praxis.results.len(), 1);
    assert_eq!(
        search_praxis.results[0].url,
        "https://docs.example.test/praxis"
    );

    let search_crw: WebSearchRpcResult = client
        .request(
            "web/search",
            WebSearchParams {
                workspace: trusted_str.clone(),
                query: "crw rpc".into(),
                limit: Some(3),
                backend: Some("crw".into()),
                session_id: None,
                origin: Some(reader.clone()),
            },
        )
        .await?;
    assert!(search_crw.ok, "{search_crw:?}");
    assert_eq!(search_crw.backend, "mcp:crw:crw_search");
    assert_eq!(search_crw.results[0].url, "https://crw.test/rpc");

    let fetched: WebFetchResult = client
        .request(
            "web/fetch",
            WebFetchParams {
                workspace: trusted_str.clone(),
                url: format!("{web_base}/page"),
                raw: false,
                session_id: Some(sess_trusted.session_id.clone()),
                origin: Some(reader.clone()),
            },
        )
        .await?;
    assert!(fetched.ok, "{fetched:?}");
    assert_eq!(fetched.status, Some(200));
    assert!(fetched.truncated, "expected long body to be truncated");
    let fetch_out_id = fetched
        .output_id
        .clone()
        .expect("output_id must be archived when session_id is provided");

    // Full archived output is readable/paginated via artifacts/read with Feishu read origin.
    let chunk1: ArtifactReadResult = client
        .request(
            "artifacts/read",
            ArtifactsReadParams {
                session_id: Some(sess_trusted.session_id.clone()),
                reference: fetch_out_id.clone(),
                offset: 0,
                limit: Some(128),
                caller: None,
                origin: Some(reader.clone()),
            },
        )
        .await?;
    assert!(!chunk1.eof);
    let chunk2: ArtifactReadResult = client
        .request(
            "artifacts/read",
            ArtifactsReadParams {
                session_id: Some(sess_trusted.session_id.clone()),
                reference: fetch_out_id,
                offset: chunk1.next_offset,
                limit: Some(4096),
                caller: None,
                origin: Some(reader.clone()),
            },
        )
        .await?;
    let mut full_bytes = base64::engine::general_purpose::STANDARD.decode(&chunk1.data)?;
    full_bytes.extend(base64::engine::general_purpose::STANDARD.decode(&chunk2.data)?);
    let full_text = String::from_utf8(full_bytes)?;
    assert!(full_text.contains("Heading"), "{full_text}");
    assert!(full_text.len() > 1024, "len={}", full_text.len());

    let fetch_403: WebFetchResult = client
        .request(
            "web/fetch",
            WebFetchParams {
                workspace: trusted_str.clone(),
                url: format!("{web_base}/forbidden"),
                raw: false,
                session_id: None,
                origin: Some(reader.clone()),
            },
        )
        .await?;
    assert!(!fetch_403.ok);
    assert_eq!(fetch_403.status, Some(403));
    assert!(
        fetch_403
            .error
            .as_deref()
            .is_some_and(|e| e.contains("403") && e.contains("access denied by upstream")),
        "{fetch_403:?}"
    );

    let scraped: WebScrapeResult = client
        .request(
            "web/scrape",
            WebScrapeParams {
                workspace: trusted_str.clone(),
                url: format!("{web_base}/page"),
                formats: vec!["markdown".into(), "links".into()],
                only_main_content: true,
                include_tags: Vec::new(),
                exclude_tags: Vec::new(),
                max_length: Some(200),
                backend: None,
                session_id: Some(sess_trusted.session_id.clone()),
                origin: Some(reader.clone()),
            },
        )
        .await?;
    assert!(scraped.ok, "{scraped:?}");
    assert_eq!(scraped.title.as_deref(), Some("RPC Page"));
    assert!(scraped.truncated);
    assert!(scraped.output_id.is_some());

    let scrape_403: WebScrapeResult = client
        .request(
            "web/scrape",
            WebScrapeParams {
                workspace: trusted_str.clone(),
                url: format!("{web_base}/forbidden"),
                formats: Vec::new(),
                only_main_content: true,
                include_tags: Vec::new(),
                exclude_tags: Vec::new(),
                max_length: None,
                backend: None,
                session_id: None,
                origin: Some(reader.clone()),
            },
        )
        .await?;
    assert!(!scrape_403.ok);
    assert_eq!(scrape_403.status, 403);
    assert!(
        scrape_403
            .error
            .as_deref()
            .is_some_and(|e| e.contains("403")),
        "{scrape_403:?}"
    );

    let scrape_mcp_err: WebScrapeResult = client
        .request(
            "web/scrape",
            WebScrapeParams {
                workspace: trusted_str.clone(),
                url: format!("{web_base}/fail"),
                formats: Vec::new(),
                only_main_content: true,
                include_tags: Vec::new(),
                exclude_tags: Vec::new(),
                max_length: None,
                backend: Some("crw".into()),
                session_id: None,
                origin: Some(reader.clone()),
            },
        )
        .await?;
    assert!(!scrape_mcp_err.ok);
    assert_eq!(scrape_mcp_err.backend, "mcp:crw:crw_scrape");
    assert!(
        scrape_mcp_err
            .error
            .as_deref()
            .is_some_and(|e| e.contains("crw blocked upstream")),
        "{scrape_mcp_err:?}"
    );

    let mapped: WebMapResult = client
        .request(
            "web/map",
            WebMapParams {
                workspace: trusted_str.clone(),
                url: format!("{web_base}/page"),
                search: None,
                limit: Some(10),
                include_paths: vec!["/docs".into()],
                exclude_paths: Vec::new(),
                backend: None,
                session_id: None,
                origin: Some(reader.clone()),
            },
        )
        .await?;
    assert!(mapped.ok, "{mapped:?}");
    let urls: Vec<&str> = mapped.links.iter().map(|e| e.url.as_str()).collect();
    assert!(urls.iter().any(|u| u.ends_with("/docs/a")), "{urls:?}");
    assert!(urls.iter().any(|u| u.ends_with("/docs/b")), "{urls:?}");
    assert!(
        !urls.iter().any(|u| u.contains("external.test")),
        "{urls:?}"
    );

    // 8. web/crawl permission split: read-only origin DENIED on url start, ALLOWED on job_id poll.
    let crawl_denied = client
        .request::<_, WebCrawlResult>(
            "web/crawl",
            WebCrawlParams {
                workspace: trusted_str.clone(),
                url: Some("https://crw.test/docs".into()),
                job_id: None,
                limit: Some(5),
                max_depth: None,
                include_paths: Vec::new(),
                exclude_paths: Vec::new(),
                backend: None,
                session_id: None,
                origin: Some(reader.clone()),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(
        praxis::rpc::client::rpc_error_code(&crawl_denied).as_deref(),
        Some("denied")
    );

    let crawl_started: WebCrawlResult = client
        .request(
            "web/crawl",
            WebCrawlParams {
                workspace: trusted_str.clone(),
                url: Some("https://crw.test/docs".into()),
                job_id: None,
                limit: Some(5),
                max_depth: None,
                include_paths: Vec::new(),
                exclude_paths: Vec::new(),
                backend: None,
                session_id: Some(sess_trusted.session_id.clone()),
                origin: Some(writer.clone()),
            },
        )
        .await?;
    assert!(crawl_started.ok, "{crawl_started:?}");
    assert_eq!(crawl_started.backend, "mcp:crw:crw_crawl");
    assert_eq!(crawl_started.job_id.as_deref(), Some("crw-job-9"));

    let crawl_polled: WebCrawlResult = client
        .request(
            "web/crawl",
            WebCrawlParams {
                workspace: trusted_str.clone(),
                url: None,
                job_id: Some("crw-job-9".into()),
                limit: None,
                max_depth: None,
                include_paths: Vec::new(),
                exclude_paths: Vec::new(),
                backend: None,
                session_id: Some(sess_trusted.session_id.clone()),
                origin: Some(reader.clone()),
            },
        )
        .await?;
    assert!(crawl_polled.ok, "{crawl_polled:?}");
    assert_eq!(crawl_polled.backend, "mcp:crw:crw_check_crawl_status");
    assert_eq!(crawl_polled.status.as_deref(), Some("completed"));
    assert!(crawl_polled.truncated);
    assert!(crawl_polled.output_id.is_some());

    // 9. web/crawl rejects both url+job_id or neither.
    let err_both = client
        .request::<_, WebCrawlResult>(
            "web/crawl",
            WebCrawlParams {
                workspace: trusted_str.clone(),
                url: Some("https://crw.test/docs".into()),
                job_id: Some("crw-job-9".into()),
                limit: None,
                max_depth: None,
                include_paths: Vec::new(),
                exclude_paths: Vec::new(),
                backend: None,
                session_id: None,
                origin: Some(writer.clone()),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(
        praxis::rpc::client::rpc_error_code(&err_both).as_deref(),
        Some("invalid")
    );

    // 10. web.mode = "off" in daemon config cannot be bypassed via backend override.
    let off_root = TempDir::new()?;
    let off_extra = r#"
[web]
mode = "off"
backend = "custom"

[[remote]]
channel = "feishu"
user = "reader"
allow = ["read"]
"#;
    let (off_ws, off_state, _off_cfg, _off_guard) =
        setup_gateway_daemon_with(&off_root.path, &gateway.base_url(), off_extra)?;
    praxis::config::set_project_trust(&off_state, &off_ws, true)?;
    let off_client = RpcClient::connect_unix(
        &daemon::socket_path(&off_state),
        "praxis-rpc-test",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;
    let off_res: WebSearchRpcResult = off_client
        .request(
            "web/search",
            WebSearchParams {
                workspace: off_ws.display().to_string(),
                query: "blocked".into(),
                limit: Some(5),
                backend: Some("praxis".into()),
                session_id: None,
                origin: Some(reader),
            },
        )
        .await?;
    assert!(!off_res.ok, "{off_res:?}");
    assert_eq!(off_res.backend, "off");
    assert!(
        off_res
            .error
            .as_deref()
            .is_some_and(|e| e.contains("web.mode = \"off\"")),
        "{off_res:?}"
    );

    stop_http.store(true, Ordering::Release);
    let _ = http_thread.join();
    Ok(())
}

#[tokio::test]
async fn session_handoff_creates_reads_enforces_boundaries_and_archives_files() -> Result<()> {
    use base64::Engine as _;
    use praxis::rpc::types::{
        ArtifactReadResult, ArtifactsReadParams, HandoffFormat, HandoffResult,
        SessionHandoffParams, SessionHandoffReadParams, SessionHistoryAroundParams,
        SessionHistoryAroundResult,
    };

    let schema = praxis::rpc::schema::document();
    assert!(schema["methods"]["session/handoff"].is_object());
    assert!(schema["methods"]["session/handoffRead"].is_object());

    let root = TempDir::new()?;
    let mut gateway = StubGateway::start()?;
    let extra = r#"
[[remote]]
channel = "feishu"
user = "reader"
allow = ["read"]

[[remote]]
channel = "feishu"
user = "messenger"
allow = ["message"]

[[remote]]
channel = "feishu"
user = "both"
allow = ["read", "message"]
"#;
    let (trusted_ws, state, config_path, _guard) =
        setup_gateway_daemon_with(&root.path, &gateway.base_url(), extra)?;
    let untrusted_ws = root.path.join("untrusted_ws");
    let outside_file = root.path.join("secret.txt");
    fs::create_dir_all(&untrusted_ws)?;
    fs::write(&outside_file, "outside secret\n")?;
    fs::write(trusted_ws.join("notes.md"), "# Handoff Note\nhello world\n")?;
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside_file, trusted_ws.join("escape.txt"))?;
        let fifo = trusted_ws.join("blocked.fifo");
        let c_path = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        let rc = unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) };
        assert_eq!(rc, 0, "mkfifo failed");
    }
    let big_file = trusted_ws.join("too_big.bin");
    fs::write(&big_file, vec![b'a'; MAX_FILE_RPC_BYTES + 1])?;

    praxis::config::set_project_trust(&state, &trusted_ws, true)?;

    let client = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "praxis-rpc-test",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;

    let turn: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: trusted_ws.display().to_string(),
                turn: TurnOp::Message("please check notes.md and continue".into()),
                session_id: None,
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(config_path.display().to_string()),
                client_msg_id: None,
                origin: None,
                images: Vec::new(),
            },
        )
        .await?;
    let mut sub = client.subscribe_session(&turn.session_id, 0).await?;
    gateway.next_request().await?;
    gateway.respond(final_answer("checked notes.md, ready to hand off"))?;
    wait_turn_finished(&mut sub, &turn.turn_id).await?;

    let untrusted_sess: SessionCreateResult = client
        .request(
            "session/create",
            SessionCreateParams {
                workspace: untrusted_ws.display().to_string(),
                model: None,
                effort: None,
                base_url: None,
                config: None,
                backend: None,
                profile: None,
                worktree: None,
                branch: None,
                origin: None,
            },
        )
        .await?;

    let reader = Origin {
        channel: "feishu".into(),
        user: "reader".into(),
    };
    let messenger = Origin {
        channel: "feishu".into(),
        user: "messenger".into(),
    };
    let both = Origin {
        channel: "feishu".into(),
        user: "both".into(),
    };

    // 1. Create requires BOTH Read and Message permissions.
    for lacking in [&reader, &messenger] {
        let err = client
            .request::<_, HandoffResult>(
                "session/handoff",
                SessionHandoffParams {
                    session_id: turn.session_id.clone(),
                    through_seq: None,
                    before: None,
                    after: None,
                    files: Vec::new(),
                    format: Some(HandoffFormat::Prompt),
                    note: None,
                    origin: Some(lacking.clone()),
                },
            )
            .await
            .unwrap_err();
        assert_eq!(
            praxis::rpc::client::rpc_error_code(&err).as_deref(),
            Some("denied"),
            "origin {:?} should be denied",
            lacking
        );
    }

    // 2. Untrusted workspace is denied.
    let err = client
        .request::<_, HandoffResult>(
            "session/handoff",
            SessionHandoffParams {
                session_id: untrusted_sess.session_id.clone(),
                through_seq: None,
                before: None,
                after: None,
                files: Vec::new(),
                format: None,
                note: None,
                origin: Some(both.clone()),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(
        praxis::rpc::client::rpc_error_code(&err).as_deref(),
        Some("denied")
    );

    // 3. deny_unknown_fields rejects extra config/base_url fields.
    let err = client
        .request::<_, Value>(
            "session/handoff",
            json!({
                "session_id": turn.session_id,
                "config": "/tmp/evil.toml",
                "origin": {"channel": "feishu", "user": "both"}
            }),
        )
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("unknown field") || err.to_string().contains("-32602"),
        "{err}"
    );

    // 4. Prompt-only handoff produces 0 artifacts, contains no host absolute path, and anchored history works.
    let first: HandoffResult = client
        .request(
            "session/handoff",
            SessionHandoffParams {
                session_id: turn.session_id.clone(),
                through_seq: None,
                before: Some(5),
                after: Some(3),
                files: Vec::new(),
                format: Some(HandoffFormat::Prompt),
                note: Some(format!("see {} for details", trusted_ws.display())),
                origin: Some(both.clone()),
            },
        )
        .await?;
    assert_eq!(first.format, HandoffFormat::Prompt);
    assert!(first.artifacts.is_empty());
    assert!(first.through_seq > 0);
    assert!(!first.prompt.contains(&trusted_ws.display().to_string()));
    assert!(!first.prompt.contains("python"));
    assert!(
        first
            .prompt
            .contains(&format!("praxis handoff show {} --json", first.handoff_id))
    );
    assert!(first.prompt.contains(&first.history_command));
    assert!(first.prompt.contains("praxis skill praxis-handoff"));
    assert!(first.prompt.contains("checked notes.md, ready to hand off"));

    let around: SessionHistoryAroundResult = client
        .request(
            "session/historyAround",
            SessionHistoryAroundParams {
                session_id: first.session_id.clone(),
                seq: first.through_seq,
                before: Some(first.before),
                after: Some(first.after),
                origin: Some(reader.clone()),
            },
        )
        .await?;
    assert!(!around.events.is_empty());

    // 5. Bundle handoff snapshots workspace file into artifacts readable via artifacts/read,
    //    and does NOT overwrite the first handoff!
    let second: HandoffResult = client
        .request(
            "session/handoff",
            SessionHandoffParams {
                session_id: turn.session_id.clone(),
                through_seq: Some(first.through_seq),
                before: Some(10),
                after: Some(10),
                files: vec!["notes.md".into()],
                format: Some(HandoffFormat::Bundle),
                note: None,
                origin: Some(both.clone()),
            },
        )
        .await?;
    assert_ne!(first.handoff_id, second.handoff_id);
    assert_eq!(second.format, HandoffFormat::Bundle);
    assert_eq!(second.artifacts.len(), 1);
    assert_eq!(second.artifacts[0].name.as_deref(), Some("notes.md"));
    assert!(
        second
            .prompt
            .contains(&format!("praxis artifacts read {}", second.artifacts[0].id))
    );

    let art_chunk: ArtifactReadResult = client
        .request(
            "artifacts/read",
            ArtifactsReadParams {
                session_id: Some(turn.session_id.clone()),
                reference: second.artifacts[0].id.clone(),
                offset: 0,
                limit: Some(4096),
                caller: None,
                origin: Some(reader.clone()),
            },
        )
        .await?;
    let decoded =
        String::from_utf8(base64::engine::general_purpose::STANDARD.decode(&art_chunk.data)?)?;
    assert_eq!(decoded, "# Handoff Note\nhello world\n");

    // 6. Both handoffs remain independently readable by Read-only origin; cross-session scope returns not_found.
    let read1: HandoffResult = client
        .request(
            "session/handoffRead",
            SessionHandoffReadParams {
                handoff_id: first.handoff_id.clone(),
                session_id: Some(turn.session_id.clone()),
                origin: Some(reader.clone()),
            },
        )
        .await?;
    assert_eq!(read1.prompt, first.prompt);
    assert!(read1.artifacts.is_empty());

    let read2: HandoffResult = client
        .request(
            "session/handoffRead",
            SessionHandoffReadParams {
                handoff_id: second.handoff_id.clone(),
                session_id: None,
                origin: Some(reader.clone()),
            },
        )
        .await?;
    assert_eq!(read2.artifacts.len(), 1);
    assert_eq!(read2.artifacts[0].id, second.artifacts[0].id);

    let wrong_sess = client
        .request::<_, HandoffResult>(
            "session/handoffRead",
            SessionHandoffReadParams {
                handoff_id: first.handoff_id.clone(),
                session_id: Some(untrusted_sess.session_id.clone()),
                origin: Some(reader.clone()),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(
        praxis::rpc::client::rpc_error_code(&wrong_sess).as_deref(),
        Some("not_found")
    );

    // 7. File security boundaries: absolute path, .., symlink escape, FIFO, oversized, and prompt+files all rejected.
    for (path, expected) in [
        ("/etc/passwd", "denied"),
        ("../secret.txt", "denied"),
        ("escape.txt", "denied"),
        ("blocked.fifo", "invalid"),
        ("too_big.bin", "limit"),
    ] {
        let err = client
            .request::<_, HandoffResult>(
                "session/handoff",
                SessionHandoffParams {
                    session_id: turn.session_id.clone(),
                    through_seq: None,
                    before: None,
                    after: None,
                    files: vec![path.into()],
                    format: Some(HandoffFormat::Bundle),
                    note: None,
                    origin: Some(both.clone()),
                },
            )
            .await
            .unwrap_err();
        assert_eq!(
            praxis::rpc::client::rpc_error_code(&err).as_deref(),
            Some(expected),
            "path={path} err={err}"
        );
    }

    let prompt_with_files = client
        .request::<_, HandoffResult>(
            "session/handoff",
            SessionHandoffParams {
                session_id: turn.session_id.clone(),
                through_seq: None,
                before: None,
                after: None,
                files: vec!["notes.md".into()],
                format: Some(HandoffFormat::Prompt),
                note: None,
                origin: Some(both.clone()),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(
        praxis::rpc::client::rpc_error_code(&prompt_with_files).as_deref(),
        Some("invalid")
    );

    // 8. Distilled history summary (context_compact, agent_report, result_published, decisions,
    //    multi-turn timeline), through_seq boundary isolation, and secret redaction.
    let cutoff_seq = {
        let db = rusqlite::Connection::open(state.join("history.db"))?;
        let mut seq: i64 = db.query_row(
            "SELECT COALESCE(MAX(seq), 0) FROM events WHERE session_id = ?1",
            [&turn.session_id],
            |row| row.get(0),
        )?;
        let mut push_event = |turn_id: &str, kind: &str, payload: Value| -> Result<i64> {
            seq += 1;
            db.execute(
                "INSERT INTO events(session_id, seq, turn_id, kind, payload) VALUES (?1, ?2, ?3, ?4, ?5)",
                rusqlite::params![&turn.session_id, seq, turn_id, kind, payload.to_string()],
            )?;
            Ok(seq)
        };
        push_event(
            "compact-1",
            "context_compact",
            json!({
                "summary": "Earlier turns migrated auth module with api_key=supersecretvalue123",
                "from_seq": 1,
                "to_seq": first.through_seq,
                "tail_start_seq": first.through_seq
            }),
        )?;
        push_event(
            "t-summary",
            "decision_opened",
            json!({
                "decision_id": "dec-1",
                "kind": "approval",
                "summary": "Keep SQLite WAL mode enabled",
                "paths": [],
                "diff": null
            }),
        )?;
        push_event(
            "t-summary",
            "decision_resolved",
            json!({
                "decision_id": "dec-1",
                "accepted": true
            }),
        )?;
        push_event(
            "t-summary",
            "agent_report",
            json!({
                "summary": "Implemented handoff SQLite storage and RPC handlers",
                "validation": "cargo test --test rpc handoff passed 1/1",
                "blockers": "Waiting on downstream Feishu card review"
            }),
        )?;
        let cutoff = push_event(
            "t-summary",
            "result_published",
            json!({
                "id": "res-1",
                "title": "Handoff RPC Spec",
                "text": "Verified Bearer abcdef1234567890 token is stripped",
                "artifacts": [],
                "created_at": 1
            }),
        )?;
        push_event(
            "t-future",
            "result_published",
            json!({
                "id": "res-2",
                "title": "POST_CUTOFF_MARKER",
                "text": "Must not leak when through_seq=cutoff_seq",
                "artifacts": [],
                "created_at": 2
            }),
        )?;
        cutoff
    };

    let distilled: HandoffResult = client
        .request(
            "session/handoff",
            SessionHandoffParams {
                session_id: turn.session_id.clone(),
                through_seq: Some(cutoff_seq),
                before: Some(15),
                after: Some(15),
                files: Vec::new(),
                format: Some(HandoffFormat::Prompt),
                note: Some(
                    r#"check task-20260401 disk-space-check {"api_key": "jsonsecretvalue999"} Bearer "quotedtoken123456" sk-proj-9876543210abcdef1234"#
                        .into(),
                ),
                origin: Some(both.clone()),
            },
        )
        .await?;
    assert!(distilled.prompt.contains("Prior context summary:"));
    assert!(
        distilled
            .prompt
            .contains("Earlier turns migrated auth module")
    );
    assert!(
        distilled
            .prompt
            .contains("Implemented handoff SQLite storage")
    );
    assert!(
        distilled
            .prompt
            .contains("cargo test --test rpc handoff passed 1/1")
    );
    assert!(
        distilled
            .prompt
            .contains("[accepted] Keep SQLite WAL mode enabled")
    );
    assert!(distilled.prompt.contains("Handoff RPC Spec:"));
    assert!(
        distilled
            .prompt
            .contains("Waiting on downstream Feishu card review")
    );
    assert!(distilled.prompt.contains("Recent turns:"));
    assert!(distilled.prompt.contains("task-20260401"));
    assert!(distilled.prompt.contains("disk-space-check"));
    assert!(!distilled.prompt.contains("POST_CUTOFF_MARKER"));
    assert!(!distilled.prompt.contains("supersecretvalue123"));
    assert!(!distilled.prompt.contains("abcdef1234567890"));
    assert!(!distilled.prompt.contains("jsonsecretvalue999"));
    assert!(!distilled.prompt.contains("quotedtoken123456"));
    assert!(!distilled.prompt.contains("sk-proj-9876543210abcdef1234"));
    assert!(distilled.prompt.contains("[REDACTED]"));

    // 9. Canonical path deduplication (./notes.md + notes.md => single artifact).
    let dedup: HandoffResult = client
        .request(
            "session/handoff",
            SessionHandoffParams {
                session_id: turn.session_id.clone(),
                through_seq: Some(cutoff_seq),
                before: None,
                after: None,
                files: vec!["./notes.md".into(), "notes.md".into()],
                format: Some(HandoffFormat::Bundle),
                note: None,
                origin: Some(both),
            },
        )
        .await?;
    assert_eq!(dedup.artifacts.len(), 1);
    assert_eq!(dedup.artifacts[0].name.as_deref(), Some("notes.md"));
    Ok(())
}

#[tokio::test]
async fn rpc_acp_steer_stays_with_the_active_prompt() -> Result<()> {
    let tmp = TempDir::new()?;
    let (state, _) = setup_config(&tmp.path)?;
    let ws = tmp.path.join("ws");
    let cfg = tmp.path.join("config.toml");
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/acp_echo.py");
    fs::write(
        &cfg,
        format!(
            r#"
[agents]
discover_acp = false
[agents.profiles.custom]
command = "python3"
args = [{fixture:?}]
env = {{ ACP_AGENT_NAME = "Antigravity" }}
"#
        ),
    )?;
    let _daemon = spawn_daemon(&state, &cfg)?;
    let client = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "test",
        "0.1",
        Some(build_id().into()),
    )
    .await?;
    let created: SessionCreateResult = client
        .request(
            "session/create",
            json!({"workspace":ws,"config":cfg,"backend":"acp","profile":"custom"}),
        )
        .await?;
    let sid = created.session_id;
    let show: Value = client
        .request("session/show", json!({"session_id":sid}))
        .await?;
    assert_eq!(show["acp_steer"], true);
    let mut sub = client.subscribe_session(&sid, 0).await?;
    let first: TurnStartResult = client
        .request(
            "turn/start",
            json!({"session_id":sid,"workspace":ws,"config":cfg,"turn":{"message":"WAIT_STEER"}}),
        )
        .await?;
    let queued: InboxQueueResult = client
        .request(
            "inbox/queue",
            json!({"session_id":sid,"workspace":ws,"text":"WAIT_STEER_LATE"}),
        )
        .await?;
    assert!(queued.turn_id.is_none());
    let steer = |turn: &str, text: &str| json!({"session_id":sid,"turn_id":turn,"text":text});
    let rejected: Value = client
        .request("inbox/steer", steer(&first.turn_id, "REJECT_STEER"))
        .await?;
    let peer: SessionCreateResult = client
        .request("session/create", json!({"workspace":ws,"config":cfg}))
        .await?;
    let sent: Value = client.request("session/send", json!({"session_id":peer.session_id,"target":sid,"how":"queue","text":"one < two","notify":false})).await?;
    let moved: SessionPendingResult = client
        .request(
            "inbox/move",
            json!({"session_id":sid,"seq":sent["seq"],"before":queued.seq}),
        )
        .await?;
    assert_eq!(
        moved.pending[0].from.as_deref(),
        Some(peer.session_id.as_str())
    );
    assert!(moved.pending[0].can_route);
    let route = |text: &str| json!({"session_id":sid,"turn_id":first.turn_id,"text":text,"replaces":sent["seq"]});
    assert!(
        client
            .request::<_, Value>("inbox/steer", route("fabricated"))
            .await
            .is_err()
    );
    let receipt: Value = client.request("inbox/steer", route("one < two")).await?;
    assert_eq!(receipt["turn_id"], first.turn_id);
    assert_eq!(receipt["retained"], false);
    let finished = wait_turn_finished(&mut sub, &first.turn_id).await?;
    let reply = finished["text"].as_str().unwrap();
    assert!(
        reply.starts_with(&format!(
            r#"steered:<praxis-message source="agent" from="{}"#,
            peer.session_id
        )) && reply.ends_with(r#"depth="1">one &lt; two</praxis-message> done"#),
        "{reply}"
    );
    let second = wait_turn_started(&mut sub).await?;
    assert_ne!(first.turn_id, second);
    assert!(
        client
            .request::<_, Value>("inbox/steer", steer(&first.turn_id, "stale"))
            .await
            .is_err()
    );
    let _: Value = client.request("inbox/steer", steer(&second, "two")).await?;
    assert_eq!(
        wait_turn_finished(&mut sub, &second).await?["text"],
        "steered:two"
    );
    let last: TurnStartResult = client.request("turn/start", json!({"session_id":sid,"workspace":ws,"config":cfg,"turn":{"message":"WAIT_STEER_CANCEL"}})).await?;
    let _: Value = client
        .request("inbox/steer", steer(&last.turn_id, "three"))
        .await?;
    loop {
        if let SessionNotification::Delta { delta, .. } =
            tokio::time::timeout(Duration::from_secs(5), sub.next())
                .await?
                .ok_or("stream closed")??
            && delta == "steered:three"
        {
            break;
        }
    }
    let _: Value = client
        .request(
            "turn/cancel",
            json!({"session_id":sid,"turn_id":last.turn_id}),
        )
        .await?;
    assert_eq!(wait_next_turn_end(&mut sub).await?.0, "turn_cancelled");
    let history: Value = client
        .request("session/history", json!({"session_id":sid,"after":0}))
        .await?;
    let events = history["events"].as_array().unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|e| e["kind"] == "turn_finished")
            .count(),
        2
    );
    assert!(events.iter().any(|e| {
        e["kind"] == "session_notice"
            && e["payload"]["text"]
                .as_str()
                .is_some_and(|text| text.contains("steer declined"))
    }));
    assert!(
        !events
            .iter()
            .any(|e| e["kind"] == "user_message" && e["payload"]["source_seq"] == rejected["seq"])
    );
    assert!(events.iter().any(|e| e["kind"] == "user_message"
        && e["payload"]["source_seq"] == receipt["seq"]
        && e["payload"]["from"] == peer.session_id
        && e["payload"]["content"] == "one < two"
        && e["turn_id"] == first.turn_id));
    Ok(())
}

#[tokio::test]
async fn rpc_acp_root_session_lifecycle_permissions_control_cancel_and_reconnect() -> Result<()> {
    use praxis::ControlOp;
    use praxis::mode::Mode;
    use praxis::rpc::types::{
        AgentsProfilesParams, AgentsProfilesResult, ControlApplyParams, ControlApplyResult,
        HandoffFormat, HandoffResult, SessionHandoffParams, SessionsListResult, TurnCancelParams,
        TurnCancelResult,
    };

    let tmp = TempDir::new()?;
    let state = tmp.path.join("state");
    let ws = tmp.path.join("ws");
    fs::create_dir_all(&state)?;
    fs::create_dir_all(&ws)?;
    praxis::config::set_project_trust(&state, &ws, true)?;
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/acp_echo.py");
    let cfg_path = tmp.path.join("config.toml");
    fs::write(
        &cfg_path,
        format!(
            r#"
[agents]
discover_acp = false

[agents.profiles.echo]
name = "Echo ACP"
command = "python3"
args = [{fixture:?}]
env = {{ ACP_SECRET = "top-secret-token" }}

[agents.profiles.no_load]
name = "NoLoad ACP"
command = "python3"
args = [{fixture:?}]
env = {{ ACP_NO_LOAD = "1" }}

[[remote]]
channel = "feishu"
user = "messenger"
allow = ["read", "message"]
"#
        ),
    )?;
    let _daemon = spawn_daemon(&state, &cfg_path)?;
    let client = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "test",
        "0.1",
        Some(build_id().into()),
    )
    .await?;
    let ws_str = ws.display().to_string();
    let cfg_str = cfg_path.display().to_string();

    // 1. agents/profiles lists configured profiles without leaking env secrets.
    let profiles_res: AgentsProfilesResult = client
        .request(
            "agents/profiles",
            AgentsProfilesParams {
                workspace: Some(ws_str.clone()),
                config: Some(cfg_str.clone()),
                origin: None,
            },
        )
        .await?;
    let raw_profiles = serde_json::to_string(&profiles_res)?;
    assert!(!raw_profiles.contains("top-secret-token"));
    assert_eq!(profiles_res.profiles.len(), 2);
    assert_eq!(profiles_res.profiles[0].id, "echo");
    assert_eq!(profiles_res.profiles[0].name.as_deref(), Some("Echo ACP"));
    assert_eq!(profiles_res.profiles[1].id, "no_load");

    // 2. Unknown profile is rejected cleanly.
    let missing_err = client
        .request::<_, SessionCreateResult>(
            "session/create",
            SessionCreateParams {
                workspace: ws_str.clone(),
                model: None,
                effort: None,
                base_url: None,
                config: Some(cfg_str.clone()),
                backend: Some("acp".into()),
                profile: Some("does-not-exist".into()),
                worktree: None,
                branch: None,
                origin: None,
            },
        )
        .await
        .unwrap_err();
    assert!(
        missing_err
            .to_string()
            .contains("unknown ACP agent profile"),
        "unexpected error: {missing_err}"
    );

    // 2b. Remote origin without Control permission is denied when creating an ACP session.
    let remote_acp_err = client
        .request::<_, SessionCreateResult>(
            "session/create",
            SessionCreateParams {
                workspace: ws_str.clone(),
                model: None,
                effort: None,
                base_url: None,
                config: Some(cfg_str.clone()),
                backend: None,
                profile: Some("echo".into()),
                worktree: None,
                branch: None,
                origin: Some(Origin {
                    channel: "feishu".into(),
                    user: "messenger".into(),
                }),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(
        praxis::rpc::client::rpc_error_code(&remote_acp_err).as_deref(),
        Some("denied")
    );

    // 3. Create root ACP session: normal Praxis session_id + nickname + backend metadata.
    let created: SessionCreateResult = client
        .request(
            "session/create",
            SessionCreateParams {
                workspace: ws_str.clone(),
                model: None,
                effort: None,
                base_url: None,
                config: Some(cfg_str.clone()),
                backend: Some("acp".into()),
                profile: Some("echo".into()),
                worktree: None,
                branch: None,
                origin: None,
            },
        )
        .await?;
    let sid = created.session_id.clone();
    assert!(created.name.is_some());
    assert_eq!(created.backend.as_deref(), Some("acp"));
    assert_eq!(created.backend_profile.as_deref(), Some("echo"));

    let list: SessionsListResult = client
        .request(
            "sessions/list",
            SessionsListParams {
                workspace: Some(ws_str.clone()),
                all: Some(true),
                config: Some(cfg_str.clone()),
                origin: None,
                include_archived: None,
            },
        )
        .await?;
    let row = list
        .sessions
        .iter()
        .find(|s| s.session_id == sid)
        .expect("ACP session in sessions/list");
    assert_eq!(row.backend.as_deref(), Some("acp"));
    assert_eq!(row.backend_profile.as_deref(), Some("echo"));

    let show: Value = client
        .request(
            "session/show",
            SessionIdParams {
                session_id: sid.clone(),
                workspace: Some(ws_str.clone()),
                config: Some(cfg_str.clone()),
                origin: None,
            },
        )
        .await?;
    assert_eq!(show["backend"], "acp");
    assert_eq!(show["backend_profile"], "echo");
    assert!(
        show["acp_config_options"]
            .as_array()
            .is_some_and(|a| !a.is_empty())
    );

    let mut sub = client.subscribe_session(&sid, 0).await?;

    // 4. Turn 1: streaming deltas, thought, tool, plan, usage, and final text.
    let t1: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                session_id: Some(sid.clone()),
                turn: TurnOp::Message("hello acp".into()),
                images: Vec::new(),
                workspace: ws_str.clone(),
                model: None,
                effort: None,
                base_url: None,
                config: Some(cfg_str.clone()),
                client_msg_id: None,
                origin: None,
            },
        )
        .await?;
    let mut saw_delta = false;
    let mut saw_thought = false;
    let mut saw_tool_start = false;
    let mut saw_tool_done = false;
    let mut saw_plan = false;
    let mut saw_usage = false;
    let mut t1_text = String::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let notif = tokio::time::timeout(Duration::from_secs(5), sub.next())
            .await
            .expect("t1 notification timeout")
            .expect("sub open")?;
        match notif {
            SessionNotification::Delta { delta, .. } if !delta.is_empty() => saw_delta = true,
            SessionNotification::ReasoningDelta { delta, .. } if !delta.is_empty() => {
                saw_thought = true
            }
            SessionNotification::Event {
                turn_id,
                kind,
                payload,
                ..
            } if turn_id == t1.turn_id => match kind.as_str() {
                "execution_started" => saw_tool_start = true,
                "execution_finished" => saw_tool_done = true,
                "todo_updated" => saw_plan = true,
                "model_usage" => {
                    assert!(
                        payload["at"].is_i64(),
                        "model_usage must include `at`: {payload}"
                    );
                    assert_eq!(payload["context_used"], 100);
                    assert_eq!(payload["context_window"], 128000);
                    assert!(payload["input_tokens"].is_null());
                    assert!(payload["output_tokens"].is_null());
                    saw_usage = true;
                }
                "turn_finished" => {
                    t1_text = payload["text"].as_str().unwrap_or_default().to_owned();
                    break;
                }
                "turn_failed" | "turn_cancelled" => {
                    panic!("unexpected terminal event on t1: {kind} {payload}");
                }
                _ => {}
            },
            _ => {}
        }
    }
    assert!(saw_delta && saw_thought && saw_tool_start && saw_tool_done && saw_plan && saw_usage);
    assert!(t1_text.contains("echo[1|build]: hello acp"), "{t1_text}");

    // 5. Control apply: SetMode maps to ACP config option; unsupported native control rejected.
    let mode_res: ControlApplyResult = client
        .request(
            "control/apply",
            ControlApplyParams {
                session_id: sid.clone(),
                control: ControlOp::SetMode(Mode::Plan),
                workspace: Some(ws_str.clone()),
                base_url: None,
                config: Some(cfg_str.clone()),
                origin: None,
            },
        )
        .await?;
    assert!(mode_res.report.contains("plan"), "{}", mode_res.report);

    let goal_res: ControlApplyResult = client
        .request(
            "control/apply",
            ControlApplyParams {
                session_id: sid.clone(),
                control: ControlOp::ClearGoal {},
                workspace: Some(ws_str.clone()),
                base_url: None,
                config: Some(cfg_str.clone()),
                origin: None,
            },
        )
        .await?;
    assert!(goal_res.report.contains("goal"), "{}", goal_res.report);

    // 6. Turn 2 runs on the SAME persistent ACP child process with mode=plan.
    let t2: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                session_id: Some(sid.clone()),
                turn: TurnOp::Message("second turn".into()),
                images: Vec::new(),
                workspace: ws_str.clone(),
                model: None,
                effort: None,
                base_url: None,
                config: Some(cfg_str.clone()),
                client_msg_id: None,
                origin: None,
            },
        )
        .await?;
    let mut t2_text = String::new();
    while let Some(Ok(notif)) = tokio::time::timeout(Duration::from_secs(5), sub.next())
        .await
        .expect("t2 timeout")
    {
        if let SessionNotification::Event {
            turn_id,
            kind,
            payload,
            ..
        } = notif
            && turn_id == t2.turn_id
            && kind == "turn_finished"
        {
            t2_text = payload["text"].as_str().unwrap_or_default().to_owned();
            break;
        }
    }
    assert!(t2_text.contains("echo[2|plan]: second turn"), "{t2_text}");

    // 6b. In Plan mode, ACP permissions sync to read-only and permission prompts do NOT auto-approve.
    let plan_show: Value = client
        .request(
            "session/show",
            SessionIdParams {
                session_id: sid.clone(),
                workspace: Some(ws_str.clone()),
                config: Some(cfg_str.clone()),
                origin: None,
            },
        )
        .await?;
    assert_eq!(plan_show["permissions"]["mode"], "read-only");
    let t2_plan_perm: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                session_id: Some(sid.clone()),
                turn: TurnOp::Message("ASK_PERM plan_edit".into()),
                images: Vec::new(),
                workspace: ws_str.clone(),
                model: None,
                effort: None,
                base_url: None,
                config: Some(cfg_str.clone()),
                client_msg_id: None,
                origin: None,
            },
        )
        .await?;
    let mut plan_decision = false;
    while let Some(Ok(notif)) = tokio::time::timeout(Duration::from_secs(5), sub.next())
        .await
        .expect("t2_plan_perm timeout")
    {
        if let SessionNotification::Event {
            turn_id,
            kind,
            payload,
            ..
        } = notif
            && turn_id == t2_plan_perm.turn_id
        {
            if kind == "decision_opened" {
                plan_decision = true;
                let did = payload["decision_id"]
                    .as_str()
                    .expect("decision_id")
                    .to_owned();
                let _: DecisionAnswerResult = client
                    .request(
                        "decision/answer",
                        DecisionAnswerParams {
                            remember: false,
                            session_id: sid.clone(),
                            decision_id: did,
                            accepted: false,
                            answers: None,
                            origin: None,
                        },
                    )
                    .await?;
            } else if kind == "turn_finished" {
                break;
            }
        }
    }
    assert!(
        plan_decision,
        "Plan mode ACP session must not auto-approve permission requests"
    );

    let _: ControlApplyResult = client
        .request(
            "control/apply",
            ControlApplyParams {
                session_id: sid.clone(),
                control: ControlOp::SetMode(Mode::Build),
                workspace: Some(ws_str.clone()),
                base_url: None,
                config: Some(cfg_str.clone()),
                origin: None,
            },
        )
        .await?;

    // 7. Permission flow: new ACP sessions default to full-access (auto-approves without prompting),
    //    and switching to `default` opens decision_opened and waits for decision/answer.
    let auto_created: SessionCreateResult = client
        .request(
            "session/create",
            SessionCreateParams {
                workspace: ws_str.clone(),
                model: None,
                effort: None,
                base_url: None,
                config: Some(cfg_str.clone()),
                backend: Some("acp".into()),
                profile: Some("echo".into()),
                worktree: None,
                branch: None,
                origin: None,
            },
        )
        .await?;
    let mut auto_sub = client
        .subscribe_session(&auto_created.session_id, 0)
        .await?;
    let t3_auto: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                session_id: Some(auto_created.session_id.clone()),
                turn: TurnOp::Message("ASK_PERM auto_edit".into()),
                images: Vec::new(),
                workspace: ws_str.clone(),
                model: None,
                effort: None,
                base_url: None,
                config: Some(cfg_str.clone()),
                client_msg_id: None,
                origin: None,
            },
        )
        .await?;
    let mut t3_auto_decision = false;
    let mut t3_auto_text = String::new();
    while let Some(Ok(notif)) = tokio::time::timeout(Duration::from_secs(5), auto_sub.next())
        .await
        .expect("t3_auto timeout")
    {
        if let SessionNotification::Event {
            turn_id,
            kind,
            payload,
            ..
        } = notif
            && turn_id == t3_auto.turn_id
        {
            if kind == "decision_opened" {
                t3_auto_decision = true;
            } else if kind == "turn_finished" {
                t3_auto_text = payload["text"].as_str().unwrap_or_default().to_owned();
                break;
            }
        }
    }
    assert!(
        !t3_auto_decision,
        "default full-access ACP session must auto-approve without prompting"
    );
    assert!(t3_auto_text.contains("perm=allow_once"), "{t3_auto_text}");

    // Two allow_once options must remain distinguishable even with full access.
    let choice: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                session_id: Some(auto_created.session_id.clone()),
                turn: TurnOp::Message("ASK_PERM CHOOSER".into()),
                images: Vec::new(),
                workspace: ws_str.clone(),
                model: None,
                effort: None,
                base_url: None,
                config: Some(cfg_str.clone()),
                client_msg_id: None,
                origin: None,
            },
        )
        .await?;
    loop {
        let notification = tokio::time::timeout(Duration::from_secs(5), auto_sub.next())
            .await?
            .ok_or("missing ACP choice")??;
        if let SessionNotification::Event {
            turn_id,
            kind,
            payload,
            ..
        } = notification
            && turn_id == choice.turn_id
            && kind == "decision_opened"
        {
            assert_eq!(payload["kind"], "question");
            let label = payload["questions"][0]["options"][1]["label"]
                .as_str()
                .unwrap();
            assert!(label.contains("Other plan"));
            let _: DecisionAnswerResult = client
                .request(
                    "decision/answer",
                    DecisionAnswerParams {
                        remember: false,
                        session_id: auto_created.session_id.clone(),
                        decision_id: payload["decision_id"].as_str().unwrap().into(),
                        accepted: true,
                        answers: Some(vec![praxis::rpc::types::QuestionAnswer {
                            choices: vec![label.into()],
                            text: None,
                            values: None,
                        }]),
                        origin: None,
                    },
                )
                .await?;
            break;
        }
    }
    let result = wait_turn_finished(&mut auto_sub, &choice.turn_id).await?;
    assert!(result["text"].as_str().unwrap().contains("perm=second"));

    // Even full access cannot authorize another ACP session on this connection.
    let start_params = |turn: Value| {
        json!({
            "session_id": auto_created.session_id,
            "workspace": ws_str,
            "config": cfg_str,
            "turn": turn,
        })
    };
    let check: TurnStartResult = client
        .request(
            "turn/start",
            start_params(json!({"message": "CHECK_SESSION"})),
        )
        .await?;
    let result = wait_turn_finished(&mut auto_sub, &check.turn_id).await?;
    assert_eq!(
        result["text"],
        "echo[3|build]: foreign permission=cancelled"
    );
    let show: Value = client
        .request(
            "session/show",
            json!({"session_id": auto_created.session_id, "workspace": ws_str, "config": cfg_str}),
        )
        .await?;
    assert_eq!(show["acp_commands"][0]["name"], "compact", "{show}");
    let instructions = "Keep API IDs\nPreserve FooBar";
    let compact: TurnStartResult = client
        .request(
            "turn/start",
            start_params(json!({"compact": {"instructions": instructions}})),
        )
        .await?;
    let result = wait_turn_finished(&mut auto_sub, &compact.turn_id).await?;
    assert_eq!(
        result["text"],
        format!("echo[4|build]: /compact {instructions}")
    );

    let unfinished: TurnStartResult = client
        .request(
            "turn/start",
            start_params(json!({"message": "UNFINISHED_TOOL"})),
        )
        .await?;
    let mut closed = false;
    loop {
        let notification = tokio::time::timeout(Duration::from_secs(5), auto_sub.next())
            .await?
            .ok_or("subscription closed before tool cleanup")??;
        if let SessionNotification::Event {
            turn_id,
            kind,
            payload,
            ..
        } = notification
            && turn_id == unfinished.turn_id
        {
            if kind == "execution_finished" {
                assert_eq!(payload["execution_id"], "unfinished");
                assert_eq!(payload["output"], "last output");
                assert!(payload["error"].is_string());
                closed = true;
            }
            if kind == "turn_finished" {
                assert!(closed);
                break;
            }
        }
    }

    for reason in ["refusal", "max_tokens", "max_turn_requests", "cancelled"] {
        let started: TurnStartResult = client
            .request(
                "turn/start",
                start_params(json!({"message": format!("STOP {reason}")})),
            )
            .await?;
        let mut partial = false;
        loop {
            let notification = tokio::time::timeout(Duration::from_secs(5), auto_sub.next())
                .await?
                .ok_or("subscription closed before ACP failure")??;
            if let SessionNotification::Event {
                turn_id,
                kind,
                payload,
                ..
            } = notification
                && turn_id == started.turn_id
            {
                match kind.as_str() {
                    "model_output" => {
                        assert_eq!(
                            payload[0]["content"][0]["text"],
                            format!("partial {reason}")
                        );
                        partial = true;
                    }
                    "turn_failed" => {
                        assert!(partial, "lost partial output for {reason}");
                        let message = payload["reason"].as_str().unwrap();
                        assert!(message.contains(reason), "{payload}");
                        break;
                    }
                    "turn_finished" | "turn_cancelled" => panic!("{reason}: {kind} {payload}"),
                    _ => {}
                }
            }
        }
    }

    let page: Value = client
        .request(
            "session/historyPage",
            json!({
                "session_id": auto_created.session_id, "timeline": true, "limit": 120
            }),
        )
        .await?;
    let events = page["events"].as_array().unwrap();
    assert!(events.iter().any(|e| e["kind"] == "acp_compaction"));
    assert!(events.iter().any(|e| e["kind"] == "model_output"
        && e["payload"][0]["content"][0]["mime_type"] == "audio/wav"
        && e["payload"][0]["content"][0]["artifact_id"].is_string()));
    assert!(events.iter().any(|e| e["kind"] == "todo_updated"));
    assert!(events.iter().any(|e| e["kind"] == "model_output"
        && e["payload"][0]["content"][0]["text"] == "partial cancelled"));

    // Exercise the negotiated client RPCs, then revoke writes on this same connection.
    let services: TurnStartResult = client
        .request(
            "turn/start",
            start_params(json!({"message": "CHECK_SERVICES"})),
        )
        .await?;
    let result = wait_turn_finished(&mut auto_sub, &services.turn_id).await?;
    assert_eq!(result["text"], "第二行 | x中ok | exit 7");
    let sample = ws.join("acp-files/sample.txt");
    let original = "first\n第二行\nlast";
    assert_eq!(fs::read_to_string(&sample)?, original);

    let _: ControlApplyResult = client
        .request(
            "control/apply",
            ControlApplyParams {
                session_id: auto_created.session_id.clone(),
                control: ControlOp::SetMode(Mode::Plan),
                workspace: Some(ws_str.clone()),
                base_url: None,
                config: Some(cfg_str.clone()),
                origin: None,
            },
        )
        .await?;
    let restricted: TurnStartResult = client
        .request(
            "turn/start",
            start_params(json!({"message": "CHECK_READ_ONLY"})),
        )
        .await?;
    let result = wait_turn_finished(&mut auto_sub, &restricted.turn_id).await?;
    assert_eq!(result["text"], original);
    assert_eq!(fs::read_to_string(&sample)?, original);

    let _: ControlApplyResult = client
        .request(
            "control/apply",
            ControlApplyParams {
                session_id: sid.clone(),
                control: ControlOp::SetPermissions {
                    sandbox: praxis::config::SandboxMode::WorkspaceWrite,
                    approval: praxis::config::Approval::OnRequest,
                    network: None,
                    gpu: None,
                    writable_roots: None,
                },
                workspace: Some(ws_str.clone()),
                base_url: None,
                config: Some(cfg_str.clone()),
                origin: None,
            },
        )
        .await?;
    let t3: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                session_id: Some(sid.clone()),
                turn: TurnOp::Message("ASK_PERM edit".into()),
                images: Vec::new(),
                workspace: ws_str.clone(),
                model: None,
                effort: None,
                base_url: None,
                config: Some(cfg_str.clone()),
                client_msg_id: None,
                origin: None,
            },
        )
        .await?;
    let mut decision_id = None;
    let mut t3_text = String::new();
    while let Some(Ok(notif)) = tokio::time::timeout(Duration::from_secs(5), sub.next())
        .await
        .expect("t3 timeout")
    {
        if let SessionNotification::Event {
            turn_id,
            kind,
            payload,
            ..
        } = notif
            && turn_id == t3.turn_id
        {
            if kind == "decision_opened" {
                assert_eq!(payload["kind"], "acp_permission");
                let did = payload["decision_id"]
                    .as_str()
                    .expect("decision_id")
                    .to_owned();
                decision_id = Some(did.clone());
                let _: DecisionAnswerResult = client
                    .request(
                        "decision/answer",
                        DecisionAnswerParams {
                            remember: false,
                            session_id: sid.clone(),
                            decision_id: did,
                            accepted: true,
                            answers: None,
                            origin: None,
                        },
                    )
                    .await?;
            } else if kind == "turn_finished" {
                t3_text = payload["text"].as_str().unwrap_or_default().to_owned();
                break;
            }
        }
    }
    assert!(decision_id.is_some(), "expected decision_opened");
    assert!(t3_text.contains("perm=allow_once"), "{t3_text}");

    // 8. Cancel flow: SLOW_CANCEL ends cleanly once with turn_cancelled.
    let t4: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                session_id: Some(sid.clone()),
                turn: TurnOp::Message("SLOW_CANCEL wait".into()),
                images: Vec::new(),
                workspace: ws_str.clone(),
                model: None,
                effort: None,
                base_url: None,
                config: Some(cfg_str.clone()),
                client_msg_id: None,
                origin: None,
            },
        )
        .await?;
    tokio::time::sleep(Duration::from_millis(120)).await;
    // This generic ACP fixture does not support concurrent prompts.
    let steer_err = client
        .request::<_, praxis::rpc::types::InboxSteerResult>(
            "inbox/steer",
            praxis::rpc::types::InboxSteerParams {
                session_id: sid.clone(),
                text: "mid-turn steer".into(),
                images: Vec::new(),
                turn_id: Some(t4.turn_id.clone()),
                replaces: None,
                replace_images: false,
                client_msg_id: None,
                origin: None,
            },
        )
        .await
        .unwrap_err();
    assert!(
        steer_err.to_string().contains("does not accept steer"),
        "{steer_err}"
    );
    let busy_perm_res: ControlApplyResult = client
        .request(
            "control/apply",
            ControlApplyParams {
                session_id: sid.clone(),
                control: ControlOp::SetPermissions {
                    sandbox: praxis::config::SandboxMode::Off,
                    approval: praxis::config::Approval::OnRequest,
                    network: None,
                    gpu: None,
                    writable_roots: None,
                },
                workspace: Some(ws_str.clone()),
                base_url: None,
                config: Some(cfg_str.clone()),
                origin: None,
            },
        )
        .await?;
    assert!(
        busy_perm_res.report.contains("permissions off"),
        "expected SetPermissions while busy to succeed, got: {}",
        busy_perm_res.report
    );
    let busy_reload_err = client
        .request::<_, ControlApplyResult>(
            "control/apply",
            ControlApplyParams {
                session_id: sid.clone(),
                control: ControlOp::Reload {},
                workspace: Some(ws_str.clone()),
                base_url: None,
                config: Some(cfg_str.clone()),
                origin: None,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(
        praxis::rpc::client::rpc_error_code(&busy_reload_err).as_deref(),
        Some("busy")
    );
    let _: TurnCancelResult = client
        .request(
            "turn/cancel",
            TurnCancelParams {
                session_id: sid.clone(),
                turn_id: Some(t4.turn_id.clone()),
                origin: None,
            },
        )
        .await?;
    let mut saw_cancelled = false;
    while let Some(Ok(notif)) = tokio::time::timeout(Duration::from_secs(5), sub.next())
        .await
        .expect("t4 cancel timeout")
    {
        if let SessionNotification::Event { turn_id, kind, .. } = notif
            && turn_id == t4.turn_id
        {
            if kind == "turn_cancelled" {
                saw_cancelled = true;
                break;
            }
            assert_ne!(kind, "turn_finished", "cancelled turn must not finish");
        }
    }
    assert!(saw_cancelled, "expected turn_cancelled");

    // 9. Crash & session/load reconnect: CRASH_EXIT fails turn cleanly; next turn resumes via session/load.
    let t5: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                session_id: Some(sid.clone()),
                turn: TurnOp::Message("CRASH_EXIT now".into()),
                images: Vec::new(),
                workspace: ws_str.clone(),
                model: None,
                effort: None,
                base_url: None,
                config: Some(cfg_str.clone()),
                client_msg_id: None,
                origin: None,
            },
        )
        .await?;
    let mut saw_failed = false;
    while let Some(Ok(notif)) = tokio::time::timeout(Duration::from_secs(5), sub.next())
        .await
        .expect("t5 crash timeout")
    {
        if let SessionNotification::Event { turn_id, kind, .. } = notif
            && turn_id == t5.turn_id
            && kind == "turn_failed"
        {
            saw_failed = true;
            break;
        }
    }
    assert!(saw_failed, "expected turn_failed after ACP child crash");

    let t6: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                session_id: Some(sid.clone()),
                turn: TurnOp::Message("resumed check".into()),
                images: Vec::new(),
                workspace: ws_str.clone(),
                model: None,
                effort: None,
                base_url: None,
                config: Some(cfg_str.clone()),
                client_msg_id: None,
                origin: None,
            },
        )
        .await?;
    let mut t6_text = String::new();
    while let Some(Ok(notif)) = tokio::time::timeout(Duration::from_secs(5), sub.next())
        .await
        .expect("t6 resume timeout")
    {
        if let SessionNotification::Event {
            turn_id,
            kind,
            payload,
            ..
        } = notif
            && turn_id == t6.turn_id
            && kind == "turn_finished"
        {
            t6_text = payload["text"].as_str().unwrap_or_default().to_owned();
            break;
        }
    }
    assert!(
        t6_text.contains("resumed check"),
        "expected session/load resume, got: {t6_text}"
    );

    // 10. Handoff works on ACP sessions using the exact same RPC & CLI pointers.
    let handoff: HandoffResult = client
        .request(
            "session/handoff",
            SessionHandoffParams {
                session_id: sid.clone(),
                through_seq: None,
                before: Some(5),
                after: Some(5),
                files: Vec::new(),
                format: Some(HandoffFormat::Prompt),
                note: Some("ACP handoff check".into()),
                origin: None,
            },
        )
        .await?;
    assert_eq!(handoff.session_id, sid);
    assert!(handoff.prompt.contains("praxis history around"));

    // 10b. Unsupported native-only session operations (session/fork, session/btw) are rejected on ACP sessions.
    let fork_err = client
        .request::<_, praxis::rpc::types::SessionForkResult>(
            "session/fork",
            praxis::rpc::types::SessionForkParams {
                expected_seq: None,
                session_id: sid.clone(),
                turn_id: None,
                boundary: None,
                prompt: None,
                btw_turns: Vec::new(),
                by_model: false,
                name: None,
                workspace: Some(ws_str.clone()),
                config: Some(cfg_str.clone()),
                origin: None,
            },
        )
        .await
        .unwrap_err();
    assert!(
        fork_err
            .to_string()
            .contains("ACP sessions do not support session/fork"),
        "unexpected fork error: {fork_err}"
    );

    let btw_err = client
        .request::<_, SessionBtwResult>(
            "session/btw",
            SessionBtwParams {
                session_id: sid.clone(),
                request_id: Some("btw-acp-1".into()),
                question: "quick question".into(),
                history: Vec::new(),
                workspace: Some(ws_str.clone()),
                config: Some(cfg_str.clone()),
                origin: None,
            },
        )
        .await
        .unwrap_err();
    assert!(
        btw_err
            .to_string()
            .contains("ACP sessions do not support /btw"),
        "unexpected btw error: {btw_err}"
    );

    // 10c. session/discard removes an unused ACP session cleanly without leaking its handle.
    let unused: SessionCreateResult = client
        .request(
            "session/create",
            SessionCreateParams {
                workspace: ws_str.clone(),
                model: None,
                effort: None,
                base_url: None,
                config: Some(cfg_str.clone()),
                backend: Some("acp".into()),
                profile: Some("echo".into()),
                worktree: None,
                branch: None,
                origin: None,
            },
        )
        .await?;
    let discarded: praxis::rpc::types::SessionDiscardResult = client
        .request(
            "session/discard",
            SessionIdParams {
                session_id: unused.session_id,
                workspace: Some(ws_str.clone()),
                config: Some(cfg_str.clone()),
                origin: None,
            },
        )
        .await?;
    assert!(discarded.discarded);

    // 11. Agent without loadSession fails explicitly after crash (never silently creates a blank session).
    let no_load: SessionCreateResult = client
        .request(
            "session/create",
            SessionCreateParams {
                workspace: ws_str.clone(),
                model: None,
                effort: None,
                base_url: None,
                config: Some(cfg_str.clone()),
                backend: Some("acp".into()),
                profile: Some("no_load".into()),
                worktree: None,
                branch: None,
                origin: None,
            },
        )
        .await?;
    let mut nl_sub = client.subscribe_session(&no_load.session_id, 0).await?;
    let nl_crash: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                session_id: Some(no_load.session_id.clone()),
                turn: TurnOp::Message("CRASH_EXIT".into()),
                images: Vec::new(),
                workspace: ws_str.clone(),
                model: None,
                effort: None,
                base_url: None,
                config: Some(cfg_str.clone()),
                client_msg_id: None,
                origin: None,
            },
        )
        .await?;
    while let Some(Ok(notif)) = tokio::time::timeout(Duration::from_secs(5), nl_sub.next())
        .await
        .expect("nl crash timeout")
    {
        if let SessionNotification::Event { turn_id, kind, .. } = notif
            && turn_id == nl_crash.turn_id
            && kind == "turn_failed"
        {
            break;
        }
    }
    let nl_retry: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                session_id: Some(no_load.session_id.clone()),
                turn: TurnOp::Message("should fail without loadSession".into()),
                images: Vec::new(),
                workspace: ws_str.clone(),
                model: None,
                effort: None,
                base_url: None,
                config: Some(cfg_str.clone()),
                client_msg_id: None,
                origin: None,
            },
        )
        .await?;
    let mut nl_reason = String::new();
    while let Some(Ok(notif)) = tokio::time::timeout(Duration::from_secs(5), nl_sub.next())
        .await
        .expect("nl retry timeout")
    {
        if let SessionNotification::Event {
            turn_id,
            kind,
            payload,
            ..
        } = notif
            && turn_id == nl_retry.turn_id
        {
            assert_ne!(
                kind, "turn_finished",
                "must NOT silently create a new session without loadSession"
            );
            if kind == "turn_failed" {
                nl_reason = payload["reason"].as_str().unwrap_or_default().to_owned();
                break;
            }
        }
    }
    assert!(
        nl_reason.contains("session/load"),
        "expected explicit session/load unavailable error, got: {nl_reason}"
    );
    Ok(())
}

#[tokio::test]
async fn rpc_acp_child_agent_spawn_and_queue_communication() -> Result<()> {
    use praxis::rpc::types::{
        AgentCallerParams, AgentListResult, AgentSpawnParams, AgentSpawnResult, SessionsListResult,
    };

    let tmp = TempDir::new()?;
    let state = tmp.path.join("state");
    let ws = tmp.path.join("ws");
    fs::create_dir_all(&state)?;
    fs::create_dir_all(&ws)?;
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/acp_echo.py");
    let cfg_path = tmp.path.join("config.toml");
    fs::write(
        &cfg_path,
        format!(
            r#"
[timeouts]
acp_commands_ms = 100

[agents.profiles.echo]
name = "Echo ACP"
command = "python3"
args = [{fixture:?}]
"#
        ),
    )?;
    let _daemon = spawn_daemon(&state, &cfg_path)?;
    let client = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "test",
        "0.1",
        Some(build_id().into()),
    )
    .await?;
    let ws_str = ws.display().to_string();
    let cfg_str = cfg_path.display().to_string();

    // Parent native session.
    let parent: SessionCreateResult = client
        .request(
            "session/create",
            SessionCreateParams {
                workspace: ws_str.clone(),
                model: None,
                effort: None,
                base_url: None,
                config: Some(cfg_str.clone()),
                backend: None,
                profile: None,
                worktree: None,
                branch: None,
                origin: None,
            },
        )
        .await?;

    let stale = client.request::<_, AgentSpawnResult>("agent/spawn", json!({
        "session_id": parent.session_id, "turn_id": "expired", "prompt": "must not run", "detach": false
    })).await.unwrap_err();
    assert!(stale.to_string().contains("active parent turn"), "{stale}");

    // Spawn an ACP child agent from the native parent session with a nickname.
    let spawned: AgentSpawnResult = client
        .request(
            "agent/spawn",
            AgentSpawnParams {
                acp_connect_ms: None,
                acp_idle_ms: None,
                acp_commands_ms: None,
                acp_compact_ms: Some(500),
                session_id: parent.session_id.clone(),
                turn_id: "t-parent-1".into(),
                prompt: "child task 1".into(),
                name: Some("worker-acp".into()),
                model: None,
                effort: None,
                mode: None,
                profile: Some("echo".into()),
                detach: Some(true),
                notify: Some(false),
                worktree: Some(false),
                group: None,
            },
        )
        .await?;
    let child_id = spawned.session_id;

    // Verify child appears in agent/list and sessions/list with parent, nickname, and backend=acp.
    let children: AgentListResult = client
        .request(
            "agent/list",
            AgentCallerParams {
                session_id: parent.session_id.clone(),
            },
        )
        .await?;
    assert_eq!(children.agents.len(), 1);
    assert_eq!(children.agents[0]["session_id"], child_id);
    assert_eq!(children.agents[0]["name"], "worker-acp");
    assert_eq!(children.agents[0]["backend"], "acp");
    assert_eq!(children.agents[0]["backend_profile"], "echo");

    let list: SessionsListResult = client
        .request(
            "sessions/list",
            SessionsListParams {
                workspace: Some(ws_str.clone()),
                all: Some(true),
                config: Some(cfg_str.clone()),
                origin: None,
                include_archived: None,
            },
        )
        .await?;
    let child_row = list
        .sessions
        .iter()
        .find(|s| s.session_id == child_id)
        .expect("child in sessions/list");
    assert_eq!(
        child_row.parent.as_deref(),
        Some(parent.session_id.as_str())
    );
    assert_eq!(child_row.name.as_deref(), Some("worker-acp"));
    assert_eq!(child_row.backend.as_deref(), Some("acp"));
    assert_eq!(child_row.backend_profile.as_deref(), Some("echo"));

    // Wait for child turn 1 to finish.
    let mut sub = client.subscribe_session(&child_id, 0).await?;
    let mut turn1_text = String::new();
    while let Some(Ok(notif)) = tokio::time::timeout(Duration::from_secs(5), sub.next())
        .await
        .expect("child t1 timeout")
    {
        if let SessionNotification::Event { kind, payload, .. } = notif
            && kind == "turn_finished"
        {
            turn1_text = payload["text"].as_str().unwrap_or_default().to_owned();
            break;
        }
    }
    assert!(
        turn1_text.starts_with(&format!(
            r#"echo[1|build]: <praxis-message source="agent" from="{}"#,
            parent.session_id
        )) && turn1_text.ends_with(r#"depth="1">child task 1</praxis-message>"#),
        "{turn1_text}"
    );

    // Queue a follow-up message via standard inbox/queue; verify turn 2 runs on the same child ACP session.
    let _: InboxQueueResult = client
        .request(
            "inbox/queue",
            InboxQueueParams {
                session_id: child_id.clone(),
                text: "child follow up".into(),
                images: Vec::new(),
                replaces: None,
                preserve_paused: false,
                replace_images: false,
                workspace: Some(ws_str.clone()),
                model: None,
                base_url: None,
                config: Some(cfg_str.clone()),
                client_msg_id: None,
                origin: None,
            },
        )
        .await?;
    let mut turn2_text = String::new();
    while let Some(Ok(notif)) = tokio::time::timeout(Duration::from_secs(5), sub.next())
        .await
        .expect("child t2 timeout")
    {
        if let SessionNotification::Event { kind, payload, .. } = notif
            && kind == "turn_finished"
        {
            turn2_text = payload["text"].as_str().unwrap_or_default().to_owned();
            break;
        }
    }
    assert!(
        turn2_text.contains("echo[2|build]: child follow up"),
        "{turn2_text}"
    );

    // A failed compact must not send the queued prompt. The next successful
    // reuse sees exactly three additional prompts on this same connection.
    for (notes, expected) in [("fail", "turn_failed"), ("preserve ID", "turn_finished")] {
        let _: AgentSpawnResult = client.request("agent/reuse", json!({
            "session_id": parent.session_id, "target": child_id,
            "prompt": "after compact", "compact": "always", "instructions": notes, "notify": false
        })).await?;
        let mut statuses = Vec::new();
        loop {
            let Some(notification) =
                tokio::time::timeout(Duration::from_secs(5), sub.next()).await?
            else {
                return Err("ACP reuse subscription closed".into());
            };
            if let SessionNotification::Event { kind, payload, .. } = notification? {
                if kind == "acp_compaction" {
                    statuses.push(payload["status"].clone());
                }
                if matches!(
                    kind.as_str(),
                    "turn_failed" | "turn_finished" | "turn_cancelled"
                ) {
                    assert_eq!(kind, expected, "{payload}");
                    let terminal = if notes == "fail" {
                        "failed"
                    } else {
                        "completed"
                    };
                    assert_eq!(statuses, [json!("in_progress"), json!(terminal)]);
                    if notes == "fail" {
                        let retained: bool = rusqlite::Connection::open(state.join("history.db"))?.query_row(
                            "SELECT payload->>'paused' FROM events WHERE session_id=?1 AND kind='inbox_queued' AND payload->>'text'='after compact'",
                            [&child_id], |row| row.get(0))?;
                        assert!(
                            retained,
                            "restart could replay the prompt without compaction"
                        );
                    } else {
                        let reply = payload["text"].as_str().unwrap();
                        assert!(
                            reply.starts_with(&format!(
                                r#"echo[5|build]: <praxis-message source="agent" from="{}"#,
                                parent.session_id
                            )) && reply.ends_with(r#"depth="1">after compact</praxis-message>"#),
                            "{reply}"
                        );
                    }
                    break;
                }
            }
        }
    }

    // Switching parent to Plan mode syncs `plan` mode onto newly spawned ACP children.
    let _: praxis::rpc::types::ControlApplyResult = client
        .request(
            "control/apply",
            praxis::rpc::types::ControlApplyParams {
                session_id: parent.session_id.clone(),
                control: praxis::ControlOp::SetMode(praxis::mode::Mode::Plan),
                workspace: Some(ws_str.clone()),
                base_url: None,
                config: Some(cfg_str.clone()),
                origin: None,
            },
        )
        .await?;
    let plan_spawned: AgentSpawnResult = client
        .request(
            "agent/spawn",
            AgentSpawnParams {
                acp_connect_ms: None,
                acp_idle_ms: None,
                acp_commands_ms: None,
                acp_compact_ms: None,
                session_id: parent.session_id.clone(),
                turn_id: "t-parent-2".into(),
                prompt: "plan child task".into(),
                name: Some("worker-acp-plan".into()),
                model: None,
                effort: None,
                mode: None,
                profile: Some("echo".into()),
                detach: Some(true),
                notify: Some(false),
                worktree: Some(false),
                group: None,
            },
        )
        .await?;
    let mut plan_sub = client
        .subscribe_session(&plan_spawned.session_id, 0)
        .await?;
    let mut plan_turn1_text = String::new();
    while let Some(Ok(notif)) = tokio::time::timeout(Duration::from_secs(5), plan_sub.next())
        .await
        .expect("plan child t1 timeout")
    {
        if let SessionNotification::Event { kind, payload, .. } = notif
            && kind == "turn_finished"
        {
            plan_turn1_text = payload["text"].as_str().unwrap_or_default().to_owned();
            break;
        }
    }
    assert!(
        plan_turn1_text.starts_with(&format!(
            r#"echo[1|plan]: <praxis-message source="agent" from="{}"#,
            parent.session_id
        )) && plan_turn1_text.ends_with(r#"depth="1">plan child task</praxis-message>"#),
        "{plan_turn1_text}"
    );
    // An acknowledged prompt with no terminal compaction update must fail.
    let _: TurnStartResult = client
        .request(
            "turn/start",
            json!({
                "session_id": child_id, "workspace": ws_str, "config": cfg_str,
                "turn": {"compact": {"instructions": "stalled"}}
            }),
        )
        .await?;
    let (kind, payload) = wait_next_turn_end(&mut sub).await?;
    assert_eq!(kind, "turn_failed", "{payload}");
    assert!(
        payload.to_string().contains("compaction timed out"),
        "{payload}"
    );
    let _: TurnStartResult = client
        .request(
            "turn/start",
            json!({
                "session_id": plan_spawned.session_id, "workspace": ws_str, "config": cfg_str,
                "turn": {"compact": {}}
            }),
        )
        .await?;
    let (kind, payload) = wait_next_turn_end(&mut plan_sub).await?;
    assert_eq!(kind, "turn_failed", "{payload}");
    assert!(
        payload.to_string().contains("command discovery timed out"),
        "{payload}"
    );
    let active: AgentSpawnResult = client
        .request(
            "agent/spawn",
            json!({
                "session_id": parent.session_id, "turn_id": "active", "profile": "echo",
                "prompt": "ACTIVE_BEYOND_IDLE", "acp_idle_ms": 400, "detach": true, "notify": false
            }),
        )
        .await?;
    let mut moving = client.subscribe_session(&active.session_id, 0).await?;
    let (kind, payload) = wait_next_turn_end(&mut moving).await?;
    assert_eq!(kind, "turn_finished", "{payload}");
    let slow: AgentSpawnResult = client
        .request(
            "agent/spawn",
            json!({
                "session_id": parent.session_id, "turn_id": "slow", "profile": "echo",
                "prompt": "SLOW_CANCEL", "acp_idle_ms": 150, "detach": true, "notify": false
            }),
        )
        .await?;
    let mut stalled = client.subscribe_session(&slow.session_id, 0).await?;
    let (kind, payload) = wait_next_turn_end(&mut stalled).await?;
    assert_eq!(kind, "turn_failed", "{payload}");
    assert!(
        payload.to_string().contains("prompt timed out"),
        "{payload}"
    );
    Ok(())
}

#[tokio::test]
async fn session_archive_hides_from_default_list_and_restores() -> Result<()> {
    let root = TempDir::new()?;
    let extra = "\n[[remote]]\nchannel = \"feishu\"\nuser = \"reader\"\nallow = [\"read\"]\n\n[[remote]]\nchannel = \"feishu\"\nuser = \"messenger\"\nallow = [\"read\", \"message\"]\n";
    let (workspace, state, config_path, _guard) =
        setup_gateway_daemon_with(&root.path, "http://127.0.0.1:9", extra)?;
    praxis::config::set_project_trust(&state, &workspace, true)?;
    let unadmitted_ws = root.path.join("unadmitted-ws");
    fs::create_dir_all(&unadmitted_ws)?;

    let client = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "praxis-test",
        env!("CARGO_PKG_VERSION"),
        Some(build_id().to_owned()),
    )
    .await?;
    let ws_str = workspace.display().to_string();
    let cfg_str = config_path.display().to_string();

    let created: SessionCreateResult = client
        .request(
            "session/create",
            SessionCreateParams {
                workspace: ws_str.clone(),
                model: Some("rpc-test".into()),
                effort: None,
                base_url: None,
                config: Some(cfg_str),
                backend: None,
                profile: None,
                worktree: None,
                branch: None,
                origin: None,
            },
        )
        .await?;
    let sid = created.session_id;

    let archived = client.session_archive(&sid, true).await?;
    assert!(archived.archived);
    assert!(archived.archived_at.is_some());

    let default_list = client
        .sessions_list(SessionsListParams {
            workspace: Some(ws_str.clone()),
            ..Default::default()
        })
        .await?;
    assert!(!default_list.sessions.iter().any(|s| s.session_id == sid));

    let with_archived = client
        .sessions_list(SessionsListParams {
            workspace: Some(ws_str.clone()),
            include_archived: Some(true),
            ..Default::default()
        })
        .await?;
    let archived_row = with_archived
        .sessions
        .iter()
        .find(|s| s.session_id == sid)
        .expect("archived session in include_archived list");
    assert_eq!(archived_row.archived_at, archived.archived_at);

    let archived_again = client.session_archive(&sid, true).await?;
    assert!(archived_again.archived);
    assert_eq!(archived_again.archived_at, archived.archived_at);

    let denied = client
        .request::<_, SessionArchiveResult>(
            "session/archive",
            SessionArchiveParams {
                session_id: sid.clone(),
                archived: false,
                origin: Some(Origin {
                    channel: "feishu".into(),
                    user: "reader".into(),
                }),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(
        praxis::rpc::client::rpc_error_code(&denied).as_deref(),
        Some("denied")
    );

    let unarchived = client.session_archive(&sid, false).await?;
    assert!(!unarchived.archived);
    assert_eq!(unarchived.archived_at, None);

    let restored_list = client
        .sessions_list(SessionsListParams {
            workspace: Some(ws_str),
            ..Default::default()
        })
        .await?;
    let restored_row = restored_list
        .sessions
        .iter()
        .find(|s| s.session_id == sid)
        .expect("unarchived session in default list");
    assert_eq!(restored_row.archived_at, None);
    Ok(())
}

#[tokio::test]
async fn forum_post_reply_update_and_permissions() -> Result<()> {
    use praxis::rpc::types::{
        ForumCreatePostParams, ForumCreateReplyParams, ForumDeletePostParams, ForumGetParams,
        ForumListParams, ForumUpdatePostParams, SessionNameParams, SessionNameResult,
    };

    let root = TempDir::new()?;
    let extra = "\n[[remote]]\nchannel = \"feishu\"\nuser = \"reader\"\nallow = [\"read\"]\n\n[[remote]]\nchannel = \"feishu\"\nuser = \"messenger\"\nallow = [\"read\", \"message\"]\n";
    let (workspace, state, config_path, _guard) =
        setup_gateway_daemon_with(&root.path, "http://127.0.0.1:9", extra)?;
    praxis::config::set_project_trust(&state, &workspace, true)?;
    let unadmitted_ws = root.path.join("unadmitted-ws");
    fs::create_dir_all(&unadmitted_ws)?;

    let client = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "praxis-test",
        env!("CARGO_PKG_VERSION"),
        Some(build_id().to_owned()),
    )
    .await?;
    let ws_str = workspace.display().to_string();
    let cfg_str = config_path.display().to_string();

    let created: SessionCreateResult = client
        .request(
            "session/create",
            SessionCreateParams {
                workspace: ws_str.clone(),
                model: Some("rpc-test".into()),
                effort: None,
                base_url: None,
                config: Some(cfg_str),
                backend: None,
                profile: None,
                worktree: None,
                branch: None,
                origin: None,
            },
        )
        .await?;
    let sid = created.session_id;
    let _: SessionNameResult = client
        .request(
            "session/name",
            SessionNameParams {
                session_id: sid.clone(),
                name: "scout-alpha".into(),
                origin: None,
            },
        )
        .await?;

    let post1 = client
        .forum_post(ForumCreatePostParams {
            title: "Shared findings on RPC cache".into(),
            body: "Line one\n\n\nLine two with details about latency.".into(),
            category: Some("Architecture".into()),
            tags: vec!["RPC".into(), "rpc".into(), "Cache".into()],
            workspace: Some(ws_str.clone()),
            author_kind: None,
            author_session_id: Some(sid.clone()),
            author_name: None,
            origin: None,
        })
        .await?
        .post;
    assert_eq!(post1.author_kind, "agent");
    assert_eq!(post1.author_session_id.as_deref(), Some(sid.as_str()));
    assert_eq!(post1.author_name, "scout-alpha");
    assert_eq!(post1.category, "architecture");
    assert_eq!(post1.tags, vec!["RPC", "Cache"]);
    assert_eq!(post1.status, "open");
    assert!(!post1.pinned);

    let post2 = client
        .forum_post(ForumCreatePostParams {
            title: "User question on workflow".into(),
            body: "How should we coordinate handoffs?".into(),
            category: None,
            tags: vec!["workflow".into()],
            workspace: None,
            author_kind: None,
            author_session_id: None,
            author_name: None,
            origin: None,
        })
        .await?
        .post;
    assert_eq!(post2.author_kind, "user");
    assert_eq!(post2.author_name, "user");
    assert_eq!(post2.category, "general");

    let by_cat = client
        .forum_list(ForumListParams {
            category: Some("ARCHITECTURE".into()),
            ..Default::default()
        })
        .await?;
    assert_eq!(by_cat.total, 1);
    assert_eq!(by_cat.posts[0].id, post1.id);
    assert_eq!(by_cat.categories, vec!["architecture", "general"]);

    let by_tag = client
        .forum_list(ForumListParams {
            tag: Some("cache".into()),
            ..Default::default()
        })
        .await?;
    assert_eq!(by_tag.total, 1);
    assert_eq!(by_tag.posts[0].id, post1.id);

    let by_search = client
        .forum_list(ForumListParams {
            search: Some("handoffs".into()),
            ..Default::default()
        })
        .await?;
    assert_eq!(by_search.total, 1);
    assert_eq!(by_search.posts[0].id, post2.id);

    let short_post1 = post1.id[..8].to_owned();
    let reply1 = client
        .forum_reply(ForumCreateReplyParams {
            post_id: short_post1.clone(),
            body: "First reply".into(),
            parent_reply_id: None,
            author_kind: None,
            author_session_id: Some(sid.clone()),
            author_name: None,
            origin: None,
        })
        .await?
        .reply;
    assert_eq!(reply1.post_id, post1.id);
    assert_eq!(reply1.author_name, "scout-alpha");

    let reply2 = client
        .forum_reply(ForumCreateReplyParams {
            post_id: short_post1.clone(),
            body: "Nested follow-up".into(),
            parent_reply_id: Some(reply1.id.clone()),
            author_kind: Some("user".into()),
            author_session_id: None,
            author_name: Some("alice".into()),
            origin: None,
        })
        .await?
        .reply;
    assert_eq!(reply2.parent_reply_id.as_deref(), Some(reply1.id.as_str()));

    let fetched = client
        .forum_get(ForumGetParams {
            post_id: short_post1.clone(),
            origin: None,
        })
        .await?;
    assert_eq!(fetched.post.id, post1.id);
    assert_eq!(fetched.post.reply_count, 2);
    assert_eq!(fetched.replies.len(), 2);
    assert_eq!(fetched.replies[0].id, reply1.id);
    assert_eq!(fetched.replies[1].id, reply2.id);
    assert_eq!(
        fetched.replies[1].parent_reply_id.as_deref(),
        Some(reply1.id.as_str())
    );

    let updated = client
        .forum_update(ForumUpdatePostParams {
            post_id: short_post1.clone(),
            title: None,
            body: None,
            category: None,
            tags: None,
            pinned: Some(true),
            status: Some("resolved".into()),
            origin: None,
        })
        .await?
        .post;
    assert!(updated.pinned);
    assert_eq!(updated.status, "resolved");

    let pinned_list = client.forum_list(ForumListParams::default()).await?;
    assert_eq!(pinned_list.posts[0].id, post1.id);
    assert_eq!(pinned_list.posts[0].reply_count, 2);
    assert_eq!(pinned_list.posts[0].last_reply_by.as_deref(), Some("alice"));
    assert!(pinned_list.posts[0].last_reply_at.is_some());

    let archived = client
        .forum_update(ForumUpdatePostParams {
            post_id: short_post1.clone(),
            title: None,
            body: None,
            category: None,
            tags: None,
            pinned: None,
            status: Some("archived".into()),
            origin: None,
        })
        .await?
        .post;
    assert_eq!(archived.status, "archived");

    let default_after_archive = client.forum_list(ForumListParams::default()).await?;
    assert!(!default_after_archive.posts.iter().any(|p| p.id == post1.id));
    assert!(default_after_archive.posts.iter().any(|p| p.id == post2.id));

    let reader_origin = Some(Origin {
        channel: "feishu".into(),
        user: "reader".into(),
    });
    let read_ok = client
        .forum_list(ForumListParams {
            origin: reader_origin.clone(),
            ..Default::default()
        })
        .await?;
    assert_eq!(read_ok.total, 1);

    let denied = client
        .forum_post(ForumCreatePostParams {
            title: "Should be denied".into(),
            body: "No write permission".into(),
            category: None,
            tags: vec![],
            workspace: None,
            author_kind: None,
            author_session_id: None,
            author_name: None,
            origin: reader_origin.clone(),
        })
        .await
        .unwrap_err();
    assert_eq!(
        praxis::rpc::client::rpc_error_code(&denied).as_deref(),
        Some("denied")
    );

    let messenger_origin = Some(Origin {
        channel: "feishu".into(),
        user: "messenger".into(),
    });
    let remote_post = client
        .forum_post(ForumCreatePostParams {
            title: "Remote post".into(),
            body: "Spoof attempt".into(),
            category: None,
            tags: vec![],
            workspace: Some(ws_str.clone()),
            author_kind: Some("system".into()),
            author_session_id: Some(sid.clone()),
            author_name: Some("spoofed".into()),
            origin: messenger_origin.clone(),
        })
        .await?
        .post;
    assert_eq!(remote_post.author_kind, "user");
    assert_eq!(remote_post.author_session_id, None);
    assert_eq!(remote_post.author_name, "feishu:messenger");
    assert_eq!(
        remote_post.workspace.as_deref(),
        Some(workspace.canonicalize()?.display().to_string().as_str())
    );

    let remote_reply = client
        .forum_reply(ForumCreateReplyParams {
            post_id: remote_post.id.clone(),
            body: "Remote reply".into(),
            parent_reply_id: None,
            author_kind: Some("system".into()),
            author_session_id: Some(sid.clone()),
            author_name: Some("spoofed".into()),
            origin: messenger_origin.clone(),
        })
        .await?
        .reply;
    assert_eq!(remote_reply.author_kind, "user");
    assert_eq!(remote_reply.author_session_id, None);
    assert_eq!(remote_reply.author_name, "feishu:messenger");

    let unadmitted_post_err = client
        .forum_post(ForumCreatePostParams {
            title: "Unadmitted ws post".into(),
            body: "Should be denied".into(),
            category: None,
            tags: vec![],
            workspace: Some(unadmitted_ws.display().to_string()),
            author_kind: None,
            author_session_id: None,
            author_name: None,
            origin: messenger_origin.clone(),
        })
        .await
        .unwrap_err();
    assert_eq!(
        praxis::rpc::client::rpc_error_code(&unadmitted_post_err).as_deref(),
        Some("denied")
    );

    let secret_post = client
        .forum_post(ForumCreatePostParams {
            title: "Local unadmitted post".into(),
            body: "Private workspace details".into(),
            category: None,
            tags: vec![],
            workspace: Some(unadmitted_ws.display().to_string()),
            author_kind: None,
            author_session_id: None,
            author_name: None,
            origin: None,
        })
        .await?
        .post;

    let denied_get = client
        .forum_get(ForumGetParams {
            post_id: secret_post.id.clone(),
            origin: reader_origin.clone(),
        })
        .await
        .unwrap_err();
    assert_eq!(
        praxis::rpc::client::rpc_error_code(&denied_get).as_deref(),
        Some("denied")
    );

    let denied_reply = client
        .forum_reply(ForumCreateReplyParams {
            post_id: secret_post.id.clone(),
            body: "Cross-workspace reply".into(),
            parent_reply_id: None,
            author_kind: None,
            author_session_id: None,
            author_name: None,
            origin: messenger_origin,
        })
        .await
        .unwrap_err();
    assert_eq!(
        praxis::rpc::client::rpc_error_code(&denied_reply).as_deref(),
        Some("denied")
    );

    let remote_list = client
        .forum_list(ForumListParams {
            origin: reader_origin,
            ..Default::default()
        })
        .await?;
    assert!(!remote_list.posts.iter().any(|p| p.id == secret_post.id));
    assert!(remote_list.posts.iter().any(|p| p.id == remote_post.id));
    assert_eq!(remote_list.total, 2);

    let deleted = client
        .forum_delete(ForumDeletePostParams {
            post_id: short_post1.clone(),
            origin: None,
        })
        .await?;
    assert!(deleted.deleted);

    let missing = client
        .forum_get(ForumGetParams {
            post_id: short_post1,
            origin: None,
        })
        .await
        .unwrap_err();
    assert_eq!(
        praxis::rpc::client::rpc_error_code(&missing).as_deref(),
        Some("not_found")
    );
    Ok(())
}

// Opt in with --ignored. Uses a local model stub and real shell processes.
#[tokio::test]
#[ignore = "eight hours of wall time"]
async fn overnight_wall_clock() -> Result<()> {
    let root = TempDir::new()?;
    let mut gateway = StubGateway::start()?;
    let (workspace, state, config_path, _guard) =
        setup_gateway_daemon(&root.path, &gateway.base_url())?;
    let mut client = RpcClient::connect_unix(
        &daemon::socket_path(&state),
        "praxis-auto-idle-test",
        "0.1.0",
        Some(build_id().to_owned()),
    )
    .await?;
    let created: SessionCreateResult = client
        .request(
            "session/create",
            SessionCreateParams {
                workspace: workspace.display().to_string(),
                model: Some("rpc-test".into()),
                effort: None,
                base_url: Some(gateway.base_url()),
                config: Some(config_path.display().to_string()),
                backend: None,
                profile: None,
                worktree: None,
                branch: None,
                origin: None,
            },
        )
        .await?;
    let session_id = created.session_id;
    let _: Value = client
        .request(
            "control/apply",
            praxis::rpc::types::ControlApplyParams {
                session_id: session_id.clone(),
                control: praxis::ControlOp::SetGoal {
                    text: "ship auto".into(),
                    check: None,
                },
                workspace: Some(workspace.display().to_string()),
                base_url: None,
                config: Some(config_path.display().to_string()),
                origin: None,
            },
        )
        .await?;
    let seconds =
        std::env::var("PRAXIS_SOAK_SECONDS").map_or(Ok(8 * 3600), |s| s.parse::<u64>())?;
    let start = std::time::Instant::now();
    let _: Value = client
        .request(
            "control/apply",
            praxis::rpc::types::ControlApplyParams {
                session_id: session_id.clone(),
                control: praxis::ControlOp::StartAuto {
                    turns: None,
                    time_ms: Some(seconds * 1000),
                    cost_usd: None,
                    goal: None,
                    unlimited: false,
                    overnight: true,
                    interval_ms: None,
                },
                workspace: Some(workspace.display().to_string()),
                base_url: None,
                config: Some(config_path.display().to_string()),
                origin: None,
            },
        )
        .await?;
    let mut turns = 0;
    let mut restarted = false;
    let mut guard = _guard;
    let db = rusqlite::Connection::open(state.join("history.db"))?;
    let delay = (seconds / 96).clamp(1, 300);
    loop {
        let elapsed = start.elapsed().as_secs();
        assert!(elapsed < seconds + 45, "missed time limit");
        if db.query_row("SELECT count(*) FROM events WHERE kind='auto_stopped' AND payload->>'reason' LIKE '%time limit%'", [], |r| r.get::<_,i64>(0))? > 0 { break; }
        let Ok(Some(req)) =
            tokio::time::timeout(Duration::from_secs(1), gateway.requests.recv()).await
        else {
            continue;
        };
        if !restarted && elapsed >= seconds / 2 {
            let pid = client.daemon_status().await?.pid;
            assert!(pid > 1);
            drop(client);
            assert_eq!(unsafe { libc::kill(pid as i32, libc::SIGKILL) }, 0);
            gateway.respond(final_answer("lost reply"))?;
            drop(guard);
            guard = spawn_daemon(&state, &config_path)?;
            client = RpcClient::connect_unix(
                &daemon::socket_path(&state),
                "soak",
                "0.1.0",
                Some(build_id().to_owned()),
            )
            .await?;
            restarted = true;
            eprintln!("restarted after {elapsed}s");
            continue;
        }
        if req["input"]
            .as_array()
            .and_then(|v| v.last())
            .is_some_and(|v| v["type"] == "function_call_output")
        {
            gateway.respond(final_answer("batch complete"))?;
        } else {
            turns += 1;
            eprintln!("turn {turns} at {elapsed}s");
            gateway.respond(json!([{"type":"function_call","name":"shell","call_id":format!("step-{turns}"),"arguments":json!({"command":format!("echo {turns} >> batches; sleep {delay}")}).to_string()}]))?;
        }
    }
    let batches = fs::read_to_string(workspace.join("batches"))?;
    assert!(restarted && turns >= 3 && start.elapsed().as_secs() + 1 >= seconds);
    assert_eq!(batches.lines().count(), turns);
    assert_eq!(
        batches
            .lines()
            .collect::<std::collections::HashSet<_>>()
            .len(),
        turns
    );
    Ok(())
}
