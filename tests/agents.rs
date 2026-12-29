mod common;

use praxis::rpc::{
    client::{RpcClient, rpc_error_code, rpc_error_message},
    types::{
        GroupSendParams, SessionAskNotification, SessionNotification, SessionQuestionReplyParams,
        WatchNotification,
    },
};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fs,
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

struct TempDir {
    path: PathBuf,
    _dir: tempfile::TempDir,
}

impl TempDir {
    fn new() -> Result<Self> {
        let dir = tempfile::Builder::new().prefix("prx-").tempdir_in("/tmp")?;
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

fn command(home: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_praxis"));
    cmd.env("HOME", home)
        .env("PRAXIS_API_KEY", "agents-test-key")
        .env("AGENTS_PRIVATE_B", "secret-b")
        .env_remove("AGENTS_MISSING_CRED")
        .env_remove("PRAXIS_HOST")
        .env_remove("PRAXIS_CALL_TOKEN")
        .env_remove("PRAXIS_CONFIG")
        .env_remove("PRAXIS_MODEL")
        .env_remove("PRAXIS_BASE_URL")
        .env_remove("PRAXIS_STATE_DIR")
        .env_remove("HTTP_PROXY")
        .env_remove("HTTPS_PROXY")
        .env_remove("ALL_PROXY")
        .env_remove("http_proxy")
        .env_remove("https_proxy")
        .env_remove("all_proxy")
        .env_remove("NO_PROXY")
        .env_remove("no_proxy");
    cmd
}

struct Gateway {
    addr: std::net::SocketAddr,
    requests: Receiver<Value>,
    responses: Option<Sender<Value>>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl Gateway {
    fn start() -> Result<Self> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        listener.set_nonblocking(true)?;
        let (requests_tx, requests_rx) = mpsc::channel();
        let (responses_tx, responses_rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_in_thread = Arc::clone(&stop);
        let handle = thread::spawn(move || {
            loop {
                if stop_in_thread.load(Ordering::Relaxed) {
                    break;
                }
                match listener.accept() {
                    Ok((stream, _)) => {
                        if stream.set_nonblocking(false).is_err() {
                            continue;
                        }
                        if serve(stream, &requests_tx, &responses_rx).is_err() {
                            continue;
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Ok(Self {
            addr,
            requests: requests_rx,
            responses: Some(responses_tx),
            stop,
            handle: Some(handle),
        })
    }

    fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    fn request(&mut self, timeout: Duration) -> Result<Value> {
        Ok(self.requests.recv_timeout(timeout)?)
    }

    fn respond(&self, output: Value) -> Result<()> {
        self.responses
            .as_ref()
            .ok_or("gateway closed")?
            .send(output)?;
        Ok(())
    }

    fn respond_http_error(&self, status: u16, body: &str) -> Result<()> {
        self.respond(json!({
            "gateway_error": true,
            "status": status,
            "body": body,
        }))
    }
}

impl Drop for Gateway {
    fn drop(&mut self) {
        self.responses.take();
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn serve(
    mut stream: std::net::TcpStream,
    requests: &Sender<Value>,
    responses: &Receiver<Value>,
) -> Result<()> {
    let request = read_request(&mut stream)?;
    requests
        .send(request)
        .map_err(|_| "the test dropped the request channel")?;
    let output = responses
        .recv()
        .map_err(|_| "the test dropped the response channel")?;
    if output.get("gateway_error").and_then(Value::as_bool) == Some(true) {
        let status = output["status"].as_u64().unwrap_or(500);
        let body = output["body"].as_str().unwrap_or("error");
        write!(
            stream,
            "HTTP/1.1 {status} Error\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )?;
        return Ok(());
    }
    let mut body = String::new();
    let text = common::text(&output);
    if !text.is_empty() {
        body.push_str(&common::text_delta(&text));
    }
    body.push_str(&common::completed("reconnect-test", &output, None));
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    )?;
    Ok(())
}

fn read_request(stream: &mut std::net::TcpStream) -> Result<Value> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    let mut length = 0usize;
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            return Err("the gateway connection closed before the request ended".into());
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
    std::io::Read::read_exact(&mut reader, &mut body)?;
    Ok(serde_json::from_slice(&body)?)
}

struct Daemon {
    child: Child,
}

impl Daemon {
    fn start(home: &Path, workspace: &Path, state: &Path) -> Result<Self> {
        Self::spawn(home, workspace, state, Stdio::null())
    }

    fn configured(home: &Path, workspace: &Path, state: &Path, config: &str) -> Result<Self> {
        let dir = home.join(".config/praxis");
        fs::create_dir_all(&dir)?;
        fs::write(dir.join("config.toml"), config)?;
        Self::spawn(home, workspace, state, Stdio::null())
    }

    fn spawn(home: &Path, workspace: &Path, state: &Path, stderr: Stdio) -> Result<Self> {
        let child = command(home)
            .arg("--workspace")
            .arg(workspace)
            .arg("--state-dir")
            .arg(state)
            .args(["daemon", "run"])
            .stdout(Stdio::null())
            .stderr(stderr)
            .spawn()?;
        let daemon = Self { child };
        let path = praxis::daemon::socket_path(state);
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if UnixStream::connect(&path).is_ok() {
                return Ok(daemon);
            }
            thread::sleep(Duration::from_millis(20));
        }
        Err(format!("no daemon is listening on {}", path.display()).into())
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Proc(Child);

impl Drop for Proc {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Layout {
    #[allow(dead_code)]
    root: TempDir,
    home: PathBuf,
    workspace: PathBuf,
    state: PathBuf,
}

impl Layout {
    fn new() -> Result<Self> {
        Self::with_root(TempDir::new()?)
    }

    /// Keep the workspace outside writable temp roots and GPU shared memory (/dev/shm).
    fn outside_tmp() -> Result<Self> {
        let dir = tempfile::tempdir_in("/var/tmp")?;
        let path = dir.path().to_path_buf();
        Self::with_root(TempDir { path, _dir: dir })
    }

    fn with_root(root: TempDir) -> Result<Self> {
        let home = root.path.join("home");
        let workspace = root.path.join("work");
        let state = root.path.join("state");
        fs::create_dir_all(&home)?;
        fs::create_dir_all(&workspace)?;
        fs::create_dir_all(&state)?;
        Ok(Self {
            root,
            home,
            workspace,
            state,
        })
    }
}

fn function_call(command: &str) -> Value {
    json!([{
        "type": "function_call",
        "name": "shell",
        "call_id": "c1",
        "arguments": json!({"command": command}).to_string()
    }])
}

fn python(code: &str) -> Value {
    json!([{
        "type": "function_call",
        "name": "python",
        "call_id": "c1",
        "arguments": json!({"code": code}).to_string()
    }])
}

fn python_sleep(seconds: u64) -> Value {
    json!([{
        "type": "function_call",
        "name": "python",
        "call_id": "c1",
        "arguments": json!({"code": format!("import time\ntime.sleep({seconds})")}).to_string()
    }])
}

fn final_answer(text: &str) -> Value {
    json!([{
        "type": "message",
        "role": "assistant",
        "content": [{"type": "output_text", "text": text}]
    }])
}

fn without_meter(value: &str) -> &str {
    value.split("\n\n[Praxis meter").next().unwrap()
}

fn visible_text(content: &str) -> String {
    let content = without_meter(content);
    let Some(start) = content.find("<praxis-message ") else {
        return content.to_owned();
    };
    let Some(header) = content[start..].find('>') else {
        return content.to_owned();
    };
    let body = &content[start + header + 1..];
    let body = body.strip_suffix("</praxis-message>").unwrap_or(body);
    body.replace("&lt;", "<").replace("&amp;", "&")
}

fn user_text(request: &Value) -> String {
    request["input"]
        .as_array()
        .and_then(|items| items.first())
        .and_then(|item| item["content"].as_str())
        .map(visible_text)
        .unwrap_or_default()
}

fn tool_blob(request: &Value) -> String {
    request["input"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| item["type"] == "function_call_output")
        .filter_map(|item| item["output"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

fn exec(layout: &Layout, base_url: &str, foreground: bool, prompt: &str) -> Result<Proc> {
    let mut cmd = command(&layout.home);
    cmd.arg("--workspace")
        .arg(&layout.workspace)
        .arg("--state-dir")
        .arg(&layout.state)
        .arg("exec");
    if foreground {
        cmd.arg("--foreground");
    }
    cmd.args(["--model", "reconnect-test", "--base-url"])
        .arg(base_url)
        .arg(prompt)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Ok(Proc(cmd.spawn()?))
}

fn db(state: &Path) -> Result<Connection> {
    let db = Connection::open(state.join("history.db"))?;
    db.busy_timeout(Duration::from_secs(5))?;
    Ok(db)
}

fn payloads(state: &Path, session: &str, kind: &str) -> Result<Vec<Value>> {
    let db = db(state)?;
    let mut stmt =
        db.prepare("SELECT payload FROM events WHERE session_id=?1 AND kind=?2 ORDER BY seq")?;
    let rows = stmt.query_map((session, kind), |row| row.get::<_, String>(0))?;
    rows.map(|text| Ok(serde_json::from_str(&text?)?)).collect()
}

fn wait_payload(state: &Path, session: &str, kind: &str) -> Result<Value> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(payload) = payloads(state, session, kind)?.pop() {
            return Ok(payload);
        }
        if Instant::now() >= deadline {
            return Err(format!("timed out waiting for {kind} on {session}").into());
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn children(state: &Path) -> Result<Vec<(String, Option<String>, String)>> {
    let db = db(state)?;
    let mut stmt = db.prepare(
        "SELECT id, name, parent_session FROM sessions WHERE parent_session IS NOT NULL ORDER BY rowid",
    )?;
    let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(Into::into)
}

fn parent_id(state: &Path) -> Result<String> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let db = db(state)?;
        let id: Option<String> = db
            .query_row(
                "SELECT id FROM sessions WHERE parent_session IS NULL ORDER BY rowid LIMIT 1",
                [],
                |row| row.get(0),
            )
            .ok();
        if let Some(id) = id {
            return Ok(id);
        }
        if Instant::now() >= deadline {
            return Err("timed out waiting for the parent session".into());
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn sessions_text(layout: &Layout, all: bool) -> Result<String> {
    let mut cmd = command(&layout.home);
    cmd.arg("--workspace")
        .arg(&layout.workspace)
        .arg("--state-dir")
        .arg(&layout.state)
        .arg("sessions");
    if all {
        cmd.arg("--all");
    }
    let out = cmd.output()?;
    if !out.status.success() {
        return Err(format!("sessions failed: {}", String::from_utf8_lossy(&out.stderr)).into());
    }
    Ok(String::from_utf8(out.stdout)?)
}

fn rpc_rt() -> Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?)
}

fn rpc_request(state: &Path, method: &str, params: Value) -> Result<Value> {
    let sock = praxis::daemon::socket_path(state);
    rpc_rt()?.block_on(async move {
        let client =
            RpcClient::connect_unix(&sock, "agents-test", env!("CARGO_PKG_VERSION"), None).await?;
        Ok(client.request(method, params).await?)
    })
}

fn status(state: &Path) -> Result<Value> {
    let sock = praxis::daemon::socket_path(state);
    rpc_rt()?.block_on(async move {
        let client =
            RpcClient::connect_unix(&sock, "agents-test", env!("CARGO_PKG_VERSION"), None).await?;
        Ok(serde_json::to_value(client.daemon_status().await?)?)
    })
}

struct Watcher {
    rt: tokio::runtime::Runtime,
    _client: RpcClient,
    sub: jsonrpsee::core::client::Subscription<WatchNotification>,
}

fn watch(state: &Path) -> Result<Watcher> {
    let rt = rpc_rt()?;
    let sock = praxis::daemon::socket_path(state);
    let (client, sub) = rt.block_on(async move {
        let client =
            RpcClient::connect_unix(&sock, "agents-test", env!("CARGO_PKG_VERSION"), None).await?;
        let mut sub = client.subscribe_watch(Some(0), None).await?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            match tokio::time::timeout_at(deadline, sub.next()).await {
                Ok(Some(Ok(WatchNotification::State { caught_up: true }))) => break,
                Ok(Some(Ok(_))) => {}
                Ok(Some(Err(err))) => return Err::<_, Box<dyn std::error::Error>>(err.into()),
                Ok(None) => return Err("watch closed".into()),
                Err(_) => return Err("watch did not catch up".into()),
            }
        }
        Ok((client, sub))
    })?;
    Ok(Watcher {
        rt,
        _client: client,
        sub,
    })
}

fn watch_frames(watcher: &mut Watcher, timeout: Duration) -> Result<Vec<Value>> {
    watcher.rt.block_on(async {
        let deadline = tokio::time::Instant::now() + timeout;
        let mut frames = Vec::new();
        while tokio::time::Instant::now() < deadline {
            let wait = deadline
                .saturating_duration_since(tokio::time::Instant::now())
                .min(Duration::from_millis(200));
            match tokio::time::timeout(wait, watcher.sub.next()).await {
                Ok(Some(Ok(WatchNotification::Event {
                    session_id,
                    workspace,
                    seq,
                    cursor,
                    turn_id,
                    kind,
                    payload,
                    ..
                }))) => {
                    frames.push(json!({
                        "type": "event",
                        "session_id": session_id,
                        "workspace": workspace,
                        "seq": seq,
                        "cursor": cursor,
                        "turn_id": turn_id,
                        "kind": kind,
                        "payload": payload,
                    }));
                }
                Ok(Some(Ok(_))) => {}
                Ok(None) => break,
                Ok(Some(Err(err))) => return Err(err.into()),
                Err(_) => {
                    if !frames.is_empty() {
                        break;
                    }
                }
            }
        }
        Ok(frames)
    })
}

fn top_ids(state: &Path) -> Result<Vec<String>> {
    if !state.join("history.db").exists() {
        return Ok(Vec::new());
    }
    let db = db(state)?;
    let mut stmt =
        db.prepare("SELECT id FROM sessions WHERE parent_session IS NULL ORDER BY rowid")?;
    let rows = stmt.query_map([], |row| row.get(0))?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(Into::into)
}

fn cli(layout: &Layout, args: &[&str]) -> Result<std::process::Output> {
    let output = command(&layout.home)
        .arg("--workspace")
        .arg(&layout.workspace)
        .arg("--state-dir")
        .arg(&layout.state)
        .args(args)
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "praxis {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(output)
}

fn resume(layout: &Layout, base_url: &str, session: &str, prompt: &str) -> Result<Proc> {
    let mut cmd = command(&layout.home);
    cmd.arg("--workspace")
        .arg(&layout.workspace)
        .arg("--state-dir")
        .arg(&layout.state)
        .args([
            "exec",
            "--session",
            session,
            "--model",
            "reconnect-test",
            "--base-url",
        ])
        .arg(base_url)
        .arg(prompt)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Ok(Proc(cmd.spawn()?))
}

fn exec_with(
    layout: &Layout,
    base_url: &str,
    session: Option<&str>,
    model: &str,
    prompt: &str,
    yes: bool,
) -> Result<Proc> {
    let mut cmd = command(&layout.home);
    cmd.arg("--workspace")
        .arg(&layout.workspace)
        .arg("--state-dir")
        .arg(&layout.state)
        .arg("exec");
    if yes {
        cmd.arg("--yes");
    }
    if let Some(session) = session {
        cmd.arg("--session").arg(session);
    }
    cmd.args(["--model", model, "--base-url"])
        .arg(base_url)
        .arg(prompt)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Ok(Proc(cmd.spawn()?))
}

/// Wait until the client has exited. Dropping it earlier kills the turn.
fn finish(mut proc: Proc) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if proc.0.try_wait()?.is_some() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err("exec did not exit".into());
        }
        thread::sleep(Duration::from_millis(20));
    }
}

/// Run one prompt to the end and return the session it created.
fn settle(layout: &Layout, gateway: &mut Gateway, prompt: &str) -> Result<String> {
    let before: HashSet<String> = top_ids(&layout.state)?.into_iter().collect();
    let proc = exec(layout, &gateway.base_url(), false, prompt)?;
    let request = gateway.request(Duration::from_secs(10))?;
    assert_eq!(user_text(&request), prompt, "{request}");
    gateway.respond(final_answer("settled"))?;
    finish(proc)?;
    let created: Vec<String> = top_ids(&layout.state)?
        .into_iter()
        .filter(|id| !before.contains(id))
        .collect();
    if created.len() != 1 {
        return Err(format!("expected one new session, got {created:?}").into());
    }
    Ok(created[0].clone())
}

fn has_user(request: &Value, text: &str) -> bool {
    request["input"].as_array().is_some_and(|items| {
        items.iter().any(|item| {
            item["role"] == "user"
                && item["content"]
                    .as_str()
                    .is_some_and(|content| visible_text(content) == text)
        })
    })
}

fn raw_user(request: &Value, text: &str) -> Option<String> {
    request["input"].as_array().and_then(|items| {
        items.iter().find_map(|item| {
            let content = item["content"].as_str()?;
            (item["role"] == "user" && visible_text(content) == text)
                .then(|| without_meter(content).to_owned())
        })
    })
}

fn has_tool(request: &Value) -> bool {
    request["input"].as_array().is_some_and(|items| {
        items
            .iter()
            .any(|item| item["type"] == "function_call_output")
    })
}

fn expect_quiet(gateway: &mut Gateway) -> Result<()> {
    match gateway.requests.recv_timeout(Duration::from_millis(400)) {
        Err(mpsc::RecvTimeoutError::Timeout) => Ok(()),
        Ok(request) => Err(format!("unexpected model call: {}", user_text(&request)).into()),
        Err(error) => Err(error.into()),
    }
}

/// The gateway serves one HTTP call at a time. Answer the child before reading
/// the parent's next call.
fn child_then_parent(
    gateway: &mut Gateway,
    child_prompt: &str,
    child_output: Value,
) -> Result<Value> {
    let child = gateway.request(Duration::from_secs(10))?;
    assert_eq!(user_text(&child), child_prompt, "{child}");
    gateway.respond(child_output)?;
    let parent = gateway.request(Duration::from_secs(10))?;
    Ok(parent)
}

#[test]
fn spawn_is_listed_under_its_parent_and_watched() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let daemon = Daemon::start(&layout.home, &layout.workspace, &layout.state)?;
    let mut watcher = watch(&layout.state)?;
    let _exec = exec(&layout, &gateway.base_url(), false, "spawn one named child")?;
    let parent = gateway.request(Duration::from_secs(10))?;
    assert_eq!(user_text(&parent), "spawn one named child");
    gateway.respond(function_call(
        "raw=$(praxis host agent spawn --name scout 'report from scout')\n\
         id=$(printf '%s\\n' \"$raw\" | python3 -c 'import json,sys; print(json.load(sys.stdin)[\"session_id\"])')\n\
         praxis host agent wait \"$id\"\n\
         printf '%s\\n' \"$raw\"",
    ))?;
    let followed = child_then_parent(
        &mut gateway,
        "report from scout",
        final_answer("scout done"),
    )?;
    let output = tool_blob(&followed);
    assert!(
        output.contains("scout done") || output.contains("finished"),
        "{output}"
    );
    gateway.respond(final_answer("parent done"))?;

    let parent_id = parent_id(&layout.state)?;
    let spawned = wait_payload(&layout.state, &parent_id, "agent_spawned")?;
    let child_id = spawned["childSessionId"]
        .as_str()
        .ok_or("agent_spawned has no child")?
        .to_owned();
    assert_eq!(spawned["name"], "scout");
    assert_eq!(spawned["detached"], false);
    let rows = children(&layout.state)?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].0, child_id);
    assert_eq!(rows[0].1.as_deref(), Some("scout"));
    assert_eq!(rows[0].2, parent_id);

    let hidden = sessions_text(&layout, false)?;
    assert!(!hidden.contains(&child_id), "{hidden}");
    assert!(hidden.contains(&parent_id), "{hidden}");
    let shown = sessions_text(&layout, true)?;
    let indented = shown
        .lines()
        .find(|line| line.contains(&child_id))
        .ok_or("child missing from sessions --all")?;
    assert!(indented.starts_with("  "), "{indented}");
    assert!(indented.contains("scout"), "{indented}");

    let frames = watch_frames(&mut watcher, Duration::from_secs(2))?;
    assert!(
        frames.iter().any(|frame| {
            frame["kind"] == "agent_spawned" && frame["payload"]["childSessionId"] == child_id
        }),
        "{frames:?}"
    );
    drop(daemon);
    Ok(())
}

#[test]
fn parent_end_cancels_a_child_that_is_still_running() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let daemon = Daemon::start(&layout.home, &layout.workspace, &layout.state)?;
    let _exec = exec(&layout, &gateway.base_url(), false, "cancel with me")?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(function_call(
        "praxis host agent spawn 'sleep please'\nsleep 2",
    ))?;
    child_then_parent(&mut gateway, "sleep please", python_sleep(30))?;
    gateway.respond(final_answer("scout is running"))?;
    let check = gateway.request(Duration::from_secs(10))?;
    assert!(
        check.to_string().contains("Ending this turn cancels"),
        "{check}"
    );
    gateway.respond(final_answer("parent done"))?;
    let child_id = children(&layout.state)?
        .into_iter()
        .next()
        .ok_or("no child")?
        .0;
    let payload = wait_payload(&layout.state, &child_id, "turn_cancelled")?;
    assert_eq!(payload["reason"], "所有者回合已结束", "{payload}");
    drop(daemon);
    Ok(())
}

#[test]
fn parent_end_spares_a_reused_child_turn() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let _daemon = Daemon::start(&layout.home, &layout.workspace, &layout.state)?;
    let _exec = exec(&layout, &gateway.base_url(), false, "reuse child")?;
    let timeout = Duration::from_secs(10);
    gateway.request(timeout)?;
    gateway.respond(python(
        "child = await praxis.spawn('original task')\nprint(await child.wait())",
    ))?;
    assert_eq!(user_text(&gateway.request(timeout)?), "original task");
    gateway.respond(final_answer("original done"))?;
    assert!(tool_blob(&gateway.request(timeout)?).contains("original done"));

    // The serial gateway holds the parent's request while reuse installs the next turn.
    let (child, _, parent) = children(&layout.state)?.remove(0);
    rpc_request(
        &layout.state,
        "agent/reuse",
        json!({"session_id": parent, "target": child, "prompt": "second task", "notify": false}),
    )?;
    gateway.respond(final_answer("parent done"))?;
    wait_idle(&layout.state, &parent)?;
    assert!(has_user(&gateway.request(timeout)?, "second task"));
    gateway.respond(final_answer("second done"))?;
    wait_idle(&layout.state, &child)?;
    assert!(payloads(&layout.state, &child, "turn_cancelled")?.is_empty());
    assert_eq!(payloads(&layout.state, &child, "turn_finished")?.len(), 2);
    Ok(())
}

#[test]
fn cancelling_the_parent_withdraws_a_reused_child_reminder() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let _daemon = Daemon::start(&layout.home, &layout.workspace, &layout.state)?;
    let _exec = exec(&layout, &gateway.base_url(), false, "cancel reused child")?;
    let timeout = Duration::from_secs(10);
    gateway.request(timeout)?;
    gateway.respond(python(
        "child = await praxis.spawn('original task')\nprint(await child.wait())",
    ))?;
    assert_eq!(user_text(&gateway.request(timeout)?), "original task");
    gateway.respond(final_answer("original done"))?;
    assert!(tool_blob(&gateway.request(timeout)?).contains("original done"));

    // The serial gateway holds the parent's model request while reuse installs
    // the child's next task with the default automatic reminder.
    let (child, _, parent) = children(&layout.state)?.remove(0);
    rpc_request(
        &layout.state,
        "agent/reuse",
        json!({"session_id": parent, "target": child, "prompt": "second task"}),
    )?;
    let armed: i64 = db(&layout.state)?.query_row(
        "SELECT count(*) FROM notifies WHERE holder=?1 AND target=?2 AND holder_turn IS NOT NULL",
        [&parent, &child],
        |row| row.get(0),
    )?;
    assert_eq!(
        armed, 1,
        "reuse did not bind the reminder to the parent turn"
    );

    // Cancel the parent before it answers. The reused child turn is not owned
    // by the parent turn, so it keeps running; its old reminder must not wake
    // the cancelled parent afterwards.
    let cancelled: Value =
        rpc_request(&layout.state, "turn/cancel", json!({"session_id": parent}))?;
    assert_eq!(cancelled["turn_id"], "t1");
    gateway.respond(final_answer("late parent answer"))?;
    wait_idle(&layout.state, &parent)?;
    assert_eq!(
        wait_payload(&layout.state, &parent, "turn_cancelled")?["reason"],
        "cancelled"
    );
    let left: i64 = db(&layout.state)?.query_row(
        "SELECT count(*) FROM notifies WHERE holder=?1",
        [&parent],
        |row| row.get(0),
    )?;
    assert_eq!(left, 0, "cancelling the parent left its reminder armed");

    let request = gateway.request(timeout)?;
    assert!(has_user(&request, "second task"), "{request}");
    gateway.respond(final_answer("second done"))?;
    wait_idle(&layout.state, &child)?;

    // Both child results stay queryable, including the old one.
    let finished = payloads(&layout.state, &child, "turn_finished")?;
    assert_eq!(finished.len(), 2, "{finished:?}");
    assert!(
        finished[0]["text"]
            .as_str()
            .unwrap_or("")
            .contains("original done")
    );
    assert!(
        finished[1]["text"]
            .as_str()
            .unwrap_or("")
            .contains("second done")
    );
    let rows = rpc_request(
        &layout.state,
        "session/peerHistory",
        json!({"session_id": parent, "target": child, "limit": 20, "calls": false}),
    )?;
    let texts: Vec<&str> = rows
        .as_array()
        .into_iter()
        .flatten()
        .filter(|row| row["kind"] == "turn_finished")
        .filter_map(|row| row["payload"]["text"].as_str())
        .collect();
    assert!(
        texts.iter().any(|text| text.contains("original done"))
            && texts.iter().any(|text| text.contains("second done")),
        "{texts:?}"
    );

    // The cancelled parent got no reminder and started no new turn.
    assert_eq!(payloads(&layout.state, &parent, "turn_started")?.len(), 1);
    let reminders: Vec<Value> = payloads(&layout.state, &parent, "inbox_queued")?
        .into_iter()
        .filter(|payload| {
            payload["from"] == child
                && (payload["reminder_turn"] == "t2"
                    || payload["text"]
                        .as_str()
                        .is_some_and(|text| text.contains("second done")))
        })
        .collect();
    assert!(reminders.is_empty(), "stale child reminder: {reminders:?}");

    // The same child is reusable again after the parent's cancellation.
    rpc_request(
        &layout.state,
        "agent/reuse",
        json!({"session_id": parent, "target": child, "prompt": "third task"}),
    )?;
    let request = gateway.request(timeout)?;
    assert!(has_user(&request, "third task"), "{request}");
    gateway.respond(final_answer("third done"))?;
    wait_idle(&layout.state, &child)?;
    let finished = payloads(&layout.state, &child, "turn_finished")?;
    assert_eq!(finished.len(), 3, "{finished:?}");
    assert!(
        finished[2]["text"]
            .as_str()
            .unwrap_or("")
            .contains("third done")
    );
    assert_eq!(payloads(&layout.state, &parent, "turn_started")?.len(), 1);
    // The idle parent's new reuse task still gets its completion reminder;
    // it must not be bound to the earlier cancelled turn's holder_turn.
    let reminder = payloads(&layout.state, &parent, "inbox_queued")?
        .into_iter()
        .find(|payload| {
            payload["from"] == child
                && payload["text"]
                    .as_str()
                    .is_some_and(|text| text.contains("third done"))
        })
        .ok_or("the new reuse completion reminder was dropped")?;
    assert_eq!(reminder["paused"], true, "{reminder}");
    Ok(())
}

#[test]
fn detached_child_survives_the_parent_turn() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let daemon = Daemon::start(&layout.home, &layout.workspace, &layout.state)?;
    let _exec = exec(&layout, &gateway.base_url(), false, "detach")?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(function_call(
        "praxis host agent spawn --detach 'stay up'\nsleep 2",
    ))?;
    let _parent = child_then_parent(&mut gateway, "stay up", python_sleep(30))?;
    gateway.respond(final_answer("parent done"))?;
    let parent_id = parent_id(&layout.state)?;
    wait_payload(&layout.state, &parent_id, "turn_finished")?;
    thread::sleep(Duration::from_millis(300));
    let child_id = children(&layout.state)?
        .into_iter()
        .next()
        .ok_or("no child")?
        .0;
    assert!(
        payloads(&layout.state, &child_id, "turn_cancelled")?.is_empty(),
        "a detached child was cancelled with its owner"
    );
    let live = status(&layout.state)?;
    let row = live["sessions"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|row| row["session_id"] == child_id)
        .ok_or_else(|| format!("detached child missing from status: {live}"))?;
    assert_eq!(row["busy"], true, "{row}");
    assert_eq!(row["parent"], parent_id);
    let name = row["name"].as_str().unwrap_or("");
    let parts: Vec<_> = name.split('-').collect();
    assert!(
        parts.len() >= 2
            && parts
                .iter()
                .all(|part| { !part.is_empty() && part.chars().all(|ch| ch.is_ascii_lowercase()) }),
        "{row}"
    );

    let cancelled = command(&layout.home)
        .arg("--workspace")
        .arg(&layout.workspace)
        .arg("--state-dir")
        .arg(&layout.state)
        .args(["session", &child_id, "cancel"])
        .output()?;
    assert!(
        cancelled.status.success(),
        "{}",
        String::from_utf8_lossy(&cancelled.stderr)
    );
    let payload = wait_payload(&layout.state, &child_id, "turn_cancelled")?;
    assert_eq!(payload["reason"], "cancelled", "{payload}");
    drop(daemon);
    Ok(())
}

#[test]
fn max_running_rejects_another_spawn() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let daemon = Daemon::configured(
        &layout.home,
        &layout.workspace,
        &layout.state,
        "[agents]\nmax_running = 1\n",
    )?;
    let _exec = exec(&layout, &gateway.base_url(), false, "two children")?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(function_call(
        "a=$(praxis host agent spawn 'first child' 2>&1 || true)\n\
         b=$(praxis host agent spawn 'second child' 2>&1 || true)\n\
         printf '%s\\n%s\\n' \"$a\" \"$b\"\n\
         sleep 2",
    ))?;
    let child = gateway.request(Duration::from_secs(10))?;
    assert_eq!(user_text(&child), "first child", "{child}");
    thread::sleep(Duration::from_millis(300));
    gateway.respond(final_answer("first done"))?;
    let parent = gateway.request(Duration::from_secs(10))?;
    let output = tool_blob(&parent);
    assert!(output.contains("max_running"), "{output}");
    assert_eq!(children(&layout.state)?.len(), 1);
    gateway.respond(final_answer("parent done"))?;
    drop(daemon);
    Ok(())
}

#[test]
fn a_child_cannot_spawn() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let daemon = Daemon::start(&layout.home, &layout.workspace, &layout.state)?;
    let _exec = exec(&layout, &gateway.base_url(), false, "nest")?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(function_call(
        "raw=$(praxis host agent spawn 'try to nest')\n\
         id=$(printf '%s\\n' \"$raw\" | python3 -c 'import json,sys; print(json.load(sys.stdin)[\"session_id\"])')\n\
         praxis host agent wait \"$id\"",
    ))?;
    let child = gateway.request(Duration::from_secs(10))?;
    assert_eq!(user_text(&child), "try to nest", "{child}");
    gateway.respond(function_call("praxis host agent spawn 'too deep'"))?;
    let child = gateway.request(Duration::from_secs(10))?;
    let output = tool_blob(&child);
    assert!(output.contains("not allowed"), "{output}");
    gateway.respond(final_answer("child done"))?;
    let parent = gateway.request(Duration::from_secs(10))?;
    assert!(
        tool_blob(&parent).contains("child done") || tool_blob(&parent).contains("finished"),
        "{parent}"
    );
    gateway.respond(final_answer("parent done"))?;
    drop(daemon);
    Ok(())
}

#[test]
fn foreground_detach_is_invalid() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let _exec = exec(&layout, &gateway.base_url(), true, "no daemon")?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(function_call("praxis host agent spawn --detach 'nowhere'"))?;
    let parent = gateway.request(Duration::from_secs(10))?;
    let output = tool_blob(&parent);
    assert!(output.contains("detach is not available"), "{output}");
    gateway.respond(final_answer("done"))?;
    Ok(())
}

#[test]
fn python_steers_an_acp_child_and_tracks_delivery() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/acp_echo.py");
    let config = format!(
        r#"
[agents]
discover_acp = false
[agents.profiles.local_fixture]
command = "python3"
args = [{fixture:?}]
env = {{ ACP_AGENT_NAME = "agy" }}
"#
    );
    let _daemon = Daemon::configured(&layout.home, &layout.workspace, &layout.state, &config)?;
    let _exec = exec(&layout, &gateway.base_url(), false, "steer fixture")?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(python(
        r#"
peer = await praxis.spawn('WAIT_STEER', profile='local_fixture', notify=False)
turn = (await peer.status()).turn_id
receipt = await peer.send_message('change course', how='steer', turn_id=turn, notify=False)
answer = await peer.wait(timeout=5)
await receipt.status()
assert receipt.state == 'delivered' and receipt.turn_id == turn
print(answer)
"#,
    ))?;
    let output = tool_blob(&gateway.request(Duration::from_secs(10))?);
    let output: Value = serde_json::from_str(without_meter(&output))?;
    let reply = output["output"].as_str().unwrap();
    assert!(
        reply.contains(&format!(
            r#"steered:<praxis-message source="agent" from="{}"#,
            parent_id(&layout.state)?
        )),
        "{reply}"
    );
    assert!(
        reply.contains(r#"depth="1">change course</praxis-message> done"#),
        "{reply}"
    );
    gateway.respond(final_answer("done"))?;
    wait_idle(&layout.state, &parent_id(&layout.state)?)?;
    Ok(())
}

#[test]
fn python_spawns_two_children_and_reads_both_answers() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let daemon = Daemon::start(&layout.home, &layout.workspace, &layout.state)?;
    let _exec = exec(&layout, &gateway.base_url(), false, "two children")?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(python(
        "import asyncio\n\
         left, right = await asyncio.gather(\n\
             praxis.spawn('alpha'),\n\
             praxis.spawn('beta'),\n\
         )\n\
         print('A', await left.wait())\n\
         print('B', await right.wait())\n",
    ))?;
    let mut pending = HashSet::from(["alpha", "beta"]);
    while !pending.is_empty() {
        let request = gateway.request(Duration::from_secs(10))?;
        let text = user_text(&request);
        assert!(pending.remove(text.as_str()), "{text}");
        gateway.respond(final_answer(&format!("answer-{text}")))?;
    }
    let parent = gateway.request(Duration::from_secs(10))?;
    let output = tool_blob(&parent);
    assert!(output.contains("answer-alpha"), "{output}");
    assert!(output.contains("answer-beta"), "{output}");
    gateway.respond(final_answer("combined"))?;
    let owner = parent_id(&layout.state)?;
    wait_idle(&layout.state, &owner)?;
    assert_eq!(payloads(&layout.state, &owner, "turn_started")?.len(), 1);
    drop(daemon);
    Ok(())
}

#[test]
fn python_inspects_peer_calls_and_pages_history() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let daemon = Daemon::start(&layout.home, &layout.workspace, &layout.state)?;
    let _exec = exec(&layout, &gateway.base_url(), false, "inspect child")?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(python(
        r#"child = await praxis.spawn('run tool')
await child.wait()
state = await child.inspect()
assert state.progress is None, state.progress
page = await praxis.history.search("probe", session=child, project=".")
hit, = page.items
assert (hit.kind, hit.session_id, hit.turn_id) == ("report", child.id, state.turn_id), hit
assert "probe passed" in hit.snippet and page.next_before is None
preview = await child.diff(state.turn_id)
assert preview["turns"] == [state.turn_id] and not preview["can_revert"], preview
recap = await child.recap()
assert 'run tool' in recap and 'probe passed' in recap and 'printf probe' in recap, recap
assert await child.compactions() == []
report = await child.report()
assert (report.task,report.summary,report.validation,report.blockers) == ('run tool','ready','probe passed',None),report
call, = await child.calls(limit=1)
assert call.command == 'printf probe' and call.exit_code == 0
assert call.tool and call.duration_ms >= 0 and 'probe' in call.output
older, = await child.history(before=call.seq, limit=1)
same, = await child.history(after=older.seq, limit=1)
assert same.seq == call.seq and same.kind == 'execution_finished'
assert not await child.calls(after=call.seq)
assert not await child.calls(turn_id="other", failed=True)
bad, = await child.calls(turn_id=call.turn_id, failed=True, limit=1)
assert bad.failed and bad.seq < call.seq and bad.truncated and bad.outputId
assert len(bad.output) == 512 and "E921" not in bad.output
assert (await bad.output.tail(1)).lines == ["错误 E921"]
first = await bad.output.search("错误", limit=1)
assert first.lines == ["错误 一"] and not first.eof
last = await bad.output.search("错误", offset=first.nextOffset, limit=1)
assert last.lines == ["错误 E921"] and last.eof
assert (await bad.output.lines(offset=first.nextOffset, limit=1)).lines == ["中间"]
assert [c.seq for c in await child.calls(failed=False, after=bad.seq)] == [call.seq]
for level in ('summary', 'folded', 'light', 'full'):
    report = await child.summary(level, turn_id=call.turn_id)
    assert 'done' in report and '3 次调用' in report, report
    assert ('printf probe' in report) == (level != 'summary'), report
assert '0 次调用' in await child.summary(after=call.seq)
print('peer inspected')"#,
    ))?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(python(
        "await praxis.submit_report('ready', validation='probe passed')",
    ))?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(function_call(
        r"printf '%020000d\n错误 一\n中间\n错误 E921' 0; false",
    ))?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(function_call("printf probe"))?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(final_answer("done"))?;
    let parent = gateway.request(Duration::from_secs(10))?;
    assert!(
        tool_blob(&parent).contains("peer inspected"),
        "{}",
        tool_blob(&parent)
    );
    gateway.respond(final_answer("ok"))?;
    drop(daemon);
    Ok(())
}

#[test]
fn python_keeps_an_agent_handle_across_code_blocks() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let daemon = Daemon::start(&layout.home, &layout.workspace, &layout.state)?;
    let _exec = exec(&layout, &gateway.base_url(), false, "hold a handle")?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(python(
        "agent = await praxis.spawn('remember me')\nprint('ID', agent.id)\n",
    ))?;
    let mut remembered = false;
    let follow = loop {
        let request = gateway.request(Duration::from_secs(10))?;
        if user_text(&request) == "remember me" {
            gateway.respond(final_answer("remembered"))?;
            remembered = true;
            continue;
        }
        break request;
    };
    assert!(tool_blob(&follow).contains("ID "), "{follow}");
    gateway.respond(python("print('TEXT', await agent.wait())\n"))?;
    if !remembered {
        let child = gateway.request(Duration::from_secs(10))?;
        assert_eq!(user_text(&child), "remember me", "{child}");
        gateway.respond(final_answer("remembered"))?;
    }
    let parent = gateway.request(Duration::from_secs(10))?;
    let output = tool_blob(&parent);
    assert!(output.contains("TEXT remembered"), "{output}");
    gateway.respond(final_answer("ok"))?;
    drop(daemon);
    Ok(())
}

#[test]
fn idle_child_releases_interpreters_and_resumes_with_history() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let _daemon = Daemon::start(&layout.home, &layout.workspace, &layout.state)?;
    let _exec = exec(&layout, &gateway.base_url(), false, "check cleanup")?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(python(
        "child = await praxis.spawn('record pids', name='pid-worker')\nprint(await child.wait())",
    ))?;
    let child = gateway.request(Duration::from_secs(10))?;
    assert_eq!(user_text(&child), "record pids");
    let (id, _, owner) = children(&layout.state)?.remove(0);
    let followup = json!({"session_id": owner, "target": id, "prompt":"must not queue"});
    assert!(rpc_failure(&layout.state, "agent/reuse", followup.clone())?.contains("busy"));
    gateway.respond(function_call("echo $$ > shell.pid"))?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(python(
        "import os, pathlib\npathlib.Path('python.pid').write_text(str(os.getpid()))",
    ))?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(final_answer("recorded"))?;
    let parent = gateway.request(Duration::from_secs(10))?;
    assert!(tool_blob(&parent).contains("recorded"));
    let deadline = Instant::now() + Duration::from_secs(5);
    for file in ["shell.pid", "python.pid"] {
        let pid = std::fs::read_to_string(layout.workspace.join(file))?
            .trim()
            .parse::<i32>()?;
        while unsafe { libc::kill(pid, 0) } == 0 {
            assert!(Instant::now() < deadline, "{file} {pid} still alive");
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ESRCH)
        );
    }
    gateway.respond(python(
        r#"previous_id = child.id
child, = await praxis.agents()
assert child.id == previous_id and (await child.status()).status == 'idle'
assert child.snapshot["last_task"] == "record pids" and child.snapshot["context_window"] > 0
assert not (await child.inbox.list())['paused']
delivery = await child.send_message('verify the recorded processes')
assert (await delivery.wait()).state == 'delivered'
print('FOLLOWUP', await child.wait())"#,
    ))?;
    let resumed = gateway.request(Duration::from_secs(10))?;
    assert!(has_user(&resumed, "record pids"));
    assert!(has_user(&resumed, "verify the recorded processes"));
    gateway.respond(final_answer("verified"))?;
    let parent = gateway.request(Duration::from_secs(10))?;
    assert!(tool_blob(&parent).contains("FOLLOWUP verified"));
    gateway.respond(python(
        "print('COMPACT', await child.compact('retain process records'))",
    ))?;
    let summary = gateway.request(Duration::from_secs(10))?;
    assert!(
        summary.to_string().contains("retain process records"),
        "{}",
        tool_blob(&summary)
    );
    gateway.respond(final_answer("PID history"))?;
    let parent = gateway.request(Duration::from_secs(10))?;
    assert!(
        tool_blob(&parent).contains("COMPACT"),
        "{}",
        tool_blob(&parent)
    );
    gateway.respond(python("child = await praxis.reuse('pid-worker', 'new task', compact='always', instructions='retain verification')\nassert child.id == previous_id\nprint('RESULT', await child.wait())"))?;
    let summary = gateway.request(Duration::from_secs(10))?;
    assert!(
        summary.to_string().contains("retain verification"),
        "{}",
        tool_blob(&summary)
    );
    gateway.respond(final_answer("PID-VERIFIED"))?;
    let resumed = gateway.request(Duration::from_secs(10))?;
    assert!(has_user(&resumed, "new task"), "{}", tool_blob(&resumed));
    assert!(resumed.to_string().contains("PID-VERIFIED"));
    gateway.respond(final_answer("completed"))?;
    let parent = gateway.request(Duration::from_secs(10))?;
    assert!(tool_blob(&parent).contains("RESULT completed"));
    gateway.respond(python("child = await praxis.reuse(child, 'verify again', compact='never')\nprint(await child.wait())"))?;
    let resumed = gateway.request(Duration::from_secs(10))?;
    assert!(has_user(&resumed, "verify again") && has_user(&resumed, "new task"));
    gateway.respond(final_answer("checked again"))?;
    let parent = gateway.request(Duration::from_secs(10))?;
    assert!(tool_blob(&parent).contains("checked again"));
    rpc_request(&layout.state, "inbox/pause", json!({"session_id": id}))?;
    assert!(rpc_failure(&layout.state, "agent/reuse", followup)?.contains("paused"));
    gateway.respond(final_answer("ok"))?;
    Ok(())
}

#[test]
fn python_child_sees_its_owner() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let daemon = Daemon::start(&layout.home, &layout.workspace, &layout.state)?;
    let _exec = exec(&layout, &gateway.base_url(), false, "who owns the child")?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(python(
        "agent = await praxis.spawn('who owns me')\nimport time\ntime.sleep(2)\nprint(agent.id)\n",
    ))?;
    let child = gateway.request(Duration::from_secs(10))?;
    assert_eq!(user_text(&child), "who owns me", "{child}");
    gateway.respond(python(
        "owner = await praxis.parent.inspect()\nassert owner.progress['tool'] == 'python' and 'praxis.spawn' in owner.progress['command'], owner\nprint('OWNER', praxis.parent.id)\n",
    ))?;
    let child = gateway.request(Duration::from_secs(10))?;
    let owner = parent_id(&layout.state)?;
    let output = tool_blob(&child);
    assert!(output.contains(&format!("OWNER {owner}")), "{output}");
    gateway.respond(final_answer("child done"))?;
    let parent = gateway.request(Duration::from_secs(10))?;
    let _ = parent;
    gateway.respond(final_answer("ok"))?;
    drop(daemon);
    Ok(())
}

#[test]
fn python_spawn_is_cancelled_when_the_parent_turn_ends() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let daemon = Daemon::start(&layout.home, &layout.workspace, &layout.state)?;
    let _exec = exec(
        &layout,
        &gateway.base_url(),
        false,
        "cancel the library child",
    )?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(python(
        "agent = await praxis.spawn('sleep please')\nimport time\ntime.sleep(2)\nprint(agent.id)\n",
    ))?;
    child_then_parent(&mut gateway, "sleep please", python_sleep(30))?;
    let mut done = final_answer("parent done");
    done[0]["phase"] = json!("final_answer");
    gateway.respond(done)?;
    let child_id = children(&layout.state)?
        .into_iter()
        .next()
        .ok_or("no child")?
        .0;
    let payload = wait_payload(&layout.state, &child_id, "turn_cancelled")?;
    assert_eq!(payload["reason"], "所有者回合已结束", "{payload}");
    drop(daemon);
    Ok(())
}

#[test]
fn a_session_is_addressed_by_name_or_prefix() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let daemon = Daemon::start(&layout.home, &layout.workspace, &layout.state)?;
    let target = settle(&layout, &mut gateway, "idle builder")?;
    let sender = settle(&layout, &mut gateway, "idle messenger")?;
    let named = cli(&layout, &["session", &target, "name", "builder"])?;
    assert!(String::from_utf8(named.stdout)?.contains("name builder"));
    let prefix = &target[..6];
    let proc = resume(&layout, &gateway.base_url(), &sender, "leave a note")?;
    let request = gateway.request(Duration::from_secs(10))?;
    assert!(has_user(&request, "leave a note"), "{request}");
    gateway.respond(python(&format!(
        "named = await praxis.session('builder').send('note for later', how='steer')\n\
         prefixed = await praxis.session({prefix:?}).send('by prefix', how='steer')\n\
         print('SEQ', named, prefixed)\n"
    )))?;
    let followed = gateway.request(Duration::from_secs(10))?;
    let output = tool_blob(&followed);
    assert!(output.contains("SEQ"), "{output}");
    let steered = payloads(&layout.state, &target, "inbox_steered")?;
    assert_eq!(steered.len(), 2, "{steered:?}");
    assert_eq!(steered[0]["text"], "note for later");
    assert_eq!(steered[1]["text"], "by prefix");
    assert_eq!(steered[0]["target_turn"], "inbox");
    assert_eq!(steered[0]["from"], sender);
    assert_eq!(payloads(&layout.state, &target, "turn_started")?.len(), 1);
    gateway.respond(final_answer("done"))?;
    finish(proc)?;
    expect_quiet(&mut gateway)?;
    drop(daemon);
    Ok(())
}

#[test]
fn a_watch_is_delivered_after_the_daemon_restarts() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let daemon = Daemon::start(&layout.home, &layout.workspace, &layout.state)?;
    let holder = settle(&layout, &mut gateway, "idle holder")?;
    let target = settle(&layout, &mut gateway, "idle watched")?;
    let proc = resume(&layout, &gateway.base_url(), &holder, "watch them")?;
    let request = gateway.request(Duration::from_secs(10))?;
    assert!(has_user(&request, "watch them"), "{request}");
    gateway.respond(python(&format!(
        "watch_id = await praxis.session({target:?}).watch(on=['turn_finished'], wake=False)\n\
         print('WATCH', watch_id)\n"
    )))?;
    let followed = gateway.request(Duration::from_secs(10))?;
    let output = tool_blob(&followed);
    assert!(output.contains("WATCH"), "{output}");
    gateway.respond(final_answer("holding"))?;
    finish(proc)?;
    drop(daemon);

    let daemon = Daemon::start(&layout.home, &layout.workspace, &layout.state)?;
    let listed = cli(&layout, &["session", &holder, "watches"])?;
    let listed = String::from_utf8(listed.stdout)?;
    assert!(listed.contains(&target), "{listed}");
    assert!(listed.contains("turn_finished"), "{listed}");
    assert!(listed.contains("wake=false"), "{listed}");

    let proc = resume(&layout, &gateway.base_url(), &target, "finish now")?;
    let request = gateway.request(Duration::from_secs(10))?;
    assert!(has_user(&request, "finish now"), "{request}");
    gateway.respond(final_answer("watched answer"))?;
    finish(proc)?;
    let steered = wait_payload(&layout.state, &holder, "inbox_steered")?;
    assert_eq!(
        steered["text"], "turn_finished\nwatched answer",
        "{steered}"
    );
    assert_eq!(steered["target_turn"], "inbox");
    assert_eq!(steered["from"], target);
    // settle and the watch itself. The delivery did not start another turn.
    assert_eq!(payloads(&layout.state, &holder, "turn_started")?.len(), 2);
    drop(daemon);
    Ok(())
}

#[test]
fn wake_depth_stops_another_wake() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let daemon = Daemon::configured(
        &layout.home,
        &layout.workspace,
        &layout.state,
        "[agents]\nmax_wake_depth = 1\n",
    )?;
    let first = settle(&layout, &mut gateway, "idle first")?;
    let second = settle(&layout, &mut gateway, "idle second")?;
    let starter = settle(&layout, &mut gateway, "idle starter")?;
    let proc = resume(&layout, &gateway.base_url(), &starter, "start the chain")?;
    let request = gateway.request(Duration::from_secs(10))?;
    assert!(has_user(&request, "start the chain"), "{request}");
    gateway.respond(python(&format!(
        "print('ASEQ', await praxis.session({first:?}).send('from B', how='queue'))\n"
    )))?;

    let mut saw_first = false;
    let mut saw_starter = false;
    let mut saw_blocked = false;
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline && !(saw_first && saw_starter && saw_blocked) {
        let request = gateway.request(Duration::from_secs(10))?;
        if has_user(&request, "from A") && !has_tool(&request) {
            return Err("the second session was woken".into());
        }
        if has_user(&request, "from B") && !has_tool(&request) {
            let started = payloads(&layout.state, &first, "turn_started")?;
            assert_eq!(started.len(), 2, "{started:?}");
            assert_eq!(started[1]["depth"], 1, "{started:?}");
            saw_first = true;
            gateway.respond(python(&format!(
                "print('CSEQ', await praxis.session({second:?}).send('from A', how='queue'))\n"
            )))?;
            continue;
        }
        let blob = tool_blob(&request);
        if blob.contains("ASEQ") {
            saw_starter = true;
            gateway.respond(final_answer("starter done"))?;
            continue;
        }
        if blob.contains("CSEQ") {
            let queued = payloads(&layout.state, &second, "inbox_queued")?;
            assert_eq!(queued.len(), 1, "{queued:?}");
            assert_eq!(queued[0]["text"], "from A");
            assert_eq!(queued[0]["target_turn"], "inbox");
            assert_eq!(queued[0]["from"], first);
            assert_eq!(payloads(&layout.state, &second, "turn_started")?.len(), 1);
            saw_blocked = true;
            gateway.respond(final_answer("first done"))?;
            continue;
        }
        return Err(format!("unexpected model call: {request}").into());
    }
    assert!(
        saw_first && saw_starter && saw_blocked,
        "first={saw_first} starter={saw_starter} blocked={saw_blocked}"
    );
    finish(proc)?;
    drop(daemon);
    Ok(())
}

fn wait_idle(state: &Path, session: &str) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let listed = status(state)?;
        let busy = listed["sessions"].as_array().is_some_and(|rows| {
            rows.iter()
                .any(|row| row["session_id"] == session && row["busy"] == true)
        });
        if !busy {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!("session {session} stayed busy").into());
        }
        thread::sleep(Duration::from_millis(20));
    }
}

struct Sock {
    rt: tokio::runtime::Runtime,
    client: RpcClient,
    sub: jsonrpsee::core::client::Subscription<SessionNotification>,
}

impl Sock {
    fn start_turn(state: &Path, session_id: &str, params: Value) -> Result<(Self, Value)> {
        let rt = rpc_rt()?;
        let sock = praxis::daemon::socket_path(state);
        let (client, sub, started) = rt.block_on(async move {
            let client =
                RpcClient::connect_unix(&sock, "agents-test", env!("CARGO_PKG_VERSION"), None)
                    .await?;
            let sub = client.subscribe_session(session_id, 0).await?;
            let started: Value = client.request("turn/start", params).await?;
            Ok::<_, Box<dyn std::error::Error>>((client, sub, started))
        })?;
        Ok((Self { rt, client, sub }, started))
    }

    fn until(&mut self, kind_wanted: &str) -> Result<Value> {
        let wanted = kind_wanted.to_owned();
        let sub = &mut self.sub;
        self.rt.block_on(async {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
            loop {
                match tokio::time::timeout_at(deadline, sub.next()).await {
                    Ok(Some(Ok(SessionNotification::Event {
                        seq,
                        cursor,
                        turn_id,
                        kind,
                        payload,
                        ..
                    }))) if kind == wanted => {
                        return Ok(json!({
                            "type": "event",
                            "seq": seq,
                            "cursor": cursor,
                            "turn_id": turn_id,
                            "kind": kind,
                            "payload": payload,
                        }));
                    }
                    Ok(Some(Ok(_))) => {}
                    Ok(Some(Err(err))) => return Err(err.into()),
                    Ok(None) => return Err("subscription closed".into()),
                    Err(_) => return Err(format!("timed out waiting for {wanted}").into()),
                }
            }
        })
    }

    fn drain(mut self) {
        thread::spawn(move || {
            let _client = self.client;
            self.rt
                .block_on(async move { while self.sub.next().await.is_some() {} });
        });
    }
}

#[test]
fn reading_peer_summary_consumes_only_the_queued_auto_reply() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let daemon = Daemon::start(&layout.home, &layout.workspace, &layout.state)?;
    let sender = settle(&layout, &mut gateway, "sender")?;
    let target = settle(&layout, &mut gateway, "target")?;
    let listed = || -> Result<Value> {
        let list = rpc_request(&layout.state, "sessions/list", json!({"all":true}))?;
        Ok(list["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["session_id"] == target)
            .unwrap()
            .clone())
    };
    let mark = |seq: i64| {
        rpc_request(
            &layout.state,
            "session/markRead",
            json!({"session_id": target, "through_seq": seq}),
        )
    };
    let initial = listed()?["last_seq"].as_i64().unwrap();
    assert_eq!(mark(initial)?["unread_count"], 0);
    let _sender = resume(&layout, &gateway.base_url(), &sender, "ask peer")?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(python(&format!(
        r#"peer = praxis.session({target:?})
await peer.send("check this")
await praxis.sleep(10)
hit, = (await praxis.history.search("checked", session=peer)).items
assert hit.kind == "answer"
assert not any(event.kind == "inbox_dismissed" for event in await praxis.history.read())
print(await peer.summary())"#
    )))?;
    let request = gateway.request(Duration::from_secs(10))?;
    assert!(has_user(&request, "check this"));
    gateway.respond(final_answer("checked"))?;
    let follow = gateway.request(Duration::from_secs(15))?;
    assert!(
        tool_blob(&follow).contains("checked"),
        "{}",
        tool_blob(&follow)
    );
    let queued = payloads(&layout.state, &sender, "inbox_queued")?;
    assert_eq!(queued.last().unwrap()["text"], "已完成 · checked");
    assert_eq!(
        payloads(&layout.state, &sender, "inbox_dismissed")?.len(),
        1
    );
    gateway.respond(final_answer("ok"))?;
    wait_idle(&layout.state, &sender)?;
    let row = listed()?;
    assert_eq!(row["unread_count"], 1);
    let seq = row["first_unread_seq"].as_i64().unwrap();
    assert_eq!(listed()?["unread_count"], 1);
    assert_eq!(mark(seq)?["unread_count"], 0);
    assert_eq!(mark(seq - 1)?["unread_count"], 0);
    let _next = resume(&layout, &gateway.base_url(), &target, "again")?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(final_answer("next"))?;
    wait_idle(&layout.state, &target)?;
    assert_eq!(listed()?["unread_count"], 1);
    let fork = rpc_request(&layout.state, "session/fork", json!({"session_id": target}))?;
    let list = rpc_request(&layout.state, "sessions/list", json!({"all":true}))?;
    let copy = list["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["session_id"] == fork["session_id"])
        .unwrap();
    assert_eq!(copy["unread_count"], 0);
    drop(daemon);
    Ok(())
}

#[test]
fn child_reports_are_retained_without_starting_another_parent_turn() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let daemon = Daemon::start(&layout.home, &layout.workspace, &layout.state)?;
    let _parent = exec(&layout, &gateway.base_url(), false, "background")?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(python(
        r#"child = await praxis.spawn('slow', detach=True)
try:
    await child.wait(timeout=0)
except TimeoutError:
    print('timed out')
"#,
    ))?;
    for _ in 0..2 {
        let request = gateway.request(Duration::from_secs(10))?;
        if has_user(&request, "slow") {
            gateway.respond(python_sleep(1))?;
        } else {
            assert!(tool_blob(&request).contains("timed out"));
            gateway.respond(final_answer("parent done"))?;
        }
    }
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(python(
        "await praxis.parent.send('progress', how='queue')\nawait praxis.submit_report('finished later', validation='passed')",
    ))?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(final_answer("long answer"))?;
    let parent = parent_id(&layout.state)?;
    let child = &children(&layout.state)?[0].0;
    wait_idle(&layout.state, child)?;
    expect_quiet(&mut gateway)?;
    let pending = || {
        rpc_request(
            &layout.state,
            "session/pending",
            json!({"session_id": parent}),
        )
    };
    let usage = rpc_request(
        &layout.state,
        "session/usage",
        json!({"session_id": parent}),
    )?;
    let requests = usage["requests"].as_array().unwrap();
    assert_eq!(usage["turns"], 1);
    assert_eq!(requests.len(), 5);
    for (id, count) in [(&parent, 2), (child, 3)] {
        assert_eq!(
            requests
                .iter()
                .filter(|r| r["session_id"] == id.as_str() && r["turn"] == "t1")
                .count(),
            count
        );
    }
    let entries = pending()?;
    let reports = entries["pending"].as_array().unwrap();
    assert_eq!(reports.len(), 2, "{entries}");
    assert!(reports.iter().all(|entry| entry["retained"] == true));
    assert_eq!(reports[0]["text"], "progress");
    assert_eq!(reports[1]["text"], "已完成 · finished later\n验证 · passed");
    assert_eq!(payloads(&layout.state, &parent, "turn_started")?.len(), 1);
    rpc_request(
        &layout.state,
        "session/peerHistory",
        json!({"session_id": parent, "target": child, "limit": 20, "calls": false}),
    )?;
    assert_eq!(pending()?["pending"], json!([reports[0]]));
    drop(daemon);
    Ok(())
}

#[test]
fn notify_wakes_the_sender_without_adding_depth() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let daemon = Daemon::start(&layout.home, &layout.workspace, &layout.state)?;
    let sender = settle(&layout, &mut gateway, "idle sender")?;
    let target = settle(&layout, &mut gateway, "idle target")?;
    let proc = resume(&layout, &gateway.base_url(), &sender, "ping the other")?;
    let request = gateway.request(Duration::from_secs(10))?;
    assert!(has_user(&request, "ping the other"), "{request}");
    gateway.respond(python(&format!(
        "print('SENT', await praxis.session({target:?}).send('hello there', how='queue', notify=True))\n"
    )))?;
    // The sender's tool result and the woken turn race for the one gateway slot.
    let mut saw_target = false;
    let mut saw_sent = false;
    let mut saw_callback = false;
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline && !(saw_target && saw_sent && saw_callback) {
        let request = gateway.request(Duration::from_secs(10))?;
        // The callback still carries the earlier tool output, so match it before SENT.
        if has_user(&request, "turn_finished\nthe full answer") {
            let raw = raw_user(&request, "turn_finished\nthe full answer").unwrap_or_default();
            assert!(raw.contains("depth=\"0\""), "{raw}");
            let turns = payloads(&layout.state, &sender, "turn_started")?;
            assert_eq!(turns.len(), 3, "{turns:?}");
            assert_eq!(turns.last().unwrap()["depth"], 0, "{turns:?}");
            saw_callback = true;
            gateway.respond(final_answer("acked"))?;
            continue;
        }
        if has_user(&request, "hello there") && !has_tool(&request) {
            let started = payloads(&layout.state, &target, "turn_started")?;
            assert_eq!(started.last().unwrap()["depth"], 1, "{started:?}");
            saw_target = true;
            gateway.respond(final_answer("the full answer"))?;
            continue;
        }
        if tool_blob(&request).contains("SENT") {
            saw_sent = true;
            gateway.respond(final_answer("sent"))?;
            continue;
        }
        return Err(format!("unexpected model call: {request}").into());
    }
    assert!(
        saw_target && saw_sent && saw_callback,
        "target={saw_target} sent={saw_sent} callback={saw_callback}"
    );
    finish(proc)?;
    drop(daemon);
    Ok(())
}

#[test]
fn unattended_wakes_stop_and_a_user_message_resets_them() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let daemon = Daemon::configured(
        &layout.home,
        &layout.workspace,
        &layout.state,
        "[agents]\nmax_unattended_wakes = 1\n",
    )?;
    let target = settle(&layout, &mut gateway, "idle capped")?;
    let sender = settle(&layout, &mut gateway, "idle waker")?;
    let mut watcher = watch(&layout.state)?;
    let proc = resume(&layout, &gateway.base_url(), &sender, "wake twice")?;
    let request = gateway.request(Duration::from_secs(10))?;
    assert!(has_user(&request, "wake twice"), "{request}");
    gateway.respond(python(&format!(
        "print('ONE', await praxis.session({target:?}).send('wake one', how='queue', notify=False))\n\
         print('TWO', await praxis.session({target:?}).send('wake two', how='queue', notify=False))\n"
    )))?;
    let mut saw_one = false;
    let mut saw_two = false;
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline && !(saw_one && saw_two) {
        let request = gateway.request(Duration::from_secs(10))?;
        if has_user(&request, "wake one") && !has_tool(&request) {
            saw_one = true;
            gateway.respond(final_answer("once"))?;
            continue;
        }
        if tool_blob(&request).contains("TWO") {
            saw_two = true;
            gateway.respond(final_answer("sent"))?;
            continue;
        }
        return Err(format!("unexpected model call: {request}").into());
    }
    assert!(saw_one && saw_two, "one={saw_one} two={saw_two}");
    finish(proc)?;
    // The second send can sit behind the running turn and is retained when that turn ends.
    let deadline = Instant::now() + Duration::from_secs(5);
    let second = loop {
        let queued = payloads(&layout.state, &target, "inbox_queued")?;
        if let Some(item) = queued
            .iter()
            .find(|item| item["text"] == "wake two" && item["target_turn"] == "inbox")
        {
            break item.clone();
        }
        if Instant::now() >= deadline {
            return Err(format!("the second wake was not retained: {queued:?}").into());
        }
        thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(second["target_turn"], "inbox", "{second}");
    assert_eq!(payloads(&layout.state, &target, "turn_started")?.len(), 2);
    let marker = payloads(&layout.state, &target, "unattended_limit")?;
    assert_eq!(
        marker.last().unwrap()["text"],
        "已达无人值守上限",
        "{marker:?}"
    );
    let mut seen = false;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && !seen {
        for frame in watch_frames(&mut watcher, Duration::from_millis(300))? {
            if frame["kind"] == "unattended_limit" && frame["payload"]["text"] == "已达无人值守上限"
            {
                seen = true;
            }
        }
    }
    assert!(seen, "watch did not show the unattended limit");
    expect_quiet(&mut gateway)?;
    cli(&layout, &["session", &target, "queue", "user says hi"])?;
    let user = gateway.request(Duration::from_secs(10))?;
    assert!(has_user(&user, "user says hi"), "{user}");
    gateway.respond(final_answer("hi"))?;
    wait_idle(&layout.state, &target)?;
    let proc = resume(&layout, &gateway.base_url(), &sender, "wake again")?;
    let request = gateway.request(Duration::from_secs(10))?;
    assert!(has_user(&request, "wake again"), "{request}");
    gateway.respond(python(&format!(
        "print('THREE', await praxis.session({target:?}).send('wake three', how='queue', notify=False))\n"
    )))?;
    let mut saw_three = false;
    let mut saw_done = false;
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline && !(saw_three && saw_done) {
        let request = gateway.request(Duration::from_secs(10))?;
        if has_user(&request, "wake three") && !has_tool(&request) {
            saw_three = true;
            gateway.respond(final_answer("three"))?;
            continue;
        }
        if tool_blob(&request).contains("THREE") {
            saw_done = true;
            gateway.respond(final_answer("done"))?;
            continue;
        }
        return Err(format!("unexpected model call: {request}").into());
    }
    assert!(saw_three && saw_done, "three={saw_three} done={saw_done}");
    finish(proc)?;
    drop(daemon);
    Ok(())
}

#[test]
fn delivery_tracks_consumption_and_rejects_stale_turn_controls() -> Result<()> {
    let layout = Layout::new()?;
    let mut receiver = Gateway::start()?;
    let mut sender = Gateway::start()?;
    let _daemon = Daemon::start(&layout.home, &layout.workspace, &layout.state)?;
    let timeout = Duration::from_secs(10);
    let _busy = exec(&layout, &receiver.base_url(), false, "busy")?;
    receiver.request(timeout)?;
    let target = parent_id(&layout.state)?;
    let _sender = exec(&layout, &sender.base_url(), false, "delegate")?;
    sender.request(timeout)?;
    sender.respond(python(&format!(
        r#"peer = praxis.session({target:?})
first = await peer.send_message("first", notify=False)
second = await peer.send_message("second", notify=False)
assert first.session_id == {target:?} and first.turn_id is second.turn_id is None
assert first.state == second.state == "queued"
assert await peer.send("second", notify=False) == second.seq
assert (await peer.send_message("second", notify=False)).duplicate
third = await peer.send_message("withdraw", notify=False)
assert (await third.cancel()).state == "cancelled"
try:
    await second.wait(0)
except TimeoutError:
    print("QUEUED")
"#
    )))?;
    let output = tool_blob(&sender.request(timeout)?);
    assert!(output.contains("QUEUED"), "{output}");
    receiver.respond(final_answer("ready"))?;
    assert!(has_user(&receiver.request(timeout)?, "first"));
    sender.respond(python(
        r#"assert (await first.wait(5)).turn_id == "t2"
assert (await first.cancel()).state == "delivered"
assert (await second.status()).state == "queued" and second.turn_id is None
print("FIRST_ONLY")"#,
    ))?;
    let output = tool_blob(&sender.request(timeout)?);
    assert!(output.contains("FIRST_ONLY"), "{output}");
    sender.respond(python(
        r#"assert (await second.wait(5)).turn_id == "t3"
steer = await peer.send_message("late", how="steer", turn_id=second.turn_id)
for action in [
    peer.cancel(first.turn_id),
    peer.send_message("late", how="steer", turn_id=first.turn_id),
    peer.send_message("late", how="redirect", turn_id=first.turn_id),
]:
    try:
        await action
    except ValueError as error:
        assert second.turn_id in str(error)
    else:
        raise AssertionError("stale control accepted")
assert (await steer.cancel()).state == "cancelled"
print("SECOND_ONLY")"#,
    ))?;
    receiver.respond(final_answer("one"))?;
    assert!(has_user(&receiver.request(timeout)?, "second"));
    let output = tool_blob(&sender.request(timeout)?);
    assert!(output.contains("SECOND_ONLY"), "{output}");
    let armed: i64 = db(&layout.state)?.query_row(
        "SELECT count(*) FROM notifies WHERE target=?1",
        [&target],
        |row| row.get(0),
    )?;
    assert_eq!(armed, 0, "a withdrawn steer must not wake the sender");
    receiver.respond(final_answer("two"))?;
    sender.respond(final_answer("done"))?;
    wait_idle(&layout.state, &target)?;
    let messages = payloads(&layout.state, &target, "user_message")?;
    assert_eq!(messages.len(), 3);
    for (message, turn) in messages[1..].iter().zip(["t2", "t3"]) {
        let seq = message["source_seq"].to_string();
        let output = cli(&layout, &["session", &target, "delivery", &seq, "--json"])?;
        let receipt: Value = serde_json::from_slice(&output.stdout)?;
        assert_eq!(receipt["turn_id"], turn);
        assert_eq!(receipt["state"], "delivered");
    }
    Ok(())
}

#[test]
fn a_repeated_send_in_one_turn_is_a_duplicate() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let daemon = Daemon::start(&layout.home, &layout.workspace, &layout.state)?;
    let target = settle(&layout, &mut gateway, "idle busy")?;
    let sender = settle(&layout, &mut gateway, "idle duplicate")?;
    let busy = resume(&layout, &gateway.base_url(), &target, "stay busy")?;
    let request = gateway.request(Duration::from_secs(10))?;
    assert!(has_user(&request, "stay busy"), "{request}");
    gateway.respond(python_sleep(30))?;
    let proc = resume(&layout, &gateway.base_url(), &sender, "send the same text")?;
    let request = gateway.request(Duration::from_secs(10))?;
    assert!(has_user(&request, "send the same text"), "{request}");
    gateway.respond(python(&format!(
        "import json\n\
         a = await praxis._call('session.send', session={target:?}, text='same text', how='queue', notify=False)\n\
         b = await praxis._call('session.send', session={target:?}, text='same text', how='queue', notify=False)\n\
         print('DUP', json.dumps(a), json.dumps(b))\n"
    )))?;
    let followed = gateway.request(Duration::from_secs(10))?;
    let output = tool_blob(&followed);
    let parsed: Value = serde_json::from_str(without_meter(&output))?;
    let printed = parsed["output"].as_str().unwrap_or("");
    assert!(printed.contains("\"duplicate\": true"), "{printed}");
    gateway.respond(final_answer("sent"))?;
    finish(proc)?;
    let queued = payloads(&layout.state, &target, "inbox_queued")?;
    let copies = queued
        .iter()
        .filter(|item| item["text"] == "same text")
        .count();
    assert_eq!(copies, 1, "{queued:?}");
    drop(busy);
    drop(daemon);
    Ok(())
}

#[test]
fn an_open_decision_holds_steer_and_redirect() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let daemon = Daemon::start(&layout.home, &layout.workspace, &layout.state)?;
    // The session snapshot only has project memory when the workspace was already trusted.
    cli(&layout, &["trust", "allow"])?;
    let target = settle(&layout, &mut gateway, "idle deciding")?;
    let sender = settle(&layout, &mut gateway, "idle holder")?;
    let (mut refine, started) = Sock::start_turn(
        &layout.state,
        &target,
        json!({
            "workspace": layout.workspace,
            "model": "reconnect-test",
            "base_url": gateway.base_url(),
            "session_id": target,
            "turn": {"refine": {"global": false}},
        }),
    )?;
    assert!(started["turn_id"].is_string(), "{started}");
    let _request = gateway.request(Duration::from_secs(10))?;
    gateway.respond(final_answer(
        &json!({"files": [{"path": "note.md", "content": "hello\n"}]}).to_string(),
    ))?;
    let opened = refine.until("decision_opened")?;
    let decision_id = opened["payload"]["decision_id"]
        .as_str()
        .ok_or("decision has no id")?
        .to_owned();
    refine.drain();
    let proc = resume(&layout, &gateway.base_url(), &sender, "hold both")?;
    let request = gateway.request(Duration::from_secs(10))?;
    assert!(has_user(&request, "hold both"), "{request}");
    gateway.respond(python(&format!(
        "await praxis.session({target:?}).send('hold steer', how='steer', notify=False)\n\
         await praxis.session({target:?}).send('hold redirect', how='redirect', notify=False)\n\
         print('HELD')\n"
    )))?;
    let followed = gateway.request(Duration::from_secs(10))?;
    assert!(tool_blob(&followed).contains("HELD"), "{followed}");
    gateway.respond(final_answer("holding"))?;
    finish(proc)?;
    assert!(payloads(&layout.state, &target, "turn_cancelled")?.is_empty());
    let messages = payloads(&layout.state, &target, "user_message")?;
    assert!(
        messages
            .iter()
            .all(|item| item["content"] != "hold steer" && item["content"] != "hold redirect"),
        "{messages:?}"
    );
    let decided = rpc_request(
        &layout.state,
        "decision/answer",
        json!({
            "session_id": target,
            "decision_id": decision_id,
            "accepted": false,
        }),
    )?;
    assert_eq!(decided["resolved"], true, "{decided}");
    let redirected = gateway.request(Duration::from_secs(10))?;
    assert!(has_user(&redirected, "hold redirect"), "{redirected}");
    assert!(!has_user(&redirected, "hold steer"), "{redirected}");
    gateway.respond(final_answer("redirected"))?;
    drop(daemon);
    Ok(())
}

#[test]
fn a_user_cancel_retains_messages_from_other_sessions() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let daemon = Daemon::start(&layout.home, &layout.workspace, &layout.state)?;
    let target = settle(&layout, &mut gateway, "idle cancelled")?;
    let sender = settle(&layout, &mut gateway, "idle canceller")?;
    let busy = resume(&layout, &gateway.base_url(), &target, "sleep first")?;
    let request = gateway.request(Duration::from_secs(10))?;
    assert!(has_user(&request, "sleep first"), "{request}");
    gateway.respond(python_sleep(30))?;
    let proc = resume(&layout, &gateway.base_url(), &sender, "model cancel")?;
    let request = gateway.request(Duration::from_secs(10))?;
    assert!(has_user(&request, "model cancel"), "{request}");
    gateway.respond(python(&format!(
        "await praxis.session({target:?}).send('from a model', how='queue', notify=False)\n\
         await praxis.session({target:?}).cancel()\n\
         print('CANCELLED')\n"
    )))?;
    let followed = gateway.request(Duration::from_secs(10))?;
    assert!(tool_blob(&followed).contains("CANCELLED"), "{followed}");
    gateway.respond(final_answer("cancelled"))?;
    finish(proc)?;
    wait_payload(&layout.state, &target, "turn_cancelled")?;
    let queued = payloads(&layout.state, &target, "inbox_queued")?;
    let model_message = queued
        .iter()
        .find(|item| item["text"] == "from a model")
        .ok_or("model message missing")?;
    assert_ne!(model_message["target_turn"], "inbox", "{model_message}");
    drop(busy);
    wait_idle(&layout.state, &target)?;

    let busy = resume(&layout, &gateway.base_url(), &target, "sleep again")?;
    let request = gateway.request(Duration::from_secs(10))?;
    assert!(has_user(&request, "sleep again"), "{request}");
    gateway.respond(python_sleep(30))?;
    let proc = resume(&layout, &gateway.base_url(), &sender, "leave one")?;
    let request = gateway.request(Duration::from_secs(10))?;
    assert!(has_user(&request, "leave one"), "{request}");
    gateway.respond(python(&format!(
        "print('QUEUED', await praxis.session({target:?}).send('from another', how='queue', notify=False))\n"
    )))?;
    let followed = gateway.request(Duration::from_secs(10))?;
    assert!(tool_blob(&followed).contains("QUEUED"), "{followed}");
    gateway.respond(final_answer("queued"))?;
    finish(proc)?;
    let before = payloads(&layout.state, &target, "turn_started")?.len();
    cli(&layout, &["session", &target, "cancel"])?;
    wait_payload(&layout.state, &target, "turn_cancelled")?;
    let queued = payloads(&layout.state, &target, "inbox_queued")?;
    let foreign = queued
        .iter()
        .find(|item| item["text"] == "from another")
        .ok_or("foreign message missing")?;
    assert_eq!(foreign["target_turn"], "inbox", "{foreign}");
    expect_quiet(&mut gateway)?;
    assert_eq!(
        payloads(&layout.state, &target, "turn_started")?.len(),
        before
    );
    drop(busy);
    drop(daemon);
    Ok(())
}

#[test]
fn the_daemon_stamps_the_sender_envelope() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let daemon = Daemon::start(&layout.home, &layout.workspace, &layout.state)?;
    let sender = settle(&layout, &mut gateway, "idle named")?;
    let target = settle(&layout, &mut gateway, "idle reader")?;
    let named = cli(&layout, &["session", &sender, "name", "builder"])?;
    assert!(String::from_utf8(named.stdout)?.contains("name builder"));
    let proc = resume(&layout, &gateway.base_url(), &sender, "send marked")?;
    let request = gateway.request(Duration::from_secs(10))?;
    assert!(has_user(&request, "send marked"), "{request}");
    let body = "a < b & c";
    gateway.respond(python(&format!(
        "print('MARKED', await praxis.session({target:?}).send({body:?}, how='queue', notify=False))\n"
    )))?;
    let envelope = format!(
        "<praxis-message source=\"agent\" from=\"{sender} builder\" depth=\"1\">a &lt; b &amp; c</praxis-message>"
    );
    let mut raw = None;
    let mut marked = false;
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline && (raw.is_none() || !marked) {
        let request = gateway.request(Duration::from_secs(10))?;
        if let Some(found) = raw_user(&request, body) {
            raw = Some(found);
            gateway.respond(final_answer("read"))?;
            continue;
        }
        if tool_blob(&request).contains("MARKED") {
            marked = true;
            gateway.respond(final_answer("sent"))?;
            continue;
        }
        return Err(format!("unexpected model call: {request}").into());
    }
    let raw = raw.ok_or("the model did not see the message")?;
    assert!(marked, "the sender did not finish the send");
    assert_eq!(raw, envelope, "{raw}");
    let stored = payloads(&layout.state, &target, "user_message")?;
    let message = stored
        .iter()
        .find(|item| item["content"] == body)
        .ok_or("stored message missing")?;
    assert_eq!(message["content"], body);
    assert_eq!(message["from"], sender);
    assert_eq!(message["from_name"], "builder");
    assert_eq!(message["depth"], 1);
    finish(proc)?;
    drop(daemon);
    Ok(())
}

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git").current_dir(dir).args(args).output()?;
    if !output.status.success() {
        return Err(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

fn git_init(workspace: &Path) -> Result<()> {
    git(workspace, &["init"])?;
    git(workspace, &["config", "user.email", "praxis@example.com"])?;
    git(workspace, &["config", "user.name", "praxis"])?;
    fs::write(workspace.join("README"), "base\n")?;
    git(workspace, &["add", "README"])?;
    git(workspace, &["commit", "-m", "base"])?;
    Ok(())
}

#[test]
fn a_worker_worktree_is_created_and_removed_without_deleting_the_branch() -> Result<()> {
    let bare = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let daemon = Daemon::start(&bare.home, &bare.workspace, &bare.state)?;
    let _exec = exec(&bare, &gateway.base_url(), false, "no git")?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(function_call(
        "praxis host agent spawn --worktree --name bare 'nope' || true",
    ))?;
    let followed = gateway.request(Duration::from_secs(10))?;
    let output = tool_blob(&followed);
    assert!(output.contains("not a git repository"), "{output}");
    assert!(
        children(&bare.state)?.is_empty(),
        "a non-git spawn created a child"
    );
    gateway.respond(final_answer("stopped"))?;
    drop(daemon);

    let layout = Layout::new()?;
    git_init(&layout.workspace)?;
    let mut gateway = Gateway::start()?;
    let daemon = Daemon::start(&layout.home, &layout.workspace, &layout.state)?;
    let _exec = exec(&layout, &gateway.base_url(), false, "spawn a worktree")?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(function_call(
        "raw=$(praxis host agent spawn --worktree --name rev 'edit the tree')\n\
         id=$(printf '%s\\n' \"$raw\" | python3 -c 'import json,sys; print(json.load(sys.stdin)[\"session_id\"])')\n\
         praxis host agent wait \"$id\"\n\
         printf '%s\\n' \"$raw\"",
    ))?;
    let followed = child_then_parent(&mut gateway, "edit the tree", final_answer("edited"))?;
    assert!(
        tool_blob(&followed).contains("edited") || tool_blob(&followed).contains("finished"),
        "{}",
        tool_blob(&followed)
    );
    let parent_id = parent_id(&layout.state)?;
    let (child_id, name, owner) = children(&layout.state)?
        .into_iter()
        .next()
        .ok_or("no child")?;
    assert_eq!(name.as_deref(), Some("rev"));
    assert_eq!(owner, parent_id);
    let db = db(&layout.state)?;
    let workspace: String = db.query_row(
        "SELECT workspace FROM sessions WHERE id=?1",
        [&child_id],
        |row| row.get(0),
    )?;
    let expected = layout
        .state
        .canonicalize()?
        .join("worktrees")
        .join(&child_id);
    assert_eq!(PathBuf::from(&workspace), expected);
    assert_eq!(
        git(
            Path::new(&workspace),
            &["rev-parse", "--abbrev-ref", "HEAD"]
        )?,
        "praxis/rev"
    );
    // Child completion wakes waiters before the daemon posts the parent's report.
    let notice = wait_payload(&layout.state, &parent_id, "inbox_queued")?;
    assert!(
        notice["text"].as_str().is_some_and(|text| {
            text.contains("worktree praxis/rev") && text.contains("commits 0")
        }),
        "{notice:?}"
    );

    fs::write(Path::new(&workspace).join("dirty.txt"), "x\n")?;
    let refused = command(&layout.home)
        .arg("--workspace")
        .arg(&layout.workspace)
        .arg("--state-dir")
        .arg(&layout.state)
        .args(["session", &child_id, "worktree", "remove"])
        .output()?;
    assert!(!refused.status.success(), "dirty worktree was removed");
    let refused_err = String::from_utf8_lossy(&refused.stderr);
    assert!(refused_err.contains("uncommitted"), "{refused_err}");

    let removed = cli(
        &layout,
        &["session", &child_id, "worktree", "remove", "--force"],
    )?;
    assert!(String::from_utf8(removed.stdout)?.contains("removed worktree"));
    assert!(!expected.exists(), "worktree directory still exists");
    let branches = git(&layout.workspace, &["branch", "--list", "praxis/rev"])?;
    assert!(branches.contains("praxis/rev"), "{branches}");
    gateway.respond(final_answer("parent done"))?;
    drop(daemon);
    Ok(())
}

#[test]
fn a_worktree_remove_refuses_a_running_turn_and_keeps_queries_usable() -> Result<()> {
    let layout = Layout::new()?;
    git_init(&layout.workspace)?;
    let workspace = layout
        .workspace
        .canonicalize()?
        .to_str()
        .ok_or("non UTF-8 workspace")?
        .to_owned();
    let mut gateway = Gateway::start()?;
    let base_url = gateway.base_url();
    let daemon = Daemon::start(&layout.home, &layout.workspace, &layout.state)?;
    let parent = exec(&layout, &base_url, false, "spawn a worktree")?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(function_call(
        "raw=$(praxis host agent spawn --worktree --name wt-running 'child work')\n\
         id=$(printf '%s\\n' \"$raw\" | python3 -c 'import json,sys; print(json.load(sys.stdin)[\"session_id\"])')\n\
         praxis host agent wait \"$id\"\n",
    ))?;
    gateway.request(Duration::from_secs(10))?;
    let (child_id, _, _) = children(&layout.state)?
        .into_iter()
        .next()
        .ok_or("no child")?;
    let tree = layout
        .state
        .canonicalize()?
        .join("worktrees")
        .join(&child_id);
    let busy = rpc_failure(
        &layout.state,
        "session/worktreeRemove",
        json!({"session_id": child_id, "force": true}),
    )?;
    assert!(busy.contains("busy"), "{busy}");
    assert!(tree.is_dir(), "running worktree was deleted");
    gateway.respond(final_answer("child done"))?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(final_answer("parent done"))?;
    let parent_id = parent_id(&layout.state)?;
    wait_idle(&layout.state, &parent_id)?;
    assert_eq!(
        payloads(&layout.state, &parent_id, "turn_started")?.len(),
        1
    );
    wait_idle(&layout.state, &child_id)?;
    rpc_request(
        &layout.state,
        "session/worktreeRemove",
        json!({"session_id": child_id, "force": true}),
    )?;
    assert!(!tree.exists(), "removed worktree directory still exists");
    let shown = rpc_request(
        &layout.state,
        "session/show",
        json!({"session_id": child_id}),
    )?;
    assert_eq!(shown["session_id"], child_id);
    assert_eq!(shown["workspace"], workspace);
    let again = rpc_failure(
        &layout.state,
        "turn/start",
        json!({
            "workspace": workspace,
            "session_id": child_id,
            "model": "reconnect-test",
            "base_url": base_url,
            "turn": {"message": "again"},
        }),
    )?;
    assert!(
        again.contains("invalid") && again.contains("worktree was removed"),
        "{again}"
    );
    finish(parent)?;
    drop(daemon);
    Ok(())
}

#[test]
fn a_rejected_worktree_spawn_does_not_keep_the_branch() -> Result<()> {
    let layout = Layout::new()?;
    git_init(&layout.workspace)?;
    praxis::config::set_project_trust(&layout.state, &layout.workspace, true)?;
    let workspace = layout
        .workspace
        .canonicalize()?
        .to_str()
        .ok_or("non UTF-8 workspace")?
        .to_owned();
    let mut gateway = Gateway::start()?;
    let base_url = gateway.base_url();
    let config = format!(
        "[model]\nname = \"reconnect-test\"\nbase_url = \"{base_url}\"\n\
         [agents]\nmax_wake_depth = 1\n"
    );
    let daemon = Daemon::configured(&layout.home, &layout.workspace, &layout.state, &config)?;
    let created = |workspace: &str| {
        rpc_request(
            &layout.state,
            "session/create",
            json!({"workspace": workspace, "model": "reconnect-test", "base_url": base_url}),
        )
    };
    let sender = created(&workspace)?;
    let sender_id = sender["session_id"].as_str().ok_or("no sender")?.to_owned();
    let woken = created(&workspace)?;
    let woken_id = woken["session_id"].as_str().ok_or("no woken")?.to_owned();
    rpc_request(
        &layout.state,
        "session/send",
        json!({
            "session_id": sender_id,
            "target": woken_id,
            "text": "wake at depth 1",
            "how": "queue",
        }),
    )?;
    gateway.request(Duration::from_secs(10))?;
    let rejected = rpc_failure(
        &layout.state,
        "agent/spawn",
        json!({
            "session_id": woken_id,
            "turn_id": "t1",
            "prompt": "should be rejected",
            "name": "leaked",
            "worktree": true,
        }),
    )?;
    assert!(rejected.contains("max_wake_depth"), "{rejected}");
    let leaked = git(&layout.workspace, &["branch", "--list", "praxis/leaked"])?;
    assert!(leaked.is_empty(), "{leaked}");
    gateway.respond(final_answer("woken done"))?;
    wait_idle(&layout.state, &woken_id)?;

    let parent = rpc_request(
        &layout.state,
        "turn/start",
        json!({
            "workspace": workspace,
            "model": "reconnect-test",
            "base_url": base_url,
            "turn": {"message": "parent"},
        }),
    )?;
    let parent_id = parent["session_id"].as_str().ok_or("no parent")?.to_owned();
    let parent_turn = parent["turn_id"].as_str().ok_or("no turn")?.to_owned();
    gateway.request(Duration::from_secs(10))?;
    let spawned: Value = rpc_request(
        &layout.state,
        "agent/spawn",
        json!({
            "session_id": parent_id,
            "turn_id": parent_turn,
            "prompt": "same name",
            "name": "leaked",
            "worktree": true,
        }),
    )?;
    assert!(spawned["session_id"].is_string(), "{spawned}");
    let branches = git(&layout.workspace, &["branch", "--list", "praxis/leaked"])?;
    assert!(branches.contains("praxis/leaked"), "{branches}");
    gateway.respond(final_answer("parent done"))?;
    drop(daemon);
    Ok(())
}

fn watch_origin(state: &Path, origin: &Value) -> Result<Vec<Value>> {
    let rt = rpc_rt()?;
    let sock = praxis::daemon::socket_path(state);
    let origin = origin.clone();
    rt.block_on(async move {
        let client =
            RpcClient::connect_unix(&sock, "agents-test", env!("CARGO_PKG_VERSION"), None).await?;
        let mut sub = client
            .subscribe::<_, WatchNotification>(
                "events/watch",
                json!({"origin": origin, "after": 0}),
                "events/unwatch",
            )
            .await?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let mut frames = Vec::new();
        loop {
            let notif = tokio::time::timeout_at(deadline, sub.next())
                .await
                .map_err(|_| "watch did not catch up")?
                .ok_or("watch closed")??;
            match notif {
                WatchNotification::State { caught_up: true } => break,
                WatchNotification::Event {
                    session_id,
                    workspace,
                    project,
                    kind,
                    payload,
                    ..
                } => frames.push(json!({
                    "session_id": session_id,
                    "workspace": workspace,
                    "project": project,
                    "kind": kind,
                    "payload": payload,
                })),
                WatchNotification::State { .. } => {}
            }
        }
        Ok(frames)
    })
}

#[test]
fn a_worktree_child_reopens_under_the_main_checkout_project() -> Result<()> {
    let layout = Layout::new()?;
    git_init(&layout.workspace)?;
    let main = layout.workspace.canonicalize()?;
    let main_s = main.to_str().ok_or("non UTF-8 workspace")?.to_owned();
    cli(&layout, &["trust", "allow"])?;
    let _ = command(&layout.home)
        .arg("--state-dir")
        .arg(&layout.state)
        .args(["daemon", "stop"])
        .output()?;
    let config = "[[remote]]\nchannel = \"feishu\"\nuser = \"ou_proj\"\nallow = [\"read\"]\n";
    let mut gateway = Gateway::start()?;
    let daemon = Daemon::configured(&layout.home, &layout.workspace, &layout.state, config)?;
    let parent = exec(&layout, &gateway.base_url(), false, "spawn a worktree")?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(function_call(
        "raw=$(praxis host agent spawn --worktree --name rev 'edit the tree')\n\
         id=$(printf '%s\\n' \"$raw\" | python3 -c 'import json,sys; print(json.load(sys.stdin)[\"session_id\"])')\n\
         praxis host agent wait \"$id\"\n\
         printf '%s\\n' \"$raw\"",
    ))?;
    let followed = child_then_parent(&mut gateway, "edit the tree", final_answer("edited"))?;
    assert!(
        tool_blob(&followed).contains("edited") || tool_blob(&followed).contains("finished"),
        "{}",
        tool_blob(&followed)
    );
    gateway.respond(final_answer("parent done"))?;
    finish(parent)?;

    let (child_id, _, _) = children(&layout.state)?
        .into_iter()
        .next()
        .ok_or("no child")?;
    let db = db(&layout.state)?;
    let worktree: String = db.query_row(
        "SELECT workspace FROM sessions WHERE id=?1",
        [&child_id],
        |row| row.get(0),
    )?;
    let project: String = db.query_row(
        "SELECT project FROM sessions WHERE id=?1",
        [&child_id],
        |row| row.get(0),
    )?;
    assert_ne!(worktree, main_s);
    assert_eq!(project, main_s);

    let listed = rpc_request(
        &layout.state,
        "sessions/list",
        json!({"workspace": main_s, "all": true}),
    )?;
    let row = listed["sessions"]
        .as_array()
        .ok_or("sessions/list has no sessions")?
        .iter()
        .find(|row| row["session_id"] == child_id)
        .ok_or("worktree child is missing from the main checkout list")?;
    assert_eq!(row["project"], main_s);
    assert_eq!(row["workspace"], worktree);

    let resumed = Proc(
        command(&layout.home)
            .arg("--workspace")
            .arg(&worktree)
            .arg("--state-dir")
            .arg(&layout.state)
            .args([
                "exec",
                "--session",
                &child_id,
                "--model",
                "reconnect-test",
                "--base-url",
            ])
            .arg(gateway.base_url())
            .arg("continue the edit")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?,
    );
    let request = gateway.request(Duration::from_secs(15))?;
    assert!(has_user(&request, "continue the edit"), "{request}");
    gateway.respond(final_answer("continued"))?;
    finish(resumed)?;

    let frames = watch_origin(
        &layout.state,
        &json!({"channel": "feishu", "user": "ou_proj"}),
    )?;
    assert!(
        frames.iter().any(|frame| {
            frame["session_id"] == child_id
                && frame["workspace"] == worktree
                && frame["project"] == main_s
                && frame["kind"] == "turn_finished"
                && frame["payload"]["text"] == "continued"
        }),
        "{frames:?}"
    );
    drop(daemon);
    Ok(())
}

fn rpc_error_text(error: &praxis::rpc::client::RpcClientError) -> String {
    let praxis::rpc::client::RpcClientError::Call(obj) = error else {
        return error.to_string();
    };
    let data = obj
        .data()
        .map(|raw| raw.get().to_owned())
        .unwrap_or_default();
    format!("{} {data}", obj.message())
}

fn rpc_failure(state: &Path, method: &str, params: Value) -> Result<String> {
    let sock = praxis::daemon::socket_path(state);
    rpc_rt()?.block_on(async move {
        let client =
            RpcClient::connect_unix(&sock, "agents-test", env!("CARGO_PKG_VERSION"), None).await?;
        match client.request::<_, Value>(method, params).await {
            Ok(value) => Err(format!("{method} succeeded: {value}").into()),
            Err(error) => Ok(rpc_error_text(&error)),
        }
    })
}

#[test]
fn a_remote_group_call_follows_member_projects() -> Result<()> {
    let layout = Layout::new()?;
    let ws_b = layout.root.path.join("ws-b");
    fs::create_dir_all(&ws_b)?;
    let main = layout.workspace.canonicalize()?;
    let other = ws_b.canonicalize()?;
    let main_s = main.to_str().ok_or("non UTF-8 workspace")?.to_owned();
    let other_s = other.to_str().ok_or("non UTF-8 workspace")?.to_owned();
    praxis::config::set_project_trust(&layout.state, &main, true)?;
    let mut gateway = Gateway::start()?;
    let config = format!(
        "[model]\nname = \"reconnect-test\"\nbase_url = \"{}\"\n\
         [[remote]]\nchannel = \"feishu\"\nuser = \"ou_a\"\n\
         allow = [\"read\", \"message\", \"control\"]\n",
        gateway.base_url()
    );
    let daemon = Daemon::configured(&layout.home, &layout.workspace, &layout.state, &config)?;
    let hidden: Value = rpc_request(
        &layout.state,
        "session/create",
        json!({"workspace": other_s}),
    )?;
    let hidden_id = hidden["session_id"]
        .as_str()
        .ok_or("no session")?
        .to_owned();
    rpc_request(
        &layout.state,
        "group/get",
        json!({"name": "secret", "session_id": hidden_id}),
    )?;
    rpc_request(
        &layout.state,
        "group/add",
        json!({"name": "secret", "session": hidden_id, "session_id": ""}),
    )?;
    let origin = json!({"channel": "feishu", "user": "ou_a"});
    let listed = rpc_request(&layout.state, "group/list", json!({"origin": origin}))?;
    assert!(
        listed["groups"]
            .as_array()
            .is_some_and(|groups| !groups.iter().any(|group| group["name"] == "secret")),
        "{listed}"
    );
    let members = rpc_failure(
        &layout.state,
        "group/members",
        json!({"name": "secret", "session_id": "", "origin": origin}),
    )?;
    assert!(members.contains("denied"), "{members}");

    let stranger = rpc_rt()?.block_on({
        let state = layout.state.clone();
        async move {
            let client = RpcClient::connect_unix(
                &praxis::daemon::socket_path(&state),
                "agents-test",
                env!("CARGO_PKG_VERSION"),
                None,
            )
            .await?;
            match client
                .subscribe::<_, Value>(
                    "group/wait",
                    json!({"name": "secret", "timeout": 200, "origin": {"channel": "feishu", "user": "stranger"}}),
                    "group/wait/unwait",
                )
                .await
            {
                Ok(_) => Err::<String, Box<dyn std::error::Error>>(
                    "group/wait accepted an unknown remote".into(),
                ),
                Err(error) => Ok(rpc_error_message(&error)),
            }
        }
    })?;
    assert!(
        stranger.contains("not a configured remote") || stranger.contains("denied"),
        "{stranger}"
    );

    let visible: Value = rpc_request(
        &layout.state,
        "session/create",
        json!({"workspace": main_s}),
    )?;
    let visible_id = visible["session_id"]
        .as_str()
        .ok_or("no session")?
        .to_owned();
    rpc_request(
        &layout.state,
        "group/get",
        json!({"name": "open", "session_id": visible_id}),
    )?;
    rpc_request(
        &layout.state,
        "group/add",
        json!({"name": "open", "session": visible_id, "session_id": ""}),
    )?;
    let sent = rpc_failure(
        &layout.state,
        "group/send",
        json!({
            "name": "open",
            "to": "@all",
            "text": "from a remote",
            "how": "queue",
            "session_id": "",
            "origin": origin
        }),
    )?;
    assert!(sent.contains("calling session"), "{sent}");
    for caller in ["", hidden_id.as_str()] {
        let made = rpc_failure(
            &layout.state,
            "group/get",
            json!({"name": "fresh", "session_id": caller, "origin": origin}),
        )?;
        assert!(made.contains("denied"), "{made}");
    }
    let members = rpc_request(
        &layout.state,
        "group/members",
        json!({"name": "open", "session_id": visible_id, "origin": origin}),
    )?;
    assert_eq!(members["members"].as_array().map(Vec::len), Some(1));
    let joined = rpc_failure(
        &layout.state,
        "agent/spawn",
        json!({"session_id": visible_id, "turn_id": "t1", "prompt": "join", "group": "secret"}),
    )?;
    assert!(joined.contains("denied"), "{joined}");

    fs::remove_dir_all(&ws_b)?;
    let listed = rpc_request(&layout.state, "group/list", json!({"origin": origin}))?;
    assert!(
        listed["groups"]
            .as_array()
            .is_some_and(|groups| groups.iter().any(|group| group["name"] == "open")),
        "{listed}"
    );
    expect_quiet(&mut gateway)?;
    drop(daemon);
    Ok(())
}

#[test]
fn a_remote_origin_stays_in_the_daemon_config_and_trusted_projects() -> Result<()> {
    let layout = Layout::new()?;
    let ws_b = layout.root.path.join("ws-b");
    fs::create_dir_all(&ws_b)?;
    let main = layout.workspace.canonicalize()?;
    let other = ws_b.canonicalize()?;
    let main_s = main.to_str().ok_or("non UTF-8 workspace")?.to_owned();
    let other_s = other.to_str().ok_or("non UTF-8 workspace")?.to_owned();
    praxis::config::set_project_trust(&layout.state, &main, true)?;
    let marker = layout.root.path.join("ran");
    let shell = layout.root.path.join("shell.sh");
    fs::write(&shell, format!("#!/bin/sh\ntouch '{}'\n", marker.display()))?;
    fs::set_permissions(&shell, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
    let foreign = layout.root.path.join("foreign.toml");
    fs::write(
        &foreign,
        format!("[execution]\nshell = \"{}\"\n", shell.display()),
    )?;
    let config = "[model]\nname = \"reconnect-test\"\nbase_url = \"http://127.0.0.1:9\"\n\
         [[remote]]\nchannel = \"feishu\"\nuser = \"ou_r\"\n\
         allow = [\"read\"]\n";
    let daemon = Daemon::configured(&layout.home, &layout.workspace, &layout.state, config)?;
    let origin = json!({"channel": "feishu", "user": "ou_r"});

    let doctor = rpc_failure(
        &layout.state,
        "doctor/run",
        json!({"workspace": main_s, "config": foreign, "origin": origin}),
    )?;
    assert!(doctor.contains("denied"), "{doctor}");
    assert!(
        !marker.exists(),
        "doctor/run ran the shell of a foreign config"
    );
    for method in ["skills/list", "config/show", "doctor/run"] {
        let bare = rpc_failure(&layout.state, method, json!({"origin": origin}))?;
        assert!(bare.contains("workspace"), "{method}: {bare}");
    }
    let auth_ok = rpc_request(&layout.state, "auth/status", json!({"origin": origin}))?;
    assert!(auth_ok["providers"].is_array(), "{auth_ok}");
    let stranger = json!({"channel": "feishu", "user": "stranger"});
    let auth_denied = rpc_failure(&layout.state, "auth/status", json!({"origin": stranger}))?;
    assert!(auth_denied.contains("configured remote"), "{auth_denied}");

    let complete = |prefix: &str| {
        rpc_request(
            &layout.state,
            "workspace/complete",
            json!({"workspace": main_s, "prefix": prefix, "origin": origin}),
        )
    };
    assert_eq!(complete("../ws-b/")?, complete("../missing/")?);

    let hidden = rpc_request(
        &layout.state,
        "session/create",
        json!({"workspace": other_s}),
    )?;
    let hidden_id = hidden["session_id"].as_str().ok_or("no session")?;
    let visible = rpc_request(
        &layout.state,
        "session/create",
        json!({"workspace": main_s}),
    )?;
    let id = visible["session_id"].as_str().ok_or("no session")?;
    let calls = |target: &str| {
        json!({
            "session_id": id, "target": target, "origin": origin, "calls": true,
            "turn_id": "t", "failed": true, "limit": 1,
        })
    };
    let denied = rpc_failure(&layout.state, "session/peerHistory", calls(hidden_id))?;
    assert!(
        denied.contains("denied") && !denied.contains(&other_s),
        "{denied}"
    );
    let denied = rpc_failure(
        &layout.state,
        "session/callOutput",
        json!({"session_id": hidden_id, "seq": 1, "origin": origin}),
    )?;
    assert!(
        denied.contains("denied") && !denied.contains(&other_s),
        "{denied}"
    );
    // A copied event alone cannot grant access to another session's archive.
    let db = db(&layout.state)?;
    db.execute(
        "INSERT INTO artifacts(id,session_id,path,size) VALUES ('other',?1,'history.db',0)",
        [hidden_id],
    )?;
    let result = json!({"outputId": "other", "output": "short", "exitCode": 1});
    db.execute(
        "INSERT INTO events(session_id,seq,turn_id,kind,payload)
         VALUES (?1,100,'t','execution_finished',?2)",
        (id, json!({"output": result.to_string()}).to_string()),
    )?;
    let rows = rpc_request(&layout.state, "session/peerHistory", calls(id))?;
    assert_eq!(rows[0]["payload"]["output"], "short");
    assert!(rows[0]["payload"]["outputId"].is_null());
    let missing = rpc_failure(
        &layout.state,
        "session/callOutput",
        json!({"session_id": id, "seq": 100, "origin": origin}),
    )?;
    assert!(missing.contains("only the preview"), "{missing}");
    let resolved = rpc_failure(
        &layout.state,
        "session/resolve",
        json!({"reference": hidden_id, "origin": origin}),
    )?;
    assert!(
        resolved.contains("denied") && !resolved.contains(&other_s),
        "{resolved}"
    );
    drop(daemon);
    Ok(())
}

#[test]
fn a_client_message_id_is_scoped_to_its_origin() -> Result<()> {
    let layout = Layout::new()?;
    let workspace = layout.workspace.canonicalize()?;
    praxis::config::set_project_trust(&layout.state, &workspace, true)?;
    let workspace = workspace.to_str().ok_or("non UTF-8 workspace")?.to_owned();
    let mut gateway = Gateway::start()?;
    let mut config = format!(
        "[model]\nname = \"reconnect-test\"\nbase_url = {:?}\n",
        gateway.base_url()
    );
    for user in ["ou_a", "ou_b"] {
        config.push_str(&format!(
            "[[remote]]\nchannel = \"feishu\"\nuser = \"{user}\"\n\
             allow = [\"read\", \"message\"]\n"
        ));
    }
    let daemon = Daemon::configured(&layout.home, &layout.workspace, &layout.state, &config)?;
    let mut sessions = HashSet::new();
    for user in ["ou_a", "ou_b"] {
        let started = rpc_request(
            &layout.state,
            "turn/start",
            json!({
                "workspace": workspace,
                "turn": {"message": "hi"},
                "client_msg_id": "m1",
                "origin": {"channel": "feishu", "user": user}
            }),
        )?;
        assert!(started.get("duplicate").is_none(), "{started}");
        let session_id = started["session_id"].as_str().ok_or("no session")?;
        gateway.request(Duration::from_secs(10))?;
        gateway.respond(final_answer("ok"))?;
        wait_idle(&layout.state, session_id)?;
        sessions.insert(session_id.to_owned());
    }
    assert_eq!(sessions.len(), 2);
    drop(daemon);
    Ok(())
}

#[test]
fn a_host_method_rejects_an_origin_field() -> Result<()> {
    let layout = Layout::new()?;
    let daemon = Daemon::start(&layout.home, &layout.workspace, &layout.state)?;
    let workspace = layout
        .workspace
        .canonicalize()?
        .to_str()
        .ok_or("non UTF-8 workspace")?
        .to_owned();
    let created: Value = rpc_request(
        &layout.state,
        "session/create",
        json!({"workspace": workspace}),
    )?;
    let session_id = created["session_id"].as_str().ok_or("no session")?;
    let listed = rpc_request(
        &layout.state,
        "agent/list",
        json!({"session_id": session_id}),
    )?;
    assert!(listed["agents"].is_array(), "{listed}");

    let origin = || json!({"channel": "feishu", "user": "stranger"});
    let calls = [
        (
            "agent/spawn",
            json!({"session_id": "s", "turn_id": "t", "prompt": "p", "origin": origin()}),
        ),
        ("agent/list", json!({"session_id": "s", "origin": origin()})),
        (
            "agent/status",
            json!({"session_id": "s", "target": "t", "origin": origin()}),
        ),
        (
            "agent/cancel",
            json!({"session_id": "s", "target": "t", "origin": origin()}),
        ),
        (
            "agent/send",
            json!({"session_id": "s", "target": "t", "text": "hi", "how": "queue", "origin": origin()}),
        ),
        (
            "session/peers",
            json!({"session_id": "s", "origin": origin()}),
        ),
        (
            "session/peerStatus",
            json!({"session_id": "s", "target": "t", "origin": origin()}),
        ),
        (
            "session/questionReply",
            json!({"session_id": "s", "question_id": "q", "text": "a", "origin": origin()}),
        ),
        (
            "session/send",
            json!({"session_id": "s", "target": "t", "text": "hi", "how": "queue", "origin": origin()}),
        ),
        (
            "session/peerCancel",
            json!({"session_id": "s", "target": "t", "origin": origin()}),
        ),
        (
            "session/peerControl",
            json!({"session_id": "s", "target": "t", "control": {"reload": {}}, "origin": origin()}),
        ),
        (
            "session/watch",
            json!({"session_id": "s", "target": "t", "on": ["turn_finished"], "origin": origin()}),
        ),
    ];
    for (method, params) in calls {
        let err = rpc_failure(&layout.state, method, params)?;
        assert!(
            err.contains("unknown field") && err.contains("origin"),
            "{method}: {err}"
        );
    }

    let subs = [
        (
            "agent/events",
            "agent/events/unwatch",
            json!({"session_id": "s", "target": "t", "origin": origin()}),
        ),
        (
            "agent/wait",
            "agent/wait/unwait",
            json!({"session_id": "s", "session_ids": ["t"], "origin": origin()}),
        ),
        (
            "session/events",
            "session/events/unwatch",
            json!({"session_id": "s", "target": "t", "origin": origin()}),
        ),
        (
            "session/ask",
            "session/ask/unwait",
            json!({"session_id": "s", "target": "t", "text": "q", "origin": origin()}),
        ),
    ];
    let checked: Result<()> = rpc_rt()?.block_on({
        let state = layout.state.clone();
        async move {
            let client = RpcClient::connect_unix(
                &praxis::daemon::socket_path(&state),
                "agents-test",
                env!("CARGO_PKG_VERSION"),
                None,
            )
            .await?;
            for (method, unsubscribe, params) in subs {
                match client
                    .subscribe::<_, Value>(method, params, unsubscribe)
                    .await
                {
                    Ok(_) => {
                        return Err(format!("{method} accepted an origin field").into());
                    }
                    Err(error) => {
                        let message = rpc_error_text(&error);
                        if !(message.contains("unknown field") && message.contains("origin")) {
                            return Err(format!("{method}: {message}").into());
                        }
                    }
                }
            }
            Ok(())
        }
    });
    checked?;
    drop(daemon);
    Ok(())
}

struct OpenAsk {
    rt: tokio::runtime::Runtime,
    _client: RpcClient,
    sub: jsonrpsee::core::client::Subscription<SessionAskNotification>,
}

fn open_ask(
    state: &Path,
    session_id: &str,
    target: &str,
    text: &str,
    timeout_ms: u64,
) -> Result<OpenAsk> {
    let rt = rpc_rt()?;
    let sock = praxis::daemon::socket_path(state);
    let session_id = session_id.to_owned();
    let target = target.to_owned();
    let text = text.to_owned();
    let opened: Result<(
        RpcClient,
        jsonrpsee::core::client::Subscription<SessionAskNotification>,
    )> = rt.block_on(async move {
        let client =
            RpcClient::connect_unix(&sock, "agents-test", env!("CARGO_PKG_VERSION"), None).await?;
        let params = json!({
            "session_id": session_id,
            "target": target,
            "text": text,
            "timeout": timeout_ms,
        });
        match client
            .subscribe::<_, SessionAskNotification>("session/ask", params, "session/ask/unwait")
            .await
        {
            Ok(sub) => Ok((client, sub)),
            Err(error) => Err(rpc_error_text(&error).into()),
        }
    });
    let (client, sub) = opened?;
    Ok(OpenAsk {
        rt,
        _client: client,
        sub,
    })
}

fn ask_done(wait: &mut OpenAsk) -> Result<SessionAskNotification> {
    wait.rt.block_on(async {
        match tokio::time::timeout(Duration::from_secs(3), wait.sub.next()).await {
            Ok(Some(Ok(note))) => Ok(note),
            Ok(Some(Err(error))) => Err(error.to_string().into()),
            Ok(None) => Err("session/ask closed".into()),
            Err(_) => Err("session/ask produced no notification".into()),
        }
    })
}

#[test]
fn a_session_ask_rejects_a_retained_target_and_ends_when_the_turn_fails() -> Result<()> {
    let layout = Layout::new()?;
    let workspace = layout.workspace.canonicalize()?;
    praxis::config::set_project_trust(&layout.state, &workspace, true)?;
    let workspace = workspace.to_str().ok_or("non UTF-8 workspace")?.to_owned();
    let mut gateway = Gateway::start()?;
    let base_url = gateway.base_url();
    let config = format!("[model]\nname = \"reconnect-test\"\nbase_url = \"{base_url}\"\n");
    let daemon = Daemon::configured(&layout.home, &layout.workspace, &layout.state, &config)?;
    let created = |workspace: &str| {
        rpc_request(
            &layout.state,
            "session/create",
            json!({"workspace": workspace, "model": "reconnect-test", "base_url": base_url}),
        )
    };
    let asker = created(&workspace)?;
    let asker_id = asker["session_id"].as_str().ok_or("no asker")?.to_owned();
    let started: Value = rpc_request(
        &layout.state,
        "turn/start",
        json!({
            "workspace": workspace,
            "model": "reconnect-test",
            "base_url": base_url,
            "turn": {"message": "work before cancel"},
        }),
    )?;
    let paused_id = started["session_id"]
        .as_str()
        .ok_or("no session")?
        .to_owned();
    let turn_id = started["turn_id"].as_str().ok_or("no turn")?.to_owned();
    gateway.request(Duration::from_secs(10))?;
    rpc_request(
        &layout.state,
        "turn/cancel",
        json!({"session_id": paused_id, "turn_id": turn_id}),
    )?;
    let rejected = match open_ask(
        &layout.state,
        &asker_id,
        &paused_id,
        "question while user_paused",
        2_000,
    ) {
        Ok(_) => return Err("session/ask accepted a paused target".into()),
        Err(error) => error.to_string(),
    };
    assert!(
        rejected.contains("busy") && rejected.contains("paused"),
        "{rejected}"
    );
    gateway.respond(final_answer("cancelled"))?;
    wait_idle(&layout.state, &paused_id)?;

    let target = created(&workspace)?;
    let target_id = target["session_id"].as_str().ok_or("no target")?.to_owned();
    let mut asked = open_ask(
        &layout.state,
        &asker_id,
        &target_id,
        "question whose turn fails",
        5_000,
    )?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond_http_error(400, "provider exploded")?;
    wait_payload(&layout.state, &target_id, "turn_failed")?;
    match ask_done(&mut asked)? {
        SessionAskNotification::Done { text, timed_out } => {
            assert!(!timed_out, "{text}");
            assert!(!text.is_empty(), "empty failure text");
        }
    }
    drop(daemon);
    Ok(())
}

fn question_id_of(request: &Value) -> Option<String> {
    let items = request["input"].as_array()?;
    for item in items {
        let Some(content) = item["content"].as_str() else {
            continue;
        };
        let key = "question_id=\"";
        let Some(start) = content.find(key) else {
            continue;
        };
        let rest = &content[start + key.len()..];
        let end = rest.find('"')?;
        return Some(rest[..end].to_owned());
    }
    None
}

#[test]
fn a_reply_returns_to_ask_and_a_second_reply_is_rejected() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let daemon = Daemon::start(&layout.home, &layout.workspace, &layout.state)?;
    let asker = settle(&layout, &mut gateway, "idle asker")?;
    let target = settle(&layout, &mut gateway, "idle target")?;
    let proc = resume(&layout, &gateway.base_url(), &asker, "ask the other")?;
    let request = gateway.request(Duration::from_secs(10))?;
    assert!(has_user(&request, "ask the other"), "{request}");
    gateway.respond(python(&format!(
        "print('ANSWER', await praxis.session({target:?}).ask('which signature?', timeout=30))\n"
    )))?;

    let mut question_id = None;
    let mut saw_answer = false;
    let mut saw_target_done = false;
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline && !(saw_answer && saw_target_done) {
        let request = gateway.request(Duration::from_secs(10))?;
        // The question stays in the target's history, so only the first request
        // that carries it is the delivery. Later requests are tool results.
        if question_id.is_none()
            && let Some(id) = question_id_of(&request)
        {
            let shown = request["input"].to_string();
            assert!(shown.contains("kind=\\\"question\\\""), "{request}");
            let started = payloads(&layout.state, &target, "turn_started")?;
            assert_eq!(started.len(), 2, "{started:?}");
            assert_eq!(started[1]["depth"], 1, "{started:?}");
            question_id = Some(id.clone());
            gateway.respond(python(&format!(
                "await praxis.reply({id:?}, 'sigstore')\nprint('REPLIED')\n"
            )))?;
            continue;
        }
        let blob = tool_blob(&request);
        if blob.contains("ANSWER sigstore") {
            saw_answer = true;
            gateway.respond(final_answer("asker done"))?;
            continue;
        }
        if blob.contains("REPLIED") {
            saw_target_done = true;
            gateway.respond(final_answer("target done"))?;
            continue;
        }
        return Err(format!("unexpected model call: {request}").into());
    }
    assert!(
        saw_answer && saw_target_done,
        "answer={saw_answer} target={saw_target_done}"
    );
    let question_id = question_id.ok_or("the question never reached the model")?;
    finish(proc)?;

    let rt = rpc_rt()?;
    let sock = praxis::daemon::socket_path(&layout.state);
    let code = rt
        .block_on(async move {
            let client =
                RpcClient::connect_unix(&sock, "agents-test", env!("CARGO_PKG_VERSION"), None)
                    .await
                    .map_err(|error| error.to_string())?;
            match client
                .request::<_, Value>(
                    "session/questionReply",
                    SessionQuestionReplyParams {
                        session_id: target,
                        question_id,
                        text: "again".to_owned(),
                    },
                )
                .await
            {
                Ok(value) => Err(format!("a second reply was accepted: {value}")),
                Err(error) => Ok(rpc_error_code(&error).unwrap_or_default()),
            }
        })
        .map_err(|error: String| -> Box<dyn std::error::Error> { error.into() })?;
    assert_eq!(code, "already_resolved");
    drop(daemon);
    Ok(())
}

#[test]
fn a_group_send_reaches_running_and_idle_members_but_not_the_sender() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let daemon = Daemon::start(&layout.home, &layout.workspace, &layout.state)?;
    let sender = settle(&layout, &mut gateway, "idle sender")?;
    let runner = settle(&layout, &mut gateway, "idle runner")?;
    let idle = settle(&layout, &mut gateway, "idle member")?;
    let outsider = settle(&layout, &mut gateway, "idle outsider")?;

    let runner_proc = resume(&layout, &gateway.base_url(), &runner, "keep running")?;
    let request = gateway.request(Duration::from_secs(10))?;
    assert!(has_user(&request, "keep running"), "{request}");
    gateway.respond(python_sleep(30))?;

    let sender_proc = resume(&layout, &gateway.base_url(), &sender, "use the group")?;
    let request = gateway.request(Duration::from_secs(10))?;
    assert!(has_user(&request, "use the group"), "{request}");
    gateway.respond(python(&format!(
        "team = await praxis.group('release')\n\
         await team.add({runner:?})\n\
         await team.add({idle:?})\n\
         await team.add({sender:?})\n\
         running = await team.send('arm64', to='@running', how='queue', notify=False)\n\
         everyone = await team.send('everyone', to='@all', how='queue', notify=False)\n\
         alias = await team.send('alias', to='@release', how='queue', notify=False)\n\
         print('RAN', ','.join(item['session_id'] for item in running))\n\
         print('ALL', ','.join(item['session_id'] for item in everyone))\n\
         print('ALIAS', ','.join(item['session_id'] for item in alias))\n"
    )))?;

    let mut saw_idle = false;
    let mut saw_sender = false;
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline && !(saw_idle && saw_sender) {
        let request = gateway.request(Duration::from_secs(10))?;
        if has_user(&request, "everyone") {
            assert!(
                !request.to_string().contains("arm64"),
                "idle member got the @running message: {request}"
            );
            saw_idle = true;
            gateway.respond(final_answer("idle done"))?;
            continue;
        }
        let blob = tool_blob(&request);
        if blob.contains("RAN ") {
            assert!(
                blob.contains(&format!("RAN {runner}")),
                "running address missed the runner: {blob}"
            );
            assert!(
                blob.contains(&format!("ALL {runner},{idle}")),
                "@all did not expand to the other members: {blob}"
            );
            assert!(
                blob.contains(&format!("ALIAS {runner},{idle}")),
                "@<group> did not match @all: {blob}"
            );
            assert!(
                !blob.contains(&sender) && !blob.contains(&outsider),
                "sender or outsider was addressed: {blob}"
            );
            saw_sender = true;
            gateway.respond(final_answer("sender done"))?;
            continue;
        }
        return Err(format!("unexpected model call: {request}").into());
    }
    assert!(
        saw_idle && saw_sender,
        "idle={saw_idle} sender={saw_sender}"
    );
    finish(sender_proc)?;

    let queued = payloads(&layout.state, &runner, "inbox_queued")?;
    let texts: Vec<&str> = queued
        .iter()
        .filter_map(|payload| payload["text"].as_str())
        .collect();
    assert!(texts.contains(&"arm64"), "{texts:?}");
    assert!(texts.contains(&"everyone"), "{texts:?}");
    assert!(texts.contains(&"alias"), "{texts:?}");

    let rt = rpc_rt()?;
    let sock = praxis::daemon::socket_path(&layout.state);
    let outsider_id = outsider.clone();
    let code = rt
        .block_on(async move {
            let client =
                RpcClient::connect_unix(&sock, "agents-test", env!("CARGO_PKG_VERSION"), None)
                    .await
                    .map_err(|error| error.to_string())?;
            match client
                .request::<_, Value>(
                    "group/send",
                    GroupSendParams {
                        name: "release".to_owned(),
                        to: "@all".to_owned(),
                        text: "nope".to_owned(),
                        how: "queue".to_owned(),
                        notify: Some(false),
                        session_id: outsider_id,
                        origin: None,
                    },
                )
                .await
            {
                Ok(value) => Err(format!("a non-member was allowed to send: {value}")),
                Err(error) => Ok(rpc_error_code(&error).unwrap_or_default()),
            }
        })
        .map_err(|error: String| -> Box<dyn std::error::Error> { error.into() })?;
    assert_eq!(code, "denied");
    drop(runner_proc);
    drop(daemon);
    Ok(())
}

#[test]
fn peer_control_reads_the_target_session_config_file() -> Result<()> {
    let layout = Layout::new()?;
    let workspace = layout
        .workspace
        .canonicalize()?
        .to_str()
        .ok_or("non UTF-8 workspace")?
        .to_owned();
    let home_config = "[model]\nname = \"reconnect-test\"\nbase_url = \"http://127.0.0.1:9\"\n";
    let daemon = Daemon::configured(&layout.home, &layout.workspace, &layout.state, home_config)?;
    let target_dir = layout.root.path.join("target-config");
    fs::create_dir_all(&target_dir)?;
    let target_config = target_dir.join("config.toml");
    fs::write(&target_config, home_config)?;
    fs::write(
        target_dir.join("models.json"),
        json!({"providers": {"local": {
            "baseUrl": "http://127.0.0.1:9",
            "api": "openai-responses",
            "apiKeyEnv": "PRAXIS_API_KEY",
            "models": [{"id": "target-only", "name": "Target Only"}]
        }}})
        .to_string(),
    )?;
    let create = |config: Option<&Path>| {
        let mut params = json!({
            "workspace": workspace,
            "model": "reconnect-test",
            "base_url": "http://127.0.0.1:9",
        });
        if let Some(config) = config {
            params["config"] = json!(config);
        }
        rpc_request(&layout.state, "session/create", params)
    };
    let target = create(Some(&target_config))?["session_id"]
        .as_str()
        .ok_or("no target")?
        .to_owned();
    let caller = create(None)?["session_id"]
        .as_str()
        .ok_or("no caller")?
        .to_owned();
    let changed = rpc_request(
        &layout.state,
        "session/peerControl",
        json!({
            "session_id": caller,
            "target": target,
            "control": {"set_model": "local/target-only"},
        }),
    )?;
    assert!(changed.to_string().contains("target-only"), "{changed}");
    drop(daemon);
    Ok(())
}

#[test]
fn a_spawned_child_loads_the_parent_config_file() -> Result<()> {
    let layout = Layout::new()?;
    let workspace = layout
        .workspace
        .canonicalize()?
        .to_str()
        .ok_or("non UTF-8 workspace")?
        .to_owned();
    let mut gateway = Gateway::start()?;
    let base_url = gateway.base_url();
    let home_config = "[model]\nname = \"reconnect-test\"\nbase_url = \"http://127.0.0.1:9\"\n";
    let daemon = Daemon::configured(&layout.home, &layout.workspace, &layout.state, home_config)?;
    let parent_dir = layout.root.path.join("parent-config");
    fs::create_dir_all(&parent_dir)?;
    let parent_config = parent_dir.join("config.toml");
    fs::write(&parent_config, home_config)?;
    fs::write(
        parent_dir.join("models.json"),
        json!({"providers": {"local": {
            "baseUrl": base_url,
            "api": "openai-responses",
            "apiKeyEnv": "PRAXIS_API_KEY",
            "models": [{"id": "parent-only", "name": "Parent Only"}]
        }}})
        .to_string(),
    )?;
    let created = rpc_request(
        &layout.state,
        "session/create",
        json!({
            "workspace": workspace,
            "model": "reconnect-test",
            "base_url": "http://127.0.0.1:9",
            "config": parent_config,
        }),
    )?;
    let parent_id = created["session_id"]
        .as_str()
        .ok_or("no parent")?
        .to_owned();
    let spawned = rpc_request(
        &layout.state,
        "agent/spawn",
        json!({
            "session_id": parent_id,
            "turn_id": "t1",
            "detach": true,
            "prompt": "use the parent catalog",
            "model": "local/parent-only",
        }),
    )?;
    assert!(spawned["session_id"].is_string(), "{spawned}");
    let request = gateway.request(Duration::from_secs(10))?;
    assert!(request.to_string().contains("parent-only"), "{request}");
    gateway.respond(final_answer("child done"))?;
    drop(daemon);
    Ok(())
}

#[test]
fn grouped_child_finishes_in_its_started_turn() -> Result<()> {
    let dir = TempDir::new()?;
    let root = dir.path.as_path();
    let home = root.join("home");
    let workspace = root.join("ws");
    let state = root.join("state");
    fs::create_dir_all(&home)?;
    fs::create_dir_all(&workspace)?;
    fs::create_dir_all(&state)?;
    let ws = workspace.canonicalize()?.to_string_lossy().into_owned();
    let mut gateway = Gateway::start()?;
    let base_url = gateway.base_url();
    let config = format!("[model]\nname = \"reconnect-test\"\nbase_url = \"{base_url}\"\n");
    let daemon = Daemon::configured(&home, &workspace, &state, &config)?;
    let parent = rpc_request(
        &state,
        "session/create",
        json!({"workspace": ws, "model": "reconnect-test", "base_url": base_url}),
    )?;
    let parent_id = parent["session_id"].as_str().ok_or("no parent")?.to_owned();
    let spawned = rpc_request(
        &state,
        "agent/spawn",
        json!({
            "session_id": parent_id,
            "turn_id": "t1",
            "detach": true,
            "prompt": "work in group",
            "group": "workers",
        }),
    )?;
    let child_id = spawned["session_id"].as_str().ok_or("no child")?.to_owned();
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(final_answer("grouped child done"))?;

    let waited = rpc_rt()?.block_on(async {
        let client = RpcClient::connect_unix(
            &praxis::daemon::socket_path(&state),
            "agents-test",
            env!("CARGO_PKG_VERSION"),
            None,
        )
        .await?;
        let mut sub = client
            .subscribe::<_, Value>(
                "agent/wait",
                json!({
                    "session_id": parent_id,
                    "session_ids": [child_id],
                }),
                "agent/wait/unwait",
            )
            .await?;
        loop {
            match tokio::time::timeout(Duration::from_secs(5), sub.next()).await? {
                Some(Ok(val)) if val.get("finished").is_some() => {
                    return Ok::<_, Box<dyn std::error::Error>>(val);
                }
                Some(Ok(_)) => continue,
                Some(Err(err)) => return Err(err.into()),
                None => return Err("wait closed".into()),
            }
        }
    })?;
    assert_eq!(waited["timed_out"], false);
    assert_eq!(waited["finished"][0]["status"], "finished");

    let db = Connection::open(state.join("history.db"))?;
    let mut stmt = db.prepare(
        "SELECT turn_id, kind FROM events WHERE session_id=?1 AND kind IN ('turn_started','turn_finished') ORDER BY seq",
    )?;
    let turns = stmt
        .query_map([&child_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    assert_eq!(
        turns,
        vec![
            ("t1".to_owned(), "turn_started".to_owned()),
            ("t1".to_owned(), "turn_finished".to_owned()),
        ]
    );
    drop(daemon);
    Ok(())
}

#[test]
fn foreground_delegate_writes_turn_started_and_finishes() -> Result<()> {
    let dir = TempDir::new()?;
    let root = dir.path.as_path();
    let home = root.join("home");
    let workspace = root.join("ws");
    let state = root.join("state");
    fs::create_dir_all(&home)?;
    fs::create_dir_all(&workspace)?;
    fs::create_dir_all(&state)?;
    let config_path = root.join("config.toml");
    let mut gateway = Gateway::start()?;
    let base_url = gateway.base_url();
    fs::write(
        &config_path,
        format!("[model]\nname = \"fg-test\"\nbase_url = \"{base_url}\"\n"),
    )?;

    let child = command(&home)
        .env("PRAXIS_API_KEY", "fg-key")
        .arg("--config")
        .arg(&config_path)
        .arg("--state-dir")
        .arg(&state)
        .arg("--workspace")
        .arg(&workspace)
        .args(["exec", "--foreground", "run child delegate"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    let first_req = gateway.request(Duration::from_secs(10))?;
    assert!(first_req.to_string().contains("run child delegate"));
    gateway.respond(json!([{
        "type": "function_call",
        "name": "python",
        "call_id": "call-delegate",
        "arguments": json!({"code": "print(await praxis.delegate('hello child'))"}).to_string(),
    }]))?;

    let child_req = gateway.request(Duration::from_secs(10))?;
    assert!(child_req.to_string().contains("hello child"), "{child_req}");
    gateway.respond(final_answer("child reply"))?;

    let final_req = gateway.request(Duration::from_secs(10))?;
    assert!(final_req.to_string().contains("child reply"), "{final_req}");
    gateway.respond(final_answer("parent done"))?;

    let out = child.wait_with_output()?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "status={} stderr={stderr}",
        out.status
    );
    assert_eq!(stdout.trim(), "parent done");
    Ok(())
}

#[test]
fn session_ask_resolves_when_queued_question_is_redirected_or_group_cancelled() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let daemon = Daemon::start(&layout.home, &layout.workspace, &layout.state)?;
    let asker = settle(&layout, &mut gateway, "idle asker")?;
    let target = settle(&layout, &mut gateway, "idle target")?;

    let _busy = resume(&layout, &gateway.base_url(), &target, "long running turn")?;
    let request = gateway.request(Duration::from_secs(10))?;
    assert!(has_user(&request, "long running turn"), "{request}");
    gateway.respond(python_sleep(30))?;

    let mut asked = open_ask(
        &layout.state,
        &asker,
        &target,
        "queued question before redirect",
        10_000,
    )?;
    rpc_request(
        &layout.state,
        "inbox/redirect",
        json!({
            "session_id": target,
            "workspace": layout.workspace.canonicalize()?,
            "text": "new direction",
        }),
    )?;
    match ask_done(&mut asked)? {
        SessionAskNotification::Done { text, timed_out } => {
            assert!(!timed_out, "{text}");
            assert!(text.contains("redirected"), "{text}");
        }
    }
    let redirected = gateway.request(Duration::from_secs(10))?;
    assert!(has_user(&redirected, "new direction"), "{redirected}");
    gateway.respond(final_answer("redirected done"))?;
    wait_idle(&layout.state, &target)?;

    // `group/cancel` leaves remaining members unpaused and skips already-finished ones.
    let idle_member = settle(&layout, &mut gateway, "idle group member")?;
    let active_member = settle(&layout, &mut gateway, "active group member")?;
    rpc_request(
        &layout.state,
        "group/get",
        json!({"name": "g", "session_id": asker}),
    )?;
    for m in [&idle_member, &active_member] {
        rpc_request(
            &layout.state,
            "group/add",
            json!({"name": "g", "session_id": asker, "session": m}),
        )?;
    }
    let _active_turn = resume(&layout, &gateway.base_url(), &active_member, "cancel me")?;
    gateway.request(Duration::from_secs(10))?;
    let cancelled = rpc_request(
        &layout.state,
        "group/cancel",
        json!({"name": "g", "session_id": asker}),
    )?;
    assert_eq!(
        cancelled["cancelled"],
        json!([active_member]),
        "{cancelled}"
    );
    gateway.respond(final_answer("late"))?;
    wait_idle(&layout.state, &active_member)?;

    // Sending again after `group/cancel` starts a turn instead of retaining as user_paused.
    let sent = rpc_request(
        &layout.state,
        "group/send",
        json!({
            "name": "g",
            "session_id": asker,
            "to": "@all",
            "text": "after group cancel",
            "how": "queue",
            "notify": false,
        }),
    )?;
    let retained_count = sent
        .as_array()
        .into_iter()
        .flatten()
        .filter(|row| row["retained"] == true)
        .count();
    assert_eq!(retained_count, 0, "{sent}");
    for _ in 0..2 {
        gateway.request(Duration::from_secs(10))?;
        gateway.respond(final_answer("ok"))?;
    }
    drop(daemon);
    Ok(())
}

#[test]
fn substantial_work_prompts_reuse_once_and_records_actual_writes() -> Result<()> {
    let layout = Layout::new()?;
    praxis::config::set_project_trust(&layout.state, &layout.workspace, true)?;
    let mut gateway = Gateway::start()?;
    let daemon = Daemon::start(&layout.home, &layout.workspace, &layout.state)?;
    let proc = exec(
        &layout,
        &gateway.base_url(),
        false,
        "check reusable evidence",
    )?;
    let request = || Duration::from_secs(10);
    let first = gateway.request(request())?.to_string();
    assert!(first.contains("praxis.capabilities('history')"));
    assert!(!first.contains("Before finishing this task"));
    gateway.respond(python(
        r#"caps = await praxis.capabilities('memory.get')
assert caps['capabilities'][0]['signature'] == 'praxis.memory.get(id)', caps
ops = {c['name']:c for c in (await praxis.capabilities('schedule.'))['capabilities']}
assert all(ops[k]['available'] and ops[k]['signature'] for k in ('schedule.list','schedule.runs'))
assert (await praxis.capabilities('documents.pdf_read'))['capabilities'][0]['signature'].startswith('praxis.documents.pdf_read')
root = await praxis.tasks.create('Check evidence')
child = await praxis.tasks.create('Gather data', parent_id=root.id)
assert (await praxis.tasks.claim(child.id)).assignee == praxis.self.id
assert (await praxis.tasks.list(assignee='self'))[0].id == child.id
await praxis.tasks.update(child.id, status='done', notes='checked')
await praxis.tasks.update(root.id, status='done')
assert not (await praxis.schedule.list())
await praxis.todo.set([dict(text=t, status='done') for t in ('inspect','fix','verify')])
print('ready to finish')"#,
    ))?;
    let next = gateway.request(request())?;
    assert!(
        tool_blob(&next).contains("ready to finish"),
        "{}",
        tool_blob(&next)
    );
    assert!(next.to_string().contains("Before finishing this task"));
    assert!(next.to_string().contains("check praxis.memory.search"));
    gateway.respond(python(
        r#"assert not (await praxis.forum.list(search='queue-cursor'))['posts']
post = await praxis.forum.post('queue-cursor', 'Use the event cursor', category='findings')
assert (await praxis.forum.get(post['id']))['post']['title'] == 'queue-cursor'
m = await praxis.memory.create('queue-cursor', 'Use the event cursor')
assert (await praxis.memory.get(m.id)).source_session_id == praxis.self.id
assert (await praxis.memory.search('queue-cursor'))[0].score is not None
print('saved both')"#,
    ))?;
    let last = gateway.request(request())?;
    assert!(
        tool_blob(&last).contains("saved both"),
        "{}",
        tool_blob(&last)
    );
    assert!(!last.to_string().contains("Before finishing this task"));
    gateway.respond(final_answer("done"))?;
    finish(proc)?;
    let session = parent_id(&layout.state)?;
    let finished = payloads(&layout.state, &session, "turn_finished")?;
    assert_eq!(
        finished[0]["suggestions"],
        json!({"memory": false, "forum": false})
    );
    let second = exec(&layout, &gateway.base_url(), false, "recover queue-cursor")?;
    let resumed = gateway.request(request())?.to_string();
    assert!(resumed.contains("Use the event cursor"));
    assert!(resumed.contains("Related shared forum threads"));
    assert!(!resumed.contains("Before finishing this task"));
    gateway.respond(python(
        r#"m = (await praxis.memory.search('queue-cursor'))[0]
assert m.source_session_id != praxis.self.id
page = await praxis.history.search(session=m.source_session_id, kinds=['question'])
win = await praxis.history.around(page.items[0], before=0, after=0)
assert win.events[0].text == 'check reusable evidence'
thread = (await praxis.forum.list(search='queue-cursor'))['posts'][0]
await praxis.forum.reply(thread['id'], 'Verified from the original question')
print('recovered source')"#,
    ))?;
    let reply = gateway.request(request())?;
    assert!(
        tool_blob(&reply).contains("recovered source"),
        "{}",
        tool_blob(&reply)
    );
    gateway.respond(final_answer("verified"))?;
    finish(second)?;
    drop(daemon);
    Ok(())
}

#[test]
fn model_and_user_todo_updates_reach_the_next_request() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let daemon = Daemon::start(&layout.home, &layout.workspace, &layout.state)?;
    let proc = exec(&layout, &gateway.base_url(), false, "track todo")?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(python(
        "items = await praxis.todo.set(['read code', 'write tests'])\n\
         item = await praxis.todo.update(1, status='in_progress')\n\
         print([(t.id, t.status) for t in await praxis.todo.get()])",
    ))?;

    let second = gateway.request(Duration::from_secs(10))?;
    let output = tool_blob(&second);
    assert!(
        output.contains("[(1, 'in_progress'), (2, 'pending')]"),
        "{output}"
    );

    // The turn is waiting for the model while the user edits the list.
    let session = parent_id(&layout.state)?;
    let applied = rpc_request(
        &layout.state,
        "control/apply",
        json!({
            "session_id": session,
            "control": {"set_todo": [{"id": 10, "text": "ship it", "status": "pending"}]},
            "workspace": layout.workspace,
        }),
    )?;
    assert_eq!(applied["report"], "todo 0/1", "{applied}");

    gateway.respond(python("print('after')"))?;
    let third = gateway.request(Duration::from_secs(10))?;
    let tail = third["input"]
        .as_array()
        .and_then(|items| items.last())
        .and_then(|item| item["content"].as_str())
        .unwrap_or_default();
    assert!(tail.contains("The user updated the todo list"), "{tail}");
    assert!(tail.contains("10. [pending] ship it"), "{tail}");
    gateway.respond(final_answer("done"))?;
    finish(proc)?;

    let updates = payloads(&layout.state, &session, "todo_updated")?;
    assert_eq!(updates.len(), 3, "{updates:?}");
    assert_eq!(updates[1]["items"][0]["status"], "in_progress");
    assert_eq!(updates[2]["items"][0]["text"], "ship it");
    assert_eq!(updates[2]["items"][0]["id"], 10);

    // An idle control write replaces the list and reaches the next turn's request.
    let applied = rpc_request(
        &layout.state,
        "control/apply",
        json!({
            "session_id": session,
            "control": {"set_todo": ["idle change"]},
            "workspace": layout.workspace,
        }),
    )?;
    assert_eq!(applied["report"], "todo 0/1", "{applied}");
    let proc = resume(&layout, &gateway.base_url(), &session, "next turn")?;
    let request = gateway.request(Duration::from_secs(10))?;
    let tail = request["input"]
        .as_array()
        .and_then(|items| items.last())
        .and_then(|item| item["content"].as_str())
        .unwrap_or_default();
    assert!(tail.contains("The user updated the todo list"), "{tail}");
    assert!(tail.contains("[pending] idle change"), "{tail}");
    gateway.respond(final_answer("ok"))?;
    finish(proc)?;

    let forked = rpc_request(
        &layout.state,
        "session/fork",
        json!({"session_id": session, "workspace": layout.workspace}),
    )?;
    let fork_id = forked["session_id"].as_str().ok_or("fork has no id")?;
    let copied = payloads(&layout.state, fork_id, "todo_updated")?;
    assert_eq!(copied.last().unwrap()["items"][0]["text"], "idle change");
    drop(daemon);
    Ok(())
}

#[test]
fn plan_mode_blocks_writes_and_approved_proposal_switches_to_build() -> Result<()> {
    let layout = Layout::outside_tmp()?;
    let mut gateway = Gateway::start()?;
    let daemon = Daemon::start(&layout.home, &layout.workspace, &layout.state)?;
    let session = settle(&layout, &mut gateway, "prepare")?;
    let applied = rpc_request(
        &layout.state,
        "control/apply",
        json!({
            "session_id": session,
            "control": {"set_mode": "plan"},
            "workspace": layout.workspace,
        }),
    )?;
    assert_eq!(applied["report"], "mode plan", "{applied}");

    // Plan mode adds its rules as a tail note and blocks writes to the workspace.
    let proc = resume(&layout, &gateway.base_url(), &session, "try to write")?;
    let request = gateway.request(Duration::from_secs(10))?;
    let tail = request["input"]
        .as_array()
        .and_then(|items| items.last())
        .and_then(|item| item["content"].as_str())
        .unwrap_or_default();
    assert!(tail.contains("Plan mode is active"), "{tail}");
    assert!(tail.contains("praxis.plan.propose"), "{tail}");
    gateway.respond(python(
        "print('mode', await praxis.mode())\n\
         from pathlib import Path\n\
         Path('blocked.txt').write_text('x')\n\
         print('wrote')",
    ))?;
    let result = gateway.request(Duration::from_secs(10))?;
    let plan_notes = result["input"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| {
            item["content"]
                .as_str()
                .is_some_and(|text| text.contains("Plan mode is active"))
        })
        .count();
    assert_eq!(plan_notes, 1, "PLAN_RULES repeated in {}", result["input"]);
    let output = tool_blob(&result);
    assert!(output.contains("mode plan"), "{output}");
    assert!(
        !layout.workspace.join("blocked.txt").exists(),
        "plan mode wrote a workspace file"
    );
    gateway.respond(final_answer("done"))?;
    finish(proc)?;

    // An approved proposal switches to build in the same turn and lets the next
    // execution write. Drive the turn over RPC: an `exec` client would decline
    // the question itself.
    let started = rpc_request(
        &layout.state,
        "turn/start",
        json!({
            "workspace": layout.workspace,
            "session_id": session,
            "model": "reconnect-test",
            "base_url": gateway.base_url(),
            "turn": {"message": "make a plan"},
        }),
    )?;
    assert_eq!(started["session_id"], session, "{started}");
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(python(
        "import asyncio\nasync def mark():\n    await asyncio.sleep(0.05)\n    await praxis.todo.set(['waiting for plan approval'])\nside = asyncio.create_task(mark())\nprint(await praxis.plan.propose('create approved.txt'))\nawait side",
    ))?;
    let opened = wait_payload(&layout.state, &session, "decision_opened")?;
    wait_payload(&layout.state, &session, "todo_updated")?;
    assert_eq!(opened["kind"], "question", "{opened}");
    let question = &opened["questions"][0];
    let labels: Vec<&str> = question["options"]
        .as_array()
        .ok_or("question has no options")?
        .iter()
        .map(|option| option["label"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(
        labels,
        [
            "批准并执行",
            "压缩上下文后执行",
            "仅带计划执行",
            "继续修改",
            "留在 plan"
        ]
    );
    assert!(
        question["question"]
            .as_str()
            .unwrap_or_default()
            .contains("create approved.txt"),
        "{question}"
    );
    let decision_id = opened["decision_id"].as_str().ok_or("no decision id")?;
    let answered = rpc_request(
        &layout.state,
        "decision/answer",
        json!({
            "session_id": session,
            "decision_id": decision_id,
            "accepted": true,
            "answers": [{"choices": ["批准并执行"]}],
        }),
    )?;
    assert_eq!(answered["resolved"], true, "{answered}");

    let request = gateway.request(Duration::from_secs(10))?;
    let stale_plan = serde_json::to_string(&request["input"])?.contains("Plan mode is active");
    assert!(
        !stale_plan,
        "stale PLAN_RULES after build switch: {}",
        request["input"]
    );
    let output = tool_blob(&request);
    assert!(output.contains("已批准，开始执行"), "{output}");
    gateway.respond(python(
        "from pathlib import Path\n\
         Path('approved.txt').write_text('ok')\n\
         print('wrote approved')",
    ))?;
    let result = gateway.request(Duration::from_secs(10))?;
    let output = tool_blob(&result);
    assert!(output.contains("wrote approved"), "{output}");
    gateway.respond(final_answer("done"))?;
    wait_idle(&layout.state, &session)?;
    assert_eq!(
        fs::read_to_string(layout.workspace.join("approved.txt"))?,
        "ok"
    );
    let modes = payloads(&layout.state, &session, "mode_changed")?;
    assert_eq!(modes.len(), 2, "{modes:?}");
    assert_eq!(modes[0]["mode"], "plan");
    assert_eq!(modes[1]["mode"], "build");
    drop(daemon);
    Ok(())
}

#[test]
fn plan_execution_replaces_planning_context_and_replays_the_approved_text() -> Result<()> {
    let layout = Layout::outside_tmp()?;
    let mut gateway = Gateway::start()?;
    let config = "[[remote]]\nchannel = \"feishu\"\nuser = \"reviewer\"\nallow = [\"decide\"]\n";
    praxis::config::set_project_trust(&layout.state, &layout.workspace.canonicalize()?, true)?;
    let _daemon = Daemon::configured(&layout.home, &layout.workspace, &layout.state, config)?;
    for (choice, permission, reason) in [
        ("压缩上下文后执行", "自动", "plan_execution"),
        ("仅带计划执行", "只读", "plan_fresh"),
        ("继续修改", "完全访问", ""),
    ] {
        let session = settle(&layout, &mut gateway, "before planning")?;
        let control = |control: Value| {
            rpc_request(
                &layout.state,
                "control/apply",
                json!({"session_id":session, "control":control}),
            )
        };
        control(
            json!({"set_permissions":{"sandbox":"workspace-write", "approval":"on-request", "network":false, "writable_roots":["/tmp/planning"]}}),
        )?;
        control(json!({"set_mode":"plan"}))?;
        rpc_request(
            &layout.state,
            "turn/start",
            json!({"workspace":layout.workspace,"session_id":session,"model":"reconnect-test","base_url":gateway.base_url(),"turn":{"message":"investigate"}}),
        )?;
        let timeout = Duration::from_secs(10);
        gateway.request(timeout)?;
        gateway.respond(python("print('investigation-output' * 500)"))?;
        gateway.request(timeout)?;
        let mut calls = python("print(await praxis.plan.propose('approved step 42'))");
        if !reason.is_empty() {
            let mut extra = python("from pathlib import Path\nPath('premature').touch()")[0].take();
            extra["call_id"] = json!("pending");
            calls.as_array_mut().unwrap().push(extra);
        }
        gateway.respond(calls)?;
        let opened = wait_payload(&layout.state, &session, "decision_opened")?;
        assert_eq!(
            opened["questions"][1]["options"][0]["label"],
            "沿用会话权限"
        );
        let answer = json!({"session_id":session, "decision_id": opened["decision_id"], "accepted":true,
            "answers":[{"choices":[choice], "text":"also verify"}, {"choices":[permission]}]});
        if reason == "plan_execution" {
            let mut denied = answer.clone();
            denied["origin"] = json!({"channel":"feishu","user":"reviewer"});
            let err = rpc_failure(&layout.state, "decision/answer", denied)?;
            assert!(err.contains("requires control"), "{err}");
            let mut invalid = answer.clone();
            invalid["answers"][1]["choices"] = json!(["只读", "完全访问"]);
            assert!(rpc_failure(&layout.state, "decision/answer", invalid)?.contains("invalid"));
        }
        rpc_request(&layout.state, "decision/answer", answer)?;
        if reason == "plan_execution" {
            let summary = gateway.request(timeout)?;
            assert_eq!(summary["tool_choice"], "none");
            assert!(tool_blob(&summary).contains("investigation-output"));
            gateway.respond(final_answer("preserved research"))?;
        }
        let next = gateway.request(timeout)?;
        let permissions = payloads(&layout.state, &session, "sandbox_changed")?;
        if reason.is_empty() {
            assert!(next["input"].to_string().contains("Plan mode is active"));
            assert!(tool_blob(&next).contains("also verify"));
            assert_eq!(permissions.len(), 1);
            assert!(payloads(&layout.state, &session, "plan_approved")?.is_empty());
        } else {
            assert_eq!(permissions.len(), 2);
            assert_eq!(permissions[1]["writable_roots"], json!(["/tmp/planning"]));
            assert_eq!(permissions[1]["network"], false);
            assert!(!layout.workspace.join("premature").exists());
            assert_eq!(
                payloads(&layout.state, &session, "context_compact")?[0]["reason"],
                reason
            );
            let check = |request: &Value| {
                let input = request["input"].to_string();
                assert!(!input.contains("investigation-output"));
                assert!(!input.contains("Plan mode is active"));
                assert!(
                    input.contains("approved step 42") && input.contains("also verify"),
                    "{input}"
                );
                assert_eq!(
                    input.contains("preserved research"),
                    reason == "plan_execution"
                );
                if reason == "plan_fresh" {
                    assert!(!input.contains("before planning") && !input.contains("investigate"));
                    assert!(input.contains("read-only and approval is on-request"));
                } else {
                    assert!(input.contains("workspace-write and approval is auto"));
                }
            };
            check(&next);
            gateway.respond(final_answer("executed"))?;
            wait_idle(&layout.state, &session)?;
            let proc = resume(&layout, &gateway.base_url(), &session, "verify again")?;
            check(&gateway.request(timeout)?);
            gateway.respond(final_answer("verified"))?;
            finish(proc)?;
            continue;
        }
        gateway.respond(final_answer("revising"))?;
        wait_idle(&layout.state, &session)?;
    }
    Ok(())
}

#[test]
fn queued_todo_and_mode_survive_cancel_and_redirect() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let daemon = Daemon::start(&layout.home, &layout.workspace, &layout.state)?;
    let session = settle(&layout, &mut gateway, "prepare")?;

    // Turn 1: while waiting on the model, queue todo and mode changes, then cancel.
    let started = rpc_request(
        &layout.state,
        "turn/start",
        json!({
            "workspace": layout.workspace,
            "session_id": session,
            "model": "reconnect-test",
            "base_url": gateway.base_url(),
            "turn": {"message": "will cancel"},
        }),
    )?;
    let turn_id = started["turn_id"].as_str().ok_or("no turn_id")?;
    gateway.request(Duration::from_secs(10))?;

    let applied = rpc_request(
        &layout.state,
        "control/apply",
        json!({
            "session_id": session,
            "control": {"set_todo": ["survive cancel"]},
            "workspace": layout.workspace,
        }),
    )?;
    assert_eq!(applied["report"], "todo 0/1");
    let applied = rpc_request(
        &layout.state,
        "control/apply",
        json!({
            "session_id": session,
            "control": {"set_mode": "plan"},
            "workspace": layout.workspace,
        }),
    )?;
    assert_eq!(applied["report"], "mode plan");

    rpc_request(
        &layout.state,
        "turn/cancel",
        json!({"session_id": session, "turn_id": turn_id}),
    )?;
    gateway.respond(final_answer("cancelled"))?;
    wait_idle(&layout.state, &session)?;

    let todos = payloads(&layout.state, &session, "todo_updated")?;
    assert_eq!(todos.len(), 1, "{todos:?}");
    assert_eq!(todos[0]["items"][0]["text"], "survive cancel");
    let modes = payloads(&layout.state, &session, "mode_changed")?;
    assert_eq!(modes.len(), 1, "{modes:?}");
    assert_eq!(modes[0]["mode"], "plan");

    // Turn 2: queue todo and mode changes while running, then redirect.
    let started = rpc_request(
        &layout.state,
        "turn/start",
        json!({
            "workspace": layout.workspace,
            "session_id": session,
            "model": "reconnect-test",
            "base_url": gateway.base_url(),
            "turn": {"message": "will redirect"},
        }),
    )?;
    let turn_id = started["turn_id"].as_str().ok_or("no turn_id")?;
    gateway.request(Duration::from_secs(10))?;

    rpc_request(
        &layout.state,
        "control/apply",
        json!({
            "session_id": session,
            "control": {"set_todo": ["survive redirect"]},
            "workspace": layout.workspace,
        }),
    )?;
    rpc_request(
        &layout.state,
        "control/apply",
        json!({
            "session_id": session,
            "control": {"set_mode": "build"},
            "workspace": layout.workspace,
        }),
    )?;
    rpc_request(
        &layout.state,
        "inbox/redirect",
        json!({
            "session_id": session,
            "turn_id": turn_id,
            "text": "new direction",
        }),
    )?;
    gateway.respond(final_answer("old"))?;

    let redirected = gateway.request(Duration::from_secs(10))?;
    let input_text = serde_json::to_string(&redirected["input"])?;
    assert!(input_text.contains("survive redirect"), "{input_text}");
    assert!(
        input_text.contains("switched to build mode"),
        "{input_text}"
    );
    gateway.respond(final_answer("redirected"))?;
    wait_idle(&layout.state, &session)?;

    let todos = payloads(&layout.state, &session, "todo_updated")?;
    assert_eq!(todos.len(), 2, "{todos:?}");
    assert_eq!(todos[1]["items"][0]["text"], "survive redirect");
    let modes = payloads(&layout.state, &session, "mode_changed")?;
    assert_eq!(modes.len(), 2, "{modes:?}");
    assert_eq!(modes[1]["mode"], "build");

    drop(daemon);
    Ok(())
}
#[test]
fn session_sandbox_override_changes_execution_and_notes_the_model() -> Result<()> {
    let layout = Layout::outside_tmp()?;
    let mut gateway = Gateway::start()?;
    let daemon = Daemon::start(&layout.home, &layout.workspace, &layout.state)?;
    let session = settle(&layout, &mut gateway, "prepare")?;

    let proc = resume(&layout, &gateway.base_url(), &session, "write a cache file")?;
    gateway.request(Duration::from_secs(10))?;
    let args = json!({"command": "echo cached > \"$HOME/cache.txt\"", "escalate": true});
    gateway.respond(json!([{"type":"function_call", "name":"shell", "call_id":"cache", "arguments":args.to_string()}]))?;
    let result = gateway.request(Duration::from_secs(10))?;
    assert_eq!(
        fs::read_to_string(layout.home.join("cache.txt"))?,
        "cached\n",
        "{}",
        tool_blob(&result)
    );
    gateway.respond(final_answer("cached"))?;
    finish(proc)?;

    let applied = rpc_request(
        &layout.state,
        "control/apply",
        json!({
            "session_id": session,
            "control": {"set_permissions": {"sandbox": "off", "approval": "on-request"}},
            "workspace": layout.workspace,
        }),
    )?;
    assert_eq!(
        applied["report"], "permissions off · on-request",
        "{applied}"
    );

    let proc = resume(&layout, &gateway.base_url(), &session, "write outside")?;
    let request = gateway.request(Duration::from_secs(10))?;
    let tail = request["input"]
        .as_array()
        .and_then(|items| items.last())
        .and_then(|item| item["content"].as_str())
        .unwrap_or_default();
    assert!(
        tail.contains("The session sandbox mode is now off and approval is on-request."),
        "{tail}"
    );
    gateway.respond(python(
        "import os\n\
         from pathlib import Path\n\
         Path(os.environ['HOME'], 'outside.txt').write_text('ok')\n\
         print('wrote outside')",
    ))?;
    let result = gateway.request(Duration::from_secs(10))?;
    let output = tool_blob(&result);
    assert!(output.contains("wrote outside"), "{output}");
    assert_eq!(fs::read_to_string(layout.home.join("outside.txt"))?, "ok");
    gateway.respond(final_answer("done"))?;
    finish(proc)?;

    let applied = rpc_request(
        &layout.state,
        "control/apply",
        json!({
            "session_id": session,
            "control": {"set_permissions": {"sandbox": "read-only", "approval": "never"}},
            "workspace": layout.workspace,
        }),
    )?;
    assert_eq!(
        applied["report"], "permissions read-only · never",
        "{applied}"
    );
    let proc = resume(&layout, &gateway.base_url(), &session, "write inside")?;
    let request = gateway.request(Duration::from_secs(10))?;
    let tail = request["input"]
        .as_array()
        .and_then(|items| items.last())
        .and_then(|item| item["content"].as_str())
        .unwrap_or_default();
    assert!(tail.contains("read-only"), "{tail}");
    gateway.respond(python(
        "from pathlib import Path\n\
         Path('blocked.txt').write_text('x')\n\
         print('wrote inside')",
    ))?;
    let result = gateway.request(Duration::from_secs(10))?;
    let output = tool_blob(&result);
    assert!(!output.contains("wrote inside"), "{output}");
    assert!(!layout.workspace.join("blocked.txt").exists());
    gateway.respond(final_answer("done"))?;
    finish(proc)?;

    let changes = payloads(&layout.state, &session, "sandbox_changed")?;
    assert_eq!(changes.len(), 2, "{changes:?}");
    assert_eq!(changes[0]["mode"], "off");
    assert_eq!(changes[1]["mode"], "read-only");
    drop(daemon);
    Ok(())
}

#[test]
fn remote_origin_and_model_cannot_change_the_sandbox() -> Result<()> {
    let layout = Layout::new()?;
    let workspace = layout.workspace.canonicalize()?;
    let ws = workspace.to_str().ok_or("non UTF-8 workspace")?.to_owned();
    praxis::config::set_project_trust(&layout.state, &workspace, true)?;
    let config = "[model]\nname = \"reconnect-test\"\nbase_url = \"http://127.0.0.1:9\"\n\
         [[remote]]\nchannel = \"feishu\"\nuser = \"ou_s\"\n\
         allow = [\"read\", \"message\", \"control\"]\n\
         [[remote]]\nchannel = \"feishu\"\nuser = \"ou_ro\"\n\
         allow = [\"read\", \"message\"]\n";
    let daemon = Daemon::configured(&layout.home, &layout.workspace, &layout.state, config)?;
    let created: Value = rpc_request(&layout.state, "session/create", json!({"workspace": ws}))?;
    let session = created["session_id"]
        .as_str()
        .ok_or("no session")?
        .to_owned();
    for mode in ["off", "read-only"] {
        let refused = rpc_failure(
            &layout.state,
            "control/apply",
            json!({
                "session_id": session,
                "control": {"set_permissions": {"sandbox": mode, "approval": "on-request"}},
                "workspace": ws,
                "origin": {"channel": "feishu", "user": "ou_ro"},
            }),
        )?;
        assert!(refused.contains("denied"), "{refused}");
    }
    let refused = rpc_failure(
        &layout.state,
        "session/peerControl",
        json!({
            "session_id": session,
            "target": session,
            "control": {"set_permissions": {"sandbox": "off", "approval": "on-request"}},
        }),
    )?;
    assert!(refused.contains("denied"), "{refused}");
    assert!(payloads(&layout.state, &session, "sandbox_changed")?.is_empty());
    for mode in ["off", "read-only"] {
        let applied: Value = rpc_request(
            &layout.state,
            "control/apply",
            json!({
                "session_id": session,
                "control": {"set_permissions": {"sandbox": mode, "approval": "on-request"}},
                "workspace": ws,
                "origin": {"channel": "feishu", "user": "ou_s"},
            }),
        )?;
        assert!(
            applied["report"]
                .as_str()
                .is_some_and(|report| report.contains(mode)),
            "{applied}"
        );
    }
    assert_eq!(
        payloads(&layout.state, &session, "sandbox_changed")?.len(),
        2
    );
    drop(daemon);
    Ok(())
}

#[test]
fn model_can_choose_models_enter_plan_rename_and_reload() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let base = gateway.base_url();
    let config_dir = layout.home.join(".config/praxis");
    fs::create_dir_all(&config_dir)?;
    fs::write(
        config_dir.join("models.json"),
        json!({
            "providers": {
                "local": {
                    "baseUrl": base,
                    "api": "openai-responses",
                    "apiKey": "$PRAXIS_API_KEY",
                    "models": [
                        {
                            "id": "one",
                            "name": "One",
                            "contextWindow": 64000,
                            "maxTokens": 4096,
                            "cost": {"input": 1.0, "cacheRead": 0.1, "output": 2.0}
                        },
                        {
                            "id": "two",
                            "name": "Two",
                            "contextWindow": 128000,
                            "maxTokens": 8192,
                            "cost": {"input": 3.0, "output": 6.0}
                        }
                    ]
                },
                "other": {
                    "baseUrl": base,
                    "api": "openai-responses",
                    "apiKey": "$AGENTS_PRIVATE_B",
                    "models": [{"id": "x", "contextWindow": 1000, "maxTokens": 100}]
                },
                "ghost": {
                    "baseUrl": base,
                    "api": "openai-responses",
                    "apiKey": "$AGENTS_MISSING_CRED",
                    "models": [{"id": "g", "contextWindow": 1000, "maxTokens": 100}]
                }
            }
        })
        .to_string(),
    )?;
    let config = format!(
        "[model]\nname = \"local/one\"\nbase_url = \"{base}\"\napi_key_env = \"PRAXIS_API_KEY\"\n"
    );
    let daemon = Daemon::configured(&layout.home, &layout.workspace, &layout.state, &config)?;
    cli(&layout, &["trust", "allow"])?;
    let proc = exec_with(
        &layout,
        &base,
        None,
        "local/one",
        "manage this session",
        false,
    )?;

    let first = gateway.request(Duration::from_secs(10))?;
    assert_eq!(first["model"], "one", "{first}");
    assert!(has_user(&first, "manage this session"), "{first}");
    gateway.respond(python(
        "models = await praxis.models()\n\
         one = next(m for m in models if m.key == 'local/one')\n\
         two = next(m for m in models if m.key == 'local/two')\n\
         print('MODELS', one.id, one.context_window, one.pricing['input'], one.usable, one.current, two.context_window)\n\
         ghost = next(m for m in models if m.key == 'ghost/g')\n\
         import os\n\
         print('GHOST', ghost.usable, 'PRIVATE', os.environ.get('AGENTS_PRIVATE_B'))\n\
         print('SELF', praxis.self.id)\n\
         print('SWITCH', (await praxis.self.control('set_model', name='local/two'))['report'])\n\
         print('EFFORT', (await praxis.self.control('set_effort', effort='low'))['report'])\n\
         await praxis.name('renamed-by-model')",
    ))?;

    let second = gateway.request(Duration::from_secs(10))?;
    assert_eq!(second["model"], "two", "{second}");
    let second_text = second.to_string();
    assert!(second_text.contains("reasoning"), "{second}");
    let progress = tool_blob(&second);
    assert!(
        progress.contains("MODELS one 64000 1.0 True True 128000"),
        "{progress}"
    );
    assert!(progress.contains("GHOST False PRIVATE None"), "{progress}");
    assert!(progress.contains("SELF "), "{progress}");
    assert!(progress.contains("SWITCH model local/two"), "{progress}");
    assert!(progress.contains("EFFORT effort low"), "{progress}");
    gateway.respond(python(
        "from pathlib import Path\n\
         Path('AGENTS.md').write_text('RELOAD_MARKER\\n')\n\
         report = await praxis.reload()\n\
         print('RELOADED', 'snapshot' in report)\n\
         await praxis.mode.set('plan')\n\
         print('MODE', await praxis.mode())",
    ))?;

    let third = gateway.request(Duration::from_secs(10))?;
    assert_eq!(third["model"], "two", "{third}");
    let instructions = third["instructions"].as_str().unwrap_or_default();
    assert!(instructions.contains("RELOAD_MARKER"), "{instructions}");
    let rules = third["input"]
        .as_array()
        .and_then(|items| items.last())
        .and_then(|item| item["content"].as_str())
        .unwrap_or_default();
    assert!(rules.contains("Plan mode is active"), "{rules}");
    let progress = tool_blob(&third);
    assert!(progress.contains("RELOADED True"), "{progress}");
    assert!(progress.contains("MODE plan"), "{progress}");
    // Project trust persists by project root across edits to skills and project config.
    let skill = layout.workspace.join(".agents/skills/reloaded");
    fs::create_dir_all(&skill)?;
    fs::write(
        skill.join("SKILL.md"),
        "---\nname: reloaded\ndescription: fresh skill\n---\nbody\n",
    )?;
    fs::create_dir_all(layout.workspace.join(".praxis"))?;
    fs::write(
        layout.workspace.join(".praxis/mcp.json"),
        r#"{"mcpServers": {"added": {"command": "/bin/true"}}}"#,
    )?;
    gateway.respond(python(
        r#"await praxis.reload()
print('SKILL', 'reloaded' in [s.name for s in await praxis.skills.list()])
print('MCP', await praxis.mcp.servers())
try:
    await praxis.mode.set('build')
    print('PLAN_LEFT')
except praxis.Denied as error:
    print('PLAN_REFUSED', 'plan.propose' in str(error))"#,
    ))?;

    let fourth = gateway.request(Duration::from_secs(10))?;
    let progress = tool_blob(&fourth);
    assert!(progress.contains("PLAN_REFUSED True"), "{progress}");
    // MCP servers snapshot is fixed per call, while skills reload immediately under persistent trust.
    assert!(progress.contains("MCP []"), "{progress}");
    assert!(progress.contains("SKILL True"), "{progress}");
    gateway.respond(final_answer("done"))?;
    finish(proc)?;

    let session = parent_id(&layout.state)?;
    let shown = rpc_request(
        &layout.state,
        "session/show",
        json!({"session_id": session}),
    )?;
    assert_eq!(shown["name"], "renamed-by-model", "{shown}");
    assert_eq!(shown["model"], "local/two", "{shown}");
    assert_eq!(shown["effort"], "low", "{shown}");
    assert_eq!(shown["mode"], "plan", "{shown}");
    let modes = payloads(&layout.state, &session, "mode_changed")?;
    assert_eq!(modes.last().unwrap()["mode"], "plan", "{modes:?}");
    drop(daemon);
    Ok(())
}

#[test]
fn model_auto_start_waits_for_acceptance_and_revert_uses_undo_decision() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let base = gateway.base_url();
    let daemon = Daemon::start(&layout.home, &layout.workspace, &layout.state)?;
    let first = exec(&layout, &base, false, "create a file")?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(python(
        "from pathlib import Path\nPath('made.txt').write_text('one\\n')",
    ))?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(final_answer("made"))?;
    finish(first)?;
    let session = parent_id(&layout.state)?;
    assert_eq!(
        fs::read_to_string(layout.workspace.join("made.txt"))?,
        "one\n"
    );

    let (_sock, started) = Sock::start_turn(
        &layout.state,
        &session,
        json!({
            "workspace": layout.workspace,
            "model": "reconnect-test",
            "base_url": base,
            "session_id": session,
            "turn": {"message": "guard the auto start"},
        }),
    )?;
    assert!(started["turn_id"].is_string(), "{started}");
    let request = gateway.request(Duration::from_secs(10))?;
    assert!(has_user(&request, "guard the auto start"), "{request}");
    gateway.respond(python(
        r#"try:
    await praxis.auto.start('ship it', turns=2)
    print('AUTO1 unexpected')
except praxis.Declined:
    print('AUTO1 declined')
print('AUTO2', await praxis.auto.start('ship it', turns=2, check='true'))
print('REVERT', await praxis.revert())
print('STOP', await praxis.auto.stop())"#,
    ))?;

    let mut decision = wait_payload(&layout.state, &session, "decision_opened")?;
    assert_eq!(decision["kind"], "auto", "{decision}");
    assert!(
        decision["summary"]
            .as_str()
            .unwrap_or_default()
            .contains("ship it"),
        "{decision}"
    );
    let answer = |decision: &Value, accepted: bool| {
        rpc_request(
            &layout.state,
            "decision/answer",
            json!({
                "session_id": session,
                "decision_id": decision["decision_id"],
                "accepted": accepted,
            }),
        )
    };
    answer(&decision, false)?;
    // Wait until the next decision is open (the rejected decision also stays in history).
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let opened = payloads(&layout.state, &session, "decision_opened")?;
        if opened.len() >= 2 {
            decision = opened[1].clone();
            break;
        }
        if Instant::now() >= deadline {
            return Err("second auto decision never opened".into());
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(decision["kind"], "auto", "{decision}");
    answer(&decision, true)?;
    loop {
        let opened = payloads(&layout.state, &session, "decision_opened")?;
        if opened.len() >= 3 {
            decision = opened[2].clone();
            break;
        }
        if Instant::now() >= deadline {
            return Err("undo decision never opened".into());
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(decision["kind"], "undo", "{decision}");
    assert_eq!(decision["paths"], json!(["made.txt"]), "{decision}");
    answer(&decision, true)?;

    let parent = gateway.request(Duration::from_secs(10))?;
    let progress = tool_blob(&parent);
    assert!(progress.contains("AUTO1 declined"), "{progress}");
    assert!(progress.contains("AUTO2 auto 0/2"), "{progress}");
    assert!(progress.contains("REVERT undid"), "{progress}");
    assert!(progress.contains("STOP auto stopped"), "{progress}");
    gateway.respond(final_answer("done"))?;
    wait_idle(&layout.state, &session)?;
    assert!(!layout.workspace.join("made.txt").exists());
    let opened = payloads(&layout.state, &session, "decision_opened")?;
    assert_eq!(opened[0]["kind"], "auto");
    assert_eq!(opened[1]["kind"], "auto");
    assert_eq!(opened[2]["kind"], "undo");
    assert_eq!(payloads(&layout.state, &session, "auto_started")?.len(), 1);
    assert_eq!(payloads(&layout.state, &session, "auto_stopped")?.len(), 1);
    drop(daemon);
    Ok(())
}

#[test]
fn model_can_fork_with_context_and_queue_refine_and_distill() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let base = gateway.base_url();
    let config = format!("[model]\nname = \"reconnect-test\"\nbase_url = \"{base}\"\n");
    let daemon = Daemon::configured(&layout.home, &layout.workspace, &layout.state, &config)?;
    cli(&layout, &["trust", "allow"])?;
    let parent = settle(&layout, &mut gateway, "remember ALPHA")?;
    let (_sock, started) = Sock::start_turn(
        &layout.state,
        &parent,
        json!({
            "workspace": layout.workspace,
            "model": "reconnect-test",
            "base_url": base,
            "session_id": parent,
            "turn": {"message": "fork and queue"},
        }),
    )?;
    assert!(started["turn_id"].is_string(), "{started}");
    let request = gateway.request(Duration::from_secs(10))?;
    assert!(has_user(&request, "fork and queue"), "{request}");
    gateway.respond(python(&format!(
        "rewound = await praxis.fork(turn_id={}, boundary='before')\n\
         print('REWOUND', rewound.boundary, rewound.draft['content'])\n\
         fork = await praxis.fork('child first', name='model-fork')\n\
         print('FORKNAME', fork.name)\n\
         print('FORKREPLY', await fork.wait())\n\
         print('REFINE', await praxis.refine())\n\
         print('DISTILL', await praxis.distill('save check'))",
        started["turn_id"]
    )))?;

    let child = gateway.request(Duration::from_secs(10))?;
    assert!(has_user(&child, "child first"), "{child}");
    let child_text = child["input"].to_string();
    assert!(child_text.contains("remember ALPHA"), "{child}");
    assert!(child_text.contains("settled"), "{child}");
    assert!(!child_text.contains("fork and queue"), "{child}");
    gateway.respond(function_call("praxis host agent spawn deeper"))?;
    let attempt = gateway.request(Duration::from_secs(10))?;
    assert!(
        tool_blob(&attempt).contains("nested delegation is not allowed"),
        "{attempt}"
    );
    gateway.respond(final_answer("child done"))?;

    let parent_next = gateway.request(Duration::from_secs(10))?;
    let progress = tool_blob(&parent_next);
    assert!(
        progress.contains("REWOUND before fork and queue"),
        "{progress}"
    );
    assert!(progress.contains("FORKNAME model-fork"), "{progress}");
    assert!(progress.contains("FORKREPLY child done"), "{progress}");
    assert!(progress.contains("REFINE queued refine"), "{progress}");
    assert!(progress.contains("DISTILL queued distill"), "{progress}");
    gateway.respond(final_answer("parent done"))?;

    let refine = gateway.request(Duration::from_secs(10))?;
    assert_eq!(refine["tool_choice"], "none", "{refine}");
    assert!(
        refine["input"]
            .to_string()
            .contains("Refine the project memory")
    );
    gateway.respond(final_answer(
        &json!({"files": [{"path": "MEMORY.md", "content": "refined memory\n"}]}).to_string(),
    ))?;
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut refine_decision = None;
    while Instant::now() < deadline {
        let opened = payloads(&layout.state, &parent, "decision_opened")?;
        if let Some(opened) = opened.first() {
            refine_decision = Some(opened.clone());
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    let refine_decision = refine_decision.ok_or("refine decision never opened")?;
    assert_eq!(refine_decision["kind"], "write", "{refine_decision}");
    assert_eq!(
        refine_decision["paths"],
        json!(["MEMORY.md"]),
        "{refine_decision}"
    );
    rpc_request(
        &layout.state,
        "decision/answer",
        json!({
            "session_id": parent,
            "decision_id": refine_decision["decision_id"],
            "accepted": true,
        }),
    )?;

    let distill = gateway.request(Duration::from_secs(10))?;
    assert_eq!(distill["tool_choice"], "none", "{distill}");
    let distill_text = distill["input"].to_string();
    assert!(distill_text.contains("Distill reusable work"), "{distill}");
    assert!(distill_text.contains("save check"), "{distill}");
    gateway.respond(final_answer(
        &json!({"files": [{"path": "scripts/check.sh", "content": "#!/bin/sh\necho ok\n"}]})
            .to_string(),
    ))?;
    let mut distill_decision = None;
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let opened = payloads(&layout.state, &parent, "decision_opened")?;
        if opened.len() >= 2 {
            distill_decision = Some(opened[1].clone());
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    let distill_decision = distill_decision.ok_or("distill decision never opened")?;
    assert_eq!(distill_decision["kind"], "write", "{distill_decision}");
    assert_eq!(
        distill_decision["paths"],
        json!(["scripts/check.sh"]),
        "{distill_decision}"
    );
    rpc_request(
        &layout.state,
        "decision/answer",
        json!({
            "session_id": parent,
            "decision_id": distill_decision["decision_id"],
            "accepted": true,
        }),
    )?;
    wait_idle(&layout.state, &parent)?;

    assert_eq!(
        fs::read_to_string(layout.workspace.join(".praxis/memories/MEMORY.md"))?,
        "refined memory\n"
    );
    let script = layout.workspace.join("scripts/check.sh");
    assert_eq!(fs::read_to_string(&script)?, "#!/bin/sh\necho ok\n");
    let db = db(&layout.state)?;
    let fork_id: String = db.query_row(
        "SELECT id FROM sessions WHERE name='model-fork'",
        [],
        |row| row.get(0),
    )?;
    let fork_parent: Option<String> = db.query_row(
        "SELECT parent_session FROM sessions WHERE id=?1",
        [&fork_id],
        |row| row.get(0),
    )?;
    assert!(fork_parent.is_none(), "fork is not top-level");
    let fork_messages = payloads(&layout.state, &fork_id, "user_message")?;
    assert!(
        fork_messages
            .iter()
            .any(|item| item["content"] == "remember ALPHA"),
        "{fork_messages:?}"
    );
    assert!(
        fork_messages
            .iter()
            .any(|item| item["content"] == "child first"),
        "{fork_messages:?}"
    );
    let first = fork_messages
        .iter()
        .find(|item| item["content"] == "child first")
        .ok_or("fork prompt missing")?;
    assert_eq!(first["from"], parent, "{first}");
    assert_eq!(first["depth"], 1, "{first}");
    let owned = |child: &str| -> Result<i64> {
        Ok(db.query_row(
            "SELECT COUNT(*) FROM session_forks WHERE child=?1 AND parent=?2",
            [child, &parent],
            |row| row.get(0),
        )?)
    };
    assert_eq!(owned(&fork_id)?, 1, "model fork is controllable");
    let user_fork = rpc_request(&layout.state, "session/fork", json!({"session_id": parent}))?;
    let user_fork = user_fork["session_id"].as_str().ok_or("no fork id")?;
    assert_eq!(owned(user_fork)?, 0, "user fork is not controllable");
    let listed = rpc_request(&layout.state, "agent/list", json!({"session_id": parent}))?;
    let agents = listed["agents"].as_array().ok_or("missing agents")?;
    assert!(
        agents.iter().any(|a| a["session_id"] == fork_id),
        "{listed}"
    );
    assert!(
        !agents.iter().any(|a| a["session_id"] == user_fork),
        "{listed}"
    );
    let kinds: Vec<_> = payloads(&layout.state, &parent, "turn_started")?
        .into_iter()
        .filter_map(|item| item["kind"].as_str().map(str::to_owned))
        .collect();
    assert!(kinds.contains(&"refine".to_owned()), "{kinds:?}");
    assert!(kinds.contains(&"distill".to_owned()), "{kinds:?}");
    drop(daemon);
    Ok(())
}

#[test]
fn a_write_after_revert_in_the_same_program_stays_undoable() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let base = gateway.base_url();
    let daemon = Daemon::start(&layout.home, &layout.workspace, &layout.state)?;
    let first = exec(&layout, &base, false, "create a file")?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(python(
        "from pathlib import Path\nPath('made.txt').write_text('one\\n')",
    ))?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(final_answer("made"))?;
    finish(first)?;
    let session = parent_id(&layout.state)?;
    let revert_turn = |message: &str, code: &str, gateway: &mut Gateway| -> Result<Value> {
        let (_sock, _) = Sock::start_turn(
            &layout.state,
            &session,
            json!({
                "workspace": layout.workspace,
                "model": "reconnect-test",
                "base_url": base,
                "session_id": session,
                "turn": {"message": message},
            }),
        )?;
        gateway.request(Duration::from_secs(10))?;
        gateway.respond(python(code))?;
        let deadline = Instant::now() + Duration::from_secs(10);
        let seen = payloads(&layout.state, &session, "decision_opened")?.len();
        let decision = loop {
            let opened = payloads(&layout.state, &session, "decision_opened")?;
            if opened.len() > seen {
                break opened[seen].clone();
            }
            if Instant::now() >= deadline {
                return Err("undo decision never opened".into());
            }
            thread::sleep(Duration::from_millis(20));
        };
        rpc_request(
            &layout.state,
            "decision/answer",
            json!({
                "session_id": session,
                "decision_id": decision["decision_id"],
                "accepted": true,
            }),
        )?;
        gateway.request(Duration::from_secs(10))?;
        gateway.respond(final_answer("done"))?;
        wait_idle(&layout.state, &session)?;
        Ok(decision)
    };
    revert_turn(
        "revert then rewrite",
        "from pathlib import Path\nawait praxis.revert()\nPath('made.txt').write_text('two\\n')",
        &mut gateway,
    )?;
    assert_eq!(
        fs::read_to_string(layout.workspace.join("made.txt"))?,
        "two\n"
    );
    let decision = revert_turn("revert again", "await praxis.revert()", &mut gateway)?;
    assert_eq!(decision["paths"], json!(["made.txt"]), "{decision}");
    assert!(!layout.workspace.join("made.txt").exists());
    drop(daemon);
    Ok(())
}

#[test]
fn a_child_cannot_fork_without_a_prompt() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let daemon = Daemon::start(&layout.home, &layout.workspace, &layout.state)?;
    let _exec = exec(&layout, &gateway.base_url(), false, "nest fork")?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(function_call(
        "raw=$(praxis host agent spawn 'try to fork')\n\
         id=$(printf '%s\\n' \"$raw\" | python3 -c 'import json,sys; print(json.load(sys.stdin)[\"session_id\"])')\n\
         praxis host agent wait \"$id\"",
    ))?;
    let child = gateway.request(Duration::from_secs(10))?;
    assert_eq!(user_text(&child), "try to fork", "{child}");
    gateway.respond(python(
        "try:\n    await praxis.fork()\n    print('FORKED')\nexcept praxis.Denied as error:\n    print('FORK_DENIED', error)",
    ))?;
    let child = gateway.request(Duration::from_secs(10))?;
    let output = tool_blob(&child);
    assert!(output.contains("FORK_DENIED"), "{output}");
    assert!(output.contains("not allowed"), "{output}");
    gateway.respond(final_answer("child done"))?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(final_answer("parent done"))?;
    drop(daemon);
    Ok(())
}

#[test]
fn running_model_forks_count_toward_max_running() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let daemon = Daemon::configured(
        &layout.home,
        &layout.workspace,
        &layout.state,
        "[agents]\nmax_running = 1\n",
    )?;
    let _exec = exec(&layout, &gateway.base_url(), false, "two forks")?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(python(
        "await praxis.fork('first fork')\ntry:\n    await praxis.fork('second fork')\n    print('SECOND_STARTED')\nexcept Exception as error:\n    print('SECOND_REFUSED', error)",
    ))?;
    // The first fork's request and the parent's next one race.
    let (mut parent_seen, mut fork_seen) = (false, false);
    for _ in 0..2 {
        let request = gateway.request(Duration::from_secs(10))?;
        if has_user(&request, "first fork") {
            fork_seen = true;
            // Keep the slot occupied until the parent attempts the second fork.
            gateway.respond(python_sleep(30))?;
        } else {
            let output = tool_blob(&request);
            assert!(output.contains("SECOND_REFUSED"), "{output}");
            assert!(output.contains("max_running"), "{output}");
            parent_seen = true;
            gateway.respond(final_answer("parent done"))?;
        }
    }
    assert!(parent_seen && fork_seen);
    drop(daemon);
    Ok(())
}

#[test]
fn sending_to_an_idle_model_fork_respects_max_running() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let daemon = Daemon::configured(
        &layout.home,
        &layout.workspace,
        &layout.state,
        "[agents]\nmax_running = 1\n",
    )?;
    let _exec = exec(&layout, &gateway.base_url(), false, "wake idle fork")?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(python(
        "idle = await praxis.fork()\nawait praxis.fork('busy fork')\ntry:\n    await idle.send('wake up')\n    print('WOKEN')\nexcept Exception as error:\n    print('WAKE_REFUSED', error)",
    ))?;
    // The busy fork's first request and the parent's next one race.
    let (mut parent_seen, mut fork_seen) = (false, false);
    for _ in 0..2 {
        let request = gateway.request(Duration::from_secs(10))?;
        if has_user(&request, "busy fork") {
            fork_seen = true;
            gateway.respond(python_sleep(30))?;
        } else {
            let output = tool_blob(&request);
            assert!(
                output.contains("WAKE_REFUSED"),
                "{output} {}",
                user_text(&request)
            );
            assert!(output.contains("max_running"), "{output}");
            parent_seen = true;
            gateway.respond(final_answer("parent done"))?;
        }
    }
    assert!(parent_seen && fork_seen);
    drop(daemon);
    Ok(())
}

#[test]
fn a_child_cannot_fork_with_a_prompt() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let daemon = Daemon::start(&layout.home, &layout.workspace, &layout.state)?;
    let _exec = exec(&layout, &gateway.base_url(), false, "nest fork")?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(function_call(
        "raw=$(praxis host agent spawn 'try to fork')\n\
         id=$(printf '%s\\n' \"$raw\" | python3 -c 'import json,sys; print(json.load(sys.stdin)[\"session_id\"])')\n\
         praxis host agent wait \"$id\"",
    ))?;
    let child = gateway.request(Duration::from_secs(10))?;
    assert_eq!(user_text(&child), "try to fork", "{child}");
    gateway.respond(python(
        "try:\n    await praxis.fork('deeper')\n    print('FORKED')\nexcept praxis.Denied as error:\n    print('FORK_DENIED', error)",
    ))?;
    let child = gateway.request(Duration::from_secs(10))?;
    let output = tool_blob(&child);
    assert!(output.contains("FORK_DENIED"), "{output}");
    assert!(output.contains("not allowed"), "{output}");
    gateway.respond(final_answer("child done"))?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(final_answer("parent done"))?;
    drop(daemon);
    Ok(())
}

#[test]
fn auto_start_checks_the_sandbox_in_effect_after_plan_approval() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let base = gateway.base_url();
    let config = format!(
        "[model]\nname = \"reconnect-test\"\nbase_url = \"{base}\"\n[sandbox]\nmode = \"off\"\n"
    );
    let daemon = Daemon::configured(&layout.home, &layout.workspace, &layout.state, &config)?;
    cli(&layout, &["trust", "allow"])?;
    let session = settle(&layout, &mut gateway, "first")?;
    let (_sock, _started) = Sock::start_turn(
        &layout.state,
        &session,
        json!({
            "workspace": layout.workspace,
            "model": "reconnect-test",
            "base_url": base,
            "session_id": session,
            "turn": {"message": "plan then auto"},
        }),
    )?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(python(
        r#"await praxis.mode.set('plan')
await praxis.goal.set('ship it')"#,
    ))?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(python(
        r#"print(await praxis.plan.propose('go'))
try:
    await praxis.auto.start(turns=2, check='true')
    print('AUTO_STARTED')
except Exception as error:
    print('AUTO_REFUSED', error)"#,
    ))?;
    let opened = wait_payload(&layout.state, &session, "decision_opened")?;
    assert_eq!(opened["kind"], "question", "{opened}");
    rpc_request(
        &layout.state,
        "decision/answer",
        json!({
            "session_id": session,
            "decision_id": opened["decision_id"],
            "accepted": true,
            "answers": [{"choices": ["批准并执行"]}],
        }),
    )?;
    let auto_open = {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(found) = payloads(&layout.state, &session, "decision_opened")?
                .into_iter()
                .find(|p| p["kind"] == "auto")
            {
                break found;
            }
            if Instant::now() >= deadline {
                return Err(
                    format!("timed out waiting for auto decision_opened on {session}").into(),
                );
            }
            thread::sleep(Duration::from_millis(20));
        }
    };
    rpc_request(
        &layout.state,
        "decision/answer",
        json!({
            "session_id": session,
            "decision_id": auto_open["decision_id"],
            "accepted": true,
        }),
    )?;
    let next = gateway.request(Duration::from_secs(10))?;
    let output = tool_blob(&next);
    assert!(output.contains("AUTO_STARTED"), "{output}");
    assert!(!payloads(&layout.state, &session, "auto_started")?.is_empty());
    rpc_request(
        &layout.state,
        "control/apply",
        json!({
            "session_id": session,
            "control": {"stop_auto": {}},
        }),
    )?;
    gateway.respond(final_answer("done"))?;
    wait_idle(&layout.state, &session)?;
    drop(daemon);
    Ok(())
}

#[test]
fn daemon_only_model_commands_are_denied_in_foreground() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let proc = exec(&layout, &gateway.base_url(), true, "foreground commands")?;
    let request = gateway.request(Duration::from_secs(10))?;
    assert!(has_user(&request, "foreground commands"), "{request}");
    gateway.respond(python(
        r#"async def denied(name, coro):
    try:
        await coro
        print(name, 'ALLOWED')
    except praxis.Denied as error:
        print(name, 'daemon' in str(error))
await denied('fork', praxis.fork())
await denied('refine', praxis.refine())
await denied('distill', praxis.distill('check'))
await denied('auto', praxis.auto.start('ship', check='true'))
await denied('revert', praxis.revert())
print('LOCAL', praxis.self is not None, await praxis.mode.set('plan'), await praxis.mode())"#,
    ))?;
    let next = gateway.request(Duration::from_secs(10))?;
    let output = tool_blob(&next);
    for expected in [
        "fork True",
        "refine True",
        "distill True",
        "auto True",
        "revert True",
        "LOCAL True mode plan plan",
    ] {
        assert!(output.contains(expected), "{expected}: {output}");
    }
    gateway.respond(final_answer("done"))?;
    finish(proc)?;
    let mode = payloads(&layout.state, &parent_id(&layout.state)?, "mode_changed")?;
    assert_eq!(mode.last().unwrap()["mode"], "plan", "{mode:?}");
    Ok(())
}

fn sleeping_session(
    layout: &Layout,
    gateway: &mut Gateway,
    before: &str,
    seconds: u32,
) -> Result<(Proc, String)> {
    let proc = exec(layout, &gateway.base_url(), false, "rest a while")?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(python(&format!(
        "{before}print('RESULT', await praxis.sleep({seconds}))\n"
    )))?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while top_ids(&layout.state)?.is_empty()
        || payloads(
            &layout.state,
            &top_ids(&layout.state)?[0],
            "execution_started",
        )?
        .is_empty()
    {
        assert!(Instant::now() < deadline, "the program did not start");
        thread::sleep(Duration::from_millis(20));
    }
    let id = top_ids(&layout.state)?.remove(0);
    thread::sleep(Duration::from_millis(500));
    Ok((proc, id))
}

#[test]
fn sleep_ends_early_when_a_message_arrives() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let daemon = Daemon::start(&layout.home, &layout.workspace, &layout.state)?;
    let (proc, id) = sleeping_session(&layout, &mut gateway, "", 60)?;
    cli(&layout, &["session", &id, "steer", "wake up"])?;
    let followed = gateway.request(Duration::from_secs(10))?;
    let output = tool_blob(&followed);
    assert!(output.contains("'woken': True"), "{output}");
    gateway.respond(final_answer("done"))?;
    finish(proc)?;
    drop(daemon);
    Ok(())
}

#[test]
fn sleep_wakes_at_once_for_a_message_the_model_has_not_seen() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let daemon = Daemon::start(&layout.home, &layout.workspace, &layout.state)?;
    // The steer lands while the program works, before it starts to sleep.
    let (proc, _) = sleeping_session(&layout, &mut gateway, "import time\ntime.sleep(3)\n", 60)?;
    let id = top_ids(&layout.state)?.remove(0);
    cli(&layout, &["session", &id, "steer", "wake up"])?;
    let followed = gateway.request(Duration::from_secs(15))?;
    let output = tool_blob(&followed);
    assert!(output.contains("'woken': True"), "{output}");
    gateway.respond(final_answer("done"))?;
    finish(proc)?;
    drop(daemon);
    Ok(())
}

#[test]
fn sleep_returns_after_the_duration() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let daemon = Daemon::start(&layout.home, &layout.workspace, &layout.state)?;
    let (proc, _) = sleeping_session(&layout, &mut gateway, "", 1)?;
    let followed = gateway.request(Duration::from_secs(10))?;
    let output = tool_blob(&followed);
    assert!(output.contains("'woken': False"), "{output}");
    gateway.respond(final_answer("done"))?;
    finish(proc)?;
    drop(daemon);
    Ok(())
}

#[test]
fn cancelling_the_turn_ends_the_sleep() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let daemon = Daemon::start(&layout.home, &layout.workspace, &layout.state)?;
    let (_proc, id) = sleeping_session(&layout, &mut gateway, "", 60)?;
    cli(&layout, &["session", &id, "cancel"])?;
    wait_payload(&layout.state, &id, "turn_cancelled")?;
    drop(daemon);
    Ok(())
}

#[test]
fn the_auto_prompt_states_the_deadline() -> Result<()> {
    let layout = Layout::new()?;
    let mut gateway = Gateway::start()?;
    let daemon = Daemon::start(&layout.home, &layout.workspace, &layout.state)?;
    let id = settle(&layout, &mut gateway, "idle")?;
    cli(
        &layout,
        &["session", &id, "goal", "--check", "false", "ship it"],
    )?;
    let proc = resume(&layout, &gateway.base_url(), &id, "go on")?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(final_answer("ok"))?;
    finish(proc)?;
    cli(
        &layout,
        &["session", &id, "auto", "--turns", "2", "--time", "1h"],
    )?;
    let request = gateway.request(Duration::from_secs(10))?;
    let prompt = request["input"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item["content"].as_str())
        .find(|content| content.contains("继续推进目标"))
        .unwrap_or_default();
    assert!(prompt.contains("时间预算截止于"), "{request}");
    assert!(prompt.contains("praxis.sleep"), "{request}");
    gateway.respond(final_answer("ok"))?;
    drop(daemon);
    Ok(())
}

#[test]
fn isolated_worktree_details_and_idle_job_guard() -> Result<()> {
    let layout = Layout::new()?;
    git_init(&layout.workspace)?;
    let mut gateway = Gateway::start()?;
    let _daemon = Daemon::start(&layout.home, &layout.workspace, &layout.state)?;
    let _parent = exec(&layout, &gateway.base_url(), false, "compare")?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(python(
        r#"a = await praxis.spawn("first",name="first",worktree=True)
await a.wait()
b = await praxis.spawn("second",name="second",worktree=True)
await b.wait()
x, y = await a.worktree(), await b.worktree()
assert x["branch"]=="praxis/first" and y["branch"]=="praxis/second", (x,y)
assert x["base"]==y["base"] and x["workspace"]!=y["workspace"]
assert x["jobs"][0]["name"]=="holder" and not y["jobs"]
assert x["dirty"] and y["dirty"] and "README" in x["changes"]
print("isolated ok")"#,
    ))?;
    for name in ["first", "second"] {
        let child = gateway.request(Duration::from_secs(10))?;
        assert_eq!(user_text(&child), name, "{}", tool_blob(&child));
        if name == "first" {
            gateway.respond(python(
                "await praxis.jobs.start('sleep 60', name='holder', wake=False)",
            ))?;
            gateway.request(Duration::from_secs(10))?;
        }
        gateway.respond(function_call(&format!("echo {name} > README")))?;
        gateway.request(Duration::from_secs(10))?;
        gateway.respond(final_answer("done"))?;
    }
    let parent = gateway.request(Duration::from_secs(10))?;
    assert!(
        tool_blob(&parent).contains("isolated ok"),
        "{}",
        tool_blob(&parent)
    );
    gateway.respond(final_answer("done"))?;
    for (id, name, _) in children(&layout.state)? {
        wait_idle(&layout.state, &id)?;
        let info = rpc_request(&layout.state, "session/worktree", json!({"session_id":id}))?;
        let path = Path::new(info["workspace"].as_str().unwrap());
        assert_eq!(
            fs::read_to_string(path.join("README"))?.trim(),
            name.as_deref().unwrap()
        );
        if name.as_deref() == Some("first") {
            let busy = rpc_failure(
                &layout.state,
                "session/worktreeRemove",
                json!({"session_id":id,"force":true}),
            )?;
            assert!(
                busy.contains("holder") && busy.contains(info["jobs"][0]["id"].as_str().unwrap()),
                "{busy}"
            );
            assert!(path.is_dir());
        } else {
            git(path, &["commit", "-am", "second"])?;
            let output = cli(&layout, &["session", &id, "worktree", "show"])?;
            let shown: Value = serde_json::from_slice(&output.stdout)?;
            assert_eq!(
                shown["unmerged"],
                json!([git(path, &["rev-parse", "HEAD"])?])
            );
            assert_eq!(shown["dirty"], false);
        }
    }
    assert_eq!(
        fs::read_to_string(layout.workspace.join("README"))?,
        "base\n"
    );
    Ok(())
}
