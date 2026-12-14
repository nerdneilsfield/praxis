//! The local daemon: one thread per connection, one writer
//! thread per session, and a registry that keeps the subscribers and the
//! control handle of every session.

use crate::{
    ControlOp, Result, TurnOp, UndoApprover,
    agent::{Inbox, InboxMessage, Session},
    cancel::Cancellation,
    client,
    config::{CatalogUse, Config, Options},
    history::{self, Event},
    provider::chat::Chat,
    refine::Approver,
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs,
    io::{self, BufRead, BufReader, Write},
    os::unix::{
        fs::{FileTypeExt, MetadataExt, PermissionsExt},
        net::{UnixListener, UnixStream},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command as ProcessCommand, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::{Duration, Instant},
};

/// What a connection is sent, in the order the session produced it.
#[derive(Clone)]
pub(crate) enum Frame {
    Line(String),
    /// The last frame of a turn. The connection closes after it.
    End(String),
    /// A question for the terminal of the connection that submitted the
    /// command, with the channel its answer comes back on.
    Confirm {
        line: String,
        reply: Sender<bool>,
    },
}

/// The control handle of the turn that runs right now. The writer thread, the
/// registry and every connection share it, so a cancel or steer can reach a
/// turn that is waiting on the model or on a program.
pub(crate) struct Turn {
    pub id: String,
    cancellation: Cancellation,
    steerable: bool,
    accepting_steer: AtomicBool,
}

impl Turn {
    fn new(id: String, steerable: bool) -> Arc<Self> {
        Arc::new(Self {
            id,
            cancellation: Cancellation::new(),
            steerable,
            accepting_steer: AtomicBool::new(steerable),
        })
    }
}

struct Subscriber {
    id: u64,
    tx: Sender<Frame>,
    /// `true` for `turn` callers that end when their submitted turn finishes;
    /// `false` for `attach` callers that follow queued/redirected turns until idle.
    single_turn: bool,
}

#[derive(Default)]
struct Entry {
    subscribers: Vec<Subscriber>,
    active: Option<Arc<Turn>>,
    working: bool,
    undoing: bool,
    queue: VecDeque<InboxMessage>,
    steers: VecDeque<InboxMessage>,
    redirect: Option<InboxMessage>,
    /// Messages already taken out of the inbox for delivery. They can no
    /// longer be dismissed, even before their `user_message` is written.
    delivering: HashSet<i64>,
}

impl Entry {
    fn take_queued(&mut self) -> Option<InboxMessage> {
        let message = self.queue.pop_front()?;
        self.delivering.insert(message.seq);
        Some(message)
    }

    fn take_steers(&mut self) -> Vec<InboxMessage> {
        let steers: Vec<_> = self.steers.drain(..).collect();
        self.delivering
            .extend(steers.iter().map(|message| message.seq));
        steers
    }

    fn take_redirect(&mut self) -> Option<InboxMessage> {
        let message = self.redirect.take()?;
        self.delivering.insert(message.seq);
        Some(message)
    }

    /// Install a redirect and return the one it overrides.
    fn set_redirect(&mut self, message: InboxMessage) -> Option<InboxMessage> {
        self.redirect.replace(message)
    }

    fn ensure_undelivered(&self, id: &str, seq: i64) -> Result<()> {
        if self.delivering.contains(&seq) {
            return Err(format!("session {id} message seq {seq} is already delivered").into());
        }
        Ok(())
    }

    fn forget(&mut self, seq: i64) {
        self.queue.retain(|item| item.seq != seq);
        self.steers.retain(|item| item.seq != seq);
        if self.redirect.as_ref().is_some_and(|item| item.seq == seq) {
            self.redirect = None;
        }
    }
}

#[derive(Clone, Default)]
struct SessionSlot {
    kernels: Arc<Mutex<crate::runtime::Kernels>>,
    entry: Shared,
    /// Always acquired before `entry` when persisting an event and broadcasting it.
    event_lock: Arc<Mutex<()>>,
}

type Shared = Arc<Mutex<Entry>>;
type Registry = Arc<Mutex<HashMap<String, SessionSlot>>>;

static NEXT_SUBSCRIBER: AtomicU64 = AtomicU64::new(0);

/// A connection that receives the events of a session. Dropping it removes
/// the subscriber, so a connection that goes away leaves nothing behind.
struct Subscription {
    entry: Shared,
    id: u64,
}

impl Subscription {
    fn push(entry: &Shared, guard: &mut Entry, tx: Sender<Frame>, single_turn: bool) -> Self {
        let id = NEXT_SUBSCRIBER.fetch_add(1, Ordering::Relaxed);
        guard.subscribers.push(Subscriber {
            id,
            tx,
            single_turn,
        });
        Self {
            entry: Arc::clone(entry),
            id,
        }
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.entry
            .lock()
            .unwrap()
            .subscribers
            .retain(|sub| sub.id != self.id);
    }
}

struct DaemonInbox {
    entry: Shared,
    turn: Arc<Turn>,
}

impl Inbox for DaemonInbox {
    fn drain_steers(&mut self) -> Vec<InboxMessage> {
        let mut guard = self.entry.lock().unwrap();
        if guard
            .active
            .as_ref()
            .is_none_or(|active| !Arc::ptr_eq(active, &self.turn))
        {
            return Vec::new();
        }
        guard.take_steers()
    }

    fn close_or_drain(&mut self) -> Vec<InboxMessage> {
        let mut guard = self.entry.lock().unwrap();
        if guard
            .active
            .as_ref()
            .is_none_or(|active| !Arc::ptr_eq(active, &self.turn))
        {
            return Vec::new();
        }
        if !guard.steers.is_empty() {
            return guard.take_steers();
        }
        self.turn.accepting_steer.store(false, Ordering::Release);
        Vec::new()
    }
}

struct Work {
    op: TurnOp,
    source_seq: Option<i64>,
    turn: Arc<Turn>,
    confirm: Sender<Frame>,
}

pub fn socket_path(state: &Path) -> PathBuf {
    state.join("daemon.sock")
}

// The package version stays unchanged across local builds. Capture the
// executable identity before an upgrade can replace the file on disk.
pub(crate) fn build_id() -> Result<&'static str> {
    static ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    if let Some(id) = ID.get() {
        return Ok(id);
    }
    let file = std::env::current_exe()?.metadata()?;
    Ok(ID.get_or_init(|| {
        format!(
            "{}:{}:{}:{}",
            file.dev(),
            file.ino(),
            file.mtime(),
            file.mtime_nsec()
        )
    }))
}

/// Manage the daemon selected by this state directory and executable.
pub fn manage(state: &Path, action: &str) -> Result<String> {
    match action {
        "start" => {
            let (label, status) = ensure(state)?;
            Ok(format_status(label, &status))
        }
        "stop" => {
            if client::stop(state)? {
                wait_until_stopped(state)?;
                Ok("daemon stopped".into())
            } else {
                Ok("daemon is not running".into())
            }
        }
        "restart" => {
            if client::stop(state)? {
                wait_until_stopped(state)?;
            }
            Ok(format_status("started", &start_fresh(state)?))
        }
        "status" => match client::status(state)? {
            Some(status) => Ok(format_status("running", &status)),
            None => Ok("daemon is not running".into()),
        },
        other => Err(format!("unknown daemon action {other:?}").into()),
    }
}

/// Start a current daemon when needed. An idle daemon from another version is
/// asked to stop first; active work is never interrupted.
fn ensure(state: &Path) -> Result<(&'static str, client::DaemonStatus)> {
    if let Some(status) = client::status(state)? {
        if status.build_match {
            return Ok(("running", status));
        }
        if client::stop(state)? {
            wait_until_stopped(state)?;
        }
    }
    Ok(("started", start_fresh(state)?))
}

pub fn for_work(state: &Path, auto_start: bool) -> Result<Option<client::Connection>> {
    if !auto_start && !socket_path(state).exists() {
        return Ok(None);
    }
    ensure(state)?;
    Ok(Some(
        client::connect(state)?.ok_or("daemon did not accept connections")?,
    ))
}

fn format_status(prefix: &str, status: &client::DaemonStatus) -> String {
    format!(
        "{prefix} pid={} version={} build_match={} active={}",
        status.pid,
        status.version,
        status.build_match,
        status
            .sessions
            .iter()
            .filter(|session| session.busy)
            .count()
    )
}

fn start_fresh(state: &Path) -> Result<client::DaemonStatus> {
    fs::create_dir_all(state)?;
    let stderr_path = state.join("daemon.stderr");
    let stderr = fs::File::create(&stderr_path)?;
    let mut command = ProcessCommand::new(std::env::current_exe()?);
    command
        .arg("--state-dir")
        .arg(state)
        .args(["daemon", "run"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(stderr));
    // The service must outlive the terminal that asked for it.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
    let mut child = command.spawn()?;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(status) = client::status(state)? {
            return if status.build_match {
                Ok(status)
            } else {
                Err(format!(
                    "daemon pid {} started with version {}",
                    status.pid, status.version
                )
                .into())
            };
        }
        if let Some(exit) = child.try_wait()? {
            let log = fs::read_to_string(&stderr_path).unwrap_or_default();
            let log = log.trim();
            return Err(if log.is_empty() {
                format!("daemon exited before accepting connections ({exit})").into()
            } else {
                format!("daemon exited before accepting connections ({exit}): {log}").into()
            });
        }
        if Instant::now() >= deadline {
            return Err("daemon did not accept connections".into());
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn wait_until_stopped(state: &Path) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(5);
    while socket_path(state).exists() {
        if Instant::now() >= deadline {
            return Err("daemon did not stop".into());
        }
        thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

/// Listen on the socket of this state directory until the process ends.
pub fn serve(state: &Path) -> Result<()> {
    fs::create_dir_all(state)?;
    let state = state.canonicalize()?;
    build_id()?;
    let path = socket_path(&state);
    clear(&path)?;
    // Recovery runs before the socket exists, so a client that sees the
    // socket sees a history that is already closed.
    for id in history::recover(&state)? {
        eprintln!("praxis: session {id} has an execution whose result is unknown");
    }
    let listener = UnixListener::bind(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    eprintln!("praxis: listening on {}", path.display());
    let registry: Registry = Arc::new(Mutex::new(HashMap::new()));
    let lifecycle = Arc::new(Mutex::new(()));
    let stopping = Arc::new(AtomicBool::new(false));
    for stream in listener.incoming() {
        let stream = stream?;
        if stopping.load(Ordering::Acquire) {
            break;
        }
        let registry = Arc::clone(&registry);
        let lifecycle = Arc::clone(&lifecycle);
        let stopping = Arc::clone(&stopping);
        let state = state.clone();
        thread::spawn(move || {
            if let Err(error) = handle(stream, registry, lifecycle, state, stopping) {
                eprintln!("praxis: {error}");
            }
        });
    }
    let _ = fs::remove_file(path);
    drop(listener);
    Ok(())
}

/// Free the path for a new listener. Only a socket that nothing listens on is
/// removed: it is what a service of ours leaves behind when it dies. A socket
/// that is still served, and every other kind of file, is refused untouched.
fn clear(path: &Path) -> Result<()> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    if !meta.file_type().is_socket() {
        return Err(format!("{} exists and is not a socket", path.display()).into());
    }
    match UnixStream::connect(path) {
        Ok(_) => Err(format!("{} is already served by a running daemon", path.display()).into()),
        Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => {
            fs::remove_file(path)?;
            Ok(())
        }
        Err(e) => Err(e.into()),
    }
}

fn handle(
    stream: UnixStream,
    registry: Registry,
    lifecycle: Arc<Mutex<()>>,
    state: PathBuf,
    stopping: Arc<AtomicBool>,
) -> Result<()> {
    let mut link = Link::new(stream)?;
    let Some(request) = link.next()? else {
        return Ok(());
    };
    match request["op"].as_str() {
        Some("turn") => turn(link, request, registry, lifecycle, state, stopping),
        Some("control") => control(link, request, registry, lifecycle, state, stopping),
        Some("attach") => attach(link, request, registry, state),
        Some("cancel") => cancel(link, request, registry, state),
        Some("queue") => queue(link, request, registry, lifecycle, state, stopping),
        Some("steer") => steer(link, request, registry, state),
        Some("redirect") => redirect(link, request, registry, state),
        Some("dismiss") => dismiss(link, request, registry, state),
        Some("undo") => undo(link, request, registry, lifecycle, state, stopping),
        Some("status") => status(link, request, registry),
        Some("stop") => stop(link, registry, lifecycle, stopping, &state),
        other => link.error(&format!("unknown op {other:?}")),
    }
}

fn status(mut link: Link, request: Value, registry: Registry) -> Result<()> {
    link.send(&json!({
        "type": "status",
        "pid": std::process::id(),
        "version": env!("CARGO_PKG_VERSION"),
        "build_match": request["build"] == build_id()?,
        "sessions": active_sessions(&registry),
    }))
}

fn stop(
    mut link: Link,
    registry: Registry,
    lifecycle: Arc<Mutex<()>>,
    stopping: Arc<AtomicBool>,
    state: &Path,
) -> Result<()> {
    let lifecycle = lifecycle.lock().unwrap();
    let busy: Vec<_> = active_sessions(&registry)
        .into_iter()
        .filter(|session| session["busy"] == true)
        .map(|session| format!("{} {}", session["session_id"], session["turn_id"]))
        .collect();
    if !busy.is_empty() {
        return link.error(&format!("active work: {}", busy.join(", ")));
    }
    link.send(&json!({"type": "stopped"}))?;
    stopping.store(true, Ordering::Release);
    drop(lifecycle);
    // Wake the blocking accept without polling while the daemon is idle.
    UnixStream::connect(socket_path(state))?;
    Ok(())
}

/// The sessions that have work or a subscriber right now.
fn active_sessions(registry: &Registry) -> Vec<Value> {
    registry
        .lock()
        .unwrap()
        .iter()
        .filter_map(|(id, slot)| {
            let entry = slot.entry.lock().unwrap();
            let busy = entry.working || entry.undoing;
            if !busy && entry.subscribers.is_empty() {
                return None;
            }
            Some(json!({
                "session_id": id,
                "busy": busy,
                "turn_id": entry.active.as_ref().map(|turn| turn.id.as_str()),
                "subscribers": entry.subscribers.len(),
            }))
        })
        .collect()
}

/// The options a request carries. The credential is not among them: the
/// daemon reads it from its own environment.
fn request_options(request: &Value, state: &Path) -> Result<Options> {
    let text = |key: &str| request[key].as_str().map(str::to_owned);
    Ok(Options {
        workspace: Some(PathBuf::from(
            text("workspace").ok_or("request without a workspace")?,
        )),
        config: text("config").map(PathBuf::from),
        state_dir: Some(state.to_owned()),
        model: text("model"),
        effort: text("effort"),
        base_url: text("base_url"),
    })
}

/// Open the session, announce it, and hand the turn to a writer thread. The
/// connection only follows the turn: losing it never stops the turn.
fn turn(
    mut link: Link,
    request: Value,
    registry: Registry,
    lifecycle: Arc<Mutex<()>>,
    state: PathBuf,
    stopping: Arc<AtomicBool>,
) -> Result<()> {
    let op: TurnOp = match serde_json::from_value(request["turn"].clone()) {
        Ok(op) => op,
        Err(err) => return link.error(&err.to_string()),
    };
    if let Err(error) = op.check() {
        return link.error(&error.to_string());
    }
    let id = request["session_id"].as_str();
    if id.is_none() && !matches!(op, TurnOp::Message(_)) {
        return link.error("this turn needs a session");
    }
    let options = match request_options(&request, &state) {
        Ok(options) => options,
        Err(error) => return link.error(&error.to_string()),
    };
    let config = match Config::load_for(options, Some(CatalogUse::Turn)) {
        Ok(config) => config,
        Err(error) => return link.error(&error.to_string()),
    };
    let lifecycle = lifecycle.lock().unwrap();
    if stopping.load(Ordering::Relaxed) {
        return link.error("daemon is stopping");
    }
    if let Some(id) = id {
        let existing = match existing_slot(&registry, config.state_dir.as_path(), id) {
            Ok(existing) => existing,
            Err(error) => return link.error(&error.to_string()),
        };
        let guard = existing.entry.lock().unwrap();
        if guard.working || guard.undoing {
            return link.error(&format!("session {id} has a turn or undo in progress"));
        }
    }
    let mut session = match id {
        Some(id) => match Session::resume(&config, id) {
            Ok(session) => session,
            Err(error) => return link.error(&error.to_string()),
        },
        None => match Session::create(&config) {
            Ok(session) => session,
            Err(error) => return link.error(&error.to_string()),
        },
    };
    let created = id.is_none();
    let id = session.id().to_owned();
    let turn = match &op {
        TurnOp::Compact {} => Ok(Turn::new(
            format!("compact-{:x}", rand::random::<u64>()),
            false,
        )),
        TurnOp::Message(_) => session.next_turn().map(|id| Turn::new(id, true)),
        _ => session.next_turn().map(|id| Turn::new(id, false)),
    };
    let turn = match turn {
        Ok(turn) => turn,
        Err(error) => return link.error(&error.to_string()),
    };
    let session_slot = slot(&registry, &id);
    session.set_event_lock(Arc::clone(&session_slot.event_lock));
    let (tx, rx) = mpsc::channel();
    let subscription = {
        let mut guard = session_slot.entry.lock().unwrap();
        let subscription = Subscription::push(&session_slot.entry, &mut guard, tx.clone(), true);
        guard.active = Some(Arc::clone(&turn));
        guard.working = true;
        subscription
    };
    drop(lifecycle);
    let observer = Arc::clone(&session_slot.entry);
    session.observe(Box::new(move |event: &Event| {
        send(&observer, Frame::Line(event_line(event)))
    }));
    let accepted = link.send(&json!({
        "type": "accepted",
        "session_id": id,
        "turn_id": turn.id,
        "model": session.fixed().model.name,
        "effort": session.fixed().model.effort,
        "created": created,
    }));
    // The turn is registered. It runs even when the terminal went away
    // before it could read the acceptance.
    let work = Work {
        op,
        source_seq: None,
        turn,
        confirm: tx,
    };
    thread::spawn(move || drive(session, config, session_slot, work));
    accepted?;
    let outcome = follow(link, rx);
    drop(subscription);
    outcome
}

/// Run one control operation on the session writer and report what it did.
/// A control operation shares the exclusive flag with undo: it never overlaps
/// a turn.
fn control(
    mut link: Link,
    request: Value,
    registry: Registry,
    lifecycle: Arc<Mutex<()>>,
    state: PathBuf,
    stopping: Arc<AtomicBool>,
) -> Result<()> {
    let op: ControlOp = match serde_json::from_value(request["control"].clone()) {
        Ok(op) => op,
        Err(err) => return link.error(&err.to_string()),
    };
    let Some(id) = request["session_id"].as_str() else {
        return link.error("control without a session id");
    };
    let options = match request_options(&request, &state) {
        Ok(options) => options,
        Err(error) => return link.error(&error.to_string()),
    };
    let wanted = match &op {
        ControlOp::SetModel(name) => CatalogUse::Model(name),
        _ => CatalogUse::Turn,
    };
    let config = match Config::load_for(options, Some(wanted)) {
        Ok(config) => config,
        Err(error) => return link.error(&error.to_string()),
    };
    let session_slot = match existing_slot(&registry, &state, id) {
        Ok(session_slot) => session_slot,
        Err(error) => return link.error(&error.to_string()),
    };
    let lifecycle = lifecycle.lock().unwrap();
    if stopping.load(Ordering::Relaxed) {
        return link.error("daemon is stopping");
    }
    {
        let mut guard = session_slot.entry.lock().unwrap();
        if guard.working || guard.undoing {
            return link.error(&format!("session {id} has a turn or undo in progress"));
        }
        guard.undoing = true;
    }
    drop(lifecycle);
    let flag = UndoFlag {
        entry: Arc::clone(&session_slot.entry),
    };
    let result = (|| {
        let mut session = Session::resume(&config, id)?;
        session.set_event_lock(Arc::clone(&session_slot.event_lock));
        let observer = Arc::clone(&session_slot.entry);
        session.observe(Box::new(move |event: &Event| {
            send(&observer, Frame::Line(event_line(event)))
        }));
        session.run_control(&config, op)
    })();
    drop(flag);
    match result {
        Ok(report) => link.send(&json!({"type": "done", "report": report})),
        Err(error) => link.error(&error.to_string()),
    }
}

/// Queue a follow-up prompt for the next turn of a session. If the session is
/// busy, it runs after the current turn finishes normally. If the session is
/// idle, it starts immediately.
fn queue(
    mut link: Link,
    request: Value,
    registry: Registry,
    lifecycle: Arc<Mutex<()>>,
    state: PathBuf,
    stopping: Arc<AtomicBool>,
) -> Result<()> {
    let Some(id) = request["session_id"].as_str() else {
        return link.error("queue without a session id");
    };
    let Some(text) = request["text"].as_str() else {
        return link.error("queue without message text");
    };
    if text.trim().is_empty() {
        return link.error("queue message cannot be empty");
    }
    let replaced = match replaces(&request) {
        Ok(replaced) => replaced,
        Err(message) => return link.error(message),
    };
    let Some(workspace) = request["workspace"].as_str() else {
        return link.error("queue without a workspace");
    };
    if let Err(error) = history::require_workspace(Path::new(workspace), &state, id) {
        return link.error(&error.to_string());
    }
    let field = |key: &str| request[key].as_str().map(str::to_owned);
    let options = Options {
        workspace: Some(PathBuf::from(workspace)),
        config: field("config").map(PathBuf::from),
        state_dir: Some(state.clone()),
        model: field("model"),
        base_url: field("base_url"),
        ..Default::default()
    };
    let session_slot = slot(&registry, id);
    let lifecycle = lifecycle.lock().unwrap();
    if stopping.load(Ordering::Relaxed) {
        return link.error("daemon is stopping");
    }
    let _event_guard = session_slot.event_lock.lock().unwrap();
    let mut guard = session_slot.entry.lock().unwrap();
    if guard.undoing {
        return link.error(&format!("session {id} has an undo in progress"));
    }
    if guard.working {
        let event = match append_inbox(
            &state,
            id,
            &mut guard,
            "inbox",
            "inbox_queued",
            json!({"text": text}),
            replaced,
        ) {
            Ok(event) => event,
            Err(error) => return link.error(&error.to_string()),
        };
        guard.queue.push_back(InboxMessage {
            seq: event.seq,
            text: text.to_owned(),
        });
        drop(guard);
        drop(_event_guard);
        drop(lifecycle);
        return link.send(&queued_frame(id, event.seq, None, replaced));
    }
    if let Err(error) = ensure_not_foreground(&state, id, &guard) {
        return link.error(&error.to_string());
    }
    let config = match Config::load_for(options, Some(CatalogUse::Turn)) {
        Ok(config) => config,
        Err(error) => return link.error(&error.to_string()),
    };
    let mut session = match Session::resume(&config, id) {
        Ok(session) => session,
        Err(error) => return link.error(&error.to_string()),
    };
    let event = match append_inbox(
        &state,
        id,
        &mut guard,
        "inbox",
        "inbox_queued",
        json!({"text": text}),
        replaced,
    ) {
        Ok(event) => event,
        Err(error) => return link.error(&error.to_string()),
    };
    guard.delivering.insert(event.seq);
    let next_id = match session.next_turn() {
        Ok(next_id) => next_id,
        Err(error) => return link.error(&error.to_string()),
    };
    let turn = Turn::new(next_id.clone(), true);
    guard.active = Some(Arc::clone(&turn));
    guard.working = true;
    session.set_event_lock(Arc::clone(&session_slot.event_lock));
    let observer = Arc::clone(&session_slot.entry);
    session.observe(Box::new(move |event: &Event| {
        send(&observer, Frame::Line(event_line(event)))
    }));
    drop(guard);
    drop(_event_guard);
    drop(lifecycle);
    let (confirm, _) = mpsc::channel();
    let work = Work {
        op: TurnOp::Message(text.to_owned()),
        source_seq: Some(event.seq),
        turn,
        confirm,
    };
    thread::spawn(move || drive(session, config, session_slot, work));
    link.send(&queued_frame(id, event.seq, Some(&next_id), replaced))
}

fn queued_frame(id: &str, seq: i64, turn: Option<&str>, replaced: Option<i64>) -> Value {
    let mut frame = json!({"type": "queued", "session_id": id, "seq": seq, "turn_id": turn});
    if let Some(replaced) = replaced {
        frame["replaces"] = json!(replaced);
    }
    frame
}

/// Write a new queued or steered message. When it replaces a pending one, that
/// one is dismissed first, under the same locks.
fn append_inbox(
    state: &Path,
    id: &str,
    guard: &mut Entry,
    turn: &str,
    kind: &str,
    payload: Value,
    replaced: Option<i64>,
) -> Result<Event> {
    if let Some(seq) = replaced {
        abandon(state, id, guard, seq)?;
    }
    let event = history::append(state, id, turn, kind, &inbox_payload(payload, replaced))?;
    send_all(guard, Frame::Line(event_line(&event)));
    Ok(event)
}

/// Bind a follow-up constraint to the active turn. Delivered after paired tool
/// outputs or before the turn closes; if the turn has already closed its inbox,
/// the message is kept in SQLite as retained/undelivered.
fn steer(mut link: Link, request: Value, registry: Registry, state: PathBuf) -> Result<()> {
    let Some(id) = request["session_id"].as_str() else {
        return link.error("steer without a session id");
    };
    let Some(text) = request["text"].as_str() else {
        return link.error("steer without message text");
    };
    if text.trim().is_empty() {
        return link.error("steer message cannot be empty");
    }
    let replaced = match replaces(&request) {
        Ok(replaced) => replaced,
        Err(message) => return link.error(message),
    };
    let session_slot = match existing_slot(&registry, &state, id) {
        Ok(session_slot) => session_slot,
        Err(error) => return link.error(&error.to_string()),
    };
    let _event_guard = session_slot.event_lock.lock().unwrap();
    let mut guard = session_slot.entry.lock().unwrap();
    let Some(active) = guard.active.clone() else {
        return link.error(&no_active_turn(&state, id, &guard));
    };
    if let Some(turn_id) = request["turn_id"].as_str()
        && turn_id != active.id
    {
        return link.error(&format!(
            "session {id} has no matching active turn {turn_id}"
        ));
    }
    if !active.steerable {
        return link.error(&format!("active turn {} does not accept steer", active.id));
    }
    let target_turn = active.id.clone();
    let event = match append_inbox(
        &state,
        id,
        &mut guard,
        &target_turn,
        "inbox_steered",
        json!({"text": text, "target_turn": target_turn}),
        replaced,
    ) {
        Ok(event) => event,
        Err(error) => return link.error(&error.to_string()),
    };
    let retained = if active.accepting_steer.load(Ordering::Acquire) {
        guard.steers.push_back(InboxMessage {
            seq: event.seq,
            text: text.to_owned(),
        });
        false
    } else {
        true
    };
    drop(guard);
    drop(_event_guard);
    let mut frame = json!({
        "type": "steered",
        "session_id": id,
        "turn_id": target_turn,
        "seq": event.seq,
        "retained": retained,
    });
    if let Some(replaced) = replaced {
        frame["replaces"] = json!(replaced);
    }
    link.send(&frame)
}

/// Cancel the active turn, pause any pending queue/steer messages so they stay
/// retained in history, and start the new direction once the active turn settles.
fn redirect(mut link: Link, request: Value, registry: Registry, state: PathBuf) -> Result<()> {
    let Some(id) = request["session_id"].as_str() else {
        return link.error("redirect without a session id");
    };
    let Some(text) = request["text"].as_str() else {
        return link.error("redirect without message text");
    };
    if text.trim().is_empty() {
        return link.error("redirect message cannot be empty");
    }
    let session_slot = match existing_slot(&registry, &state, id) {
        Ok(session_slot) => session_slot,
        Err(error) => return link.error(&error.to_string()),
    };
    let (target_turn, seq, cancellation) = {
        let _event_guard = session_slot.event_lock.lock().unwrap();
        let mut guard = session_slot.entry.lock().unwrap();
        let Some(active) = guard.active.clone() else {
            return link.error(&no_active_turn(&state, id, &guard));
        };
        if let Some(turn_id) = request["turn_id"].as_str()
            && turn_id != active.id
        {
            return link.error(&format!(
                "session {id} has no matching active turn {turn_id}"
            ));
        }
        let target_turn = active.id.clone();
        let event = match history::append(
            &state,
            id,
            &target_turn,
            "inbox_redirected",
            &json!({"text": text, "target_turn": target_turn}),
        ) {
            Ok(event) => event,
            Err(error) => return link.error(&error.to_string()),
        };
        send_all(&mut guard, Frame::Line(event_line(&event)));
        // Pause existing queued items and undelivered steers: they remain
        // persisted in SQLite as undelivered and will not auto-run.
        guard.queue.clear();
        guard.steers.clear();
        active.accepting_steer.store(false, Ordering::Release);
        let overridden = guard.set_redirect(InboxMessage {
            seq: event.seq,
            text: text.to_owned(),
        });
        // The later redirect overrides the earlier one, which is never delivered.
        if let Some(overridden) = overridden {
            match history::append(
                &state,
                id,
                "inbox",
                "inbox_dismissed",
                &json!({"source_seq": overridden.seq}),
            ) {
                Ok(event) => send_all(&mut guard, Frame::Line(event_line(&event))),
                Err(error) => return link.error(&error.to_string()),
            }
        }
        (target_turn, event.seq, active.cancellation.clone())
    };
    cancellation.cancel();
    link.send(&json!({
        "type": "redirected",
        "session_id": id,
        "turn_id": target_turn,
        "seq": seq,
    }))
}

/// Dismiss one pending or retained inbox message by its event sequence number.
fn dismiss(mut link: Link, request: Value, registry: Registry, state: PathBuf) -> Result<()> {
    let Some(id) = request["session_id"].as_str() else {
        return link.error("dismiss without a session id");
    };
    let Some(seq) = request["seq"].as_i64() else {
        return link.error("dismiss without a message seq");
    };
    let Some(workspace) = request["workspace"].as_str() else {
        return link.error("dismiss without a workspace");
    };
    if let Err(error) = history::require_workspace(Path::new(workspace), &state, id) {
        return link.error(&error.to_string());
    }
    let session_slot = slot(&registry, id);
    let _event_guard = session_slot.event_lock.lock().unwrap();
    let mut guard = session_slot.entry.lock().unwrap();
    if let Err(error) = ensure_not_foreground(&state, id, &guard) {
        return link.error(&error.to_string());
    }
    if let Err(error) = abandon(&state, id, &mut guard, seq) {
        return link.error(&error.to_string());
    }
    drop(guard);
    drop(_event_guard);
    link.send(&json!({
        "type": "dismissed",
        "session_id": id,
        "seq": seq,
    }))
}

/// Undo through the same registry and history lock as a running turn. The
/// session stays open while the submitting terminal decides, then the complete
/// plan is checked again before any file is changed.
fn undo(
    mut link: Link,
    request: Value,
    registry: Registry,
    lifecycle: Arc<Mutex<()>>,
    state: PathBuf,
    stopping: Arc<AtomicBool>,
) -> Result<()> {
    let Some(id) = request["session_id"].as_str() else {
        return link.error("undo without a session id");
    };
    let Some(workspace) = request["workspace"].as_str() else {
        return link.error("undo without a workspace");
    };
    let text = |key: &str| request[key].as_str().map(str::to_owned);
    let options = Options {
        workspace: Some(PathBuf::from(workspace)),
        config: text("config").map(PathBuf::from),
        state_dir: Some(state.clone()),
        ..Default::default()
    };
    let session_slot = match existing_slot(&registry, &state, id) {
        Ok(session_slot) => session_slot,
        Err(error) => return link.error(&error.to_string()),
    };
    let lifecycle = lifecycle.lock().unwrap();
    if stopping.load(Ordering::Relaxed) {
        return link.error("daemon is stopping");
    }
    {
        let mut guard = session_slot.entry.lock().unwrap();
        if guard.working || guard.undoing {
            return link.error(&format!("session {id} has a turn or undo in progress"));
        }
        guard.undoing = true;
    }
    drop(lifecycle);
    let flag = UndoFlag {
        entry: Arc::clone(&session_slot.entry),
    };
    let result = (|| {
        let config = Config::load(options)?;
        let mut session = Session::resume(&config, id)?;
        let mut approver = LinkUndo { link: &mut link };
        session.undo(&mut approver)
    })();
    drop(flag);
    match result {
        Ok(text) => link.send(&json!({"type": "result", "text": text})),
        Err(error) => link.error(&error.to_string()),
    }
}

struct UndoFlag {
    entry: Shared,
}

impl Drop for UndoFlag {
    fn drop(&mut self) {
        self.entry.lock().unwrap().undoing = false;
    }
}

struct LinkUndo<'a> {
    link: &'a mut Link,
}

impl UndoApprover for LinkUndo<'_> {
    fn confirm(&mut self, preview: &str) -> Result<bool> {
        self.link.send(&json!({
            "type": "undo_confirm",
            "preview": preview,
        }))?;
        Ok(matches!(self.link.next(), Ok(Some(answer))
            if answer["type"] == "answer" && answer["accepted"] == true))
    }
}

/// Cancel the active turn, or only the turn the request names. Reading the active turn and
/// cancelling its private handle happen under the same registry lock, so a
/// stale id cannot reach a turn that followed it.
fn cancel(mut link: Link, request: Value, registry: Registry, state: PathBuf) -> Result<()> {
    let Some(session_id) = request["session_id"].as_str() else {
        return link.error("cancel without a session id");
    };
    let turn_id = request["turn_id"].as_str();
    let session_slot = registry.lock().unwrap().get(session_id).cloned();
    let active = session_slot
        .as_ref()
        .and_then(|slot| slot.entry.lock().unwrap().active.clone());
    match active {
        Some(turn) if turn_id.is_none_or(|id| id == turn.id) && turn.cancellation.cancel() => {
            turn.accepting_steer.store(false, Ordering::Release);
            link.send(&json!({
                "type": "cancelled",
                "session_id": session_id,
                "turn_id": turn.id,
            }))
        }
        _ => {
            let held = history::held(&state, session_id).unwrap_or(false);
            link.error(&match (held && active.is_none(), turn_id) {
                (true, _) => foreground_message(session_id),
                (false, Some(turn_id)) => {
                    format!("session {session_id} has no matching active turn {turn_id}")
                }
                (false, None) => format!("session {session_id} has no active turn"),
            })
        }
    }
}

/// Subscribe first, then read the events above `after` from the database, so
/// an event written in between arrives twice at most and the client can drop
/// the copy it already has.
fn attach(mut link: Link, request: Value, registry: Registry, state: PathBuf) -> Result<()> {
    let Some(id) = request["session_id"].as_str() else {
        return link.error("attach without a session id");
    };
    let Some(after) = request["after"].as_i64().filter(|after| *after >= 0) else {
        return link.error("attach needs a non-negative after");
    };
    let session_slot = match existing_slot(&registry, &state, id) {
        Ok(session_slot) => session_slot,
        Err(error) => return link.error(&error.to_string()),
    };
    let (tx, rx) = mpsc::channel();
    let (subscription, active, busy) = {
        let mut guard = session_slot.entry.lock().unwrap();
        let subscription = Subscription::push(&session_slot.entry, &mut guard, tx, false);
        let active = guard.active.as_ref().map(|turn| turn.id.clone());
        (subscription, active, guard.working)
    };
    let outcome = attach_body(link, rx, &state, id, after, active, busy);
    drop(subscription);
    outcome
}

fn attach_body(
    mut link: Link,
    rx: Receiver<Frame>,
    state: &Path,
    id: &str,
    after: i64,
    active: Option<String>,
    busy: bool,
) -> Result<()> {
    let config = history::stored_config(state, id)?;
    link.send(&json!({
        "type": "subscribed",
        "session_id": id,
        "busy": busy,
        "turn_id": active.as_deref(),
        "model": config.model.name,
        "effort": config.model.effort,
    }))?;
    for event in history::read(state, id, after)? {
        link.line(&event_line(&event))?;
    }
    link.send(&json!({"type": "caught_up"}))?;
    // A turn that is running now is followed to its end. The finished turns
    // in the backfill do not end the attachment.
    if busy { follow(link, rx) } else { Ok(()) }
}

fn model(session: &Session, observer: Shared) -> Result<Chat> {
    let mut model = session.model()?;
    model.set_cancellation(session.cancellation().clone());
    model.set_delta_sink(Box::new(move |delta| {
        let line = json!({
            "type": "response.output_text.delta",
            "delta": delta,
        })
        .to_string();
        send(&observer, Frame::Line(line));
    }));
    Ok(model)
}

fn drive(mut session: Session, config: Config, slot: SessionSlot, mut work: Work) {
    session.kernels = slot.kernels.clone();
    let mut session = Some(session);
    loop {
        let active = session.as_mut().unwrap();
        active.set_cancellation(work.turn.cancellation.clone());
        active.set_inbox(work.turn.steerable.then(|| {
            Box::new(DaemonInbox {
                entry: Arc::clone(&slot.entry),
                turn: Arc::clone(&work.turn),
            }) as Box<dyn Inbox>
        }));
        let outcome = match (work.source_seq, work.op) {
            (Some(seq), TurnOp::Message(text)) => model(active, Arc::clone(&slot.entry))
                .and_then(|mut chat| active.turn_from(&mut chat, &text, Some(seq))),
            (_, op) => {
                let mut terminal = Terminal {
                    tx: work.confirm,
                    cancellation: active.cancellation().clone(),
                };
                active.run_turn_op(&config, op, &mut terminal, |session| {
                    model(session, Arc::clone(&slot.entry))
                })
            }
        };
        match close(&slot.entry, &work.turn, outcome, &mut session) {
            Some(next) => work = next,
            None => return,
        }
    }
}

/// End one turn. If a redirect is pending, or the turn finished normally and a
/// queued message is waiting, keep the session writer open and return the next
/// work item; otherwise drop the session lock and tell every subscriber idle.
fn close(
    entry: &Shared,
    turn: &Arc<Turn>,
    outcome: Result<String>,
    session: &mut Option<Session>,
) -> Option<Work> {
    let mut guard = entry.lock().unwrap();
    if guard
        .active
        .as_ref()
        .is_none_or(|active| !Arc::ptr_eq(active, turn))
    {
        session.take();
        return None;
    }
    let result = match &outcome {
        Ok(text) => json!({"type": "result", "text": text}).to_string(),
        Err(error) => json!({"type": "failed", "message": error.to_string()}).to_string(),
    };
    let idle = json!({"type": "idle"}).to_string();

    // Any undelivered steers for this turn stay persisted in SQLite as retained.
    guard.steers.clear();

    let next_message = if let Some(redirect) = guard.take_redirect() {
        Some(redirect)
    } else if outcome.is_ok() && !turn.cancellation.is_cancelled() {
        guard.take_queued()
    } else {
        // Cancel or failure pauses queued messages; they remain persisted in SQLite.
        guard.queue.clear();
        None
    };

    if let Some(message) = next_message
        && let Ok(next_id) = session.as_ref().unwrap().next_turn()
    {
        finish_run_subscribers(&mut guard, &result, &idle);
        let next_turn = Turn::new(next_id, true);
        guard.active = Some(Arc::clone(&next_turn));
        let (confirm, _) = mpsc::channel();
        return Some(Work {
            op: TurnOp::Message(message.text),
            source_seq: Some(message.seq),
            turn: next_turn,
            confirm,
        });
    }

    guard.active = None;
    guard.working = false;
    guard.delivering.clear();
    send_all(&mut guard, Frame::Line(result));
    session.take();
    send_all(&mut guard, Frame::End(idle));
    None
}

fn finish_run_subscribers(entry: &mut Entry, result: &str, idle: &str) {
    entry.subscribers.retain(|sub| {
        if sub.single_turn {
            let _ = sub.tx.send(Frame::Line(result.to_owned()));
            let _ = sub.tx.send(Frame::End(idle.to_owned()));
            false
        } else {
            true
        }
    });
}

/// Write what the session produced until its turn ends. A connection that
/// goes away ends this loop and nothing else.
fn follow(mut link: Link, rx: Receiver<Frame>) -> Result<()> {
    for frame in rx {
        match frame {
            Frame::Line(line) => link.line(&line)?,
            Frame::End(line) => return link.line(&line),
            Frame::Confirm { line, reply } => {
                link.line(&line)?;
                // A terminal that is gone, or answers anything but a plain
                // acceptance, leaves the file as it is.
                let accepted = matches!(link.next(), Ok(Some(answer)) if answer["type"] == "answer"
                    && answer["accepted"] == true);
                let _ = reply.send(accepted);
            }
        }
    }
    Ok(())
}

/// Asks the terminal that submitted the command. A lost terminal rejects.
struct Terminal {
    tx: Sender<Frame>,
    cancellation: Cancellation,
}

impl Approver for Terminal {
    fn confirm(&mut self, path: &str, diff: &str) -> Result<bool> {
        let (reply, answer) = mpsc::channel();
        let line = json!({"type": "confirm", "path": path, "diff": diff}).to_string();
        if self.tx.send(Frame::Confirm { line, reply }).is_err() {
            return Ok(false);
        }
        loop {
            match answer.recv_timeout(Duration::from_millis(50)) {
                Ok(accepted) => return Ok(accepted),
                Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(false),
                Err(mpsc::RecvTimeoutError::Timeout) if self.cancellation.wait(Duration::ZERO) => {
                    return Ok(false);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

fn slot(registry: &Registry, id: &str) -> SessionSlot {
    let mut guard = registry.lock().unwrap();
    guard.entry(id.to_owned()).or_default().clone()
}

/// The slot of a session that exists in history. An id from a request that
/// names no session never gets a registry entry.
fn existing_slot(registry: &Registry, state: &Path, id: &str) -> Result<SessionSlot> {
    if !history::exists(state, id)? {
        return Err(format!("unknown session {id}").into());
    }
    Ok(slot(registry, id))
}

pub(crate) fn foreground_message(id: &str) -> String {
    format!("session {id} is held by a foreground process; its inbox and cancel are not available")
}

/// A session that no turn of this daemon owns but another process has locked
/// belongs to a foreground run, which accepts no inbox operation.
fn ensure_not_foreground(state: &Path, id: &str, entry: &Entry) -> Result<()> {
    if !entry.working && !entry.undoing && history::held(state, id)? {
        return Err(foreground_message(id).into());
    }
    Ok(())
}

fn no_active_turn(state: &Path, id: &str, entry: &Entry) -> String {
    match ensure_not_foreground(state, id, entry) {
        Err(error) => error.to_string(),
        Ok(()) => format!("session {id} has no active turn"),
    }
}

/// Give up one pending message for good: it is recorded as dismissed and
/// removed from the in-memory inbox. A message that is already being
/// delivered, or is not pending, is refused before anything is written.
fn abandon(state: &Path, id: &str, guard: &mut Entry, seq: i64) -> Result<Event> {
    guard.ensure_undelivered(id, seq)?;
    if !history::pending_inbox(state, id)?
        .iter()
        .any(|entry| entry.seq == seq)
    {
        return Err(format!("session {id} has no pending message seq {seq}").into());
    }
    let event = history::append(
        state,
        id,
        "inbox",
        "inbox_dismissed",
        &json!({"source_seq": seq}),
    )?;
    send_all(guard, Frame::Line(event_line(&event)));
    guard.forget(seq);
    Ok(event)
}

/// The optional `replaces` of a queue or steer request.
fn replaces(request: &Value) -> std::result::Result<Option<i64>, &'static str> {
    match &request["replaces"] {
        Value::Null => Ok(None),
        value => value
            .as_i64()
            .map(Some)
            .ok_or("replaces must be a message seq"),
    }
}

/// The payload of a new inbox event, with `replaces` when it replaces one.
fn inbox_payload(mut payload: Value, replaces: Option<i64>) -> Value {
    if let Some(seq) = replaces {
        payload["replaces"] = json!(seq);
    }
    payload
}

/// Give one frame to every live subscriber. A subscriber that went away is
/// dropped, so the writer of the session never waits for a terminal.
fn send(entry: &Shared, frame: Frame) {
    let mut guard = entry.lock().unwrap();
    send_all(&mut guard, frame);
}

fn send_all(entry: &mut Entry, frame: Frame) {
    entry
        .subscribers
        .retain(|sub| sub.tx.send(frame.clone()).is_ok());
}

pub(crate) fn event_frame(event: &Event) -> Value {
    json!({
        "type": "event",
        "seq": event.seq,
        "turn_id": event.turn,
        "kind": event.kind,
        "payload": event.payload,
    })
}

fn event_line(event: &Event) -> String {
    event_frame(event).to_string()
}

struct Link {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
}

impl Link {
    fn new(stream: UnixStream) -> Result<Self> {
        Ok(Self {
            reader: BufReader::new(stream.try_clone()?),
            writer: stream,
        })
    }

    fn line(&mut self, line: &str) -> Result<()> {
        self.writer.write_all(line.as_bytes())?;
        self.writer.write_all(b"\n")?;
        self.writer.flush()?;
        Ok(())
    }

    fn send(&mut self, value: &Value) -> Result<()> {
        self.line(&value.to_string())
    }

    fn next(&mut self) -> Result<Option<Value>> {
        let mut line = String::new();
        if self.reader.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        Ok(Some(serde_json::from_str(&line)?))
    }

    fn error(&mut self, message: &str) -> Result<()> {
        self.send(&json!({"type": "error", "message": message}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(seq: i64) -> InboxMessage {
        InboxMessage {
            seq,
            text: format!("m{seq}"),
        }
    }

    #[test]
    fn a_message_taken_for_delivery_can_no_longer_be_dismissed() {
        let mut entry = Entry::default();
        entry.queue.extend([message(1), message(2)]);
        entry.steers.push_back(message(3));
        assert!(entry.ensure_undelivered("s", 1).is_ok());

        assert_eq!(entry.take_queued().unwrap().seq, 1);
        assert_eq!(entry.take_steers().len(), 1);
        for seq in [1, 3] {
            let error = entry.ensure_undelivered("s", seq).unwrap_err();
            assert!(error.to_string().contains("already delivered"), "{error}");
        }
        assert!(entry.ensure_undelivered("s", 2).is_ok());
    }

    #[test]
    fn a_second_redirect_overrides_the_first() {
        let mut entry = Entry::default();
        assert!(entry.set_redirect(message(1)).is_none());
        assert_eq!(entry.set_redirect(message(2)).unwrap().seq, 1);
        assert_eq!(entry.take_redirect().unwrap().seq, 2);
        assert!(entry.take_redirect().is_none());
    }

    #[test]
    fn an_unknown_session_gets_no_registry_entry() {
        let state = tempfile::tempdir().unwrap();
        let registry = Registry::default();
        let error = existing_slot(&registry, state.path(), "nope")
            .err()
            .unwrap();
        assert!(
            error.to_string().contains("unknown session nope"),
            "{error}"
        );
        assert!(registry.lock().unwrap().is_empty());
    }
}
