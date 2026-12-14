mod common;

use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::net::{UnixListener, UnixStream},
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, Receiver, Sender, TryRecvError},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new() -> Result<Self> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        // macOS limits a Unix socket path to 104 bytes. The default temporary
        // directory is longer than that once the state directory is appended.
        let path = PathBuf::from(format!(
            "/tmp/prx-{}-{}-{}",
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

fn command(home: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_praxis"));
    cmd.env("HOME", home)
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
    let output = responses
        .recv()
        .map_err(|_| "the test dropped the response channel")?;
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
        let child = command(home)
            .arg("--workspace")
            .arg(workspace)
            .arg("--state-dir")
            .arg(state)
            .arg("daemon")
            .arg("run")
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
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
        .arg("--model")
        .arg("reconnect-test")
        .arg("--base-url")
        .arg(base_url);
    if let Some(session) = session {
        command.arg("--session").arg(session);
    }
    Ok(command
        .arg("run")
        .arg(prompt)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?)
}

fn session_command(
    home: &Path,
    workspace: &Path,
    state: &Path,
    base_url: &str,
    session: &str,
    action: &str,
) -> Result<Child> {
    let mut child = command(home);
    child
        .arg("--workspace")
        .arg(workspace)
        .arg("--state-dir")
        .arg(state)
        .arg("--model")
        .arg("reconnect-test")
        .arg("--base-url")
        .arg(base_url);
    Ok(child
        .args(["session", action, session])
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
        .args(["session", "attach"])
        .arg(session)
        .arg("--after")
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
        .args(["session", "cancel"])
        .arg(session)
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
    reader: BufReader<UnixStream>,
    writer: UnixStream,
}

impl TestConnection {
    fn connect(path: &Path) -> Result<Self> {
        let stream = UnixStream::connect(path)?;
        Ok(Self {
            reader: BufReader::new(stream.try_clone()?),
            writer: stream,
        })
    }

    fn send(&mut self, value: Value) -> Result<()> {
        serde_json::to_writer(&mut self.writer, &value)?;
        self.writer.write_all(b"\n")?;
        self.writer.flush()?;
        Ok(())
    }

    fn read(&mut self) -> Result<Value> {
        let mut line = String::new();
        if self.reader.read_line(&mut line)? == 0 {
            return Err("daemon closed the socket".into());
        }
        Ok(serde_json::from_str(&line)?)
    }
}

/// The turn has been answered, but the session is only free again once the
/// daemon has closed it. A run submitted before that is refused as busy.
fn wait_until_idle(state: &Path, session: &str) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let subscribed = first_frame(
            state,
            json!({"op": "attach", "session_id": session, "after": last_seq(state, session)?}),
        )?;
        if subscribed["busy"] == false {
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
fn run_without_daemon_stays_in_process() -> Result<()> {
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
        .arg("--model")
        .arg("reconnect-test")
        .arg("--base-url")
        .arg(gateway.base_url())
        .arg("run")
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
    let active = control("sessions")?;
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
    let lines = first_attach_events(first, &gateway, final_answer("done"), 5)?;
    let seqs = event_seqs(lines.iter().map(String::as_str))?;
    assert_eq!(seqs, (1..=8).collect::<Vec<_>>());
    let marker = fs::read_to_string(workspace.join("marker"))?;
    assert_eq!(marker.matches("run").count(), 1);

    let second = attach(&home, &workspace, &state, &session, 8)?;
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
    assert_eq!(seqs, (1..=8).collect::<Vec<_>>());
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
        "add; basename \"$PWD\"; praxis session context >/dev/null",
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
    call[0]["arguments"]=json!({"code":"await asyncio.sleep(0)\nprint(n+1)\nsubprocess.check_output(['praxis','session','context'])"}).to_string().into();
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

    let run = run_client(&home, &workspace, &state, &gateway.base_url())?;
    let (session, _) = session_and_turn(run)?;
    let request = gateway.request(Duration::from_secs(10))?;
    assert_eq!(request["model"], "reconnect-test");
    gateway.respond(function_call("printf 0123456789 > data.txt"))?;
    let request = gateway.request(Duration::from_secs(10))?;
    assert_eq!(request["input"].as_array().map(Vec::len), Some(3));
    assert_meter_status(&request);
    gateway.respond(final_answer("done"))?;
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

    let context = session_command(
        &home,
        &workspace,
        &state,
        &gateway.base_url(),
        &session,
        "context",
    )?;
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

    let compact = session_command(
        &home,
        &workspace,
        &state,
        &gateway.base_url(),
        &session,
        "compact",
    )?;
    let request = gateway.request(Duration::from_secs(10))?;
    assert_eq!(request["tool_choice"], "none");
    let mut listener = TestConnection::connect(&praxis::daemon::socket_path(&state))?;
    listener
        .send(json!({"op":"attach","session_id":session,"after":last_seq(&state,&session)?}))?;
    let frame = listener.read()?;
    assert_eq!(frame["busy"], true);
    assert!(frame["turn_id"].is_string());
    for action in ["context", "usage", "fork"] {
        let query = session_command(
            &home,
            &workspace,
            &state,
            &gateway.base_url(),
            &session,
            action,
        )?;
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
    let compact = session_command(
        &home,
        &workspace,
        &state,
        &gateway.base_url(),
        &session,
        "compact",
    )?;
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

    let mut raw = TestConnection::connect(&praxis::daemon::socket_path(&state))?;
    raw.send(json!({
        "op": "run",
        "workspace": workspace.display().to_string(),
        "model": "reconnect-test",
        "base_url": gateway.base_url(),
        "session_id": session,
        "command": "context",
    }))?;
    let accepted = raw.read()?;
    assert_eq!(accepted["type"], "accepted");
    let result = raw.read()?;
    assert_eq!(result["type"], "result");
    let text = result["text"].as_str().unwrap_or_default();
    assert!(text.contains("context ~"), "{text}");
    assert!(matches!(
        gateway.requests.try_recv(),
        Err(TryRecvError::Empty)
    ));

    let events = session_events(&state, &session)?;
    assert_eq!(
        events
            .iter()
            .filter(|event| event["kind"] == "turn_started")
            .count(),
        0
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event["kind"] == "turn_finished")
            .count(),
        2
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
    assert_eq!(seqs, (1..=5).collect::<Vec<_>>());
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
        .arg("trust")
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
    gateway.respond(function_call("praxis delegate 'inspect from a child'"))?;

    let request = gateway.request(Duration::from_secs(10))?;
    assert_eq!(request["model"], "reconnect-test");
    assert_eq!(request["input"].as_array().map(Vec::len), Some(1));
    assert_eq!(
        without_meter(request["input"][0]["content"].as_str().unwrap()),
        "inspect from a child"
    );
    assert_meter_status(&request);
    gateway.respond(function_call(
        "cwd=$(pwd)\n\
         nested_err=$(praxis delegate 'too deep' 2>&1)\n\
         nested_rc=$?\n\
         mcp=$(praxis mcp list) || exit $?\n\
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
    let delegated: Value = serde_json::from_str(
        parent_shell["output"]
            .as_str()
            .ok_or("parent shell result has no output")?
            .trim(),
    )?;
    assert_eq!(delegated["answer"], "child result", "{delegated}");
    assert!(
        delegated["childSessionId"]
            .as_str()
            .is_some_and(|id| !id.is_empty()),
        "{delegated}"
    );
    assert_meter_status(&request);
    gateway.respond(final_answer("parent result"))?;
    wait_for_event(&state, &session, &first_turn, "turn_finished")?;

    let second = run_client_prompt_session(
        &home,
        &workspace,
        &state,
        &gateway.base_url(),
        Some(&session),
        "delegate until cancelled",
    )?;
    let (_, second_turn) = session_and_turn(second)?;
    let request = gateway.request(Duration::from_secs(10))?;
    assert_eq!(request["model"], "reconnect-test");
    gateway.respond(function_call("praxis delegate 'wait in the child'"))?;
    let request = gateway.request(Duration::from_secs(10))?;
    assert_eq!(
        without_meter(request["input"][0]["content"].as_str().unwrap()),
        "wait in the child"
    );
    assert_meter_status(&request);

    let cancelled = cancel_turn(&home, &workspace, &state, &session, &second_turn)?;
    assert!(
        cancelled.status.success(),
        "{}",
        String::from_utf8_lossy(&cancelled.stderr)
    );
    wait_for_event(&state, &session, &second_turn, "turn_cancelled")?;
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
             api_key_env='PRAXIS_API_KEY'\n\n[execution]\ntimeout_ms=600\n",
            gateway.base_url()
        ),
    )?;
    let mut daemon = Daemon::start(&home, &workspace, &state)?;

    let first = run_client_prompt(&home, &workspace, &state, &gateway.base_url(), "delegate")?;
    let (session, _) = session_and_turn(first)?;
    let _request = gateway.request(Duration::from_secs(10))?;
    let started = Instant::now();
    gateway.respond(function_call(
        "sleep 0.4; praxis delegate 'sleep in the child'",
    ))?;
    let child_request = gateway.request(Duration::from_secs(10))?;
    assert_eq!(
        without_meter(child_request["input"][0]["content"].as_str().unwrap()),
        "sleep in the child"
    );
    assert_meter_status(&child_request);
    gateway.respond(function_call("echo $$ > child.pid; exec sleep 5"))?;

    let parent_request = gateway.request(Duration::from_secs(10))?;
    assert!(
        started.elapsed() < Duration::from_millis(900),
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
        .args(["session", "list"])
        .output()?;
    assert!(
        listed.status.success(),
        "{}",
        String::from_utf8_lossy(&listed.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&listed.stdout).trim(), session);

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
        .arg("trust")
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
        "praxis process start 'echo $$ > process-parent.pid; sleep 30 & echo $! > process-child.pid; wait' >/dev/null || exit $?\n\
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
    undo.send(
        json!({"op":"undo","workspace":workspace.display().to_string(),"session_id":session}),
    )?;
    let preview = undo.read()?;
    assert_eq!(preview["type"], "undo_confirm", "{preview}");
    assert!(preview["preview"].as_str().unwrap().contains("second.pid"));
    undo.send(json!({"type":"answer","accepted":true}))?;
    let result = undo.read()?;
    assert_eq!(result["type"], "result", "{result}");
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
    refine.send(json!({
        "op": "run",
        "workspace": workspace.display().to_string(),
        "model": "reconnect-test",
        "base_url": gateway.base_url(),
        "session_id": session,
        "command": {"refine":{"global":false}},
    }))?;
    let accepted = refine.read()?;
    assert_eq!(accepted["type"], "accepted");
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
    loop {
        let frame = refine.read()?;
        if frame["type"] == "confirm" {
            break;
        }
    }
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
        .arg("trust")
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
    attached.send(json!({"op": "attach", "session_id": session, "after": after}))?;
    let subscribed = attached.read()?;
    assert_eq!(subscribed["type"], "subscribed");
    assert_eq!(subscribed["busy"], true);
    assert_eq!(subscribed["turn_id"], second_turn);
    assert_eq!(attached.read()?["type"], "caught_up");
    gateway.delta("live")?;
    assert!(matches!(
        gateway.event("second delta")?,
        StreamEvent::DeltaSent
    ));
    let delta = attached.read()?;
    assert_eq!(delta["type"], "response.output_text.delta");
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
    let mut saw_cancelled = false;
    loop {
        let frame = attached.read()?;
        if frame["type"] == "event"
            && frame["turn_id"] == second_turn
            && frame["kind"] == "turn_cancelled"
        {
            saw_cancelled = true;
        }
        if frame["type"] == "idle" {
            break;
        }
    }
    assert!(saw_cancelled);

    let mut refine = TestConnection::connect(&praxis::daemon::socket_path(&state))?;
    refine.send(json!({
        "op": "run",
        "workspace": workspace.display().to_string(),
        "model": "reconnect-test",
        "base_url": gateway.base_url(),
        "session_id": session,
        "command": {"refine":{"global":false}},
    }))?;
    let accepted = refine.read()?;
    assert_eq!(accepted["type"], "accepted");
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
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("\"type\":\"response.output_text.delta\"")
            && stderr.contains("\"delta\":\"continued\""),
        "{stderr}"
    );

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
        .args(["session", "steer", &session, "keep ABI"])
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
        .args(["session", "steer", &session, "keep symbols"])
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
        .args(["session", "queue", &session, "build ARM package"])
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
        .args(["session", "steer", &session, "also check exports"])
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
        .args(["session", "queue", &session])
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
        .args(["session", "queue", &session, "old queued job"])
        .output()?;
    assert!(queued.status.success());
    let q_seq = parse_seq(&String::from_utf8_lossy(&queued.stdout))?;

    let steered = command(&home)
        .arg("--workspace")
        .arg(&workspace)
        .arg("--state-dir")
        .arg(&state)
        .args(["session", "steer", &session, "undelivered steer"])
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
            "redirect",
            &session,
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
        .args(["session", "redirect", &session, "check duplicate packaging"])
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

    // Redirected turn starts as t2 and can read t1's artifact via praxis output lines.
    let t2_req = gateway.request(Duration::from_secs(10))?;
    let last_user = t2_req["input"]
        .as_array()
        .unwrap()
        .last()
        .and_then(|item| item["content"].as_str())
        .map(without_meter)
        .unwrap_or_default();
    assert_eq!(last_user, "check duplicate packaging");
    gateway.respond(function_call(&format!("praxis output lines {artifact_id}")))?;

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
            .args(["session", "queue", &session])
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
        .args(["session", "queue", &session, "--drop", &s_seq.to_string()])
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
        .args(["session", "queue", &session, "after build"])
        .output()?;
    assert!(queued.status.success());
    let q_seq = parse_seq(&String::from_utf8_lossy(&queued.stdout))?;

    let steered = command(&home)
        .arg("--workspace")
        .arg(&workspace)
        .arg("--state-dir")
        .arg(&state)
        .args(["session", "steer", &session, "keep ABI"])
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
        .args(["session", "queue", &session])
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
        .args(["session", "steer", &session, "too late"])
        .output()?;
    assert!(!idle_steer.status.success());
    let idle_redirect = command(&home)
        .arg("--workspace")
        .arg(&workspace)
        .arg("--state-dir")
        .arg(&state)
        .args(["session", "redirect", &session, "too late"])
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
        .args(["session", "queue", &session, "rescheduled task"])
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

fn first_frame(state: &Path, request: Value) -> Result<Value> {
    let mut conn = TestConnection::connect(&praxis::daemon::socket_path(state))?;
    conn.send(request)?;
    conn.read()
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
    run.send(json!({
        "op": "run",
        "workspace": workspace_text,
        "model": "reconnect-test",
        "base_url": gateway.base_url(),
        "command": {"message": "start build"},
    }))?;
    let accepted = run.read()?;
    assert_eq!(accepted["type"], "accepted");
    assert_eq!(accepted["turn_id"], "t1");
    assert!(accepted["stats"].is_string(), "{accepted}");
    let session = accepted["session_id"].as_str().unwrap().to_owned();

    gateway.request(Duration::from_secs(10))?;
    gateway.respond(function_call(
        "echo $$ > build.pid; while [ ! -f go ]; do sleep 0.02; done",
    ))?;
    wait_for_pid(&workspace.join("build.pid"), Duration::from_secs(10))?;

    // Refusals happen before acceptance and write nothing.
    let steer_stale = first_frame(
        &state,
        json!({"op": "steer", "session_id": session, "text": "late", "turn_id": "t999"}),
    )?;
    assert_eq!(steer_stale["type"], "error");
    assert!(
        steer_stale["message"]
            .as_str()
            .unwrap()
            .contains("no matching active turn t999"),
        "{steer_stale}"
    );
    let cancel_stale = first_frame(
        &state,
        json!({"op": "cancel", "session_id": session, "turn_id": "t999"}),
    )?;
    assert_eq!(cancel_stale["type"], "error");
    for request in [
        json!({"op": "attach", "session_id": session, "after": -1}),
        json!({"op": "attach", "session_id": "NONEXISTENT", "after": 0}),
        json!({"op": "dismiss", "session_id": session, "seq": 9999, "workspace": workspace_text}),
    ] {
        assert_eq!(
            first_frame(&state, request.clone())?["type"],
            "error",
            "{request}"
        );
    }
    assert_eq!(count_events(&state, "inbox_steered"), 0);

    // A message queued while the turn runs gets a seq and no turn yet. Dismissing
    // it takes it out of the daemon's queue as well as out of the pending list.
    let queued = first_frame(
        &state,
        json!({
            "op": "queue", "session_id": session, "text": "never runs",
            "workspace": workspace_text, "model": "reconnect-test",
            "base_url": gateway.base_url(),
        }),
    )?;
    assert_eq!(queued["type"], "queued");
    assert!(queued["turn_id"].is_null(), "{queued}");
    let queued_seq = queued["seq"].as_i64().unwrap();
    let dismissed = first_frame(
        &state,
        json!({"op": "dismiss", "session_id": session, "seq": queued_seq, "workspace": workspace_text}),
    )?;
    assert_eq!(dismissed["type"], "dismissed");
    assert_eq!(dismissed["seq"], queued_seq);

    let steered = first_frame(
        &state,
        json!({"op": "steer", "session_id": session, "text": "keep ABI", "turn_id": "t1"}),
    )?;
    assert_eq!(steered["type"], "steered");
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

    // The submitting connection sees the frames in the order of daemon.md.
    let mut types = Vec::new();
    loop {
        let frame = run.read()?;
        let kind = frame["type"].as_str().unwrap().to_owned();
        types.push(kind.clone());
        if kind == "idle" {
            break;
        }
    }
    let tail = &types[types.len() - 3..];
    assert_eq!(tail, ["result", "selection", "idle"], "{types:?}");
    assert!(
        types[..types.len() - 3]
            .iter()
            .all(|kind| kind == "event" || kind == "response.output_text.delta"),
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
            "op": "queue", "session_id": session, "text": text,
            "workspace": workspace_text, "model": "reconnect-test",
            "base_url": base_url,
        });
        if let Some(seq) = replaces {
            request["replaces"] = json!(seq);
        }
        first_frame(&state, request)
    };
    let draft = send_queue("first draft", None)?["seq"].as_i64().unwrap();

    // A message that is not pending is refused and nothing is written.
    let missing = send_queue("x", Some(9999))?;
    assert_eq!(missing["type"], "error", "{missing}");
    assert_eq!(count_events(&state, "inbox_queued"), 1);
    assert_eq!(count_events(&state, "inbox_dismissed"), 0);

    // Editing a queued message: the old one is dismissed first, then the new
    // one is recorded with `replaces`.
    let edited = send_queue("second draft", Some(draft))?;
    assert_eq!(edited["type"], "queued", "{edited}");
    assert_eq!(edited["replaces"], draft);
    let edited_seq = edited["seq"].as_i64().unwrap();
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
    assert_eq!(send_queue("again", Some(draft))?["type"], "error");
    assert_eq!(count_events(&state, "inbox_queued"), 2);

    // A steer is edited the same way, and only the new text reaches the model.
    let steer = |text: &str, replaces: Option<i64>| {
        let mut request = json!({"op": "steer", "session_id": session, "text": text});
        if let Some(seq) = replaces {
            request["replaces"] = json!(seq);
        }
        first_frame(&state, request)
    };
    let old = steer("old constraint", None)?["seq"].as_i64().unwrap();
    let new = steer("new constraint", Some(old))?;
    assert_eq!(new["type"], "steered", "{new}");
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
    let queued = first_frame(
        &state,
        json!({
            "op": "queue", "session_id": session, "text": "after build",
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
    let requeued = first_frame(
        &state,
        json!({
            "op": "queue", "session_id": session, "text": "after build", "replaces": paused,
            "workspace": workspace.display().to_string(), "model": "reconnect-test",
            "base_url": gateway.base_url(),
        }),
    )?;
    assert_eq!(requeued["type"], "queued", "{requeued}");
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

    // A daemon that accepts the turn, drops the connection, and only has the
    // failure in the history it replays to the reattached client.
    let listener = UnixListener::bind(praxis::daemon::socket_path(&state))?;
    let server = thread::spawn(move || -> std::io::Result<()> {
        for _ in 0..3 {
            let (stream, _) = listener.accept()?;
            let mut line = String::new();
            BufReader::new(stream.try_clone()?).read_line(&mut line)?;
            let request: Value = serde_json::from_str(&line)?;
            let mut stream = stream;
            let frames = match request["op"].as_str() {
                Some("status") => vec![
                    json!({"type": "status", "pid": 1, "version": "t", "build_match": true, "sessions": []}),
                ],
                Some("run") => vec![
                    json!({"type": "accepted", "session_id": "S", "turn_id": "t1", "stats": null}),
                ],
                _ => vec![
                    json!({"type": "subscribed", "session_id": "S", "busy": false, "turn_id": null}),
                    json!({"type": "event", "seq": 3, "turn_id": "t1", "kind": "turn_failed",
                           "payload": {"reason": "model exploded"}}),
                    json!({"type": "caught_up"}),
                ],
            };
            for frame in frames {
                writeln!(stream, "{frame}")?;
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
            "--model",
            "reconnect-test",
            "--base-url",
            "http://127.0.0.1:1",
        ])
        .args(["run", "hello"])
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
