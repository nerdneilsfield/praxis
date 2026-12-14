//! End-to-end tests drive the shipped CLI through a real pseudo-terminal.
use base64::{Engine, engine::general_purpose::STANDARD};
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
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

#[path = "tui/conversation.rs"]
mod conversation;
#[path = "tui/inbox.rs"]
mod inbox;
#[path = "tui/keys.rs"]
mod keys;
#[path = "tui/models.rs"]
mod models;
#[path = "tui/turns.rs"]
mod turns;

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
    input: Box<dyn Write + Send>,
    output: Receiver<Vec<u8>>,
    parser: vt100::Parser<Clipboard>,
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
        fs::write(root.path().join("config.toml"), "").unwrap();
        praxis::config::set_project_trust(&state, &workspace, true).unwrap();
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
        let daemon = Command::new(BIN)
            .env_clear()
            .envs(self.environment())
            .current_dir(&self.workspace)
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
        self.open(None);
    }
    fn open(&mut self, session: Option<&str>) {
        let pair = native_pty_system().openpty(self.size).unwrap();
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
        if let Some(id) = session {
            cmd.args(["resume", id]);
        } else {
            cmd.arg("tui");
        }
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
            input,
            output,
            parser: vt100::Parser::new_with_callbacks(
                std::num::NonZeroU16::new(self.size.rows).unwrap(),
                std::num::NonZeroU16::new(self.size.cols).unwrap(),
                0,
                Clipboard::default(),
            ),
        });
        self.wait("Prompt");
    }
    fn resume(&mut self, id: &str) {
        self.terminal.take();
        self.open(Some(id));
    }
    fn send(&mut self, text: &str) {
        let input = &mut self.terminal.as_mut().unwrap().input;
        input.write_all(text.as_bytes()).unwrap();
        input.flush().unwrap();
    }
    fn enter(&mut self, text: &str) {
        self.send(&format!("{text}\r"));
    }
    fn screen(&mut self) -> String {
        let t = self.terminal.as_mut().unwrap();
        for buf in t.output.try_iter() {
            t.parser.process(&buf);
        }
        t.parser.screen().contents()
    }
    fn wait(&mut self, needle: &str) -> String {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let screen = self.screen();
            if screen.contains(needle) {
                return screen;
            }
            let t = self.terminal.as_mut().unwrap();
            let buf = t
                .output
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|_| panic!("expected {needle:?}\n{screen}"));
            t.parser.process(&buf);
        }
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
