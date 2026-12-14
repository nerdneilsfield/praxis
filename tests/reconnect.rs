mod common;

use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::net::UnixStream,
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

fn function_call(code: &str) -> Value {
    json!([{
        "type": "function_call",
        "name": "execute",
        "call_id": "c1",
        "arguments": json!({"code": code}).to_string()
    }])
}

fn final_answer(text: &str) -> Value {
    json!([{
        "type": "message",
        "role": "assistant",
        "content": [{"type": "output_text", "text": text}]
    }])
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
    assert_eq!(request["input"][0]["content"], "/models");
    gateway.respond(function_call("await praxis.shell('echo run >> marker')"))?;
    let request = gateway.request(Duration::from_secs(10))?;
    assert_eq!(request["input"].as_array().map(Vec::len), Some(3));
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
    assert_eq!(request["input"][0]["content"], "/models");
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
    gateway.respond(function_call("await praxis.shell('echo run >> marker')"))?;

    let request = gateway.request(Duration::from_secs(10))?;
    assert_eq!(request["input"].as_array().map(Vec::len), Some(3));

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
    gateway.respond(function_call(
        "await praxis.shell('printf 0123456789 > data.txt')",
    ))?;
    let request = gateway.request(Duration::from_secs(10))?;
    assert_eq!(request["input"].as_array().map(Vec::len), Some(3));
    gateway.respond(final_answer("done"))?;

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
    assert_eq!(request["tools"][0]["name"], "execute");
    assert!(
        request
            .to_string()
            .contains("previous summary, new conversation")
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
        "session": session,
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
    gateway.respond(function_call(
        "await praxis.shell('echo run >> marker; sleep 2')",
    ))?;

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
    gateway.respond(function_call(
        "return await praxis.agent.delegate('inspect from a child');",
    ))?;

    let request = gateway.request(Duration::from_secs(10))?;
    assert_eq!(request["model"], "reconnect-test");
    assert_eq!(request["input"].as_array().map(Vec::len), Some(1));
    assert_eq!(request["input"][0]["content"], "inspect from a child");
    gateway.respond(function_call(
        "let nested;\
         try { await praxis.agent.delegate('too deep'); nested = 'allowed'; }\
         catch (error) { nested = String(error); }\
         return {cwd: process.cwd(), nested, mcp: await praxis.mcp.servers()};",
    ))?;

    let request = gateway.request(Duration::from_secs(10))?;
    let child_output = request["input"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|item| item["type"] == "function_call_output")
        .and_then(|item| item["output"].as_str())
        .ok_or("child request has no execution output")?;
    let child_output: Value = serde_json::from_str(child_output)?;
    assert_eq!(
        child_output["cwd"],
        workspace.canonicalize()?.to_str().unwrap()
    );
    assert_eq!(
        child_output["nested"],
        "Error: nested delegation is not allowed"
    );
    assert_eq!(child_output["mcp"], json!(["echo"]));
    gateway.respond(final_answer("child result"))?;

    let request = gateway.request(Duration::from_secs(10))?;
    let parent_output = request["input"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|item| item["type"] == "function_call_output")
        .and_then(|item| item["output"].as_str())
        .ok_or("parent request has no execution output")?;
    assert!(parent_output.contains("child result"), "{parent_output}");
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
    gateway.respond(function_call(
        "return await praxis.agent.delegate('wait in the child');",
    ))?;
    let request = gateway.request(Duration::from_secs(10))?;
    assert_eq!(request["input"][0]["content"], "wait in the child");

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
        "await new Promise(resolve => setTimeout(resolve, 400));\
         return await praxis.agent.delegate('sleep in the child');",
    ))?;
    let child_request = gateway.request(Duration::from_secs(10))?;
    assert_eq!(child_request["input"][0]["content"], "sleep in the child");
    gateway.respond(function_call(
        "return await praxis.shell('echo $$ > child.pid; exec sleep 5');",
    ))?;

    let attached = attach(&home, &workspace, &state, &session, 0)?;
    let output = run_with_timeout(attached, Duration::from_secs(3))?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        started.elapsed() < Duration::from_millis(900),
        "the parent waited {:?}",
        started.elapsed()
    );
    let parent_events = session_events(&state, &session)?;
    let timed_out = parent_events
        .iter()
        .find(|event| event["kind"] == "execution_finished")
        .and_then(|event| event["payload"]["error"].as_str())
        .ok_or("the parent execution has no timeout error")?;
    assert!(
        timed_out.contains("execute timeout after 600 ms"),
        "{timed_out}"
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
    fs::write(
        workspace.join(".praxis/project.toml"),
        "[check]\ncommand=['/bin/sh','-c','echo $$ > check.pid; sleep 30']\n\
         on='workspace_changed'\nrepair_rounds=0\n",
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
        "await praxis.process.start('echo $$ > process-parent.pid; sleep 30 & echo $! > process-child.pid; wait');\
         await praxis.shell('echo $$ > shell.pid; sleep 30 & echo $! > child.pid; wait')",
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
        "run a check",
    )?;
    let (next_session, second_turn) = session_and_turn(second)?;
    assert_eq!(next_session, session);
    let request = gateway.request(Duration::from_secs(10))?;
    assert_eq!(request["model"], "reconnect-test");

    let stale = cancel_turn(&home, &workspace, &state, &session, &first_turn)?;
    assert!(!stale.status.success());
    gateway.respond(function_call("await praxis.shell('echo changed > marker')"))?;
    let request = gateway.request(Duration::from_secs(10))?;
    assert_eq!(request["input"].as_array().map(Vec::len), Some(3));
    gateway.respond(final_answer("before check"))?;
    let check_pid = wait_for_pid(&workspace.join("check.pid"), Duration::from_secs(10))?;
    assert!(process_exists(check_pid));

    let cancelled = cancel_turn(&home, &workspace, &state, &session, &second_turn)?;
    assert!(
        cancelled.status.success(),
        "{}",
        String::from_utf8_lossy(&cancelled.stderr)
    );
    wait_for_exit(check_pid, Duration::from_secs(5))?;
    wait_for_event(&state, &session, &second_turn, "turn_cancelled")?;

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
        "session": session,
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
        "session": session,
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
