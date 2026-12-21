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
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use tokio::sync::broadcast;

pub const MAX_TERMINALS: usize = 16;
pub const SCROLLBACK_CAP: usize = 256 * 1024;
pub const MAX_WRITE_BYTES: usize = 64 * 1024;
const BROADCAST_CAP: usize = 256;
const COALESCE_WINDOW: Duration = Duration::from_millis(5);
const COALESCE_MAX_BYTES: usize = 64 * 1024;
const COALESCE_CHANNEL_CAP: usize = 128;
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
    pub session_id: Option<String>,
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
            session_id: self.session_id.clone(),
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
        self.create_for_session(workspace, cols, rows, title, None)
    }

    pub fn create_for_session(
        &self,
        workspace: PathBuf,
        cols: u16,
        rows: u16,
        title: Option<String>,
        session_id: Option<String>,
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
            .map_err(|e| {
                tracing::warn!(session_id = ?session_id, error = %e, "failed to open PTY");
                PtyError::Failed(format!("failed to open PTY: {e}"))
            })?;

        let mut reader = pair.master.try_clone_reader().map_err(|e| {
            tracing::warn!(session_id = ?session_id, error = %e, "failed to clone PTY reader");
            PtyError::Failed(format!("failed to clone PTY reader: {e}"))
        })?;
        let writer = pair.master.take_writer().map_err(|e| {
            tracing::warn!(session_id = ?session_id, error = %e, "failed to take PTY writer");
            PtyError::Failed(format!("failed to take PTY writer: {e}"))
        })?;

        let mut cmd = build_shell_command(&shell);
        cmd.cwd(&workspace);
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");

        let mut child = pair.slave.spawn_command(cmd).map_err(|e| {
            tracing::warn!(
                session_id = ?session_id,
                shell = %shell,
                workspace = %workspace.display(),
                error = %e,
                "failed to spawn PTY shell"
            );
            PtyError::Failed(format!("failed to spawn shell `{shell}`: {e}"))
        })?;
        drop(pair.slave);

        let child_pid = child.process_id();
        let killer = child.clone_killer();

        let id = format!("term-{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
        let created_seq = self.next_seq.fetch_add(1, Ordering::Relaxed);
        let (tx, _) = broadcast::channel(BROADCAST_CAP);
        let session = Arc::new(PtySession {
            id: id.clone(),
            session_id,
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

        let (chunk_tx, chunk_rx) = mpsc::sync_channel::<Vec<u8>>(COALESCE_CHANNEL_CAP);
        let child_slot: Arc<Mutex<Option<Box<dyn Child + Send + Sync>>>> =
            Arc::new(Mutex::new(Some(child)));

        let flush_session = Arc::clone(&session);
        let flush_child = Arc::clone(&child_slot);
        let flush_name = format!("pty-flush-{}", &id[..id.len().min(16)]);
        thread::Builder::new()
            .name(flush_name)
            .spawn(move || {
                coalesce_loop(chunk_rx, COALESCE_WINDOW, COALESCE_MAX_BYTES, |chunk| {
                    let mut state = flush_session
                        .state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    append_scrollback(&mut state.scrollback, &chunk);
                    let _ = flush_session.tx.send(PtyChunk::Output(chunk));
                });
                let exit_code = flush_child
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take()
                    .and_then(|mut child| child.wait().ok())
                    .map(|status| status.exit_code() as i32);
                let mut state = flush_session
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if state.alive {
                    state.alive = false;
                    state.exit_code = exit_code;
                    tracing::info!(
                        terminal_id = %flush_session.id,
                        session_id = ?flush_session.session_id,
                        exit_code = ?exit_code,
                        "PTY terminal exited"
                    );
                    let _ = flush_session.tx.send(PtyChunk::Exit(exit_code));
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
                PtyError::Failed(format!("failed to spawn PTY flusher thread: {e}"))
            })?;

        let read_id = id.clone();
        let thread_name = format!("pty-read-{}", &id[..id.len().min(16)]);
        thread::Builder::new()
            .name(thread_name)
            .spawn(move || {
                let mut buf = [0u8; 4096];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            if chunk_tx.send(buf[..n].to_vec()).is_err() {
                                break;
                            }
                        }
                        Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                        Err(err) => {
                            #[cfg(unix)]
                            if err.raw_os_error() == Some(libc::EIO) {
                                tracing::debug!(
                                    terminal_id = %read_id,
                                    error = %err,
                                    "PTY reader hangup"
                                );
                                break;
                            }
                            tracing::warn!(terminal_id = %read_id, error = %err, "PTY read failed");
                            break;
                        }
                    }
                }
                drop(chunk_tx);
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

        tracing::info!(
            terminal_id = %id,
            session_id = ?session.session_id,
            pid = ?child_pid,
            shell = %session.shell,
            cols,
            rows,
            workspace = %session.workspace.display(),
            "spawned PTY terminal"
        );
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
            .map_err(|e| {
                tracing::warn!(
                    terminal_id = %terminal_id,
                    bytes = bytes.len(),
                    error = %e,
                    "PTY write failed"
                );
                PtyError::Failed(format!("PTY write failed: {e}"))
            })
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
                .map_err(|e| {
                    tracing::warn!(
                        terminal_id = %terminal_id,
                        cols,
                        rows,
                        error = %e,
                        "PTY resize failed"
                    );
                    PtyError::Failed(format!("PTY resize failed: {e}"))
                })?;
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
        tracing::debug!(
            terminal_id = %terminal_id,
            session_id = ?session.session_id,
            "closing PTY terminal"
        );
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

    pub fn snapshot_state(&self, terminal_id: &str) -> Option<(Vec<u8>, bool, Option<i32>)> {
        let session = self.get(terminal_id).ok()?;
        let state = session.state.lock().unwrap_or_else(|e| e.into_inner());
        Some((
            state.scrollback.iter().copied().collect(),
            state.alive,
            state.exit_code,
        ))
    }

    pub fn snapshot_scrollback(&self, terminal_id: &str) -> Option<Vec<u8>> {
        self.snapshot_state(terminal_id).map(|(bytes, _, _)| bytes)
    }

    pub fn session_id(&self, terminal_id: &str) -> Option<String> {
        let session = self.get(terminal_id).ok()?;
        session.session_id.clone()
    }

    pub fn shutdown_all(&self) {
        let sessions: Vec<Arc<PtySession>> = {
            let mut map = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            map.drain().map(|(_, s)| s).collect()
        };
        if !sessions.is_empty() {
            tracing::info!(count = sessions.len(), "shutting down PTY terminals");
        }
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

fn coalesce_loop(
    rx: mpsc::Receiver<Vec<u8>>,
    window: Duration,
    max_bytes: usize,
    mut emit: impl FnMut(Vec<u8>),
) {
    let mut pending = Vec::new();
    let mut last_flush: Option<Instant> = None;
    loop {
        if pending.is_empty() {
            let Ok(chunk) = rx.recv() else {
                break;
            };
            if chunk.is_empty() {
                continue;
            }
            let now = Instant::now();
            if last_flush.is_none_or(|t| now.saturating_duration_since(t) >= window) {
                emit(chunk);
                last_flush = Some(now);
            } else {
                pending.extend_from_slice(&chunk);
                if pending.len() >= max_bytes {
                    emit(std::mem::take(&mut pending));
                    last_flush = Some(now);
                }
            }
        } else {
            let now = Instant::now();
            let remaining = match last_flush {
                Some(t) => window.saturating_sub(now.saturating_duration_since(t)),
                None => Duration::ZERO,
            };
            if remaining.is_zero() {
                emit(std::mem::take(&mut pending));
                last_flush = Some(now);
                continue;
            }
            match rx.recv_timeout(remaining) {
                Ok(chunk) => {
                    if chunk.is_empty() {
                        continue;
                    }
                    pending.extend_from_slice(&chunk);
                    if pending.len() >= max_bytes {
                        emit(std::mem::take(&mut pending));
                        last_flush = Some(Instant::now());
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    emit(std::mem::take(&mut pending));
                    last_flush = Some(Instant::now());
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    emit(std::mem::take(&mut pending));
                    break;
                }
            }
        }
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
    use super::{COALESCE_MAX_BYTES, PtyChunk, PtyManager, coalesce_loop};
    use std::{
        path::PathBuf,
        sync::mpsc,
        thread,
        time::{Duration, Instant},
    };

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

    #[tokio::test]
    async fn snapshot_state_tracks_running_and_exited_terminal() {
        let mgr = PtyManager::new();
        let info = mgr
            .create_for_session(
                PathBuf::from("/tmp"),
                80,
                24,
                Some("snap".into()),
                Some("sess-123".into()),
            )
            .expect("create pty");
        assert_eq!(
            mgr.session_id(&info.terminal_id).as_deref(),
            Some("sess-123")
        );

        let (_bytes, alive, exit_code) = mgr
            .snapshot_state(&info.terminal_id)
            .expect("snapshot running");
        assert!(alive);
        assert_eq!(exit_code, None);

        let (_replay, _alive, _exit_code, mut rx) = mgr.subscribe(&info.terminal_id).expect("sub");
        mgr.write(&info.terminal_id, b"echo SNAP_OK\nexit 0\n")
            .expect("write");

        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            assert!(!remaining.is_zero(), "timed out waiting for PTY exit");
            match tokio::time::timeout(remaining, rx.recv()).await {
                Ok(Ok(PtyChunk::Exit(_))) => break,
                Ok(Ok(PtyChunk::Output(_)))
                | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
                Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => break,
                Err(_) => panic!("timed out waiting for PTY exit"),
            }
        }

        let (bytes, alive, exit_code) = mgr
            .snapshot_state(&info.terminal_id)
            .expect("snapshot exited");
        assert!(!alive);
        assert_eq!(exit_code, Some(0));
        assert!(String::from_utf8_lossy(&bytes).contains("SNAP_OK"));

        mgr.close(&info.terminal_id).expect("close");
        assert!(mgr.snapshot_state(&info.terminal_id).is_none());
        assert!(mgr.session_id(&info.terminal_id).is_none());
    }

    #[test]
    fn coalescer_merges_burst_without_losing_bytes_and_flushes_on_disconnect() {
        let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(128);
        let handle = thread::spawn(move || {
            let mut frames = Vec::new();
            coalesce_loop(
                rx,
                Duration::from_millis(200),
                COALESCE_MAX_BYTES,
                |chunk| {
                    frames.push(chunk);
                },
            );
            frames
        });

        let mut expected = Vec::new();
        for i in 0u8..50 {
            let part = vec![i; 16];
            expected.extend_from_slice(&part);
            tx.send(part).expect("send");
        }
        let dropped_at = Instant::now();
        drop(tx);

        let frames = handle.join().expect("join coalescer");
        assert!(
            dropped_at.elapsed() < Duration::from_millis(150),
            "disconnect should flush promptly instead of waiting for window"
        );
        assert!(
            frames.len() <= 2,
            "expected burst to coalesce into <= 2 frames, got {}",
            frames.len()
        );
        let actual: Vec<u8> = frames.into_iter().flatten().collect();
        assert_eq!(actual, expected);
    }

    #[test]
    fn coalescer_flushes_when_max_bytes_reached() {
        let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(128);
        let handle = thread::spawn(move || {
            let mut frames = Vec::new();
            coalesce_loop(rx, Duration::from_secs(5), 64, |chunk| {
                frames.push(chunk);
            });
            frames
        });

        let mut expected = Vec::new();
        for i in 0u8..10 {
            let part = vec![i; 20];
            expected.extend_from_slice(&part);
            tx.send(part).expect("send");
        }
        drop(tx);

        let frames = handle.join().expect("join coalescer");
        assert!(
            frames.len() >= 3,
            "expected max_bytes cap to trigger intermediate flushes, got {}",
            frames.len()
        );
        let actual: Vec<u8> = frames.into_iter().flatten().collect();
        assert_eq!(actual, expected);
    }
}
