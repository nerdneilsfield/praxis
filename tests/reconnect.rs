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
    let data = json!({
        "type": "response.completed",
        "response": {"status": "completed", "output": output}
    });
    let body = format!("event: response.completed\ndata: {data}\n\n");
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    )?;
    stream.flush()?;
    Ok(())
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
            .arg("start")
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
    let path = state.join("daemon.sock");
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
    Ok(command(home)
        .arg("--workspace")
        .arg(workspace)
        .arg("--state-dir")
        .arg(state)
        .arg("--model")
        .arg("reconnect-test")
        .arg("--base-url")
        .arg(base_url)
        .arg("run")
        .arg("say done")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?)
}

fn session_and_turn(mut child: Child) -> Result<String> {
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
        if line.starts_with("turn ") && session.is_some() {
            let _ = child.kill();
            let _ = child.wait();
            let _ = reader.join();
            return Ok(session.unwrap_or_default());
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
        .arg("attach")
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
        .arg("say done")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    let request = gateway.request(Duration::from_secs(10))?;
    assert_eq!(request["model"], "reconnect-test");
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

    let run = run_client(&home, &workspace, &state, &gateway.base_url())?;
    let session = session_and_turn(run)?;
    let request = gateway.request(Duration::from_secs(10))?;
    assert_eq!(request["model"], "reconnect-test");
    gateway.respond(function_call("await praxis.shell('echo run >> marker')"))?;

    let request = gateway.request(Duration::from_secs(10))?;
    assert_eq!(request["input"].as_array().map(Vec::len), Some(3));

    let first = attach(&home, &workspace, &state, &session, 0)?;
    let lines = first_attach_events(first, &gateway, final_answer("done"), 4)?;
    let seqs = event_seqs(lines.iter().map(String::as_str))?;
    assert_eq!(seqs, (1..=6).collect::<Vec<_>>());
    let marker = fs::read_to_string(workspace.join("marker"))?;
    assert_eq!(marker.matches("run").count(), 1);

    let second = attach(&home, &workspace, &state, &session, 6)?;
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
    assert_eq!(seqs, (1..=6).collect::<Vec<_>>());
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
    let session = session_and_turn(run)?;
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
    assert_eq!(seqs, (1..=4).collect::<Vec<_>>());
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
