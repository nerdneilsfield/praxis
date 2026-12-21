//! Daemon-owned interactive PTY terminal manager.

use crate::rpc::types::TerminalInfo;
use portable_pty::{Child, ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::{
    collections::{HashMap, VecDeque},
    fmt,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    thread,
};
use tokio::sync::broadcast;

pub const MAX_TERMINALS: usize = 16;
pub const SCROLLBACK_CAP: usize = 256 * 1024;
pub const MAX_WRITE_BYTES: usize = 64 * 1024;
const BROADCAST_CAP: usize = 256;
const MIN_COLS: u16 = 10;
const MAX_COLS: u16 = 400;
const MIN_ROWS: u16 = 4;
const MAX_ROWS: u16 = 200;

/// Live chunk pushed to terminal subscribers.
#[derive(Debug, Clone)]
pub enum PtyChunk {
    Output(Vec<u8>),
    Exit(Option<i32>),
}

/// Structured PTY errors mapped cleanly to RPC error codes.
#[derive(Debug)]
pub enum PtyError {
    NotFound(String),
    Limit(String),
    Invalid(String),
    Failed(String),
}

impl fmt::Display for PtyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(m) | Self::Limit(m) | Self::Invalid(m) | Self::Failed(m) => {
                f.write_str(m)
            }
        }
    }
}

impl std::error::Error for PtyError {}

pub type PtyResult<T> = std::result::Result<T, PtyError>;
pub type PtySubscribeSnapshot = (Vec<u8>, bool, Option<i32>, broadcast::Receiver<PtyChunk>);

struct PtyState {
    scrollback: VecDeque<u8>,
    alive: bool,
    exit_code: Option<i32>,
    cols: u16,
    rows: u16,
}

struct PtySession {
    id: String,
    created_seq: u64,
    workspace: PathBuf,
    title: String,
    shell: String,
    #[cfg_attr(not(unix), allow(dead_code))]
    child_pid: Option<u32>,
    state: Mutex<PtyState>,
    tx: broadcast::Sender<PtyChunk>,
    master: Mutex<Option<Box<dyn MasterPty + Send>>>,
    writer: Mutex<Option<Box<dyn Write + Send>>>,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
}

impl PtySession {
    fn info(&self) -> TerminalInfo {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        TerminalInfo {
            terminal_id: self.id.clone(),
            workspace: self.workspace.display().to_string(),
            title: self.title.clone(),
            shell: self.shell.clone(),
            cols: state.cols,
            rows: state.rows,
            alive: state.alive,
            exit_code: state.exit_code,
        }
    }

    fn terminate(&self) {
        #[cfg(unix)]
        if let Some(pgid) = self
            .child_pid
            .and_then(|p| libc::pid_t::try_from(p).ok())
            .filter(|&p| p > 0)
        {
            unsafe {
                libc::kill(-pgid, libc::SIGHUP);
                libc::kill(-pgid, libc::SIGTERM);
            }
        }
        if let Ok(mut killer) = self.killer.lock() {
            let _ = killer.kill();
        }
        if let Ok(mut writer) = self.writer.lock() {
            *writer = None;
        }
        if let Ok(mut master) = self.master.lock() {
            *master = None;
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.alive {
            state.alive = false;
            let _ = self.tx.send(PtyChunk::Exit(state.exit_code));
        }
    }
}

/// Thread-safe registry of interactive PTY terminals owned by the daemon.
pub struct PtyManager {
    sessions: Mutex<HashMap<String, Arc<PtySession>>>,
    next_seq: AtomicU64,
}

impl Default for PtyManager {
    fn default() -> Self {
        Self::new()
    }
}

impl PtyManager {
    pub fn new() -> Self {
        Self {
            sessions: Mutex::new(HashMap::new()),
            next_seq: AtomicU64::new(1),
        }
    }

    pub fn create(
        &self,
        workspace: PathBuf,
        cols: u16,
        rows: u16,
        title: Option<String>,
    ) -> PtyResult<TerminalInfo> {
        {
            let map = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            if map.len() >= MAX_TERMINALS {
                return Err(PtyError::Limit(format!(
                    "maximum concurrent terminals reached ({MAX_TERMINALS})"
                )));
            }
        }

        let workspace = workspace
            .canonicalize()
            .map_err(|e| PtyError::Invalid(format!("invalid workspace: {e}")))?;
        if !workspace.is_dir() {
            return Err(PtyError::Invalid(format!(
                "workspace is not a directory: {}",
                workspace.display()
            )));
        }

        let cols = cols.clamp(MIN_COLS, MAX_COLS);
        let rows = rows.clamp(MIN_ROWS, MAX_ROWS);
        let shell = default_shell();
        let title = title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| {
                workspace
                    .file_name()
                    .and_then(|n| n.to_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("terminal")
                    .to_owned()
            });

        let pair = native_pty_system()
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| PtyError::Failed(format!("failed to open PTY: {e}")))?;

        let mut reader = pair
            .master
            .try_clone_reader()
            .map_err(|e| PtyError::Failed(format!("failed to clone PTY reader: {e}")))?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|e| PtyError::Failed(format!("failed to take PTY writer: {e}")))?;

        let mut cmd = build_shell_command(&shell);
        cmd.cwd(&workspace);
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");

        let mut child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| PtyError::Failed(format!("failed to spawn shell `{shell}`: {e}")))?;
        drop(pair.slave);

        let child_pid = child.process_id();
        let killer = child.clone_killer();

        let id = format!("term-{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
        let created_seq = self.next_seq.fetch_add(1, Ordering::Relaxed);
        let (tx, _) = broadcast::channel(BROADCAST_CAP);
        let session = Arc::new(PtySession {
            id: id.clone(),
            created_seq,
            workspace,
            title,
            shell,
            child_pid,
            state: Mutex::new(PtyState {
                scrollback: VecDeque::new(),
                alive: true,
                exit_code: None,
                cols,
                rows,
            }),
            tx,
            master: Mutex::new(Some(pair.master)),
            writer: Mutex::new(Some(writer)),
            killer: Mutex::new(killer),
        });

        {
            let mut map = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            if map.len() >= MAX_TERMINALS {
                drop(map);
                session.terminate();
                let _ = child.wait();
                return Err(PtyError::Limit(format!(
                    "maximum concurrent terminals reached ({MAX_TERMINALS})"
                )));
            }
            map.insert(id.clone(), Arc::clone(&session));
        }

        let child_slot: Arc<Mutex<Option<Box<dyn Child + Send + Sync>>>> =
            Arc::new(Mutex::new(Some(child)));
        let child_bg = Arc::clone(&child_slot);
        let session_bg = Arc::clone(&session);
        let thread_name = format!("pty-read-{}", &id[..id.len().min(16)]);
        thread::Builder::new()
            .name(thread_name)
            .spawn(move || {
                let mut buf = [0u8; 4096];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            let chunk = buf[..n].to_vec();
                            let mut state =
                                session_bg.state.lock().unwrap_or_else(|e| e.into_inner());
                            append_scrollback(&mut state.scrollback, &chunk);
                            let _ = session_bg.tx.send(PtyChunk::Output(chunk));
                        }
                        Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }
                let exit_code = child_bg
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take()
                    .and_then(|mut child| child.wait().ok())
                    .map(|status| status.exit_code() as i32);
                let mut state = session_bg.state.lock().unwrap_or_else(|e| e.into_inner());
                if state.alive {
                    state.alive = false;
                    state.exit_code = exit_code;
                    let _ = session_bg.tx.send(PtyChunk::Exit(exit_code));
                }
            })
            .map_err(|e| {
                self.sessions
                    .lock()
                    .unwrap_or_else(|err| err.into_inner())
                    .remove(&id);
                session.terminate();
                if let Some(mut child) = child_slot
                    .lock()
                    .unwrap_or_else(|err| err.into_inner())
                    .take()
                {
                    let _ = child.kill();
                    let _ = child.wait();
                }
                PtyError::Failed(format!("failed to spawn PTY reader thread: {e}"))
            })?;

        Ok(session.info())
    }

    pub fn list(&self, workspace_filter: Option<&Path>) -> Vec<TerminalInfo> {
        let filter = workspace_filter.map(|p| p.canonicalize().unwrap_or_else(|_| p.to_path_buf()));
        let mut sessions: Vec<Arc<PtySession>> = {
            let map = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            map.values().cloned().collect()
        };
        sessions.sort_by_key(|s| s.created_seq);
        sessions
            .into_iter()
            .filter(|s| filter.as_ref().is_none_or(|f| s.workspace == *f))
            .map(|s| s.info())
            .collect()
    }

    pub fn write(&self, terminal_id: &str, bytes: &[u8]) -> PtyResult<()> {
        if bytes.len() > MAX_WRITE_BYTES {
            return Err(PtyError::Limit(format!(
                "write exceeds maximum single-call size ({MAX_WRITE_BYTES} bytes)"
            )));
        }
        let session = self.get(terminal_id)?;
        let mut writer_guard = session.writer.lock().unwrap_or_else(|e| e.into_inner());
        let Some(writer) = writer_guard.as_mut() else {
            return Err(PtyError::Invalid("terminal is closed".into()));
        };
        writer
            .write_all(bytes)
            .and_then(|()| writer.flush())
            .map_err(|e| PtyError::Failed(format!("PTY write failed: {e}")))
    }

    pub fn resize(&self, terminal_id: &str, cols: u16, rows: u16) -> PtyResult<()> {
        let cols = cols.clamp(MIN_COLS, MAX_COLS);
        let rows = rows.clamp(MIN_ROWS, MAX_ROWS);
        let session = self.get(terminal_id)?;
        {
            let master_guard = session.master.lock().unwrap_or_else(|e| e.into_inner());
            let Some(master) = master_guard.as_ref() else {
                return Err(PtyError::Invalid("terminal is closed".into()));
            };
            master
                .resize(PtySize {
                    rows,
                    cols,
                    pixel_width: 0,
                    pixel_height: 0,
                })
                .map_err(|e| PtyError::Failed(format!("PTY resize failed: {e}")))?;
        }
        let mut state = session.state.lock().unwrap_or_else(|e| e.into_inner());
        state.cols = cols;
        state.rows = rows;
        Ok(())
    }

    pub fn close(&self, terminal_id: &str) -> PtyResult<()> {
        let session = {
            let mut map = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            map.remove(terminal_id)
        }
        .ok_or_else(|| PtyError::NotFound(format!("unknown terminal {terminal_id}")))?;
        session.terminate();
        Ok(())
    }

    pub fn subscribe(&self, terminal_id: &str) -> PtyResult<PtySubscribeSnapshot> {
        let session = self.get(terminal_id)?;
        let state = session.state.lock().unwrap_or_else(|e| e.into_inner());
        let replay: Vec<u8> = state.scrollback.iter().copied().collect();
        let alive = state.alive;
        let exit_code = state.exit_code;
        let rx = session.tx.subscribe();
        Ok((replay, alive, exit_code, rx))
    }

    pub fn snapshot_scrollback(&self, terminal_id: &str) -> Option<Vec<u8>> {
        let session = self.get(terminal_id).ok()?;
        let state = session.state.lock().unwrap_or_else(|e| e.into_inner());
        Some(state.scrollback.iter().copied().collect())
    }

    pub fn shutdown_all(&self) {
        let sessions: Vec<Arc<PtySession>> = {
            let mut map = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            map.drain().map(|(_, s)| s).collect()
        };
        for session in sessions {
            session.terminate();
        }
    }

    fn get(&self, terminal_id: &str) -> PtyResult<Arc<PtySession>> {
        let map = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        map.get(terminal_id)
            .cloned()
            .ok_or_else(|| PtyError::NotFound(format!("unknown terminal {terminal_id}")))
    }
}

impl Drop for PtyManager {
    fn drop(&mut self) {
        self.shutdown_all();
    }
}

fn append_scrollback(buf: &mut VecDeque<u8>, chunk: &[u8]) {
    if chunk.len() >= SCROLLBACK_CAP {
        buf.clear();
        buf.extend(&chunk[chunk.len() - SCROLLBACK_CAP..]);
        return;
    }
    let overflow = (buf.len() + chunk.len()).saturating_sub(SCROLLBACK_CAP);
    if overflow > 0 {
        buf.drain(..overflow);
    }
    buf.extend(chunk);
}

#[cfg(unix)]
fn default_shell() -> String {
    std::env::var("SHELL")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/bin/sh".to_owned())
}

#[cfg(windows)]
fn default_shell() -> String {
    std::env::var("COMSPEC")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "cmd.exe".to_owned())
}

fn build_shell_command(shell: &str) -> CommandBuilder {
    let mut cmd = CommandBuilder::new(shell);
    #[cfg(unix)]
    {
        let base = Path::new(shell)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        if matches!(base, "sh" | "bash" | "zsh" | "fish" | "ksh" | "dash") {
            cmd.arg("-l");
        }
    }
    cmd
}

#[cfg(test)]
mod tests {
    use super::{PtyChunk, PtyManager};
    use std::{path::PathBuf, time::Duration};

    #[tokio::test]
    async fn spawn_echo_and_exit_cleanly() {
        let mgr = PtyManager::new();
        let info = mgr
            .create(PathBuf::from("/tmp"), 80, 24, Some("test-shell".into()))
            .expect("create pty");
        assert!(info.alive);
        assert_eq!(info.title, "test-shell");

        let (replay, alive, exit_code, mut rx) = mgr.subscribe(&info.terminal_id).expect("sub");
        let mut output = replay;
        let mut exited = !alive;
        let mut final_code = exit_code;

        mgr.write(&info.terminal_id, b"echo PRAXIS_PTY_OK\nexit 0\n")
            .expect("write commands");

        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !exited {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            assert!(!remaining.is_zero(), "timed out waiting for PTY exit");
            match tokio::time::timeout(remaining, rx.recv()).await {
                Ok(Ok(PtyChunk::Output(bytes))) => output.extend_from_slice(&bytes),
                Ok(Ok(PtyChunk::Exit(code))) => {
                    exited = true;
                    final_code = code;
                }
                Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
                Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => break,
                Err(_) => panic!("timed out waiting for PTY output"),
            }
        }

        let text = String::from_utf8_lossy(&output);
        assert!(
            text.contains("PRAXIS_PTY_OK"),
            "expected PRAXIS_PTY_OK in PTY output, got: {text:?}"
        );
        assert_eq!(final_code, Some(0));
        mgr.close(&info.terminal_id).expect("close exited pty");
    }

    #[test]
    fn resize_and_close_updates_and_cleans_list() {
        let mgr = PtyManager::new();
        let info = mgr
            .create(PathBuf::from("/tmp"), 80, 24, None)
            .expect("create pty");
        assert_eq!(mgr.list(None).len(), 1);

        mgr.resize(&info.terminal_id, 120, 40).expect("resize");
        let listed = mgr.list(Some(PathBuf::from("/tmp").as_path()));
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].cols, 120);
        assert_eq!(listed[0].rows, 40);

        mgr.close(&info.terminal_id).expect("close");
        assert!(mgr.list(None).is_empty());
    }
}
