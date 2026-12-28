mod common;

use jsonrpsee::core::client::Subscription;
use praxis::rpc::{
    client::{RpcClient, RpcClientError, rpc_error_code, rpc_error_message},
    types::{SessionNotification, WatchNotification},
};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::net::{UnixListener, UnixStream},
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    sync::{
        Arc, Barrier,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender, TryRecvError},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

struct TempDir {
    path: PathBuf,
    _dir: tempfile::TempDir,
}

impl TempDir {
    fn new() -> Result<Self> {
        // macOS limits a Unix socket path to 104 bytes. The default temporary
        // directory is longer than that once the state directory is appended.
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
        .env_remove("PRAXIS_HOST")
        .env_remove("PRAXIS_CALL_TOKEN")
        .env("PRAXIS_API_KEY", "reconnect-test-key")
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
        let listener = TcpListener::bind("127.0.0.1:0")?;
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
                        if let Err(error) = stream.set_nonblocking(false) {
                            eprintln!("gateway: {error}");
                            continue;
                        }
                        if let Err(error) = serve(stream, &requests_tx, &responses_rx) {
                            eprintln!("gateway: {error}");
                            // A closed gateway stops listening, so the client's
                            // retry is refused instead of waiting out its backoff.
                            if error.to_string() == "the test dropped the response channel" {
                                break;
                            }
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => {
                        eprintln!("gateway: {error}");
                        break;
                    }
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
    mut stream: TcpStream,
    requests: &Sender<Value>,
    responses: &Receiver<Value>,
) -> Result<()> {
    let request = read_request(&mut stream)?;
    requests
        .send(request)
        .map_err(|_| "the test dropped the request channel")?;
    let Ok(output) = responses.recv() else {
        let _ = stream.write_all(
            b"HTTP/1.1 400 Bad Request\r\nContent-Length: 14\r\nConnection: close\r\n\r\ngateway closed",
        );
        return Err("the test dropped the response channel".into());
    };
    write_sse(&mut stream, &output)
}

fn read_request(stream: &mut TcpStream) -> Result<Value> {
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
    reader.read_exact(&mut body)?;
    Ok(serde_json::from_slice(&body)?)
}

fn write_sse(stream: &mut TcpStream, output: &Value) -> Result<()> {
    let mut body = String::new();
    let text = common::text(output);
    if !text.is_empty() {
        body.push_str(&common::text_delta(&text));
    }
    body.push_str(&common::completed("reconnect-test", output, None));
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    )?;
    stream.flush()?;
    Ok(())
}

fn write_completed(stream: &mut TcpStream, output: &Value) -> Result<()> {
    let body = common::completed("reconnect-test", output, None);
    stream.write_all(body.as_bytes())?;
    stream.flush()?;
    Ok(())
}

enum StreamAction {
    Delta(String),
    Complete(Value),
}

enum StreamEvent {
    HeadersHeld,
    HeadersSent,
    DeltaSent,
    Closed,
    Completed,
}

struct StreamingGateway {
    addr: std::net::SocketAddr,
    actions: Option<Sender<StreamAction>>,
    events: Receiver<StreamEvent>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl StreamingGateway {
    fn start() -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        listener.set_nonblocking(true)?;
        let (actions, action_rx) = mpsc::channel();
        let (event_tx, events) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_in_thread = Arc::clone(&stop);
        let handle = thread::spawn(move || {
            while !stop_in_thread.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        if let Err(error) = stream.set_nonblocking(false) {
                            eprintln!("streaming gateway: {error}");
                            continue;
                        }
                        if let Err(error) =
                            serve_stream(stream, &event_tx, &action_rx, &stop_in_thread)
                            && !stop_in_thread.load(Ordering::Relaxed)
                        {
                            eprintln!("streaming gateway: {error}");
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => {
                        eprintln!("streaming gateway: {error}");
                        break;
                    }
                }
            }
        });
        Ok(Self {
            addr,
            actions: Some(actions),
            events,
            stop,
            handle: Some(handle),
        })
    }

    fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    fn delta(&self, text: &str) -> Result<()> {
        self.actions
            .as_ref()
            .ok_or("streaming gateway closed")?
            .send(StreamAction::Delta(text.to_owned()))?;
        Ok(())
    }

    fn complete(&self, output: Value) -> Result<()> {
        self.actions
            .as_ref()
            .ok_or("streaming gateway closed")?
            .send(StreamAction::Complete(output))?;
        Ok(())
    }

    fn event(&self, stage: &str) -> Result<StreamEvent> {
        self.events
            .recv_timeout(Duration::from_secs(10))
            .map_err(|error| format!("{stage}: {error}").into())
    }
}

impl Drop for StreamingGateway {
    fn drop(&mut self) {
        self.actions.take();
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn serve_stream(
    mut stream: TcpStream,
    events: &Sender<StreamEvent>,
    actions: &Receiver<StreamAction>,
    stop: &AtomicBool,
) -> Result<()> {
    let request = read_request(&mut stream)?;
    if request["tool_choice"] == "none" {
        events.send(StreamEvent::HeadersHeld)?;
        wait_for_close(&mut stream, stop)?;
        events.send(StreamEvent::Closed)?;
        return Ok(());
    }
    let prompt = request["input"]
        .as_array()
        .into_iter()
        .flatten()
        .rev()
        .find(|item| item["role"] == "user")
        .and_then(|item| item["content"].as_str())
        .map(without_meter)
        .unwrap_or_default();
    match prompt {
        "wait for headers" => {
            events.send(StreamEvent::HeadersHeld)?;
            wait_for_close(&mut stream, stop)?;
            events.send(StreamEvent::Closed)?;
        }
        "wait in stream" => {
            write_stream_headers(&mut stream)?;
            events.send(StreamEvent::HeadersSent)?;
            let Some(StreamAction::Delta(delta)) = next_action(actions, stop)? else {
                return Err("waiting stream received the wrong action".into());
            };
            write_delta(&mut stream, &delta)?;
            events.send(StreamEvent::DeltaSent)?;
            wait_for_close(&mut stream, stop)?;
            events.send(StreamEvent::Closed)?;
        }
        "say done" => {
            write_stream_headers(&mut stream)?;
            events.send(StreamEvent::HeadersSent)?;
            let Some(StreamAction::Delta(delta)) = next_action(actions, stop)? else {
                return Err("completing stream received the wrong action".into());
            };
            write_delta(&mut stream, &delta)?;
            events.send(StreamEvent::DeltaSent)?;
            let Some(StreamAction::Complete(output)) = next_action(actions, stop)? else {
                return Err("completing stream received the wrong action".into());
            };
            write_completed(&mut stream, &output)?;
            events.send(StreamEvent::Completed)?;
        }
        other => return Err(format!("unexpected streaming prompt {other:?}").into()),
    }
    Ok(())
}

fn write_stream_headers(stream: &mut TcpStream) -> Result<()> {
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n"
    )?;
    stream.flush()?;
    Ok(())
}

fn write_delta(stream: &mut TcpStream, delta: &str) -> Result<()> {
    write!(stream, "{}", common::text_delta(delta))?;
    stream.flush()?;
    Ok(())
}

fn next_action(
    actions: &Receiver<StreamAction>,
    stop: &AtomicBool,
) -> Result<Option<StreamAction>> {
    loop {
        match actions.recv_timeout(Duration::from_millis(25)) {
            Ok(action) => return Ok(Some(action)),
            Err(mpsc::RecvTimeoutError::Timeout) if !stop.load(Ordering::Relaxed) => {}
            Err(mpsc::RecvTimeoutError::Timeout) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Ok(None);
            }
        }
    }
}

fn wait_for_close(stream: &mut TcpStream, stop: &AtomicBool) -> Result<()> {
    stream.set_read_timeout(Some(Duration::from_millis(25)))?;
    let mut byte = [0];
    loop {
        if stop.load(Ordering::Relaxed) {
            return Err("streaming gateway stopped".into());
        }
        match stream.read(&mut byte) {
            Ok(0) => return Ok(()),
            Ok(_) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::ConnectionReset
                        | std::io::ErrorKind::ConnectionAborted
                        | std::io::ErrorKind::BrokenPipe
                ) =>
            {
                return Ok(());
            }
            Err(error) => return Err(error.into()),
        }
    }
}

struct Daemon {
    child: Child,
}

impl Daemon {
    fn start(home: &Path, workspace: &Path, state: &Path) -> Result<Self> {
        Self::spawn(home, workspace, state, Stdio::inherit())
    }

    /// Start a daemon that reads this user configuration, keeping what it
    /// prints on standard error in `state/test-daemon.stderr`.
    fn configured(home: &Path, workspace: &Path, state: &Path, config: &str) -> Result<Self> {
        let dir = home.join(".config/praxis");
        fs::create_dir_all(&dir)?;
        fs::write(dir.join("config.toml"), config)?;
        Self::spawn(
            home,
            workspace,
            state,
            Stdio::from(fs::File::create(state.join("test-daemon.stderr"))?),
        )
    }

    fn spawn(home: &Path, workspace: &Path, state: &Path, stderr: Stdio) -> Result<Self> {
        let child = command(home)
            .arg("--workspace")
            .arg(workspace)
            .arg("--state-dir")
            .arg(state)
            .arg("daemon")
            .arg("run")
            .stdout(Stdio::inherit())
            .stderr(stderr)
            .spawn()?;
        let daemon = Self { child };
        wait_for_socket(state, Duration::from_secs(10))?;
        Ok(daemon)
    }

    fn stop(&mut self) -> Result<()> {
        self.child.kill()?;
        self.child.wait()?;
        Ok(())
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn wait_for_socket(state: &Path, timeout: Duration) -> Result<()> {
    let path = praxis::daemon::socket_path(state);
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if UnixStream::connect(&path).is_ok() {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(20));
    }
    Err(format!("no daemon is listening on {}", path.display()).into())
}

fn run_client(home: &Path, workspace: &Path, state: &Path, base_url: &str) -> Result<Child> {
    run_client_prompt(home, workspace, state, base_url, "say done")
}

fn run_client_prompt(
    home: &Path,
    workspace: &Path,
    state: &Path,
    base_url: &str,
    prompt: &str,
) -> Result<Child> {
    run_client_prompt_session(home, workspace, state, base_url, None, prompt)
}

fn run_client_prompt_session(
    home: &Path,
    workspace: &Path,
    state: &Path,
    base_url: &str,
    session: Option<&str>,
    prompt: &str,
) -> Result<Child> {
    let mut command = command(home);
    command
        .arg("--workspace")
        .arg(workspace)
        .arg("--state-dir")
        .arg(state)
        .args(["exec", "--model", "reconnect-test", "--base-url"])
        .arg(base_url);
    if let Some(session) = session {
        command.arg("--session").arg(session);
    }
    Ok(command
        .arg(prompt)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?)
}

fn session_command(
    home: &Path,
    workspace: &Path,
    state: &Path,
    session: &str,
    action: &str,
) -> Result<Child> {
    let mut child = command(home);
    child
        .arg("--workspace")
        .arg(workspace)
        .arg("--state-dir")
        .arg(state);
    Ok(child
        .args(["session", session, action])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?)
}

fn session_and_turn(mut child: Child) -> Result<(String, String)> {
    let stderr = child.stderr.take().ok_or("run client has no stderr")?;
    let (tx, rx) = mpsc::channel();
    let reader = thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(|line| line.ok()) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let mut lines = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut session = None;
    let mut turn = None;
    loop {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(
                format!("run client printed no turn; stderr:\n{}", lines.join("\n")).into(),
            );
        }
        let line = match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(line) => line,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "run client exited before the turn; stderr:\n{}",
                    lines.join("\n")
                )
                .into());
            }
        };
        if let Some(id) = line.strip_prefix("session ") {
            session = Some(id.to_owned());
        }
        if let Some(id) = line.strip_prefix("turn ") {
            turn = Some(id.to_owned());
        }
        if session.is_some() && turn.is_some() {
            let _ = child.kill();
            let _ = child.wait();
            let _ = reader.join();
            return Ok((session.unwrap_or_default(), turn.unwrap_or_default()));
        }
        lines.push(line);
    }
}

fn attach(home: &Path, workspace: &Path, state: &Path, session: &str, after: i64) -> Result<Child> {
    Ok(command(home)
        .arg("--workspace")
        .arg(workspace)
        .arg("--state-dir")
        .arg(state)
        .args(["session"])
        .arg(session)
        .args(["attach", "--after"])
        .arg(after.to_string())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?)
}

fn first_attach_events(
    mut child: Child,
    gateway: &Gateway,
    final_output: Value,
    expected_before: usize,
) -> Result<Vec<String>> {
    let stdout = child.stdout.take().ok_or("attach has no stdout")?;
    let stderr = child.stderr.take();
    let (tx, rx) = mpsc::channel();
    let reader = thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(|line| line.ok()) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let mut lines = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    while lines.len() < expected_before {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!(
                "attach printed {} of {expected_before} backfill events",
                lines.len()
            )
            .into());
        }
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(line) => lines.push(line),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "attach exited before the backfill; lines:\n{}",
                    lines.join("\n")
                )
                .into());
            }
        }
    }
    gateway.respond(final_output)?;
    loop {
        match rx.recv_timeout(Duration::from_secs(10)) {
            Ok(line) => lines.push(line),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("attach did not finish after the turn".into());
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    let status = child.wait()?;
    let _ = reader.join();
    let stderr = match stderr {
        Some(mut stream) => read_all(&mut stream)?,
        None => Vec::new(),
    };
    if !status.success() {
        return Err(format!(
            "attach exited with {status}; stderr:\n{}",
            String::from_utf8_lossy(&stderr)
        )
        .into());
    }
    Ok(lines)
}

fn run_with_timeout(mut child: Child, timeout: Duration) -> Result<Output> {
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let stdout_reader = stdout.map(|mut stream| thread::spawn(move || read_all(&mut stream)));
    let stderr_reader = stderr.map(|mut stream| thread::spawn(move || read_all(&mut stream)));
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            let stdout = join_reader(stdout_reader)?;
            let stderr = join_reader(stderr_reader)?;
            return Ok(Output {
                status,
                stdout,
                stderr,
            });
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            let stdout = join_reader(stdout_reader)?;
            let stderr = join_reader(stderr_reader)?;
            return Err(format!(
                "process timed out after {timeout:?}; stdout:\n{}\nstderr:\n{}",
                String::from_utf8_lossy(&stdout),
                String::from_utf8_lossy(&stderr)
            )
            .into());
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn join_reader(reader: Option<thread::JoinHandle<std::io::Result<Vec<u8>>>>) -> Result<Vec<u8>> {
    match reader {
        Some(reader) => Ok(reader.join().map_err(|_| "reader thread panicked")??),
        None => Ok(Vec::new()),
    }
}

fn read_all(stream: &mut impl Read) -> std::io::Result<Vec<u8>> {
    let mut buffer = Vec::new();
    stream.read_to_end(&mut buffer)?;
    Ok(buffer)
}

fn event_seqs<'a>(lines: impl IntoIterator<Item = &'a str>) -> Result<Vec<i64>> {
    let mut seqs = Vec::new();
    for line in lines {
        if line.trim().is_empty() {
            continue;
        }
        let value: Value = serde_json::from_str(line)?;
        if value["type"] == "response.output_text.delta" {
            continue;
        }
        assert_eq!(value["type"], "event", "unexpected attach line: {line}");
        seqs.push(value["seq"].as_i64().ok_or("event without seq")?);
    }
    Ok(seqs)
}

fn count_events(state: &Path, kind: &str) -> i64 {
    let Ok(db) = Connection::open(state.join("history.db")) else {
        return 0;
    };
    db.query_row("SELECT COUNT(*) FROM events WHERE kind=?1", [kind], |row| {
        row.get(0)
    })
    .unwrap_or(0)
}

fn cancel_turn(
    home: &Path,
    workspace: &Path,
    state: &Path,
    session: &str,
    turn: &str,
) -> Result<Output> {
    Ok(command(home)
        .arg("--workspace")
        .arg(workspace)
        .arg("--state-dir")
        .arg(state)
        .args(["session"])
        .arg(session)
        .args(["cancel", "--turn"])
        .arg(turn)
        .output()?)
}

fn session_events(state: &Path, session: &str) -> Result<Vec<Value>> {
    let db = Connection::open(state.join("history.db"))?;
    let mut statement =
        db.prepare("SELECT seq,turn_id,kind,payload FROM events WHERE session_id=?1 ORDER BY seq")?;
    let rows = statement
        .query_map([session], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    rows.into_iter()
        .map(|(seq, turn, kind, payload)| {
            Ok(json!({
                "seq": seq,
                "turn_id": turn,
                "kind": kind,
                "payload": serde_json::from_str::<Value>(&payload)?,
            }))
        })
        .collect()
}

fn last_seq(state: &Path, session: &str) -> Result<i64> {
    Ok(session_events(state, session)?
        .last()
        .and_then(|event| event["seq"].as_i64())
        .unwrap_or_default())
}

fn wait_for_pid(path: &Path, timeout: Duration) -> Result<i32> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Ok(text) = fs::read_to_string(path)
            && let Ok(pid) = text.trim().parse()
        {
            return Ok(pid);
        }
        thread::sleep(Duration::from_millis(10));
    }
    Err(format!("timed out waiting for a pid in {}", path.display()).into())
}

fn wait_for_event(state: &Path, session: &str, turn: &str, kind: &str) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if session_events(state, session)?
            .iter()
            .any(|event| event["turn_id"] == turn && event["kind"] == kind)
        {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(10));
    }
    Err(format!("timed out waiting for {kind} in turn {turn}").into())
}

fn process_exists(pid: i32) -> bool {
    let result = unsafe { libc::kill(pid, 0) };
    result == 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

fn wait_for_exit(pid: i32, timeout: Duration) -> Result<()> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if !process_exists(pid) {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(10));
    }
    Err(format!("process {pid} was still alive after {timeout:?}").into())
}

struct TestConnection {
    rt: tokio::runtime::Runtime,
    client: RpcClient,
    session_sub: Option<Subscription<SessionNotification>>,
    watch_sub: Option<Subscription<WatchNotification>>,
}

impl TestConnection {
    fn connect(path: &Path) -> Result<Self> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let client = rt.block_on(RpcClient::connect_unix(
            path,
            "reconnect-test",
            env!("CARGO_PKG_VERSION"),
            None,
        ))?;
        Ok(Self {
            rt,
            client,
            session_sub: None,
            watch_sub: None,
        })
    }

    fn request(&self, method: &str, params: Value) -> Result<Value> {
        Ok(self.rt.block_on(self.client.request(method, params))?)
    }

    fn request_raw(
        &self,
        method: &str,
        params: Value,
    ) -> std::result::Result<Value, RpcClientError> {
        self.rt.block_on(self.client.request(method, params))
    }

    fn subscribe_session(&mut self, session_id: &str, after: i64) -> Result<()> {
        let sub = self
            .rt
            .block_on(self.client.subscribe_session(session_id, after))?;
        self.session_sub = Some(sub);
        Ok(())
    }

    fn subscribe_watch(&mut self, after: Option<i64>, workspace: Option<&str>) -> Result<()> {
        let sub = self.rt.block_on(
            self.client
                .subscribe_watch(after, workspace.map(str::to_owned)),
        )?;
        self.watch_sub = Some(sub);
        Ok(())
    }

    fn read(&mut self) -> Result<Value> {
        if let Some(sub) = self.session_sub.as_mut() {
            let notif = self.rt.block_on(async {
                tokio::time::timeout(Duration::from_secs(10), sub.next())
                    .await
                    .map_err(|_| "timed out reading session notification")?
                    .ok_or("subscription closed")?
                    .map_err(|e| e.to_string())
            })?;
            return Ok(serde_json::to_value(notif)?);
        }
        if let Some(sub) = self.watch_sub.as_mut() {
            let notif = self.rt.block_on(async {
                tokio::time::timeout(Duration::from_secs(10), sub.next())
                    .await
                    .map_err(|_| "timed out reading watch notification")?
                    .ok_or("watch closed")?
                    .map_err(|e| e.to_string())
            })?;
            return Ok(serde_json::to_value(notif)?);
        }
        Err("no active subscription".into())
    }

    /// Read until the session asks for a decision, and return its payload.
    fn decision(&mut self) -> Result<Value> {
        Ok(self.event("decision_opened")?["payload"].clone())
    }

    /// Read until an event of this kind arrives, and return its frame.
    fn event(&mut self, kind: &str) -> Result<Value> {
        loop {
            let frame = self.read()?;
            if frame["type"] == "event" && frame["kind"] == kind {
                return Ok(frame);
            }
        }
    }

    /// Read until a terminal event ends `turn_id` (when specified) or any turn finishes.
    fn finish_turn(&mut self, turn_id: Option<&str>) -> Result<Value> {
        loop {
            let frame = self.read()?;
            if frame["type"] == "event"
                && turn_id.is_none_or(|t| frame["turn_id"] == t)
                && matches!(
                    frame["kind"].as_str(),
                    Some("turn_finished" | "turn_failed" | "turn_cancelled")
                )
            {
                return Ok(frame);
            }
        }
    }
}

fn rpc_request(state: &Path, method: &str, params: Value) -> Result<Value> {
    TestConnection::connect(&praxis::daemon::socket_path(state))?.request(method, params)
}

fn rpc_request_raw(
    state: &Path,
    method: &str,
    params: Value,
) -> Result<std::result::Result<Value, RpcClientError>> {
    Ok(TestConnection::connect(&praxis::daemon::socket_path(state))?.request_raw(method, params))
}

/// The turn has been answered, but the session is only free again once the
/// daemon has closed it. A run submitted before that is refused as busy.
fn wait_until_idle(state: &Path, session: &str) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let mut conn = TestConnection::connect(&praxis::daemon::socket_path(state))?;
        conn.subscribe_session(session, last_seq(state, session)?)?;
        let state_frame = conn.read()?;
        if state_frame["type"] == "state" && state_frame["busy"] == false {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(20));
    }
    Err(format!("session {session} stayed busy").into())
}

fn function_call(command: &str) -> Value {
    json!([{
        "type": "function_call",
        "name": "shell",
        "call_id": "c1",
        "arguments": json!({"command": command}).to_string()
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

fn assert_meter_status(request: &Value) {
    let last = request["input"].as_array().unwrap().last().unwrap();
    let content = last["content"]
        .as_str()
        .or_else(|| last["output"].as_str())
        .unwrap();
    assert!(content.contains("\n\n[Praxis meter"), "{content}");
}

#[test]
fn exec_foreground_stays_in_process() -> Result<()> {
    let root = TempDir::new()?;
    let home = root.path.join("home");
    let workspace = root.path.join("work");
    let state = root.path.join("state");
    fs::create_dir_all(&home)?;
    fs::create_dir_all(&workspace)?;
    fs::create_dir_all(&state)?;

    let mut gateway = Gateway::start()?;
    let child = command(&home)
        .arg("--workspace")
        .arg(&workspace)
        .arg("--state-dir")
        .arg(&state)
        .args([
            "exec",
            "--foreground",
            "--model",
            "reconnect-test",
            "--base-url",
        ])
        .arg(gateway.base_url())
        .arg("/models")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    let request = gateway.request(Duration::from_secs(10))?;
    assert_eq!(request["model"], "reconnect-test");
    assert_eq!(
        without_meter(request["input"][0]["content"].as_str().unwrap()),
        "/models"
    );
    assert_meter_status(&request);
    gateway.respond(function_call("echo run >> marker"))?;
    let request = gateway.request(Duration::from_secs(10))?;
    assert_eq!(request["input"].as_array().map(Vec::len), Some(3));
    assert_eq!(
        without_meter(request["input"][0]["content"].as_str().unwrap()),
        "/models"
    );
    assert_meter_status(&request);
    gateway.respond(final_answer("done"))?;

    let output = run_with_timeout(child, Duration::from_secs(10))?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "done");
    assert_eq!(
        fs::read_to_string(workspace.join("marker"))?
            .matches("run")
            .count(),
        1
    );
    Ok(())
}

#[test]
fn reconnect_attach_twice_runs_once() -> Result<()> {
    let root = TempDir::new()?;
    let home = root.path.join("home");
    let workspace = root.path.join("work");
    let state = root.path.join("state");
    fs::create_dir_all(&home)?;
    fs::create_dir_all(&workspace)?;
    fs::create_dir_all(&state)?;

    let mut gateway = Gateway::start()?;
    let mut daemon = Daemon::start(&home, &workspace, &state)?;

    let missing = run_client_prompt_session(
        &home,
        &workspace,
        &state,
        &gateway.base_url(),
        Some("NONEXISTENT"),
        "hi",
    )?;
    let missing = run_with_timeout(missing, Duration::from_secs(10))?;
    assert!(!missing.status.success());
    assert!(
        String::from_utf8_lossy(&missing.stderr).contains("unknown session NONEXISTENT"),
        "{}",
        String::from_utf8_lossy(&missing.stderr)
    );

    let run = run_client_prompt(&home, &workspace, &state, &gateway.base_url(), "/models")?;
    let (session, _) = session_and_turn(run)?;
    let request = gateway.request(Duration::from_secs(10))?;
    assert_eq!(request["model"], "reconnect-test");
    assert_eq!(
        without_meter(request["input"][0]["content"].as_str().unwrap()),
        "/models"
    );
    assert_meter_status(&request);
    let control = |action: &str| {
        command(&home)
            .arg("--state-dir")
            .arg(&state)
            .args(["daemon", action])
            .output()
    };
    let active = command(&home)
        .arg("--state-dir")
        .arg(&state)
        .args(["sessions", "--all", "--json"])
        .output()?;
    assert!(String::from_utf8_lossy(&active.stdout).contains(&session));
    let refused = control("restart")?;
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains(&session));
    gateway.respond(function_call("echo run >> marker"))?;

    let request = gateway.request(Duration::from_secs(10))?;
    assert_eq!(request["input"].as_array().map(Vec::len), Some(3));
    assert_eq!(
        without_meter(request["input"][0]["content"].as_str().unwrap()),
        "/models"
    );
    assert_meter_status(&request);

    let first = attach(&home, &workspace, &state, &session, 0)?;
    let lines = first_attach_events(first, &gateway, final_answer("done"), 6)?;
    let seqs = event_seqs(lines.iter().map(String::as_str))?;
    // The last one is `workspace_changed`: the turn wrote `marker`.
    assert_eq!(seqs, (1..=10).collect::<Vec<_>>());
    let marker = fs::read_to_string(workspace.join("marker"))?;
    assert_eq!(marker.matches("run").count(), 1);

    let second = attach(&home, &workspace, &state, &session, 10)?;
    let output = run_with_timeout(second, Duration::from_secs(10))?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stdout.is_empty(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );

    daemon.stop()?;
    drop(daemon);
    let mut daemon = Daemon::start(&home, &workspace, &state)?;
    let third = attach(&home, &workspace, &state, &session, 0)?;
    let output = run_with_timeout(third, Duration::from_secs(10))?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let seqs = event_seqs(std::str::from_utf8(&output.stdout)?.lines())?;
    assert_eq!(seqs, (1..=10).collect::<Vec<_>>());
    assert_eq!(marker.matches("run").count(), 1);
    assert!(matches!(
        gateway.requests.try_recv(),
        Err(TryRecvError::Empty)
    ));
    assert_eq!(count_events(&state, "execution_started"), 1);
    daemon.stop()?;
    Ok(())
}

#[test]
fn persistent_interpreters_across_daemon_turns() -> Result<()> {
    let root = TempDir::new()?;
    let home = root.path.join("home");
    let workspace = root.path.join("work");
    let state = root.path.join("state");
    fs::create_dir_all(&home)?;
    fs::create_dir_all(&workspace)?;
    fs::create_dir_all(&state)?;

    let mut gateway = Gateway::start()?;
    let mut daemon = Daemon::start(&home, &workspace, &state)?;

    let run = run_client(&home, &workspace, &state, &gateway.base_url())?;
    let (session, turn) = session_and_turn(run)?;
    let timeout = Duration::from_secs(10);
    gateway.request(timeout)?;
    for (args, expected) in [
        (
            json!({"command":"mkdir nested; cd nested; value=40; add() { echo $((value+2)); }"}),
            "",
        ),
        (
            json!({"code":"import os, asyncio, subprocess\nn=41\nprint(os.path.basename(os.getcwd()))"}),
            "work",
        ),
    ] {
        let mut call = function_call("");
        call[0]["name"] = json!(if args.get("code").is_some() {
            "python"
        } else {
            "shell"
        });
        call[0]["arguments"] = json!(args.to_string());
        gateway.respond(call)?;
        let request = gateway.request(timeout)?;
        let result: Value = serde_json::from_str(without_meter(
            request["input"].as_array().unwrap().last().unwrap()["output"]
                .as_str()
                .unwrap(),
        ))?;
        assert_eq!(result["output"].as_str().unwrap().trim(), expected);
    }
    gateway.respond(final_answer("saved"))?;
    wait_for_event(&state, &session, &turn, "turn_finished")?;
    let next = run_client_prompt_session(
        &home,
        &workspace,
        &state,
        &gateway.base_url(),
        Some(&session),
        "reuse",
    )?;
    gateway.request(timeout)?;
    gateway.respond(function_call(
        "add; basename \"$PWD\"; praxis host session context >/dev/null",
    ))?;
    let request = gateway.request(timeout)?;
    let result: Value = serde_json::from_str(without_meter(
        request["input"].as_array().unwrap().last().unwrap()["output"]
            .as_str()
            .unwrap(),
    ))?;
    assert_eq!(result["output"], "42\nnested\n");
    assert_eq!(result["exitCode"], 0);
    let mut call = function_call("");
    call[0]["name"] = json!("python");
    call[0]["arguments"]=json!({"code":"await asyncio.sleep(0)\nprint(n+1)\nsubprocess.check_output(['praxis','host','session','context'], pass_fds=[99])"}).to_string().into();
    gateway.respond(call)?;
    let request = gateway.request(timeout)?;
    let result: Value = serde_json::from_str(without_meter(
        request["input"].as_array().unwrap().last().unwrap()["output"]
            .as_str()
            .unwrap(),
    ))?;
    assert_eq!(result["output"], "42\n");
    gateway.respond(final_answer("ok"))?;
    assert!(run_with_timeout(next, timeout)?.status.success());
    daemon.stop()
}

#[test]
fn context_is_local_and_compact_uses_a_model_handoff() -> Result<()> {
    let root = TempDir::new()?;
    let home = root.path.join("home");
    let workspace = root.path.join("work");
    let state = root.path.join("state");
    fs::create_dir_all(&home)?;
    fs::create_dir_all(&workspace)?;
    fs::create_dir_all(&state)?;

    let mut gateway = Gateway::start()?;
    let mut daemon = Daemon::start(&home, &workspace, &state)?;

    let constraint = "Preserve data.txt throughout this task.";
    let run = run_client_prompt(&home, &workspace, &state, &gateway.base_url(), constraint)?;
    let (session, _) = session_and_turn(run)?;
    let request = gateway.request(Duration::from_secs(10))?;
    assert_eq!(request["model"], "reconnect-test");
    gateway.respond(function_call("printf 0123456789 > data.txt"))?;
    let request = gateway.request(Duration::from_secs(10))?;
    assert_eq!(request["input"].as_array().map(Vec::len), Some(3));
    assert_meter_status(&request);
    gateway.respond(final_answer(&"done ".repeat(400)))?;
    wait_until_idle(&state, &session)?;

    let second = run_client_prompt_session(
        &home,
        &workspace,
        &state,
        &gateway.base_url(),
        Some(&session),
        "second turn",
    )?;
    let request = gateway.request(Duration::from_secs(10))?;
    assert_eq!(request["tool_choice"], "auto");
    assert_meter_status(&request);
    gateway.respond(final_answer("second done"))?;
    let output = run_with_timeout(second, Duration::from_secs(10))?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let context = session_command(&home, &workspace, &state, &session, "context")?;
    let output = run_with_timeout(context, Duration::from_secs(10))?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let context_text = String::from_utf8_lossy(&output.stdout);
    assert!(context_text.contains("context ~"), "{context_text}");
    assert!(
        context_text.contains("source compacted through seq none"),
        "{context_text}"
    );
    assert!(matches!(
        gateway.requests.try_recv(),
        Err(TryRecvError::Empty)
    ));

    let compact = session_command(&home, &workspace, &state, &session, "compact")?;
    let request = gateway.request(Duration::from_secs(10))?;
    assert_eq!(request["tool_choice"], "none");
    let mut listener = TestConnection::connect(&praxis::daemon::socket_path(&state))?;
    listener.subscribe_session(&session, last_seq(&state, &session)?)?;
    let frame = listener.read()?;
    assert_eq!(frame["type"], "state");
    assert_eq!(frame["busy"], true);
    assert!(frame["turn_id"].is_string());
    for action in ["context", "usage", "fork"] {
        let query = session_command(&home, &workspace, &state, &session, action)?;
        let output = run_with_timeout(query, Duration::from_secs(10))?;
        assert!(
            output.status.success(),
            "{action}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    assert_eq!(request["tools"][0]["name"], "shell");
    assert!(
        request
            .to_string()
            .contains("previous summary, new conversation")
    );
    let stopped = cancel_turn(
        &home,
        &workspace,
        &state,
        &session,
        frame["turn_id"].as_str().unwrap(),
    )?;
    assert!(stopped.status.success());
    let cancelled = run_with_timeout(compact, Duration::from_secs(3))?;
    assert!(!cancelled.status.success());
    gateway.respond(final_answer("discarded"))?;
    let compact = session_command(&home, &workspace, &state, &session, "compact")?;
    assert_eq!(
        gateway.request(Duration::from_secs(10))?["tool_choice"],
        "none"
    );
    gateway.respond(final_answer(
        "GOAL finish the compact test\nDECISIONS use one model handoff\nNEXT verify",
    ))?;
    let output = run_with_timeout(compact, Duration::from_secs(10))?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let compact_text = String::from_utf8_lossy(&output.stdout);
    assert!(compact_text.contains("context ~"), "{compact_text}");
    assert!(
        compact_text.contains("source compacted through seq"),
        "{compact_text}"
    );
    assert!(!compact_text.contains("through seq none"), "{compact_text}");
    assert!(matches!(
        gateway.requests.try_recv(),
        Err(TryRecvError::Empty)
    ));

    // Queries and removed ops are rejected cleanly by JSON-RPC.
    for method in ["run", "context"] {
        let raw = TestConnection::connect(&praxis::daemon::socket_path(&state))?;
        let err = raw
            .request_raw(method, json!({"session_id": session}))
            .unwrap_err();
        assert!(matches!(err, RpcClientError::Call(_)), "{method}: {err}");
    }

    let events = session_events(&state, &session)?;
    // Two message turns and two compactions, one of them cancelled.
    assert_eq!(
        events
            .iter()
            .filter(|event| event["kind"] == "turn_started")
            .count(),
        4
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event["kind"] == "turn_finished")
            .count(),
        3
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event["kind"] == "user_message")
            .count(),
        2
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event["kind"] == "context_compact")
            .count(),
        1
    );

    drop(listener);
    daemon.stop()?;
    let mut daemon = Daemon::start(&home, &workspace, &state)?;
    let resumed = run_client_prompt_session(
        &home,
        &workspace,
        &state,
        &gateway.base_url(),
        Some(&session),
        "continue",
    )?;
    let request = gateway.request(Duration::from_secs(10))?;
    let input = request["input"].to_string();
    assert!(input.contains("use one model handoff"));
    assert_eq!(input.matches(constraint).count(), 1);
    assert!(!input.contains("printf 0123456789"));
    gateway.respond(final_answer("verified"))?;
    let output = run_with_timeout(resumed, Duration::from_secs(10))?;
    assert!(output.status.success(), "{output:?}");
    daemon.stop()?;
    Ok(())
}

#[test]
fn restart_marks_execution_unknown() -> Result<()> {
    let root = TempDir::new()?;
    let home = root.path.join("home");
    let workspace = root.path.join("work");
    let state = root.path.join("state");
    fs::create_dir_all(&home)?;
    fs::create_dir_all(&workspace)?;
    fs::create_dir_all(&state)?;

    let mut gateway = Gateway::start()?;
    let mut daemon = Daemon::start(&home, &workspace, &state)?;

    let run = run_client(&home, &workspace, &state, &gateway.base_url())?;
    let (session, _) = session_and_turn(run)?;
    let request = gateway.request(Duration::from_secs(10))?;
    assert_eq!(request["model"], "reconnect-test");
    gateway.respond(function_call("echo run >> marker; sleep 2"))?;

    let deadline = Instant::now() + Duration::from_secs(10);
    while !workspace.join("marker").exists() {
        if Instant::now() >= deadline {
            return Err("the execution did not write its marker".into());
        }
        thread::sleep(Duration::from_millis(10));
    }
    daemon.stop()?;
    drop(daemon);

    let mut daemon = Daemon::start(&home, &workspace, &state)?;
    let attach = attach(&home, &workspace, &state, &session, 0)?;
    let output = run_with_timeout(attach, Duration::from_secs(10))?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = std::str::from_utf8(&output.stdout)?;
    let seqs = event_seqs(text.lines())?;
    assert_eq!(seqs, (1..=7).collect::<Vec<_>>());
    let events: Vec<Value> = text
        .lines()
        .map(serde_json::from_str)
        .collect::<std::result::Result<_, _>>()?;
    assert_eq!(
        events
            .iter()
            .filter(|event| event["kind"] == "execution_started")
            .count(),
        1
    );
    let finished = events
        .iter()
        .find(|event| event["kind"] == "execution_finished")
        .ok_or("the restarted daemon did not close the execution")?;
    assert_eq!(finished["payload"]["unknown"], true);
    assert!(
        finished["payload"]["output"]
            .as_str()
            .unwrap_or_default()
            .contains("result unknown")
    );
    assert_eq!(
        fs::read_to_string(workspace.join("marker"))?
            .matches("run")
            .count(),
        1
    );
    assert!(matches!(
        gateway.requests.try_recv(),
        Err(TryRecvError::Empty)
    ));
    assert_eq!(count_events(&state, "execution_started"), 1);
    daemon.stop()?;
    thread::sleep(Duration::from_millis(2300));
    Ok(())
}

#[test]
fn agent_delegate_has_independent_context_and_follows_parent_cancel() -> Result<()> {
    let root = TempDir::new()?;
    let home = root.path.join("home");
    let workspace = root.path.join("work");
    let state = root.path.join("state");
    fs::create_dir_all(&home)?;
    fs::create_dir_all(&workspace)?;
    fs::create_dir_all(&state)?;
    let config = home.join(".config/praxis/config.toml");
    fs::create_dir_all(config.parent().ok_or("config has no parent")?)?;
    let server = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/stdio-mcp.mjs");
    fs::write(&config, "")?;
    fs::write(
        config.with_file_name("mcp.json"),
        serde_json::to_string(&json!({
            "mcpServers": {"echo": {"command": "bun", "args": [server]}}
        }))?,
    )?;
    let trusted = command(&home)
        .arg("--workspace")
        .arg(&workspace)
        .arg("--state-dir")
        .arg(&state)
        .args(["trust", "allow"])
        .output()?;
    assert!(
        trusted.status.success(),
        "{}",
        String::from_utf8_lossy(&trusted.stderr)
    );

    let mut gateway = Gateway::start()?;
    let mut daemon = Daemon::start(&home, &workspace, &state)?;

    let first = run_client_prompt(&home, &workspace, &state, &gateway.base_url(), "delegate")?;
    let (session, first_turn) = session_and_turn(first)?;
    let request = gateway.request(Duration::from_secs(10))?;
    assert_eq!(request["model"], "reconnect-test");
    gateway.respond(function_call(
        "id=$(praxis host agent spawn 'inspect from a child' | python3 -c \"import json,sys; print(json.load(sys.stdin)['session_id'])\")\n\
         praxis host agent wait \"$id\"",
    ))?;

    let request = gateway.request(Duration::from_secs(10))?;
    assert_eq!(request["model"], "reconnect-test");
    assert_eq!(request["input"].as_array().map(Vec::len), Some(1));
    let delegated = without_meter(request["input"][0]["content"].as_str().unwrap());
    assert!(
        delegated.starts_with(&format!(
            r#"<praxis-message source="agent" from="{session}"#
        )),
        "{delegated}"
    );
    assert!(
        delegated.ends_with(r#"depth="1">inspect from a child</praxis-message>"#),
        "{delegated}"
    );
    assert_meter_status(&request);
    gateway.respond(function_call(
        "cwd=$(pwd)\n\
         nested_err=$(praxis host agent spawn 'too deep' 2>&1)\n\
         nested_rc=$?\n\
         mcp=$(praxis host mcp list) || exit $?\n\
         printf 'CWD=%s\\nNESTED_RC=%s\\nNESTED_ERR=%s\\nMCP=%s\\n' \"$cwd\" \"$nested_rc\" \"$nested_err\" \"$mcp\"",
    ))?;

    let request = gateway.request(Duration::from_secs(10))?;
    let child_output = request["input"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|item| item["type"] == "function_call_output")
        .and_then(|item| item["output"].as_str())
        .ok_or("child request has no execution output")?;
    let child_output: Value = serde_json::from_str(without_meter(child_output))?;
    assert_eq!(child_output["exitCode"], 0, "{child_output}");
    let text = child_output["output"]
        .as_str()
        .ok_or("child shell result has no output")?;
    let expected_cwd = format!("CWD={}\n", workspace.canonicalize()?.to_str().unwrap());
    assert!(text.contains(&expected_cwd), "{text}");
    assert!(text.contains("NESTED_RC="), "{text}");
    assert!(!text.contains("NESTED_RC=0\n"), "{text}");
    let nested_err = text
        .split_once("NESTED_ERR=")
        .and_then(|(_, rest)| rest.split_once("\nMCP="))
        .map(|(err, _)| err)
        .unwrap_or_default();
    assert!(!nested_err.trim().is_empty(), "{text}");
    let mcp_section = text
        .split_once("\nMCP=")
        .map(|(_, after)| after)
        .unwrap_or_default();
    assert!(mcp_section.contains("echo"), "{text}");
    gateway.respond(final_answer("child result"))?;

    let request = gateway.request(Duration::from_secs(10))?;
    let parent_output = request["input"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|item| item["type"] == "function_call_output")
        .and_then(|item| item["output"].as_str())
        .ok_or("parent request has no execution output")?;
    let parent_shell: Value = serde_json::from_str(without_meter(parent_output))?;
    assert_eq!(parent_shell["exitCode"], 0, "{parent_shell}");
    let waited: Value = serde_json::from_str(
        parent_shell["output"]
            .as_str()
            .and_then(|text| text.lines().last())
            .ok_or("parent shell result has no output")?,
    )?;
    let delegated = waited["finished"]
        .as_array()
        .and_then(|rows| rows.first())
        .ok_or("agent wait returned no finished child")?;
    assert_eq!(delegated["text"], "child result", "{delegated}");
    assert_eq!(delegated["status"], "finished", "{delegated}");
    assert!(
        delegated["session_id"]
            .as_str()
            .is_some_and(|id| !id.is_empty()),
        "{delegated}"
    );
    assert_meter_status(&request);
    gateway.respond(final_answer("parent result"))?;
    wait_for_event(&state, &session, &first_turn, "turn_finished")?;
    wait_until_idle(&state, &session)?;
    // Successful `agent wait` consumes the automatic reminder, so no duplicate turn starts.
    assert!(matches!(
        gateway.requests.try_recv(),
        Err(TryRecvError::Empty)
    ));
    let parent_events = session_events(&state, &session)?;
    assert_eq!(
        parent_events
            .iter()
            .filter(|ev| ev["kind"] == "turn_started")
            .count(),
        1,
        "{parent_events:?}"
    );
    assert_eq!(
        parent_events
            .iter()
            .filter(|ev| ev["kind"] == "turn_finished")
            .count(),
        1,
        "{parent_events:?}"
    );

    let second = run_client_prompt_session(
        &home,
        &workspace,
        &state,
        &gateway.base_url(),
        None,
        "delegate until cancelled",
    )?;
    let (second_session, second_turn) = session_and_turn(second)?;
    let request = gateway.request(Duration::from_secs(10))?;
    assert_eq!(request["model"], "reconnect-test");
    gateway.respond(function_call(
        "id=$(praxis host agent spawn 'wait in the child' | python3 -c \"import json,sys; print(json.load(sys.stdin)['session_id'])\")\n\
         praxis host agent wait \"$id\"",
    ))?;
    let request = gateway.request(Duration::from_secs(10))?;
    let delegated = without_meter(request["input"][0]["content"].as_str().unwrap());
    assert!(
        delegated.starts_with(&format!(
            r#"<praxis-message source="agent" from="{second_session}"#
        )),
        "{delegated}"
    );
    assert!(
        delegated.ends_with(r#"depth="1">wait in the child</praxis-message>"#),
        "{delegated}"
    );
    assert_meter_status(&request);

    let cancelled = cancel_turn(&home, &workspace, &state, &second_session, &second_turn)?;
    assert!(
        cancelled.status.success(),
        "{}",
        String::from_utf8_lossy(&cancelled.stderr)
    );
    wait_for_event(&state, &second_session, &second_turn, "turn_cancelled")?;
    let child_session: String = Connection::open(state.join("history.db"))?.query_row(
        "SELECT id FROM sessions ORDER BY rowid DESC LIMIT 1",
        [],
        |row| row.get(0),
    )?;
    wait_for_event(&state, &child_session, "t1", "turn_cancelled")?;

    daemon.stop()?;
    Ok(())
}

#[test]
fn agent_delegate_inherits_the_execute_deadline_without_listing_the_child() -> Result<()> {
    let root = TempDir::new()?;
    let home = root.path.join("home");
    let workspace = root.path.join("work");
    let state = root.path.join("state");
    fs::create_dir_all(&home)?;
    fs::create_dir_all(&workspace)?;
    fs::create_dir_all(&state)?;

    let mut gateway = Gateway::start()?;
    let config = home.join(".config/praxis/config.toml");
    fs::create_dir_all(config.parent().ok_or("config has no parent")?)?;
    fs::write(
        &config,
        format!(
            "[model]\nname='reconnect-test'\nbase_url='{}'\n\
             api_key_env='PRAXIS_API_KEY'\n\n[execution]\ntimeout_ms=3000\n",
            gateway.base_url()
        ),
    )?;
    let mut daemon = Daemon::start(&home, &workspace, &state)?;

    let first = run_client_prompt(&home, &workspace, &state, &gateway.base_url(), "delegate")?;
    let (session, _) = session_and_turn(first)?;
    let _request = gateway.request(Duration::from_secs(10))?;
    let started = Instant::now();
    gateway.respond(function_call(
        "sleep 1; id=$(praxis host agent spawn 'sleep in the child' | python3 -c \"import json,sys; print(json.load(sys.stdin)['session_id'])\"); praxis host agent wait \"$id\"",
    ))?;
    let child_request = gateway.request(Duration::from_secs(10))?;
    let delegated = without_meter(child_request["input"][0]["content"].as_str().unwrap());
    assert!(
        delegated.starts_with(&format!(
            r#"<praxis-message source="agent" from="{session}"#
        )),
        "{delegated}"
    );
    assert!(
        delegated.ends_with(r#"depth="1">sleep in the child</praxis-message>"#),
        "{delegated}"
    );
    assert_meter_status(&child_request);
    gateway.respond(function_call("echo $$ > child.pid; exec sleep 30"))?;

    let parent_request = gateway.request(Duration::from_secs(10))?;
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "the parent waited {:?}",
        started.elapsed()
    );
    let timeout = parent_request["input"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|item| item["type"] == "function_call_output")
        .and_then(|item| item["output"].as_str())
        .ok_or("timed-out request has no execution output")?;
    let timeout: Value = serde_json::from_str(without_meter(timeout))?;
    assert_eq!(timeout["timedOut"], true);
    assert!(timeout["elapsedMs"].is_u64());
    assert!(
        timeout["outputId"]
            .as_str()
            .is_some_and(|id| !id.is_empty())
    );
    assert_meter_status(&parent_request);
    gateway.respond(final_answer("deadline handled"))?;

    let attached = attach(&home, &workspace, &state, &session, 0)?;
    let output = run_with_timeout(attached, Duration::from_secs(3))?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let parent_events = session_events(&state, &session)?;
    let finished = parent_events
        .iter()
        .find(|event| event["kind"] == "execution_finished")
        .ok_or("the parent execution did not finish")?;
    assert!(
        finished["payload"].get("error").is_none(),
        "{}",
        finished["payload"]
    );
    let recorded = finished["payload"]["output"]
        .as_str()
        .ok_or("the parent execution has no timeout output")?;
    assert_eq!(serde_json::from_str::<Value>(recorded)?, timeout);
    assert!(
        parent_events
            .iter()
            .any(|event| event["kind"] == "turn_finished")
    );

    let child_session: String = Connection::open(state.join("history.db"))?.query_row(
        "SELECT id FROM sessions WHERE parent_session=?1",
        [&session],
        |row| row.get(0),
    )?;
    wait_for_event(&state, &child_session, "t1", "turn_cancelled")?;
    let child_events = session_events(&state, &child_session)?;
    assert!(
        !child_events
            .iter()
            .any(|event| event["kind"] == "turn_finished")
    );
    let child_pid = fs::read_to_string(workspace.join("child.pid"))?;
    let child_pid: i32 = child_pid.trim().parse()?;
    assert!(
        !Command::new("kill")
            .args(["-0", &child_pid.to_string()])
            .output()?
            .status
            .success()
    );

    let listed = command(&home)
        .arg("--workspace")
        .arg(&workspace)
        .arg("--state-dir")
        .arg(&state)
        .args(["sessions", "--json"])
        .output()?;
    assert!(
        listed.status.success(),
        "{}",
        String::from_utf8_lossy(&listed.stderr)
    );
    let listed: Value = serde_json::from_slice(&listed.stdout)?;
    assert_eq!(listed["sessions"][0]["session_id"], session.as_str());
    assert_eq!(listed["sessions"].as_array().map(Vec::len), Some(1));

    daemon.stop()?;
    Ok(())
}

#[test]
fn a2_cancel_matching_turn_stops_process_groups_and_allows_resume() -> Result<()> {
    let root = TempDir::new()?;
    let home = root.path.join("home");
    let workspace = root.path.join("work");
    let state = root.path.join("state");
    fs::create_dir_all(&home)?;
    fs::create_dir_all(workspace.join(".praxis/memories"))?;
    fs::create_dir_all(&state)?;
    let trusted = command(&home)
        .arg("--workspace")
        .arg(&workspace)
        .arg("--state-dir")
        .arg(&state)
        .args(["trust", "allow"])
        .output()?;
    assert!(
        trusted.status.success(),
        "{}",
        String::from_utf8_lossy(&trusted.stderr)
    );

    let mut gateway = Gateway::start()?;
    let mut daemon = Daemon::start(&home, &workspace, &state)?;

    let first = run_client_prompt(
        &home,
        &workspace,
        &state,
        &gateway.base_url(),
        "start long shell",
    )?;
    let (session, first_turn) = session_and_turn(first)?;
    let request = gateway.request(Duration::from_secs(10))?;
    assert_eq!(request["model"], "reconnect-test");
    gateway.respond(function_call(
        "praxis host process start 'echo $$ > process-parent.pid; sleep 30 & echo $! > process-child.pid; wait' >/dev/null || exit $?\n\
         echo $$ > shell.pid; sleep 30 & echo $! > child.pid; wait",
    ))?;
    let shell_pid = wait_for_pid(&workspace.join("shell.pid"), Duration::from_secs(10))?;
    let child_pid = wait_for_pid(&workspace.join("child.pid"), Duration::from_secs(10))?;
    let process_parent = wait_for_pid(
        &workspace.join("process-parent.pid"),
        Duration::from_secs(10),
    )?;
    let process_child = wait_for_pid(
        &workspace.join("process-child.pid"),
        Duration::from_secs(10),
    )?;
    assert!(process_exists(shell_pid));
    assert!(process_exists(child_pid));
    assert!(process_exists(process_parent));
    assert!(process_exists(process_child));

    let started = Instant::now();
    let cancelled = cancel_turn(&home, &workspace, &state, &session, &first_turn)?;
    assert!(
        cancelled.status.success(),
        "{}",
        String::from_utf8_lossy(&cancelled.stderr)
    );
    wait_for_exit(shell_pid, Duration::from_secs(5))?;
    wait_for_exit(child_pid, Duration::from_secs(5))?;
    wait_for_exit(process_parent, Duration::from_secs(5))?;
    wait_for_exit(process_child, Duration::from_secs(5))?;
    wait_for_event(&state, &session, &first_turn, "turn_cancelled")?;
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "cancelling the shell took {:?}",
        started.elapsed()
    );
    let events = session_events(&state, &session)?;
    let finished = events
        .iter()
        .find(|event| event["turn_id"] == first_turn && event["kind"] == "execution_finished")
        .ok_or("cancelled shell has no execution_finished event")?;
    assert!(
        finished["payload"]["error"]
            .as_str()
            .unwrap_or_default()
            .contains("turn cancelled")
    );
    assert!(
        !events
            .iter()
            .any(|event| { event["turn_id"] == first_turn && event["kind"] == "turn_finished" })
    );

    let stale = cancel_turn(&home, &workspace, &state, &session, &first_turn)?;
    assert!(!stale.status.success());
    assert!(
        String::from_utf8_lossy(&stale.stderr).contains("no matching active turn"),
        "{}",
        String::from_utf8_lossy(&stale.stderr)
    );

    let second = run_client_prompt_session(
        &home,
        &workspace,
        &state,
        &gateway.base_url(),
        Some(&session),
        "run a command",
    )?;
    let (next_session, second_turn) = session_and_turn(second)?;
    assert_eq!(next_session, session);
    let request = gateway.request(Duration::from_secs(10))?;
    assert_eq!(request["model"], "reconnect-test");
    assert_meter_status(&request);

    let stale = cancel_turn(&home, &workspace, &state, &session, &first_turn)?;
    assert!(!stale.status.success());

    gateway.respond(function_call("echo $$ > second.pid; sleep 30"))?;
    let shell_pid = wait_for_pid(&workspace.join("second.pid"), Duration::from_secs(10))?;
    let cancelled = cancel_turn(&home, &workspace, &state, &session, &second_turn)?;
    assert!(
        cancelled.status.success(),
        "{}",
        String::from_utf8_lossy(&cancelled.stderr)
    );
    wait_for_exit(shell_pid, Duration::from_secs(5))?;
    wait_for_event(&state, &session, &second_turn, "turn_cancelled")?;

    let mut undo = TestConnection::connect(&praxis::daemon::socket_path(&state))?;
    undo.subscribe_session(&session, last_seq(&state, &session)?)?;
    assert_eq!(undo.read()?["type"], "state");
    let undo_task = {
        let sock = praxis::daemon::socket_path(&state);
        let ws = workspace.display().to_string();
        let sess = session.clone();
        thread::spawn(move || {
            rpc_request(
                sock.parent().unwrap(),
                "session/revert",
                json!({"workspace": ws, "session_id": sess}),
            )
            .map_err(|e| e.to_string())
        })
    };
    let opened = undo.decision()?;
    assert!(
        opened["paths"].to_string().contains("second.pid"),
        "{opened}"
    );
    assert_eq!(opened["kind"], "undo");
    let decide = TestConnection::connect(&praxis::daemon::socket_path(&state))?;
    let decided = decide.request(
        "decision/answer",
        json!({
            "session_id": session,
            "decision_id": opened["decision_id"],
            "accepted": true,
        }),
    )?;
    assert_eq!(decided["resolved"], true);
    let resolved = undo.event("decision_resolved")?;
    assert_eq!(resolved["kind"], "decision_resolved", "{resolved}");
    assert_eq!(resolved["payload"]["accepted"], true);
    let result = undo_task.join().unwrap().unwrap();
    assert!(result["text"].is_string(), "{result}");
    assert!(!workspace.join("second.pid").exists(), "{result}");
    let third = run_client_prompt_session(
        &home,
        &workspace,
        &state,
        &gateway.base_url(),
        Some(&session),
        "say done",
    )?;
    let request = gateway.request(Duration::from_secs(10))?;
    assert_eq!(request["model"], "reconnect-test");
    let restored = request["input"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|item| item["role"] == "user" && item["content"].as_str() == Some("run a command"))
        .ok_or("continued request lost the cancelled user prompt")?;
    assert_eq!(restored["content"], "run a command");
    let cancelled_output = request["input"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|item| item["type"] == "function_call_output")
        .and_then(|item| item["output"].as_str())
        .ok_or("continued request lost the cancelled tool result")?;
    assert!(
        cancelled_output.contains("turn cancelled"),
        "{cancelled_output}"
    );
    assert_meter_status(&request);
    gateway.respond(final_answer("continued"))?;
    let output = run_with_timeout(third, Duration::from_secs(10))?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let events = session_events(&state, &session)?;
    let third_turn = events
        .iter()
        .find(|event| event["kind"] == "turn_finished" && event["turn_id"] != first_turn)
        .and_then(|event| event["turn_id"].as_str())
        .ok_or("continued turn has no finished event")?
        .to_owned();
    assert!(
        events
            .iter()
            .any(|event| event["turn_id"] == third_turn && event["kind"] == "turn_finished")
    );
    let stale = cancel_turn(&home, &workspace, &state, &session, &second_turn)?;
    assert!(!stale.status.success());

    let mut refine = TestConnection::connect(&praxis::daemon::socket_path(&state))?;
    refine.subscribe_session(&session, last_seq(&state, &session)?)?;
    assert_eq!(refine.read()?["type"], "state");
    let accepted = refine.request(
        "turn/start",
        json!({
            "workspace": workspace.display().to_string(),
            "model": "reconnect-test",
            "base_url": gateway.base_url(),
            "session_id": session,
            "turn": {"refine":{"global":false}},
        }),
    )?;
    let refine_turn = accepted["turn_id"]
        .as_str()
        .ok_or("refine was accepted without a turn id")?
        .to_owned();
    let request = gateway.request(Duration::from_secs(10))?;
    assert_eq!(request["model"], "reconnect-test");
    gateway.respond(final_answer(
        &json!({
            "files": [{
                "path": "MEMORY.md",
                "content": "must not be written\n"
            }]
        })
        .to_string(),
    ))?;
    let opened = refine.decision()?;
    assert_eq!(opened["kind"], "write");
    assert_eq!(opened["paths"], json!(["MEMORY.md"]));
    assert!(
        opened["diff"]
            .as_str()
            .unwrap()
            .contains("must not be written")
    );
    let cancelled = cancel_turn(&home, &workspace, &state, &session, &refine_turn)?;
    assert!(
        cancelled.status.success(),
        "{}",
        String::from_utf8_lossy(&cancelled.stderr)
    );
    drop(refine);
    wait_for_event(&state, &session, &refine_turn, "turn_cancelled")?;
    assert!(!workspace.join(".praxis/memories/MEMORY.md").exists());
    assert!(
        !session_events(&state, &session)?
            .iter()
            .any(|event| { event["turn_id"] == refine_turn && event["kind"] == "turn_finished" })
    );

    daemon.stop()?;
    Ok(())
}

#[test]
fn a2_http_cancel_and_online_delta_allow_the_session_to_continue() -> Result<()> {
    let root = TempDir::new()?;
    let home = root.path.join("home");
    let workspace = root.path.join("work");
    let state = root.path.join("state");
    fs::create_dir_all(&home)?;
    fs::create_dir_all(&workspace)?;
    fs::create_dir_all(&state)?;
    let trusted = command(&home)
        .arg("--workspace")
        .arg(&workspace)
        .arg("--state-dir")
        .arg(&state)
        .args(["trust", "allow"])
        .output()?;
    assert!(
        trusted.status.success(),
        "{}",
        String::from_utf8_lossy(&trusted.stderr)
    );

    let gateway = StreamingGateway::start()?;
    let mut daemon = Daemon::start(&home, &workspace, &state)?;

    let first = run_client_prompt(
        &home,
        &workspace,
        &state,
        &gateway.base_url(),
        "wait for headers",
    )?;
    let (session, first_turn) = session_and_turn(first)?;
    assert!(matches!(
        gateway.event("first headers")?,
        StreamEvent::HeadersHeld
    ));
    let cancelled = cancel_turn(&home, &workspace, &state, &session, &first_turn)?;
    assert!(
        cancelled.status.success(),
        "{}",
        String::from_utf8_lossy(&cancelled.stderr)
    );
    assert!(matches!(gateway.event("first close")?, StreamEvent::Closed));
    wait_for_event(&state, &session, &first_turn, "turn_cancelled")?;

    let second = run_client_prompt_session(
        &home,
        &workspace,
        &state,
        &gateway.base_url(),
        Some(&session),
        "wait in stream",
    )?;
    let (_, second_turn) = session_and_turn(second)?;
    assert!(matches!(
        gateway.event("second headers")?,
        StreamEvent::HeadersSent
    ));

    let after = last_seq(&state, &session)?;
    let mut attached = TestConnection::connect(&praxis::daemon::socket_path(&state))?;
    attached.subscribe_session(&session, after)?;
    let subscribed = attached.read()?;
    assert_eq!(subscribed["type"], "state");
    assert_eq!(subscribed["caught_up"], true);
    assert_eq!(subscribed["busy"], true);
    assert_eq!(subscribed["turn_id"], second_turn);
    gateway.delta("live")?;
    assert!(matches!(
        gateway.event("second delta")?,
        StreamEvent::DeltaSent
    ));
    let delta = attached.read()?;
    assert_eq!(delta["type"], "delta");
    assert_eq!(delta["delta"], "live");

    let cancelled = cancel_turn(&home, &workspace, &state, &session, &second_turn)?;
    assert!(
        cancelled.status.success(),
        "{}",
        String::from_utf8_lossy(&cancelled.stderr)
    );
    assert!(matches!(
        gateway.event("second close")?,
        StreamEvent::Closed
    ));
    wait_for_event(&state, &session, &second_turn, "turn_cancelled")?;
    attached.event("turn_cancelled")?;

    let refine = TestConnection::connect(&praxis::daemon::socket_path(&state))?;
    let accepted = refine.request(
        "turn/start",
        json!({
            "workspace": workspace.display().to_string(),
            "model": "reconnect-test",
            "base_url": gateway.base_url(),
            "session_id": session,
            "turn": {"refine":{"global":false}},
        }),
    )?;
    let refine_turn = accepted["turn_id"]
        .as_str()
        .ok_or("refine was accepted without a turn id")?
        .to_owned();
    assert!(matches!(
        gateway.event("refine headers")?,
        StreamEvent::HeadersHeld
    ));
    let cancelled = cancel_turn(&home, &workspace, &state, &session, &refine_turn)?;
    assert!(
        cancelled.status.success(),
        "{}",
        String::from_utf8_lossy(&cancelled.stderr)
    );
    assert!(matches!(
        gateway.event("refine close")?,
        StreamEvent::Closed
    ));
    wait_for_event(&state, &session, &refine_turn, "turn_cancelled")?;
    drop(refine);

    let final_run = run_client_prompt_session(
        &home,
        &workspace,
        &state,
        &gateway.base_url(),
        Some(&session),
        "say done",
    )?;
    assert!(matches!(
        gateway.event("final headers")?,
        StreamEvent::HeadersSent
    ));
    gateway.delta("continued")?;
    assert!(matches!(
        gateway.event("final delta")?,
        StreamEvent::DeltaSent
    ));
    thread::sleep(Duration::from_millis(200));
    gateway.complete(final_answer("continued"))?;
    assert!(matches!(
        gateway.event("final completion")?,
        StreamEvent::Completed
    ));

    let output = run_with_timeout(final_run, Duration::from_secs(10))?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "continued");

    assert_eq!(count_events(&state, "response.output_text.delta"), 0);
    assert_eq!(count_events(&state, "turn_finished"), 1);
    assert_eq!(count_events(&state, "execution_started"), 0);
    let db = Connection::open(state.join("history.db"))?;
    let leaked: i64 = db.query_row(
        "SELECT COUNT(*) FROM events WHERE payload LIKE '%online%'",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(leaked, 0);

    daemon.stop()?;
    Ok(())
}

fn parse_seq(stdout: &str) -> Result<i64> {
    stdout
        .split_whitespace()
        .skip_while(|part| *part != "seq")
        .nth(1)
        .ok_or_else(|| format!("missing seq in {stdout:?}"))?
        .parse()
        .map_err(Into::into)
}

#[test]
fn m25_steer_mid_tool_and_before_finish_plus_queue_next_turn() -> Result<()> {
    let root = TempDir::new()?;
    let home = root.path.join("home");
    let workspace = root.path.join("work");
    let state = root.path.join("state");
    fs::create_dir_all(&home)?;
    fs::create_dir_all(&workspace)?;
    fs::create_dir_all(&state)?;

    let mut gateway = Gateway::start()?;
    let mut daemon = Daemon::start(&home, &workspace, &state)?;

    let first = run_client_prompt(
        &home,
        &workspace,
        &state,
        &gateway.base_url(),
        "start build",
    )?;
    let (session, first_turn) = session_and_turn(first)?;
    let request = gateway.request(Duration::from_secs(10))?;
    assert_eq!(
        without_meter(request["input"][0]["content"].as_str().unwrap()),
        "start build"
    );
    gateway.respond(function_call(
        "echo built >> build.log; echo $$ > build.pid; while [ ! -f release.flag ]; do sleep 0.02; done",
    ))?;
    let _ = wait_for_pid(&workspace.join("build.pid"), Duration::from_secs(10))?;

    // Two steers arrive while the shell command is still running; both terminals disconnect right after ack.
    let steer1 = command(&home)
        .arg("--workspace")
        .arg(&workspace)
        .arg("--state-dir")
        .arg(&state)
        .args(["session", &session, "steer", "keep ABI"])
        .output()?;
    assert!(
        steer1.status.success(),
        "{}",
        String::from_utf8_lossy(&steer1.stderr)
    );
    let steer1_out = String::from_utf8_lossy(&steer1.stdout);
    assert!(steer1_out.contains(&first_turn), "{steer1_out}");
    let seq1 = parse_seq(&steer1_out)?;

    let steer2 = command(&home)
        .arg("--workspace")
        .arg(&workspace)
        .arg("--state-dir")
        .arg(&state)
        .args(["session", &session, "steer", "keep symbols"])
        .output()?;
    assert!(
        steer2.status.success(),
        "{}",
        String::from_utf8_lossy(&steer2.stderr)
    );
    let seq2 = parse_seq(&String::from_utf8_lossy(&steer2.stdout))?;
    assert!(seq2 > seq1);

    // Queue a next-turn task while t1 is running.
    let queued = command(&home)
        .arg("--workspace")
        .arg(&workspace)
        .arg("--state-dir")
        .arg(&state)
        .arg("--model")
        .arg("reconnect-test")
        .arg("--base-url")
        .arg(gateway.base_url())
        .args(["session", &session, "queue", "build ARM package"])
        .output()?;
    assert!(
        queued.status.success(),
        "{}",
        String::from_utf8_lossy(&queued.stderr)
    );
    let q_seq = parse_seq(&String::from_utf8_lossy(&queued.stdout))?;

    // Release the shell command so t1 proceeds to the next model request.
    fs::write(workspace.join("release.flag"), "go\n")?;

    let second_req = gateway.request(Duration::from_secs(10))?;
    let input = second_req["input"].as_array().unwrap();
    let user_texts: Vec<&str> = input
        .iter()
        .filter(|item| item["role"] == "user")
        .filter_map(|item| item["content"].as_str())
        .map(without_meter)
        .collect();
    assert_eq!(user_texts, vec!["start build", "keep ABI", "keep symbols"]);
    assert_meter_status(&second_req);

    // Send a 3rd steer right before the model replies with final text (no tool calls).
    let steer3 = command(&home)
        .arg("--workspace")
        .arg(&workspace)
        .arg("--state-dir")
        .arg(&state)
        .args(["session", &session, "steer", "also check exports"])
        .output()?;
    assert!(
        steer3.status.success(),
        "{}",
        String::from_utf8_lossy(&steer3.stderr)
    );
    let seq3 = parse_seq(&String::from_utf8_lossy(&steer3.stdout))?;

    // Model returns text without tools -> Core must keep it as intermediate reply and continue t1!
    gateway.respond(final_answer("intermediate answer"))?;

    let third_req = gateway.request(Duration::from_secs(10))?;
    let third_json = third_req.to_string();
    assert!(third_json.contains("intermediate answer"), "{third_json}");
    let last_user = third_req["input"]
        .as_array()
        .unwrap()
        .last()
        .and_then(|item| item["content"].as_str())
        .map(without_meter)
        .unwrap_or_default();
    assert_eq!(last_user, "also check exports");

    // Finish t1 normally -> queued "build ARM package" must start automatically as t2.
    gateway.respond(final_answer("final t1 answer"))?;

    let queued_req = gateway.request(Duration::from_secs(10))?;
    let last_user = queued_req["input"]
        .as_array()
        .unwrap()
        .last()
        .and_then(|item| item["content"].as_str())
        .map(without_meter)
        .unwrap_or_default();
    assert_eq!(last_user, "build ARM package");
    gateway.respond(final_answer("arm done"))?;

    wait_for_event(&state, &session, "t2", "turn_finished")?;

    // Original build ran once; all steers & queue delivered once with matching source_seq.
    assert_eq!(
        fs::read_to_string(workspace.join("build.log"))?
            .matches("built")
            .count(),
        1
    );
    let events = session_events(&state, &session)?;
    let source_seqs: Vec<i64> = events
        .iter()
        .filter(|e| e["kind"] == "user_message")
        .filter_map(|e| e["payload"]["source_seq"].as_i64())
        .collect();
    assert_eq!(source_seqs, vec![seq1, seq2, seq3, q_seq]);

    // Terminal B reconnects after seq1 and reads delivery records without re-running anything.
    let reattached = attach(&home, &workspace, &state, &session, seq1)?;
    let output = run_with_timeout(reattached, Duration::from_secs(10))?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let reattached_text = String::from_utf8_lossy(&output.stdout);
    assert!(
        reattached_text.contains(&format!("\"source_seq\":{seq1}")),
        "{reattached_text}"
    );
    assert!(
        reattached_text.contains(&format!("\"source_seq\":{q_seq}")),
        "{reattached_text}"
    );

    // No pending messages remain.
    let pending = command(&home)
        .arg("--workspace")
        .arg(&workspace)
        .arg("--state-dir")
        .arg(&state)
        .args(["session", &session, "pending"])
        .output()?;
    assert!(pending.status.success());
    assert!(
        String::from_utf8_lossy(&pending.stdout).contains("no pending messages"),
        "{}",
        String::from_utf8_lossy(&pending.stdout)
    );

    daemon.stop()?;
    Ok(())
}

#[test]
fn m25_redirect_cancels_pauses_old_queue_and_can_read_prior_artifacts() -> Result<()> {
    let root = TempDir::new()?;
    let home = root.path.join("home");
    let workspace = root.path.join("work");
    let state = root.path.join("state");
    fs::create_dir_all(&home)?;
    fs::create_dir_all(&workspace)?;
    fs::create_dir_all(&state)?;

    let mut gateway = Gateway::start()?;
    let mut daemon = Daemon::start(&home, &workspace, &state)?;

    let first = run_client_prompt(
        &home,
        &workspace,
        &state,
        &gateway.base_url(),
        "initial task",
    )?;
    let (session, first_turn) = session_and_turn(first)?;
    let _req1 = gateway.request(Duration::from_secs(10))?;
    // First tool produces a real artifact that the redirected turn will read later.
    gateway.respond(function_call("printf PRIOR-ARTIFACT-DATA"))?;

    let req2 = gateway.request(Duration::from_secs(10))?;
    let first_output = req2["input"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|item| item["type"] == "function_call_output")
        .and_then(|item| item["output"].as_str())
        .ok_or("missing first tool output")?;
    let first_shell: Value = serde_json::from_str(without_meter(first_output))?;
    let artifact_id = first_shell["outputId"]
        .as_str()
        .ok_or("missing outputId")?
        .to_owned();

    // Second tool blocks until redirect cancels it.
    gateway.respond(function_call("echo $$ > slow.pid; sleep 30"))?;
    let slow_pid = wait_for_pid(&workspace.join("slow.pid"), Duration::from_secs(10))?;

    // Queue an old job and steer before redirect; both must be paused & retained.
    let queued = command(&home)
        .arg("--workspace")
        .arg(&workspace)
        .arg("--state-dir")
        .arg(&state)
        .arg("--model")
        .arg("reconnect-test")
        .arg("--base-url")
        .arg(gateway.base_url())
        .args(["session", &session, "queue", "old queued job"])
        .output()?;
    assert!(queued.status.success());
    let q_seq = parse_seq(&String::from_utf8_lossy(&queued.stdout))?;

    let steered = command(&home)
        .arg("--workspace")
        .arg(&workspace)
        .arg("--state-dir")
        .arg(&state)
        .args(["session", &session, "steer", "undelivered steer"])
        .output()?;
    assert!(steered.status.success());
    let s_seq = parse_seq(&String::from_utf8_lossy(&steered.stdout))?;

    // Attach before redirect: must follow across t1 cancellation and t2 completion until idle.
    let follower = attach(&home, &workspace, &state, &session, 0)?;

    // A redirect aimed at another turn is refused and cancels nothing.
    let wrong = command(&home)
        .arg("--workspace")
        .arg(&workspace)
        .arg("--state-dir")
        .arg(&state)
        .args([
            "session",
            &session,
            "redirect",
            "wrong target",
            "--turn",
            "t999",
        ])
        .output()?;
    assert!(!wrong.status.success());
    assert!(
        String::from_utf8_lossy(&wrong.stderr).contains("no matching active turn t999"),
        "{}",
        String::from_utf8_lossy(&wrong.stderr)
    );
    assert!(process_exists(slow_pid));

    let redirected = command(&home)
        .arg("--workspace")
        .arg(&workspace)
        .arg("--state-dir")
        .arg(&state)
        .args(["session", &session, "redirect", "check duplicate packaging"])
        .output()?;
    assert!(
        redirected.status.success(),
        "{}",
        String::from_utf8_lossy(&redirected.stderr)
    );
    let redirect_out = String::from_utf8_lossy(&redirected.stdout);
    assert!(redirect_out.contains(&first_turn), "{redirect_out}");
    let r_seq = parse_seq(&redirect_out)?;

    wait_for_exit(slow_pid, Duration::from_secs(5))?;
    wait_for_event(&state, &session, &first_turn, "turn_cancelled")?;

    // Redirected turn starts as t2 and can read t1's artifact via praxis host output lines.
    let t2_req = gateway.request(Duration::from_secs(10))?;
    let last_user = t2_req["input"]
        .as_array()
        .unwrap()
        .last()
        .and_then(|item| item["content"].as_str())
        .map(without_meter)
        .unwrap_or_default();
    assert_eq!(last_user, "check duplicate packaging");
    gateway.respond(function_call(&format!(
        "praxis host output lines {artifact_id}"
    )))?;

    let t2_after_read = gateway.request(Duration::from_secs(10))?;
    assert!(
        t2_after_read.to_string().contains("PRIOR-ARTIFACT-DATA"),
        "{t2_after_read}"
    );
    gateway.respond(final_answer("redirect done"))?;

    let attached_out = run_with_timeout(follower, Duration::from_secs(10))?;
    assert!(
        attached_out.status.success(),
        "{}",
        String::from_utf8_lossy(&attached_out.stderr)
    );
    let attached_text = String::from_utf8_lossy(&attached_out.stdout);
    assert!(attached_text.contains("\"kind\":\"turn_cancelled\""));
    assert!(attached_text.contains("\"kind\":\"turn_finished\""));
    assert!(attached_text.contains(&format!("\"source_seq\":{r_seq}")));

    // Old queue must stay paused and NOT auto-run after t2 finishes.
    thread::sleep(Duration::from_millis(150));
    assert!(matches!(
        gateway.requests.try_recv(),
        Err(TryRecvError::Empty)
    ));

    // Both old queue and undelivered steer are retrievable via `session queue <ID>`.
    let list_pending = || {
        command(&home)
            .arg("--workspace")
            .arg(&workspace)
            .arg("--state-dir")
            .arg(&state)
            .args(["session", &session, "pending"])
            .output()
    };
    let listed = list_pending()?;
    assert!(listed.status.success());
    let listed_text = String::from_utf8_lossy(&listed.stdout);
    assert!(
        listed_text.contains(&format!("seq {q_seq} · queue · old queued job")),
        "{listed_text}"
    );
    assert!(
        listed_text.contains(&format!(
            "seq {s_seq} · steer ({first_turn}) · undelivered steer"
        )),
        "{listed_text}"
    );
    assert!(!listed_text.contains("check duplicate packaging"));

    // Survives daemon restart without auto-executing.
    daemon.stop()?;
    drop(daemon);
    let mut daemon = Daemon::start(&home, &workspace, &state)?;
    thread::sleep(Duration::from_millis(150));
    assert!(matches!(
        gateway.requests.try_recv(),
        Err(TryRecvError::Empty)
    ));
    let listed = list_pending()?;
    let listed_text = String::from_utf8_lossy(&listed.stdout);
    assert!(listed_text.contains("old queued job"), "{listed_text}");
    assert!(listed_text.contains("undelivered steer"), "{listed_text}");

    // Dropping one retained item removes only that item.
    let dropped = command(&home)
        .arg("--workspace")
        .arg(&workspace)
        .arg("--state-dir")
        .arg(&state)
        .args(["session", &session, "dismiss", &s_seq.to_string()])
        .output()?;
    assert!(
        dropped.status.success(),
        "{}",
        String::from_utf8_lossy(&dropped.stderr)
    );
    let listed = list_pending()?;
    let listed_text = String::from_utf8_lossy(&listed.stdout);
    assert!(listed_text.contains("old queued job"), "{listed_text}");
    assert!(!listed_text.contains("undelivered steer"), "{listed_text}");

    daemon.stop()?;
    Ok(())
}

#[test]
fn m25_cancel_retains_undelivered_queue_and_steer_without_autorun() -> Result<()> {
    let root = TempDir::new()?;
    let home = root.path.join("home");
    let workspace = root.path.join("work");
    let state = root.path.join("state");
    fs::create_dir_all(&home)?;
    fs::create_dir_all(&workspace)?;
    fs::create_dir_all(&state)?;

    let mut gateway = Gateway::start()?;
    let mut daemon = Daemon::start(&home, &workspace, &state)?;

    let first = run_client_prompt(
        &home,
        &workspace,
        &state,
        &gateway.base_url(),
        "long running task",
    )?;
    let (session, first_turn) = session_and_turn(first)?;
    let _req = gateway.request(Duration::from_secs(10))?;
    gateway.respond(function_call("echo $$ > cancel.pid; sleep 30"))?;
    let pid = wait_for_pid(&workspace.join("cancel.pid"), Duration::from_secs(10))?;

    let queued = command(&home)
        .arg("--workspace")
        .arg(&workspace)
        .arg("--state-dir")
        .arg(&state)
        .arg("--model")
        .arg("reconnect-test")
        .arg("--base-url")
        .arg(gateway.base_url())
        .args(["session", &session, "queue", "after build"])
        .output()?;
    assert!(queued.status.success());
    let q_seq = parse_seq(&String::from_utf8_lossy(&queued.stdout))?;

    let steered = command(&home)
        .arg("--workspace")
        .arg(&workspace)
        .arg("--state-dir")
        .arg(&state)
        .args(["session", &session, "steer", "keep ABI"])
        .output()?;
    assert!(steered.status.success());
    let s_seq = parse_seq(&String::from_utf8_lossy(&steered.stdout))?;

    let cancelled = cancel_turn(&home, &workspace, &state, &session, &first_turn)?;
    assert!(cancelled.status.success());
    wait_for_exit(pid, Duration::from_secs(5))?;
    wait_for_event(&state, &session, &first_turn, "turn_cancelled")?;

    // Cancelled turn must NOT auto-run queued messages.
    thread::sleep(Duration::from_millis(150));
    assert!(matches!(
        gateway.requests.try_recv(),
        Err(TryRecvError::Empty)
    ));

    // Both undelivered messages are preserved.
    let listed = command(&home)
        .arg("--workspace")
        .arg(&workspace)
        .arg("--state-dir")
        .arg(&state)
        .args(["session", &session, "pending"])
        .output()?;
    assert!(listed.status.success());
    let listed_text = String::from_utf8_lossy(&listed.stdout);
    assert!(
        listed_text.contains(&format!("seq {q_seq} · queue · after build")),
        "{listed_text}"
    );
    assert!(
        listed_text.contains(&format!("seq {s_seq} · steer ({first_turn}) · keep ABI")),
        "{listed_text}"
    );

    // Steer and redirect are refused when no turn is active.
    let idle_steer = command(&home)
        .arg("--workspace")
        .arg(&workspace)
        .arg("--state-dir")
        .arg(&state)
        .args(["session", &session, "steer", "too late"])
        .output()?;
    assert!(!idle_steer.status.success());
    let idle_redirect = command(&home)
        .arg("--workspace")
        .arg(&workspace)
        .arg("--state-dir")
        .arg(&state)
        .args(["session", &session, "redirect", "too late"])
        .output()?;
    assert!(!idle_redirect.status.success());

    // Queueing on an idle session starts a new turn immediately.
    let rescheduled = command(&home)
        .arg("--workspace")
        .arg(&workspace)
        .arg("--state-dir")
        .arg(&state)
        .arg("--model")
        .arg("reconnect-test")
        .arg("--base-url")
        .arg(gateway.base_url())
        .args(["session", &session, "queue", "rescheduled task"])
        .output()?;
    assert!(
        rescheduled.status.success(),
        "{}",
        String::from_utf8_lossy(&rescheduled.stderr)
    );
    let rescheduled_out = String::from_utf8_lossy(&rescheduled.stdout);
    assert!(rescheduled_out.contains("turn t2"), "{rescheduled_out}");

    let t2_req = gateway.request(Duration::from_secs(10))?;
    let last_user = t2_req["input"]
        .as_array()
        .unwrap()
        .last()
        .and_then(|item| item["content"].as_str())
        .map(without_meter)
        .unwrap_or_default();
    assert_eq!(last_user, "rescheduled task");
    gateway.respond(final_answer("rescheduled done"))?;
    wait_for_event(&state, &session, "t2", "turn_finished")?;

    daemon.stop()?;
    Ok(())
}

#[test]
fn inbox_requests_follow_the_wire_format_and_a_dismissed_queue_entry_never_runs() -> Result<()> {
    let root = TempDir::new()?;
    let home = root.path.join("home");
    let workspace = root.path.join("work");
    let state = root.path.join("state");
    fs::create_dir_all(&home)?;
    fs::create_dir_all(&workspace)?;
    fs::create_dir_all(&state)?;

    let mut gateway = Gateway::start()?;
    let mut daemon = Daemon::start(&home, &workspace, &state)?;
    let workspace_text = workspace.display().to_string();

    let mut run = TestConnection::connect(&praxis::daemon::socket_path(&state))?;
    let accepted = run.request(
        "turn/start",
        json!({
            "workspace": workspace_text,
            "model": "reconnect-test",
            "base_url": gateway.base_url(),
            "turn": {"message": "start build"},
        }),
    )?;
    assert_eq!(accepted["turn_id"], "t1");
    assert_eq!(accepted["created"], true, "{accepted}");
    let session = accepted["session_id"].as_str().unwrap().to_owned();
    run.subscribe_session(&session, 0)?;

    gateway.request(Duration::from_secs(10))?;
    gateway.respond(function_call(
        "echo $$ > build.pid; while [ ! -f go ]; do sleep 0.02; done",
    ))?;
    wait_for_pid(&workspace.join("build.pid"), Duration::from_secs(10))?;

    // Refusals happen before acceptance and write nothing.
    let steer_err = rpc_request_raw(
        &state,
        "inbox/steer",
        json!({"session_id": session, "text": "late", "turn_id": "t999"}),
    )?
    .unwrap_err();
    assert!(
        rpc_error_message(&steer_err).contains("no matching active turn t999"),
        "{steer_err}"
    );
    let cancel_err = rpc_request_raw(
        &state,
        "turn/cancel",
        json!({"session_id": session, "turn_id": "t999"}),
    )?
    .unwrap_err();
    assert!(matches!(cancel_err, RpcClientError::Call(_)));
    let mut sub_neg = TestConnection::connect(&praxis::daemon::socket_path(&state))?;
    assert!(sub_neg.subscribe_session(&session, -1).is_err());
    assert!(sub_neg.subscribe_session("NONEXISTENT", 0).is_err());
    assert!(
        rpc_request_raw(
            &state,
            "inbox/dismiss",
            json!({"session_id": session, "seq": 9999, "workspace": workspace_text}),
        )?
        .is_err()
    );
    assert_eq!(count_events(&state, "inbox_steered"), 0);

    // A message queued while the turn runs gets a seq and no turn yet. Dismissing
    // it takes it out of the daemon's queue as well as out of the pending list.
    let queued = rpc_request(
        &state,
        "inbox/queue",
        json!({
            "session_id": session, "text": "never runs",
            "workspace": workspace_text, "model": "reconnect-test",
            "base_url": gateway.base_url(),
        }),
    )?;
    assert!(queued["turn_id"].is_null(), "{queued}");
    let queued_seq = queued["seq"].as_i64().unwrap();
    let dismissed = rpc_request(
        &state,
        "inbox/dismiss",
        json!({"session_id": session, "seq": queued_seq, "workspace": workspace_text}),
    )?;
    assert_eq!(dismissed["seq"], queued_seq);

    let steered = rpc_request(
        &state,
        "inbox/steer",
        json!({"session_id": session, "text": "keep ABI", "turn_id": "t1"}),
    )?;
    assert_eq!(steered["turn_id"], "t1");
    assert_eq!(steered["retained"], false);

    fs::write(workspace.join("go"), "")?;
    let second = gateway.request(Duration::from_secs(10))?;
    assert_eq!(
        without_meter(
            second["input"].as_array().unwrap().last().unwrap()["content"]
                .as_str()
                .unwrap()
        ),
        "keep ABI"
    );
    gateway.respond(final_answer("done"))?;

    // The subscription delivers events and deltas in FIFO order ending at `turn_finished`.
    let mut types = Vec::new();
    loop {
        let frame = run.read()?;
        let kind = frame["type"].as_str().unwrap().to_owned();
        types.push(kind.clone());
        if frame["type"] == "event" && frame["kind"] == "turn_finished" {
            break;
        }
    }
    assert!(
        types
            .iter()
            .all(|kind| kind == "event" || kind == "delta" || kind == "state"),
        "{types:?}"
    );

    thread::sleep(Duration::from_millis(150));
    assert!(matches!(
        gateway.requests.try_recv(),
        Err(TryRecvError::Empty)
    ));
    let events = session_events(&state, &session)?;
    assert!(
        events.iter().any(|event| event["kind"] == "inbox_dismissed"
            && event["payload"]["source_seq"] == queued_seq)
    );
    assert!(
        events
            .iter()
            .filter(|event| event["kind"] == "user_message")
            .all(|event| event["payload"]["source_seq"] != queued_seq)
    );

    daemon.stop()?;
    Ok(())
}

fn last_user_text(request: &Value) -> &str {
    without_meter(
        request["input"].as_array().unwrap().last().unwrap()["content"]
            .as_str()
            .unwrap(),
    )
}

#[test]
fn replaces_swaps_a_pending_queue_or_steer_message_for_a_new_one() -> Result<()> {
    let root = TempDir::new()?;
    let home = root.path.join("home");
    let workspace = root.path.join("work");
    let state = root.path.join("state");
    fs::create_dir_all(&home)?;
    fs::create_dir_all(&workspace)?;
    fs::create_dir_all(&state)?;

    let mut gateway = Gateway::start()?;
    let mut daemon = Daemon::start(&home, &workspace, &state)?;
    let workspace_text = workspace.display().to_string();
    let base_url = gateway.base_url();

    let first = run_client_prompt(&home, &workspace, &state, &base_url, "start")?;
    let (session, _) = session_and_turn(first)?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(function_call(
        "echo $$ > build.pid; while [ ! -f go ]; do sleep 0.02; done",
    ))?;
    wait_for_pid(&workspace.join("build.pid"), Duration::from_secs(10))?;

    let send_queue = |text: &str, replaces: Option<i64>| {
        let mut request = json!({
            "session_id": session, "text": text,
            "workspace": workspace_text, "model": "reconnect-test",
            "base_url": base_url,
        });
        if let Some(seq) = replaces {
            request["replaces"] = json!(seq);
        }
        rpc_request_raw(&state, "inbox/queue", request)
    };
    let draft = send_queue("first draft", None)?.unwrap()["seq"]
        .as_i64()
        .unwrap();

    // A message that is not pending is refused and nothing is written.
    assert!(send_queue("x", Some(9999))?.is_err());
    assert_eq!(count_events(&state, "inbox_queued"), 1);
    assert_eq!(count_events(&state, "inbox_dismissed"), 0);

    // Editing a queued message: the old one is dismissed first, then the new
    // one is recorded with `replaces`.
    let edited = send_queue("second draft", Some(draft))?.unwrap();
    assert_eq!(edited["replaces"], draft);
    let edited_seq = edited["seq"].as_i64().unwrap();
    let replaced = rpc_request(
        &state,
        "inbox/delivery",
        json!({"session_id": session, "seq": draft}),
    )?;
    assert_eq!(replaced["state"], "replaced");
    assert_eq!(replaced["replaced_by"], edited_seq);
    let events = session_events(&state, &session)?;
    let dismissed = events
        .iter()
        .find(|event| event["kind"] == "inbox_dismissed")
        .unwrap();
    assert_eq!(dismissed["payload"]["source_seq"], draft);
    assert_eq!(dismissed["seq"].as_i64().unwrap() + 1, edited_seq);
    let queued = events.iter().find(|e| e["seq"] == edited_seq).unwrap();
    assert_eq!(queued["payload"]["replaces"], draft);

    // The dismissed message cannot be replaced a second time.
    assert!(send_queue("again", Some(draft))?.is_err());
    assert_eq!(count_events(&state, "inbox_queued"), 2);

    // A steer is edited the same way, and only the new text reaches the model.
    let steer = |text: &str, replaces: Option<i64>| {
        let mut request = json!({"session_id": session, "text": text});
        if let Some(seq) = replaces {
            request["replaces"] = json!(seq);
        }
        rpc_request(&state, "inbox/steer", request)
    };
    let old = steer("old constraint", None)?["seq"].as_i64().unwrap();
    let new = steer("new constraint", Some(old))?;
    assert_eq!(new["replaces"], old);

    fs::write(workspace.join("go"), "")?;
    let second = gateway.request(Duration::from_secs(10))?;
    assert_eq!(last_user_text(&second), "new constraint");
    assert!(!second.to_string().contains("old constraint"));
    gateway.respond(final_answer("done"))?;

    // The edited queue message runs as the next turn; the first draft never does.
    let next = gateway.request(Duration::from_secs(10))?;
    assert_eq!(last_user_text(&next), "second draft");
    gateway.respond(final_answer("done again"))?;
    wait_for_event(&state, &session, "t2", "turn_finished")?;
    assert!(
        session_events(&state, &session)?
            .iter()
            .filter(|event| event["kind"] == "user_message")
            .all(|event| {
                let text = event["payload"]["content"].as_str().unwrap_or_default();
                text != "first draft" && text != "old constraint"
            })
    );

    daemon.stop()?;
    Ok(())
}

#[test]
fn replaces_requeues_a_message_paused_by_cancel() -> Result<()> {
    let root = TempDir::new()?;
    let home = root.path.join("home");
    let workspace = root.path.join("work");
    let state = root.path.join("state");
    fs::create_dir_all(&home)?;
    fs::create_dir_all(&workspace)?;
    fs::create_dir_all(&state)?;

    let mut gateway = Gateway::start()?;
    let mut daemon = Daemon::start(&home, &workspace, &state)?;

    let first = run_client_prompt(&home, &workspace, &state, &gateway.base_url(), "start")?;
    let (session, turn) = session_and_turn(first)?;
    gateway.request(Duration::from_secs(10))?;
    gateway.respond(function_call("echo $$ > slow.pid; sleep 30"))?;
    let pid = wait_for_pid(&workspace.join("slow.pid"), Duration::from_secs(10))?;
    let queued = rpc_request(
        &state,
        "inbox/queue",
        json!({
            "session_id": session, "text": "after build",
            "workspace": workspace.display().to_string(),
        }),
    )?;
    let paused = queued["seq"].as_i64().unwrap();
    assert!(
        cancel_turn(&home, &workspace, &state, &session, &turn)?
            .status
            .success()
    );
    wait_for_exit(pid, Duration::from_secs(5))?;
    wait_for_event(&state, &session, &turn, "turn_cancelled")?;
    wait_until_idle(&state, &session)?;

    // The paused message goes back into the queue with its original text, and
    // the idle session starts it at once.
    let requeued = rpc_request(
        &state,
        "inbox/queue",
        json!({
            "session_id": session, "text": "after build", "replaces": paused,
            "workspace": workspace.display().to_string(), "model": "reconnect-test",
            "base_url": gateway.base_url(),
        }),
    )?;
    assert_eq!(requeued["turn_id"], "t2");
    assert_eq!(requeued["replaces"], paused);
    let request = gateway.request(Duration::from_secs(10))?;
    assert_eq!(last_user_text(&request), "after build");
    gateway.respond(final_answer("done"))?;
    wait_for_event(&state, &session, "t2", "turn_finished")?;

    daemon.stop()?;
    Ok(())
}

#[test]
fn run_reports_a_turn_that_failed_while_the_client_was_disconnected() -> Result<()> {
    let root = TempDir::new()?;
    let home = root.path.join("home");
    let workspace = root.path.join("work");
    let state = root.path.join("state");
    fs::create_dir_all(&home)?;
    fs::create_dir_all(&workspace)?;
    fs::create_dir_all(&state)?;

    // A daemon that accepts the turn, drops the connection during subscription,
    // and replays the failure on the reconnected client's backfill.
    let listener = UnixListener::bind(praxis::daemon::socket_path(&state))?;
    let server = thread::spawn(move || -> std::io::Result<()> {
        let init_result = json!({
            "protocol": praxis::rpc::PROTOCOL_VERSION,
            "version": env!("CARGO_PKG_VERSION"),
            "build": praxis::rpc::build_id(),
            "build_match": true,
            "pid": 1,
        });
        for conn_idx in 0..2 {
            let (mut stream, _) = listener.accept()?;
            let mut reader = BufReader::new(stream.try_clone()?);
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line)? == 0 {
                    break;
                }
                let req: Value = serde_json::from_str(&line)?;
                let id = req["id"].clone();
                match req["method"].as_str() {
                    Some("initialize") => {
                        writeln!(
                            stream,
                            "{}",
                            json!({"jsonrpc": "2.0", "id": id, "result": init_result})
                        )?;
                    }
                    Some("workspace/trust") => {
                        writeln!(
                            stream,
                            "{}",
                            json!({"jsonrpc": "2.0", "id": id, "result": {"trust": "trusted", "root": "/"}})
                        )?;
                    }
                    Some("turn/start") => {
                        writeln!(
                            stream,
                            "{}",
                            json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "session_id": "S",
                                    "turn_id": "t1",
                                    "created": true,
                                    "model": "m",
                                    "effort": null
                                }
                            })
                        )?;
                    }
                    Some("session/subscribe") => {
                        writeln!(
                            stream,
                            "{}",
                            json!({"jsonrpc": "2.0", "id": id, "result": 1})
                        )?;
                        if conn_idx == 0 {
                            break;
                        }
                        writeln!(
                            stream,
                            "{}",
                            json!({
                                "jsonrpc": "2.0",
                                "method": "session/notification",
                                "params": {
                                    "subscription": 1,
                                    "result": {
                                        "type": "event",
                                        "seq": 3,
                                        "cursor": 3,
                                        "turn_id": "t1",
                                        "kind": "turn_failed",
                                        "payload": {"reason": "model exploded"}
                                    }
                                }
                            })
                        )?;
                        writeln!(
                            stream,
                            "{}",
                            json!({
                                "jsonrpc": "2.0",
                                "method": "session/notification",
                                "params": {
                                    "subscription": 1,
                                    "result": {
                                        "type": "state",
                                        "caught_up": true,
                                        "busy": false,
                                        "turn_id": null,
                                        "model": null,
                                        "effort": null
                                    }
                                }
                            })
                        )?;
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    });

    let output = command(&home)
        .arg("--workspace")
        .arg(&workspace)
        .arg("--state-dir")
        .arg(&state)
        .args([
            "exec",
            "--model",
            "reconnect-test",
            "--base-url",
            "http://127.0.0.1:1",
            "hello",
        ])
        .output()?;
    server.join().map_err(|_| "fake daemon panicked")??;
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("model exploded"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

/// A daemon on a trusted workspace, with a model gateway in front of it.
struct Fixture {
    home: PathBuf,
    workspace: PathBuf,
    state: PathBuf,
    gateway: Gateway,
    daemon: Daemon,
    _root: TempDir,
}

impl Fixture {
    /// `config` is the user configuration the daemon and the CLI read.
    fn start(config: Option<&str>) -> Result<Self> {
        let root = TempDir::new()?;
        let home = root.path.join("home");
        let workspace = root.path.join("work");
        let state = root.path.join("state");
        fs::create_dir_all(&home)?;
        fs::create_dir_all(workspace.join(".praxis/memories"))?;
        fs::create_dir_all(&state)?;
        let trusted = command(&home)
            .arg("--workspace")
            .arg(&workspace)
            .arg("--state-dir")
            .arg(&state)
            .args(["trust", "allow"])
            .output()?;
        assert!(
            trusted.status.success(),
            "{}",
            String::from_utf8_lossy(&trusted.stderr)
        );
        let _ = command(&home)
            .arg("--state-dir")
            .arg(&state)
            .args(["daemon", "stop"])
            .output()?;
        let gateway = Gateway::start()?;
        let daemon = match config {
            Some(config) => Daemon::configured(&home, &workspace, &state, config)?,
            None => Daemon::start(&home, &workspace, &state)?,
        };
        Ok(Self {
            home,
            workspace,
            state,
            gateway,
            daemon,
            _root: root,
        })
    }

    fn connect(&self) -> Result<TestConnection> {
        TestConnection::connect(&praxis::daemon::socket_path(&self.state))
    }

    /// Run one message turn to its end and return its session.
    fn session(&mut self, prompt: &str) -> Result<String> {
        let run = run_client_prompt(
            &self.home,
            &self.workspace,
            &self.state,
            &self.gateway.base_url(),
            prompt,
        )?;
        let (session, _) = session_and_turn(run)?;
        self.settle(&session)?;
        Ok(session)
    }

    /// Run one more message turn of a session to its end.
    fn turn(&mut self, session: &str) -> Result<()> {
        let run = run_client_prompt_session(
            &self.home,
            &self.workspace,
            &self.state,
            &self.gateway.base_url(),
            Some(session),
            "hello again",
        )?;
        let (continued, _) = session_and_turn(run)?;
        self.settle(&continued)
    }

    /// Answer the model request that is waiting, then wait for the session to
    /// be idle.
    fn settle(&mut self, session: &str) -> Result<()> {
        self.gateway.request(Duration::from_secs(10))?;
        self.answer("hello");
        wait_until_idle(&self.state, session)
    }

    /// Answer the model request that is waiting with a final text.
    fn answer(&mut self, text: &str) {
        self.gateway
            .respond(final_answer(text))
            .expect("the gateway answers");
    }

    /// Start a refine turn that proposes one memory file. The session then
    /// waits for a decision; return the connection that follows the turn, the
    /// turn and the open decision.
    fn asking(&mut self, session: &str) -> Result<(TestConnection, String, Value)> {
        let mut refine = self.connect()?;
        refine.subscribe_session(session, last_seq(&self.state, session)?)?;
        assert_eq!(refine.read()?["type"], "state");
        let accepted = refine.request(
            "turn/start",
            json!({
                "workspace": self.workspace.display().to_string(),
                "model": "reconnect-test",
                "base_url": self.gateway.base_url(),
                "session_id": session,
                "turn": {"refine": {"global": false}},
            }),
        )?;
        self.gateway.request(Duration::from_secs(10))?;
        self.gateway.respond(final_answer(
            &json!({"files": [{"path": "MEMORY.md", "content": "decided\n"}]}).to_string(),
        ))?;
        let opened = refine.decision()?;
        Ok((
            refine,
            accepted["turn_id"].as_str().unwrap().to_owned(),
            opened,
        ))
    }

    fn memory(&self) -> PathBuf {
        self.workspace.join(".praxis/memories/MEMORY.md")
    }
}

/// Send `decision/answer` on a connection of its own, as soon as the others are ready.
fn decide_at_once(
    start: &Barrier,
    state: &Path,
    session: &str,
    decision: &Value,
    accepted: bool,
) -> std::result::Result<(bool, std::result::Result<Value, RpcClientError>), String> {
    let conn = TestConnection::connect(&praxis::daemon::socket_path(state))
        .map_err(|error| error.to_string())?;
    let request = json!({
        "session_id": session,
        "decision_id": decision,
        "accepted": accepted,
    });
    start.wait();
    Ok((accepted, conn.request_raw("decision/answer", request)))
}

/// Wait until `condition` holds.
fn wait_until(mut condition: impl FnMut() -> bool, what: &str) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !condition() {
        if Instant::now() >= deadline {
            return Err(format!("timed out waiting for {what}").into());
        }
        thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

fn kinds(frames: &[Value]) -> Vec<&str> {
    frames
        .iter()
        .map(|frame| frame["kind"].as_str().unwrap_or_default())
        .collect()
}

#[test]
fn bridge_watch_backfills_then_follows_and_resumes_from_a_cursor() -> Result<()> {
    let mut fx = Fixture::start(None)?;
    let workspace = fx.workspace.canonicalize()?;
    let workspace = workspace.to_str().unwrap();
    let first = fx.session("first")?;

    let mut watch = fx.connect()?;
    watch.subscribe_watch(Some(0), None)?;
    let mut seen = Vec::new();
    let mut cursors = Vec::new();
    loop {
        let frame = watch.read()?;
        if frame["type"] == "state" && frame["caught_up"] == true {
            break;
        }
        assert_eq!(frame["type"], "event", "{frame}");
        assert_eq!(frame["session_id"], first, "{frame}");
        assert_eq!(frame["workspace"], workspace, "{frame}");
        cursors.push(frame["cursor"].as_i64().unwrap());
        seen.push(frame.clone());
    }
    assert!(
        cursors.windows(2).all(|pair| pair[0] < pair[1]),
        "{cursors:?}"
    );
    assert_eq!(kinds(&seen), ["turn_started", "turn_finished"]);
    assert_eq!(
        seen[1]["payload"]["text"], "hello",
        "a watcher gets the whole answer"
    );

    // A turn of another session arrives while the watcher is connected.
    let run = run_client_prompt(
        &fx.home,
        &fx.workspace,
        &fx.state,
        &fx.gateway.base_url(),
        "second",
    )?;
    let (second, _) = session_and_turn(run)?;
    let started = watch.read()?;
    assert_eq!(started["kind"], "turn_started", "{started}");
    assert_eq!(started["session_id"], second);
    assert!(started["cursor"].as_i64().unwrap() > *cursors.last().unwrap());
    fx.answer("second done");
    let finished = watch.event("turn_finished")?;
    seen.extend([started.clone(), finished]);

    // Reconnecting with the cursor of a frame skips it and everything before it,
    // and the new connection follows on from there.
    let after = started["cursor"].as_i64().unwrap();
    drop(watch);
    let mut watch = fx.connect()?;
    watch.subscribe_watch(Some(after), None)?;
    let resumed = watch.read()?;
    assert_eq!(resumed["kind"], "turn_finished", "{resumed}");
    let state_frame = watch.read()?;
    assert_eq!(state_frame["type"], "state");
    assert_eq!(state_frame["caught_up"], true);
    let run = run_client_prompt(
        &fx.home,
        &fx.workspace,
        &fx.state,
        &fx.gateway.base_url(),
        "third",
    )?;
    let (third, _) = session_and_turn(run)?;
    let started = watch.read()?;
    assert_eq!(started["kind"], "turn_started", "{started}");
    assert_eq!(started["session_id"], third);
    fx.answer("third done");
    seen.extend([resumed, started, watch.event("turn_finished")?]);

    // Taken once per cursor, the frames are exactly the lifecycle events that
    // history holds: nothing was missed and nothing was repeated.
    wait_until_idle(&fx.state, &third)?;
    let mut unique: BTreeMap<i64, String> = BTreeMap::new();
    for frame in &seen {
        unique.insert(
            frame["cursor"].as_i64().unwrap(),
            frame["kind"].as_str().unwrap().to_owned(),
        );
    }
    let db = Connection::open(fx.state.join("history.db"))?;
    let stored = db
        .prepare(
            "SELECT rowid, kind FROM events
             WHERE kind IN ('turn_started','turn_finished','turn_failed','turn_cancelled','inbox_queued',
                            'inbox_steered','inbox_redirected','inbox_dismissed','decision_opened',
                            'decision_resolved')
             ORDER BY rowid",
        )?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<Vec<(i64, String)>>>()?;
    assert_eq!(unique.into_iter().collect::<Vec<_>>(), stored);

    fx.daemon.stop()
}

#[test]
fn bridge_the_first_of_two_simultaneous_decides_is_the_one_that_counts() -> Result<()> {
    let mut fx = Fixture::start(None)?;
    let session = fx.session("hello")?;
    let (mut refine, _, opened) = fx.asking(&session)?;
    let decision = opened["decision_id"].clone();

    let start = Barrier::new(2);
    let (accept, reject) = thread::scope(|scope| {
        let accept = scope.spawn(|| decide_at_once(&start, &fx.state, &session, &decision, true));
        let reject = scope.spawn(|| decide_at_once(&start, &fx.state, &session, &decision, false));
        (accept.join().unwrap(), reject.join().unwrap())
    });
    let replies = [accept?, reject?];
    let mut winners = Vec::new();
    let mut losers = Vec::new();
    for (accepted, res) in replies {
        match res {
            Ok(_) => winners.push(accepted),
            Err(err) => losers.push(err),
        }
    }
    assert_eq!(winners.len(), 1);
    assert_eq!(losers.len(), 1);
    assert_eq!(
        rpc_error_code(&losers[0]).as_deref(),
        Some("already_resolved")
    );

    let receipt = rpc_request(
        &fx.state,
        "decision/get",
        json!({"session_id": session, "decision_id": decision}),
    )?;
    assert_eq!(receipt["resolution"]["accepted"], winners[0]);
    assert_eq!(receipt["resolution"]["source"], "answer");
    // The session acts on the one answer and records it.
    let resolved = refine.event("decision_resolved")?;
    assert_eq!(resolved["payload"]["decision_id"], decision);
    assert_eq!(resolved["payload"]["accepted"], winners[0]);
    refine.finish_turn(None)?;
    assert_eq!(fx.memory().exists(), winners[0]);

    fx.daemon.stop()
}

#[test]
fn decision_remote_cannot_select_persistent_acp_permissions() -> Result<()> {
    let mut fx = Fixture::start(Some(
        "[[remote]]\nchannel='feishu'\nuser='reviewer'\nallow=['decide']\n",
    ))?;
    let session = fx.session("hello")?;
    let mut sub = fx.connect()?;
    sub.subscribe_session(&session, last_seq(&fx.state, &session)?)?;
    let state = fx.state.clone();
    let ask = json!({"session_id": session, "questions": [{"question": "permission", "options": [
        {"label":"1. grant", "acp_kind":"allow_always", "acp_id":"a"},
        {"label":"2. block", "acp_kind":"reject_always", "acp_id":"b"},
        {"label":"3. once", "acp_kind":"allow_once", "acp_id":"c"}
    ]}]});
    let pending = thread::spawn(move || {
        rpc_request(&state, "session/askUser", ask).map_err(|e| e.to_string())
    });
    let opened = sub.decision()?;
    let answer = |label: &str| {
        json!({
            "session_id": session, "decision_id": opened["decision_id"], "accepted": true,
            "origin": {"channel":"feishu", "user":"reviewer"}, "remember":false,
            "answers":[{"choices":[label]}]
        })
    };
    for label in ["1. grant", "2. block"] {
        let denied = rpc_request_raw(&fx.state, "decision/answer", answer(label))?.unwrap_err();
        assert_eq!(rpc_error_code(&denied).as_deref(), Some("denied"));
    }
    rpc_request(&fx.state, "decision/answer", answer("3. once"))?;
    assert_eq!(
        pending.join().unwrap()?["answers"][0]["choices"][0],
        "3. once"
    );
    fx.daemon.stop()
}

#[test]
fn decision_ask_user_races_native_turn_completion() -> Result<()> {
    let mut fx = Fixture::start(None)?;
    let session = fx.session("hello")?;
    let mut sub = fx.connect()?;
    sub.subscribe_session(&session, last_seq(&fx.state, &session)?)?;
    let turn = sub.request(
        "turn/start",
        json!({
            "workspace": fx.workspace.display().to_string(), "session_id": session,
            "base_url":fx.gateway.base_url(), "model":"reconnect-test", "turn":{"message":"again"}
        }),
    )?;
    fx.gateway.request(Duration::from_secs(10))?;
    let state = fx.state.clone();
    let ask = json!({"session_id":session, "questions":[{"question":"continue?"}]});
    let pending = thread::spawn(move || {
        rpc_request(&state, "session/askUser", ask).map_err(|e| e.to_string())
    });
    let opened = sub.event("decision_opened")?;
    assert_eq!(opened["turn_id"], turn["turn_id"]);
    let id = &opened["payload"]["decision_id"];
    let barrier = Barrier::new(2);
    let state = fx.state.clone();
    let (_, answer) = thread::scope(|scope| {
        let answer = scope.spawn(|| decide_at_once(&barrier, &state, &session, id, true));
        barrier.wait();
        fx.answer("done");
        answer.join().unwrap()
    })?;
    if let Err(error) = &answer {
        assert_eq!(rpc_error_code(error).as_deref(), Some("already_resolved"));
    }
    assert_eq!(pending.join().unwrap()?["accepted"], answer.is_ok());
    assert_eq!(
        sub.finish_turn(turn["turn_id"].as_str())?["kind"],
        "turn_finished"
    );
    let result = rpc_request(
        &fx.state,
        "decision/get",
        json!({"session_id":session,"decision_id":id}),
    )?;
    assert_eq!(result["resolution"]["accepted"], answer.is_ok());
    fx.daemon.stop()
}

#[test]
fn decision_cancel_beats_a_late_accept() -> Result<()> {
    let mut fx = Fixture::start(None)?;
    let session = fx.session("hello")?;
    let (mut refine, turn, opened) = fx.asking(&session)?;
    rpc_request(
        &fx.state,
        "turn/cancel",
        json!({"session_id": session, "turn_id": turn}),
    )?;
    let mut key = json!({"session_id": session, "decision_id": opened["decision_id"]});
    key["accepted"] = json!(true);
    let late = rpc_request_raw(&fx.state, "decision/answer", key.clone())?.unwrap_err();
    assert_eq!(rpc_error_code(&late).as_deref(), Some("already_resolved"));
    key.as_object_mut().unwrap().remove("accepted");
    let resolution = rpc_request(&fx.state, "decision/get", key)?;
    assert_eq!(resolution["resolution"]["source"], "cancelled");
    assert_eq!(resolution["resolution"]["accepted"], false);
    refine.finish_turn(Some(&turn))?;
    assert!(!fx.memory().exists());
    fx.daemon.stop()
}

#[test]
fn decision_write_failure_neither_confirms_nor_runs_the_write() -> Result<()> {
    let mut fx = Fixture::start(None)?;
    let session = fx.session("hello")?;
    let (mut refine, turn, opened) = fx.asking(&session)?;
    let key = json!({"session_id": session, "decision_id": opened["decision_id"]});
    let mut request = key.clone();
    request["accepted"] = json!(true);
    request["remember"] = json!(true);
    let invalid = rpc_request_raw(&fx.state, "decision/answer", request.clone())?.unwrap_err();
    assert_eq!(rpc_error_code(&invalid).as_deref(), Some("invalid"));
    request["remember"] = json!(false);
    Connection::open(fx.state.join("history.db"))?.execute_batch(
        "CREATE TRIGGER reject_resolution BEFORE INSERT ON events WHEN NEW.kind='decision_resolved'
         BEGIN SELECT RAISE(ABORT, 'decision write failed'); END;",
    )?;
    let failed = rpc_request_raw(&fx.state, "decision/answer", request)?.unwrap_err();
    assert_eq!(rpc_error_code(&failed).as_deref(), Some("failed"));
    refine.finish_turn(Some(&turn))?;
    assert_eq!(
        rpc_request(&fx.state, "decision/get", key)?,
        json!({"resolution": null})
    );
    assert!(!fx.memory().exists());
    fx.daemon.stop()
}

#[test]
fn bridge_an_unanswered_decision_times_out_with_a_recorded_origin() -> Result<()> {
    let mut fx = Fixture::start(Some(
        "[decisions.write]\ntimeout = \"1s\"\non_timeout = \"accept\"\n",
    ))?;
    let session = fx.session("hello")?;
    let (mut refine, _, opened) = fx.asking(&session)?;
    assert_eq!(opened["on_timeout"], "accept");
    let soon = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64;
    assert!(
        opened["expires_at"].as_u64().is_some_and(|at| at > soon),
        "{opened}"
    );

    // Nobody answers: after the timeout the daemon accepts and says so.
    let resolved = refine.event("decision_resolved")?;
    assert_eq!(resolved["payload"]["accepted"], true, "{resolved}");
    assert_eq!(resolved["payload"]["source"], "timeout");
    assert_eq!(resolved["payload"]["on_timeout"], "accept");
    assert_eq!(resolved["payload"]["origin"], json!({"channel": "timeout"}));
    refine.finish_turn(None)?;
    assert_eq!(fs::read_to_string(fx.memory())?, "decided\n");

    fx.daemon.stop()
}

#[test]
fn bridge_a_decision_stays_open_after_its_initiator_disconnects() -> Result<()> {
    let mut fx = Fixture::start(None)?;
    let session = fx.session("hello")?;
    let (refine, turn, opened) = fx.asking(&session)?;
    drop(refine);

    let other = fx.connect()?;
    let decided = other.request(
        "decision/answer",
        json!({
            "session_id": session,
            "decision_id": opened["decision_id"],
            "accepted": true,
        }),
    )?;
    assert_eq!(decided["resolved"], true);
    wait_for_event(&fx.state, &session, &turn, "turn_finished")?;
    assert_eq!(fs::read_to_string(fx.memory())?, "decided\n");
    let resolved = session_events(&fx.state, &session)?
        .into_iter()
        .find(|event| event["kind"] == "decision_resolved")
        .ok_or("the decision has no resolution")?;
    assert_eq!(resolved["payload"]["accepted"], true, "{resolved}");

    fx.daemon.stop()
}

#[test]
fn bridge_a_repeated_client_msg_id_is_answered_from_the_first_run() -> Result<()> {
    let mut fx = Fixture::start(None)?;
    let turn = json!({
        "workspace": fx.workspace.display().to_string(),
        "model": "reconnect-test",
        "base_url": fx.gateway.base_url(),
        "turn": {"message": "once"},
        "client_msg_id": "om_1",
    });
    let first = fx.connect()?;
    let accepted = first.request("turn/start", turn.clone())?;
    assert!(accepted.get("duplicate").is_none(), "{accepted}");
    let session = accepted["session_id"].as_str().unwrap().to_owned();
    drop(first);

    // The same message again is answered with the first acceptance, and the
    // request completes immediately without starting a second turn.
    let again = fx.connect()?;
    let repeated = again.request("turn/start", turn)?;
    assert_eq!(repeated["duplicate"], true);
    assert_eq!(repeated["session_id"], accepted["session_id"]);
    assert_eq!(repeated["turn_id"], accepted["turn_id"]);

    // A queued message is recorded once for its id.
    let queue = json!({
        "session_id": session,
        "text": "later",
        "workspace": fx.workspace.display().to_string(),
        "client_msg_id": "om_2",
    });
    let conn = fx.connect()?;
    let queued = conn.request("inbox/queue", queue.clone())?;
    let conn = fx.connect()?;
    let repeated = conn.request("inbox/queue", queue)?;
    assert_eq!(repeated["duplicate"], true);
    assert_eq!(repeated["seq"], queued["seq"]);

    // Each message reached the model exactly once.
    let last_user = |request: &Value| {
        request["input"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .find(|item| item["role"] == "user")
            .and_then(|item| item["content"].as_str())
            .unwrap()
            .to_owned()
    };
    let request = fx.gateway.request(Duration::from_secs(10))?;
    assert_eq!(without_meter(&last_user(&request)), "once");
    fx.answer("done");
    let request = fx.gateway.request(Duration::from_secs(10))?;
    assert_eq!(without_meter(&last_user(&request)), "later");
    fx.answer("done");
    wait_until_idle(&fx.state, &session)?;
    let events = session_events(&fx.state, &session)?;
    let count = |kind: &str, text: &str| {
        events
            .iter()
            .filter(|event| event["kind"] == kind)
            .filter(|event| event["payload"]["text"] == text || event["payload"]["content"] == text)
            .count()
    };
    assert_eq!(count("inbox_queued", "later"), 1);
    assert_eq!(count("user_message", "once"), 1);
    assert_eq!(count("user_message", "later"), 1);

    fx.daemon.stop()
}

#[test]
fn bridge_a_request_from_an_origin_is_refused_unless_a_remote_allows_it() -> Result<()> {
    let root = TempDir::new()?;
    let home = root.path.join("home");
    let workspace = root.path.join("work");
    let second = root.path.join("second");
    let gone = root.path.join("gone");
    let other = root.path.join("other");
    let elsewhere = root.path.join("elsewhere");
    let state = root.path.join("state");
    for dir in [
        &home, &workspace, &second, &gone, &other, &elsewhere, &state,
    ] {
        fs::create_dir_all(dir)?;
    }
    // `workspace` and `second` are trusted, `gone` was trusted and then
    // removed, `other` is refused and `elsewhere` was never asked about.
    for (dir, action) in [
        (&workspace, "allow"),
        (&second, "allow"),
        (&gone, "allow"),
        (&other, "deny"),
    ] {
        let trusted = command(&home)
            .arg("--workspace")
            .arg(dir)
            .arg("--state-dir")
            .arg(&state)
            .args(["trust", action])
            .output()?;
        assert!(
            trusted.status.success(),
            "{}",
            String::from_utf8_lossy(&trusted.stderr)
        );
    }
    fs::remove_dir(&gone)?;
    let _ = command(&home)
        .arg("--state-dir")
        .arg(&state)
        .args(["daemon", "stop"])
        .output()?;
    let name = |path: &Path| {
        Ok::<String, Box<dyn std::error::Error>>(
            path.canonicalize()?.to_string_lossy().into_owned(),
        )
    };
    // A remote cannot pass a base_url, so the daemon's config names the gateway.
    let gateway = Gateway::start()?;
    let config = format!(
        "[model]\nname = \"reconnect-test\"\nbase_url = \"{}\"\n\
         [[remote]]\nchannel = \"feishu\"\nuser = \"ou_xxx\"\nallow = [\"read\", \"message\", \"decide\"]\n\
         [[remote]]\nchannel = \"feishu\"\nuser = \"ou_writer\"\nallow = [\"message\"]\n",
        gateway.base_url(),
    );
    let mut daemon = Daemon::configured(&home, &workspace, &state, &config)?;
    let socket = praxis::daemon::socket_path(&state);
    let phone = json!({"channel": "feishu", "user": "ou_xxx"});
    let turn = |workspace: &Path, origin: &Value| {
        json!({
            "workspace": workspace.display().to_string(),
            "model": "reconnect-test",
            "turn": {"message": "from the phone"},
            "origin": origin,
        })
    };
    // Every refused request gets `-32000` `denied` that says what is wrong.
    let refused = |method: &str, params: Value, expected: &str| -> Result<()> {
        let conn = TestConnection::connect(&socket)?;
        let err = conn.request_raw(method, params.clone()).unwrap_err();
        assert_eq!(
            rpc_error_code(&err).as_deref(),
            Some("denied"),
            "{method}: {err}"
        );
        let message = rpc_error_message(&err);
        assert!(message.contains(expected), "{method}: {message}");
        Ok(())
    };
    refused(
        "turn/start",
        turn(
            &workspace,
            &json!({"channel": "feishu", "user": "ou_someone_else"}),
        ),
        "not a configured remote",
    )?;
    refused(
        "control/apply",
        json!({
            "session_id": "none",
            "workspace": workspace.display().to_string(),
            "control": {"reload": {}},
            "origin": phone,
        }),
        "lacks required permission",
    )?;
    // `daemon/status` needs `read`; a remote with only `message` is refused.
    refused(
        "daemon/status",
        json!({"origin": {"channel": "feishu", "user": "ou_writer"}}),
        "lacks required permission",
    )?;
    refused("turn/start", turn(&elsewhere, &phone), "not admitted")?;
    refused("turn/start", turn(&other, &phone), "not admitted")?;
    refused(
        "sessions/list",
        json!({"workspace": other.display().to_string(), "origin": phone}),
        "not admitted",
    )?;
    refused(
        "workspace/list",
        json!({"origin": {"channel": "feishu", "user": "ou_writer"}}),
        "lacks required permission",
    )?;

    // The remote, like the local user, sees every trusted project.
    let mut trusted = vec![name(&workspace)?, name(&second)?];
    trusted.sort();
    let conn = TestConnection::connect(&socket)?;
    for params in [json!({"origin": phone}), json!({})] {
        let listed = conn.request("workspace/list", params)?;
        assert_eq!(listed, json!({"workspaces": trusted}));
    }

    // The admitted origin runs a message, and history says where it came from.
    let conn = TestConnection::connect(&socket)?;
    let accepted = conn.request("turn/start", turn(&workspace, &phone))?;
    let session = accepted["session_id"].as_str().unwrap().to_owned();
    gateway.respond(final_answer("done"))?;
    wait_until_idle(&state, &session)?;
    let events = session_events(&state, &session)?;
    for kind in ["turn_started", "user_message"] {
        let event = events
            .iter()
            .find(|event| event["kind"] == kind)
            .ok_or(kind)?;
        assert_eq!(event["payload"]["origin"], phone, "{kind}");
    }

    // `events/watch` from the same origin sees the admitted workspace and nothing else.
    let mut watch = TestConnection::connect(&socket)?;
    watch.rt.block_on(async {
        let sub = watch
            .client
            .subscribe::<_, WatchNotification>(
                "events/watch",
                json!({"origin": phone}),
                "events/unwatch",
            )
            .await?;
        watch.watch_sub = Some(sub);
        Ok::<_, Box<dyn std::error::Error>>(())
    })?;
    let frame = watch.read()?;
    assert_eq!(frame["kind"], "turn_started", "{frame}");
    assert_eq!(frame["session_id"], session);
    assert_eq!(frame["workspace"], name(&workspace)?);
    assert_eq!(watch.read()?["kind"], "turn_finished");
    let state_frame = watch.read()?;
    assert_eq!(state_frame["type"], "state");
    assert_eq!(state_frame["caught_up"], true);
    drop(watch);

    // A request without an origin is the local user, who is not limited.
    let conn = TestConnection::connect(&socket)?;
    let status = conn.rt.block_on(conn.client.daemon_status())?;
    assert!(status.pid > 0);

    daemon.stop()
}

#[test]
fn bridge_processes_start_and_stop_with_the_daemon() -> Result<()> {
    let root = TempDir::new()?;
    let home = root.path.join("home");
    let workspace = root.path.join("work");
    let state = root.path.join("state");
    for dir in [&home, &workspace, &state] {
        fs::create_dir_all(dir)?;
    }
    let pid_file = state.join("bridge.pid");
    let config = format!(
        "[[bridge]]\nname = \"probe\"\ncommand = \"sh\"\nenv = {{ PROBE = \"hello world\" }}\nargs = [\"-c\", \"echo started $PROBE; echo $$ > '{}'; exec sleep 60\"]\n\n[[bridge]]\nname = \"quick\"\nlogin_shell = false\ncommand = \"sh\"\nargs = [\"-c\", \"echo bye; exit 3\"]\n",
        pid_file.display()
    );
    let log = |name: &str| {
        fs::read_to_string(state.join(format!("bridge-{name}.log"))).unwrap_or_default()
    };
    let mut daemon = Daemon::configured(&home, &workspace, &state, &config)?;
    let pid = wait_for_pid(&pid_file, Duration::from_secs(10))?;
    wait_until(
        || log("probe").contains("started hello world"),
        "the probe to start",
    )?;
    wait_until(
        || log("quick").contains("bye"),
        "the quick bridge to write its log",
    )?;

    // `daemon stop` ends the bridges and reports them before the daemon leaves.
    let stopped = command(&home)
        .arg("--state-dir")
        .arg(&state)
        .args(["daemon", "stop"])
        .output()?;
    assert!(
        stopped.status.success(),
        "{}",
        String::from_utf8_lossy(&stopped.stderr)
    );
    let status = daemon.child.wait()?;
    assert!(status.success(), "{status}");
    wait_for_exit(pid, Duration::from_secs(1))?;
    let stderr = fs::read_to_string(state.join("test-daemon.stderr"))?;
    assert!(
        stderr.contains("bridge exited")
            && stderr.contains("bridge=quick")
            && stderr.contains("status=exit status: 3"),
        "{stderr}"
    );
    assert!(
        stderr.contains("bridge exited")
            && stderr.contains("bridge=probe")
            && stderr.contains("status=signal: 15 (SIGTERM)"),
        "{stderr}"
    );
    // One that exited while the daemon ran was not restarted.
    assert_eq!(log("quick").matches("bye").count(), 1);

    // A signal ends the daemon the same way.
    fs::remove_file(&pid_file)?;
    let mut daemon = Daemon::configured(&home, &workspace, &state, &config)?;
    let pid = wait_for_pid(&pid_file, Duration::from_secs(10))?;
    assert_eq!(
        unsafe { libc::kill(daemon.child.id() as libc::pid_t, libc::SIGTERM) },
        0
    );
    let status = daemon.child.wait()?;
    assert!(status.success(), "{status}");
    wait_for_exit(pid, Duration::from_secs(5))?;
    Ok(())
}

#[test]
fn bridge_exec_refuses_a_write_without_a_terminal_and_accepts_it_with_yes() -> Result<()> {
    let mut fx = Fixture::start(None)?;
    let session = fx.session("hello")?;
    // Standard input is an empty pipe, never a terminal.
    let run = |yes: bool| -> Result<Child> {
        let mut command = command(&fx.home);
        command
            .arg("--workspace")
            .arg(&fx.workspace)
            .arg("--state-dir")
            .arg(&fx.state)
            .args(["session", &session, "refine"]);
        if yes {
            command.arg("--yes");
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        drop(child.stdin.take());
        Ok(child)
    };
    let proposal = || json!({"files": [{"path": "MEMORY.md", "content": "decided\n"}]}).to_string();

    // Without a terminal the question is refused at once and the command fails.
    let refused = run(false)?;
    fx.gateway.request(Duration::from_secs(10))?;
    fx.gateway.respond(final_answer(&proposal()))?;
    let output = refused.wait_with_output()?;
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("refused MEMORY.md"), "{stderr}");
    assert!(!fx.memory().exists());

    // `--yes` answers every question with yes.
    let accepted = run(true)?;
    fx.gateway.request(Duration::from_secs(10))?;
    fx.gateway.respond(final_answer(&proposal()))?;
    let output = accepted.wait_with_output()?;
    assert!(output.status.success(), "{output:?}");
    assert_eq!(fs::read_to_string(fx.memory())?, "decided\n");

    // History holds one resolution per question, each without an origin.
    let resolved: Vec<bool> = session_events(&fx.state, &session)?
        .iter()
        .filter(|event| event["kind"] == "decision_resolved")
        .map(|event| {
            assert!(event["payload"].get("origin").is_none(), "{event}");
            event["payload"]["accepted"] == true
        })
        .collect();
    assert_eq!(resolved, [false, true]);

    fx.daemon.stop()
}

#[test]
fn bridge_a_turn_that_fails_before_its_last_event_still_records_its_end() -> Result<()> {
    let mut fx = Fixture::start(None)?;
    // Two turns give a compaction something to ask the model about.
    let session = fx.session("hello")?;
    fx.turn(&session)?;
    let mut compact = fx.connect()?;
    compact.subscribe_session(&session, last_seq(&fx.state, &session)?)?;
    assert_eq!(compact.read()?["type"], "state");
    let accepted = compact.request(
        "turn/start",
        json!({
            "workspace": fx.workspace.display().to_string(),
            "model": "reconnect-test",
            "base_url": fx.gateway.base_url(),
            "session_id": session,
            "turn": {"compact": {}},
        }),
    )?;
    fx.gateway.request(Duration::from_secs(10))?;
    // Closing the gateway fails the model request.
    fx.gateway.responses.take();
    let failed = compact.event("turn_failed")?;
    assert!(
        failed["payload"]["reason"]
            .as_str()
            .is_some_and(|reason| !reason.is_empty()),
        "{failed}"
    );
    wait_until_idle(&fx.state, &session)?;
    let events = session_events(&fx.state, &session)?;
    let turn = accepted["turn_id"].as_str().unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|event| event["turn_id"] == turn)
            .map(|event| event["kind"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["turn_started", "turn_failed"]
    );

    fx.daemon.stop()
}

fn daemon_status(home: &Path, state: &Path) -> Result<Value> {
    let output = command(home)
        .arg("--state-dir")
        .arg(state)
        .args(["daemon", "status", "--json"])
        .output()?;
    assert!(output.status.success(), "{output:?}");
    Ok(serde_json::from_slice(&output.stdout)?)
}

#[test]
fn daemon_status_reports_activity_resources_and_usage() -> Result<()> {
    let root = TempDir::new()?;
    let home = root.path.join("home");
    let workspace = root.path.join("work");
    let state = root.path.join("state");
    fs::create_dir_all(&home)?;
    fs::create_dir_all(&workspace)?;
    fs::create_dir_all(&state)?;

    let mut gateway = Gateway::start()?;
    let _daemon = Daemon::start(&home, &workspace, &state)?;
    let run = run_client(&home, &workspace, &state, &gateway.base_url())?;
    let (session, turn) = session_and_turn(run)?;
    let timeout = Duration::from_secs(10);
    gateway.request(timeout)?;
    gateway.respond(function_call("true"))?;
    gateway.request(timeout)?;

    // The turn waits on the model; the shell it started is a child process.
    let during = daemon_status(&home, &state)?;
    assert!(during["uptime_ms"].as_u64().unwrap() > 0);
    assert!(during["busy_ms"].as_u64().unwrap() > 0, "{during}");
    assert!(during["process"]["resident_bytes"].as_u64().unwrap() > 0);
    assert!(during["process"]["children"]["count"].as_u64().unwrap() >= 1);
    assert_eq!(during["counts"]["sessions_loaded"], 1);
    assert_eq!(during["counts"]["sessions_running"], 1);
    assert_eq!(during["counts"]["workspaces"], 1);
    assert_eq!(during["usage"][0]["window"], "1h");
    assert_eq!(during["usage"][0]["requests"], 1);
    let last = during["last_activity_at"].as_i64().unwrap();
    let busy = during["busy_ms"].as_u64().unwrap();
    thread::sleep(Duration::from_millis(80));
    let waiting = daemon_status(&home, &state)?;
    assert!(waiting["busy_ms"].as_u64().unwrap() > busy, "{waiting}");
    assert_eq!(waiting["last_activity_at"].as_i64(), Some(last));

    gateway.respond(final_answer("done"))?;
    wait_for_event(&state, &session, &turn, "turn_finished")?;
    let deadline = Instant::now() + Duration::from_secs(5);
    let after = loop {
        let after = daemon_status(&home, &state)?;
        if after["counts"]["sessions_running"] == 0 || Instant::now() >= deadline {
            break after;
        }
        thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(after["counts"]["sessions_running"], 0);
    assert!(after["last_activity_at"].as_i64().unwrap() >= after["started_at"].as_i64().unwrap());
    assert!(after["last_activity_at"].as_i64().unwrap() >= last);
    for window in after["usage"].as_array().unwrap() {
        assert_eq!(window["requests"], 2, "{window}");
    }
    let text = command(&home)
        .arg("--state-dir")
        .arg(&state)
        .args(["daemon", "status"])
        .output()?;
    let text = String::from_utf8_lossy(&text.stdout);
    assert!(text.contains("31d") && text.contains("process"), "{text}");
    let children = text
        .lines()
        .find(|line| line.trim_start().starts_with("children "))
        .unwrap_or_default();
    assert!(children.contains("virtual"), "{text}");
    Ok(())
}
