//! The local daemon: one thread per connection, one writer
//! thread per session, and a registry that keeps the subscribers and the
//! control handle of every session.

use crate::{
    ControlOp, Result, TurnOp, UndoApprover,
    agent::{AgentSource, Inbox, InboxMessage, Session},
    cancel::Cancellation,
    client,
    config::{
        Bridge, CatalogUse, Config, Daemon as Settings, Decision, OnTimeout, Options, Permission,
        ProjectTrust, Remote,
    },
    history::{self, Event},
    provider::chat::Chat,
    refine::Approver,
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::{
        fs::{FileTypeExt, MetadataExt, PermissionsExt},
        net::{UnixListener, UnixStream},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Child, Command as ProcessCommand, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::mpsc::{self, UnboundedReceiver as Receiver, UnboundedSender as Sender};

/// What a connection is sent, in the order the session produced it.
#[derive(Clone)]
pub(crate) enum Frame {
    Line(String),
    /// The last frame of a turn. The connection closes after it.
    End(String),
}

/// The control handle of the turn that runs right now. The writer thread, the
/// registry and every connection share it, so a cancel or steer can reach a
/// turn that is waiting on the model or on a program.
pub(crate) struct Turn {
    pub id: String,
    cancellation: Cancellation,
    steerable: bool,
    accepting_steer: AtomicBool,
    /// 0 for a user turn. A turn started by another session is one deeper.
    depth: u32,
}

impl Turn {
    fn new(id: String, steerable: bool, depth: u32) -> Arc<Self> {
        Arc::new(Self {
            id,
            cancellation: Cancellation::new(),
            steerable,
            accepting_steer: AtomicBool::new(steerable),
            depth,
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

/// Where the first answer to an open decision lands: `accepted`, and the
/// origin of whoever gave it.
type Answer = Arc<Mutex<Option<(bool, Option<Value>)>>>;

#[derive(Default)]
pub(crate) struct Entry {
    subscribers: Vec<Subscriber>,
    pub(crate) active: Option<Arc<Turn>>,
    pub(crate) working: bool,
    pub(crate) undoing: bool,
    pub(crate) decisions: HashMap<String, Answer>,
    queue: VecDeque<InboxMessage>,
    steers: VecDeque<InboxMessage>,
    redirect: Option<InboxMessage>,
    /// Steer and redirect that arrived while a decision was unanswered.
    held: VecDeque<InboxMessage>,
    /// A user cancel converted other sessions' undelivered messages to retained.
    user_paused: bool,
    /// Summary of the decision the active turn is waiting on.
    decision_summary: Option<String>,
    /// Messages already taken out of the inbox for delivery. They can no
    /// longer be dismissed, even before their `user_message` is written.
    delivering: HashSet<i64>,
}

impl Entry {
    pub(crate) fn subscriber_count(&self) -> usize {
        self.subscribers.len()
    }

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
        self.held.retain(|item| item.seq != seq);
        if self.redirect.as_ref().is_some_and(|item| item.seq == seq) {
            self.redirect = None;
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct SessionSlot {
    kernels: Arc<Mutex<crate::runtime::Kernels>>,
    pub(crate) entry: Shared,
    /// The session of the slot and its workspace, as history records them.
    id: String,
    workspace: String,
    /// The owning session, when this one was spawned.
    parent: Option<String>,
    /// Always acquired before `entry` when persisting an event and broadcasting it.
    event_lock: Arc<Mutex<()>>,
}

/// A child turn this daemon started, and the parent turn that owns it.
struct Spawned {
    child: String,
    parent: String,
    parent_turn: String,
    detached: bool,
}

type Shared = Arc<Mutex<Entry>>;
type Registry = Arc<Mutex<HashMap<String, SessionSlot>>>;
type Watchers = Arc<Mutex<Vec<Watcher>>>;

/// What every connection and every writer thread of one daemon shares.
#[derive(Clone)]
pub(crate) struct Service {
    pub(crate) state: PathBuf,
    pub(crate) settings: Arc<Settings>,
    pub(crate) registry: Registry,
    pub(crate) watchers: Watchers,
    pub(crate) lifecycle: Arc<Mutex<()>>,
    pub(crate) stopping: Arc<AtomicBool>,
    spawned: Arc<Mutex<Vec<Spawned>>>,
}

/// A connection that follows the lifecycle of every session, or of the
/// sessions of the listed workspaces.
pub(crate) struct Watcher {
    id: u64,
    tx: Sender<Frame>,
    /// Empty for every workspace.
    workspaces: Vec<String>,
}

/// A watcher that leaves nothing behind when its connection goes away.
pub(crate) struct Watching(Watchers, u64);

impl Watching {
    pub(crate) fn push(watchers: &Watchers, tx: Sender<Frame>, workspaces: Vec<String>) -> Self {
        let id = NEXT_SUBSCRIBER.fetch_add(1, Ordering::Relaxed);
        watchers
            .lock()
            .unwrap()
            .push(Watcher { id, tx, workspaces });
        Self(Arc::clone(watchers), id)
    }
}

impl Drop for Watching {
    fn drop(&mut self) {
        self.0
            .lock()
            .unwrap()
            .retain(|watcher| watcher.id != self.1);
    }
}

static NEXT_SUBSCRIBER: AtomicU64 = AtomicU64::new(0);

/// The turn a decision about an undo belongs to: none.
const UNDO: &str = "undo";

/// A connection that receives the events of a session. Dropping it removes
/// the subscriber, so a connection that goes away leaves nothing behind.
pub(crate) struct Subscription {
    entry: Shared,
    id: u64,
}

impl Subscription {
    pub(crate) fn push(
        entry: &Shared,
        guard: &mut Entry,
        tx: Sender<Frame>,
        single_turn: bool,
    ) -> Self {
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
    /// Where the message of this turn came from, when not from a terminal.
    origin: Option<Value>,
    /// The session that sent the message, when a session did.
    from: Option<String>,
    from_name: Option<String>,
    turn: Arc<Turn>,
}

/// The `client_msg_id` of a request while it runs. A request that is answered
/// records that answer; one that fails for any reason gives the id up.
pub(crate) struct Claim {
    state: PathBuf,
    id: String,
    answered: bool,
}

impl Claim {
    pub(crate) fn new(state: PathBuf, id: String) -> Self {
        Self {
            state,
            id,
            answered: false,
        }
    }

    fn commit(mut self, frame: &Value) -> Result<()> {
        history::answer_message(&self.state, &self.id, frame)?;
        self.answered = true;
        Ok(())
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        if !self.answered {
            let _ = history::release_message(&self.state, &self.id);
        }
    }
}

/// Record the answer of a request that carried a `client_msg_id`.
pub(crate) fn answered(claim: Option<Claim>, frame: &Value) -> Result<()> {
    if let Some(claim) = claim {
        claim.commit(frame)?;
    }
    Ok(())
}

/// Who a request says it comes from: a channel and a user of that channel.
#[derive(serde::Deserialize)]
struct Origin {
    channel: String,
    user: String,
}

/// The `origin` of a request, when it has one.
fn origin_of(request: &Value) -> Option<Value> {
    request
        .get("origin")
        .filter(|value| !value.is_null())
        .cloned()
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

/// Manage the daemon selected by this state directory and executable. The
/// daemon reads the bridges, the remote origins and the decision timeouts of
/// the configuration the caller names when it starts.
pub fn manage(state: &Path, action: &str, config: Option<&Path>) -> Result<String> {
    match action {
        "start" => {
            let (label, status) = ensure(state, config)?;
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
            Ok(format_status("started", &start_fresh(state, config)?))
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
fn ensure(state: &Path, config: Option<&Path>) -> Result<(&'static str, client::DaemonStatus)> {
    if let Some(status) = client::status(state)? {
        if status.build_match {
            return Ok(("running", status));
        }
        if client::stop(state)? {
            wait_until_stopped(state)?;
        }
    }
    Ok(("started", start_fresh(state, config)?))
}

pub fn for_work(
    state: &Path,
    auto_start: bool,
    config: Option<&Path>,
) -> Result<Option<client::Connection>> {
    if !auto_start && !socket_path(state).exists() {
        return Ok(None);
    }
    ensure(state, config)?;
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

fn start_fresh(state: &Path, config: Option<&Path>) -> Result<client::DaemonStatus> {
    fs::create_dir_all(state)?;
    let stderr_path = state.join("daemon.stderr");
    let stderr = fs::File::create(&stderr_path)?;
    let mut command = ProcessCommand::new(std::env::current_exe()?);
    command
        .arg("--state-dir")
        .arg(state)
        .args(["daemon", "run"]);
    if let Some(config) = config {
        command.arg("--config").arg(config);
    }
    command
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
pub fn serve(state: &Path, config: Option<&Path>) -> Result<()> {
    fs::create_dir_all(state)?;
    let state = state.canonicalize()?;
    build_id()?;
    let settings = Arc::new(Settings::load(config)?);
    let path = socket_path(&state);
    clear(&path)?;
    // Recovery runs before the socket exists, so a client that sees the
    // socket sees a history that is already closed.
    for id in history::recover(&state)? {
        eprintln!("praxis: session {id} has an execution whose result is unknown");
    }
    history::release_unanswered(&state)?;
    let listener = UnixListener::bind(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    eprintln!("praxis: listening on {}", path.display());
    let svc = Service {
        state,
        settings,
        registry: Arc::new(Mutex::new(HashMap::new())),
        watchers: Arc::new(Mutex::new(Vec::new())),
        lifecycle: Arc::new(Mutex::new(())),
        stopping: Arc::new(AtomicBool::new(false)),
        spawned: Arc::new(Mutex::new(Vec::new())),
    };
    // A signal ends the service the way `stop` does, bridges included. It is
    // watched before the first bridge starts.
    let mut signals = signal_hook::iterator::Signals::new([
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGINT,
    ])?;
    let signalled = svc.clone();
    thread::spawn(move || {
        // The first signal ends the service. The handler goes with it, so a
        // second signal kills the daemon.
        signals.forever().next();
        halt(&signalled);
    });
    let rpc_rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let rpc_ctx = crate::rpc::server::RpcContext::new(svc.clone());
    let bridges = supervise(&svc.settings.bridge, &svc.state, Arc::clone(&svc.stopping));
    let outcome = listen(&listener, &svc, &rpc_ctx, rpc_rt.handle());
    let _ = fs::remove_file(path);
    drop(listener);
    halt(&svc);
    if let Some(bridges) = bridges {
        let _ = bridges.join();
    }
    outcome
}

/// Accept connections until the service is asked to stop.
fn listen(
    listener: &UnixListener,
    svc: &Service,
    rpc_ctx: &crate::rpc::server::RpcContext,
    rpc_rt: &tokio::runtime::Handle,
) -> Result<()> {
    for stream in listener.incoming() {
        let stream = stream?;
        if svc.stopping.load(Ordering::Acquire) {
            break;
        }
        let svc = svc.clone();
        let rpc_ctx = rpc_ctx.clone();
        let rpc_rt = rpc_rt.clone();
        thread::spawn(move || {
            if let Err(error) = handle(stream, svc, rpc_ctx, rpc_rt) {
                eprintln!("praxis: {error}");
            }
        });
    }
    Ok(())
}

/// End the service: the connection that wakes the accept loop is dropped there.
fn halt(svc: &Service) {
    svc.stopping.store(true, Ordering::Release);
    wake_accept(svc);
}

pub(crate) fn wake_accept(svc: &Service) {
    let _ = UnixStream::connect(socket_path(&svc.state));
}

/// Start the configured bridges and watch them from a thread of their own. One
/// that exits is reported and not restarted. When the service stops they are
/// asked to end and, if five seconds later some are still there, killed.
fn supervise(
    config: &[Bridge],
    state: &Path,
    stopping: Arc<AtomicBool>,
) -> Option<thread::JoinHandle<()>> {
    let bridges: Vec<(String, Child)> = config
        .iter()
        .filter_map(|bridge| {
            let child = fs::File::create(state.join(format!("bridge-{}.log", bridge.name)))
                .and_then(|log| {
                    ProcessCommand::new(&bridge.command)
                        .args(&bridge.args)
                        .stdin(Stdio::null())
                        .stdout(Stdio::from(log.try_clone()?))
                        .stderr(Stdio::from(log))
                        .spawn()
                });
            match child {
                Ok(child) => Some((bridge.name.clone(), child)),
                Err(error) => {
                    eprintln!("praxis: bridge {} did not start: {error}", bridge.name);
                    None
                }
            }
        })
        .collect();
    (!bridges.is_empty()).then(|| thread::spawn(move || watch_bridges(bridges, stopping)))
}

fn watch_bridges(mut bridges: Vec<(String, Child)>, stopping: Arc<AtomicBool>) {
    let mut deadline = None;
    while !bridges.is_empty() {
        let mut index = 0;
        while index < bridges.len() {
            if let Ok(Some(status)) = bridges[index].1.try_wait() {
                let (name, _) = bridges.swap_remove(index);
                eprintln!("praxis: bridge {name} exited with {status}");
            } else {
                index += 1;
            }
        }
        if bridges.is_empty() {
            break;
        }
        if stopping.load(Ordering::Acquire) {
            let end = *deadline.get_or_insert_with(|| {
                for (_, child) in &bridges {
                    // The child is unreaped, so its id is still its own.
                    unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
                }
                Instant::now() + Duration::from_secs(5)
            });
            if Instant::now() >= end {
                for (_, child) in &mut bridges {
                    let _ = child.kill();
                }
            }
        }
        thread::sleep(Duration::from_millis(100));
    }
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

/// Serve one connection: one request and the frames it asks for. A request
/// that names an origin is admitted only as far as `[[remote]]` allows, and a
/// request that carries a `client_msg_id` is run once for that id.
fn handle(
    stream: UnixStream,
    svc: Service,
    rpc_ctx: crate::rpc::server::RpcContext,
    rpc_rt: tokio::runtime::Handle,
) -> Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut first = String::new();
    if reader.read_line(&mut first)? == 0 {
        return Ok(());
    }
    if serde_json::from_str::<Value>(&first).is_ok_and(|value| value.get("jsonrpc").is_some()) {
        let leftover = reader.buffer().to_vec();
        drop(reader);
        rpc_rt.spawn(async move {
            if let Err(error) =
                crate::rpc::server::serve_unix(first, leftover, stream, rpc_ctx).await
            {
                eprintln!("praxis: rpc: {error}");
            }
        });
        return Ok(());
    }
    let mut link = Link {
        reader,
        writer: stream,
    };
    let request: Value = serde_json::from_str(&first)?;
    let op = request["op"].as_str();
    if let Err(error) = admit(&svc, &request, op) {
        return link.error(&error.to_string());
    }
    let claim = match request["client_msg_id"].as_str() {
        Some(id) if matches!(op, Some("turn" | "queue" | "steer" | "redirect")) => {
            match history::claim_message(&svc.state, id) {
                Ok(None) => Some(Claim {
                    state: svc.state.clone(),
                    id: id.to_owned(),
                    answered: false,
                }),
                Ok(Some(mut frame)) => {
                    frame["duplicate"] = json!(true);
                    return link.send(&frame);
                }
                Err(error) => return link.error(&error.to_string()),
            }
        }
        _ => None,
    };
    match op {
        Some("turn") => turn(link, request, svc, claim),
        Some("control") => control(link, request, svc),
        Some("attach") => attach(link, request, svc),
        Some("cancel") => cancel(link, request, svc),
        Some("queue") => queue(link, request, svc, claim),
        Some("steer") => steer(link, request, svc, claim),
        Some("redirect") => redirect(link, request, svc, claim),
        Some("dismiss") => dismiss(link, request, svc),
        Some("undo") => undo(link, request, svc),
        Some("decide") => decide(link, request, svc),
        Some("watch") => watch(link, request, svc),
        Some("status") => status(link, request, svc),
        Some("stop") => stop(link, svc),
        Some("agent.spawn") => agent_spawn(link, request, svc),
        Some("agent.list") => agent_list(link, request, svc),
        Some("agent.status") => agent_status(link, request, svc),
        Some("agent.wait") => agent_wait(link, request, svc),
        Some("agent.events") => agent_events(link, request, svc),
        Some("agent.send") => agent_send(link, request, svc),
        Some("agent.cancel") => agent_cancel(link, request, svc),
        Some("session.list") => session_list(link, request, svc),
        Some("session.status") => session_status(link, request, svc),
        Some("session.events") => session_events(link, request, svc),
        Some("session.send") => session_send(link, request, svc),
        Some("session.cancel") => session_cancel(link, request, svc),
        Some("session.control") => session_control(link, request, svc),
        Some("session.watch") => session_watch(link, request, svc),
        Some("session.unwatch") => session_unwatch(link, request, svc),
        other => link.error(&format!("unknown op {other:?}")),
    }
}

/// What a remote origin needs to ask for this operation. `None` is an
/// operation that no remote origin may ask for.
fn permission(op: &str, request: &Value) -> Option<Permission> {
    match op {
        "watch" | "attach" => Some(Permission::Read),
        "turn" => Some(if request["turn"]["message"].is_string() {
            Permission::Message
        } else {
            Permission::Control
        }),
        "control" => Some(Permission::Control),
        "decide" => Some(Permission::Decide),
        "queue" | "steer" | "redirect" | "dismiss" | "cancel" => Some(Permission::Message),
        _ => None,
    }
}

/// The `[[remote]]` entry of a request's origin, when there is one.
pub(crate) fn remote<'a>(settings: &'a Settings, origin: &Value) -> Result<&'a Remote> {
    let origin: Origin =
        serde_json::from_value(origin.clone()).map_err(|_| "origin needs a channel and a user")?;
    settings
        .remote
        .iter()
        .find(|remote| remote.channel == origin.channel && remote.user == origin.user)
        .ok_or_else(|| {
            format!(
                "origin {}/{} is not a configured remote",
                origin.channel, origin.user
            )
            .into()
        })
}

/// The workspaces of a remote that exist and are trusted, named as history
/// names them.
pub(crate) fn admitted(svc: &Service, remote: &Remote) -> Vec<String> {
    remote
        .workspaces
        .iter()
        .filter_map(|path| path.canonicalize().ok())
        .filter(|path| {
            ProjectTrust::resolve(path.clone(), svc.state.clone())
                .is_ok_and(|trust| trust.status.is_trusted())
        })
        .map(|path| path.to_string_lossy().into_owned())
        .collect()
}

/// Admit a request that names an origin. It must come from a configured
/// remote, that remote must hold the permission the operation needs, and the
/// workspace it acts on must be one of the remote's and trusted. A request
/// without an origin comes from the local user, who is not limited.
fn admit(svc: &Service, request: &Value, op: Option<&str>) -> Result<()> {
    let Some(origin) = request.get("origin").filter(|value| !value.is_null()) else {
        return Ok(());
    };
    let op = op.unwrap_or_default();
    let remote = remote(&svc.settings, origin)?;
    let needed = permission(op, request)
        .ok_or_else(|| format!("op {op} is not available to a remote origin"))?;
    if !remote.allow.contains(&needed) {
        return Err(format!("remote {}/{} may not {op}", remote.channel, remote.user).into());
    }
    // `watch` without a workspace is limited to the admitted workspaces when
    // it subscribes; every other operation names a session or a workspace.
    let workspace = match request["workspace"].as_str() {
        Some(workspace) => Some(PathBuf::from(workspace)),
        None => match request["session_id"].as_str() {
            Some(id) => Some(PathBuf::from(
                history::workspace(&svc.state, id)?
                    .ok_or_else(|| format!("unknown session {id}"))?,
            )),
            None => None,
        },
    };
    if let Some(workspace) = workspace {
        let workspace = workspace.canonicalize()?;
        let name = workspace.to_string_lossy().into_owned();
        if !admitted(svc, remote).contains(&name) {
            return Err(format!(
                "workspace {name} is not one of the workspaces remote {}/{} may reach, or it is not trusted",
                remote.channel, remote.user
            )
            .into());
        }
    }
    Ok(())
}

fn status(mut link: Link, request: Value, svc: Service) -> Result<()> {
    link.send(&json!({
        "type": "status",
        "pid": std::process::id(),
        "version": env!("CARGO_PKG_VERSION"),
        "build_match": request["build"] == build_id()?,
        "sessions": active_sessions(&svc),
    }))
}

pub(crate) struct OpError {
    pub(crate) code: crate::rpc::types::RpcErrorCode,
    pub(crate) message: String,
}

impl OpError {
    fn new(code: crate::rpc::types::RpcErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub(crate) fn classify(error: impl std::fmt::Display) -> Self {
        use crate::rpc::types::RpcErrorCode;
        let message = error.to_string();
        let code = if message.contains("unknown session")
            || message.contains("unknown watch")
            || message.contains("no pending message")
            || message.contains("no assistant reply")
        {
            RpcErrorCode::NotFound
        } else if message.contains("in progress") || message.contains("active work:") {
            RpcErrorCode::Busy
        } else if message.contains("already_resolved") || message.contains("already delivered") {
            RpcErrorCode::AlreadyResolved
        } else if message.contains("not a configured remote")
            || message.contains("may not")
            || message.contains("not one of the workspaces")
        {
            RpcErrorCode::Denied
        } else if message.contains("foreground")
            || message.contains("belongs to another workspace")
            || message.contains("no active turn")
            || message.contains("no matching active turn")
            || message.contains("does not accept steer")
            || message.contains("cannot be empty")
            || message.contains("empty message")
            || message.contains("needs a session")
        {
            RpcErrorCode::Invalid
        } else {
            RpcErrorCode::Failed
        };
        Self { code, message }
    }
}

pub(crate) struct StartedTurnInfo {
    pub(crate) session_id: String,
    pub(crate) turn_id: String,
    pub(crate) model: Option<String>,
    pub(crate) effort: Option<String>,
    pub(crate) created: bool,
}

pub(crate) fn begin_stop(svc: &Service) -> std::result::Result<(), OpError> {
    let lifecycle = svc.lifecycle.lock().unwrap();
    let busy: Vec<_> = active_sessions(svc)
        .into_iter()
        .filter(|session| session["busy"] == true)
        .map(|session| {
            format!(
                "{} {}",
                session["session_id"].as_str().unwrap_or_default(),
                session["turn_id"].as_str().unwrap_or("undo")
            )
        })
        .collect();
    if !busy.is_empty() {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Busy,
            format!("active work: {}", busy.join(", ")),
        ));
    }
    svc.stopping.store(true, Ordering::Release);
    drop(lifecycle);
    Ok(())
}

fn stop(mut link: Link, svc: Service) -> Result<()> {
    if let Err(err) = begin_stop(&svc) {
        return link.error(&err.message);
    }
    link.send(&json!({"type": "stopped"}))?;
    // Wake the blocking accept without polling while the daemon is idle.
    halt(&svc);
    Ok(())
}

/// The sessions that have work or a subscriber right now.
fn active_sessions(svc: &Service) -> Vec<Value> {
    svc.registry
        .lock()
        .unwrap()
        .iter()
        .filter_map(|(id, slot)| {
            let entry = slot.entry.lock().unwrap();
            let busy = entry.working || entry.undoing;
            if !busy && entry.subscribers.is_empty() {
                return None;
            }
            let name = history::identity(&svc.state, id)
                .ok()
                .flatten()
                .and_then(|(_, name)| name);
            Some(json!({
                "session_id": id,
                "busy": busy,
                "turn_id": entry.active.as_ref().map(|turn| turn.id.as_str()),
                "subscribers": entry.subscribers.len(),
                "parent": slot.parent,
                "name": name,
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

pub(crate) type StartTurnOutcome = (
    StartedTurnInfo,
    Option<Subscription>,
    Option<Receiver<Frame>>,
);

#[allow(clippy::too_many_arguments)]
pub(crate) fn start_turn_op(
    svc: &Service,
    op: TurnOp,
    id: Option<&str>,
    options: Options,
    origin: Option<Value>,
    claim: Option<Claim>,
    subscribe: bool,
    make_claim: impl FnOnce(&StartedTurnInfo) -> Value,
) -> std::result::Result<StartTurnOutcome, OpError> {
    op.check().map_err(OpError::classify)?;
    if id.is_none() && !matches!(op, TurnOp::Message(_)) {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            "this turn needs a session",
        ));
    }
    let config = Config::load_for(options, Some(CatalogUse::Turn)).map_err(OpError::classify)?;
    let lifecycle = svc.lifecycle.lock().unwrap();
    if svc.stopping.load(Ordering::Relaxed) {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Failed,
            "daemon is stopping",
        ));
    }
    if let Some(id) = id {
        let existing = slot(&svc.registry, &svc.state, id).map_err(OpError::classify)?;
        let guard = existing.entry.lock().unwrap();
        if guard.working || guard.undoing {
            return Err(OpError::new(
                crate::rpc::types::RpcErrorCode::Busy,
                format!("session {id} has a turn or undo in progress"),
            ));
        }
    }
    let mut session = match id {
        Some(id) => Session::resume(&config, id).map_err(OpError::classify)?,
        None => Session::create(&config).map_err(OpError::classify)?,
    };
    let created = id.is_none();
    let session_id = session.id().to_owned();
    let turn = match &op {
        TurnOp::Compact {} => Ok(Turn::new(
            format!("compact-{:x}", rand::random::<u64>()),
            false,
            0,
        )),
        TurnOp::Message(_) => session.next_turn().map(|id| Turn::new(id, true, 0)),
        _ => session.next_turn().map(|id| Turn::new(id, false, 0)),
    }
    .map_err(OpError::classify)?;
    let session_slot = slot(&svc.registry, &svc.state, &session_id).map_err(OpError::classify)?;
    session.set_event_lock(Arc::clone(&session_slot.event_lock));
    let (subscription, rx) = {
        let mut guard = session_slot.entry.lock().unwrap();
        let (sub, rx) = if subscribe {
            let (tx, rx) = mpsc::unbounded_channel();
            (
                Some(Subscription::push(
                    &session_slot.entry,
                    &mut guard,
                    tx,
                    true,
                )),
                Some(rx),
            )
        } else {
            (None, None)
        };
        guard.active = Some(Arc::clone(&turn));
        guard.working = true;
        guard.user_paused = false;
        (sub, rx)
    };
    let _ = history::set_unattended(&svc.state, &session_id, 0);
    drop(lifecycle);
    observe(&mut session, &session_slot, &svc.watchers);
    let info = StartedTurnInfo {
        session_id,
        turn_id: turn.id.clone(),
        model: session.fixed().model.name.clone(),
        effort: session.fixed().model.effort.clone(),
        created,
    };
    let work = Work {
        op,
        source_seq: None,
        origin,
        from: None,
        from_name: None,
        turn,
    };
    let claim_value = make_claim(&info);
    let outcome = answered(claim, &claim_value);
    let svc_clone = svc.clone();
    thread::spawn(move || drive(session, config, session_slot, work, svc_clone));
    outcome.map_err(OpError::classify)?;
    Ok((info, subscription, rx))
}

/// Open the session, announce it, and hand the turn to a writer thread. The
/// connection only follows the turn: losing it never stops the turn.
fn turn(mut link: Link, request: Value, svc: Service, claim: Option<Claim>) -> Result<()> {
    let op: TurnOp = match serde_json::from_value(request["turn"].clone()) {
        Ok(op) => op,
        Err(err) => return link.error(&err.to_string()),
    };
    let id = request["session_id"].as_str();
    let options = match request_options(&request, &svc.state) {
        Ok(options) => options,
        Err(error) => return link.error(&error.to_string()),
    };
    let accepted_json = |info: &StartedTurnInfo| {
        json!({
            "type": "accepted",
            "session_id": info.session_id,
            "turn_id": info.turn_id,
            "model": info.model,
            "effort": info.effort,
            "created": info.created,
        })
    };
    let (info, subscription, rx) = match start_turn_op(
        &svc,
        op,
        id,
        options,
        origin_of(&request),
        claim,
        true,
        accepted_json,
    ) {
        Ok(started) => started,
        Err(err) => return link.error(&err.message),
    };
    let accepted = accepted_json(&info);
    let outcome = link
        .send(&accepted)
        .and_then(|()| follow(link, rx.unwrap()));
    drop(subscription);
    outcome
}

pub(crate) fn run_control_op(
    svc: &Service,
    id: &str,
    op: ControlOp,
    options: Options,
) -> std::result::Result<String, OpError> {
    let wanted = match &op {
        ControlOp::SetModel(name) => CatalogUse::Model(name),
        _ => CatalogUse::Turn,
    };
    let config = Config::load_for(options, Some(wanted)).map_err(OpError::classify)?;
    let session_slot = slot(&svc.registry, &svc.state, id).map_err(OpError::classify)?;
    let lifecycle = svc.lifecycle.lock().unwrap();
    if svc.stopping.load(Ordering::Relaxed) {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Failed,
            "daemon is stopping",
        ));
    }
    {
        let mut guard = session_slot.entry.lock().unwrap();
        if guard.working || guard.undoing {
            return Err(OpError::new(
                crate::rpc::types::RpcErrorCode::Busy,
                format!("session {id} has a turn or undo in progress"),
            ));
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
        observe(&mut session, &session_slot, &svc.watchers);
        session.run_control(&config, op)
    })();
    drop(flag);
    result.map_err(OpError::classify)
}

/// Run one control operation on the session writer and report what it did.
/// A control operation shares the exclusive flag with undo: it never overlaps
/// a turn.
fn control(mut link: Link, request: Value, svc: Service) -> Result<()> {
    let op: ControlOp = match serde_json::from_value(request["control"].clone()) {
        Ok(op) => op,
        Err(err) => return link.error(&err.to_string()),
    };
    let Some(id) = request["session_id"].as_str() else {
        return link.error("control without a session id");
    };
    let options = match request_options(&request, &svc.state) {
        Ok(options) => options,
        Err(error) => return link.error(&error.to_string()),
    };
    match run_control_op(&svc, id, op, options) {
        Ok(report) => link.send(&json!({"type": "done", "report": report})),
        Err(error) => link.error(&error.message),
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn queue_op(
    svc: &Service,
    id: &str,
    text: &str,
    replaced: Option<i64>,
    options: Options,
    origin: Option<Value>,
    claim: Option<Claim>,
    make_claim: impl FnOnce(i64, Option<&str>) -> Value,
) -> std::result::Result<(i64, Option<String>), OpError> {
    if text.trim().is_empty() {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            "queue message cannot be empty",
        ));
    }
    let workspace = options.workspace.as_deref().ok_or_else(|| {
        OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            "queue without a workspace",
        )
    })?;
    history::require_workspace(workspace, &svc.state, id).map_err(OpError::classify)?;
    let session_slot = slot(&svc.registry, &svc.state, id).map_err(OpError::classify)?;
    let lifecycle = svc.lifecycle.lock().unwrap();
    if svc.stopping.load(Ordering::Relaxed) {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Failed,
            "daemon is stopping",
        ));
    }
    let _event_guard = session_slot.event_lock.lock().unwrap();
    let mut guard = session_slot.entry.lock().unwrap();
    if guard.undoing {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Busy,
            format!("session {id} has an undo in progress"),
        ));
    }
    if guard.working {
        let event = append_inbox(
            svc,
            &session_slot,
            &mut guard,
            "inbox",
            "inbox_queued",
            json!({"text": text}),
            replaced,
            origin.as_ref(),
        )
        .map_err(OpError::classify)?;
        guard.queue.push_back(InboxMessage {
            seq: event.seq,
            text: text.to_owned(),
            origin,
            from: None,
            from_name: None,
            depth: 0,
            how: "queue".into(),
        });
        guard.user_paused = false;
        let _ = history::set_unattended(&svc.state, id, 0);
        drop(guard);
        drop(_event_guard);
        drop(lifecycle);
        let claim_val = make_claim(event.seq, None);
        answered(claim, &claim_val).map_err(OpError::classify)?;
        return Ok((event.seq, None));
    }
    ensure_not_foreground(&svc.state, id, &guard).map_err(OpError::classify)?;
    let config = Config::load_for(options, Some(CatalogUse::Turn)).map_err(OpError::classify)?;
    let mut session = Session::resume(&config, id).map_err(OpError::classify)?;
    let event = append_inbox(
        svc,
        &session_slot,
        &mut guard,
        "inbox",
        "inbox_queued",
        json!({"text": text}),
        replaced,
        origin.as_ref(),
    )
    .map_err(OpError::classify)?;
    guard.delivering.insert(event.seq);
    guard.user_paused = false;
    let _ = history::set_unattended(&svc.state, id, 0);
    let next_id = session.next_turn().map_err(OpError::classify)?;
    let turn = Turn::new(next_id.clone(), true, 0);
    guard.active = Some(Arc::clone(&turn));
    guard.working = true;
    session.set_event_lock(Arc::clone(&session_slot.event_lock));
    observe(&mut session, &session_slot, &svc.watchers);
    drop(guard);
    drop(_event_guard);
    drop(lifecycle);
    let work = Work {
        op: TurnOp::Message(text.to_owned()),
        source_seq: Some(event.seq),
        origin,
        from: None,
        from_name: None,
        turn,
    };
    let svc_clone = svc.clone();
    thread::spawn(move || drive(session, config, session_slot, work, svc_clone));
    let claim_val = make_claim(event.seq, Some(&next_id));
    answered(claim, &claim_val).map_err(OpError::classify)?;
    Ok((event.seq, Some(next_id)))
}

/// Queue a follow-up prompt for the next turn of a session. If the session is
/// busy, it runs after the current turn finishes normally. If the session is
/// idle, it starts immediately.
fn queue(mut link: Link, request: Value, svc: Service, claim: Option<Claim>) -> Result<()> {
    let Some(id) = request["session_id"].as_str() else {
        return link.error("queue without a session id");
    };
    let Some(text) = request["text"].as_str() else {
        return link.error("queue without message text");
    };
    let replaced = match replaces(&request) {
        Ok(replaced) => replaced,
        Err(message) => return link.error(message),
    };
    let Some(workspace) = request["workspace"].as_str() else {
        return link.error("queue without a workspace");
    };
    let field = |key: &str| request[key].as_str().map(str::to_owned);
    let options = Options {
        workspace: Some(PathBuf::from(workspace)),
        config: field("config").map(PathBuf::from),
        state_dir: Some(svc.state.clone()),
        model: field("model"),
        base_url: field("base_url"),
        ..Default::default()
    };
    match queue_op(
        &svc,
        id,
        text,
        replaced,
        options,
        origin_of(&request),
        claim,
        |seq, turn| queued_frame(id, seq, turn, replaced),
    ) {
        Ok((seq, turn)) => link.send(&queued_frame(id, seq, turn.as_deref(), replaced)),
        Err(error) => link.error(&error.message),
    }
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
#[allow(clippy::too_many_arguments)]
fn append_inbox(
    svc: &Service,
    slot: &SessionSlot,
    guard: &mut Entry,
    turn: &str,
    kind: &str,
    mut payload: Value,
    replaced: Option<i64>,
    origin: Option<&Value>,
) -> Result<Event> {
    if let Some(seq) = replaced {
        abandon(svc, slot, guard, seq, origin)?;
        payload["replaces"] = json!(seq);
    }
    if let Some(origin) = origin {
        payload["origin"] = origin.clone();
    }
    let event = history::publish(&svc.state, &slot.id, turn, kind, &payload, |event| {
        notify_watchers(&slot.id, &slot.workspace, &svc.watchers, event)
    })?;
    send_all(guard, Frame::Line(event_line(&event)));
    Ok(event)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn steer_op(
    svc: &Service,
    id: &str,
    text: &str,
    turn_id: Option<&str>,
    replaced: Option<i64>,
    origin: Option<Value>,
    claim: Option<Claim>,
    make_claim: impl FnOnce(&str, i64, bool) -> Value,
) -> std::result::Result<(String, i64, bool), OpError> {
    if text.trim().is_empty() {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            "steer message cannot be empty",
        ));
    }
    let session_slot = slot(&svc.registry, &svc.state, id).map_err(OpError::classify)?;
    let _event_guard = session_slot.event_lock.lock().unwrap();
    let mut guard = session_slot.entry.lock().unwrap();
    let Some(active) = guard.active.clone() else {
        return Err(OpError::classify(no_active_turn(&svc.state, id, &guard)));
    };
    if let Some(turn_id) = turn_id
        && turn_id != active.id
    {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            format!("session {id} has no matching active turn {turn_id}"),
        ));
    }
    if !active.steerable {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            format!("active turn {} does not accept steer", active.id),
        ));
    }
    let target_turn = active.id.clone();
    let event = append_inbox(
        svc,
        &session_slot,
        &mut guard,
        &target_turn,
        "inbox_steered",
        json!({"text": text, "target_turn": target_turn}),
        replaced,
        origin.as_ref(),
    )
    .map_err(OpError::classify)?;
    guard.user_paused = false;
    let _ = history::set_unattended(&svc.state, id, 0);
    let retained = if active.accepting_steer.load(Ordering::Acquire) {
        guard.steers.push_back(InboxMessage {
            seq: event.seq,
            text: text.to_owned(),
            origin,
            from: None,
            from_name: None,
            depth: 0,
            how: "steer".into(),
        });
        false
    } else {
        true
    };
    drop(guard);
    drop(_event_guard);
    let claim_val = make_claim(&target_turn, event.seq, retained);
    answered(claim, &claim_val).map_err(OpError::classify)?;
    Ok((target_turn, event.seq, retained))
}

/// Bind a follow-up constraint to the active turn. Delivered after paired tool
/// outputs or before the turn closes; if the turn has already closed its inbox,
/// the message is kept in SQLite as retained/undelivered.
fn steer(mut link: Link, request: Value, svc: Service, claim: Option<Claim>) -> Result<()> {
    let Some(id) = request["session_id"].as_str() else {
        return link.error("steer without a session id");
    };
    let Some(text) = request["text"].as_str() else {
        return link.error("steer without message text");
    };
    let replaced = match replaces(&request) {
        Ok(replaced) => replaced,
        Err(message) => return link.error(message),
    };
    let turn_id = request["turn_id"].as_str();
    let steered_json = |target_turn: &str, seq: i64, retained: bool| {
        let mut frame = json!({
            "type": "steered",
            "session_id": id,
            "turn_id": target_turn,
            "seq": seq,
            "retained": retained,
        });
        if let Some(replaced) = replaced {
            frame["replaces"] = json!(replaced);
        }
        frame
    };
    match steer_op(
        &svc,
        id,
        text,
        turn_id,
        replaced,
        origin_of(&request),
        claim,
        steered_json,
    ) {
        Ok((target_turn, seq, retained)) => link.send(&steered_json(&target_turn, seq, retained)),
        Err(error) => link.error(&error.message),
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn redirect_op(
    svc: &Service,
    id: &str,
    text: &str,
    turn_id: Option<&str>,
    origin: Option<Value>,
    claim: Option<Claim>,
    make_claim: impl FnOnce(&str, i64) -> Value,
) -> std::result::Result<(String, i64), OpError> {
    if text.trim().is_empty() {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            "redirect message cannot be empty",
        ));
    }
    let session_slot = slot(&svc.registry, &svc.state, id).map_err(OpError::classify)?;
    let (target_turn, seq, cancellation) = {
        let _event_guard = session_slot.event_lock.lock().unwrap();
        let mut guard = session_slot.entry.lock().unwrap();
        let Some(active) = guard.active.clone() else {
            return Err(OpError::classify(no_active_turn(&svc.state, id, &guard)));
        };
        if let Some(turn_id) = turn_id
            && turn_id != active.id
        {
            return Err(OpError::new(
                crate::rpc::types::RpcErrorCode::Invalid,
                format!("session {id} has no matching active turn {turn_id}"),
            ));
        }
        let target_turn = active.id.clone();
        let mut payload = json!({"text": text, "target_turn": target_turn});
        if let Some(origin) = &origin {
            payload["origin"] = origin.clone();
        }
        let event = history::publish(
            &svc.state,
            &session_slot.id,
            &target_turn,
            "inbox_redirected",
            &payload,
            |event| {
                notify_watchers(
                    &session_slot.id,
                    &session_slot.workspace,
                    &svc.watchers,
                    event,
                )
            },
        )
        .map_err(OpError::classify)?;
        send_all(&mut guard, Frame::Line(event_line(&event)));
        // Pause existing queued items and undelivered steers: they remain
        // persisted in SQLite as undelivered and will not auto-run.
        guard.queue.clear();
        guard.steers.clear();
        active.accepting_steer.store(false, Ordering::Release);
        guard.user_paused = false;
        let _ = history::set_unattended(&svc.state, id, 0);
        let overridden = guard.set_redirect(InboxMessage {
            seq: event.seq,
            text: text.to_owned(),
            origin: origin.clone(),
            from: None,
            from_name: None,
            depth: 0,
            how: "redirect".into(),
        });
        // The later redirect overrides the earlier one, which is never delivered.
        if let Some(overridden) = overridden {
            abandon(
                svc,
                &session_slot,
                &mut guard,
                overridden.seq,
                origin.as_ref(),
            )
            .map_err(OpError::classify)?;
        }
        (target_turn, event.seq, active.cancellation.clone())
    };
    cancellation.cancel();
    let claim_val = make_claim(&target_turn, seq);
    answered(claim, &claim_val).map_err(OpError::classify)?;
    Ok((target_turn, seq))
}

/// Cancel the active turn, pause any pending queue/steer messages so they stay
/// retained in history, and start the new direction once the active turn settles.
fn redirect(mut link: Link, request: Value, svc: Service, claim: Option<Claim>) -> Result<()> {
    let Some(id) = request["session_id"].as_str() else {
        return link.error("redirect without a session id");
    };
    let Some(text) = request["text"].as_str() else {
        return link.error("redirect without message text");
    };
    let turn_id = request["turn_id"].as_str();
    let redirected_json = |target_turn: &str, seq: i64| {
        json!({
            "type": "redirected",
            "session_id": id,
            "turn_id": target_turn,
            "seq": seq,
        })
    };
    match redirect_op(
        &svc,
        id,
        text,
        turn_id,
        origin_of(&request),
        claim,
        redirected_json,
    ) {
        Ok((target_turn, seq)) => link.send(&redirected_json(&target_turn, seq)),
        Err(error) => link.error(&error.message),
    }
}

pub(crate) fn dismiss_op(
    svc: &Service,
    id: &str,
    seq: i64,
    workspace: Option<&Path>,
    origin: Option<Value>,
) -> std::result::Result<(), OpError> {
    if let Some(workspace) = workspace {
        history::require_workspace(workspace, &svc.state, id).map_err(OpError::classify)?;
    }
    let session_slot = slot(&svc.registry, &svc.state, id).map_err(OpError::classify)?;
    let _event_guard = session_slot.event_lock.lock().unwrap();
    let mut guard = session_slot.entry.lock().unwrap();
    ensure_not_foreground(&svc.state, id, &guard).map_err(OpError::classify)?;
    abandon(svc, &session_slot, &mut guard, seq, origin.as_ref()).map_err(OpError::classify)?;
    Ok(())
}

/// Dismiss one pending or retained inbox message by its event sequence number.
fn dismiss(mut link: Link, request: Value, svc: Service) -> Result<()> {
    let Some(id) = request["session_id"].as_str() else {
        return link.error("dismiss without a session id");
    };
    let Some(seq) = request["seq"].as_i64() else {
        return link.error("dismiss without a message seq");
    };
    let Some(workspace) = request["workspace"].as_str() else {
        return link.error("dismiss without a workspace");
    };
    if let Err(error) = dismiss_op(
        &svc,
        id,
        seq,
        Some(Path::new(workspace)),
        origin_of(&request),
    ) {
        return link.error(&error.message);
    }
    link.send(&json!({
        "type": "dismissed",
        "session_id": id,
        "seq": seq,
    }))
}

pub(crate) fn acquire_undo(
    svc: &Service,
    id: &str,
) -> std::result::Result<(SessionSlot, UndoFlag), OpError> {
    let session_slot = slot(&svc.registry, &svc.state, id).map_err(OpError::classify)?;
    let lifecycle = svc.lifecycle.lock().unwrap();
    if svc.stopping.load(Ordering::Relaxed) {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Failed,
            "daemon is stopping",
        ));
    }
    {
        let mut guard = session_slot.entry.lock().unwrap();
        if guard.working || guard.undoing {
            return Err(OpError::new(
                crate::rpc::types::RpcErrorCode::Busy,
                format!("session {id} has a turn or undo in progress"),
            ));
        }
        guard.undoing = true;
    }
    drop(lifecycle);
    let flag = UndoFlag {
        entry: Arc::clone(&session_slot.entry),
    };
    Ok((session_slot, flag))
}

pub(crate) fn execute_undo(
    svc: &Service,
    session_slot: &SessionSlot,
    id: &str,
    options: Options,
) -> Result<String> {
    let config = Config::load(options)?;
    let mut session = Session::resume(&config, id)?;
    session.set_event_lock(Arc::clone(&session_slot.event_lock));
    observe(&mut session, session_slot, &svc.watchers);
    let mut decider = Decider {
        svc,
        slot: session_slot,
        turn: UNDO,
        cancellation: None,
        rule: svc.settings.decisions.undo,
    };
    session.undo(&mut decider)
}

/// Undo through the same registry and history lock as a running turn. The
/// connection subscribes to the session and a thread writes what the session
/// produces, while this thread holds the session open until anybody answers
/// the one decision an undo asks. The complete plan is checked again before
/// any file is changed.
fn undo(mut link: Link, request: Value, svc: Service) -> Result<()> {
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
        state_dir: Some(svc.state.clone()),
        ..Default::default()
    };
    let (session_slot, flag) = match acquire_undo(&svc, id) {
        Ok(acquired) => acquired,
        Err(error) => return link.error(&error.message),
    };
    let (tx, rx) = mpsc::unbounded_channel();
    let subscription = {
        let mut guard = session_slot.entry.lock().unwrap();
        Subscription::push(&session_slot.entry, &mut guard, tx.clone(), false)
    };
    let writer = thread::spawn(move || follow(link, rx).map_err(|error| error.to_string()));
    let result = execute_undo(&svc, &session_slot, id, options);
    drop(flag);
    let end = match &result {
        Ok(text) => json!({"type": "result", "text": text}).to_string(),
        Err(error) => json!({"type": "error", "message": error.to_string()}).to_string(),
    };
    // Only this connection ends; other subscribers of the session stay attached.
    let _ = tx.send(Frame::End(end));
    drop(subscription);
    // The thread reports a string: the daemon's error type cannot cross a thread.
    writer
        .join()
        .unwrap_or(Err("the connection thread panicked".into()))
        .map_err(Into::into)
}

pub(crate) struct UndoFlag {
    entry: Shared,
}

impl Drop for UndoFlag {
    fn drop(&mut self) {
        self.entry.lock().unwrap().undoing = false;
    }
}

pub(crate) fn answer_decision_op(
    svc: &Service,
    id: &str,
    decision: &str,
    accepted: bool,
    origin: Option<Value>,
) -> std::result::Result<(), OpError> {
    let session_slot = slot(&svc.registry, &svc.state, id).map_err(OpError::classify)?;
    let answered = {
        let guard = session_slot.entry.lock().unwrap();
        match guard.decisions.get(decision) {
            None => false,
            Some(answer) => {
                let mut answer = answer.lock().unwrap();
                if answer.is_some() {
                    false
                } else {
                    *answer = Some((accepted, origin));
                    true
                }
            }
        }
    };
    if !answered {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::AlreadyResolved,
            "already_resolved",
        ));
    }
    Ok(())
}

/// Answer an open decision of a session. The first answer is the one the
/// session writer acts on; every later one learns that the decision is
/// resolved.
fn decide(mut link: Link, request: Value, svc: Service) -> Result<()> {
    let (Some(id), Some(decision), Some(accepted)) = (
        request["session_id"].as_str(),
        request["decision_id"].as_str(),
        request["accepted"].as_bool(),
    ) else {
        return link.error("decide needs a session id, a decision id and accepted");
    };
    if let Err(error) = answer_decision_op(&svc, id, decision, accepted, origin_of(&request)) {
        return link.error(&error.message);
    }
    link.send(&json!({
        "type": "decided",
        "session_id": id,
        "decision_id": decision,
        "accepted": accepted,
    }))
}

/// Follow the lifecycle of every session, or of the sessions of some
/// workspaces. Like `attach`, the subscription comes before the backfill: an
/// event written in between arrives twice at most, and the client drops the
/// copy whose cursor it already has.
fn watch(mut link: Link, request: Value, svc: Service) -> Result<()> {
    let after = match &request["after"] {
        Value::Null => 0,
        value => match value.as_i64().filter(|after| *after >= 0) {
            Some(after) => after,
            None => return link.error("watch needs a non-negative after"),
        },
    };
    let workspaces = match watched_workspaces(&request, &svc) {
        Ok(workspaces) => workspaces,
        Err(error) => return link.error(&error.to_string()),
    };
    let (tx, rx) = mpsc::unbounded_channel();
    let watching = Watching::push(&svc.watchers, tx, workspaces.clone());
    let outcome = (|| {
        link.send(&json!({"type": "watching"}))?;
        for watched in history::lifecycle(&svc.state, after)? {
            if workspaces.is_empty() || workspaces.contains(&watched.workspace) {
                link.line(&watch_line(
                    &watched.session,
                    &watched.workspace,
                    &watched.event,
                ))?;
            }
        }
        link.send(&json!({"type": "caught_up"}))?;
        follow(link, rx)
    })();
    drop(watching);
    outcome
}

/// The workspaces a `watch` request follows: the one it names, or for a
/// remote origin that names none, every workspace it is admitted to.
fn watched_workspaces(request: &Value, svc: &Service) -> Result<Vec<String>> {
    if let Some(workspace) = request["workspace"].as_str() {
        return Ok(vec![
            Path::new(workspace)
                .canonicalize()?
                .to_string_lossy()
                .into_owned(),
        ]);
    }
    match request.get("origin").filter(|value| !value.is_null()) {
        Some(origin) => Ok(admitted(svc, remote(&svc.settings, origin)?)),
        None => Ok(Vec::new()),
    }
}

pub(crate) fn cancel_turn_op(
    svc: &Service,
    session_id: &str,
    turn_id: Option<&str>,
) -> std::result::Result<String, OpError> {
    let session_slot = svc.registry.lock().unwrap().get(session_id).cloned();
    if let Some(slot) = &session_slot {
        let _events = slot.event_lock.lock().unwrap();
        let mut guard = slot.entry.lock().unwrap();
        if let Some(turn) = guard.active.clone()
            && turn_id.is_none_or(|id| id == turn.id)
            && turn.cancellation.cancel()
        {
            turn.accepting_steer.store(false, Ordering::Release);
            guard.user_paused = true;
            retain_foreign(svc, slot, &mut guard);
            return Ok(turn.id.clone());
        }
    }
    let active = session_slot.and_then(|slot| slot.entry.lock().unwrap().active.clone());
    let held = history::held(&svc.state, session_id).unwrap_or(false);
    Err(match (held && active.is_none(), turn_id) {
        (true, _) => OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            foreground_message(session_id),
        ),
        (false, Some(turn_id)) => OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            format!("session {session_id} has no matching active turn {turn_id}"),
        ),
        (false, None) => OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            format!("session {session_id} has no active turn"),
        ),
    })
}

/// Cancel the active turn, or only the turn the request names. Reading the active turn and
/// cancelling its private handle happen under the same registry lock, so a
/// stale id cannot reach a turn that followed it.
fn cancel(mut link: Link, request: Value, svc: Service) -> Result<()> {
    let Some(session_id) = request["session_id"].as_str() else {
        return link.error("cancel without a session id");
    };
    let turn_id = request["turn_id"].as_str();
    match cancel_turn_op(&svc, session_id, turn_id) {
        Ok(turn_id) => link.send(&json!({
            "type": "cancelled",
            "session_id": session_id,
            "turn_id": turn_id,
        })),
        Err(error) => link.error(&error.message),
    }
}

/// Subscribe first, then read the events above `after` from the database, so
/// an event written in between arrives twice at most and the client can drop
/// the copy it already has.
fn attach(mut link: Link, request: Value, svc: Service) -> Result<()> {
    let Some(id) = request["session_id"].as_str() else {
        return link.error("attach without a session id");
    };
    let Some(after) = request["after"].as_i64().filter(|after| *after >= 0) else {
        return link.error("attach needs a non-negative after");
    };
    let session_slot = match slot(&svc.registry, &svc.state, id) {
        Ok(session_slot) => session_slot,
        Err(error) => return link.error(&error.to_string()),
    };
    let (tx, rx) = mpsc::unbounded_channel();
    let (subscription, active, busy) = {
        let mut guard = session_slot.entry.lock().unwrap();
        let subscription = Subscription::push(&session_slot.entry, &mut guard, tx, false);
        let active = guard.active.as_ref().map(|turn| turn.id.clone());
        (subscription, active, guard.working)
    };
    let outcome = attach_body(link, rx, &svc.state, id, after, active, busy);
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

const OWNER_ENDED: &str = "所有者回合已结束";

fn running_children(svc: &Service) -> u32 {
    svc.registry
        .lock()
        .unwrap()
        .values()
        .filter(|slot| slot.parent.is_some() && slot.entry.lock().unwrap().working)
        .count() as u32
}

fn child_running(svc: &Service, id: &str) -> bool {
    svc.registry
        .lock()
        .unwrap()
        .get(id)
        .is_some_and(|slot| slot.entry.lock().unwrap().working)
}

/// Cancel child turns that still belong to a parent turn that just ended.
fn reap_owned(svc: &Service, parent: &str, turn: &str) {
    let children: Vec<String> = svc
        .spawned
        .lock()
        .unwrap()
        .iter()
        .filter(|item| item.parent == parent && item.parent_turn == turn && !item.detached)
        .map(|item| item.child.clone())
        .collect();
    for child in children {
        let slot = svc.registry.lock().unwrap().get(&child).cloned();
        if let Some(slot) = slot
            && let Some(active) = slot.entry.lock().unwrap().active.clone()
        {
            active.cancellation.cancel_because(OWNER_ENDED);
        }
    }
}

pub(crate) fn require_child_op(
    svc: &Service,
    caller: &str,
    target: &str,
) -> std::result::Result<(), OpError> {
    match history::identity(&svc.state, target).map_err(OpError::classify)? {
        None => Err(OpError::new(
            crate::rpc::types::RpcErrorCode::NotFound,
            format!("unknown session {target}"),
        )),
        Some((Some(parent), _)) if parent == caller => Ok(()),
        Some(_) => Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Denied,
            format!("session {target} is not a child of this session"),
        )),
    }
}

fn require_child(svc: &Service, caller: &str, target: &str) -> Result<()> {
    require_child_op(svc, caller, target).map_err(|e| e.message.into())
}

fn caller_of(request: &Value) -> Result<&str> {
    request["session_id"]
        .as_str()
        .ok_or_else(|| "agent request without a session id".into())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn agent_spawn_op(
    svc: &Service,
    caller: &str,
    parent_turn: &str,
    prompt: &str,
    name: Option<&str>,
    model: Option<String>,
    effort: Option<String>,
    detach: bool,
    notify: bool,
) -> std::result::Result<String, OpError> {
    if prompt.trim().is_empty() {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            "agent.spawn needs a prompt",
        ));
    }
    if parent_turn.is_empty() {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            "agent.spawn without a turn id",
        ));
    }
    let name = name.filter(|name| !name.is_empty());
    let model = model.filter(|model| !model.is_empty());
    let effort = effort.filter(|effort| !effort.is_empty());
    match history::identity(&svc.state, caller).map_err(OpError::classify)? {
        Some((Some(_), _)) => {
            return Err(OpError::new(
                crate::rpc::types::RpcErrorCode::Denied,
                "nested delegation is not allowed",
            ));
        }
        Some((None, _)) => {}
        None => {
            return Err(OpError::new(
                crate::rpc::types::RpcErrorCode::NotFound,
                format!("unknown session {caller}"),
            ));
        }
    }
    if let Some(name) = name
        && history::name_taken(&svc.state, name).map_err(OpError::classify)?
    {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            format!("name {name} is already in use"),
        ));
    }
    let workspace = history::workspace(&svc.state, caller)
        .map_err(OpError::classify)?
        .ok_or_else(|| {
            OpError::new(
                crate::rpc::types::RpcErrorCode::NotFound,
                format!("unknown session {caller}"),
            )
        })?;
    let config = Config::load_for(
        Options {
            workspace: Some(PathBuf::from(workspace)),
            state_dir: Some(svc.state.clone()),
            ..Default::default()
        },
        Some(CatalogUse::Turn),
    )
    .map_err(OpError::classify)?;
    let lifecycle = svc.lifecycle.lock().unwrap();
    if svc.stopping.load(Ordering::Relaxed) {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Failed,
            "daemon is stopping",
        ));
    }
    let max = svc.settings.agents.max_running;
    if running_children(svc) >= max {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Limit,
            format!("max_running {max} reached"),
        ));
    }
    let mut session = crate::agent::open_spawned(&config, caller, name, model, effort)
        .map_err(OpError::classify)?;
    let id = session.id().to_owned();
    let parent_depth = sender_depth(svc, caller);
    let wake_limit = svc.settings.agents.max_wake_depth;
    if parent_depth >= wake_limit {
        let _ = session.discard();
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Limit,
            format!("max_wake_depth {wake_limit} reached"),
        ));
    }
    let turn = match session.next_turn() {
        Ok(turn) => Turn::new(turn, true, parent_depth + 1),
        Err(error) => {
            let _ = session.discard();
            return Err(OpError::classify(error));
        }
    };
    let session_slot = match slot(&svc.registry, &svc.state, &id) {
        Ok(slot) => slot,
        Err(error) => {
            let _ = session.discard();
            return Err(OpError::classify(error));
        }
    };
    session.set_event_lock(Arc::clone(&session_slot.event_lock));
    let payload = json!({
        "childSessionId": id,
        "name": name,
        "detached": detach,
    });
    if let Ok(parent_slot) = slot(&svc.registry, &svc.state, caller) {
        let _events = parent_slot.event_lock.lock().unwrap();
        let mut guard = parent_slot.entry.lock().unwrap();
        match history::publish(
            &svc.state,
            caller,
            parent_turn,
            "agent_spawned",
            &payload,
            |event| notify_watchers(caller, &parent_slot.workspace, &svc.watchers, event),
        ) {
            Ok(event) => send_all(&mut guard, Frame::Line(event_line(&event))),
            Err(error) => {
                drop(guard);
                drop(_events);
                let _ = session.discard();
                return Err(OpError::classify(error));
            }
        }
    }
    {
        let mut guard = session_slot.entry.lock().unwrap();
        guard.active = Some(Arc::clone(&turn));
        guard.working = true;
    }
    observe(&mut session, &session_slot, &svc.watchers);
    svc.spawned.lock().unwrap().push(Spawned {
        child: id.clone(),
        parent: caller.to_owned(),
        parent_turn: parent_turn.to_owned(),
        detached: detach,
    });
    drop(lifecycle);
    let child_turn = turn.id.clone();
    if notify {
        let _ = history::insert_notify(
            &svc.state,
            caller,
            parent_depth,
            &id,
            None,
            Some(&child_turn),
        );
    }
    // The opening prompt is the child's own task, not a message from another session.
    let work = Work {
        op: TurnOp::Message(prompt.to_owned()),
        source_seq: None,
        origin: None,
        from: None,
        from_name: None,
        turn,
    };
    let svc_clone = svc.clone();
    thread::spawn(move || drive(session, config, session_slot, work, svc_clone));
    Ok(id)
}

fn agent_spawn(mut link: Link, request: Value, svc: Service) -> Result<()> {
    let caller = match caller_of(&request) {
        Ok(caller) => caller,
        Err(error) => return link.error(&error.to_string()),
    };
    let Some(prompt) = request["prompt"].as_str() else {
        return link.error("agent.spawn needs a prompt");
    };
    let Some(parent_turn) = request["turn_id"].as_str() else {
        return link.error("agent.spawn without a turn id");
    };
    let detach = request["detach"].as_bool().unwrap_or(false);
    let name = request["name"].as_str();
    let model = request["model"].as_str().map(str::to_owned);
    let effort = request["effort"].as_str().map(str::to_owned);
    let notify = request["notify"].as_bool().unwrap_or(true);
    match agent_spawn_op(
        &svc,
        caller,
        parent_turn,
        prompt,
        name,
        model,
        effort,
        detach,
        notify,
    ) {
        Ok(id) => link.send(&json!({"type": "spawned", "session_id": id})),
        Err(error) => link.error(&error.message),
    }
}

pub(crate) fn agent_list_op(
    svc: &Service,
    caller: &str,
) -> std::result::Result<Vec<Value>, OpError> {
    let rows = history::children_of(&svc.state, caller).map_err(OpError::classify)?;
    let mut agents = Vec::new();
    for (id, name) in rows {
        agents.push(
            history::describe_agent(
                &svc.state,
                &id,
                name.as_deref(),
                child_running(svc, &id),
                None,
            )
            .map_err(OpError::classify)?,
        );
    }
    Ok(agents)
}

fn agent_list(mut link: Link, request: Value, svc: Service) -> Result<()> {
    let caller = match caller_of(&request) {
        Ok(caller) => caller,
        Err(error) => return link.error(&error.to_string()),
    };
    match agent_list_op(&svc, caller) {
        Ok(agents) => link.send(&json!({"type": "listed", "agents": agents})),
        Err(error) => link.error(&error.message),
    }
}

pub(crate) fn agent_status_op(
    svc: &Service,
    caller: &str,
    target: &str,
) -> std::result::Result<Value, OpError> {
    require_child_op(svc, caller, target)?;
    let name = history::identity(&svc.state, target)
        .ok()
        .flatten()
        .and_then(|(_, name)| name);
    history::describe_agent(
        &svc.state,
        target,
        name.as_deref(),
        child_running(svc, target),
        None,
    )
    .map_err(OpError::classify)
}

fn agent_status(mut link: Link, request: Value, svc: Service) -> Result<()> {
    let caller = match caller_of(&request) {
        Ok(caller) => caller,
        Err(error) => return link.error(&error.to_string()),
    };
    let Some(target) = request["target"].as_str() else {
        return link.error("agent.status needs a session id");
    };
    match agent_status_op(&svc, caller, target) {
        Ok(agent) => link.send(&json!({"type": "agent_status", "agent": agent})),
        Err(error) => link.error(&error.message),
    }
}

fn agent_wait(mut link: Link, request: Value, svc: Service) -> Result<()> {
    let caller = match caller_of(&request) {
        Ok(caller) => caller,
        Err(error) => return link.error(&error.to_string()),
    };
    let Some(ids) = request["session_ids"].as_array() else {
        return link.error("agent.wait needs session_ids");
    };
    let ids: Vec<String> = match ids
        .iter()
        .map(|id| {
            id.as_str()
                .map(str::to_owned)
                .ok_or_else(|| "agent.wait session id must be a string".to_owned())
        })
        .collect::<std::result::Result<Vec<_>, _>>()
    {
        Ok(ids) if !ids.is_empty() => ids,
        Ok(_) => return link.error("agent.wait needs a session id"),
        Err(error) => return link.error(&error),
    };
    for id in &ids {
        if let Err(error) = require_child(&svc, caller, id) {
            return link.error(&error.to_string());
        }
    }
    let any = request["any"].as_bool().unwrap_or(false);
    let deadline = request["timeout"]
        .as_u64()
        .map(|ms| Instant::now() + Duration::from_millis(ms));
    let mut reported = HashSet::new();
    loop {
        let mut finished = Vec::new();
        for id in &ids {
            let watched = match history::turn_watch(&svc.state, id) {
                Ok(watched) => watched,
                Err(error) => return link.error(&error.to_string()),
            };
            if let history::TurnWatch::Finished(event) = watched {
                if reported.insert(id.clone()) && link.send(&event_frame(&event)).is_err() {
                    return Ok(());
                }
                finished.push(history::end_row(id, &event));
            }
        }
        let ready = if any {
            !finished.is_empty()
        } else {
            finished.len() == ids.len()
        };
        let timed_out = deadline.is_some_and(|deadline| Instant::now() >= deadline);
        if ready || timed_out {
            return link.send(&json!({
                "type": "wait",
                "finished": finished,
                "timed_out": timed_out && !ready,
            }));
        }
        match link.peer_gone() {
            Ok(true) => return Ok(()),
            Ok(false) => {}
            Err(error) => return Err(error),
        }
    }
}

fn agent_events(mut link: Link, request: Value, svc: Service) -> Result<()> {
    let caller = match caller_of(&request) {
        Ok(caller) => caller,
        Err(error) => return link.error(&error.to_string()),
    };
    let Some(target) = request["target"].as_str() else {
        return link.error("agent.events needs a session id");
    };
    if let Err(error) = require_child(&svc, caller, target) {
        return link.error(&error.to_string());
    }
    let after = match &request["after"] {
        Value::Null => 0,
        value => match value.as_i64().filter(|after| *after >= 0) {
            Some(after) => after,
            None => return link.error("agent.events needs a non-negative after"),
        },
    };
    let slot = match slot(&svc.registry, &svc.state, target) {
        Ok(slot) => slot,
        Err(error) => return link.error(&error.to_string()),
    };
    let (tx, mut rx) = mpsc::unbounded_channel();
    let subscription = {
        let mut guard = slot.entry.lock().unwrap();
        Subscription::push(&slot.entry, &mut guard, tx, false)
    };
    let outcome = (|| {
        for event in history::read(&svc.state, target, after)? {
            link.send(&event_frame(&event))?;
        }
        loop {
            while let Ok(frame) = rx.try_recv() {
                let line = match frame {
                    Frame::Line(line) | Frame::End(line) => line,
                };
                link.line(&line)?;
            }
            if link.peer_gone()? {
                return Ok(());
            }
        }
    })();
    drop(subscription);
    outcome
}

pub(crate) fn agent_send_op(
    svc: &Service,
    caller: &str,
    target: &str,
    text: &str,
    how: &str,
    notify: bool,
) -> std::result::Result<Posted, OpError> {
    if text.trim().is_empty() {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            "agent.send needs text",
        ));
    }
    if !matches!(how, "queue" | "steer" | "redirect") {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            "how must be queue, steer or redirect",
        ));
    }
    let dest = if target == "parent" {
        match history::identity(&svc.state, caller).map_err(OpError::classify)? {
            Some((Some(parent), _)) => parent,
            _ => {
                return Err(OpError::new(
                    crate::rpc::types::RpcErrorCode::Invalid,
                    "this session has no owner",
                ));
            }
        }
    } else {
        require_child_op(svc, caller, target)?;
        target.to_owned()
    };
    let turn = sender_turn(svc, caller);
    post_message(
        svc,
        &dest,
        AgentSend {
            text,
            how,
            from: caller,
            from_name: session_name(svc, caller),
            sender_depth: sender_depth(svc, caller),
            sender_turn: &turn,
            callback: false,
            retain_when_idle: how == "steer",
            notify,
        },
    )
    .map_err(OpError::classify)
}

fn agent_send(mut link: Link, request: Value, svc: Service) -> Result<()> {
    let caller = match caller_of(&request) {
        Ok(caller) => caller,
        Err(error) => return link.error(&error.to_string()),
    };
    let Some(target) = request["target"].as_str() else {
        return link.error("agent.send needs a session id");
    };
    let Some(text) = request["text"].as_str() else {
        return link.error("agent.send needs text");
    };
    let Some(how) = request["how"].as_str() else {
        return link.error("how must be queue, steer or redirect");
    };
    let notify = request["notify"].as_bool().unwrap_or(true);
    match agent_send_op(&svc, caller, target, text, how, notify) {
        Ok(posted) => link.send(&sent_frame(posted)),
        Err(error) => link.error(&error.message),
    }
}

pub(crate) fn agent_cancel_op(
    svc: &Service,
    caller: &str,
    target: &str,
) -> std::result::Result<(), OpError> {
    require_child_op(svc, caller, target)?;
    let active = svc
        .registry
        .lock()
        .unwrap()
        .get(target)
        .and_then(|slot| slot.entry.lock().unwrap().active.clone());
    match active {
        Some(turn) if turn.cancellation.cancel() => {
            turn.accepting_steer.store(false, Ordering::Release);
            Ok(())
        }
        _ => Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            format!("session {target} has no active turn"),
        )),
    }
}

fn agent_cancel(mut link: Link, request: Value, svc: Service) -> Result<()> {
    let caller = match caller_of(&request) {
        Ok(caller) => caller,
        Err(error) => return link.error(&error.to_string()),
    };
    let Some(target) = request["target"].as_str() else {
        return link.error("agent.cancel needs a session id");
    };
    match agent_cancel_op(&svc, caller, target) {
        Ok(()) => link.send(&json!({"type": "agent_done"})),
        Err(error) => link.error(&error.message),
    }
}

/// One agent-originated send. The daemon fills `from` and the depth; the model cannot.
struct AgentSend<'a> {
    text: &'a str,
    how: &'a str,
    from: &'a str,
    from_name: Option<String>,
    /// Depth of the turn that sent this, or that set the callback.
    sender_depth: u32,
    /// The sender's turn. Empty skips same-turn dedup, which callbacks use.
    sender_turn: &'a str,
    /// A notify or watch callback: the new turn stays at `sender_depth`.
    callback: bool,
    /// Steer to an idle session stays in the inbox instead of failing.
    retain_when_idle: bool,
    notify: bool,
}

pub(crate) struct Posted {
    pub(crate) seq: i64,
    pub(crate) duplicate: bool,
    retained: bool,
    /// Turn this send is bound to, when it already has one.
    turn_id: Option<String>,
    /// The notify row was inserted before the writer thread started.
    armed: bool,
    /// Fire the notify immediately with this body. A steer that meets an open decision.
    poke: Option<String>,
}

fn sent_frame(posted: Posted) -> Value {
    let mut frame = json!({"type": "sent", "seq": posted.seq});
    if posted.duplicate {
        frame["duplicate"] = json!(true);
    }
    frame
}

fn message_depth(send: &AgentSend<'_>) -> u32 {
    if send.callback {
        send.sender_depth
    } else {
        send.sender_depth.saturating_add(1)
    }
}

fn kind_of(how: &str) -> &'static str {
    match how {
        "steer" => "inbox_steered",
        "redirect" => "inbox_redirected",
        _ => "inbox_queued",
    }
}

fn session_name(svc: &Service, id: &str) -> Option<String> {
    history::identity(&svc.state, id)
        .ok()
        .flatten()
        .and_then(|(_, name)| name)
}

fn sender_turn(svc: &Service, id: &str) -> String {
    let active = svc.registry.lock().unwrap().get(id).and_then(|slot| {
        slot.entry
            .lock()
            .unwrap()
            .active
            .as_ref()
            .map(|turn| turn.id.clone())
    });
    if let Some(active) = active {
        return active;
    }
    history::latest_turn(&svc.state, id)
        .ok()
        .flatten()
        .unwrap_or_default()
}

fn send_payload(send: &AgentSend<'_>, depth: u32, target_turn: Option<&str>) -> Value {
    let mut payload = json!({
        "text": send.text,
        "from": send.from,
        "depth": depth,
        "sender_turn": send.sender_turn,
    });
    if let Some(name) = &send.from_name {
        payload["from_name"] = json!(name);
    }
    if let Some(turn) = target_turn {
        payload["target_turn"] = json!(turn);
    }
    payload
}

fn inbox_message(seq: i64, send: &AgentSend<'_>, depth: u32) -> InboxMessage {
    InboxMessage {
        seq,
        text: send.text.to_owned(),
        origin: None,
        from: Some(send.from.to_owned()),
        from_name: send.from_name.clone(),
        depth,
        how: send.how.to_owned(),
    }
}

/// Depth of the sender's active turn, or of its latest recorded turn.
fn sender_depth(svc: &Service, id: &str) -> u32 {
    let active = svc.registry.lock().unwrap().get(id).and_then(|slot| {
        slot.entry
            .lock()
            .unwrap()
            .active
            .as_ref()
            .map(|turn| turn.depth)
    });
    active.unwrap_or_else(|| history::turn_depth(&svc.state, id).unwrap_or(0))
}

fn depth_blocked(svc: &Service, send: &AgentSend<'_>) -> bool {
    send.sender_depth >= svc.settings.agents.max_wake_depth
}

/// Keep a message for the user without starting or queueing a turn.
fn retain_send(
    svc: &Service,
    slot: &SessionSlot,
    guard: &mut Entry,
    send: &AgentSend<'_>,
    depth: u32,
) -> Result<Posted> {
    let event = append_inbox(
        svc,
        slot,
        guard,
        "inbox",
        kind_of(send.how),
        send_payload(send, depth, Some("inbox")),
        None,
        None,
    )?;
    Ok(Posted {
        seq: event.seq,
        duplicate: false,
        retained: true,
        turn_id: None,
        armed: false,
        poke: None,
    })
}

/// `true` when another session may start one more turn here. At the cap, record the marker.
fn admit_unattended(svc: &Service, slot: &SessionSlot, guard: &mut Entry) -> Result<bool> {
    let max = svc.settings.agents.max_unattended_wakes;
    let count = history::unattended_wakes(&svc.state, &slot.id)?;
    if count >= max {
        let event = history::publish(
            &svc.state,
            &slot.id,
            "inbox",
            "unattended_limit",
            &json!({"text": "已达无人值守上限"}),
            |event| notify_watchers(&slot.id, &slot.workspace, &svc.watchers, event),
        )?;
        send_all(guard, Frame::Line(event_line(&event)));
        return Ok(false);
    }
    history::set_unattended(&svc.state, &slot.id, count + 1)?;
    Ok(true)
}

fn over_unattended(svc: &Service, slot: &SessionSlot, guard: &mut Entry) -> Result<bool> {
    let count = history::unattended_wakes(&svc.state, &slot.id)?;
    if count < svc.settings.agents.max_unattended_wakes {
        return Ok(false);
    }
    let event = history::publish(
        &svc.state,
        &slot.id,
        "inbox",
        "unattended_limit",
        &json!({"text": "已达无人值守上限"}),
        |event| notify_watchers(&slot.id, &slot.workspace, &svc.watchers, event),
    )?;
    send_all(guard, Frame::Line(event_line(&event)));
    Ok(true)
}

/// Deliver one message from a session to a session this daemon can reach.
fn post_message(svc: &Service, id: &str, send: AgentSend<'_>) -> Result<Posted> {
    if !matches!(send.how, "queue" | "steer" | "redirect") {
        return Err("how must be queue, steer or redirect".into());
    }
    if let Some(seq) = history::duplicate_pending(
        &svc.state,
        id,
        send.from,
        send.sender_turn,
        send.how,
        send.text,
    )? {
        return Ok(Posted {
            seq,
            duplicate: true,
            retained: false,
            turn_id: None,
            armed: false,
            poke: None,
        });
    }
    let mut posted = match send.how {
        "queue" => post_queue(svc, id, &send)?,
        "steer" => post_steer(svc, id, &send)?,
        "redirect" => post_redirect(svc, id, &send)?,
        _ => unreachable!(),
    };
    if send.notify && !posted.duplicate && !posted.retained && !posted.armed {
        history::insert_notify(
            &svc.state,
            send.from,
            send.sender_depth,
            id,
            Some(posted.seq),
            posted.turn_id.as_deref(),
        )?;
    }
    if let Some(body) = posted.poke.take()
        && let Some(turn) = posted.turn_id.as_deref()
    {
        fire_notifies(svc, id, turn, &body);
    }
    Ok(posted)
}

fn post_queue(svc: &Service, id: &str, send: &AgentSend<'_>) -> Result<Posted> {
    let depth = message_depth(send);
    let slot = slot(&svc.registry, &svc.state, id)?;
    let lifecycle = svc.lifecycle.lock().unwrap();
    if svc.stopping.load(Ordering::Relaxed) {
        return Err("daemon is stopping".into());
    }
    let _events = slot.event_lock.lock().unwrap();
    let mut guard = slot.entry.lock().unwrap();
    if guard.undoing {
        return Err(format!("session {id} has an undo in progress").into());
    }
    if guard.user_paused || depth_blocked(svc, send) {
        return retain_send(svc, &slot, &mut guard, send, depth);
    }
    if guard.working {
        let event = append_inbox(
            svc,
            &slot,
            &mut guard,
            "inbox",
            "inbox_queued",
            send_payload(send, depth, None),
            None,
            None,
        )?;
        guard.queue.push_back(inbox_message(event.seq, send, depth));
        return Ok(Posted {
            seq: event.seq,
            duplicate: false,
            retained: false,
            turn_id: None,
            armed: false,
            poke: None,
        });
    }
    ensure_not_foreground(&svc.state, id, &guard)?;
    let config = Config::load_for(
        Options {
            workspace: Some(PathBuf::from(&slot.workspace)),
            state_dir: Some(svc.state.clone()),
            ..Default::default()
        },
        Some(CatalogUse::Turn),
    )?;
    let mut session = Session::resume(&config, id)?;
    if !admit_unattended(svc, &slot, &mut guard)? {
        return retain_send(svc, &slot, &mut guard, send, depth);
    }
    let event = append_inbox(
        svc,
        &slot,
        &mut guard,
        "inbox",
        "inbox_queued",
        send_payload(send, depth, None),
        None,
        None,
    )?;
    guard.delivering.insert(event.seq);
    let next_id = session.next_turn()?;
    let turn = Turn::new(next_id, true, depth);
    let turn_id = turn.id.clone();
    guard.active = Some(Arc::clone(&turn));
    guard.working = true;
    session.set_event_lock(Arc::clone(&slot.event_lock));
    drop(guard);
    drop(_events);
    observe(&mut session, &slot, &svc.watchers);
    drop(lifecycle);
    let armed = send.notify
        && history::insert_notify(
            &svc.state,
            send.from,
            send.sender_depth,
            id,
            Some(event.seq),
            Some(&turn_id),
        )
        .is_ok();
    let work = Work {
        op: TurnOp::Message(send.text.to_owned()),
        source_seq: Some(event.seq),
        origin: None,
        from: Some(send.from.to_owned()),
        from_name: send.from_name.clone(),
        turn,
    };
    let svc = svc.clone();
    thread::spawn(move || drive(session, config, slot, work, svc));
    Ok(Posted {
        seq: event.seq,
        duplicate: false,
        retained: false,
        turn_id: Some(turn_id),
        armed,
        poke: None,
    })
}

fn post_steer(svc: &Service, id: &str, send: &AgentSend<'_>) -> Result<Posted> {
    let depth = message_depth(send);
    let slot = slot(&svc.registry, &svc.state, id)?;
    let _events = slot.event_lock.lock().unwrap();
    let mut guard = slot.entry.lock().unwrap();
    if guard.user_paused || depth_blocked(svc, send) {
        return retain_send(svc, &slot, &mut guard, send, depth);
    }
    let Some(active) = guard.active.clone() else {
        if !send.retain_when_idle {
            return Err(no_active_turn(&svc.state, id, &guard).into());
        }
        return retain_send(svc, &slot, &mut guard, send, depth);
    };
    let summary = guard.decision_summary.clone();
    // An open decision holds the steer even when this turn itself does not accept one.
    if !active.steerable && summary.is_none() {
        return Err(format!("active turn {} does not accept steer", active.id).into());
    }
    let target_turn = active.id.clone();
    let event = append_inbox(
        svc,
        &slot,
        &mut guard,
        &target_turn,
        "inbox_steered",
        send_payload(send, depth, Some(&target_turn)),
        None,
        None,
    )?;
    let message = inbox_message(event.seq, send, depth);
    if summary.is_some() {
        guard.held.push_back(message);
    } else if active.accepting_steer.load(Ordering::Acquire) {
        guard.steers.push_back(message);
    } else {
        return Ok(Posted {
            seq: event.seq,
            duplicate: false,
            retained: true,
            turn_id: None,
            armed: false,
            poke: None,
        });
    }
    Ok(Posted {
        seq: event.seq,
        duplicate: false,
        retained: false,
        turn_id: Some(target_turn),
        armed: false,
        poke: summary.map(|text| format!("decision_opened\n{text}")),
    })
}

fn post_redirect(svc: &Service, id: &str, send: &AgentSend<'_>) -> Result<Posted> {
    let depth = message_depth(send);
    let slot = slot(&svc.registry, &svc.state, id)?;
    let (posted, cancellation) = {
        let _events = slot.event_lock.lock().unwrap();
        let mut guard = slot.entry.lock().unwrap();
        if guard.user_paused || depth_blocked(svc, send) || over_unattended(svc, &slot, &mut guard)?
        {
            return retain_send(svc, &slot, &mut guard, send, depth);
        }
        let Some(active) = guard.active.clone() else {
            return Err(no_active_turn(&svc.state, id, &guard).into());
        };
        let target_turn = active.id.clone();
        let event = append_inbox(
            svc,
            &slot,
            &mut guard,
            &target_turn,
            "inbox_redirected",
            send_payload(send, depth, Some(&target_turn)),
            None,
            None,
        )?;
        let message = inbox_message(event.seq, send, depth);
        if guard.decision_summary.is_some() {
            guard.held.push_back(message);
            return Ok(Posted {
                seq: event.seq,
                duplicate: false,
                retained: false,
                turn_id: None,
                armed: false,
                poke: None,
            });
        }
        guard.queue.clear();
        guard.steers.clear();
        active.accepting_steer.store(false, Ordering::Release);
        if let Some(overridden) = guard.set_redirect(message) {
            abandon(svc, &slot, &mut guard, overridden.seq, None)?;
        }
        (
            Posted {
                seq: event.seq,
                duplicate: false,
                retained: false,
                turn_id: None,
                armed: false,
                poke: None,
            },
            active.cancellation.clone(),
        )
    };
    cancellation.cancel();
    Ok(posted)
}

fn fire_watches(svc: &Service, target: &str, kind: &str, body: &str) {
    let watches = match history::watches_on(&svc.state, target, kind) {
        Ok(watches) => watches,
        Err(_) => return,
    };
    let name = session_name(svc, target);
    for watch in watches {
        let how = if watch.wake { "queue" } else { "steer" };
        let delivered = post_message(
            svc,
            &watch.holder,
            AgentSend {
                text: body,
                how,
                from: target,
                from_name: name.clone(),
                sender_depth: watch.setter_depth,
                sender_turn: "",
                callback: true,
                retain_when_idle: true,
                notify: false,
            },
        );
        if delivered.is_ok() && watch.once {
            let _ = history::delete_watch(&svc.state, &watch.holder, &watch.id);
        }
    }
}

fn fire_notifies(svc: &Service, target: &str, turn_id: &str, body: &str) {
    let notes = match history::take_notifies(&svc.state, target, turn_id) {
        Ok(notes) => notes,
        Err(_) => return,
    };
    let name = session_name(svc, target);
    for note in notes {
        let _ = post_message(
            svc,
            &note.holder,
            AgentSend {
                text: body,
                how: "queue",
                from: target,
                from_name: name.clone(),
                sender_depth: note.depth,
                sender_turn: "",
                callback: true,
                retain_when_idle: false,
                notify: false,
            },
        );
    }
}

/// After a user cancel, other sessions' undelivered messages stay in history and do not start a turn.
fn retain_foreign(svc: &Service, slot: &SessionSlot, guard: &mut Entry) {
    let mut seqs = Vec::new();
    let mut keep = |queue: &mut VecDeque<InboxMessage>| {
        let mut kept = VecDeque::new();
        while let Some(message) = queue.pop_front() {
            if message.from.is_some() {
                seqs.push(message.seq);
            } else {
                kept.push_back(message);
            }
        }
        *queue = kept;
    };
    keep(&mut guard.queue);
    keep(&mut guard.steers);
    keep(&mut guard.held);
    if let Some(message) = guard.redirect.take() {
        if message.from.is_some() {
            seqs.push(message.seq);
        } else {
            guard.redirect = Some(message);
        }
    }
    for seq in seqs {
        let _ = history::mark_retained(&svc.state, &slot.id, seq);
    }
}

/// Deliver what was held for an open decision. A redirect cancels the turn; the caller drops the locks first.
fn flush_held(svc: &Service, slot: &SessionSlot, guard: &mut Entry) -> Option<Cancellation> {
    if !guard.decisions.is_empty() {
        return None;
    }
    let held: Vec<_> = guard.held.drain(..).collect();
    let mut redirect = None;
    let mut steers = Vec::new();
    for message in held {
        if message.how == "redirect" {
            if let Some(previous) = redirect.replace(message) {
                let _ = abandon(svc, slot, guard, previous.seq, None);
            }
        } else if message.how == "steer" {
            steers.push(message);
        }
    }
    if let Some(message) = redirect {
        guard.queue.clear();
        guard.steers.clear();
        let cancel = guard.active.as_ref().map(|active| {
            active.accepting_steer.store(false, Ordering::Release);
            active.cancellation.clone()
        });
        if let Some(overridden) = guard.set_redirect(message) {
            let _ = abandon(svc, slot, guard, overridden.seq, None);
        }
        return cancel;
    }
    let accepting = guard
        .active
        .as_ref()
        .is_some_and(|active| active.accepting_steer.load(Ordering::Acquire));
    if accepting {
        guard.steers.extend(steers);
    }
    None
}

pub(crate) fn caller_target_op(
    svc: &Service,
    caller: &str,
    raw: &str,
) -> std::result::Result<String, OpError> {
    if raw.is_empty() {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            "session request needs a session id",
        ));
    }
    if raw == "parent" {
        match history::identity(&svc.state, caller).map_err(OpError::classify)? {
            Some((Some(parent), _)) => Ok(parent),
            _ => Err(OpError::new(
                crate::rpc::types::RpcErrorCode::Invalid,
                "this session has no owner",
            )),
        }
    } else {
        history::resolve_session(&svc.state, raw).map_err(OpError::classify)
    }
}

fn caller_target(svc: &Service, request: &Value) -> Result<(String, String)> {
    let caller = caller_of(request)?.to_owned();
    let raw = request["target"]
        .as_str()
        .ok_or("session request needs a session id")?;
    let target = caller_target_op(svc, &caller, raw).map_err(|e| e.message)?;
    Ok((caller, target))
}

fn session_running(svc: &Service, id: &str) -> bool {
    child_running(svc, id)
}

pub(crate) fn session_peers_op(svc: &Service) -> std::result::Result<Vec<Value>, OpError> {
    let rows = history::session_rows(&svc.state).map_err(OpError::classify)?;
    let mut sessions = Vec::new();
    for row in rows {
        let described = history::describe_agent(
            &svc.state,
            &row.id,
            row.name.as_deref(),
            session_running(svc, &row.id),
            None,
        )
        .map_err(OpError::classify)?;
        sessions.push(json!({
            "session_id": row.id,
            "name": row.name,
            "parent": row.parent,
            "status": described["status"],
        }));
    }
    Ok(sessions)
}

fn session_list(mut link: Link, request: Value, svc: Service) -> Result<()> {
    if let Err(error) = caller_of(&request) {
        return link.error(&error.to_string());
    }
    match session_peers_op(&svc) {
        Ok(sessions) => link.send(&json!({"type": "sessions", "sessions": sessions})),
        Err(error) => link.error(&error.message),
    }
}

pub(crate) fn session_peer_status_op(
    svc: &Service,
    caller: &str,
    raw_target: &str,
) -> std::result::Result<Value, OpError> {
    let target = caller_target_op(svc, caller, raw_target)?;
    let name = history::identity(&svc.state, &target)
        .ok()
        .flatten()
        .and_then(|(_, name)| name);
    history::describe_agent(
        &svc.state,
        &target,
        name.as_deref(),
        session_running(svc, &target),
        None,
    )
    .map_err(OpError::classify)
}

fn session_status(mut link: Link, request: Value, svc: Service) -> Result<()> {
    let (caller, target) = match caller_target(&svc, &request) {
        Ok(pair) => pair,
        Err(error) => return link.error(&error.to_string()),
    };
    match session_peer_status_op(&svc, &caller, &target) {
        Ok(session) => link.send(&json!({"type": "session_status", "session": session})),
        Err(error) => link.error(&error.message),
    }
}

fn session_events(mut link: Link, request: Value, svc: Service) -> Result<()> {
    let (_caller, target) = match caller_target(&svc, &request) {
        Ok(pair) => pair,
        Err(error) => return link.error(&error.to_string()),
    };
    let after = match request["after"].as_i64() {
        Some(after) if after >= 0 => after,
        None if request["after"].is_null() => 0,
        _ => return link.error("session.events needs a non-negative after"),
    };
    let slot = match slot(&svc.registry, &svc.state, &target) {
        Ok(slot) => slot,
        Err(error) => return link.error(&error.to_string()),
    };
    let (tx, mut rx) = mpsc::unbounded_channel();
    let subscription = {
        let mut guard = slot.entry.lock().unwrap();
        Subscription::push(&slot.entry, &mut guard, tx, false)
    };
    let outcome = (|| {
        for event in history::read(&svc.state, &target, after)? {
            link.send(&event_frame(&event))?;
        }
        loop {
            while let Ok(frame) = rx.try_recv() {
                let line = match frame {
                    Frame::Line(line) | Frame::End(line) => line,
                };
                link.line(&line)?;
            }
            if link.peer_gone()? {
                return Ok(());
            }
        }
    })();
    drop(subscription);
    outcome
}

pub(crate) fn session_send_op(
    svc: &Service,
    caller: &str,
    raw_target: &str,
    text: &str,
    how: &str,
    notify: bool,
) -> std::result::Result<Posted, OpError> {
    if text.trim().is_empty() {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            "session.send needs text",
        ));
    }
    if !matches!(how, "queue" | "steer" | "redirect") {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            "how must be queue, steer or redirect",
        ));
    }
    let target = caller_target_op(svc, caller, raw_target)?;
    let turn = sender_turn(svc, caller);
    post_message(
        svc,
        &target,
        AgentSend {
            text,
            how,
            from: caller,
            from_name: session_name(svc, caller),
            sender_depth: sender_depth(svc, caller),
            sender_turn: &turn,
            callback: false,
            retain_when_idle: how == "steer",
            notify,
        },
    )
    .map_err(OpError::classify)
}

fn session_send(mut link: Link, request: Value, svc: Service) -> Result<()> {
    let (caller, target) = match caller_target(&svc, &request) {
        Ok(pair) => pair,
        Err(error) => return link.error(&error.to_string()),
    };
    let Some(text) = request["text"].as_str() else {
        return link.error("session.send needs text");
    };
    let Some(how) = request["how"].as_str() else {
        return link.error("how must be queue, steer or redirect");
    };
    let notify = request["notify"].as_bool().unwrap_or(true);
    match session_send_op(&svc, &caller, &target, text, how, notify) {
        Ok(posted) => link.send(&sent_frame(posted)),
        Err(error) => link.error(&error.message),
    }
}

pub(crate) fn session_peer_cancel_op(
    svc: &Service,
    caller: &str,
    raw_target: &str,
) -> std::result::Result<(), OpError> {
    let target = caller_target_op(svc, caller, raw_target)?;
    let active = svc
        .registry
        .lock()
        .unwrap()
        .get(&target)
        .and_then(|slot| slot.entry.lock().unwrap().active.clone());
    match active {
        Some(turn) if turn.cancellation.cancel() => {
            turn.accepting_steer.store(false, Ordering::Release);
            Ok(())
        }
        _ => Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            format!("session {target} has no active turn"),
        )),
    }
}

fn session_cancel(mut link: Link, request: Value, svc: Service) -> Result<()> {
    let (caller, target) = match caller_target(&svc, &request) {
        Ok(pair) => pair,
        Err(error) => return link.error(&error.to_string()),
    };
    match session_peer_cancel_op(&svc, &caller, &target) {
        Ok(()) => link.send(&json!({"type": "agent_done"})),
        Err(error) => link.error(&error.message),
    }
}

fn control_op(request: &Value) -> Result<ControlOp> {
    match request["control"].as_str() {
        Some("set_model") => Ok(ControlOp::SetModel(
            request["name"]
                .as_str()
                .filter(|name| !name.is_empty())
                .ok_or("set_model needs a name")?
                .to_owned(),
        )),
        Some("set_effort") => Ok(ControlOp::SetEffort(
            request["effort"]
                .as_str()
                .filter(|effort| !effort.is_empty())
                .ok_or("set_effort needs an effort")?
                .to_owned(),
        )),
        Some("fold") => Ok(ControlOp::Fold {
            through: request["through"].as_i64(),
        }),
        Some("unfold") => Ok(ControlOp::Unfold {}),
        Some("pin") => Ok(ControlOp::Pin(
            request["seq"].as_i64().ok_or("pin needs a seq")?,
        )),
        Some("unpin") => Ok(ControlOp::Unpin(
            request["seq"].as_i64().ok_or("unpin needs a seq")?,
        )),
        _ => Err("control must be set_model, set_effort, fold, unfold, pin or unpin".into()),
    }
}

pub(crate) fn session_peer_control_op(
    svc: &Service,
    caller: &str,
    raw_target: &str,
    op: ControlOp,
) -> std::result::Result<String, OpError> {
    let target = caller_target_op(svc, caller, raw_target)?;
    let slot = slot(&svc.registry, &svc.state, &target).map_err(OpError::classify)?;
    let config = Config::load_for(
        Options {
            workspace: Some(PathBuf::from(&slot.workspace)),
            state_dir: Some(svc.state.clone()),
            ..Default::default()
        },
        Some(CatalogUse::Turn),
    )
    .map_err(OpError::classify)?;
    let lifecycle = svc.lifecycle.lock().unwrap();
    if svc.stopping.load(Ordering::Relaxed) {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Failed,
            "daemon is stopping",
        ));
    }
    {
        let mut guard = slot.entry.lock().unwrap();
        if guard.working || guard.undoing {
            return Err(OpError::new(
                crate::rpc::types::RpcErrorCode::Busy,
                format!("session {target} has a turn or undo in progress"),
            ));
        }
        guard.undoing = true;
    }
    drop(lifecycle);
    let flag = UndoFlag {
        entry: Arc::clone(&slot.entry),
    };
    let result = (|| {
        let mut session = Session::resume(&config, &target)?;
        session.set_event_lock(Arc::clone(&slot.event_lock));
        observe(&mut session, &slot, &svc.watchers);
        session.run_control(&config, op)
    })();
    drop(flag);
    result.map_err(OpError::classify)
}

fn session_control(mut link: Link, request: Value, svc: Service) -> Result<()> {
    let (caller, target) = match caller_target(&svc, &request) {
        Ok(pair) => pair,
        Err(error) => return link.error(&error.to_string()),
    };
    let op = match control_op(&request) {
        Ok(op) => op,
        Err(error) => return link.error(&error.to_string()),
    };
    match session_peer_control_op(&svc, &caller, &target, op) {
        Ok(report) => link.send(&json!({"type": "controlled", "report": report})),
        Err(error) => link.error(&error.message),
    }
}

pub(crate) fn session_watch_op(
    svc: &Service,
    caller: &str,
    raw_target: &str,
    on: &[String],
    wake: bool,
    once: bool,
) -> std::result::Result<String, OpError> {
    if on.is_empty()
        || !on.iter().all(|kind| {
            matches!(
                kind.as_str(),
                "turn_finished" | "turn_failed" | "decision_opened"
            )
        })
    {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            "watch on must be turn_finished, turn_failed or decision_opened",
        ));
    }
    let target = caller_target_op(svc, caller, raw_target)?;
    let depth = sender_depth(svc, caller);
    history::replace_watch(&svc.state, caller, &target, on, wake, once, depth)
        .map_err(OpError::classify)
}

fn watch_kinds(request: &Value) -> Result<Vec<String>> {
    let Some(kinds) = request["on"].as_array() else {
        return Err("watch on must be turn_finished, turn_failed or decision_opened".into());
    };
    let mut on = Vec::new();
    for kind in kinds {
        let Some(kind) = kind.as_str() else {
            return Err("watch on must be turn_finished, turn_failed or decision_opened".into());
        };
        on.push(kind.to_owned());
    }
    Ok(on)
}

fn session_watch(mut link: Link, request: Value, svc: Service) -> Result<()> {
    let (caller, target) = match caller_target(&svc, &request) {
        Ok(pair) => pair,
        Err(error) => return link.error(&error.to_string()),
    };
    let on = match watch_kinds(&request) {
        Ok(on) => on,
        Err(error) => return link.error(&error.to_string()),
    };
    let wake = request["wake"].as_bool().unwrap_or(false);
    let once = request["once"].as_bool().unwrap_or(false);
    match session_watch_op(&svc, &caller, &target, &on, wake, once) {
        Ok(id) => link.send(&json!({"type": "watched", "watch_id": id})),
        Err(error) => link.error(&error.message),
    }
}

pub(crate) fn session_unwatch_target_op(
    svc: &Service,
    caller: &str,
    raw_target: &str,
) -> std::result::Result<(), OpError> {
    let target = caller_target_op(svc, caller, raw_target)?;
    history::clear_watch(&svc.state, caller, &target).map_err(OpError::classify)
}

fn session_unwatch(mut link: Link, request: Value, svc: Service) -> Result<()> {
    let (caller, target) = match caller_target(&svc, &request) {
        Ok(pair) => pair,
        Err(error) => return link.error(&error.to_string()),
    };
    match session_unwatch_target_op(&svc, &caller, &target) {
        Ok(()) => link.send(&json!({"type": "unwatched"})),
        Err(error) => link.error(&error.message),
    }
}

fn model(session: &Session, observer: Shared, turn_id: &str) -> Result<Chat> {
    let mut model = session.model()?;
    model.set_cancellation(session.cancellation().clone());
    let turn_id = turn_id.to_owned();
    model.set_delta_sink(Box::new(move |delta| {
        let line = json!({
            "type": "response.output_text.delta",
            "turn_id": turn_id,
            "delta": delta,
        })
        .to_string();
        send(&observer, Frame::Line(line));
    }));
    Ok(model)
}

/// Hand every event a session writes to its subscribers, and every lifecycle
/// event to the watchers.
fn observe(session: &mut Session, slot: &SessionSlot, watchers: &Watchers) {
    let (id, workspace) = (slot.id.clone(), slot.workspace.clone());
    let watchers = Arc::clone(watchers);
    session.set_publisher(Box::new(move |event: &Event| {
        notify_watchers(&id, &workspace, &watchers, event)
    }));
    let entry = Arc::clone(&slot.entry);
    session.observe(Box::new(move |event: &Event| {
        send(&entry, Frame::Line(event_line(event)))
    }));
}

/// Run the turns of a session one after another while it has work: the one
/// that was submitted, then the queued or redirected ones.
fn drive(mut session: Session, config: Config, slot: SessionSlot, mut work: Work, svc: Service) {
    session.set_hosted();
    session.kernels = slot.kernels.clone();
    let allow_delegation = slot.parent.is_none();
    let mut session = Some(session);
    loop {
        let Work {
            op,
            source_seq,
            origin,
            from,
            from_name,
            turn,
        } = work;
        let is_compact = matches!(op, TurnOp::Compact {});
        let active = session.as_mut().unwrap();
        active.set_cancellation(turn.cancellation.clone());
        active.set_inbox(turn.steerable.then(|| {
            Box::new(DaemonInbox {
                entry: Arc::clone(&slot.entry),
                turn: Arc::clone(&turn),
            }) as Box<dyn Inbox>
        }));
        let outcome = active
            .turn_started(&turn.id, op.kind(), origin.as_ref(), turn.depth)
            .and_then(|()| match op {
                TurnOp::Message(text) => {
                    let source = from.as_ref().map(|id| AgentSource {
                        id: id.as_str(),
                        name: from_name.as_deref(),
                        depth: turn.depth,
                    });
                    model(active, Arc::clone(&slot.entry), &turn.id).and_then(|mut chat| {
                        active.turn_from(
                            &mut chat,
                            &text,
                            source_seq,
                            origin.as_ref(),
                            source.as_ref(),
                            allow_delegation,
                        )
                    })
                }
                op => {
                    let mut decider = Decider {
                        svc: &svc,
                        slot: &slot,
                        turn: &turn.id,
                        cancellation: Some(active.cancellation().clone()),
                        rule: svc.settings.decisions.write,
                    };
                    active.run_turn_op(&config, op, &mut decider, |session| {
                        model(session, Arc::clone(&slot.entry), &turn.id)
                    })
                }
            });
        if is_compact && let Ok(report) = &outcome {
            let _ = active.finish_compact(&turn.id, report);
        }
        // A failure before the turn's last event leaves no end in history;
        // whoever follows the session must still learn that the turn is over.
        if let Err(error) = &outcome {
            let _ = active.fail_turn(&turn.id, &error.to_string());
        }
        let parent_id = active.id().to_owned();
        let turn_id = turn.id.clone();
        let watch = match &outcome {
            Ok(text) => Some(("turn_finished", format!("turn_finished\n{text}"))),
            Err(error) if !turn.cancellation.is_cancelled() => {
                Some(("turn_failed", format!("turn_failed\n{error}")))
            }
            _ => None,
        };
        reap_owned(&svc, &parent_id, &turn.id);
        let next = close(&svc, &slot, &turn, outcome, &mut session);
        if let Some((kind, body)) = watch {
            fire_watches(&svc, &slot.id, kind, &body);
            fire_notifies(&svc, &slot.id, &turn_id, &body);
        } else if turn.cancellation.is_cancelled() {
            let _ = history::take_notifies(&svc.state, &slot.id, &turn_id);
        }
        match next {
            Some(next) => work = next,
            None => return,
        }
    }
}

/// Ask for a decision inside the session writer. Every subscriber and every
/// watcher sees the question. The first `decide` answers it; when nobody
/// does, the timeout of its kind or the turn's cancellation does.
struct Decider<'a> {
    svc: &'a Service,
    slot: &'a SessionSlot,
    /// The turn the decision belongs to.
    turn: &'a str,
    cancellation: Option<Cancellation>,
    rule: Decision,
}

impl Decider<'_> {
    /// Write the question, wait for its answer and record it. The answer is
    /// `false` when the turn was cancelled while the question was open.
    fn ask(&mut self, kind: &str, summary: String, paths: Vec<String>, diff: &str) -> Result<bool> {
        if self.cancelled() {
            return Ok(false);
        }
        let deadline = self.rule.timeout.map(|timeout| Instant::now() + timeout);
        let id = format!("{:x}", rand::random::<u128>());
        let body = format!("decision_opened\n{summary}");
        let stored = summary.clone();
        let mut opened = json!({
            "decision_id": id,
            "kind": kind,
            "summary": summary,
            "paths": paths,
            "diff": diff,
        });
        if let Some(timeout) = self.rule.timeout {
            opened["expires_at"] = json!(now_millis() + timeout.as_millis() as u64);
            opened["on_timeout"] = json!(self.rule.on_timeout);
        }
        let answer: Answer = Arc::new(Mutex::new(None));
        self.write("decision_opened", &opened, |guard| {
            guard.decisions.insert(id.clone(), Arc::clone(&answer));
            guard.decision_summary = Some(stored);
        })?;
        fire_watches(self.svc, &self.slot.id, "decision_opened", &body);
        fire_notifies(self.svc, &self.slot.id, self.turn, &body);
        let (accepted, origin) = loop {
            let expired = deadline.is_some_and(|deadline| Instant::now() >= deadline);
            // The answer stays in place: a later `decide` must find it there.
            let mut slot = answer.lock().unwrap();
            if let Some(answer) = slot.clone() {
                break answer;
            }
            if self.cancelled() || expired {
                break slot.get_or_insert(self.default()).clone();
            }
            drop(slot);
            self.wait();
        };
        let mut resolved = json!({"decision_id": id, "accepted": accepted});
        if let Some(origin) = origin {
            resolved["origin"] = origin;
        }
        self.write("decision_resolved", &resolved, |guard| {
            guard.decisions.remove(&id);
            if guard.decisions.is_empty() {
                guard.decision_summary = None;
            }
        })?;
        let cancel = {
            let _events = self.slot.event_lock.lock().unwrap();
            let mut guard = self.slot.entry.lock().unwrap();
            if guard.decisions.is_empty() {
                flush_held(self.svc, self.slot, &mut guard)
            } else {
                None
            }
        };
        if let Some(cancel) = cancel {
            cancel.cancel();
        }
        Ok(accepted)
    }

    /// Persist one event of the decision under the locks that order it with
    /// every other event, and give it to the subscribers and the watchers.
    fn write(&self, kind: &str, payload: &Value, decisions: impl FnOnce(&mut Entry)) -> Result<()> {
        let _events = self.slot.event_lock.lock().unwrap();
        let mut guard = self.slot.entry.lock().unwrap();
        // Register the answer before the event is visible, so a client that
        // sees decision_opened can decide immediately.
        decisions(&mut guard);
        let event = history::publish(
            &self.svc.state,
            &self.slot.id,
            self.turn,
            kind,
            payload,
            |event| {
                notify_watchers(
                    &self.slot.id,
                    &self.slot.workspace,
                    &self.svc.watchers,
                    event,
                )
            },
        )?;
        send_all(&mut guard, Frame::Line(event_line(&event)));
        Ok(())
    }

    /// The answer nobody gave: a cancelled turn rejects, an expired one
    /// follows the configured rule and records that the timeout answered.
    fn default(&self) -> (bool, Option<Value>) {
        if self.cancelled() {
            return (false, None);
        }
        (
            self.rule.on_timeout == OnTimeout::Accept,
            Some(json!({"channel": "timeout"})),
        )
    }

    fn cancelled(&self) -> bool {
        self.cancellation
            .as_ref()
            .is_some_and(Cancellation::is_cancelled)
    }

    /// Give an answer or a cancellation a moment to arrive.
    fn wait(&self) {
        match &self.cancellation {
            Some(cancellation) => {
                cancellation.wait(Duration::from_millis(50));
            }
            None => thread::sleep(Duration::from_millis(50)),
        }
    }
}

impl Approver for Decider<'_> {
    fn confirm(&mut self, path: &str, diff: &str) -> Result<bool> {
        self.ask(
            "write",
            format!("write {path}"),
            vec![path.to_owned()],
            diff,
        )
    }
}

impl UndoApprover for Decider<'_> {
    fn confirm(&mut self, paths: &[String], preview: &str) -> Result<bool> {
        self.ask(
            "undo",
            preview.lines().next().unwrap_or(UNDO).to_owned(),
            paths.to_vec(),
            preview,
        )
    }
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// End one turn. If a redirect is pending, or the turn finished normally and a
/// queued message is waiting, keep the session writer open and return the next
/// work item; otherwise drop the session lock and tell every subscriber idle.
fn close(
    svc: &Service,
    slot: &SessionSlot,
    turn: &Arc<Turn>,
    outcome: Result<String>,
    session: &mut Option<Session>,
) -> Option<Work> {
    let _events = slot.event_lock.lock().unwrap();
    let mut guard = slot.entry.lock().unwrap();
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
    let cancelled = turn.cancellation.is_cancelled();
    // Undelivered steers stay in SQLite. A user cancel already moved other
    // sessions' messages to retained; do not start what is left in memory.
    guard.steers.clear();
    if guard.user_paused {
        guard.queue.clear();
        guard.held.clear();
    }

    let next_message = loop {
        let message = if let Some(redirect) = guard.take_redirect() {
            Some(redirect)
        } else if !guard.user_paused && outcome.is_ok() && !cancelled {
            guard.take_queued()
        } else {
            guard.queue.clear();
            None
        };
        let Some(message) = message else {
            break None;
        };
        if message.from.is_none() {
            guard.user_paused = false;
            let _ = history::set_unattended(&svc.state, &slot.id, 0);
            break Some(message);
        }
        match admit_unattended(svc, slot, &mut guard) {
            Ok(false) => {
                guard.delivering.remove(&message.seq);
                let _ = history::mark_retained(&svc.state, &slot.id, message.seq);
                if message.how == "redirect" {
                    break None;
                }
            }
            _ => break Some(message),
        }
    };

    if let Some(message) = next_message
        && let Ok(next_id) = session.as_ref().unwrap().next_turn()
    {
        let _ = history::bind_notify(&svc.state, &slot.id, message.seq, &next_id);
        finish_run_subscribers(&mut guard, &result, &idle);
        let next_turn = Turn::new(next_id, true, message.depth);
        guard.active = Some(Arc::clone(&next_turn));
        return Some(Work {
            op: TurnOp::Message(message.text),
            source_seq: Some(message.seq),
            origin: message.origin,
            from: message.from,
            from_name: message.from_name,
            turn: next_turn,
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
fn follow(mut link: Link, mut rx: Receiver<Frame>) -> Result<()> {
    while let Some(frame) = rx.blocking_recv() {
        match frame {
            Frame::Line(line) => link.line(&line)?,
            Frame::End(line) => return link.line(&line),
        }
    }
    Ok(())
}

/// The slot of a session that exists in history. An id from a request that
/// names no session never gets a registry entry.
pub(crate) fn slot(registry: &Registry, state: &Path, id: &str) -> Result<SessionSlot> {
    let mut guard = registry.lock().unwrap();
    if let Some(slot) = guard.get(id) {
        return Ok(slot.clone());
    }
    let workspace =
        history::workspace(state, id)?.ok_or_else(|| format!("unknown session {id}"))?;
    let parent = history::identity(state, id)?.and_then(|(parent, _)| parent);
    Ok(guard
        .entry(id.to_owned())
        .or_insert_with(|| SessionSlot {
            entry: Arc::new(Mutex::new(Entry::default())),
            id: id.to_owned(),
            workspace,
            parent,
            ..Default::default()
        })
        .clone())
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
fn abandon(
    svc: &Service,
    slot: &SessionSlot,
    guard: &mut Entry,
    seq: i64,
    origin: Option<&Value>,
) -> Result<()> {
    guard.ensure_undelivered(&slot.id, seq)?;
    if !history::pending_inbox(&svc.state, &slot.id)?
        .iter()
        .any(|entry| entry.seq == seq)
    {
        return Err(format!("session {} has no pending message seq {seq}", slot.id).into());
    }
    let mut payload = json!({"source_seq": seq});
    if let Some(origin) = origin {
        payload["origin"] = origin.clone();
    }
    let event = history::publish(
        &svc.state,
        &slot.id,
        "inbox",
        "inbox_dismissed",
        &payload,
        |event| notify_watchers(&slot.id, &slot.workspace, &svc.watchers, event),
    )?;
    send_all(guard, Frame::Line(event_line(&event)));
    guard.forget(seq);
    Ok(())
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

/// Give a lifecycle event to every watcher of its workspace, with the session
/// and the workspace it belongs to. It runs while the event is written, so
/// that every watcher receives the events in cursor order.
fn notify_watchers(id: &str, workspace: &str, watchers: &Mutex<Vec<Watcher>>, event: &Event) {
    if !history::LIFECYCLE.contains(&event.kind.as_str()) {
        return;
    }
    let line = watch_line(id, workspace, event);
    watchers.lock().unwrap().retain(|watcher| {
        (watcher.workspaces.is_empty()
            || watcher
                .workspaces
                .iter()
                .any(|watched| watched == workspace))
            && watcher.tx.send(Frame::Line(line.clone())).is_ok()
    });
}

pub(crate) fn event_frame(event: &Event) -> Value {
    json!({
        "type": "event",
        "seq": event.seq,
        "cursor": event.cursor,
        "turn_id": event.turn,
        "kind": event.kind,
        "payload": event.payload,
    })
}

/// One event as a watcher gets it: the frame of the session's subscribers,
/// with the session and the workspace it belongs to.
fn watch_line(id: &str, workspace: &str, event: &Event) -> String {
    let mut frame = event_frame(event);
    frame["session_id"] = json!(id);
    frame["workspace"] = json!(workspace);
    frame.to_string()
}

fn event_line(event: &Event) -> String {
    event_frame(event).to_string()
}

struct Link {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
}

impl Link {
    fn line(&mut self, line: &str) -> Result<()> {
        self.writer.write_all(line.as_bytes())?;
        self.writer.write_all(b"\n")?;
        self.writer.flush()?;
        Ok(())
    }

    fn send(&mut self, value: &Value) -> Result<()> {
        self.line(&value.to_string())
    }

    fn error(&mut self, message: &str) -> Result<()> {
        self.send(&json!({"type": "error", "message": message}))
    }

    /// `true` when the client has gone away. A client that is only listening
    /// makes this wait briefly and return `false`.
    fn peer_gone(&mut self) -> Result<bool> {
        self.reader
            .get_ref()
            .set_read_timeout(Some(Duration::from_millis(50)))?;
        let mut buf = [0u8; 1];
        match self.reader.get_mut().read(&mut buf) {
            Ok(0) => Ok(true),
            Ok(_) => Ok(false),
            Err(error)
                if error.kind() == io::ErrorKind::TimedOut
                    || error.kind() == io::ErrorKind::WouldBlock =>
            {
                Ok(false)
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted
                ) =>
            {
                Ok(true)
            }
            Err(error) => Err(error.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(seq: i64) -> InboxMessage {
        InboxMessage {
            seq,
            text: format!("m{seq}"),
            origin: None,
            from: None,
            from_name: None,
            depth: 0,
            how: "queue".into(),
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
        let error = slot(&registry, state.path(), "nope").err().unwrap();
        assert!(
            error.to_string().contains("unknown session nope"),
            "{error}"
        );
        assert!(registry.lock().unwrap().is_empty());
    }
}
