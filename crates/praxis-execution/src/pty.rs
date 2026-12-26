//! Daemon-owned interactive PTY terminal manager.

use portable_pty::{Child, ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use praxis_protocol::protocol::TerminalInfo;
use std::{
    collections::{HashMap, VecDeque},
    fmt,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use tokio::sync::broadcast;

pub const MAX_TERMINALS: usize = 16;
/// Exited terminals stay listable, but the registry keeps only the newest few.
const MAX_EXITED_TERMINALS: usize = 16;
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
    registry: Weak<Mutex<PtyRegistry>>,
    slot_released: AtomicBool,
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
        let (emit_exit, exit_code) = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let emit = state.alive;
            if emit {
                state.alive = false;
            }
            (emit, state.exit_code)
        };
        self.release_slot();
        if emit_exit {
            let _ = self.tx.send(PtyChunk::Exit(exit_code));
        }
    }

    fn is_alive(&self) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.alive
    }

    fn release_slot(&self) {
        if self.slot_released.swap(true, Ordering::AcqRel) {
            return;
        }
        let Some(registry) = self.registry.upgrade() else {
            return;
        };
        let mut registry = registry.lock().unwrap_or_else(|e| e.into_inner());
        registry.active = registry.active.saturating_sub(1);
        evict_exited(&mut registry);
    }
}

fn evict_exited(registry: &mut PtyRegistry) {
    while registry
        .sessions
        .values()
        .filter(|session| !session.is_alive())
        .count()
        > registry.max_exited
    {
        let Some(oldest) = registry
            .sessions
            .iter()
            .filter(|(_, session)| !session.is_alive())
            .min_by_key(|(_, session)| session.created_seq)
            .map(|(id, _)| id.clone())
        else {
            break;
        };
        registry.sessions.remove(&oldest);
    }
}

struct PtyRegistry {
    sessions: HashMap<String, Arc<PtySession>>,
    creating: usize,
    active: usize,
    max_exited: usize,
    #[cfg(test)]
    peak_occupied: usize,
    #[cfg(test)]
    spawn_attempts: usize,
}

/// Reserves a terminal slot before any PTY or shell is created. Dropping an
/// uncommitted reservation releases the slot; committing transfers it to the
/// registered session, which releases it exactly once on close or exit.
struct SlotReservation<'a> {
    manager: &'a PtyManager,
    held: bool,
}

impl<'a> SlotReservation<'a> {
    fn acquire(manager: &'a PtyManager) -> PtyResult<Self> {
        let mut registry = manager.lock_registry();
        let occupied = registry.creating + registry.active;
        if occupied >= manager.limit {
            return Err(PtyError::Limit(format!(
                "maximum concurrent terminals reached ({})",
                manager.limit
            )));
        }
        registry.creating += 1;
        #[cfg(test)]
        {
            let occupied = registry.creating + registry.active;
            if occupied > registry.peak_occupied {
                registry.peak_occupied = occupied;
            }
        }
        Ok(Self {
            manager,
            held: true,
        })
    }

    fn commit(mut self, id: String, session: Arc<PtySession>) {
        let mut registry = self.manager.lock_registry();
        self.held = false;
        registry.creating = registry.creating.saturating_sub(1);
        registry.active += 1;
        registry.sessions.insert(id, session);
        evict_exited(&mut registry);
    }
}

impl Drop for SlotReservation<'_> {
    fn drop(&mut self) {
        if self.held {
            let mut registry = self.manager.lock_registry();
            registry.creating = registry.creating.saturating_sub(1);
        }
    }
}

/// Thread-safe registry of interactive PTY terminals owned by the daemon.
pub struct PtyManager {
    registry: Arc<Mutex<PtyRegistry>>,
    next_seq: AtomicU64,
    limit: usize,
}

impl Default for PtyManager {
    fn default() -> Self {
        Self::new()
    }
}

impl PtyManager {
    pub fn new() -> Self {
        Self::with_limits(MAX_TERMINALS, MAX_EXITED_TERMINALS)
    }

    #[cfg(test)]
    fn with_limit(limit: usize) -> Self {
        Self::with_limits(limit, MAX_EXITED_TERMINALS)
    }

    fn with_limits(limit: usize, max_exited: usize) -> Self {
        Self {
            registry: Arc::new(Mutex::new(PtyRegistry {
                sessions: HashMap::new(),
                creating: 0,
                active: 0,
                max_exited,
                #[cfg(test)]
                peak_occupied: 0,
                #[cfg(test)]
                spawn_attempts: 0,
            })),
            next_seq: AtomicU64::new(1),
            limit,
        }
    }

    fn lock_registry(&self) -> MutexGuard<'_, PtyRegistry> {
        self.registry.lock().unwrap_or_else(|e| e.into_inner())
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
        let reservation = SlotReservation::acquire(self)?;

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

        #[cfg(test)]
        {
            self.lock_registry().spawn_attempts += 1;
        }
        let child = pair.slave.spawn_command(cmd).map_err(|e| {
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
            registry: Arc::downgrade(&self.registry),
            slot_released: AtomicBool::new(false),
        });
        reservation.commit(id.clone(), Arc::clone(&session));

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
                let emit_exit = {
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
                        true
                    } else {
                        false
                    }
                };
                flush_session.release_slot();
                if emit_exit {
                    let _ = flush_session.tx.send(PtyChunk::Exit(exit_code));
                }
            })
            .map_err(|e| {
                self.lock_registry().sessions.remove(&id);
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
                self.lock_registry().sessions.remove(&id);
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
            let registry = self.lock_registry();
            registry.sessions.values().cloned().collect()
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
            let mut registry = self.lock_registry();
            registry.sessions.remove(terminal_id)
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
            let mut registry = self.lock_registry();
            registry.sessions.drain().map(|(_, s)| s).collect()
        };
        if !sessions.is_empty() {
            tracing::info!(count = sessions.len(), "shutting down PTY terminals");
        }
        for session in sessions {
            session.terminate();
        }
    }

    fn get(&self, terminal_id: &str) -> PtyResult<Arc<PtySession>> {
        let registry = self.lock_registry();
        registry
            .sessions
            .get(terminal_id)
            .cloned()
            .ok_or_else(|| PtyError::NotFound(format!("unknown terminal {terminal_id}")))
    }

    #[cfg(test)]
    fn counts(&self) -> (usize, usize, usize, usize) {
        let registry = self.lock_registry();
        (
            registry.peak_occupied,
            registry.spawn_attempts,
            registry.active,
            registry.creating,
        )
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
    use super::{COALESCE_MAX_BYTES, MAX_TERMINALS, PtyChunk, PtyError, PtyManager, coalesce_loop};
    use std::{
        path::PathBuf,
        sync::{Arc, Barrier, mpsc},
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
    fn failed_and_closed_creates_release_their_reserved_slot() {
        let mgr = PtyManager::with_limit(1);
        let missing = PathBuf::from("/definitely/missing/praxis-pty-workspace");
        for _ in 0..3 {
            assert!(matches!(
                mgr.create(missing.clone(), 80, 24, None),
                Err(PtyError::Invalid(_))
            ));
        }
        let (_, _, active, creating) = mgr.counts();
        assert_eq!((active, creating), (0, 0));

        let info = mgr
            .create(PathBuf::from("/tmp"), 80, 24, None)
            .expect("create");
        assert!(matches!(
            mgr.create(PathBuf::from("/tmp"), 80, 24, None),
            Err(PtyError::Limit(_))
        ));
        mgr.close(&info.terminal_id).expect("close");
        let (_, _, active, creating) = mgr.counts();
        assert_eq!((active, creating), (0, 0));

        let again = mgr
            .create(PathBuf::from("/tmp"), 80, 24, None)
            .expect("create after close");
        mgr.close(&again.terminal_id).expect("close");
    }

    #[test]
    fn concurrent_creates_reserve_before_spawn_and_cap_launches() {
        const REQUESTS: usize = 20;
        let mgr = Arc::new(PtyManager::new());
        let barrier = Arc::new(Barrier::new(REQUESTS));
        let handles: Vec<_> = (0..REQUESTS)
            .map(|_| {
                let mgr = Arc::clone(&mgr);
                let barrier = Arc::clone(&barrier);
                thread::spawn(move || {
                    barrier.wait();
                    mgr.create(PathBuf::from("/tmp"), 80, 24, Some("race".into()))
                        .map(|info| info.terminal_id)
                })
            })
            .collect();
        let mut admitted = Vec::new();
        let mut limited = 0;
        let mut other = 0;
        for handle in handles {
            match handle.join().expect("join create worker") {
                Ok(id) => admitted.push(id),
                Err(PtyError::Limit(_)) => limited += 1,
                Err(_) => other += 1,
            }
        }
        assert_eq!(admitted.len(), MAX_TERMINALS);
        assert_eq!(limited, REQUESTS - MAX_TERMINALS);
        assert_eq!(other, 0);
        let (peak, spawns, active, creating) = mgr.counts();
        assert_eq!(
            peak, MAX_TERMINALS,
            "peak occupancy includes reserved creators"
        );
        assert_eq!(
            spawns, MAX_TERMINALS,
            "rejected requests must not launch a shell"
        );
        assert_eq!((active, creating), (MAX_TERMINALS, 0));

        for id in admitted {
            mgr.close(&id).expect("close admitted terminal");
        }
        let (_, _, active, creating) = mgr.counts();
        assert_eq!((active, creating), (0, 0));
    }

    #[tokio::test]
    async fn process_exit_releases_the_slot_once() {
        let mgr = PtyManager::with_limit(1);
        let info = mgr
            .create(PathBuf::from("/tmp"), 80, 24, Some("exit-release".into()))
            .expect("create pty");
        let (_replay, alive, _exit_code, mut rx) =
            mgr.subscribe(&info.terminal_id).expect("subscribe");
        assert!(alive);
        mgr.write(&info.terminal_id, b"exit 0\n").expect("write");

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

        let (_, _, active, creating) = mgr.counts();
        assert_eq!(
            (active, creating),
            (0, 0),
            "exit returns the concurrency slot"
        );
        let next = mgr
            .create(PathBuf::from("/tmp"), 80, 24, Some("next".into()))
            .expect("create after exit");
        assert_eq!(mgr.list(None).len(), 2, "exited terminal stays listable");
        mgr.close(&info.terminal_id).expect("close exited");
        mgr.close(&next.terminal_id).expect("close next");
        let (_, _, active, creating) = mgr.counts();
        assert_eq!((active, creating), (0, 0));
    }

    #[tokio::test]
    async fn exited_terminal_retention_is_capped() {
        let mgr = PtyManager::with_limits(1, 1);
        let first = mgr
            .create(PathBuf::from("/tmp"), 80, 24, Some("first".into()))
            .expect("create first");
        let (_replay, alive, _exit_code, mut rx) =
            mgr.subscribe(&first.terminal_id).expect("subscribe first");
        assert!(alive);
        mgr.write(&first.terminal_id, b"exit 0\n")
            .expect("write first");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            assert!(!remaining.is_zero(), "timed out waiting for first exit");
            match tokio::time::timeout(remaining, rx.recv()).await {
                Ok(Ok(PtyChunk::Exit(_))) => break,
                Ok(Ok(PtyChunk::Output(_)))
                | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
                Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => break,
                Err(_) => panic!("timed out waiting for first exit"),
            }
        }
        assert_eq!(mgr.list(None).len(), 1);

        let second = mgr
            .create(PathBuf::from("/tmp"), 80, 24, Some("second".into()))
            .expect("create second");
        let (_replay, alive, _exit_code, mut rx) = mgr
            .subscribe(&second.terminal_id)
            .expect("subscribe second");
        assert!(alive);
        mgr.write(&second.terminal_id, b"exit 0\n")
            .expect("write second");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            assert!(!remaining.is_zero(), "timed out waiting for second exit");
            match tokio::time::timeout(remaining, rx.recv()).await {
                Ok(Ok(PtyChunk::Exit(_))) => break,
                Ok(Ok(PtyChunk::Output(_)))
                | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
                Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => break,
                Err(_) => panic!("timed out waiting for second exit"),
            }
        }

        let listed = mgr.list(None);
        assert_eq!(listed.len(), 1, "oldest exited terminal is evicted");
        assert_eq!(listed[0].terminal_id, second.terminal_id);
        assert!(mgr.snapshot_state(&first.terminal_id).is_none());
        assert!(mgr.snapshot_state(&second.terminal_id).is_some());
        mgr.close(&second.terminal_id).expect("close second");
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
