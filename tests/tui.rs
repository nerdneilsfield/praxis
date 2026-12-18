//! End-to-end tests drive the shipped CLI through a real pseudo-terminal.
use base64::{Engine, engine::general_purpose::STANDARD};
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{Read, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver},
    thread,
    time::{Duration, Instant},
};

#[path = "tui/board.rs"]
mod board;
#[path = "tui/conversation.rs"]
mod conversation;
#[path = "tui/decisions.rs"]
mod decisions;
#[path = "tui/inbox.rs"]
mod inbox;
#[path = "tui/jobs.rs"]
mod jobs;
#[path = "tui/keys.rs"]
mod keys;
#[path = "tui/layout.rs"]
mod layout;
#[path = "tui/models.rs"]
mod models;
#[path = "tui/tabs.rs"]
mod tabs;
#[path = "tui/todo.rs"]
mod todo;
#[path = "tui/turns.rs"]
mod turns;
#[path = "tui/watch.rs"]
mod watch;

const BIN: &str = env!("CARGO_BIN_EXE_praxis");
const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Default)]
struct Clipboard(String);

impl vt100::Callbacks for Clipboard {
    fn copy_to_clipboard(&mut self, _: &mut vt100::Screen, _: &[u8], data: &[u8]) {
        self.0 = String::from_utf8(STANDARD.decode(data).unwrap()).unwrap();
    }
}

struct Terminal {
    child: Box<dyn portable_pty::Child + Send + Sync>,
    master: Box<dyn portable_pty::MasterPty + Send>,
    input: Box<dyn Write + Send>,
    output: Receiver<Vec<u8>>,
    parser: vt100::Parser<Clipboard>,
    /// The last bytes written, in which a question to the terminal may be split.
    queries: Vec<u8>,
    /// All bytes written by the child to the PTY.
    raw: Vec<u8>,
}

impl Terminal {
    /// Feed what the program wrote to the screen, and answer the questions it
    /// asks the terminal: where the cursor is, and what the terminal is.
    fn feed(&mut self, buf: &[u8]) {
        self.raw.extend_from_slice(buf);
        self.parser.process(buf);
        self.queries.extend_from_slice(buf);
        let mut asked = |query: &[u8]| {
            let found = self.queries.windows(query.len()).position(|w| w == query);
            if let Some(at) = found {
                self.queries.drain(..at + query.len());
            }
            found.is_some()
        };
        let position = asked(b"\x1b[6n");
        let attributes = asked(b"\x1b[c");
        if position {
            let (row, column) = self.parser.screen().cursor_position();
            write!(self.input, "\x1b[{};{}R", row + 1, column + 1).unwrap();
        }
        if attributes {
            self.input.write_all(b"\x1b[?62;c").unwrap();
        }
        self.input.flush().unwrap();
        let keep = self.queries.len().saturating_sub(8);
        self.queries.drain(..keep);
    }

    /// The scrollback followed by the screen, one string per row.
    fn text(&mut self) -> String {
        for buf in self.output.try_iter().collect::<Vec<_>>() {
            self.feed(&buf);
        }
        let screen = self.parser.screen_mut();
        let width: u16 = screen.size().1.into();
        let mut rows = Vec::new();
        if !screen.alternate_screen() {
            screen.set_scrollback(usize::MAX);
            let oldest = screen.scrollback();
            for offset in (1..=oldest).rev() {
                screen.set_scrollback(offset);
                rows.extend(screen.rows(0, width).next());
            }
            screen.set_scrollback(0);
        }
        rows.extend(screen.rows(0, width));
        rows.iter()
            .map(|row| row.trim_end())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

struct Ui {
    root: tempfile::TempDir,
    workspace: PathBuf,
    state: PathBuf,
    size: PtySize,
    endpoint: Option<String>,
    terminal: Option<Terminal>,
    daemon: Option<Child>,
}

impl Ui {
    fn new(cols: u16, rows: u16) -> Self {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("work");
        let state = root.path().join("state");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&state).unwrap();
        // These tests read the scrollback, which the inline mode writes.
        fs::write(
            root.path().join("config.toml"),
            "[tui]\nfullscreen = false\n",
        )
        .unwrap();
        Self {
            root,
            workspace,
            state,
            endpoint: None,
            size: PtySize {
                rows,
                cols,
                ..Default::default()
            },
            terminal: None,
            daemon: None,
        }
    }
    fn root(&self) -> &Path {
        self.root.path()
    }
    fn workspace(&self) -> &Path {
        &self.workspace
    }
    fn state(&self) -> &Path {
        &self.state
    }

    fn environment(&self) -> Vec<(&str, std::ffi::OsString)> {
        vec![
            ("HOME", self.root().as_os_str().into()),
            ("PATH", env::var_os("PATH").unwrap()),
            ("TERM", "xterm-256color".into()),
            ("LANG", "en_US.UTF-8".into()),
            ("SSH_CONNECTION", "isolated-pty".into()),
            ("HTTPS_PROXY", "http://127.0.0.1:1".into()),
            ("NO_PROXY", "localhost,127.0.0.1".into()),
        ]
    }
    fn start(&mut self) {
        self.launch_daemon();
        self.open(None);
        self.wait_idle();
    }
    /// The daemon the terminals talk to, reading the configuration they read.
    fn launch_daemon(&mut self) {
        let daemon = Command::new(BIN)
            .env_clear()
            .envs(self.environment())
            .current_dir(&self.workspace)
            // The daemon reads the same configuration as the terminal, so
            // what the user set for decisions applies.
            .arg("--config")
            .arg(self.root().join("config.toml"))
            .arg("--state-dir")
            .arg(&self.state)
            .args(["daemon", "run"])
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        self.daemon = Some(daemon);
        let socket = praxis::daemon::socket_path(&self.state);
        let deadline = Instant::now() + TIMEOUT;
        while UnixStream::connect(&socket).is_err() {
            assert!(Instant::now() < deadline, "daemon did not listen");
            thread::sleep(Duration::from_millis(10));
        }
    }
    /// Stop the daemon and start it again, as `praxis daemon restart` does.
    fn restart_daemon(&mut self) {
        let stopped = Command::new(BIN)
            .env_clear()
            .envs(self.environment())
            .arg("--state-dir")
            .arg(&self.state)
            .args(["daemon", "stop"])
            .output()
            .unwrap();
        assert!(
            stopped.status.success(),
            "{}",
            String::from_utf8_lossy(&stopped.stderr)
        );
        if let Some(mut daemon) = self.daemon.take() {
            let _ = daemon.wait();
        }
        self.launch_daemon();
    }
    fn open(&mut self, session: Option<&str>) {
        let args: Vec<&str> = session.map_or_else(Vec::new, |id| vec!["--session", id]);
        self.open_args(&args);
    }
    fn open_args(&mut self, args: &[&str]) {
        // Trusted as the fixtures left it when the terminal opens.
        praxis::config::set_project_trust(&self.state, &self.workspace, true).unwrap();
        let mut cmd = CommandBuilder::new(BIN);
        cmd.env_clear();
        for (k, v) in self.environment() {
            cmd.env(k, v);
        }
        cmd.cwd(&self.workspace);
        if let Some(endpoint) = &self.endpoint {
            cmd.args(["--base-url", endpoint]);
        }
        cmd.arg("--config");
        cmd.arg(self.root().join("config.toml"));
        cmd.arg("--state-dir");
        cmd.arg(&self.state);
        cmd.args(args);
        self.spawn_pty(cmd);
    }
    fn spawn_pty(&mut self, cmd: CommandBuilder) {
        let pair = native_pty_system().openpty(self.size).unwrap();
        let child = pair.slave.spawn_command(cmd).unwrap();
        let mut reader = pair.master.try_clone_reader().unwrap();
        let input = pair.master.take_writer().unwrap();
        let (tx, output) = mpsc::channel();
        thread::spawn(move || {
            let mut buf = [0; 8192];
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
        self.terminal = Some(Terminal {
            child,
            master: pair.master,
            input,
            output,
            queries: Vec::new(),
            raw: Vec::new(),
            parser: vt100::Parser::new_with_callbacks(
                std::num::NonZeroU16::new(self.size.rows).unwrap(),
                std::num::NonZeroU16::new(self.size.cols).unwrap(),
                5000,
                Clipboard::default(),
            ),
        });
        self.wait("输入消息");
    }
    fn raw_output(&mut self) -> &[u8] {
        let _ = self.screen();
        &self.terminal.as_ref().unwrap().raw
    }
    fn resume(&mut self, id: &str) {
        self.terminal.take();
        self.open(Some(id));
        self.wait_idle();
    }
    fn send(&mut self, text: &str) {
        let input = &mut self.terminal.as_mut().unwrap().input;
        input.write_all(text.as_bytes()).unwrap();
        input.flush().unwrap();
    }
    fn enter(&mut self, text: &str) {
        self.send(&format!("{text}\r"));
    }
    /// The scrollback followed by the screen.
    fn screen(&mut self) -> String {
        self.terminal.as_mut().unwrap().text()
    }
    /// The last rows, where the bottom area is.
    fn bottom(&mut self) -> String {
        let screen = self.screen();
        let rows: Vec<&str> = screen.lines().collect();
        rows[rows.len().saturating_sub(self.size.rows as usize)..].join("\n")
    }
    #[track_caller]
    fn wait(&mut self, needle: &str) -> String {
        self.wait_for(|screen| screen.contains(needle), needle)
    }
    /// Wait for the status line to say the session is idle.
    #[track_caller]
    fn wait_idle(&mut self) -> String {
        self.wait_for(|screen| screen.contains("● 空闲"), "● 空闲")
    }
    #[track_caller]
    fn wait_for(&mut self, found: impl Fn(&str) -> bool, what: &str) -> String {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let screen = self.screen();
            if found(&screen) {
                return screen;
            }
            let t = self.terminal.as_mut().unwrap();
            let buf = t
                .output
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|err| {
                    let status = t.child.try_wait().ok().flatten();
                    let alt = t.parser.screen().alternate_screen();
                    panic!("expected {what:?} ({err:?}, alt={alt}, child={status:?})\n{screen}")
                });
            t.feed(&buf);
        }
    }
    /// Wait until the model is working: the status line says what it waits for.
    fn wait_busy(&mut self) {
        self.wait_for(
            |screen| {
                ["等待模型", "生成 ·", "执行 "]
                    .iter()
                    .any(|s| screen.contains(s))
            },
            "a busy status",
        );
    }
    fn resize(&mut self, cols: u16, rows: u16) {
        self.size = PtySize {
            rows,
            cols,
            ..Default::default()
        };
        let t = self.terminal.as_mut().unwrap();
        t.master.resize(self.size).unwrap();
        t.parser.screen_mut().set_size(
            std::num::NonZeroU16::new(rows).unwrap(),
            std::num::NonZeroU16::new(cols).unwrap(),
        );
    }
    fn clipboard(&mut self) -> String {
        self.screen();
        self.terminal.as_ref().unwrap().parser.callbacks().0.clone()
    }
    fn session(&self) -> String {
        rusqlite::Connection::open(self.state.join("history.db"))
            .unwrap()
            .query_row(
                "SELECT id FROM sessions WHERE parent_session IS NULL ORDER BY rowid DESC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .unwrap()
    }
    /// Send one JSON-RPC 2.0 request on a connection of the test's own and return the result.
    fn rpc<R: DeserializeOwned>(&self, method: &str, mut params: Value) -> R {
        if let Some(obj) = params.as_object_mut() {
            obj.entry("workspace".to_owned())
                .or_insert_with(|| json!(self.workspace().display().to_string()));
            // A request from an origin runs under the daemon's own config.
            if !obj.contains_key("origin") {
                obj.entry("config".to_owned()).or_insert_with(|| {
                    json!(self.root().join("config.toml").display().to_string())
                });
            }
        }
        let sock = praxis::daemon::socket_path(self.state());
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let client = praxis::rpc::client::RpcClient::connect_unix(
                &sock,
                "tui-test",
                env!("CARGO_PKG_VERSION"),
                None,
            )
            .await
            .unwrap();
            client.request(method, params).await.unwrap()
        })
    }
    /// `(seq, payload)` of the events of one kind that the daemon has written.
    fn events(&self, session: &str, kind: &str) -> Vec<(i64, serde_json::Value)> {
        let db = rusqlite::Connection::open(self.state.join("history.db")).unwrap();
        let mut statement = db
            .prepare("SELECT seq, payload FROM events WHERE session_id=?1 AND kind=?2 ORDER BY seq")
            .unwrap();
        statement
            .query_map([session, kind], |row| {
                let payload: String = row.get(1)?;
                Ok((row.get(0)?, serde_json::from_str(&payload).unwrap()))
            })
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }
    /// Wait until the daemon has written `count` events of one kind.
    fn wait_events(
        &self,
        session: &str,
        kind: &str,
        count: usize,
    ) -> Vec<(i64, serde_json::Value)> {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let events = self.events(session, kind);
            if events.len() >= count {
                return events;
            }
            assert!(Instant::now() < deadline, "no {kind} x{count}: {events:?}");
            thread::sleep(Duration::from_millis(20));
        }
    }
    fn wait_exit(&mut self) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(status) = self.terminal.as_mut().unwrap().child.try_wait().unwrap() {
                assert!(status.success());
                self.terminal.take();
                return;
            }
            assert!(
                Instant::now() < deadline,
                "TUI did not exit: {}",
                self.screen()
            );
            thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Ui {
    fn drop(&mut self) {
        self.terminal.take();
        if let Some(daemon) = &mut self.daemon {
            let _ = daemon.kill();
            let _ = daemon.wait();
        }
    }
}
