//! The local daemon: one thread per connection, one writer
//! thread per session, and a registry that keeps the subscribers and the
//! control handle of every session.

pub(crate) mod delivery;
mod queue;
use crate::{
    ControlOp, Result, TurnOp, UndoApprover,
    agent::{AgentSource, Inbox, InboxMessage, Session},
    cancel::Cancellation,
    config::{
        Bridge, CatalogUse, Config, Daemon as Settings, Decision, OnTimeout, Options, Permissions,
        ProjectTrust, SandboxMode,
    },
    history::{self, Event},
    images::ImageRef,
    mode::Mode,
    provider::{Delta, chat::Chat},
    refine::Approver,
    rpc::types::{
        AgentSendResult, RpcErrorCode, SessionNotification, TurnProgress, WatchNotification,
    },
    runtime::{Ask, Confirm},
};
pub(crate) use queue::{QueueAction, queue_control};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs, io,
    os::unix::{
        fs::{FileTypeExt, PermissionsExt},
        net::{UnixListener, UnixStream},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Child, Command as ProcessCommand, Stdio},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::{mpsc::Sender, watch};

pub(crate) const SUBSCRIBER_CHANNEL_CAP: usize = 8192;

/// What a connection is sent, in the order the session produced it.
#[derive(Clone)]
pub(crate) enum Frame {
    Session(Arc<SessionNotification>),
    Watch(Arc<WatchNotification>),
}

/// The control handle of the turn that runs right now. The writer thread, the
/// registry and every connection share it, so a cancel or steer can reach a
/// turn that is waiting on the model or on a program.
pub(crate) struct Turn {
    pub id: String,
    cancellation: Cancellation,
    steerable: AtomicBool,
    steer_ready: tokio::sync::Notify,
    accepting_steer: AtomicBool,
    /// 0 for a user turn. A turn started by another session is one deeper.
    depth: u32,
    started: Instant,
    stream: Mutex<TurnStream>,
    // None once teardown starts. Registration and teardown share this lock.
    children: Mutex<Option<Vec<std::sync::Weak<Turn>>>>,
}

#[derive(Default)]
struct TurnStream {
    view: TurnProgress,
    committed_text: usize,
    committed_reasoning: usize,
    report: Option<String>,
}

fn task_title(text: &str) -> String {
    text.trim()
        .lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(80)
        .collect()
}

impl TurnStream {
    fn set_phase(&mut self, phase: &str) {
        if self.view.phase != phase {
            self.view.phase_started_at = crate::schedule::now_millis();
            phase.clone_into(&mut self.view.phase);
        }
    }

    fn delta(&mut self, delta: &Delta<'_>) {
        self.view.retry = None;
        let phase = match delta {
            Delta::Text(s) => {
                self.view.text.push_str(s);
                "responding"
            }
            Delta::Reasoning(s) => {
                self.view.reasoning.push_str(s);
                "thinking"
            }
            Delta::ToolCall => "tool_call",
        };
        self.set_phase(phase);
    }

    fn event(&mut self, event: &Event) {
        let view = &mut self.view;
        let payload = &event.payload;
        let phase = match event.kind.as_str() {
            "agent_report" => {
                let mut parts = Vec::new();
                for (key, label) in [
                    ("summary", ""),
                    ("blockers", "阻塞 · "),
                    ("validation", "验证 · "),
                ] {
                    if let Some(text) = payload[key].as_str().filter(|s| !s.trim().is_empty()) {
                        parts.push(format!(
                            "{label}{}",
                            text.trim().chars().take(72).collect::<String>()
                        ));
                    }
                }
                self.report = (!parts.is_empty()).then(|| parts.join("\n"));
                return;
            }
            "user_message" if view.task.is_none() => {
                view.task = payload["content"].as_str().map(task_title);
                return;
            }
            "model_output" => {
                // Non-streaming providers may only supply the final items.
                let mut text = String::new();
                let mut reasoning = String::new();
                for item in payload.as_array().into_iter().flatten() {
                    for part in item["content"].as_array().into_iter().flatten() {
                        if part["type"] == "output_text" {
                            text.push_str(part["text"].as_str().unwrap_or_default());
                        }
                    }
                    for part in item["reasoning_content"].as_array().into_iter().flatten() {
                        reasoning.push_str(part.as_str().unwrap_or_default());
                    }
                }
                if !text.is_empty() {
                    view.text.truncate(self.committed_text);
                    view.text.push_str(&text);
                }
                if view.reasoning.len() == self.committed_reasoning {
                    view.reasoning.push_str(&reasoning);
                }
                self.committed_text = view.text.len();
                self.committed_reasoning = view.reasoning.len();
                view.retry = None;
                "waiting"
            }
            "model_retry" => {
                view.text.truncate(self.committed_text);
                view.reasoning.truncate(self.committed_reasoning);
                view.progress = None;
                view.retry = Some(crate::rpc::types::RetryProgress {
                    attempt: payload["attempt"].as_u64().unwrap_or(0),
                    max_attempts: payload["max_attempts"].as_u64().unwrap_or(0),
                    delay_ms: payload["delay_ms"].as_u64().unwrap_or(0),
                    retry_at: payload["retry_at"].as_i64(),
                    error: payload["error"].as_str().map(str::to_owned),
                    failover: payload["failover"].as_str().map(str::to_owned),
                });
                "retrying"
            }
            "turn_finished" | "turn_failed" | "turn_cancelled" => {
                view.retry = None;
                view.progress = None;
                "finished"
            }
            "execution_started" => {
                view.calls += 1;
                view.tool = payload["tool"].as_str().map(str::to_owned);
                view.command = payload["command"]
                    .as_str()
                    .or_else(|| payload["path"].as_str())
                    .or_else(|| payload["file"].as_str())
                    .map(str::to_owned);
                view.execution_id = payload["execution_id"].as_str().map(str::to_owned);
                view.retry = None;
                view.progress = None;
                "executing"
            }
            "execution_finished" => {
                if view.execution_id.as_deref() != payload["execution_id"].as_str() {
                    return;
                }
                view.tool = None;
                view.command = None;
                view.execution_id = None;
                view.progress = None;
                "waiting"
            }
            "progress_updated" => {
                // Ignore late updates from an earlier execution so they cannot overwrite a newer call.
                let exec_id = payload["execution_id"].as_str();
                if let Some(exec_id) = exec_id
                    && view.execution_id.as_deref() != Some(exec_id)
                {
                    return;
                }
                if let Ok(item) =
                    serde_json::from_value::<crate::rpc::types::ProgressItem>(payload.clone())
                {
                    view.progress = Some(item);
                }
                return;
            }
            _ => return,
        };
        self.set_phase(phase);
    }
}

pub(crate) fn pending_mode(svc: &Service, session: &str) -> Option<crate::mode::Mode> {
    let slot = svc.registry.lock().unwrap().get(session).cloned()?;
    let entry = slot.entry.lock().unwrap();
    entry.steers.iter().rev().find_map(|item| item.mode)
}

pub(crate) fn active_progress(svc: &Service, session: &str) -> Option<TurnProgress> {
    let slot = svc.registry.lock().unwrap().get(session).cloned()?;
    let entry = slot.entry.lock().unwrap();
    entry.progress()
}

/// Wall time of every turn that has ended, and the latest turn start or end
/// in unix milliseconds. A daemon is one process, so these are process-wide.
static BUSY_MS: AtomicU64 = AtomicU64::new(0);
static LAST_ACTIVITY: AtomicI64 = AtomicI64::new(0);

impl Drop for Turn {
    fn drop(&mut self) {
        BUSY_MS.fetch_add(self.started.elapsed().as_millis() as u64, Ordering::Relaxed);
        LAST_ACTIVITY.store(crate::schedule::now_millis(), Ordering::Relaxed);
    }
}

impl Turn {
    fn new(id: String, steerable: bool, depth: u32) -> Arc<Self> {
        let started_at = crate::schedule::now_millis();
        LAST_ACTIVITY.store(started_at, Ordering::Relaxed);
        Arc::new(Self {
            started: Instant::now(),
            children: Mutex::new(Some(Vec::new())),
            stream: Mutex::new(TurnStream {
                view: TurnProgress {
                    turn_id: id.clone(),
                    started_at,
                    phase_started_at: started_at,
                    phase: "waiting".into(),
                    ..Default::default()
                },
                ..Default::default()
            }),
            id,
            cancellation: Cancellation::new(),
            steerable: AtomicBool::new(steerable),
            steer_ready: tokio::sync::Notify::new(),
            accepting_steer: AtomicBool::new(steerable),
            depth,
        })
    }
}

struct Subscriber {
    id: u64,
    session_id: String,
    tx: Sender<Frame>,
}

/// The first answer to an open decision: whether it was accepted, the answers
/// to a question, and the origin of whoever gave it.
#[derive(Clone)]
pub(crate) struct Reply {
    pub(crate) can_control: bool,
    pub(crate) accepted: bool,
    pub(crate) remember: bool,
    pub(crate) answers: Option<Value>,
    pub(crate) origin: Option<Value>,
}

/// Only Decider owns the receiver. None wakes it to check cancellation.
pub(crate) type Answer = std::sync::mpsc::Sender<Option<DecisionProposal>>;

pub(crate) struct DecisionProposal {
    reply: Reply,
    receipt: std::sync::mpsc::Sender<std::result::Result<(), OpError>>,
}

#[derive(Default)]
pub(crate) struct Entry {
    subscribers: Vec<Subscriber>,
    pub(crate) active: Option<Arc<Turn>>,
    pub(crate) working: bool,
    pub(crate) undoing: bool,
    pub(crate) decisions: HashMap<String, Answer>,
    approved_programs: HashSet<(bool, String)>,
    queue: VecDeque<InboxMessage>,
    /// Model-requested refine/distill turns to run after the current turn.
    ops: VecDeque<TurnOp>,
    steers: VecDeque<InboxMessage>,
    injected: VecDeque<InboxMessage>,
    redirect: Option<InboxMessage>,
    /// Steer and redirect that arrived while a decision was unanswered.
    held: VecDeque<InboxMessage>,
    /// Client surface metadata attached to queued/redirected messages waiting to start.
    surfaces: HashMap<i64, crate::agent::ClientSurface>,
    /// Explicit queue pause leaves runnable messages in place.
    queue_paused: bool,
    /// A user cancel converted other sessions' undelivered messages to retained.
    user_paused: bool,
    /// Summary of the decision the active turn is waiting on.
    decision_summary: Option<String>,
    /// Messages already taken out of the inbox for delivery. They can no
    /// longer be dismissed, even before their `user_message` is written.
    delivering: HashSet<i64>,
    /// Set when project trust changes during a turn; reloaded once the turn ends.
    pub(crate) pending_reload: bool,
    /// ACP mode/permissions updates queued while an ACP turn is running.
    pending_acp_controls: VecDeque<ControlOp>,
}

impl Entry {
    pub(crate) fn snapshot(&self) -> (Option<TurnProgress>, Option<usize>, Option<usize>) {
        let Some(active) = self.active.as_ref() else {
            return (None, None, None);
        };
        let stream = active.stream.lock().unwrap();
        // The terminal event is visible to waiters before drive finishes cleanup.
        if stream.view.phase == "finished" {
            return (None, None, None);
        }
        let mut view = stream.view.clone();
        if !self.decisions.is_empty() {
            view.phase = "decision".into();
        }
        (
            Some(view),
            Some(stream.committed_text),
            Some(stream.committed_reasoning),
        )
    }

    pub(crate) fn activity(&self) -> Option<String> {
        let active = self.active.as_ref()?;
        let stream = active.stream.lock().unwrap();
        let view = &stream.view;
        if view.phase == "finished" {
            return None;
        }
        let label = view
            .progress
            .as_ref()
            .map(|item| item.label.as_str())
            .or(view.command.as_deref())
            .or(view.tool.as_deref())
            .unwrap_or(&view.phase);
        Some(label.chars().take(160).collect())
    }

    pub(crate) fn progress(&self) -> Option<TurnProgress> {
        self.snapshot().0
    }

    pub(crate) fn subscriber_count(&self) -> usize {
        self.subscribers.len()
    }

    fn take_queued(&mut self) -> Option<InboxMessage> {
        let message = self.queue.pop_front()?;
        self.delivering.insert(message.seq);
        Some(message)
    }

    fn push_steer(&mut self, message: InboxMessage) {
        self.steers.push_back(message);
        if let Some(turn) = &self.active {
            turn.steer_ready.notify_one();
        }
    }

    fn take_steers(&mut self) -> Vec<InboxMessage> {
        let steers: Vec<_> = self.steers.drain(..).collect();
        self.delivering
            .extend(steers.iter().map(|message| message.seq));
        steers
    }

    fn take_injected(&mut self) -> Vec<InboxMessage> {
        let injected: Vec<_> = self.injected.drain(..).collect();
        self.delivering
            .extend(injected.iter().map(|message| message.seq));
        injected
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

    fn pending(&self, seq: i64) -> bool {
        self.queue
            .iter()
            .chain(&self.steers)
            .chain(&self.injected)
            .chain(&self.held)
            .chain(&self.redirect)
            .any(|message| message.seq == seq)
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
        self.injected.retain(|item| item.seq != seq);
        self.held.retain(|item| item.seq != seq);
        self.surfaces.remove(&seq);
        if self.redirect.as_ref().is_some_and(|item| item.seq == seq) {
            self.redirect = None;
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct SessionSlot {
    /// Serializes consuming a result with posting its one-shot notification.
    replies: Arc<Mutex<()>>,
    kernels: Arc<Mutex<crate::runtime::Kernels>>,
    pub(crate) entry: Shared,
    /// The session of the slot, the directory it runs in, and its project.
    id: String,
    workspace: String,
    project: String,
    /// The owning session, when this one was spawned.
    parent: Option<String>,
    model_fork: bool,
    /// Always acquired before `entry` when persisting an event and broadcasting it.
    pub(crate) event_lock: Arc<Mutex<()>>,
    turn_released: Arc<Condvar>,
}

impl SessionSlot {
    pub(crate) fn is_subagent(&self) -> bool {
        self.parent.is_some() || self.model_fork
    }
}

// Subscribers can start the next turn as soon as the terminal event arrives.
// Wait only for that writer's cleanup, without holding the daemon lifecycle lock.
// A stuck cancelled turn must not block every later request forever.
const TURN_CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);

fn wait_for_turn_cleanup(svc: &Service, id: &str) -> std::result::Result<(), OpError> {
    let Some(slot) = svc.registry.lock().unwrap().get(id).cloned() else {
        return Ok(());
    };
    let guard = slot.entry.lock().unwrap();
    let Some(turn) = guard.active.clone() else {
        return Ok(());
    };
    let cancelled = turn.cancellation.is_cancelled();
    if turn.stream.lock().unwrap().view.phase == "finished" || cancelled {
        let (guard, _) = slot
            .turn_released
            .wait_timeout_while(guard, TURN_CLEANUP_TIMEOUT, |entry| {
                entry.active.as_ref().is_some_and(|t| Arc::ptr_eq(t, &turn))
            })
            .unwrap();
        if guard.active.as_ref().is_some_and(|t| Arc::ptr_eq(t, &turn)) {
            return Err(OpError::new(
                crate::rpc::types::RpcErrorCode::Busy,
                if cancelled {
                    format!("session {id} is still cancelling turn {}", turn.id)
                } else {
                    format!("session {id} turn cleanup is still in progress")
                },
            ));
        }
    }
    Ok(())
}

type Shared = Arc<Mutex<Entry>>;
type Registry = Arc<Mutex<HashMap<String, SessionSlot>>>;
type Watchers = Arc<Mutex<Vec<Watcher>>>;

#[derive(Default)]
struct SchedulerState {
    woken: bool,
    auto_wakes: HashMap<String, i64>,
}

type SchedulerWake = Arc<(Mutex<SchedulerState>, Condvar)>;

/// Runtime record for one supervised bridge process.
#[derive(Clone)]
pub(crate) struct BridgeRuntime {
    name: String,
    command: String,
    state: crate::rpc::types::BridgeState,
    pid: Option<u32>,
    started_at: Option<i64>,
    exited_at: Option<i64>,
    detail: Option<String>,
    log_path: PathBuf,
}

type BtwKey = (String, Option<String>);

/// What every connection and every writer thread of one daemon shares.
type BtwCancels = Arc<Mutex<HashMap<BtwKey, (u64, Cancellation)>>>;

struct RunningJob {
    child: Option<Child>,
    group: Option<crate::cancel::ProcessGroup>,
    session_id: String,
    output_id: String,
    log_path: PathBuf,
}

#[derive(Default)]
struct JobsState {
    tasks: HashMap<String, RunningJob>,
    watcher_active: bool,
    wake_in_flight: HashSet<String>,
}

#[derive(Clone)]
pub(crate) struct Service {
    pub(crate) state: PathBuf,
    config: Option<PathBuf>,
    pub(crate) settings: Arc<Settings>,
    hot_settings: Arc<Mutex<crate::config::HotSettings>>,
    pub(crate) registry: Registry,
    pub(crate) watchers: Watchers,
    pub(crate) lifecycle: Arc<Mutex<()>>,
    pub(crate) stopping: Arc<AtomicBool>,
    bridges: Arc<Mutex<Vec<BridgeRuntime>>>,
    jobs: Arc<Mutex<JobsState>>,
    btw_cancels: BtwCancels,
    acp_sessions: Arc<Mutex<HashMap<String, Arc<crate::acp_client::AcpSessionHandle>>>>,
    pub pty: Arc<crate::pty::PtyManager>,
    pub ports: Arc<crate::ports::PortManager>,
    started: Instant,
    started_at: i64,
    /// Shut down to wake the accept loop; this works even when the socket
    /// file is gone.
    listener: Arc<UnixListener>,
    scheduler_wake: SchedulerWake,
    pub(crate) turn_notify: watch::Sender<u64>,
    pub(crate) question_notify: watch::Sender<u64>,
    pub(crate) group_notify: watch::Sender<u64>,
}

impl Service {
    pub(crate) fn wake_scheduler(&self) {
        wake_scheduler(&self.scheduler_wake);
    }

    fn clear_auto_wake(&self, id: &str) {
        self.scheduler_wake.0.lock().unwrap().auto_wakes.remove(id);
    }

    pub(crate) fn notify_turn_change(&self) {
        self.turn_notify.send_modify(|v| *v = v.wrapping_add(1));
    }

    pub(crate) fn notify_question_change(&self) {
        self.question_notify.send_modify(|v| *v = v.wrapping_add(1));
    }

    pub(crate) fn notify_group_change(&self) {
        self.group_notify.send_modify(|v| *v = v.wrapping_add(1));
    }

    pub(crate) fn agents(&self) -> crate::config::Agents {
        self.config_publication().agents
    }

    pub(crate) fn decisions(&self) -> crate::config::Decisions {
        self.config_publication().decisions
    }

    /// The daemon's published configuration snapshot: hot settings, log
    /// parameters, the content version and the last read error, refreshed from
    /// the file in one place.
    pub(crate) fn config_publication(&self) -> crate::config::ConfigPublication {
        let mut guard = self.hot_settings.lock().unwrap_or_else(|e| e.into_inner());
        guard.publication(self.config.as_deref(), &self.settings)
    }

    pub(crate) fn remember_config_view(&self, key: String, view: crate::config::ConfigView) {
        let mut guard = self.hot_settings.lock().unwrap_or_else(|e| e.into_inner());
        guard.remember_view(key, view);
    }

    pub(crate) fn config_view(&self, key: &str) -> Option<crate::config::ConfigView> {
        let guard = self.hot_settings.lock().unwrap_or_else(|e| e.into_inner());
        guard.view(key)
    }
}

fn wake_scheduler(wake: &SchedulerWake) {
    let (lock, cvar) = &**wake;
    lock.lock().unwrap_or_else(|e| e.into_inner()).woken = true;
    cvar.notify_one();
}

fn notify_decisions(guard: &Entry) {
    for answer in guard.decisions.values() {
        let _ = answer.send(None);
    }
}

fn is_scoped_watch_kind(kind: &str) -> bool {
    matches!(
        kind,
        "job_exited"
            | "agent_report"
            | "result_published"
            | "turn_finished"
            | "turn_failed"
            | "decision_opened"
    )
}

pub(crate) struct BtwCancelGuard {
    cancels: BtwCancels,
    key: BtwKey,
    token_id: u64,
}

impl Drop for BtwCancelGuard {
    fn drop(&mut self) {
        if let Ok(mut map) = self.cancels.lock()
            && map
                .get(&self.key)
                .is_some_and(|(id, _)| *id == self.token_id)
        {
            map.remove(&self.key);
        }
    }
}

pub(crate) fn register_btw_cancel(
    svc: &Service,
    session_id: &str,
    request_id: Option<String>,
) -> (Cancellation, BtwCancelGuard) {
    static NEXT_ID: AtomicU64 = AtomicU64::new(1);
    let token_id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let cancel = Cancellation::new();
    let key = (session_id.to_owned(), request_id);
    let prev = {
        let mut map = svc.btw_cancels.lock().unwrap();
        map.insert(key.clone(), (token_id, cancel.clone()))
    };
    if let Some((_, old)) = prev {
        old.cancel();
    }
    let guard = BtwCancelGuard {
        cancels: Arc::clone(&svc.btw_cancels),
        key,
        token_id,
    };
    (cancel, guard)
}

pub(crate) fn cancel_btw(svc: &Service, session_id: &str, request_id: Option<&str>) -> bool {
    let cancels: Vec<Cancellation> = {
        let map = svc.btw_cancels.lock().unwrap();
        match request_id {
            Some(req) => map
                .get(&(session_id.to_owned(), Some(req.to_owned())))
                .map(|(_, c)| c.clone())
                .into_iter()
                .collect(),
            None => map
                .iter()
                .filter(|((sid, _), _)| sid == session_id)
                .map(|(_, (_, c))| c.clone())
                .collect(),
        }
    };
    let mut cancelled = false;
    for cancel in cancels {
        cancelled |= cancel.cancel();
    }
    cancelled
}

/// A connection that follows the lifecycle of every session, or of the
/// sessions of the listed projects.
pub(crate) struct Watcher {
    id: u64,
    tx: Sender<Frame>,
    /// `None` watches every project; `Some(list)` watches only those projects.
    projects: Option<Vec<String>>,
}

/// A watcher that leaves nothing behind when its connection goes away.
pub(crate) struct Watching(Watchers, u64);

impl Watching {
    pub(crate) fn push(
        watchers: &Watchers,
        tx: Sender<Frame>,
        projects: Option<Vec<String>>,
    ) -> Self {
        let id = NEXT_SUBSCRIBER.fetch_add(1, Ordering::Relaxed);
        watchers.lock().unwrap().push(Watcher { id, tx, projects });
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
        session_id: &str,
        tx: Sender<Frame>,
    ) -> Self {
        let id = NEXT_SUBSCRIBER.fetch_add(1, Ordering::Relaxed);
        guard.subscribers.push(Subscriber {
            id,
            session_id: session_id.to_owned(),
            tx,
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
    fn has_running_children(&self) -> bool {
        self.turn
            .children
            .lock()
            .unwrap()
            .iter()
            .flatten()
            .filter_map(std::sync::Weak::upgrade)
            .any(|child| {
                !child.cancellation.is_cancelled() && child.children.lock().unwrap().is_some()
            })
    }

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
    /// The images of a message turn, already stored.
    images: Vec<ImageRef>,
    source_seq: Option<i64>,
    /// Where the message of this turn came from, when not from a terminal.
    origin: Option<Value>,
    /// The session that sent the message, when a session did.
    from: Option<String>,
    from_name: Option<String>,
    /// Transient client surface metadata attached to this turn.
    surface: Option<crate::agent::ClientSurface>,
    /// Pending `how = "inject"` messages drained when this turn starts.
    injected: Vec<InboxMessage>,
    turn: Arc<Turn>,
}

/// The `client_msg_id` of a request while it runs. A request that is answered
/// records that answer; one that fails for any reason gives the id up.
pub(crate) struct Claim {
    state: PathBuf,
    scope: String,
    id: String,
    answered: bool,
}

impl Claim {
    pub(crate) fn new(state: PathBuf, scope: String, id: String) -> Self {
        Self {
            state,
            scope,
            id,
            answered: false,
        }
    }

    fn commit(mut self, frame: &Value) -> Result<()> {
        history::answer_message(&self.state, &self.scope, &self.id, frame)?;
        self.answered = true;
        Ok(())
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        if !self.answered {
            let _ = history::release_message(&self.state, &self.scope, &self.id);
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

pub fn socket_path(state: &Path) -> PathBuf {
    state.join("daemon.sock")
}

/// Manage the daemon selected by this state directory and executable. The
/// daemon reads the bridges, the remote origins and the decision timeouts of
/// the configuration the caller names when it starts.
pub fn manage(state: &Path, action: &str, config: Option<&Path>, force: bool) -> Result<String> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(async {
        let stop = async {
            if force {
                force_stop(state).await
            } else {
                Ok(crate::rpc::client::stop_local(state).await?)
            }
        };
        match action {
            "start" => {
                let (label, status, replaced) =
                    crate::rpc::client::ensure_local(state, config).await?;
                Ok(format_manage_status(
                    label,
                    state,
                    config,
                    &status,
                    replaced.as_ref().map(|old| ("replaced", Some(old))),
                ))
            }
            "stop" => match stop.await? {
                crate::rpc::client::StopLocal::Stopped(old) => {
                    let mut lines = vec!["daemon stopped".to_owned()];
                    if let Some(old) = old {
                        lines.push(format!(
                            "  pid      {} (version {}, build {})",
                            old.pid, old.version, old.build
                        ));
                    }
                    lines.push(format!("  socket   {}", socket_path(state).display()));
                    Ok(lines.join("\n"))
                }
                crate::rpc::client::StopLocal::NotRunning => Ok(format!(
                    "daemon is not running\n  socket   {}",
                    socket_path(state).display()
                )),
            },
            "restart" => {
                let stopped = stop.await?;
                let status = crate::rpc::client::start_fresh_local(state, config).await?;
                let previous = match &stopped {
                    crate::rpc::client::StopLocal::Stopped(Some(old)) => {
                        Some(("stopped", Some(old)))
                    }
                    crate::rpc::client::StopLocal::Stopped(None) => Some(("stopped", None)),
                    crate::rpc::client::StopLocal::NotRunning => None,
                };
                Ok(format_manage_status(
                    "started", state, config, &status, previous,
                ))
            }
            "status" => match crate::rpc::client::status_local(state).await? {
                Some(status) => Ok(format_status("running", &status)),
                None => Ok("daemon is not running".into()),
            },
            other => Err(format!("unknown daemon action {other:?}").into()),
        }
    })
}

fn format_status(prefix: &str, status: &crate::rpc::types::DaemonStatusResult) -> String {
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

fn format_manage_status(
    prefix: &str,
    state: &Path,
    config: Option<&Path>,
    status: &crate::rpc::types::DaemonStatusResult,
    previous: Option<(&str, Option<&crate::rpc::types::InitializeResult>)>,
) -> String {
    let mut lines = vec![format_status(prefix, status)];
    if let Some((tag, old)) = previous {
        match old {
            Some(old) => lines.push(format!(
                "  {tag:<8} pid={} version={} build={}",
                old.pid, old.version, old.build
            )),
            None => lines.push(format!("  {tag:<8} previous daemon")),
        }
    }
    lines.push(format!("  build    {}", status.build));
    lines.push(format!("  socket   {}", socket_path(state).display()));
    if let Some(cfg) = config {
        lines.push(format!("  config   {}", cfg.display()));
    }
    if !status.logs.file.is_empty() {
        lines.push(format!("  log      {}", status.logs.file));
    }
    let bridges = if status.bridges.is_empty() {
        "none".to_owned()
    } else {
        status
            .bridges
            .iter()
            .map(|b| {
                let state_str = match b.state {
                    crate::rpc::types::BridgeState::Running => "running",
                    crate::rpc::types::BridgeState::Exited => "exited",
                    crate::rpc::types::BridgeState::Failed => "failed",
                };
                match b.pid {
                    Some(pid) => format!("{} ({state_str} pid={pid})", b.name),
                    None => format!("{} ({state_str})", b.name),
                }
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    lines.push(format!("  bridges  {bridges}"));
    lines.join("\n")
}

pub(crate) fn spawn_background(state: &Path, config: Option<&Path>) -> Result<Child> {
    fs::create_dir_all(state)?;
    let stderr_path = state.join("daemon.stderr");
    let mut opts = fs::OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let stderr = opts.open(&stderr_path)?;
    #[cfg(unix)]
    fs::set_permissions(&stderr_path, fs::Permissions::from_mode(0o600))?;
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
    Ok(command.spawn()?)
}

/// Use the OS peer of this state directory's socket even when RPC is wedged.
async fn force_stop(state: &Path) -> Result<crate::rpc::client::StopLocal> {
    use crate::rpc::client::StopLocal;
    use std::os::unix::fs::MetadataExt;
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, Signal, System, UpdateKind};

    let path = socket_path(state);
    let socket = match tokio::net::UnixStream::connect(&path).await {
        Ok(socket) => socket,
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            return Ok(StopLocal::NotRunning);
        }
        Err(e) => return Err(e.into()),
    };
    let meta = fs::symlink_metadata(&path)?;
    let peer = socket.peer_cred()?;
    let pid = peer
        .pid()
        .filter(|&p| p > 1)
        .ok_or("daemon PID unavailable")?;
    if !meta.file_type().is_socket() || peer.uid() != unsafe { libc::geteuid() } {
        return Err("expected a local daemon socket owned by the current user".into());
    }
    let pid = Pid::from_u32(pid as u32);
    let mut system = System::new()?;
    let refresh = ProcessRefreshKind::nothing()
        .without_tasks()
        .with_cmd(UpdateKind::Always);
    let pids = [pid];
    let target = ProcessesToUpdate::Some(&pids);
    system.refresh_processes_specifics(target, true, refresh);
    let process = system.process(pid).ok_or("daemon process unavailable")?;
    if !process.name().to_string_lossy().starts_with("praxis")
        || !process
            .cmd()
            .windows(2)
            .any(|w| w[0] == "daemon" && w[1] == "run")
    {
        return Err("socket peer is not a Praxis daemon".into());
    }
    let started = process.start_time();
    if process.kill_with(Signal::Term) != Some(true) {
        return Err("could not signal daemon".into());
    }
    drop(socket);
    if wait_until_stopped_async(state).await.is_err() {
        // A wedged process may leave the socket behind. Never target a replacement.
        system.refresh_processes_specifics(target, true, refresh);
        if let Some(process) = system.process(pid).filter(|p| p.start_time() == started) {
            eprintln!("daemon {pid} did not stop after 12s, sending SIGKILL");
            if !process.kill() {
                return Err("could not kill daemon".into());
            }
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                tokio::time::sleep(Duration::from_millis(20)).await;
                system.refresh_processes_specifics(
                    target,
                    true,
                    ProcessRefreshKind::nothing().without_tasks(),
                );
                if system.process(pid).is_none_or(|p| {
                    p.start_time() != started || p.status() == sysinfo::ProcessStatus::Zombie
                }) {
                    break;
                }
                if Instant::now() >= deadline {
                    return Err("daemon process is still running".into());
                }
            }
        }
        remove_owned_socket(&path, Some((meta.dev(), meta.ino())));
    }
    Ok(StopLocal::Stopped(None))
}

pub(crate) async fn wait_until_stopped_async(state: &Path) -> Result<()> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(12);
    while socket_path(state).exists() {
        if tokio::time::Instant::now() >= deadline {
            return Err("daemon did not stop".into());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Ok(())
}

// Each concurrent turn holds interpreter pipes, client sockets and database handles.
// A launchd soft limit of 256 can be exhausted well before the agent limit.
fn raise_descriptor_limit() -> std::io::Result<()> {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: both calls receive a valid stack-owned rlimit, and the hard limit is unchanged.
    unsafe {
        if libc::getrlimit(libc::RLIMIT_NOFILE, &raw mut limit) == -1 {
            return Err(std::io::Error::last_os_error());
        }
        let target = limit.rlim_max.min(4096);
        if limit.rlim_cur < target {
            limit.rlim_cur = target;
            if libc::setrlimit(libc::RLIMIT_NOFILE, &raw const limit) == -1 {
                return Err(std::io::Error::last_os_error());
            }
        }
    }
    Ok(())
}

/// Listen on the socket of this state directory until the process ends.
pub fn serve(state: &Path, config: Option<&Path>) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    if let Err(error) = raise_descriptor_limit() {
        tracing::warn!(%error, "could not raise daemon file descriptor limit");
    }
    fs::create_dir_all(state)?;
    let state = state.canonicalize()?;
    tracing::info!(
        pid = std::process::id(),
        version = env!("CARGO_PKG_VERSION"),
        build = crate::rpc::build_id(),
        state = %state.display(),
        "daemon starting"
    );
    let mut settings = Settings::load(config)?;
    let relay_configs = crate::relay::configure(&state, &mut settings)?;
    let settings = Arc::new(settings);
    crate::config::refresh_model_metadata_background(
        state.clone(),
        crate::config::global_config_path(config)?,
    );
    let path = socket_path(&state);
    let replaced = prepare_socket(&state, &path)?;
    // Recovery runs before the socket exists, so a client that sees the
    // socket sees a history that is already closed.
    crate::nickname::fill_missing(&state)?;
    history::delivery::recover(&state)?;
    for recovered in history::recover_detailed(&state)? {
        tracing::warn!(
            session_id = %recovered.session_id,
            executions = recovered.executions,
            processes = recovered.processes,
            decisions = recovered.decisions,
            turns = recovered.turns,
            "recovered interrupted session state after daemon restart"
        );
    }
    for job in history::recover_jobs(&state)? {
        tracing::warn!(
            job_id = %job.id,
            session_id = %job.session_id,
            "job interrupted after daemon restart"
        );
    }
    history::release_unanswered(&state)?;
    history::recover_completion_reminders(&state)?;
    let listener = Arc::new(UnixListener::bind(&path)?);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    let bound_id = fs::symlink_metadata(&path)
        .ok()
        .map(|meta| (meta.dev(), meta.ino()));
    tracing::info!(socket = %path.display(), "daemon listening");
    let stale_exec_dir = state.join("exec");
    thread::spawn(move || {
        crate::runtime::remove_stale_dirs(Path::new("/tmp"));
        crate::runtime::remove_stale_dirs(&stale_exec_dir);
    });
    let hot_settings = Arc::new(Mutex::new(crate::config::HotSettings::startup(
        config, &settings,
    )));
    let svc = Service {
        state,
        config: config.map(Path::to_path_buf),
        settings,
        hot_settings,
        registry: Arc::new(Mutex::new(HashMap::new())),
        watchers: Arc::new(Mutex::new(Vec::new())),
        lifecycle: Arc::new(Mutex::new(())),
        stopping: Arc::new(AtomicBool::new(false)),
        bridges: Arc::new(Mutex::new(Vec::new())),
        jobs: Arc::new(Mutex::new(JobsState::default())),
        btw_cancels: Arc::new(Mutex::new(HashMap::new())),
        acp_sessions: Arc::new(Mutex::new(HashMap::new())),
        pty: Arc::new(crate::pty::PtyManager::new()),
        ports: Arc::new(crate::ports::PortManager::new()),
        started: Instant::now(),
        started_at: crate::schedule::now_millis(),
        listener: Arc::clone(&listener),
        scheduler_wake: Default::default(),
        turn_notify: watch::channel(0).0,
        question_notify: watch::channel(0).0,
        group_notify: watch::channel(0).0,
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
        if let Some(signal) = signals.forever().next() {
            tracing::info!(signal, "daemon received shutdown signal");
        }
        halt(&signalled);
    });
    let rpc_rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let rpc_ctx = crate::rpc::server::RpcContext::new(svc.clone());
    // Resume before bridges, scheduler and RPC can submit competing turns.
    for id in history::restartable_auto_sessions(&svc.state)? {
        if let Err(error) = resume_auto_after_restart(&svc, &id) {
            tracing::warn!(session_id = %id, %error, "failed to resume auto");
        }
    }
    delivery::start(&svc, &rpc_rt)?;
    let bridges = supervise(
        &svc.settings.bridge,
        relay_configs,
        &svc.state,
        Arc::clone(&svc.stopping),
        Arc::clone(&svc.bridges),
    );
    let scheduler = start_scheduler(svc.clone());
    tracing::info!(bridges = svc.settings.bridge.len(), "daemon ready");
    if io::IsTerminal::is_terminal(&io::stderr()) {
        let s = crate::cli_style::Style::stderr();
        let mut lines = vec![format!(
            "daemon listening · pid {} · version {} · build {}",
            std::process::id(),
            env!("CARGO_PKG_VERSION"),
            crate::rpc::build_id()
        )];
        if let Some(old) = &replaced {
            lines.push(format!(
                "  replaced pid={} version={} build={}",
                old.pid, old.version, old.build
            ));
        }
        lines.push(format!("  socket   {}", path.display()));
        if let Some(cfg) = config {
            lines.push(format!("  config   {}", cfg.display()));
        }
        let log_file = crate::logging::active_config()
            .and_then(|c| c.file.clone())
            .unwrap_or_else(|| crate::logging::default_log_file(&svc.state));
        lines.push(format!("  log      {}", log_file.display()));
        let bridge_line = {
            let guard = svc.bridges.lock().unwrap();
            if guard.is_empty() {
                "none".to_owned()
            } else {
                guard
                    .iter()
                    .map(|b| {
                        let st = match b.state {
                            crate::rpc::types::BridgeState::Running => "running",
                            crate::rpc::types::BridgeState::Exited => "exited",
                            crate::rpc::types::BridgeState::Failed => "failed",
                        };
                        match b.pid {
                            Some(pid) => format!("{} ({st} pid={pid})", b.name),
                            None => format!("{} ({st})", b.name),
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        };
        lines.push(format!("  bridges  {bridge_line}"));
        eprintln!(
            "{}",
            crate::cli_style::style_daemon_manage(&lines.join("\n"), s)
        );
    }
    let outcome = listen(&listener, &svc, &rpc_ctx, rpc_rt.handle());
    halt(&svc);
    let _ = scheduler.join();
    shutdown_jobs(&svc);
    svc.pty.shutdown_all();
    svc.ports.shutdown_all();
    shutdown_sessions(&svc);
    if let Some(bridges) = bridges {
        let _ = bridges.join();
    }
    remove_owned_socket(&path, bound_id);
    if io::IsTerminal::is_terminal(&io::stderr()) {
        eprintln!("{}", crate::cli_style::Style::stderr().ok("daemon stopped"));
    }
    rpc_rt.shutdown_timeout(Duration::from_millis(500));
    tracing::info!(
        elapsed_ms = svc.started.elapsed().as_millis() as u64,
        "daemon stopped"
    );
    outcome
}

fn shutdown_sessions(svc: &Service) {
    let slots: Vec<SessionSlot> = {
        let mut cancels = Vec::new();
        let mut answers = Vec::new();
        let slots: Vec<SessionSlot> = svc.registry.lock().unwrap().values().cloned().collect();
        for slot in &slots {
            let mut guard = slot.entry.lock().unwrap();
            guard.user_paused = true;
            guard.redirect = None;
            guard.queue.clear();
            guard.ops.clear();
            guard.held.clear();
            if let Some(turn) = &guard.active {
                cancels.push(turn.cancellation.clone());
            }
            answers.extend(guard.decisions.values().cloned());
        }
        for cancel in cancels {
            cancel.cancel();
        }
        for answer in answers {
            let _ = answer.send(None);
        }
        slots
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        let busy = slots.iter().any(|slot| {
            let guard = slot.entry.lock().unwrap();
            guard.working || guard.undoing
        });
        if !busy {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    for slot in &slots {
        let busy = {
            let guard = slot.entry.lock().unwrap();
            guard.working || guard.undoing
        };
        if !busy {
            slot.kernels.lock().unwrap().clear();
        }
    }
    close_all_acp(svc);
}

fn acp_runtime() -> &'static tokio::runtime::Runtime {
    static ACP_RT: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
    ACP_RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("build ACP tokio runtime")
    })
}

fn is_acp_session(state: &Path, id: &str) -> bool {
    history::session_backend(state, id).is_ok_and(|(backend, _, _)| backend == "acp")
}

fn message_steerable(svc: &Service, id: &str) -> bool {
    match history::session_backend(&svc.state, id) {
        Ok((backend, profile, _)) if backend == "acp" => acp_steerable(svc, id, profile.as_deref()),
        _ => true,
    }
}

pub(crate) fn acp_steerable(svc: &Service, id: &str, profile: Option<&str>) -> bool {
    if let Some(handle) = svc.acp_sessions.lock().unwrap().get(id) {
        return handle.supports_steer();
    }
    profile.is_some_and(|name| {
        let agents = svc.agents();
        let command = agents.profiles.get(name).map(|p| p.command.as_str());
        crate::acp_client::supports_steer(None, name, command)
    })
}

fn close_acp_session(svc: &Service, session_id: &str) {
    let handle = svc
        .acp_sessions
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(session_id);
    if let Some(handle) = handle {
        acp_runtime().block_on(handle.close());
    }
}

fn close_all_acp(svc: &Service) {
    let handles: Vec<_> = {
        let mut guard = svc.acp_sessions.lock().unwrap_or_else(|e| e.into_inner());
        guard.drain().map(|(_, handle)| handle).collect()
    };
    if handles.is_empty() {
        return;
    }
    acp_runtime().block_on(async move {
        let mut set = tokio::task::JoinSet::new();
        for handle in handles {
            set.spawn(async move {
                handle.close().await;
            });
        }
        while set.join_next().await.is_some() {}
    });
}

pub(crate) fn acp_commands(
    svc: &Service,
    session_id: &str,
) -> Option<Vec<crate::acp_client::AcpSlashCommand>> {
    let sessions = svc.acp_sessions.lock().unwrap_or_else(|e| e.into_inner());
    sessions
        .get(session_id)
        .filter(|handle| handle.is_alive())?
        .commands()
}

pub(crate) fn acp_config_options(
    svc: &Service,
    session_id: &str,
) -> Option<Vec<crate::acp_client::AcpConfigOption>> {
    let handle = svc
        .acp_sessions
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(session_id)
        .cloned()?;
    handle.is_alive().then(|| handle.config_options())
}

pub(crate) fn acp_agent_kind(
    svc: &Service,
    session_id: &str,
    profile: Option<&str>,
) -> crate::acp_client::AcpAgentKind {
    let agent_name = svc
        .acp_sessions
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(session_id)
        .and_then(|h| h.agent_name().map(str::to_owned));
    crate::acp_client::AcpAgentKind::detect(agent_name.as_deref(), profile)
}

pub(crate) fn acp_model_option<'a>(
    options: &'a [crate::acp_client::AcpConfigOption],
    category: &str,
    ids: &[&str],
) -> Option<&'a crate::acp_client::AcpConfigOption> {
    options
        .iter()
        .find(|opt| opt.category.as_deref() == Some(category))
        .or_else(|| {
            options
                .iter()
                .find(|opt| ids.iter().any(|id| opt.id.eq_ignore_ascii_case(id)))
        })
}

pub(crate) fn acp_fast_option(
    options: &[crate::acp_client::AcpConfigOption],
) -> Option<&crate::acp_client::AcpConfigOption> {
    acp_model_option(options, "speed", &["speed", "fast"]).filter(|opt| {
        opt.options
            .iter()
            .any(|c| acp_fast_value(&c.value) == Some(true))
    })
}

pub(crate) fn acp_fast_value(value: &str) -> Option<bool> {
    match value.to_ascii_lowercase().as_str() {
        "fast" | "on" | "true" => Some(true),
        "off" | "normal" | "standard" | "false" => Some(false),
        _ => None,
    }
}

pub(crate) fn acp_effective_fields(
    options: &[crate::acp_client::AcpConfigOption],
) -> (Option<String>, Option<String>) {
    let find = |category: &str, ids: &[&str]| {
        acp_model_option(options, category, ids)
            .map(|opt| opt.current_value.clone())
            .filter(|v| !v.is_empty())
    };
    (
        find("model", &["model"]),
        find("thought_level", &["effort", "thought_level"]),
    )
}

fn persist_acp_config_if_changed(
    state: &Path,
    session: &mut Session,
    turn: &str,
    handle: &crate::acp_client::AcpSessionHandle,
) {
    let Some((version, options)) = handle.take_unpersisted_config() else {
        return;
    };
    if let Ok(Some(existing)) = history::latest_acp_config_options(state, session.id())
        && existing == options
    {
        handle.mark_config_persisted(version);
        return;
    }
    if session
        .record_event_in(turn, "acp_config_updated", &json!({ "options": options }))
        .is_ok()
    {
        handle.mark_config_persisted(version);
    }
}

pub(crate) fn attach_session_worktree(
    state: &Path,
    parent_ws: &Path,
    session: &mut Session,
    name: Option<&str>,
    requested_branch: Option<&str>,
    base: &str,
) -> Result<(PathBuf, String)> {
    let session_id = session.id();
    let branch = requested_branch.map(str::to_owned).unwrap_or_else(|| {
        let label = name
            .filter(|n| !n.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| session_id.chars().take(8).collect());
        format!("praxis/{label}")
    });
    let dest = state.join("worktrees").join(session_id);
    crate::worktree::add(parent_ws, &dest, &branch)?;
    if let Err(err) = session.set_worktree(&dest, &branch, base) {
        let _ = crate::worktree::remove(parent_ws, &dest, true);
        let _ = crate::worktree::delete_branch(parent_ws, &branch);
        return Err(err);
    }
    Ok((session.workspace().to_path_buf(), branch))
}

fn acp_permissions(svc: &Service, id: &str, config: &Config) -> crate::acp_client::AcpPermissions {
    let state = svc.state.clone();
    let registry = Arc::downgrade(&svc.registry);
    let id = id.to_owned();
    let defaults = config.sandbox.permissions();
    Arc::new(move || {
        let slot = registry.upgrade()?.lock().ok()?.get(&id).cloned();
        if let Some(slot) = slot
            && slot
                .entry
                .lock()
                .ok()?
                .active
                .as_ref()
                .is_some_and(|turn| turn.cancellation.is_cancelled())
        {
            return None;
        }
        Some(crate::agent::effective_permissions(
            history::session_mode(&state, &id).ok()?,
            history::session_permissions(&state, &id).ok()?,
            defaults.clone(),
        ))
    })
}

fn enrich_acp_launch_spec(
    svc: &Service,
    spec: &mut crate::acp_client::AcpLaunchSpec,
    session_id: &str,
    workspace: &Path,
) {
    let state_dir = svc.state.display().to_string();
    let workspace_str = workspace.display().to_string();
    spec.env
        .entry("PRAXIS_SESSION".to_owned())
        .or_insert_with(|| session_id.to_owned());
    spec.env
        .entry("PRAXIS_STATE_DIR".to_owned())
        .or_insert_with(|| state_dir.clone());
    spec.env
        .entry("PRAXIS_WORKSPACE".to_owned())
        .or_insert_with(|| workspace_str.clone());
    if let Ok(exe) = std::env::current_exe() {
        let exe_str = exe.display().to_string();
        spec.env
            .entry("PRAXIS_BIN".to_owned())
            .or_insert_with(|| exe_str.clone());
        if spec.inject_mcp && !spec.mcp_servers.iter().any(|s| s.name == "praxis") {
            spec.mcp_servers.push(crate::acp_client::AcpMcpServerSpec {
                name: "praxis".to_owned(),
                command: exe_str,
                args: vec![
                    "--state-dir".to_owned(),
                    state_dir,
                    "--workspace".to_owned(),
                    workspace_str,
                    "mcp".to_owned(),
                    "serve".to_owned(),
                    "--session".to_owned(),
                    session_id.to_owned(),
                ],
                env: std::collections::BTreeMap::new(),
            });
        }
    }
}

fn effective_acp_mode_for_permissions(
    svc: &Service,
    session: &mut Session,
    perms: &Permissions,
) -> Mode {
    let mode = history::session_mode(&svc.state, session.id()).unwrap_or(Mode::Build);
    if perms.sandbox != SandboxMode::ReadOnly && mode == Mode::Plan {
        let _ = session.record_event_in(
            "control",
            "mode_changed",
            &json!({"mode": Mode::Build.as_str()}),
        );
        return Mode::Build;
    }
    mode
}

fn sync_acp_handle_permissions(
    svc: &Service,
    handle: &crate::acp_client::AcpSessionHandle,
    session_id: &str,
    kind: crate::acp_client::AcpAgentKind,
    perms: &Permissions,
    mode: Mode,
    preserve_compatible: bool,
) -> std::result::Result<Option<String>, String> {
    let preset = if mode == Mode::Plan {
        Some("read-only")
    } else {
        perms.preset()
    };
    let Some(preset_name) = preset else {
        return Ok(None);
    };
    let options = handle.config_options();
    let mut applied_value = None;
    let mut applied_mode = false;
    if let Some((cfg_id, val)) = kind.map_praxis_preset(preset_name, &options) {
        let target_opt = options.iter().find(|o| o.id == cfg_id);
        let category = target_opt.and_then(|o| o.category.as_deref());
        let is_mode = category == Some("mode") || cfg_id.eq_ignore_ascii_case("mode");
        let mut desired = Some(val);
        if preserve_compatible && let Some(opt) = target_opt {
            let persisted_val = history::latest_acp_config_options(&svc.state, session_id)
                .ok()
                .flatten()
                .and_then(|opts| {
                    opts.into_iter()
                        .find(|o| o.id == cfg_id)
                        .map(|o| o.current_value)
                })
                .filter(|pv| kind.option_matches_preset(opt, pv, preset_name));
            if let Some(pv) = persisted_val {
                if opt.current_value == pv {
                    desired = None;
                    applied_value = Some(pv);
                    applied_mode = is_mode;
                } else {
                    desired = Some(pv);
                }
            } else if kind.option_matches_preset(opt, &opt.current_value, preset_name) {
                desired = None;
                applied_value = Some(opt.current_value.clone());
                applied_mode = is_mode;
            }
        }
        if let Some(val) = desired {
            acp_runtime().block_on(handle.set_config_option(cfg_id.clone(), val.clone()))?;
            applied_mode = is_mode;
            for (comp_id, comp_val) in kind.companion_updates_on_option_change(
                &cfg_id,
                category,
                &val,
                &handle.config_options(),
            ) {
                let result = acp_runtime().block_on(handle.set_config_option(comp_id, comp_val));
                if preserve_compatible {
                    result?;
                }
            }
            applied_value = Some(val);
        }
    }
    if mode == Mode::Plan
        && !applied_mode
        && let Some(mode_opt) = handle
            .config_options()
            .into_iter()
            .find(|o| o.category.as_deref() == Some("mode") || o.id.eq_ignore_ascii_case("mode"))
        && let Some(plan_choice) = mode_opt.options.iter().find(|c| {
            let v = c.value.to_ascii_lowercase();
            v == "plan" || v.ends_with("#plan")
        })
        && mode_opt.current_value != plan_choice.value
    {
        acp_runtime().block_on(handle.set_config_option(mode_opt.id, plan_choice.value.clone()))?;
    }
    Ok(applied_value)
}

fn apply_acp_model_and_effort(
    handle: &crate::acp_client::AcpSessionHandle,
    profile: &str,
    session_id: &str,
    model: Option<&str>,
    effort: Option<&str>,
) {
    let options = handle.config_options();
    let resolve_choice = |opt: &crate::acp_client::AcpConfigOption, wanted: &str| {
        if opt.options.is_empty() {
            Some(wanted.to_owned())
        } else {
            opt.options
                .iter()
                .find(|c| {
                    c.value.eq_ignore_ascii_case(wanted) || c.name.eq_ignore_ascii_case(wanted)
                })
                .map(|c| c.value.clone())
        }
    };
    if let Some(model) = model.map(str::trim).filter(|m| !m.is_empty()) {
        match acp_model_option(&options, "model", &["model"])
            .and_then(|opt| resolve_choice(opt, model).map(|val| (opt.id.clone(), val)))
        {
            Some((id, val)) => {
                if let Err(err) = acp_runtime().block_on(handle.set_config_option(id, val)) {
                    tracing::warn!(
                        profile = %profile,
                        session_id = %session_id,
                        model = %model,
                        error = %err,
                        "failed to apply ACP model"
                    );
                }
            }
            None => {
                tracing::warn!(
                    profile = %profile,
                    session_id = %session_id,
                    model = %model,
                    "ACP profile does not support requested model"
                );
            }
        }
    }
    if let Some(effort) = effort.map(str::trim).filter(|e| !e.is_empty()) {
        match acp_model_option(&options, "thought_level", &["effort", "thought_level"])
            .and_then(|opt| resolve_choice(opt, effort).map(|val| (opt.id.clone(), val)))
        {
            Some((id, val)) => {
                if let Err(err) = acp_runtime().block_on(handle.set_config_option(id, val)) {
                    tracing::warn!(
                        profile = %profile,
                        session_id = %session_id,
                        effort = %effort,
                        error = %err,
                        "failed to apply ACP effort"
                    );
                }
            }
            None => {
                tracing::warn!(
                    profile = %profile,
                    session_id = %session_id,
                    effort = %effort,
                    "ACP profile does not support requested effort"
                );
            }
        }
    }
}

pub(crate) fn create_acp_session_op(
    svc: &Service,
    config: &Config,
    profile: &str,
    model: Option<&str>,
    effort: Option<&str>,
    worktree: Option<(&Path, Option<&str>, &str)>,
) -> std::result::Result<(Session, Option<String>, PathBuf, Option<String>), OpError> {
    let resolve_launch = |ws: PathBuf| {
        config.agents.resolve_acp_launch(profile, ws).map_err(|e| {
            let msg = e.to_string();
            let code = if msg.starts_with("unknown ACP agent profile") {
                crate::rpc::types::RpcErrorCode::Invalid
            } else {
                crate::rpc::types::RpcErrorCode::Failed
            };
            OpError::new(code, msg)
        })
    };
    let mut spec = resolve_launch(config.workspace.clone())?;
    let mut session = Session::create(config).map_err(OpError::classify)?;
    let id = session.id().to_owned();
    let name = match session.name() {
        Ok(name) => name,
        Err(err) => {
            session.abandon(&config.workspace, false);
            return Err(OpError::classify(err));
        }
    };
    let (launch_ws, branch, created_wt) = if let Some((parent_ws, req_branch, base)) = worktree {
        match attach_session_worktree(
            &svc.state,
            parent_ws,
            &mut session,
            name.as_deref(),
            req_branch,
            base,
        ) {
            Ok((dest, branch)) => {
                spec = match resolve_launch(dest.clone()) {
                    Ok(s) => s,
                    Err(err) => {
                        let _ = crate::worktree::remove(parent_ws, &dest, true);
                        let _ = crate::worktree::delete_branch(parent_ws, &branch);
                        let _ = session.discard();
                        return Err(err);
                    }
                };
                (
                    dest.clone(),
                    Some(branch.clone()),
                    Some((parent_ws.to_path_buf(), dest, branch)),
                )
            }
            Err(err) => {
                let _ = session.discard();
                return Err(OpError::classify(err));
            }
        }
    } else {
        (session.workspace().to_path_buf(), None, None)
    };
    let cleanup = |session: Session, wt: Option<(PathBuf, PathBuf, String)>| {
        if let Some((parent_ws, dest, branch)) = wt {
            let _ = crate::worktree::remove(&parent_ws, &dest, true);
            let _ = crate::worktree::delete_branch(&parent_ws, &branch);
        }
        let _ = session.discard();
    };
    if let Err(err) = history::set_session_backend(&svc.state, &id, "acp", Some(profile)) {
        cleanup(session, created_wt);
        return Err(OpError::classify(err));
    }
    // Negotiate client services under the same permissions the first prompt will use.
    let full_perms = Permissions::parse("full-access").map_err(OpError::classify)?;
    if let Err(err) = session.run_control(config, full_perms.clone().into()) {
        cleanup(session, created_wt);
        return Err(OpError::classify(err));
    }
    enrich_acp_launch_spec(svc, &mut spec, &id, &launch_ws);
    let handle =
        match acp_runtime().block_on(crate::acp_client::AcpSessionHandle::connect_with_services(
            spec,
            None,
            None,
            acp_permissions(svc, &id, config),
        )) {
            Ok(handle) => Arc::new(handle),
            Err(err) => {
                cleanup(session, created_wt);
                return Err(OpError::new(crate::rpc::types::RpcErrorCode::Failed, err));
            }
        };
    if let Err(err) = history::set_acp_session_id(&svc.state, &id, handle.acp_session_id()) {
        acp_runtime().block_on(handle.close());
        cleanup(session, created_wt);
        return Err(OpError::classify(err));
    }
    // New ACP sessions default to full-access and switch the external agent to its
    // native full-access / bypass security level when advertised.
    {
        let kind = crate::acp_client::AcpAgentKind::detect(handle.agent_name(), Some(profile));
        if let Err(err) =
            sync_acp_handle_permissions(svc, &handle, &id, kind, &full_perms, Mode::Build, false)
        {
            tracing::warn!(
                profile = %profile,
                session_id = %id,
                error = %err,
                "failed to set initial full-access mode on ACP agent"
            );
        }
    }
    apply_acp_model_and_effort(&handle, profile, &id, model, effort);
    persist_acp_config_if_changed(&svc.state, &mut session, "control", &handle);
    {
        let mut guard = svc.acp_sessions.lock().unwrap_or_else(|e| e.into_inner());
        if svc.stopping.load(Ordering::Acquire) {
            drop(guard);
            acp_runtime().block_on(handle.close());
            cleanup(session, created_wt);
            return Err(OpError::new(
                crate::rpc::types::RpcErrorCode::Failed,
                "daemon is stopping",
            ));
        }
        guard.insert(id, handle);
    }
    Ok((session, name, launch_ws, branch))
}

pub(crate) fn import_external(
    svc: &Service,
    config: &Config,
    source: crate::rpc::types::ExternalSession,
    messages: Vec<crate::rpc::types::ExternalMessage>,
    resume: bool,
) -> Result<crate::rpc::types::ExternalImportResult> {
    use crate::rpc::types::ExternalImportResult;
    use rusqlite::OptionalExtension;
    if messages.is_empty() {
        return Err("没有可导入的对话文本".into());
    }
    let id = history::new_id();
    let _binding = resume
        .then(|| history::external_resume_lock(&svc.state, &source.source, &source.id))
        .transpose()?;
    let handle = if resume {
        let existing = history::connect(&svc.state)?
            .query_row(
                "SELECT id, workspace FROM sessions
                 WHERE backend='acp' AND backend_profile=?1 AND acp_session_id=?2",
                rusqlite::params![source.source, source.id],
                |row| {
                    Ok(ExternalImportResult {
                        session_id: row.get(0)?,
                        workspace: row.get(1)?,
                        reused: true,
                    })
                },
            )
            .optional()?;
        if let Some(existing) = existing {
            return Ok(existing);
        }
        Some(connect_existing_acp(
            svc,
            config,
            &id,
            &config.workspace,
            &source.source,
            Some(&source.id),
            None,
        )?)
    } else {
        None
    };
    let result = crate::portable::import_transcript(config, id.clone(), &source, messages, resume);
    if let Some(handle) = handle {
        if result.is_err() {
            acp_runtime().block_on(handle.close());
        } else {
            svc.acp_sessions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(id.clone(), handle);
        }
    }
    Ok(ExternalImportResult {
        session_id: id,
        workspace: result?.target_workspace,
        reused: false,
    })
}

pub(crate) fn fork_acp_session(
    svc: &Service,
    config: &Config,
    view: &Session,
    result: &crate::rpc::types::SessionForkResult,
    profile: &str,
    source: String,
    name: Option<&str>,
) -> Result<()> {
    if session_running(svc, view.id()) {
        return Err("wait for the ACP turn to finish before forking".into());
    }
    let workspace = Path::new(&result.workspace);
    let mut spec = config
        .agents
        .resolve_acp_launch(profile, workspace.to_owned())?;
    enrich_acp_launch_spec(svc, &mut spec, &result.session_id, workspace);
    let handle =
        acp_runtime().block_on(crate::acp_client::AcpSessionHandle::fork_with_services(
            spec,
            source,
            acp_permissions(svc, &result.session_id, config),
        ))?;
    let bind = || -> Result<()> {
        let _binding = history::external_resume_lock(&svc.state, profile, handle.acp_session_id())?;
        if svc.stopping.load(Ordering::Acquire) {
            return Err("daemon is stopping".into());
        }
        // Never change another session's permissions if the agent reused its ID.
        let bound: bool = history::connect(&svc.state)?.query_row(
            "SELECT EXISTS(SELECT 1 FROM sessions WHERE backend='acp'
             AND backend_profile=?1 AND acp_session_id=?2)",
            [profile, handle.acp_session_id()],
            |row| row.get(0),
        )?;
        if bound {
            return Err("ACP fork returned an already bound session ID".into());
        }
        // bind_acp_fork rejects changes to the source since prepare_fork.
        let mode = history::session_mode(&svc.state, view.id())?;
        let perms = history::session_permissions(&svc.state, view.id())?
            .unwrap_or_else(|| config.sandbox.permissions());
        let kind = crate::acp_client::AcpAgentKind::detect(handle.agent_name(), Some(profile));
        sync_acp_handle_permissions(svc, &handle, view.id(), kind, &perms, mode, true)
            .map_err(|err| format!("failed to apply ACP fork permissions: {err}"))?;
        view.history
            .bind_acp_fork(result, name, profile, handle.acp_session_id())
    };
    if let Err(err) = bind() {
        acp_runtime().block_on(handle.close());
        return Err(err);
    }
    let mut sessions = svc.acp_sessions.lock().unwrap_or_else(|e| e.into_inner());
    if svc.stopping.load(Ordering::Acquire) {
        drop(sessions);
        acp_runtime().block_on(handle.close());
    } else {
        sessions.insert(result.session_id.clone(), Arc::new(handle));
    }
    Ok(())
}

fn connect_existing_acp(
    svc: &Service,
    config: &Config,
    session_id: &str,
    workspace: &Path,
    profile: &str,
    acp_session_id: Option<&str>,
    cancel: Option<&Cancellation>,
) -> Result<Arc<crate::acp_client::AcpSessionHandle>> {
    let mut spec = config
        .agents
        .resolve_acp_launch(profile, workspace.to_path_buf())?;
    enrich_acp_launch_spec(svc, &mut spec, session_id, workspace);
    let resume = acp_session_id.map(str::to_owned);
    let handle = acp_runtime()
        .block_on(crate::acp_client::AcpSessionHandle::connect_with_services(
            spec,
            resume,
            cancel.cloned(),
            acp_permissions(svc, session_id, config),
        ))
        .map_err(|e| -> Box<dyn std::error::Error> { e.into() })?;
    if let Ok(usage) = history::usage_value(&svc.state, session_id)
        && let Some(cost) = usage["cost_usd"].as_f64()
    {
        handle.seed_cost_usd(cost);
    }
    if let Some((_, _, Some(replay_cost))) = handle.last_usage() {
        handle.seed_cost_usd(replay_cost);
    }
    let handle = Arc::new(handle);
    let kind = crate::acp_client::AcpAgentKind::detect(handle.agent_name(), Some(profile));
    let mode = history::session_mode(&svc.state, session_id).unwrap_or(Mode::Build);
    let perms = history::session_permissions(&svc.state, session_id)
        .ok()
        .flatten()
        .unwrap_or_else(|| config.sandbox.permissions());
    if let Err(err) =
        sync_acp_handle_permissions(svc, &handle, session_id, kind, &perms, mode, true)
    {
        acp_runtime().block_on(handle.close());
        return Err(
            format!("failed to restore permissions on reconnected ACP agent: {err}").into(),
        );
    }
    Ok(handle)
}

fn ensure_acp_handle(
    svc: &Service,
    config: &Config,
    session_id: &str,
    workspace: &Path,
    profile: &str,
    acp_session_id: Option<&str>,
    cancel: Option<&Cancellation>,
) -> Result<Arc<crate::acp_client::AcpSessionHandle>> {
    {
        let mut guard = svc.acp_sessions.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = guard.get(session_id) {
            if existing.is_alive() {
                return Ok(Arc::clone(existing));
            }
            guard.remove(session_id);
        }
    }
    let handle = connect_existing_acp(
        svc,
        config,
        session_id,
        workspace,
        profile,
        acp_session_id,
        cancel,
    )?;
    if let Err(err) = history::set_acp_session_id(&svc.state, session_id, handle.acp_session_id()) {
        acp_runtime().block_on(handle.close());
        return Err(err);
    }
    {
        let mut guard = svc.acp_sessions.lock().unwrap_or_else(|e| e.into_inner());
        if svc.stopping.load(Ordering::Acquire) {
            drop(guard);
            acp_runtime().block_on(handle.close());
            return Err("daemon is stopping".into());
        }
        guard.insert(session_id.to_owned(), Arc::clone(&handle));
    }
    Ok(handle)
}

fn evict_acp_handle(
    svc: &Service,
    session_id: &str,
    handle: &Arc<crate::acp_client::AcpSessionHandle>,
) {
    let mut guard = svc.acp_sessions.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(current) = guard.get(session_id)
        && Arc::ptr_eq(current, handle)
    {
        guard.remove(session_id);
    }
}

fn apply_acp_handle_mode(
    svc: &Service,
    config: &Config,
    handle: &Arc<crate::acp_client::AcpSessionHandle>,
    profile: &str,
    session_id: &str,
    kind: crate::acp_client::AcpAgentKind,
    mode: Mode,
) -> std::result::Result<(String, Option<String>), OpError> {
    let options = handle.config_options();
    let build_preset = history::session_permissions(&svc.state, session_id)
        .ok()
        .flatten()
        .and_then(|p| p.preset())
        .filter(|p| *p != "read-only")
        .or_else(|| {
            config
                .sandbox
                .permissions()
                .preset()
                .filter(|p| *p != "read-only")
        })
        .unwrap_or("full-access");
    let target_preset = match mode {
        Mode::Plan => "read-only",
        Mode::Build => build_preset,
    };
    let (opt_id, opt_category, value) =
        if let Some((cfg_id, val)) = kind.map_praxis_preset(target_preset, &options) {
            let category = options
                .iter()
                .find(|o| o.id == cfg_id)
                .and_then(|o| o.category.clone());
            (cfg_id, category, val)
        } else {
            let opt = options
                .iter()
                .find(|opt| {
                    opt.category.as_deref() == Some("mode") || opt.id.eq_ignore_ascii_case("mode")
                })
                .ok_or_else(|| {
                    OpError::new(
                        crate::rpc::types::RpcErrorCode::Invalid,
                        format!("ACP profile `{profile}` does not advertise a mode config option"),
                    )
                })?;
            let wanted = mode.as_str();
            let value = if opt.options.is_empty() {
                Some(wanted.to_owned())
            } else {
                opt.options
                    .iter()
                    .find(|c| {
                        c.value.eq_ignore_ascii_case(wanted) || c.name.eq_ignore_ascii_case(wanted)
                    })
                    .map(|c| c.value.clone())
            }
            .ok_or_else(|| {
                OpError::new(
                    crate::rpc::types::RpcErrorCode::Invalid,
                    format!("ACP profile `{profile}` does not support mode `{wanted}`"),
                )
            })?;
            (opt.id.clone(), opt.category.clone(), value)
        };
    let _ = acp_runtime()
        .block_on(handle.set_config_option(opt_id.clone(), value.clone()))
        .map_err(|e| OpError::new(crate::rpc::types::RpcErrorCode::Failed, e))?;
    for (comp_id, comp_val) in kind.companion_updates_on_option_change(
        &opt_id,
        opt_category.as_deref(),
        &value,
        &handle.config_options(),
    ) {
        if let Err(err) =
            acp_runtime().block_on(handle.set_config_option(comp_id.clone(), comp_val))
        {
            tracing::warn!(
                session_id = %session_id,
                profile = %profile,
                config_id = %comp_id,
                error = %err,
                "companion ACP config update failed"
            );
        }
    }
    let synced = kind
        .sync_praxis_preset_from_option(&opt_id, opt_category.as_deref(), &value)
        .or((mode == Mode::Plan).then_some("read-only"))
        .or((mode == Mode::Build).then_some(build_preset))
        .map(str::to_owned);
    Ok((value, synced))
}

#[allow(clippy::too_many_arguments)]
fn apply_acp_config_option(
    svc: &Service,
    config: &Config,
    session: &mut Session,
    handle: &Arc<crate::acp_client::AcpSessionHandle>,
    profile: &str,
    kind: crate::acp_client::AcpAgentKind,
    config_id: &str,
    value: &str,
) -> std::result::Result<String, OpError> {
    let options = handle.config_options();
    let resolve_choice = |opt: &crate::acp_client::AcpConfigOption,
                          wanted: &str|
     -> Option<String> {
        if opt.options.is_empty() {
            return Some(wanted.to_owned());
        }
        opt.options
            .iter()
            .find(|c| c.value.eq_ignore_ascii_case(wanted) || c.name.eq_ignore_ascii_case(wanted))
            .map(|c| c.value.clone())
    };
    if config_id == crate::acp_client::PRAXIS_PERMISSIONS_CONFIG_ID {
        let preset = crate::acp_client::AcpAgentKind::synthetic_value_to_praxis_preset(value)
            .ok_or_else(|| {
                OpError::new(
                    crate::rpc::types::RpcErrorCode::Invalid,
                    format!("unknown permission value `{value}`"),
                )
            })?;
        let perms = Permissions::parse(preset).map_err(OpError::classify)?;
        if let Some((cfg_id, val)) = kind.map_praxis_preset(preset, &options) {
            let _ = acp_runtime()
                .block_on(handle.set_config_option(cfg_id, val))
                .map_err(|e| OpError::new(crate::rpc::types::RpcErrorCode::Failed, e))?;
            persist_acp_config_if_changed(&svc.state, session, "control", handle);
        }
        let report = session
            .run_control(config, perms.clone().into())
            .map_err(OpError::classify)?;
        effective_acp_mode_for_permissions(svc, session, &perms);
        let _ = session.record_event_in(
            "control",
            "session_notice",
            &json!({"text": format!("ACP Permissions set to {value}"), "level": "info"}),
        );
        return Ok(report);
    }
    let opt = options
        .iter()
        .find(|opt| opt.id == config_id)
        .ok_or_else(|| {
            OpError::new(
                crate::rpc::types::RpcErrorCode::Invalid,
                format!("ACP profile `{profile}` does not advertise config option `{config_id}`"),
            )
        })?;
    let is_mode_opt =
        opt.category.as_deref() == Some("mode") || opt.id.eq_ignore_ascii_case("mode");
    if kind == crate::acp_client::AcpAgentKind::Agy
        && is_mode_opt
        && value == crate::acp_client::AGY_FULL_ACCESS_MODE_VALUE
    {
        if let Some(auto_val) = resolve_choice(opt, "auto") {
            let _ = acp_runtime()
                .block_on(handle.set_config_option(opt.id.clone(), auto_val))
                .map_err(|e| OpError::new(crate::rpc::types::RpcErrorCode::Failed, e))?;
            persist_acp_config_if_changed(&svc.state, session, "control", handle);
        }
        let perms = Permissions::parse("full-access").map_err(OpError::classify)?;
        let _ = session
            .run_control(config, perms.clone().into())
            .map_err(OpError::classify)?;
        effective_acp_mode_for_permissions(svc, session, &perms);
        let _ = session.record_event_in(
            "control",
            "session_notice",
            &json!({"text": "ACP Mode set to Skip Permissions", "level": "info"}),
        );
        return Ok("mode set to skip-permissions".to_owned());
    }
    let resolved = resolve_choice(opt, value).ok_or_else(|| {
        OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            format!("ACP profile `{profile}` does not support value `{value}` for `{config_id}`"),
        )
    })?;
    let _ = acp_runtime()
        .block_on(handle.set_config_option(opt.id.clone(), resolved.clone()))
        .map_err(|e| OpError::new(crate::rpc::types::RpcErrorCode::Failed, e))?;
    for (comp_id, comp_val) in kind.companion_updates_on_option_change(
        &opt.id,
        opt.category.as_deref(),
        &resolved,
        &handle.config_options(),
    ) {
        if let Err(err) =
            acp_runtime().block_on(handle.set_config_option(comp_id.clone(), comp_val))
        {
            tracing::warn!(
                session_id = %session.id(),
                profile = %profile,
                config_id = %comp_id,
                error = %err,
                "companion ACP config update failed"
            );
        }
    }
    persist_acp_config_if_changed(&svc.state, session, "control", handle);
    if let Some(synced) =
        kind.sync_praxis_preset_from_option(&opt.id, opt.category.as_deref(), &resolved)
        && let Ok(perms) = Permissions::parse(synced)
    {
        let _ = session.run_control(config, perms.clone().into());
        let mode = effective_acp_mode_for_permissions(svc, session, &perms);
        if is_mode_opt && perms.sandbox == SandboxMode::ReadOnly && mode != Mode::Plan {
            let _ = session.record_event_in(
                "control",
                "mode_changed",
                &json!({"mode": Mode::Plan.as_str()}),
            );
        }
    }
    let _ = session.record_event_in(
        "control",
        "session_notice",
        &json!({"text": format!("ACP {} set to {resolved}", opt.name), "level": "info"}),
    );
    Ok(format!("{} set to {resolved}", opt.id))
}

fn run_acp_control(
    svc: &Service,
    config: &Config,
    session: &mut Session,
    profile: &str,
    acp_session_id: Option<&str>,
    op: ControlOp,
) -> std::result::Result<String, OpError> {
    if matches!(
        &op,
        ControlOp::SetTodo(_)
            | ControlOp::SetGoal { .. }
            | ControlOp::ClearGoal {}
            | ControlOp::StartAuto { .. }
            | ControlOp::StopAuto {}
            | ControlOp::Fold { .. }
            | ControlOp::Unfold {}
            | ControlOp::Pin(_)
            | ControlOp::Unpin(_)
            | ControlOp::Reload {}
    ) {
        return session.run_control(config, op).map_err(OpError::classify);
    }
    let handle = ensure_acp_handle(
        svc,
        config,
        session.id(),
        session.workspace(),
        profile,
        acp_session_id,
        None,
    )
    .map_err(OpError::classify)?;
    let kind = crate::acp_client::AcpAgentKind::detect(handle.agent_name(), Some(profile));
    let options = handle.config_options();
    let resolve_choice = |opt: &crate::acp_client::AcpConfigOption,
                          wanted: &str|
     -> Option<String> {
        if opt.options.is_empty() {
            return Some(wanted.to_owned());
        }
        opt.options
            .iter()
            .find(|c| c.value.eq_ignore_ascii_case(wanted) || c.name.eq_ignore_ascii_case(wanted))
            .map(|c| c.value.clone())
    };
    match op {
        ControlOp::SetPermissions {
            sandbox,
            approval,
            network,
            gpu,
            writable_roots,
        } => {
            let perms = Permissions {
                sandbox,
                approval,
                network,
                gpu,
                writable_roots,
            };
            let mode = if perms.sandbox == SandboxMode::ReadOnly {
                history::session_mode(&svc.state, session.id()).unwrap_or(Mode::Build)
            } else {
                Mode::Build
            };
            let applied =
                sync_acp_handle_permissions(svc, &handle, session.id(), kind, &perms, mode, false)
                    .map_err(|e| OpError::new(crate::rpc::types::RpcErrorCode::Failed, e))?;
            let report = session
                .run_control(config, perms.clone().into())
                .map_err(OpError::classify)?;
            effective_acp_mode_for_permissions(svc, session, &perms);
            if let Some(val) = applied {
                persist_acp_config_if_changed(&svc.state, session, "control", &handle);
                return Ok(format!("{report} (ACP mode: {val})"));
            }
            Ok(report)
        }
        ControlOp::SetMode(mode) => {
            let (value, synced) =
                apply_acp_handle_mode(svc, config, &handle, profile, session.id(), kind, mode)?;
            persist_acp_config_if_changed(&svc.state, session, "control", &handle);
            if let Some(preset) = synced
                && let Ok(perms) = Permissions::parse(&preset)
            {
                let _ = session.run_control(config, perms.into());
            }
            let _ =
                session.record_event_in("control", "mode_changed", &json!({"mode": mode.as_str()}));
            Ok(format!("mode set to {value}"))
        }
        ControlOp::SetModel(model) => {
            let opt = acp_model_option(&options, "model", &["model"]).ok_or_else(|| {
                OpError::new(
                    crate::rpc::types::RpcErrorCode::Invalid,
                    format!("ACP profile `{profile}` does not advertise a model config option"),
                )
            })?;
            let value = resolve_choice(opt, &model).ok_or_else(|| {
                OpError::new(
                    crate::rpc::types::RpcErrorCode::Invalid,
                    format!("ACP profile `{profile}` does not support model `{model}`"),
                )
            })?;
            let _ = acp_runtime()
                .block_on(handle.set_config_option(opt.id.clone(), value.clone()))
                .map_err(|e| OpError::new(crate::rpc::types::RpcErrorCode::Failed, e))?;
            persist_acp_config_if_changed(&svc.state, session, "control", &handle);
            let _ = session.record_event_in(
                "control",
                "session_notice",
                &json!({"text": format!("ACP model set to {value}"), "level": "info"}),
            );
            Ok(format!("model set to {value}"))
        }
        ControlOp::SetFast(fast) => {
            let (opt, choice) = acp_fast_option(&options)
                .and_then(|opt| {
                    opt.options
                        .iter()
                        .find(|choice| match fast {
                            Some(_) => acp_fast_value(&choice.value) == fast,
                            None => choice.value.eq_ignore_ascii_case("default"),
                        })
                        .map(|choice| (opt, choice))
                })
                .ok_or_else(|| {
                    OpError::new(
                        crate::rpc::types::RpcErrorCode::Invalid,
                        format!("ACP {profile} 未声明对应的 Fast 选项"),
                    )
                })?;
            apply_acp_config_option(
                svc,
                config,
                session,
                &handle,
                profile,
                kind,
                &opt.id,
                &choice.value,
            )
        }
        ControlOp::SetEffort(effort) => {
            let opt = acp_model_option(&options, "thought_level", &["effort", "thought_level"])
                .ok_or_else(|| {
                    OpError::new(
                        crate::rpc::types::RpcErrorCode::Invalid,
                        format!(
                            "ACP profile `{profile}` does not advertise a thought_level/effort config option"
                        ),
                    )
                })?;
            let value = resolve_choice(opt, &effort).ok_or_else(|| {
                OpError::new(
                    crate::rpc::types::RpcErrorCode::Invalid,
                    format!("ACP profile `{profile}` does not support effort `{effort}`"),
                )
            })?;
            let _ = acp_runtime()
                .block_on(handle.set_config_option(opt.id.clone(), value.clone()))
                .map_err(|e| OpError::new(crate::rpc::types::RpcErrorCode::Failed, e))?;
            persist_acp_config_if_changed(&svc.state, session, "control", &handle);
            let _ = session.record_event_in(
                "control",
                "session_notice",
                &json!({"text": format!("ACP effort set to {value}"), "level": "info"}),
            );
            Ok(format!("effort set to {value}"))
        }
        ControlOp::SetAcpConfig { config_id, value } => apply_acp_config_option(
            svc, config, session, &handle, profile, kind, &config_id, &value,
        ),
        other => Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            format!("ACP sessions do not support control operation `{other:?}`"),
        )),
    }
}

fn acp_input(msg: &InboxMessage) -> Value {
    let mut inject_user = json!({
        "role": "user",
        "content": msg.text,
        "source_seq": msg.seq,
    });
    if !msg.images.is_empty() {
        inject_user["images"] = json!(msg.images);
    }
    if let Some(origin) = &msg.origin {
        inject_user["origin"] = origin.clone();
    }
    if let Some(id) = &msg.from {
        inject_user["from"] = json!(id);
        if let Some(name) = &msg.from_name {
            inject_user["from_name"] = json!(name);
        }
        inject_user["depth"] = json!(msg.depth);
    }
    inject_user
}

#[allow(clippy::too_many_arguments)]
fn drive_acp_turn(
    active: &mut Session,
    config: &Config,
    slot: &SessionSlot,
    svc: &Service,
    turn: &Arc<Turn>,
    op: TurnOp,
    images: &[crate::images::ImageRef],
    source_seq: Option<i64>,
    origin: Option<&Value>,
    from: Option<&str>,
    from_name: Option<&str>,
    question_id: Option<&str>,
    decider: &mut Decider<'_>,
    profile: Option<&str>,
    acp_session_id: Option<&str>,
) -> Result<String> {
    let profile = profile.ok_or("ACP session is missing backend_profile")?;
    let handle = ensure_acp_handle(
        svc,
        config,
        active.id(),
        active.workspace(),
        profile,
        acp_session_id,
        Some(&turn.cancellation),
    )?;
    persist_acp_config_if_changed(&svc.state, active, &turn.id, &handle);
    let policy = std::mem::take(&mut active.reuse_compact);
    let instructions = match &op {
        TurnOp::Compact { instructions } => instructions.clone(),
        _ => active.compact_instructions.take(),
    };
    let compact_only = matches!(op, TurnOp::Compact { .. });
    // A restored profile may identify itself as agy only during initialize.
    if !compact_only && turn.steerable.load(Ordering::Acquire) != handle.supports_steer() {
        let _entry = slot.entry.lock().unwrap();
        turn.steerable
            .store(handle.supports_steer(), Ordering::Release);
        turn.accepting_steer.store(
            handle.supports_steer() && !turn.cancellation.is_cancelled(),
            Ordering::Release,
        );
    }
    if compact_only || policy == crate::ops::ReuseCompact::Always {
        // Some agents publish the command set just after session/new or load.
        let started = Instant::now();
        let ms = handle.timeouts.acp_commands_ms;
        let commands = loop {
            turn.cancellation.check()?;
            if let Some(commands) = handle.commands() {
                break commands;
            }
            if !handle.is_alive() {
                return Err("ACP agent did not advertise commands for this session".into());
            }
            if ms != 0 && started.elapsed() >= Duration::from_millis(ms) {
                return Err(format!("ACP command discovery timed out after {ms} ms").into());
            }
            thread::sleep(Duration::from_millis(25));
        };
        let command = commands
            .iter()
            .find(|cmd| cmd.name.trim_start_matches('/') == "compact")
            .ok_or("ACP agent does not advertise /compact for this session")?;
        let mut prompt = String::from("/compact");
        if let Some(notes) = instructions
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if command.hint.is_none() {
                return Err("ACP /compact does not accept instructions".into());
            }
            prompt.push(' ');
            prompt.push_str(notes);
        }
        let report = drive_acp_prompt(
            active,
            config,
            slot,
            svc,
            turn,
            decider,
            profile,
            &handle,
            prompt,
            Vec::new(),
            true,
        )?;
        if compact_only {
            active.finish_compact(&turn.id, &report)?;
            return Ok(report);
        }
        turn.cancellation.check()?;
    }
    let TurnOp::Message(text) = op else {
        return Err(format!("ACP sessions do not support turn operation `{}`", op.kind()).into());
    };
    let pending_injects = active.take_pending_injects();
    let mut inject_texts = Vec::new();
    let mut all_images = Vec::new();
    for msg in pending_injects {
        all_images.extend_from_slice(&msg.images);
        let input = acp_input(&msg);
        active.record_event_in(&turn.id, "user_message", &input)?;
        if !msg.text.trim().is_empty() {
            inject_texts.push(crate::provider::prompt_text(&input));
        }
    }
    let mut user = json!({"role": "user", "content": text});
    if !images.is_empty() {
        user["images"] = json!(images);
    }
    if let Some(seq) = source_seq {
        user["source_seq"] = json!(seq);
    }
    if let Some(origin) = origin {
        user["origin"] = origin.clone();
    }
    if let Some(id) = from {
        user["from"] = json!(id);
        if let Some(name) = from_name {
            user["from_name"] = json!(name);
        }
        user["depth"] = json!(turn.depth);
        if let Some(qid) = question_id {
            user["kind"] = json!("question");
            user["question_id"] = json!(qid);
        }
    }
    active.record_event_in(&turn.id, "user_message", &user)?;
    all_images.extend_from_slice(images);
    let encoded_images = active.load_acp_images(&all_images)?;
    inject_texts.push(crate::provider::prompt_text(&user));
    let prompt_text = inject_texts.join("\n\n");
    let text = drive_acp_prompt(
        active,
        config,
        slot,
        svc,
        turn,
        decider,
        profile,
        &handle,
        prompt_text,
        encoded_images,
        false,
    )?;
    active.finish_acp_turn(&turn.id, &text)?;
    Ok(text)
}

#[allow(clippy::too_many_arguments)]
fn drive_acp_prompt(
    active: &mut Session,
    config: &Config,
    slot: &SessionSlot,
    svc: &Service,
    turn: &Arc<Turn>,
    decider: &mut Decider<'_>,
    profile: &str,
    handle: &Arc<crate::acp_client::AcpSessionHandle>,
    prompt_text: String,
    encoded_images: Vec<crate::acp_client::AcpImage>,
    compact: bool,
) -> Result<String> {
    use crate::acp_client::AcpStopReason;
    turn.cancellation.check()?;
    let mut compactions = HashMap::new();
    let (events_tx, mut events_rx) = tokio::sync::mpsc::unbounded_channel();
    let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel();
    let cancel_token = turn.cancellation.clone();
    let cancel_task = acp_runtime().spawn(async move {
        cancel_token.cancelled().await;
        let _ = cancel_tx.send(());
    });
    let (steer_tx, steer_rx) = tokio::sync::mpsc::unbounded_channel();
    let mut pending_steers = HashMap::new();
    let prompt_handle = {
        let handle = Arc::clone(handle);
        acp_runtime().spawn(async move {
            handle
                .prompt_with_steers(prompt_text, encoded_images, events_tx, cancel_rx, steer_rx)
                .await
        })
    };

    struct TrackedAcpTool {
        title: String,
        kind: String,
        raw_input: Option<Value>,
        raw_output: Option<Value>,
        output: Option<String>,
        diff: Option<String>,
        subagent: Option<crate::acp_client::AcpSubagentInfo>,
    }

    let agent_kind = crate::acp_client::AcpAgentKind::detect(handle.agent_name(), Some(profile));
    let mut full_text = String::new();
    let mut segment_text = String::new();
    let mut segment_reasoning = String::new();
    let mut started_tools: HashSet<String> = HashSet::new();
    let mut started_tool_order: Vec<String> = Vec::new();
    let mut finished_tools: HashSet<String> = HashSet::new();
    let mut tool_meta: HashMap<String, TrackedAcpTool> = HashMap::new();
    let mut latest_usage: Option<(u64, u64, Option<f64>)> = None;
    let mut disconnect_err: Option<String> = None;

    let emit_delta = |delta: Delta| {
        let mut guard = slot.entry.lock().unwrap();
        if let Some(active_turn) = guard.active.as_ref().filter(|t| t.id == turn.id) {
            active_turn.stream.lock().unwrap().delta(&delta);
        }
        if guard.subscribers.is_empty() {
            return;
        }
        let notif = match delta {
            Delta::Text(t) => SessionNotification::Delta {
                turn_id: Some(turn.id.clone()),
                delta: t.to_owned(),
            },
            Delta::Reasoning(t) => SessionNotification::ReasoningDelta {
                turn_id: Some(turn.id.clone()),
                delta: t.to_owned(),
            },
            Delta::ToolCall => SessionNotification::ToolCallStarted {
                turn_id: Some(turn.id.clone()),
            },
        };
        send_all(&mut guard, Frame::Session(Arc::new(notif)));
    };

    let idle_ms = if compact {
        handle.timeouts.acp_compact_ms
    } else {
        handle.timeouts.acp_idle_ms
    };
    loop {
        // Start a fresh idle interval after each event, excluding time spent awaiting a user decision.
        let next = acp_runtime().block_on(async {
            tokio::select! {
                event = events_rx.recv() => Ok(event),
                _ = turn.steer_ready.notified(), if !compact && handle.supports_steer() && turn.accepting_steer.load(Ordering::Acquire) => Ok(Some(AcpEvent::SteerReady)),
                _ = tokio::time::sleep(Duration::from_millis(idle_ms)), if idle_ms != 0 => Err(()),
            }
        });
        let ev = match next {
            Ok(Some(ev)) => ev,
            Ok(None) => break,
            Err(()) => {
                let operation = if compact { "compaction" } else { "prompt" };
                disconnect_err = Some(format!(
                    "ACP {operation} timed out after {idle_ms} ms without progress"
                ));
                handle.abort();
                break;
            }
        };
        use crate::acp_client::AcpEvent;
        let boundary = match &ev {
            AcpEvent::SteerResult(_, Ok(())) => true,
            AcpEvent::TextDelta(_) => !segment_reasoning.is_empty(),
            AcpEvent::ThoughtDelta(_) => !segment_text.is_empty(),
            AcpEvent::ToolCall(_) | AcpEvent::Plan(_) | AcpEvent::Media { .. } => true,
            _ => false,
        };
        if boundary {
            active.record_acp_model_output(&turn.id, &segment_text, &segment_reasoning)?;
            segment_text.clear();
            segment_reasoning.clear();
        }
        match ev {
            AcpEvent::Commands(commands) => {
                active.record_event_in(
                    &turn.id,
                    "acp_commands_updated",
                    &json!({"commands":commands}),
                )?;
            }
            AcpEvent::Compaction { id, status } => {
                active.record_event_in(
                    &turn.id,
                    "acp_compaction",
                    &json!({"id":id,"status":status}),
                )?;
                compactions.insert(id, status);
            }
            AcpEvent::Media { text, mime, data } => {
                let info = crate::runtime::store_artifact_bytes(
                    &mut active.history,
                    &data,
                    None,
                    Some(&mime),
                )?;
                let text = format!("{text} [artifact {}]", info.id);
                active.record_event_in(&turn.id,"model_output", &json!([{"type":"message","role":"assistant","content":[{"type":"output_text","text":text,"artifact_id":info.id,"mime_type":info.mime}]}]))?;
                full_text.push_str(&text);
            }
            AcpEvent::TextDelta(chunk) if compact => full_text.push_str(&chunk),
            AcpEvent::ThoughtDelta(_) if compact => (),
            crate::acp_client::AcpEvent::TextDelta(chunk) => {
                segment_text.push_str(&chunk);
                full_text.push_str(&chunk);
                emit_delta(Delta::Text(&chunk));
            }
            crate::acp_client::AcpEvent::ThoughtDelta(chunk) => {
                segment_reasoning.push_str(&chunk);
                emit_delta(Delta::Reasoning(&chunk));
            }
            crate::acp_client::AcpEvent::ToolCall(tool) => {
                let entry = tool_meta
                    .entry(tool.id.clone())
                    .or_insert_with(|| TrackedAcpTool {
                        title: tool.id.clone(),
                        kind: "acp".to_owned(),
                        raw_input: None,
                        raw_output: None,
                        output: None,
                        diff: None,
                        subagent: None,
                    });
                if let Some(title) = tool.title.as_deref().filter(|t| !t.is_empty()) {
                    entry.title = title.to_owned();
                }
                if let Some(kind) = tool.kind.as_deref().filter(|k| !k.is_empty()) {
                    entry.kind = kind.to_owned();
                }
                if tool.raw_input.is_some() {
                    entry.raw_input = tool.raw_input.clone();
                }
                if tool.raw_output.is_some() {
                    entry.raw_output = tool.raw_output.clone();
                }
                if let Some(out) = tool.output.as_deref().filter(|o| !o.is_empty()) {
                    entry.output = Some(out.to_owned());
                }
                if let Some(diff) = tool.diff.as_deref().filter(|d| !d.is_empty()) {
                    entry.diff = Some(diff.to_owned());
                }
                if let Some(sub) = crate::acp_client::extract_acp_subagent(
                    agent_kind,
                    &entry.title,
                    entry.raw_input.as_ref(),
                    entry.raw_output.as_ref(),
                    entry.output.as_deref(),
                ) {
                    entry.subagent = Some(sub);
                }
                let (display_tool, display_cmd) = match entry.subagent.as_ref() {
                    Some(sub) => ("subagent".to_owned(), sub.summary_command()),
                    None => (entry.kind.clone(), entry.title.clone()),
                };
                if started_tools.insert(tool.id.clone()) {
                    started_tool_order.push(tool.id.clone());
                    emit_delta(Delta::ToolCall);
                    let mut start_payload = json!({
                        "call_id": tool.id,
                        "execution_id": tool.id,
                        "tool": display_tool,
                        "python": false,
                        "command": display_cmd,
                        "acp": true,
                    });
                    if let Some(sub) = entry.subagent.as_ref() {
                        start_payload["subagent"] = json!(sub);
                    }
                    let _ = active.record_event_in(&turn.id, "execution_started", &start_payload);
                }
                let terminal = matches!(tool.status.as_deref(), Some("completed" | "failed"));
                if !terminal
                    && !finished_tools.contains(&tool.id)
                    && let Some(output) = tool.output.as_deref().filter(|s| !s.is_empty())
                {
                    // ACP content replaces the previous snapshot. Keep only its live tail.
                    let start = output.ceil_char_boundary(output.len().saturating_sub(8192));
                    let _ = active.record_event_in(
                        &turn.id,
                        "execution_progress",
                        &json!({"execution_id": tool.id, "output": &output[start..]}),
                    );
                }
                if terminal && finished_tools.insert(tool.id.clone()) {
                    let sub_failed = entry
                        .subagent
                        .as_ref()
                        .is_some_and(crate::acp_client::AcpSubagentInfo::any_child_failed);
                    let failed = tool.status.as_deref() == Some("failed") || sub_failed;
                    let output = entry
                        .output
                        .clone()
                        .or_else(|| entry.diff.clone())
                        .or_else(|| {
                            entry
                                .subagent
                                .as_ref()
                                .and_then(crate::acp_client::AcpSubagentInfo::format_output)
                        })
                        .or_else(|| {
                            entry
                                .raw_output
                                .as_ref()
                                .and_then(crate::acp_client::format_raw_input_preview)
                        })
                        .unwrap_or_default();
                    let mut payload = json!({
                        "call_id": tool.id,
                        "execution_id": tool.id,
                        "tool": display_tool,
                        "python": false,
                        "command": display_cmd,
                        "output": output,
                        "acp": true,
                    });
                    if let Some(sub) = entry.subagent.as_ref() {
                        payload["subagent"] = json!(sub);
                    }
                    if failed {
                        let err_msg = entry
                            .subagent
                            .as_ref()
                            .and_then(crate::acp_client::AcpSubagentInfo::first_failure_message)
                            .unwrap_or_else(|| {
                                if output.trim().is_empty() {
                                    "ACP tool call failed".to_owned()
                                } else {
                                    output.clone()
                                }
                            });
                        payload["error"] = json!(err_msg);
                    }
                    let _ = active.record_event_in(&turn.id, "execution_finished", &payload);
                }
            }
            crate::acp_client::AcpEvent::Plan(steps) => {
                let items: Vec<Value> = steps
                    .into_iter()
                    .enumerate()
                    .map(|(i, step)| {
                        let status = match step.status.as_str() {
                            "completed" | "done" => "done",
                            "in_progress" => "in_progress",
                            _ => "pending",
                        };
                        json!({
                            "id": (i + 1) as u32,
                            "text": step.content,
                            "status": status,
                        })
                    })
                    .collect();
                let _ = active.record_event_in(&turn.id, "todo_updated", &json!({"items": items}));
            }
            crate::acp_client::AcpEvent::Usage {
                used,
                size,
                cost_usd,
            } => {
                latest_usage = Some((used, size, cost_usd));
            }
            crate::acp_client::AcpEvent::ConfigOptions(opts) => {
                persist_acp_config_if_changed(&svc.state, active, &turn.id, handle);
                let summary: Vec<String> = opts
                    .iter()
                    .map(|o| format!("{}={}", o.id, o.current_value))
                    .collect();
                if !summary.is_empty() {
                    let _ = active.record_event_in(
                        &turn.id,
                        "session_notice",
                        &json!({
                            "text": format!("ACP config: {}", summary.join(", ")),
                            "level": "info",
                        }),
                    );
                }
            }
            crate::acp_client::AcpEvent::ModeChanged(mode_id) => {
                persist_acp_config_if_changed(&svc.state, active, &turn.id, handle);
                if !mode_id.trim().is_empty() {
                    let _ = active.record_event_in(
                        &turn.id,
                        "session_notice",
                        &json!({"text": format!("ACP mode: {mode_id}"), "level": "info"}),
                    );
                }
            }
            crate::acp_client::AcpEvent::Title(msg) => {
                if let Some(text) = crate::agent::subtitle(&msg) {
                    let _ =
                        active.record_event_in(&turn.id, "session_subtitle", &json!({"text":text}));
                }
            }
            crate::acp_client::AcpEvent::Permission(perm) => {
                let chooser = crate::acp_client::is_chooser_permission_request(&perm.options);
                let auto_approve = !chooser && {
                    let is_plan =
                        history::session_mode(&svc.state, active.id()).ok() == Some(Mode::Plan);
                    let session_override = history::session_permissions(&svc.state, active.id())
                        .ok()
                        .flatten();
                    let effective = Permissions::resolve(
                        is_plan,
                        session_override.as_ref(),
                        &config.sandbox.permissions(),
                    );
                    matches!(effective.preset(), Some("auto" | "full-access"))
                };
                let decision = if !handle.is_alive()
                    || turn.cancellation.is_cancelled()
                    || perm.options.is_empty()
                {
                    crate::acp_client::AcpPermissionReply::Cancelled
                } else if auto_approve {
                    tracing::debug!(
                        session_id = %active.id(),
                        tool_call_id = %perm.tool_call_id,
                        "auto-approved ACP permission request"
                    );
                    perm.options
                        .iter()
                        .find(|opt| opt.kind == "allow_once")
                        .or_else(|| perm.options.iter().find(|opt| opt.kind == "allow_always"))
                        .or_else(|| perm.options.iter().find(|opt| opt.allows))
                        .map(|opt| crate::acp_client::AcpPermissionReply::Selected(opt.id.clone()))
                        .unwrap_or(crate::acp_client::AcpPermissionReply::Cancelled)
                } else {
                    let gone = || !handle.is_alive();
                    let mut perm_decider = Decider {
                        svc,
                        slot,
                        turn: &turn.id,
                        cancellation: Some(active.cancellation().clone()),
                        gone: Some(&gone),
                        rule: decider.rule,
                    };
                    // Only the ordinary once-only pair maps exactly to yes/no.
                    let binary = perm.options.len() == 2
                        && perm.options.iter().any(|opt| opt.kind == "allow_once")
                        && perm.options.iter().any(|opt| opt.kind == "reject_once");
                    let labels = (!binary).then(|| {
                        perm.options
                            .iter()
                            .enumerate()
                            .map(|(i, option)| format!("{}. {}", i + 1, option.name))
                            .collect::<Vec<_>>()
                    });
                    let questions = labels.as_ref().map(|labels| {
                        json!([{
                            "question": perm.title,
                            "options": labels.iter().zip(&perm.options).map(|(label, opt)| json!({
                                "label": label, "acp_id": opt.id, "acp_kind": opt.kind,
                            })).collect::<Vec<_>>(),
                            "multi_select": false,
                        }])
                    });
                    let reply = perm_decider.ask(
                        if !binary {
                            "question"
                        } else {
                            "acp_permission"
                        },
                        perm.title,
                        perm.paths,
                        perm.diff.as_deref().unwrap_or(""),
                        questions,
                    );
                    match reply {
                        Ok(_) if turn.cancellation.is_cancelled() || !handle.is_alive() => {
                            crate::acp_client::AcpPermissionReply::Cancelled
                        }
                        Ok(ans) if !binary && ans.accepted => ans
                            .answers
                            .as_ref()
                            .and_then(|a| a[0]["choices"][0].as_str())
                            .and_then(|label| labels.as_ref()?.iter().position(|s| s == label))
                            .map(|i| {
                                crate::acp_client::AcpPermissionReply::Selected(
                                    perm.options[i].id.clone(),
                                )
                            })
                            .unwrap_or(crate::acp_client::AcpPermissionReply::Cancelled),
                        Ok(ans) if binary => perm
                            .options
                            .iter()
                            .find(|opt| opt.allows == ans.accepted)
                            .map(|opt| {
                                crate::acp_client::AcpPermissionReply::Selected(opt.id.clone())
                            })
                            .unwrap_or(crate::acp_client::AcpPermissionReply::Cancelled),
                        Ok(_) | Err(_) => crate::acp_client::AcpPermissionReply::Cancelled,
                    }
                };
                let _ = perm.respond.send(decision);
            }
            AcpEvent::SteerReady => {
                let messages = slot.entry.lock().unwrap().take_steers();
                for msg in messages {
                    if let Some(sender) = msg.from.as_deref().filter(|s| s.starts_with("remote:"))
                        && !history::delivery::claim_steer(
                            &active.history.db,
                            active.id(),
                            &turn.id,
                            msg.seq,
                            sender,
                        )?
                    {
                        continue;
                    }
                    let request = crate::acp_client::AcpSteer {
                        seq: msg.seq,
                        text: crate::provider::prompt_text(&acp_input(&msg)),
                        images: active.load_acp_images(&msg.images)?,
                    };
                    pending_steers.insert(msg.seq, msg);
                    if steer_tx.send(request).is_err() {
                        turn.accepting_steer.store(false, Ordering::Release);
                    }
                }
            }
            AcpEvent::SteerResult(seq, result) => {
                let msg = pending_steers.remove(&seq).expect("steer from this turn");
                match result {
                    Ok(()) => active.record_event_in(&turn.id, "user_message", &acp_input(&msg))?,
                    Err(error) => {
                        history::mark_retained(&svc.state, active.id(), seq)?;
                        slot.entry.lock().unwrap().delivering.remove(&seq);
                        active.record_event_in(
                            &turn.id,
                            "session_notice",
                            &json!({"level":"warn","text":format!("ACP steer #{seq}: {error}")}),
                        )?;
                    }
                }
            }
            crate::acp_client::AcpEvent::Disconnected(reason) => {
                evict_acp_handle(svc, active.id(), handle);
                disconnect_err = Some(reason);
            }
        }
    }

    if !compact {
        turn.accepting_steer.store(false, Ordering::Release);
        for seq in pending_steers.keys() {
            history::mark_retained(&svc.state, active.id(), *seq)?;
        }
    }
    cancel_task.abort();
    active.record_acp_model_output(&turn.id, &segment_text, &segment_reasoning)?;
    let result = acp_runtime()
        .block_on(prompt_handle)
        .map_err(|e| format!("ACP prompt task failed: {e}"))?;

    if !handle.is_alive() || disconnect_err.is_some() {
        evict_acp_handle(svc, active.id(), handle);
    }

    let finish_orphaned_tools = |active: &mut Session, error: &str| {
        for call_id in &started_tool_order {
            if finished_tools.contains(call_id) {
                continue;
            }
            let (kind, title, subagent) = match tool_meta.get(call_id) {
                Some(entry) => match entry.subagent.as_ref() {
                    Some(sub) => ("subagent".to_owned(), sub.summary_command(), Some(sub)),
                    None => (entry.kind.clone(), entry.title.clone(), None),
                },
                None => ("acp".to_owned(), call_id.clone(), None),
            };
            let mut payload = json!({
                "call_id": call_id,
                "execution_id": call_id,
                "tool": kind,
                "python": false,
                "command": title,
                "output": tool_meta.get(call_id).and_then(|tool| tool.output.as_deref()).unwrap_or_default(),
                "error": error,
                "unknown": true,
                "acp": true,
            });
            if let Some(sub) = subagent {
                payload["subagent"] = json!(sub);
            }
            let _ = active.record_event_in(&turn.id, "execution_finished", &payload);
        }
    };

    let record_usage =
        |active: &mut Session, prompt_usage: Option<crate::acp_client::AcpTurnUsage>| {
            if latest_usage.is_none() && prompt_usage.is_none() {
                return;
            }
            let input_tokens = prompt_usage.as_ref().and_then(|u| u.input_tokens);
            let output_tokens = prompt_usage.as_ref().and_then(|u| u.output_tokens);
            let mut payload = json!({
                "at": crate::schedule::now_millis(),
                "input_tokens": input_tokens,
                "output_tokens": output_tokens,
                "purpose": "turn",
            });
            if let Some((used, size, cost_usd)) = latest_usage {
                payload["context_used"] = json!(used);
                if size > 0 {
                    payload["context_window"] = json!(size);
                }
                if let Some(cost) = cost_usd.and_then(|c| handle.take_cost_delta(c))
                    && cost > 0.0
                {
                    payload["cost_usd"] = json!(cost);
                }
            }
            if let Some(cached) = prompt_usage.and_then(|u| u.cached_read_tokens) {
                payload["cached_input_tokens"] = json!(cached);
            }
            if let Some(model) = handle.current_model() {
                payload["model"] = json!(model);
            }
            let _ = active.record_event_in(&turn.id, "model_usage", &payload);
        };

    match result {
        Ok((_, prompt_usage)) if turn.cancellation.is_cancelled() => {
            finish_orphaned_tools(active, "cancelled");
            record_usage(active, prompt_usage);
            Err("turn cancelled".into())
        }
        Ok((reason, prompt_usage)) => {
            record_usage(active, prompt_usage);
            let failure = match reason {
                AcpStopReason::EndTurn => None,
                AcpStopReason::MaxTokens => Some("ACP max_tokens: output truncated"),
                AcpStopReason::MaxTurnRequests => {
                    Some("ACP max_turn_requests: request limit reached")
                }
                AcpStopReason::Refusal => Some("ACP refusal: agent refused the request"),
                AcpStopReason::Unknown => Some("ACP unknown stop reason"),
                AcpStopReason::Cancelled => Some("ACP agent cancelled the prompt unexpectedly"),
            };
            if let Some(error) = failure {
                finish_orphaned_tools(active, error);
                return Err(error.into());
            }
            finish_orphaned_tools(
                active,
                "ACP turn ended without a tool result; outcome unknown",
            );
            if compact {
                if let Some(status) = compactions.values().find(|s| *s != "completed") {
                    return Err(format!("ACP compaction did not complete: {status}").into());
                }
                if full_text.trim().is_empty() {
                    full_text = if compactions.is_empty() {
                        "ACP /compact returned without a compaction status"
                    } else {
                        "ACP compaction completed"
                    }
                    .to_owned();
                }
            }
            Ok(full_text)
        }
        Err(err) if turn.cancellation.is_cancelled() => {
            finish_orphaned_tools(active, "cancelled");
            record_usage(active, None);
            active.record_event_in(
                &turn.id,
                "session_notice",
                &json!({"level":"warn","text":err}),
            )?;
            Err("turn cancelled".into())
        }
        Err(err) => {
            let msg = disconnect_err.unwrap_or(err);
            finish_orphaned_tools(active, &msg);
            record_usage(active, None);
            evict_acp_handle(svc, active.id(), handle);
            Err(msg.into())
        }
    }
}

fn remove_owned_socket(path: &Path, bound_id: Option<(u64, u64)>) {
    use std::os::unix::fs::MetadataExt;
    if let Some(expected) = bound_id
        && let Ok(meta) = fs::symlink_metadata(path)
        && (meta.dev(), meta.ino()) == expected
    {
        let _ = fs::remove_file(path);
    }
}

/// Accept connections until the service is asked to stop.
fn listen(
    listener: &UnixListener,
    svc: &Service,
    rpc_ctx: &crate::rpc::server::RpcContext,
    rpc_rt: &tokio::runtime::Handle,
) -> Result<()> {
    for stream in listener.incoming() {
        if svc.stopping.load(Ordering::Acquire) {
            break;
        }
        let stream = stream?;
        let rpc_ctx = rpc_ctx.clone();
        rpc_rt.spawn(async move {
            if let Err(error) = crate::rpc::server::serve_unix(stream, rpc_ctx).await {
                tracing::warn!(error = %error, "rpc connection failed");
            }
        });
    }
    Ok(())
}

/// End the service: the connection that wakes the accept loop is dropped there.
fn halt(svc: &Service) {
    if !svc.stopping.swap(true, Ordering::AcqRel) {
        tracing::info!("daemon stopping");
    }
    svc.wake_scheduler();
    wake_accept(svc);
}

pub(crate) fn wake_accept(svc: &Service) {
    // SAFETY: the fd belongs to the listener that `svc` keeps alive.
    unsafe {
        libc::shutdown(
            std::os::fd::AsRawFd::as_raw_fd(&*svc.listener),
            libc::SHUT_RDWR,
        )
    };
    // On macOS/BSD, shutdown() on a listening Unix domain socket does not wake
    // accept(), so connect once to unblock listener.incoming().
    let _ = UnixStream::connect(socket_path(&svc.state));
}

/// Start the configured bridges and watch them from a thread of their own.
/// Bridges that exit unexpectedly are restarted with exponential backoff while
/// the daemon is running. When the service stops they are asked to end and, if
/// five seconds later some are still there, killed.
fn supervise(
    config: &[Bridge],
    relay_configs: std::collections::BTreeMap<String, PathBuf>,
    state: &Path,
    stopping: Arc<AtomicBool>,
    bridge_states: Arc<Mutex<Vec<BridgeRuntime>>>,
) -> Option<thread::JoinHandle<()>> {
    use crate::rpc::types::BridgeState;
    if config.is_empty() {
        *bridge_states.lock().unwrap() = Vec::new();
        return None;
    }
    struct SupervisedBridge {
        idx: usize,
        config: Bridge,
        log_path: PathBuf,
        child: Option<Child>,
        started: Option<Instant>,
        next_restart: Option<Instant>,
        backoff: Duration,
    }
    const INITIAL_BACKOFF: Duration = Duration::from_secs(2);
    fn spawn_bridge(bridge: &Bridge, log_path: &Path) -> io::Result<Child> {
        crate::logging::rotate_bridge_log(log_path);
        let mut opts = fs::OpenOptions::new();
        opts.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        opts.open(log_path).and_then(|log| {
            #[cfg(unix)]
            fs::set_permissions(log_path, fs::Permissions::from_mode(0o600))?;
            let mut command = if bridge.login_shell.unwrap_or(true) {
                let shell = std::env::var_os("SHELL")
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "/bin/sh".into());
                let mut login = ProcessCommand::new(&shell);
                // Pass argv unchanged. exec keeps the supervised PID and signal handling.
                if Path::new(&shell).ends_with("fish") {
                    login.args(["-l", "-c", "exec $argv"]);
                } else {
                    login.args(["-l", "-c", r#"exec "$@""#, "praxis-bridge"]);
                }
                login.arg(&bridge.command);
                login
            } else {
                ProcessCommand::new(&bridge.command)
            };
            command.stdin(Stdio::null());
            // macOS has no PDEATHSIG. Keep the write end in Child.stdin.
            // The monitor inherits only the read end. exec preserves the
            // supervised PID and the bridge itself still sees /dev/null.
            #[cfg(target_os = "macos")]
            let mut command = {
                let mut wrapper = ProcessCommand::new("/bin/sh");
                wrapper
                    .args([
                        "-c",
                        r#"
                        bridge=$$
                        (read -r _; kill -TERM "$bridge" 2>/dev/null) <&0 &
                        exec "$@" </dev/null
                    "#,
                        "praxis-bridge-watch",
                    ])
                    .arg(command.get_program())
                    .args(command.get_args());
                wrapper.stdin(Stdio::piped());
                wrapper
            };
            if bridge.clear_env {
                command.env_clear();
                for key in ["PATH", "HOME", "TMPDIR", "SSL_CERT_FILE", "SSL_CERT_DIR"] {
                    if let Some(value) = std::env::var_os(key) {
                        command.env(key, value);
                    }
                }
            }
            command
                .envs(&bridge.env)
                .args(&bridge.args)
                .stdout(Stdio::from(log.try_clone()?))
                .stderr(Stdio::from(log));
            // `serve()` runs `supervise` on the daemon's long-lived main thread,
            // so `PR_SET_PDEATHSIG` tracks the daemon's lifetime across SIGKILL.
            crate::cancel::set_pdeathsig(&mut command);
            command.spawn()
        })
    }

    let mut states = Vec::with_capacity(config.len());
    let mut supervised = Vec::with_capacity(config.len());
    for bridge in config {
        let log_path = state.join(format!("bridge-{}.log", bridge.name));
        let idx = states.len();
        match spawn_bridge(bridge, &log_path) {
            Ok(child) => {
                let pid = child.id();
                states.push(BridgeRuntime {
                    name: bridge.name.clone(),
                    command: bridge.command.clone(),
                    state: BridgeState::Running,
                    pid: Some(pid),
                    started_at: Some(crate::schedule::now_millis()),
                    exited_at: None,
                    detail: None,
                    log_path: log_path.clone(),
                });
                supervised.push(SupervisedBridge {
                    idx,
                    config: bridge.clone(),
                    log_path,
                    child: Some(child),
                    started: Some(Instant::now()),
                    next_restart: None,
                    backoff: INITIAL_BACKOFF,
                });
            }
            Err(error) => {
                tracing::warn!(
                    bridge = %bridge.name,
                    error = %error,
                    "bridge failed to start"
                );
                states.push(BridgeRuntime {
                    name: bridge.name.clone(),
                    command: bridge.command.clone(),
                    state: BridgeState::Failed,
                    pid: None,
                    started_at: None,
                    exited_at: Some(crate::schedule::now_millis()),
                    detail: Some(error.to_string()),
                    log_path: log_path.clone(),
                });
                supervised.push(SupervisedBridge {
                    idx,
                    config: bridge.clone(),
                    log_path,
                    child: None,
                    started: None,
                    next_restart: Some(Instant::now() + INITIAL_BACKOFF),
                    backoff: INITIAL_BACKOFF,
                });
            }
        }
    }
    *bridge_states.lock().unwrap() = states;
    Some(thread::spawn(move || {
        const MAX_BACKOFF: Duration = Duration::from_secs(60);
        const HEALTHY_WINDOW: Duration = Duration::from_secs(30);
        let mut deadline = None;
        let mut signaled_stop = false;
        loop {
            let stop_now = stopping.load(Ordering::Acquire);
            for slot in &mut supervised {
                if let Some(child) = &mut slot.child {
                    if let Ok(Some(status)) = child.try_wait() {
                        slot.child = None;
                        let ran_long = slot
                            .started
                            .take()
                            .is_some_and(|t| t.elapsed() >= HEALTHY_WINDOW);
                        if ran_long {
                            slot.backoff = INITIAL_BACKOFF;
                        }
                        tracing::warn!(
                            bridge = %slot.config.name,
                            status = %status,
                            "bridge exited"
                        );
                        let mut guard = bridge_states.lock().unwrap();
                        if let Some(entry) = guard.get_mut(slot.idx) {
                            entry.state = BridgeState::Exited;
                            entry.pid = None;
                            entry.exited_at = Some(crate::schedule::now_millis());
                            entry.detail = Some(status.to_string());
                        }
                        if !stop_now {
                            slot.next_restart = Some(Instant::now() + slot.backoff);
                            slot.backoff = (slot.backoff * 2).min(MAX_BACKOFF);
                        }
                    }
                } else if !stop_now && slot.next_restart.is_some_and(|at| Instant::now() >= at) {
                    // Disable can also happen while the connector is in backoff.
                    if relay_configs
                        .get(&slot.config.name)
                        .is_some_and(|path| !path.exists())
                    {
                        slot.next_restart = None;
                        continue;
                    }
                    match spawn_bridge(&slot.config, &slot.log_path) {
                        Ok(child) => {
                            let pid = child.id();
                            tracing::info!(
                                bridge = %slot.config.name,
                                pid,
                                "bridge restarted"
                            );
                            slot.child = Some(child);
                            slot.started = Some(Instant::now());
                            slot.next_restart = None;
                            let mut guard = bridge_states.lock().unwrap();
                            if let Some(entry) = guard.get_mut(slot.idx) {
                                entry.state = BridgeState::Running;
                                entry.pid = Some(pid);
                                entry.started_at = Some(crate::schedule::now_millis());
                                entry.exited_at = None;
                                entry.detail = None;
                            }
                        }
                        Err(error) => {
                            tracing::warn!(
                                bridge = %slot.config.name,
                                error = %error,
                                "bridge restart failed"
                            );
                            let mut guard = bridge_states.lock().unwrap();
                            if let Some(entry) = guard.get_mut(slot.idx) {
                                entry.state = BridgeState::Failed;
                                entry.pid = None;
                                entry.exited_at = Some(crate::schedule::now_millis());
                                entry.detail = Some(error.to_string());
                            }
                            slot.next_restart = Some(Instant::now() + slot.backoff);
                            slot.backoff = (slot.backoff * 2).min(MAX_BACKOFF);
                        }
                    }
                }
            }
            let live_count = supervised.iter().filter(|s| s.child.is_some()).count();
            if stop_now {
                if live_count == 0 {
                    break;
                }
                if !signaled_stop {
                    signaled_stop = true;
                    for slot in &supervised {
                        if let Some(child) = &slot.child {
                            // The child is unreaped, so its id is still its own.
                            unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
                        }
                    }
                    deadline = Some(Instant::now() + Duration::from_secs(5));
                } else if deadline.is_some_and(|end| Instant::now() >= end) {
                    for slot in &mut supervised {
                        if let Some(child) = &mut slot.child {
                            let _ = child.kill();
                        }
                    }
                }
            }
            thread::sleep(Duration::from_millis(100));
        }
    }))
}

/// Free the path for a new listener. A stale socket is removed, an idle daemon
/// from an older build is stopped cleanly before taking over, and a running
/// daemon of the same build (or any non-socket file) is refused untouched.
fn prepare_socket(
    state: &Path,
    path: &Path,
) -> Result<Option<crate::rpc::types::InitializeResult>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    if !meta.file_type().is_socket() {
        return Err(format!("{} exists and is not a socket", path.display()).into());
    }
    match UnixStream::connect(path) {
        Ok(probe) => {
            drop(probe);
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            let replaced = rt.block_on(crate::rpc::client::stop_outdated_local(state))?;
            clear(path)?;
            Ok(replaced)
        }
        Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => {
            fs::remove_file(path)?;
            Ok(None)
        }
        Err(e) => Err(e.into()),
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

/// The projects a remote may reach: every project trusted on this machine
/// whose directory still exists. A trust file that cannot be read admits none.
pub(crate) fn admitted(svc: &Service) -> Vec<String> {
    let Ok(policy) = ProjectTrust::policy(&svc.state) else {
        return Vec::new();
    };
    let known = if policy.trust_all {
        let mut roots = history::project_roots(&svc.state).unwrap_or_default();
        // A bridge may create the first global bot before a session registers this directory.
        let shared = svc.state.join("bots/shared");
        if let Ok(path) = shared.canonicalize()
            && let Ok(root) = crate::config::project_root(&path)
        {
            roots.push(root);
        }
        roots.extend(
            read_custom_workspaces(&svc.state)
                .into_iter()
                .filter_map(|raw| {
                    let path = PathBuf::from(raw);
                    let canon = path.canonicalize().ok()?;
                    (canon == path)
                        .then(|| crate::config::project_root(&canon).ok())
                        .flatten()
                }),
        );
        roots
    } else {
        Vec::new()
    };
    policy
        .admitted(known)
        .into_iter()
        .filter(|root| root.is_dir())
        .map(|root| root.to_string_lossy().into_owned())
        .collect()
}

static CUSTOM_WORKSPACES_LOCK: Mutex<()> = Mutex::new(());

fn custom_workspaces_path(state_dir: &Path) -> PathBuf {
    state_dir.join("custom_workspaces.json")
}

fn read_custom_workspaces(state_dir: &Path) -> Vec<String> {
    let Ok(bytes) = fs::read(custom_workspaces_path(state_dir)) else {
        return Vec::new();
    };
    serde_json::from_slice(&bytes).unwrap_or_default()
}

/// Persists an explicitly added subdirectory workspace so `workspace/list`
/// retains it after switching away while trust continues to live on its root.
pub(crate) fn record_custom_workspace(state_dir: &Path, workspace: &Path) -> Result<()> {
    let entry = workspace.to_string_lossy().into_owned();
    let _guard = CUSTOM_WORKSPACES_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let path = custom_workspaces_path(state_dir);
    let mut entries: Vec<String> = match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(e.into()),
    };
    if !entries.iter().any(|existing| existing == &entry) {
        entries.push(entry);
        let bytes = serde_json::to_vec_pretty(&entries)?;
        crate::config::write_atomic(&path, &bytes)?;
    }
    Ok(())
}

/// Workspaces exposed by `workspace/list`: trusted project roots plus any
/// explicitly recorded subdirectories that still exist and belong to a
/// currently admitted project root.
pub(crate) fn workspaces(svc: &Service) -> Vec<String> {
    // Trust makes a bot reachable by bridges, not a target for new project chats.
    let bots = svc.state.join("bots");
    let mut out = admitted(svc);
    out.retain(|root| !Path::new(root).starts_with(&bots));
    let admitted_roots: HashSet<PathBuf> = out.iter().map(PathBuf::from).collect();
    let mut seen: HashSet<String> = out.iter().cloned().collect();
    for raw in read_custom_workspaces(&svc.state) {
        let path = Path::new(&raw);
        if !path.is_dir() {
            continue;
        }
        let Ok(canon) = path.canonicalize() else {
            continue;
        };
        let Ok(root) = crate::config::project_root(&canon) else {
            continue;
        };
        if !admitted_roots.contains(&root) && !admitted_roots.contains(&canon) {
            continue;
        }
        let entry = canon.to_string_lossy().into_owned();
        if seen.insert(entry.clone()) {
            out.push(entry);
        }
    }
    out
}

/// The status `daemon/status` reports. `projects` limits the sessions, counts
/// and usage to a remote origin's admitted projects.
pub(crate) fn status(
    svc: &Service,
    build_match: bool,
    projects: Option<&[String]>,
) -> Result<crate::rpc::types::DaemonStatusResult> {
    use crate::rpc::types::{ActiveSessionInfo, DaemonCounts, DaemonStatusResult};
    let in_scope =
        |project: &str| projects.is_none_or(|admitted| admitted.iter().any(|p| p == project));
    let slots: Vec<SessionSlot> = svc.registry.lock().unwrap().values().cloned().collect();
    let mut counts = DaemonCounts {
        trusted_projects: projects.map_or_else(|| admitted(svc).len(), <[String]>::len),
        schedules_pending: history::schedules_pending(&svc.state, projects)?,
        ..Default::default()
    };
    let mut workspaces = HashSet::new();
    let mut sessions = Vec::new();
    let mut active_busy = Duration::ZERO;
    for slot in slots.iter() {
        let entry = slot.entry.lock().unwrap();
        if let Some(turn) = &entry.active {
            active_busy = active_busy.saturating_add(turn.started.elapsed());
        }
        if !in_scope(&slot.project) {
            continue;
        }
        counts.sessions_loaded += 1;
        workspaces.insert(slot.workspace.clone());
        let busy = entry.working || entry.undoing;
        let subscribers = entry.subscriber_count();
        counts.sessions_running += usize::from(busy);
        counts.sessions_waiting += usize::from(!entry.decisions.is_empty());
        counts.subscribers += subscribers;
        let turn_id = entry.active.as_ref().map(|turn| turn.id.clone());
        drop(entry);
        if history::auto_state_at(&svc.state, &slot.id)?.is_some() {
            counts.sessions_auto += 1;
        }
        if busy || subscribers > 0 {
            let (parent, name) = history::identity(&svc.state, &slot.id)?.unwrap_or((None, None));
            sessions.push(ActiveSessionInfo {
                session_id: slot.id.clone(),
                busy,
                turn_id,
                subscribers,
                parent,
                name,
            });
        }
    }
    counts.workspaces = workspaces.len();
    let uptime = svc.started.elapsed();
    let last = LAST_ACTIVITY.load(Ordering::Relaxed);
    let now = crate::schedule::now_millis();
    let bridges = svc
        .bridges
        .lock()
        .unwrap()
        .iter()
        .map(|b| crate::rpc::types::BridgeStatusInfo {
            name: b.name.clone(),
            command: b.command.clone(),
            state: b.state,
            pid: b.pid,
            started_at: b.started_at,
            exited_at: b.exited_at,
            detail: b.detail.clone(),
            log_path: b.log_path.display().to_string(),
            log_bytes: fs::metadata(&b.log_path).map(|m| m.len()).unwrap_or(0),
        })
        .collect();
    let logs = daemon_log_stats(&svc.state);
    let system = system_stats(&svc.state);
    let runtime = runtime_stats(svc, projects.is_some());
    Ok(DaemonStatusResult {
        pid: std::process::id(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        build: crate::rpc::build_id().to_owned(),
        build_match,
        started_at: svc.started_at,
        uptime_ms: uptime.as_millis() as u64,
        busy_ms: BUSY_MS.load(Ordering::Relaxed) + active_busy.as_millis() as u64,
        last_activity_at: (last > 0).then_some(last),
        process: process_stats(uptime)?,
        counts,
        usage: history::usage_windows(&svc.state, projects, now)?,
        sessions,
        bridges,
        logs,
        system,
        runtime,
    })
}

fn system_stats(state: &Path) -> crate::rpc::types::DaemonSystemStats {
    use sysinfo::{CpuRefreshKind, LoadAvg, System};
    let mut stats = crate::rpc::types::DaemonSystemStats {
        hostname: System::host_name().ok().filter(|s| !s.is_empty()),
        os_name: System::name().ok().filter(|s| !s.is_empty()),
        os_version: System::os_version().ok().filter(|s| !s.is_empty()),
        kernel_version: System::kernel_version().ok().filter(|s| !s.is_empty()),
        arch: System::cpu_arch(),
        physical_cores: System::physical_core_count().ok(),
        host_uptime_secs: System::uptime().unwrap_or(0),
        ..Default::default()
    };
    if let Ok(LoadAvg { one, five, fifteen }) = System::load_average() {
        stats.load_avg_1m = one;
        stats.load_avg_5m = five;
        stats.load_avg_15m = fifteen;
    }
    if let Ok(mut system) = System::new() {
        system.refresh_memory();
        system.refresh_cpu_list(CpuRefreshKind::nothing());
        let cpus = system.cpus();
        stats.logical_cores = cpus.len();
        stats.cpu_brand = cpus
            .first()
            .map(|c| c.brand().trim())
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        stats.memory_total_bytes = system.total_memory();
        stats.memory_used_bytes = system.used_memory();
        stats.memory_available_bytes = system.available_memory();
        stats.swap_total_bytes = system.total_swap();
        stats.swap_used_bytes = system.used_swap();
    }
    if stats.logical_cores == 0 {
        stats.logical_cores =
            std::thread::available_parallelism().map_or(0, std::num::NonZeroUsize::get);
    }
    let (disk_total, disk_avail) = state_disk_stats(state);
    stats.disk_state_total_bytes = disk_total;
    stats.disk_state_available_bytes = disk_avail;
    stats
}

fn state_disk_stats(state: &Path) -> (Option<u64>, Option<u64>) {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let Ok(c_path) = std::ffi::CString::new(state.as_os_str().as_bytes()) else {
            return (None, None);
        };
        let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) } != 0 {
            return (None, None);
        }
        #[allow(clippy::useless_conversion)]
        let block_size = u64::from(stat.f_frsize);
        #[allow(clippy::useless_conversion)]
        let total = u64::from(stat.f_blocks).saturating_mul(block_size);
        #[allow(clippy::useless_conversion)]
        let available = u64::from(stat.f_bavail).saturating_mul(block_size);
        (Some(total), Some(available))
    }
    #[cfg(not(unix))]
    {
        let _ = state;
        (None, None)
    }
}

fn count_open_fds() -> Option<usize> {
    #[cfg(target_os = "linux")]
    let dir = Path::new("/proc/self/fd");
    #[cfg(target_os = "macos")]
    let dir = Path::new("/dev/fd");
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    return None;
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        fs::read_dir(dir)
            .ok()
            .map(|entries| entries.count().saturating_sub(1))
    }
}

fn runtime_stats(svc: &Service, remote: bool) -> crate::rpc::types::DaemonRuntimeStats {
    let db_bytes = ["history.db", "history.db-wal", "history.db-shm"]
        .into_iter()
        .map(|name| fs::metadata(svc.state.join(name)).map_or(0, |m| m.len()))
        .sum();
    let terminals = svc.pty.list(None);
    let terminals_total = terminals.len();
    let terminals_active = terminals.iter().filter(|t| t.alive).count();
    let ports_active = svc.ports.list(None).len();
    let acp_sessions_active = svc
        .acp_sessions
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .len();
    let watchers_active = svc.watchers.lock().unwrap_or_else(|e| e.into_inner()).len();
    let worktrees_count = fs::read_dir(svc.state.join("worktrees"))
        .ok()
        .map_or(0, |entries| {
            entries
                .filter_map(std::result::Result::ok)
                .filter(|entry| entry.file_type().is_ok_and(|ft| ft.is_dir()))
                .count()
        });
    let agents = svc.agents();
    crate::rpc::types::DaemonRuntimeStats {
        state_dir: if remote {
            String::new()
        } else {
            svc.state.display().to_string()
        },
        db_bytes,
        open_fds: count_open_fds(),
        terminals_active,
        terminals_total,
        ports_active,
        acp_sessions_active,
        watchers_active,
        worktrees_count,
        max_running_agents: agents.max_running,
        max_wake_depth: agents.max_wake_depth,
        max_unattended_wakes: agents.max_unattended_wakes,
    }
}

fn daemon_log_stats(state: &Path) -> crate::rpc::types::DaemonLogStats {
    let active = crate::logging::active_config();
    let default_cfg = crate::config::Log::default();
    let base_file = active
        .and_then(|c| c.file.clone())
        .unwrap_or_else(|| crate::logging::default_log_file(state));
    let rotation = active.map_or(default_cfg.rotation, |c| c.rotation);
    let max_files = active.map_or(default_cfg.max_files, |c| c.max_files);
    let file_level = active.map_or(default_cfg.file_level, |c| c.file_level.clone());
    let stderr_level = active.map_or_else(|| "warn".into(), |c| c.stderr_level.clone());
    let stdout_level = active.map_or(default_cfg.stdout_level, |c| c.stdout_level.clone());

    let entries = crate::logging::list_log_files(&base_file, rotation);
    let files = entries.len();
    let total_bytes: u64 = entries.iter().map(|e| e.bytes).sum();
    let latest_file = entries.last().map(|e| e.path.display().to_string());
    let latest_bytes = entries.last().map_or(0, |e| e.bytes);
    let daemon_stderr_bytes = fs::metadata(state.join("daemon.stderr"))
        .map(|m| m.len())
        .unwrap_or(0);
    let [error, warn, info, debug, trace] = crate::logging::level_counts();
    crate::rpc::types::DaemonLogStats {
        file: base_file.display().to_string(),
        file_level,
        stderr_level,
        stdout_level,
        rotation: rotation.as_str().to_owned(),
        max_files,
        files,
        total_bytes,
        latest_file,
        latest_bytes,
        daemon_stderr_bytes,
        counts: crate::rpc::types::LogLevelCounts {
            error,
            warn,
            info,
            debug,
            trace,
        },
    }
}

/// Memory and CPU time of this process and of every process below it.
fn process_stats(uptime: Duration) -> Result<crate::rpc::types::DaemonProcess> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
    let mut system = System::new()?;
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing()
            .with_memory()
            .with_cpu()
            .without_tasks(),
    );
    let me = Pid::from_u32(std::process::id());
    let mut owned = HashSet::from([me]);
    // A process table is unordered, so repeat until no new child shows up.
    loop {
        let before = owned.len();
        for (pid, process) in system.processes() {
            if process
                .parent()
                .is_some_and(|parent| owned.contains(&parent))
            {
                owned.insert(*pid);
            }
        }
        if owned.len() == before {
            break;
        }
    }
    let mut result = crate::rpc::types::DaemonProcess::default();
    for pid in &owned {
        let Some(process) = system.process(*pid) else {
            continue;
        };
        if *pid == me {
            result.resident_bytes = process.memory();
            result.virtual_bytes = process.virtual_memory();
            result.cpu_time_ms = process.accumulated_cpu_time();
        } else {
            result.children.count += 1;
            result.children.resident_bytes += process.memory();
            result.children.virtual_bytes += process.virtual_memory();
            result.children.cpu_time_ms += process.accumulated_cpu_time();
        }
    }
    result.cpu_percent = result.cpu_time_ms as f64 * 100.0 / (uptime.as_millis().max(1) as f64);
    Ok(result)
}

#[derive(Debug)]
pub(crate) struct OpError {
    pub(crate) code: crate::rpc::types::RpcErrorCode,
    pub(crate) message: String,
}

impl OpError {
    pub(crate) fn new(code: crate::rpc::types::RpcErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub(crate) fn classify(error: impl std::fmt::Display) -> Self {
        use crate::rpc::types::RpcErrorCode;
        let message = error.to_string();
        let code = if message == "unknown task"
            || message.contains("unknown session")
            || message.contains("unknown watch")
            || message.contains("no pending message")
            || message.contains("no assistant reply")
        {
            RpcErrorCode::NotFound
        } else if message.starts_with("max_running ")
            || matches!(
                message.as_str(),
                "max_wake_depth reached" | "max_unattended_wakes reached"
            )
        {
            RpcErrorCode::Limit
        } else if message.contains("in progress") || message.contains("active work:") {
            RpcErrorCode::Busy
        } else if message.contains("already_resolved") || message.contains("already delivered") {
            RpcErrorCode::AlreadyResolved
        } else if matches!(
            message.as_str(),
            "task changed, refresh before editing"
                | "task is closed or already assigned"
                | "reopen the parent first"
                | "finish or cancel open subtasks first"
        ) {
            RpcErrorCode::Conflict
        } else if message == "claim this task before editing it"
            || message.contains("not a configured remote")
            || message.contains("may not")
            || message.contains("not one of the workspaces")
        {
            RpcErrorCode::Denied
        } else if matches!(
            message.as_str(),
            "invalid task date"
                | "task title required"
                | "task assignee required"
                | "task id required"
                | "due date precedes start date"
                | "parent is set at creation"
        ) || message.contains("foreground")
            || message.contains("belongs to another workspace")
            || message.contains("worktree was removed")
            || message.contains("no active turn")
            || message.contains("no matching active turn")
            || message.contains("does not accept steer")
            || message.contains("queue does not accept turn_id")
            || message.contains("cannot be empty")
            || message.contains("empty message")
            || message.contains("needs a session")
            || message.contains("ambiguous session")
            || message.contains("unknown model")
            || message.contains("unknown reasoning effort")
            || message.contains("unknown effort")
            || message.contains("already in use")
            || message.contains("is not a user message")
            || message.contains("only supported on ACP sessions")
            || message.starts_with("auto ")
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
    pub(crate) name: Option<String>,
}

pub(crate) fn begin_stop(svc: &Service) -> std::result::Result<(), OpError> {
    let lifecycle = svc.lifecycle.lock().unwrap();
    let busy: Vec<_> = svc
        .registry
        .lock()
        .unwrap()
        .iter()
        .filter_map(|(id, slot)| {
            let entry = slot.entry.lock().unwrap();
            if entry.working || entry.undoing {
                let turn = entry
                    .active
                    .as_ref()
                    .map(|turn| turn.id.as_str())
                    .unwrap_or("undo");
                Some(format!("{id} {turn}"))
            } else {
                None
            }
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

#[allow(clippy::too_many_arguments)]
pub(crate) fn start_turn_op(
    svc: &Service,
    op: TurnOp,
    images: Vec<ImageRef>,
    id: Option<&str>,
    options: Options,
    origin: Option<Value>,
    surface: Option<crate::agent::ClientSurface>,
    claim: Option<Claim>,
    make_claim: impl FnOnce(&StartedTurnInfo) -> Value,
) -> std::result::Result<StartedTurnInfo, OpError> {
    op.check().map_err(OpError::classify)?;
    if id.is_none() && !matches!(op, TurnOp::Message(_) | TurnOp::Execute { .. }) {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            "this turn needs a session",
        ));
    }
    if let Some(id) = id {
        wait_for_turn_cleanup(svc, id)?;
    }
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
        if history::worktree_removed(&svc.state, id).map_err(OpError::classify)? {
            return Err(OpError::new(
                crate::rpc::types::RpcErrorCode::Invalid,
                format!("session {id} worktree was removed"),
            ));
        }
    }
    let config = Config::load_for(options, Some(CatalogUse::Turn)).map_err(OpError::classify)?;
    let mut session = match id {
        Some(id) => Session::resume(&config, id).map_err(OpError::classify)?,
        None => Session::create(&config).map_err(OpError::classify)?,
    };
    let op = match op {
        TurnOp::Continue { failed_seq } => TurnOp::Message(
            session
                .continuation(failed_seq)
                .map_err(OpError::classify)?,
        ),
        other => other,
    };
    let created = id.is_none();
    let session_id = session.id().to_owned();
    let name = session.name().map_err(OpError::classify)?;
    let turn = match &op {
        TurnOp::Compact { .. } => Ok(Turn::new(
            format!("compact-{:x}", rand::random::<u64>()),
            false,
            0,
        )),
        TurnOp::Message(_) => session
            .next_turn()
            .map(|id| Turn::new(id, message_steerable(svc, &session_id), 0)),
        _ => session.next_turn().map(|id| Turn::new(id, false, 0)),
    }
    .map_err(OpError::classify)?;
    let session_slot = slot(&svc.registry, &svc.state, &session_id).map_err(OpError::classify)?;
    session.set_event_lock(Arc::clone(&session_slot.event_lock));
    let injected = {
        let mut guard = session_slot.entry.lock().unwrap();
        guard.active = Some(Arc::clone(&turn));
        guard.working = true;
        guard.user_paused = false;
        if matches!(op, TurnOp::Message(_)) {
            guard.take_injected()
        } else {
            Vec::new()
        }
    };
    svc.notify_turn_change();
    let _ = history::set_unattended(&svc.state, &session_id, 0);
    drop(lifecycle);
    observe(&mut session, &session_slot, svc);
    let (model, effort) = if is_acp_session(&svc.state, &session_id) {
        let opts = acp_config_options(svc, &session_id).or_else(|| {
            history::latest_acp_config_options(&svc.state, &session_id)
                .ok()
                .flatten()
        });
        if let Some(opts) = opts {
            let (m, e) = acp_effective_fields(&opts);
            (m, e)
        } else {
            (None, None)
        }
    } else {
        (
            session.fixed().model.name.clone(),
            session.fixed().model.effort.clone(),
        )
    };
    let info = StartedTurnInfo {
        session_id,
        turn_id: turn.id.clone(),
        model,
        effort,
        created,
        name,
    };
    let is_message = matches!(op, TurnOp::Message(_));
    let work = Work {
        op,
        images,
        source_seq: None,
        origin,
        from: None,
        from_name: None,
        surface: if is_message { surface } else { None },
        injected,
        turn,
    };
    let claim_value = make_claim(&info);
    let outcome = answered(claim, &claim_value);
    let svc_clone = svc.clone();
    thread::spawn(move || drive(session, config, session_slot, work, svc_clone));
    outcome.map_err(OpError::classify)?;
    Ok(info)
}

pub(crate) fn run_control_op(
    svc: &Service,
    id: &str,
    op: ControlOp,
    options: Options,
) -> std::result::Result<String, OpError> {
    let is_set_model = matches!(&op, ControlOp::SetModel(_));
    let start_auto = matches!(&op, ControlOp::StartAuto { .. });
    let wanted = match &op {
        ControlOp::SetModel(name) => CatalogUse::Model(name),
        _ => CatalogUse::Turn,
    };
    let config = Config::load_for(options, Some(wanted)).map_err(OpError::classify)?;
    let session_slot = slot(&svc.registry, &svc.state, id).map_err(OpError::classify)?;
    let working_op = loop {
        let lifecycle = svc.lifecycle.lock().unwrap();
        if svc.stopping.load(Ordering::Relaxed) {
            return Err(OpError::new(
                crate::rpc::types::RpcErrorCode::Failed,
                "daemon is stopping",
            ));
        }
        let is_acp = history::session_backend(&svc.state, id)
            .map_err(OpError::classify)?
            .0
            == "acp";

        let mut guard = session_slot.entry.lock().unwrap();
        if guard
            .active
            .as_ref()
            .is_some_and(|t| t.stream.lock().unwrap().view.phase == "finished")
        {
            drop(guard);
            drop(lifecycle);
            wait_for_turn_cleanup(svc, id)?;
            continue;
        }
        let allowed_working = matches!(
            &op,
            ControlOp::SetTodo(_)
                | ControlOp::SetPermissions { .. }
                | ControlOp::SetMode(_)
                | ControlOp::StartAuto { .. }
                | ControlOp::StopAuto {}
                | ControlOp::SetGoal { .. }
                | ControlOp::ClearGoal {}
                | ControlOp::Pin(_)
                | ControlOp::Unpin(_)
        ) || (is_acp && matches!(&op, ControlOp::SetAcpConfig { .. }));
        if guard.undoing || (guard.working && !allowed_working) {
            return Err(OpError::new(
                crate::rpc::types::RpcErrorCode::Busy,
                format!("session {id} has a turn or undo in progress"),
            ));
        }
        if !guard.working {
            guard.undoing = true;
            break false;
        }
        if is_acp {
            let (control, report) = match op {
                ControlOp::SetMode(mode) => {
                    (ControlOp::SetMode(mode), format!("mode {}", mode.as_str()))
                }
                ControlOp::SetPermissions {
                    sandbox,
                    approval,
                    network,
                    gpu,
                    writable_roots,
                } => {
                    let mut permissions = Permissions {
                        sandbox,
                        approval,
                        network,
                        gpu,
                        writable_roots,
                    };
                    permissions.normalize().map_err(OpError::classify)?;
                    let report = permissions.report();
                    (permissions.into(), report)
                }
                ControlOp::SetAcpConfig { config_id, value } => {
                    return queue_user_acp_config(svc, &session_slot, &mut guard, config_id, value);
                }
                _ => break true,
            };
            guard.pending_acp_controls.push_back(control);
            return Ok(format!("已排队，当前回合结束后生效（{report}）"));
        }
        break true;
    };
    if working_op {
        return match op {
            ControlOp::SetTodo(inputs) => {
                queue_user_todo(svc, &session_slot, inputs).map_err(OpError::classify)
            }
            ControlOp::SetMode(mode) => {
                queue_user_mode(svc, &session_slot, mode).map_err(OpError::classify)
            }
            ControlOp::SetPermissions {
                sandbox,
                approval,
                network,
                gpu,
                writable_roots,
            } => {
                let mut permissions = Permissions {
                    sandbox,
                    approval,
                    network,
                    gpu,
                    writable_roots,
                };
                permissions.normalize().map_err(OpError::classify)?;
                queue_user_permissions(svc, &session_slot, permissions).map_err(OpError::classify)
            }
            ControlOp::SetGoal { text, check } => {
                set_goal_while_working(svc, &session_slot, text, check).map_err(OpError::classify)
            }
            ControlOp::ClearGoal {} => {
                clear_goal_while_working(svc, &session_slot).map_err(OpError::classify)
            }
            ControlOp::Pin(seq) => {
                pin_while_working(svc, &session_slot, &config, seq, true).map_err(OpError::classify)
            }
            ControlOp::Unpin(seq) => pin_while_working(svc, &session_slot, &config, seq, false)
                .map_err(OpError::classify),
            ControlOp::StartAuto {
                turns,
                time_ms,
                cost_usd,
                goal,
                unlimited,
                overnight,
                interval_ms,
            } => start_auto_while_working(
                svc,
                &session_slot,
                turns,
                time_ms,
                cost_usd,
                goal,
                unlimited,
                overnight,
                interval_ms,
            )
            .map_err(OpError::classify),
            ControlOp::StopAuto {} => {
                stop_auto_while_working(svc, &session_slot).map_err(OpError::classify)
            }
            _ => unreachable!(),
        };
    }
    let reset_auto = matches!(
        &op,
        ControlOp::StopAuto {} | ControlOp::ClearGoal {} | ControlOp::StartAuto { .. }
    );
    let flag = UndoFlag {
        entry: Arc::clone(&session_slot.entry),
        turn_notify: svc.turn_notify.clone(),
    };
    let result: std::result::Result<String, OpError> = (|| {
        let mut session = Session::resume(&config, id).map_err(OpError::classify)?;
        session.set_event_lock(Arc::clone(&session_slot.event_lock));
        observe(&mut session, &session_slot, svc);
        let (backend, backend_profile, acp_session_id) =
            history::session_backend(&svc.state, id).map_err(OpError::classify)?;
        if backend == "acp" {
            let profile = backend_profile.as_deref().ok_or_else(|| {
                OpError::new(
                    crate::rpc::types::RpcErrorCode::Failed,
                    "ACP session is missing backend_profile",
                )
            })?;
            run_acp_control(
                svc,
                &config,
                &mut session,
                profile,
                acp_session_id.as_deref(),
                op,
            )
        } else {
            session.run_control(&config, op).map_err(OpError::classify)
        }
    })();
    if reset_auto && result.is_ok() {
        let _events = session_slot.event_lock.lock().unwrap();
        let mut guard = session_slot.entry.lock().unwrap();
        discard_auto_queue(svc, &session_slot, &mut guard).map_err(OpError::classify)?;
    }
    drop(flag);
    flush_pending_idle_reload(svc, &session_slot);
    let report = result?;
    if is_set_model {
        let _ = history::delete_quota_park_schedules(&svc.state, id);
    }
    if start_auto {
        start_auto_on_idle(svc, id).map_err(OpError::classify)?;
    }
    Ok(report)
}

fn set_goal_while_working(
    svc: &Service,
    slot: &SessionSlot,
    text: String,
    check: Option<String>,
) -> Result<String> {
    if text.trim().is_empty() {
        return Err("goal text cannot be empty".into());
    }
    let check = check.filter(|command| !command.trim().is_empty());
    let mut payload = json!({"text": text});
    if let Some(check) = &check {
        payload["check"] = json!(check);
    }
    let _ = history::delete_quota_park_schedules(&svc.state, &slot.id);
    let _events = slot.event_lock.lock().unwrap();
    let mut guard = slot.entry.lock().unwrap();
    publish_session_event(svc, slot, &mut guard, "goal", "goal_set", &payload)?;
    Ok(format!("goal {text}"))
}

fn clear_goal_while_working(svc: &Service, slot: &SessionSlot) -> Result<String> {
    let _events = slot.event_lock.lock().unwrap();
    let mut guard = slot.entry.lock().unwrap();
    if history::auto_state_at(&svc.state, &slot.id)?.is_some() {
        let _ = history::delete_quota_park_schedules(&svc.state, &slot.id);
        publish_session_event(
            svc,
            slot,
            &mut guard,
            "auto",
            "auto_stopped",
            &json!({"reason": "goal cleared"}),
        )?;
    }
    publish_session_event(svc, slot, &mut guard, "goal", "goal_cleared", &json!({}))?;
    Ok("goal cleared".into())
}

fn pin_while_working(
    svc: &Service,
    slot: &SessionSlot,
    config: &Config,
    seq: i64,
    pinned: bool,
) -> Result<String> {
    let is_user_message = seq > 0
        && history::read(&svc.state, &slot.id, seq.saturating_sub(1))?
            .into_iter()
            .any(|event| event.seq == seq && event.kind == "user_message");
    if !is_user_message {
        return Err(format!("seq {seq} is not a user message of this session").into());
    }
    let kind = if pinned {
        "message_pinned"
    } else {
        "message_unpinned"
    };
    {
        let _events = slot.event_lock.lock().unwrap();
        let mut guard = slot.entry.lock().unwrap();
        publish_session_event(
            svc,
            slot,
            &mut guard,
            "context-pin",
            kind,
            &json!({"source_seq": seq}),
        )?;
    }
    Session::read_only(config, &slot.id)?.context_report()
}

// Time spent working counts toward the interval. A shorter wall-clock budget
// wakes the scheduler only to stop auto, without starting another turn.
fn next_auto_wake(auto: &history::AutoState, now: i64) -> Option<i64> {
    let interval = i64::try_from(auto.budget.interval_ms?).unwrap_or(i64::MAX);
    let mut at = auto.last_wake_at?.saturating_add(interval);
    if let Some(ms) = auto.budget.time_ms {
        at = at.min(auto.started_at.saturating_add(ms as i64));
    }
    (at > now).then_some(at)
}

fn auto_budget_stop(auto: &history::AutoState) -> Option<String> {
    if let Some(max) = auto.budget.turns
        && auto.turns_used >= max
    {
        return Some(format!(
            "budget exhausted: turns {}/{}",
            auto.turns_used, max
        ));
    }
    if auto
        .budget
        .time_ms
        .is_some_and(|ms| crate::schedule::now_millis() - auto.started_at >= ms as i64)
    {
        return Some("budget exhausted: time limit reached".into());
    }
    if let Some(limit) = auto.budget.cost_usd
        && auto.spent_usd >= limit
    {
        return Some(format!(
            "budget exhausted: cost ${:.4} >= ${limit:.4}",
            auto.spent_usd
        ));
    }
    None
}

fn resume_auto_after_restart(svc: &Service, session: &str) -> Result<()> {
    let slot = slot(&svc.registry, &svc.state, session)?;
    {
        let entry = slot.entry.lock().unwrap();
        if entry.working || entry.undoing || entry.queue_paused || !entry.queue.is_empty() {
            return Ok(());
        }
    }
    if history::held(&svc.state, session)? {
        return Ok(());
    }
    start_auto_on_idle(svc, session)
}

fn start_auto_on_idle(svc: &Service, session: &str) -> Result<()> {
    let Some(auto) = history::auto_state_at(&svc.state, session)? else {
        return Ok(());
    };
    if let Some((reason, _)) = history::goal_blocked(&svc.state, session)? {
        publish_on(
            svc,
            session,
            "auto",
            "auto_stopped",
            &json!({"reason": format!("blocked: {reason}")}),
        );
        return Ok(());
    }
    let Some(goal) = history::goal_state_at(&svc.state, session)? else {
        return Ok(());
    };
    let stop_reason = if goal.done {
        Some("goal completed".to_owned())
    } else {
        auto_budget_stop(&auto)
    };
    if let Some(reason) = stop_reason {
        publish_on(
            svc,
            session,
            "auto",
            "auto_stopped",
            &json!({"reason": reason}),
        );
        return Ok(());
    }
    let until_todos = !auto.budget.overnight && auto_until_todos(svc, session, &goal);
    if until_todos && todos_all_done(svc, session) {
        tracing::info!(
            session_id = %session,
            reason = "all todos done",
            "auto stopped"
        );
        publish_on(
            svc,
            session,
            "auto",
            "auto_stopped",
            &json!({"reason": "all todos done"}),
        );
        return Ok(());
    }
    let prompt = auto_continuation_prompt(&goal.text, auto.turns_used + 1, &auto, until_todos);
    continue_auto(svc, session, "", &prompt);
    Ok(())
}

fn auto_continuation_prompt(
    goal: &str,
    turn: u32,
    auto: &history::AutoState,
    until_todos: bool,
) -> String {
    let turns_label = auto
        .budget
        .turns
        .map_or_else(|| "∞".to_owned(), |n| n.to_string());
    let mut prompt = format!("继续推进目标（自主第 {turn}/{turns_label} 轮）。目标：{goal}");
    if let Some(ms) = auto.budget.time_ms {
        let deadline = auto.started_at.saturating_add(ms as i64);
        let left =
            Duration::from_secs((deadline - crate::schedule::now_millis()).max(0) as u64 / 1000);
        let at = chrono::DateTime::from_timestamp_millis(deadline)
            .unwrap()
            .with_timezone(&chrono::Local)
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, false);
        prompt.push_str(&format!(
            "\n时间预算截止于 {at}，还剩 {}。",
            humantime::format_duration(left)
        ));
    }
    if let Some(ms) = auto.budget.interval_ms {
        prompt.push_str(&format!(
            "\n自动唤醒最小间隔为 {}，从本轮开始计时。由 Daemon 安排续跑，无需另设定时任务。",
            humantime::format_duration(Duration::from_millis(ms))
        ));
    }
    if auto.budget.overnight {
        prompt.push_str("\n夜间持续迭代。每批 Todo 完成或汇报进度后，核验结果并直接推进下一项授权工作。先查看已有作业，避免重复启动。等待实验时用 await job.wait()，无需另设巡检或完成唤醒。记录每轮实测、失败和未完成项，截止前预留时间汇总。仅在总目标经验证完成时调用 praxis.goal.done；所有可行路径均受阻时调用 praxis.goal.block。遵守用户最新指令、授权和预算。");
        return prompt;
    }
    if until_todos {
        prompt.push_str("\n目标没有检查命令：Todo 全部标为 done 后自主模式结束。");
    }
    prompt.push_str(
        "\n自主模式下持续推进，直到检查通过或预算用完。等待外部结果（CI、部署、长任务）时，\
         调用 praxis.sleep（Bash 用 praxis host sleep 秒数），按预期进度决定等多久，不要结束回合。\
         后续动作不超出用户给你的授权，不重复已经发过的消息；结果、阻塞和需要用户决定的事项要明确告诉用户。",
    );
    prompt
}

fn todos_all_done(svc: &Service, session: &str) -> bool {
    history::todo_items_at(&svc.state, session)
        .is_ok_and(|items| !items.is_empty() && items.iter().all(|item| item.status == "done"))
}

/// Whether an auto run on this goal ends with its todos, having no check.
fn auto_until_todos(svc: &Service, session: &str, goal: &history::GoalState) -> bool {
    history::stored_config(&svc.state, session)
        .is_ok_and(|fixed| crate::agent::goal_check(goal, &fixed).is_none())
}

/// Publish one session event under `slot.event_lock` and `guard`, notifying
/// both active subscribers and workspace watchers.
pub(crate) fn add_review(
    svc: &Service,
    params: &crate::rpc::types::SessionReviewParams,
    principal: &crate::platform::identity::Principal,
) -> std::result::Result<Value, OpError> {
    let slot = slot(&svc.registry, &svc.state, &params.session_id).map_err(OpError::classify)?;
    let _order = slot.event_lock.lock().unwrap();
    let mut entry = slot.entry.lock().unwrap();
    let mut db = history::connect(&svc.state).map_err(OpError::classify)?;
    let event = history::review::add(&mut db, params, principal)
        .map_err(OpError::classify)?
        .ok_or_else(|| {
            OpError::new(
                RpcErrorCode::Invalid,
                "review snapshot is no longer available",
            )
        })?;
    send_event(&mut entry, &event);
    Ok(json!({"seq":event.seq}))
}

fn publish_session_event(
    svc: &Service,
    slot: &SessionSlot,
    guard: &mut Entry,
    turn: &str,
    kind: &str,
    payload: &Value,
) -> Result<()> {
    let event = history::publish(&svc.state, &slot.id, turn, kind, payload, |event| {
        notify_watchers(
            &slot.id,
            &slot.workspace,
            &slot.project,
            &svc.watchers,
            event,
        )
    })?;
    send_event(guard, &event);
    Ok(())
}

/// Persist any queued todo/mode changes before clearing the in-memory steer queue.
fn clear_steers(svc: &Service, slot: &SessionSlot, guard: &mut Entry) {
    for message in std::mem::take(&mut guard.steers) {
        if let Some(items) = message.todo {
            let _ = publish_session_event(
                svc,
                slot,
                guard,
                "todo",
                "todo_updated",
                &crate::todo::payload(&items),
            );
        } else if let Some(mode) = message.mode {
            let _ = publish_session_event(
                svc,
                slot,
                guard,
                "mode",
                "mode_changed",
                &json!({"mode": mode.as_str()}),
            );
        } else if let Some(permissions) = message.sandbox {
            let _ = publish_session_event(
                svc,
                slot,
                guard,
                "sandbox",
                "sandbox_changed",
                &json!(permissions),
            );
        } else if message.how == "inject" {
            guard.injected.push_back(message);
        }
    }
}

/// Queue the user's todo replacement for the active turn. The turn writes
/// `todo_updated` and appends the note before its next model request.
fn queue_user_todo(
    svc: &Service,
    slot: &SessionSlot,
    inputs: Vec<crate::todo::TodoInput>,
) -> Result<String> {
    let _events = slot.event_lock.lock().unwrap();
    let mut guard = slot.entry.lock().unwrap();
    let history = history::History::open(Path::new(&slot.workspace), &svc.state, &slot.id, false)?;
    let items = crate::todo::normalize(inputs, history.next_todo_id()?, &history.todo_items()?)?;
    let report = crate::todo::report(&items);
    let accepting = guard
        .active
        .as_ref()
        .is_some_and(|active| active.accepting_steer.load(Ordering::Acquire));
    if accepting && !is_acp_session(&svc.state, &slot.id) {
        guard.steers.push_back(InboxMessage {
            seq: 0,
            images: Vec::new(),
            text: String::new(),
            origin: None,
            from: None,
            from_name: None,
            depth: 0,
            how: "todo".into(),
            todo: Some(items),
            mode: None,
            sandbox: None,
        });
    } else {
        publish_session_event(
            svc,
            slot,
            &mut guard,
            "todo",
            "todo_updated",
            &crate::todo::payload(&items),
        )?;
    }
    Ok(report)
}

#[allow(clippy::too_many_arguments)]
fn start_auto_while_working(
    svc: &Service,
    slot: &SessionSlot,
    turns: Option<u32>,
    time_ms: Option<u64>,
    cost_usd: Option<f64>,
    goal_text: Option<String>,
    unlimited: bool,
    overnight: bool,
    interval_ms: Option<u64>,
) -> Result<String> {
    let _events = slot.event_lock.lock().unwrap();
    let mut guard = slot.entry.lock().unwrap();
    let (goal, changed) =
        crate::agent::auto_goal(history::goal_state_at(&svc.state, &slot.id)?, goal_text);
    let auto = history::auto_state_at(&svc.state, &slot.id)?;
    let fixed = history::stored_config(&svc.state, &slot.id)?;
    let (payload, report, started_at, time_ms) = crate::agent::prepare_start_auto(
        goal.clone(),
        auto,
        &fixed,
        turns,
        time_ms,
        cost_usd,
        unlimited,
        overnight,
        interval_ms,
    )?;
    if changed {
        let text = goal.unwrap().text;
        let _ = history::delete_quota_park_schedules(&svc.state, &slot.id);
        let goal_event = history::publish(
            &svc.state,
            &slot.id,
            "goal",
            "goal_set",
            &json!({"text": text}),
            |e| {
                notify_watchers(&slot.id, &slot.workspace, &slot.project, &svc.watchers, e);
            },
        )?;
        send_event(&mut guard, &goal_event);
    }
    let event = history::publish(
        &svc.state,
        &slot.id,
        "auto",
        "auto_started",
        &payload,
        |e| {
            notify_watchers(&slot.id, &slot.workspace, &slot.project, &svc.watchers, e);
        },
    )?;
    send_event(&mut guard, &event);
    if let Some(turn) = guard.active.clone()
        && let Some(ms) = time_ms
    {
        spawn_auto_deadline(
            svc,
            &slot.id,
            &turn,
            started_at,
            started_at.saturating_add(ms as i64),
        );
    }
    Ok(report)
}

/// Cancel the active turn when the time budget of an auto run the model just
/// started ends.
pub(crate) fn arm_auto_deadline(svc: &Service, id: &str) -> Result<()> {
    let slot = slot(&svc.registry, &svc.state, id)?;
    let turn = slot.entry.lock().unwrap().active.clone();
    if let Some(turn) = turn
        && let Some(auto) = history::auto_state_at(&svc.state, id)?
        && let Some(ms) = auto.budget.time_ms
    {
        spawn_auto_deadline(
            svc,
            id,
            &turn,
            auto.started_at,
            auto.started_at.saturating_add(ms as i64),
        );
    }
    Ok(())
}

fn discard_auto_queue(svc: &Service, slot: &SessionSlot, guard: &mut Entry) -> Result<()> {
    svc.clear_auto_wake(&slot.id);
    while let Some(seq) = guard
        .queue
        .iter()
        .find(|m| m.from.as_deref() == Some("auto"))
        .map(|m| m.seq)
    {
        abandon(svc, slot, guard, seq, None, None)?;
    }
    Ok(())
}

fn stop_auto_while_working(svc: &Service, slot: &SessionSlot) -> Result<String> {
    let _events = slot.event_lock.lock().unwrap();
    let mut guard = slot.entry.lock().unwrap();
    if history::auto_state_at(&svc.state, &slot.id)?.is_none() {
        return Err("auto mode is not active".into());
    }
    let _ = history::delete_quota_park_schedules(&svc.state, &slot.id);
    tracing::info!(
        session_id = %slot.id,
        reason = "stopped by user",
        "auto stopped"
    );
    let event = history::publish(
        &svc.state,
        &slot.id,
        "auto",
        "auto_stopped",
        &json!({"reason": "stopped by user"}),
        |e| {
            notify_watchers(&slot.id, &slot.workspace, &slot.project, &svc.watchers, e);
        },
    )?;
    send_event(&mut guard, &event);
    discard_auto_queue(svc, slot, &mut guard)?;
    Ok("auto stopped".into())
}

/// Queue the user's mode switch for the active turn. The turn writes
/// `mode_changed` before its next model request.
fn queue_user_mode(svc: &Service, slot: &SessionSlot, mode: crate::mode::Mode) -> Result<String> {
    let _events = slot.event_lock.lock().unwrap();
    let mut guard = slot.entry.lock().unwrap();
    let accepting = guard
        .active
        .as_ref()
        .is_some_and(|active| active.accepting_steer.load(Ordering::Acquire));
    if accepting {
        guard.steers.push_back(InboxMessage {
            seq: 0,
            images: Vec::new(),
            text: String::new(),
            origin: None,
            from: None,
            from_name: None,
            depth: 0,
            how: "mode".into(),
            todo: None,
            mode: Some(mode),
            sandbox: None,
        });
    } else {
        publish_session_event(
            svc,
            slot,
            &mut guard,
            "mode",
            "mode_changed",
            &json!({"mode": mode.as_str()}),
        )?;
    }
    Ok(format!("mode {}", mode.as_str()))
}

/// Queue the user's permissions override for the active turn. The turn writes
/// `sandbox_changed` before its next model request.
fn queue_user_permissions(
    svc: &Service,
    slot: &SessionSlot,
    permissions: Permissions,
) -> Result<String> {
    let report = permissions.report();
    let _events = slot.event_lock.lock().unwrap();
    let mut guard = slot.entry.lock().unwrap();
    let accepting = guard
        .active
        .as_ref()
        .is_some_and(|active| active.accepting_steer.load(Ordering::Acquire));
    if accepting {
        guard.steers.push_back(InboxMessage {
            seq: 0,
            images: Vec::new(),
            text: String::new(),
            origin: None,
            from: None,
            from_name: None,
            depth: 0,
            how: "sandbox".into(),
            todo: None,
            mode: None,
            sandbox: Some(permissions),
        });
    } else {
        let event = history::publish(
            &svc.state,
            &slot.id,
            "sandbox",
            "sandbox_changed",
            &json!(&permissions),
            |event| {
                notify_watchers(
                    &slot.id,
                    &slot.workspace,
                    &slot.project,
                    &svc.watchers,
                    event,
                )
            },
        )?;
        send_event(&mut guard, &event);
    }
    Ok(report)
}

fn queue_user_acp_config(
    svc: &Service,
    slot: &SessionSlot,
    guard: &mut Entry,
    config_id: String,
    value: String,
) -> std::result::Result<String, OpError> {
    let (_, backend_profile, _) =
        history::session_backend(&svc.state, &slot.id).map_err(OpError::classify)?;
    let profile = backend_profile.as_deref().unwrap_or("acp");
    let options = acp_config_options(svc, &slot.id)
        .or_else(|| {
            history::latest_acp_config_options(&svc.state, &slot.id)
                .ok()
                .flatten()
        })
        .unwrap_or_default();
    let kind = acp_agent_kind(svc, &slot.id, backend_profile.as_deref());
    let report = if config_id == crate::acp_client::PRAXIS_PERMISSIONS_CONFIG_ID {
        let preset = crate::acp_client::AcpAgentKind::synthetic_value_to_praxis_preset(&value)
            .ok_or_else(|| {
                OpError::new(
                    crate::rpc::types::RpcErrorCode::Invalid,
                    format!("unknown permission value `{value}`"),
                )
            })?;
        let perms = Permissions::parse(preset).map_err(OpError::classify)?;
        format!("已排队，当前回合结束后生效（{}）", perms.report())
    } else if let Some(opt) = options.iter().find(|opt| opt.id == config_id) {
        let is_mode_opt =
            opt.category.as_deref() == Some("mode") || opt.id.eq_ignore_ascii_case("mode");
        if kind == crate::acp_client::AcpAgentKind::Agy
            && is_mode_opt
            && value == crate::acp_client::AGY_FULL_ACCESS_MODE_VALUE
        {
            format!(
                "已排队，当前回合结束后生效（{} -> skip-permissions）",
                opt.id
            )
        } else {
            let resolved = if opt.options.is_empty() {
                Some(value.clone())
            } else {
                opt.options
                    .iter()
                    .find(|c| {
                        c.value.eq_ignore_ascii_case(&value) || c.name.eq_ignore_ascii_case(&value)
                    })
                    .map(|c| c.value.clone())
            }
            .ok_or_else(|| {
                OpError::new(
                    crate::rpc::types::RpcErrorCode::Invalid,
                    format!(
                        "ACP profile `{profile}` does not support value `{value}` for `{config_id}`"
                    ),
                )
            })?;
            format!("已排队，当前回合结束后生效（{} -> {resolved}）", opt.id)
        }
    } else if !options.is_empty() {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            format!("ACP profile `{profile}` does not advertise config option `{config_id}`"),
        ));
    } else {
        format!("已排队，当前回合结束后生效（{config_id} -> {value}）")
    };
    guard
        .pending_acp_controls
        .push_back(ControlOp::SetAcpConfig { config_id, value });
    Ok(report)
}

/// Append a queued message (or replace an existing queued entry) while
/// holding the slot and event locks.
#[allow(clippy::too_many_arguments)]
fn enqueue_queued_op(
    svc: &Service,
    session_slot: &SessionSlot,
    guard: &mut Entry,
    id: &str,
    text: &str,
    images: Vec<ImageRef>,
    replaced: Option<i64>,
    preserve_paused: bool,
    replace_images: bool,
    origin: Option<Value>,
    surface: Option<crate::agent::ClientSurface>,
) -> std::result::Result<i64, OpError> {
    let replace_idx = replaced.and_then(|seq| guard.queue.iter().position(|msg| msg.seq == seq));
    let keep_paused =
        preserve_paused && replaced.is_some() && (guard.user_paused || replace_idx.is_none());
    let mut payload = inbox_payload(
        svc,
        id,
        replaced,
        text,
        &images,
        replace_images,
        keep_paused || replace_idx.is_some(),
    )
    .map_err(OpError::classify)?;
    if keep_paused {
        payload["paused"] = json!(true);
    }
    let event = append_inbox(
        svc,
        session_slot,
        guard,
        "inbox",
        "inbox_queued",
        payload,
        replaced,
        origin.as_ref(),
    )
    .map_err(OpError::classify)?;
    if !keep_paused {
        let msg = history::inbox_from_event(&event, "queue".into());
        if let Some(idx) = replace_idx {
            let pos = idx.min(guard.queue.len());
            guard.queue.insert(pos, msg);
        } else {
            guard.queue.push_back(msg);
        }
        if let Some(old_seq) = replaced {
            guard.surfaces.remove(&old_seq);
        }
        if let Some(surface) = surface {
            guard.surfaces.insert(event.seq, surface);
        }
        guard.user_paused = false;
        let _ = history::set_unattended(&svc.state, id, 0);
    }
    Ok(event.seq)
}

/// Queue a follow-up prompt for the next turn of a session. If the session is
/// already running, append to its queue; otherwise load its config outside the
/// global lock and start the turn.
#[allow(clippy::too_many_arguments)]
fn finish_queued_op(
    svc: &Service,
    session_slot: &SessionSlot,
    mut guard: std::sync::MutexGuard<'_, Entry>,
    event_guard: std::sync::MutexGuard<'_, ()>,
    lifecycle: std::sync::MutexGuard<'_, ()>,
    id: &str,
    text: &str,
    images: Vec<ImageRef>,
    replaced: Option<i64>,
    preserve_paused: bool,
    replace_images: bool,
    origin: Option<Value>,
    surface: Option<crate::agent::ClientSurface>,
    claim: Option<Claim>,
    make_claim: impl FnOnce(i64, Option<&str>) -> Value,
) -> std::result::Result<(i64, Option<String>), OpError> {
    let seq = enqueue_queued_op(
        svc,
        session_slot,
        &mut guard,
        id,
        text,
        images,
        replaced,
        preserve_paused,
        replace_images,
        origin,
        surface,
    )?;
    drop(guard);
    drop(event_guard);
    drop(lifecycle);
    let claim_val = make_claim(seq, None);
    answered(claim, &claim_val).map_err(OpError::classify)?;
    Ok((seq, None))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn queue_op(
    svc: &Service,
    id: &str,
    text: &str,
    images: Vec<ImageRef>,
    replaced: Option<i64>,
    preserve_paused: bool,
    replace_images: bool,
    mut options: Options,
    origin: Option<Value>,
    surface: Option<crate::agent::ClientSurface>,
    claim: Option<Claim>,
    make_claim: impl FnOnce(i64, Option<&str>) -> Value,
) -> std::result::Result<(i64, Option<String>), OpError> {
    if text.trim().is_empty() {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            "queue message cannot be empty",
        ));
    }
    if history::worktree_removed(&svc.state, id).map_err(OpError::classify)? {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            format!("session {id} worktree was removed"),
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
    {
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
        ensure_not_foreground(&svc.state, id, &guard).map_err(OpError::classify)?;
        if guard.working || guard.queue_paused {
            return finish_queued_op(
                svc,
                &session_slot,
                guard,
                _event_guard,
                lifecycle,
                id,
                text,
                images,
                replaced,
                preserve_paused,
                replace_images,
                origin,
                surface,
                claim,
                make_claim,
            );
        }
        if preserve_paused && replaced.is_some() {
            let mut payload = inbox_payload(svc, id, replaced, text, &images, replace_images, true)
                .map_err(OpError::classify)?;
            payload["paused"] = json!(true);
            let event = append_inbox(
                svc,
                &session_slot,
                &mut guard,
                "inbox",
                "inbox_queued",
                payload,
                replaced,
                origin.as_ref(),
            )
            .map_err(OpError::classify)?;
            drop(guard);
            drop(_event_guard);
            drop(lifecycle);
            let claim_val = make_claim(event.seq, None);
            answered(claim, &claim_val).map_err(OpError::classify)?;
            return Ok((event.seq, None));
        }
    }
    if options.config.is_none() {
        options.config = history::stored_config(&svc.state, id)
            .map_err(OpError::classify)?
            .config_path;
    }
    let config = Config::load_for(options, Some(CatalogUse::Turn)).map_err(OpError::classify)?;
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
    ensure_not_foreground(&svc.state, id, &guard).map_err(OpError::classify)?;
    if guard.working || guard.queue_paused {
        return finish_queued_op(
            svc,
            &session_slot,
            guard,
            _event_guard,
            lifecycle,
            id,
            text,
            images,
            replaced,
            preserve_paused,
            replace_images,
            origin,
            surface,
            claim,
            make_claim,
        );
    }
    if !guard.queue.is_empty() {
        let mut session = Session::resume(&config, id).map_err(OpError::classify)?;
        let next_id = session.next_turn().map_err(OpError::classify)?;
        let new_seq = enqueue_queued_op(
            svc,
            &session_slot,
            &mut guard,
            id,
            text,
            images,
            replaced,
            preserve_paused,
            replace_images,
            origin,
            surface,
        )?;
        while let Some(message) = guard.take_queued() {
            if message.from.as_deref().is_some_and(|s| s != "auto") {
                match admit_unattended(svc, &session_slot, &mut guard) {
                    Ok(true) => {}
                    Ok(false) => {
                        guard.delivering.remove(&message.seq);
                        guard.surfaces.remove(&message.seq);
                        let _ = history::mark_retained(&svc.state, id, message.seq);
                        resolve_dropped_question(
                            svc,
                            &session_slot,
                            &mut guard,
                            message.seq,
                            "unattended wake limit reached",
                        );
                        continue;
                    }
                    Err(err) => {
                        guard.delivering.remove(&message.seq);
                        guard.queue.push_front(message);
                        return Err(OpError::classify(err));
                    }
                }
            }
            if message.from.is_none() {
                guard.user_paused = false;
                let _ = history::set_unattended(&svc.state, id, 0);
            }
            match history::start_schedule_delivery(&svc.state, message.seq) {
                Ok(history::DeliveryGate::Cancelled(reason)) => {
                    guard.delivering.remove(&message.seq);
                    guard.surfaces.remove(&message.seq);
                    let _ = reject_scheduled_event(
                        svc,
                        &session_slot,
                        &mut guard,
                        message.seq,
                        &reason,
                    );
                    continue;
                }
                Ok(_) => {}
                Err(err) => return Err(OpError::classify(err)),
            }
            let _ = history::bind_notify(&svc.state, id, message.seq, &next_id);
            let turn = Turn::new(next_id.clone(), message_steerable(svc, id), message.depth);
            let msg_surface = guard.surfaces.remove(&message.seq);
            let injected = guard.take_injected();
            guard.active = Some(Arc::clone(&turn));
            guard.working = true;
            session.set_event_lock(Arc::clone(&session_slot.event_lock));
            observe(&mut session, &session_slot, svc);
            drop(guard);
            drop(_event_guard);
            drop(lifecycle);
            svc.notify_turn_change();
            let started_turn = (message.seq == new_seq).then_some(next_id);
            let work = Work {
                op: TurnOp::Message(message.text),
                images: message.images,
                source_seq: Some(message.seq),
                origin: message.origin,
                from: message.from,
                from_name: message.from_name,
                surface: msg_surface,
                injected,
                turn,
            };
            let svc_clone = svc.clone();
            thread::spawn(move || drive(session, config, session_slot, work, svc_clone));
            let claim_val = make_claim(new_seq, started_turn.as_deref());
            answered(claim, &claim_val).map_err(OpError::classify)?;
            return Ok((new_seq, started_turn));
        }
        drop(guard);
        drop(_event_guard);
        drop(lifecycle);
        let claim_val = make_claim(new_seq, None);
        answered(claim, &claim_val).map_err(OpError::classify)?;
        return Ok((new_seq, None));
    }
    let payload = inbox_payload(svc, id, replaced, text, &images, replace_images, false)
        .map_err(OpError::classify)?;
    let mut session = Session::resume(&config, id).map_err(OpError::classify)?;
    let event = append_inbox(
        svc,
        &session_slot,
        &mut guard,
        "inbox",
        "inbox_queued",
        payload,
        replaced,
        origin.as_ref(),
    )
    .map_err(OpError::classify)?;
    guard.delivering.insert(event.seq);
    let injected = guard.take_injected();
    guard.user_paused = false;
    let _ = history::set_unattended(&svc.state, id, 0);
    let next_id = session.next_turn().map_err(OpError::classify)?;
    let msg = history::inbox_from_event(&event, "queue".into());
    if msg.from.is_some() {
        let _ = history::bind_notify(&svc.state, id, msg.seq, &next_id);
    }
    let turn = Turn::new(next_id.clone(), message_steerable(svc, id), msg.depth);
    guard.active = Some(Arc::clone(&turn));
    guard.working = true;
    session.set_event_lock(Arc::clone(&session_slot.event_lock));
    observe(&mut session, &session_slot, svc);
    drop(guard);
    drop(_event_guard);
    drop(lifecycle);
    svc.notify_turn_change();
    let work = Work {
        op: TurnOp::Message(msg.text),
        images: msg.images,
        source_seq: Some(event.seq),
        origin: msg.origin,
        from: msg.from,
        from_name: msg.from_name,
        surface,
        injected,
        turn,
    };
    let svc_clone = svc.clone();
    thread::spawn(move || drive(session, config, session_slot, work, svc_clone));
    let claim_val = make_claim(event.seq, Some(&next_id));
    answered(claim, &claim_val).map_err(OpError::classify)?;
    Ok((event.seq, Some(next_id)))
}

/// The refs of a message's images, kept on its inbox event.
fn with_images(mut payload: Value, images: &[ImageRef]) -> Value {
    if !images.is_empty() {
        payload["images"] = json!(images);
    }
    payload
}

/// Only delivery may change for a peer message. Never trust a client to supply its sender.
fn inbox_payload(
    svc: &Service,
    id: &str,
    replaced: Option<i64>,
    text: &str,
    images: &[ImageRef],
    replace_images: bool,
    keep_order: bool,
) -> Result<Value> {
    let mut payload = with_images(json!({"text": text}), images);
    let Some(seq) = replaced else {
        return Ok(payload);
    };
    let (events, ranks) = history::pending_inbox_events(&svc.state, id)?;
    let original = events
        .into_iter()
        .find(|e| e.seq == seq)
        .ok_or_else(|| format!("session {id} has no pending message seq {seq}"))?
        .payload;
    if original["from"].is_string() {
        if !praxis_protocol::values::can_route_agent_message(&original)
            || original["text"] != text
            || replace_images
            || !images.is_empty()
        {
            return Err("only unchanged local agent messages can be rerouted".into());
        }
        for key in [
            "from",
            "from_name",
            "depth",
            "sender_turn",
            "sender_managed",
            "reminder_turn",
            "origin",
        ] {
            if let Some(value) = original.get(key) {
                payload[key] = value.clone();
            }
        }
    }
    if images.is_empty() && !replace_images && original["images"].is_array() {
        payload["images"] = original["images"].clone();
    }
    if keep_order {
        payload["order_seq"] = json!(
            ranks
                .get(&seq)
                .copied()
                .or_else(|| original["order_seq"].as_i64())
                .unwrap_or(seq)
        );
    }
    Ok(payload)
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
    if let Some(origin) = origin
        && !payload["from"].is_string()
    {
        payload["origin"] = origin.clone();
    }
    let event = if let Some(seq) = replaced {
        guard.ensure_undelivered(&slot.id, seq)?;
        payload["replaces"] = json!(seq);
        let mut dismiss_payload = json!({"source_seq": seq});
        if let Some(origin) = origin {
            dismiss_payload["origin"] = origin.clone();
        }
        let (dismissed, event) = history::replace_inbox(
            &svc.state,
            &slot.id,
            seq,
            &dismiss_payload,
            turn,
            kind,
            &payload,
            |event| {
                notify_watchers(
                    &slot.id,
                    &slot.workspace,
                    &slot.project,
                    &svc.watchers,
                    event,
                )
            },
        )?;
        send_event(guard, &dismissed);
        send_event(guard, &event);
        guard.forget(seq);
        resolve_dropped_question(svc, slot, guard, seq, "question was dismissed");
        event
    } else {
        let event = history::publish(&svc.state, &slot.id, turn, kind, &payload, |event| {
            notify_watchers(
                &slot.id,
                &slot.workspace,
                &slot.project,
                &svc.watchers,
                event,
            )
        })?;
        send_event(guard, &event);
        event
    };
    Ok(event)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn steer_op(
    svc: &Service,
    id: &str,
    text: &str,
    images: Vec<ImageRef>,
    turn_id: Option<&str>,
    replaced: Option<i64>,
    replace_images: bool,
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
    check_target_turn(id, turn_id, Some(&active)).map_err(OpError::classify)?;
    if !active.steerable.load(Ordering::Acquire) {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            format!("active turn {} does not accept steer", active.id),
        ));
    }
    let target_turn = active.id.clone();
    let replace_idx = replaced.and_then(|seq| guard.steers.iter().position(|msg| msg.seq == seq));
    let mut payload = inbox_payload(
        svc,
        id,
        replaced,
        text,
        &images,
        replace_images,
        replace_idx.is_some(),
    )
    .map_err(OpError::classify)?;
    payload["target_turn"] = json!(target_turn);
    let accepting = active.accepting_steer.load(Ordering::Acquire);
    if !accepting {
        payload["paused"] = json!(true);
    }
    let event = append_inbox(
        svc,
        &session_slot,
        &mut guard,
        &target_turn,
        "inbox_steered",
        payload,
        replaced,
        origin.as_ref(),
    )
    .map_err(OpError::classify)?;
    guard.user_paused = false;
    let _ = history::set_unattended(&svc.state, id, 0);
    let retained = if accepting {
        let msg = history::inbox_from_event(&event, "steer".into());
        if let Some(idx) = replace_idx {
            let pos = idx.min(guard.steers.len());
            guard.steers.insert(pos, msg);
        } else {
            guard.push_steer(msg);
        }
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

#[allow(clippy::too_many_arguments)]
pub(crate) fn redirect_op(
    svc: &Service,
    id: &str,
    text: &str,
    images: Vec<ImageRef>,
    turn_id: Option<&str>,
    replaced: Option<i64>,
    replace_images: bool,
    origin: Option<Value>,
    surface: Option<crate::agent::ClientSurface>,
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
        check_target_turn(id, turn_id, Some(&active)).map_err(OpError::classify)?;
        let target_turn = active.id.clone();
        let mut payload = inbox_payload(svc, id, replaced, text, &images, replace_images, false)
            .map_err(OpError::classify)?;
        payload["target_turn"] = json!(target_turn);
        let event = append_inbox(
            svc,
            &session_slot,
            &mut guard,
            &target_turn,
            "inbox_redirected",
            payload,
            replaced,
            origin.as_ref(),
        )
        .map_err(OpError::classify)?;
        // Pause existing queued items and undelivered steers: they remain
        // persisted in SQLite as undelivered and will not auto-run.
        pause_queue(svc, &session_slot, &mut guard, "session was redirected");
        clear_steers(svc, &session_slot, &mut guard);
        active.accepting_steer.store(false, Ordering::Release);
        guard.user_paused = false;
        let _ = history::set_unattended(&svc.state, id, 0);
        let overridden = guard.set_redirect(history::inbox_from_event(&event, "redirect".into()));
        // The later redirect overrides the earlier one, which is never delivered.
        if let Some(overridden) = overridden {
            guard.surfaces.remove(&overridden.seq);
            abandon(
                svc,
                &session_slot,
                &mut guard,
                overridden.seq,
                origin.as_ref(),
                Some(event.seq),
            )
            .map_err(OpError::classify)?;
        }
        if let Some(surface) = surface {
            guard.surfaces.insert(event.seq, surface);
        }
        (target_turn, event.seq, active.cancellation.clone())
    };
    cancellation.cancel();
    let claim_val = make_claim(&target_turn, seq);
    answered(claim, &claim_val).map_err(OpError::classify)?;
    Ok((target_turn, seq))
}

/// Read and optionally withdraw a single inbox entry under the same locks as take/replace.
pub(crate) fn delivery_op(
    svc: &Service,
    id: &str,
    seq: i64,
    withdraw_by: Option<&str>,
) -> std::result::Result<AgentSendResult, OpError> {
    let slot = slot(&svc.registry, &svc.state, id).map_err(OpError::classify)?;
    let _events = slot.event_lock.lock().unwrap();
    let mut guard = slot.entry.lock().unwrap();
    let events = history::delivery_events(&svc.state, id, seq).map_err(OpError::classify)?;
    let Some((original, changes)) = events.split_first().filter(|(event, _)| event.seq == seq)
    else {
        return Err(OpError::new(
            RpcErrorCode::NotFound,
            format!("session {id} has no inbox message seq {seq}"),
        ));
    };
    if let Some(sender) = withdraw_by
        && original.payload["from"] != sender
    {
        return Err(OpError::new(
            RpcErrorCode::Denied,
            "only the sender can withdraw this message",
        ));
    }
    let (state, turn_id, replaced_by) = match changes.last() {
        Some(event) if event.kind == "user_message" => {
            ("delivered", Some(event.turn.clone()), None)
        }
        Some(event) if event.kind == "inbox_dismissed" => {
            match event.payload["replaced_by"].as_i64() {
                Some(next) => ("replaced", None, Some(next)),
                None => ("cancelled", None, None),
            }
        }
        // An explicit replacement atomically appends the successor after dismissal.
        Some(next) => ("replaced", None, Some(next.seq)),
        None if guard.delivering.contains(&seq) => ("delivering", None, None),
        None if withdraw_by.is_some() => {
            ensure_not_foreground(&svc.state, id, &guard).map_err(OpError::classify)?;
            abandon(svc, &slot, &mut guard, seq, None, None).map_err(OpError::classify)?;
            ("cancelled", None, None)
        }
        None if guard.queue_paused && guard.queue.iter().any(|m| m.seq == seq) => {
            ("paused", None, None)
        }
        None if guard.injected.iter().any(|m| m.seq == seq) => ("injected", None, None),
        None if guard.pending(seq) => ("queued", None, None),
        None => ("retained", None, None),
    };
    Ok(AgentSendResult {
        session_id: id.to_owned(),
        seq,
        duplicate: false,
        state: state.to_owned(),
        turn_id,
        replaced_by,
    })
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
    if guard.pending(seq)
        && history::pending_inbox(&svc.state, id)
            .map_err(OpError::classify)?
            .into_iter()
            .find(|entry| entry.seq == seq)
            .is_some_and(|entry| entry.from.is_some())
    {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Denied,
            "cannot dismiss a cross-session or scheduled message",
        ));
    }
    abandon(svc, &session_slot, &mut guard, seq, origin.as_ref(), None)
        .map_err(OpError::classify)?;
    Ok(())
}

pub(crate) fn acquire_undo(
    svc: &Service,
    id: &str,
) -> std::result::Result<(SessionSlot, UndoFlag), OpError> {
    let session_slot = slot(&svc.registry, &svc.state, id).map_err(OpError::classify)?;
    wait_for_turn_cleanup(svc, id)?;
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
        turn_notify: svc.turn_notify.clone(),
    };
    svc.notify_turn_change();
    Ok((session_slot, flag))
}

pub(crate) fn redo(svc: &Service, slot: &SessionSlot, session: &Session) -> Result<Value> {
    crate::undo::redo(
        &session.history,
        Some(&mut Decider {
            svc,
            slot,
            turn: UNDO,
            cancellation: None,
            gone: None,
            rule: svc.decisions().undo,
        }),
    )
}

pub(crate) fn revert_fork(
    svc: &Service,
    slot: &SessionSlot,
    session: &Session,
    turn: &str,
) -> Result<crate::rpc::types::SessionForkResult> {
    session.revert_fork(
        turn,
        &mut Decider {
            svc,
            slot,
            turn: UNDO,
            cancellation: None,
            gone: None,
            rule: svc.decisions().undo,
        },
    )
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
    observe(&mut session, session_slot, svc);
    let mut decider = Decider {
        svc,
        slot: session_slot,
        turn: UNDO,
        cancellation: None,
        gone: None,
        rule: svc.decisions().undo,
    };
    session.undo(&mut decider)
}

pub(crate) struct UndoFlag {
    entry: Shared,
    turn_notify: watch::Sender<u64>,
}

impl Drop for UndoFlag {
    fn drop(&mut self) {
        {
            let mut guard = self.entry.lock().unwrap();
            guard.undoing = false;
            if !guard.working {
                send_idle(&mut guard);
            }
        }
        self.turn_notify.send_modify(|v| *v = v.wrapping_add(1));
    }
}

pub(crate) fn answer_decision_op(
    svc: &Service,
    id: &str,
    decision: &str,
    reply: Reply,
) -> std::result::Result<(), OpError> {
    let session_slot = slot(&svc.registry, &svc.state, id).map_err(OpError::classify)?;
    let (receipt, result) = std::sync::mpsc::channel();
    let sent = {
        let guard = session_slot.entry.lock().unwrap();
        guard.decisions.get(decision).is_some_and(|answer| {
            answer
                .send(Some(DecisionProposal { reply, receipt }))
                .is_ok()
        })
    };
    if sent && let Ok(outcome) = result.recv() {
        return outcome;
    }
    // A competing proposal or cancellation may have won. A dropped sender
    // alone cannot distinguish that from a failed transaction.
    use crate::rpc::types::RpcErrorCode;
    if history::decision_result(&svc.state, id, decision)
        .map_err(OpError::classify)?
        .is_some()
    {
        Err(OpError::new(
            RpcErrorCode::AlreadyResolved,
            "already_resolved",
        ))
    } else {
        Err(OpError::new(RpcErrorCode::NotFound, "decision unconfirmed"))
    }
}

pub(crate) fn cancel_turn_op(
    svc: &Service,
    session_id: &str,
    turn_id: Option<&str>,
) -> std::result::Result<String, OpError> {
    let session_slot = svc.registry.lock().unwrap().get(session_id).cloned();
    if let Some(slot) = &session_slot {
        let target = {
            let guard = slot.entry.lock().unwrap();
            guard
                .active
                .clone()
                .filter(|turn| turn_id.is_none_or(|id| id == turn.id))
        };
        if let Some(turn) = target
            && turn.cancellation.cancel_by_user()
        {
            let _events = slot.event_lock.lock().unwrap();
            let mut guard = slot.entry.lock().unwrap();
            turn.accepting_steer.store(false, Ordering::Release);
            notify_decisions(&guard);
            if guard.active.as_ref().is_some_and(|cur| cur.id == turn.id) && !guard.user_paused {
                guard.user_paused = true;
                retain_foreign(svc, slot, &mut guard);
            }
            let _ = history::clear_notifies_for_turn(&svc.state, session_id, &turn.id);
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
            format!(
                "session {session_id} has no matching active turn {turn_id}, current turn {}",
                active.as_ref().map_or("none", |turn| &turn.id)
            ),
        ),
        (false, None) => OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            format!("session {session_id} has no active turn"),
        ),
    })
}

const OWNER_ENDED: &str = "所有者回合已结束";

fn canonical_or_raw(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

fn slot_matches_project_root(slot: &SessionSlot, target_root: &Path) -> bool {
    if !slot.project.is_empty() && canonical_or_raw(Path::new(&slot.project)) == target_root {
        return true;
    }
    crate::config::project_root(Path::new(&slot.workspace))
        .map(|p| canonical_or_raw(&p) == target_root)
        .unwrap_or(false)
}

fn load_session_config(svc: &Service, slot: &SessionSlot) -> Result<Config> {
    let stored = history::stored_config(&svc.state, &slot.id)?;
    Config::load_for(
        Options {
            workspace: Some(PathBuf::from(&slot.workspace)),
            state_dir: Some(svc.state.clone()),
            config: stored.config_path.or_else(|| svc.config.clone()),
            ..Default::default()
        },
        Some(CatalogUse::Turn),
    )
}

fn reload_idle_slot(svc: &Service, slot: &SessionSlot) {
    if history::held(&svc.state, &slot.id).unwrap_or(false) {
        return;
    }
    let config = match load_session_config(svc, slot) {
        Ok(config) => config,
        Err(error) => {
            tracing::warn!(
                session_id = %slot.id,
                error = %error,
                "failed to load config while refreshing session"
            );
            return;
        }
    };
    if let Err(error) = crate::agent::reload_session_snapshot(&config, &slot.id) {
        tracing::warn!(
            session_id = %slot.id,
            error = %error,
            "failed to reload session snapshot"
        );
    }
}

pub(crate) fn flush_pending_idle_reload(svc: &Service, slot: &SessionSlot) {
    let lifecycle = svc.lifecycle.lock().unwrap();
    if svc.stopping.load(Ordering::Relaxed) {
        return;
    }
    let should_reload = {
        let mut guard = slot.entry.lock().unwrap();
        if guard.pending_reload && !guard.working && !guard.undoing {
            guard.pending_reload = false;
            guard.undoing = true;
            true
        } else {
            false
        }
    };
    drop(lifecycle);
    if should_reload {
        let _flag = UndoFlag {
            entry: Arc::clone(&slot.entry),
            turn_notify: svc.turn_notify.clone(),
        };
        reload_idle_slot(svc, slot);
    }
}

fn flush_pending_session_reload(
    svc: &Service,
    slot: &SessionSlot,
    session: &mut Session,
    config: &mut Config,
) {
    let pending = {
        let mut guard = slot.entry.lock().unwrap();
        std::mem::take(&mut guard.pending_reload)
    };
    if !pending {
        return;
    }
    match load_session_config(svc, slot) {
        Ok(fresh_config) => {
            if let Err(error) = session.reload(&fresh_config) {
                tracing::warn!(
                    session_id = %slot.id,
                    error = %error,
                    "failed to apply pending reload after turn"
                );
            } else {
                *config = fresh_config;
            }
        }
        Err(error) => {
            tracing::warn!(
                session_id = %slot.id,
                error = %error,
                "failed to load config for pending reload after turn"
            );
        }
    }
}

fn flush_pending_acp_controls(
    svc: &Service,
    slot: &SessionSlot,
    session: &mut Session,
    config: &Config,
) {
    let queued: Vec<_> = {
        let mut guard = slot.entry.lock().unwrap();
        guard.pending_acp_controls.drain(..).collect()
    };
    if queued.is_empty() {
        return;
    }
    let Ok((backend, Some(profile), acp_session_id)) =
        history::session_backend(&svc.state, &slot.id)
    else {
        return;
    };
    if backend != "acp" {
        return;
    }
    for op in queued {
        if let Err(err) = run_acp_control(
            svc,
            config,
            session,
            &profile,
            acp_session_id.as_deref(),
            op,
        ) {
            let _ = session.record_event_in(
                "control",
                "session_notice",
                &json!({"text": format!("回合结束后应用已排队 ACP 配置失败：{}", err.message), "level": "error"}),
            );
            if let Some(options) = acp_config_options(svc, &slot.id) {
                let _ = session.record_event_in(
                    "control",
                    "acp_config_updated",
                    &json!({"options":options}),
                );
            }
        }
    }
}

/// Refresh all open sessions belonging to `root` after a project trust change.
/// Idle sessions reload immediately; busy sessions are marked `pending_reload`
/// so they reload cleanly at the end of their active turn.
pub(crate) fn refresh_sessions_for_project_root(svc: &Service, root: &std::path::Path) {
    let target_root = canonical_or_raw(root);
    refresh_matching_sessions(svc, |slot| slot_matches_project_root(slot, &target_root));
}

pub(crate) fn refresh_default_trust(
    svc: &Service,
    before: &praxis_policy::trust::WorkspacePolicy,
    after: &praxis_policy::trust::WorkspacePolicy,
) {
    refresh_matching_sessions(svc, |slot| {
        let root = Path::new(&slot.project);
        before.status(root) != after.status(root)
    });
}

fn refresh_matching_sessions(svc: &Service, matches: impl Fn(&SessionSlot) -> bool) {
    let slots: Vec<SessionSlot> = svc
        .registry
        .lock()
        .unwrap()
        .values()
        .filter(|slot| matches(slot))
        .cloned()
        .collect();
    for session_slot in slots {
        let lifecycle = svc.lifecycle.lock().unwrap();
        if svc.stopping.load(Ordering::Relaxed) {
            return;
        }
        let reload_now = {
            let mut guard = session_slot.entry.lock().unwrap();
            if guard.working || guard.undoing {
                guard.pending_reload = true;
                false
            } else {
                guard.undoing = true;
                true
            }
        };
        drop(lifecycle);
        if reload_now {
            {
                let _flag = UndoFlag {
                    entry: Arc::clone(&session_slot.entry),
                    turn_notify: svc.turn_notify.clone(),
                };
                reload_idle_slot(svc, &session_slot);
            }
            for _ in 0..4 {
                let pending = {
                    let guard = session_slot.entry.lock().unwrap();
                    guard.pending_reload && !guard.working && !guard.undoing
                };
                if !pending {
                    break;
                }
                flush_pending_idle_reload(svc, &session_slot);
            }
        }
    }
}

fn delegation_parent(svc: &Service, id: &str) -> std::result::Result<SessionSlot, OpError> {
    let parent = slot(&svc.registry, &svc.state, id).map_err(OpError::classify)?;
    if parent.is_subagent() {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Denied,
            "nested delegation is not allowed",
        ));
    }
    Ok(parent)
}

fn running_children(svc: &Service, project: &str) -> u32 {
    let target = canonical_or_raw(Path::new(project));
    svc.registry
        .lock()
        .unwrap()
        .values()
        .filter(|slot| {
            slot.is_subagent()
                && canonical_or_raw(Path::new(&slot.project)) == target
                && slot.entry.lock().unwrap().working
        })
        .count() as u32
}

fn child_running(svc: &Service, id: &str) -> bool {
    svc.registry
        .lock()
        .unwrap()
        .get(id)
        .is_some_and(|slot| slot.entry.lock().unwrap().working)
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
        Some(_)
            if history::is_fork_of(&svc.state, caller, target).map_err(OpError::classify)? =>
        {
            Ok(())
        }
        Some(_) => Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Denied,
            format!("session {target} is not a child of this session"),
        )),
    }
}

fn classify_spawn(error: impl std::fmt::Display) -> OpError {
    let message = error.to_string();
    if message.contains("not a git repository") || message.contains("no commit to start") {
        OpError::new(crate::rpc::types::RpcErrorCode::Invalid, message)
    } else {
        OpError::classify(message)
    }
}

fn worktree_notice(svc: &Service, id: &str, workspace: &str) -> String {
    let Ok(Some((branch, base))) = history::worktree_tip(&svc.state, id) else {
        return String::new();
    };
    format_worktree_notice(workspace, &branch, &base)
}

pub(crate) fn format_worktree_notice(workspace: &str, branch: &str, base: &str) -> String {
    let count = match crate::worktree::commits_since(Path::new(workspace), base) {
        Ok(count) => count.to_string(),
        Err(error) => error.to_string(),
    };
    format!("\nworktree {branch}\ncommits {count}")
}

fn check_worktree_removable(
    state: &Path,
    parent: &Path,
    dest: &Path,
    branch: &str,
    base: Option<&str>,
    force: bool,
) -> std::result::Result<(), OpError> {
    use crate::rpc::types::RpcErrorCode;
    let jobs = crate::worktree::occupants(state, dest).map_err(OpError::classify)?;
    if !jobs.is_empty() {
        return Err(OpError::new(
            RpcErrorCode::Busy,
            format!("worktree in use by jobs {}", serde_json::Value::Array(jobs)),
        ));
    }
    if !force {
        if crate::worktree::dirty(dest)
            .map_err(|error| OpError::new(RpcErrorCode::Invalid, error.to_string()))?
        {
            return Err(OpError::new(
                RpcErrorCode::Invalid,
                "worktree has uncommitted changes",
            ));
        }
        let ahead = crate::worktree::commits_ahead(parent, branch)
            .map_err(|error| OpError::new(RpcErrorCode::Invalid, error.to_string()))?;
        if ahead > 0 {
            return Err(OpError::new(
                RpcErrorCode::Invalid,
                "branch has commits not in the parent workspace",
            ));
        }
        let head_ahead = crate::worktree::head_commits_ahead(dest, parent, base)
            .map_err(|error| OpError::new(RpcErrorCode::Invalid, error.to_string()))?;
        if head_ahead > 0 {
            return Err(OpError::new(
                RpcErrorCode::Invalid,
                "worktree HEAD has commits not in the parent workspace",
            ));
        }
    }
    Ok(())
}

pub(crate) fn worktree_remove_op(
    svc: &Service,
    session: &str,
    force: bool,
) -> std::result::Result<(), OpError> {
    use crate::rpc::types::RpcErrorCode;
    let (session_slot, flag) = acquire_undo(svc, session)?;
    let result: std::result::Result<(), OpError> = (|| {
        let record = history::worktree_record(&svc.state, session)
            .map_err(OpError::classify)?
            .ok_or_else(|| {
                OpError::new(RpcErrorCode::NotFound, format!("unknown session {session}"))
            })?;
        let Some(branch) = record.branch else {
            return Err(OpError::new(
                RpcErrorCode::Invalid,
                "session has no worktree",
            ));
        };
        let parent_ws = match record.parent.as_deref() {
            Some(parent) => history::workspace(&svc.state, parent)
                .map_err(OpError::classify)?
                .ok_or_else(|| {
                    OpError::new(RpcErrorCode::NotFound, format!("unknown session {parent}"))
                })?,
            None => history::project(&svc.state, session)
                .map_err(OpError::classify)?
                .ok_or_else(|| {
                    OpError::new(
                        RpcErrorCode::Invalid,
                        "worktree session has no parent or project",
                    )
                })?,
        };
        let base = history::worktree_tip(&svc.state, session)
            .map_err(OpError::classify)?
            .map(|(_, base)| base);
        let dest = PathBuf::from(&record.workspace);
        let parent_path = Path::new(&parent_ws);
        check_worktree_removable(
            &svc.state,
            parent_path,
            &dest,
            &branch,
            base.as_deref(),
            force,
        )?;
        session_slot.kernels.lock().unwrap().clear();
        close_acp_session(svc, session);
        crate::worktree::remove(parent_path, &dest, force)
            .map_err(|error| OpError::new(RpcErrorCode::Failed, error.to_string()))?;
        history::clear_worktree(&svc.state, &record.workspace, &parent_ws)
            .map_err(OpError::classify)?;
        if let Some(slot) = svc.registry.lock().unwrap().get_mut(session) {
            slot.workspace = parent_ws;
        }
        Ok(())
    })();
    drop(flag);
    flush_pending_idle_reload(svc, &session_slot);
    result
}

/// The limits `agent.spawn` applies to a model fork; `starts_work` is true when it has a prompt.
pub(crate) fn require_fork(
    svc: &Service,
    caller: &str,
    starts_work: bool,
) -> std::result::Result<(), OpError> {
    let project = delegation_parent(svc, caller)?.project;
    if !starts_work {
        return Ok(());
    }
    let agents = svc.agents();
    if agents.max_unattended_wakes == Some(0) {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Limit,
            "max_unattended_wakes 0 forbids a fork with a prompt",
        ));
    }
    let max = agents.max_running;
    if let Some(max) = max
        && running_children(svc, &project) >= max
    {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Limit,
            format!("max_running {max} reached"),
        ));
    }
    let wake_limit = agents.max_wake_depth;
    if let Some(wake_limit) = wake_limit
        && sender_depth(svc, caller) >= wake_limit
    {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Limit,
            format!("max_wake_depth {wake_limit} reached"),
        ));
    }
    Ok(())
}

pub(crate) fn agent_spawn_op(
    svc: &Service,
    params: crate::rpc::types::AgentSpawnParams,
) -> std::result::Result<String, OpError> {
    let caller = params.session_id.as_str();
    let parent_turn = params.turn_id.as_str();
    let prompt = params.prompt.as_str();
    let detach = params.detach.unwrap_or(false);
    let worktree = params.worktree.unwrap_or(false);
    let group = params.group.as_deref();
    let notify = params.notify;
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
    let name = params.name.as_deref().filter(|name| !name.is_empty());
    let model = params.model.filter(|model| !model.is_empty());
    let effort = params.effort.filter(|effort| !effort.is_empty());
    let profile = params
        .profile
        .as_deref()
        .map(str::trim)
        .filter(|profile| !profile.is_empty());
    let requested_mode = params
        .mode
        .as_deref()
        .map(str::trim)
        .filter(|mode| !mode.is_empty())
        .map(|raw| {
            Mode::parse(raw)
                .map_err(|e| OpError::new(crate::rpc::types::RpcErrorCode::Invalid, e.to_string()))
        })
        .transpose()?;
    let parent = delegation_parent(svc, caller)?;
    let project = parent.project;
    let holder_turn =
        active_sender_turn(svc, caller).filter(|active| active.as_str() == parent_turn);
    if let Some(name) = name
        && history::name_taken(&svc.state, name).map_err(OpError::classify)?
    {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            format!("name {name} is already in use"),
        ));
    }
    let parent_path = PathBuf::from(&parent.workspace);
    let parent_cfg = history::stored_config(&svc.state, caller).map_err(OpError::classify)?;
    let config = Config::load_for(
        Options {
            workspace: Some(parent_path.clone()),
            state_dir: Some(svc.state.clone()),
            config: parent_cfg.config_path.clone(),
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
    let agents = svc.agents();
    let max = agents.max_running;
    if let Some(max) = max
        && running_children(svc, &project) >= max
    {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Limit,
            format!("max_running {max} reached"),
        ));
    }
    let parent_depth = sender_depth(svc, caller);
    let wake_limit = agents.max_wake_depth;
    if let Some(wake_limit) = wake_limit
        && parent_depth >= wake_limit
    {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Limit,
            format!("max_wake_depth {wake_limit} reached"),
        ));
    }
    let group_name = spawn_group_name(svc, caller, group)?;
    if let Some(profile) = profile
        && config.agents.acp_profile(profile).is_none()
    {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            format!("unknown ACP agent profile: {profile}"),
        ));
    }
    let expired = || {
        OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            "agent.spawn requires an active parent turn unless detached",
        )
    };
    let owner = if detach {
        None
    } else {
        let guard = parent.entry.lock().unwrap();
        Some(
            guard
                .active
                .as_ref()
                .filter(|t| t.id == parent_turn)
                .cloned()
                .ok_or_else(expired)?,
        )
    };
    let mut session = match crate::agent::open_spawned(
        &config,
        caller,
        name,
        model.clone(),
        effort.clone(),
        requested_mode,
        profile.is_none(),
        worktree,
    ) {
        Ok(session) => session,
        Err(error) => return Err(classify_spawn(error)),
    };
    let id = session.id().to_owned();
    let mut acp_handle: Option<Arc<crate::acp_client::AcpSessionHandle>> = None;
    let lifecycle = if let Some(profile) = profile {
        if let Err(error) = history::set_session_backend(&svc.state, &id, "acp", Some(profile)) {
            session.abandon(&parent_path, worktree);
            return Err(OpError::classify(error));
        }
        let child_ws = session.workspace().to_path_buf();
        let mut spec = match config.agents.resolve_acp_launch(profile, child_ws.clone()) {
            Ok(spec) => spec,
            Err(error) => {
                session.abandon(&parent_path, worktree);
                return Err(OpError::classify(error));
            }
        };
        if let Some(ms) = params.acp_connect_ms {
            spec.timeouts.acp_connect_ms = ms;
        }
        if let Some(ms) = params.acp_idle_ms {
            spec.timeouts.acp_idle_ms = ms;
        }
        if let Some(ms) = params.acp_commands_ms {
            spec.timeouts.acp_commands_ms = ms;
        }
        if let Some(ms) = params.acp_compact_ms {
            spec.timeouts.acp_compact_ms = ms;
        }
        enrich_acp_launch_spec(svc, &mut spec, &id, &child_ws);
        let child_mode = history::session_mode(&svc.state, &id).unwrap_or(Mode::Build);
        let child_perms = history::session_permissions(&svc.state, &id)
            .ok()
            .flatten()
            .unwrap_or_else(|| config.sandbox.permissions());
        // Release global lifecycle lock before spawning and handshaking with the external ACP child.
        drop(lifecycle);
        let handle = match acp_runtime().block_on(
            crate::acp_client::AcpSessionHandle::connect_with_services(
                spec,
                None,
                owner.as_ref().map(|turn| turn.cancellation.clone()),
                acp_permissions(svc, &id, &config),
            ),
        ) {
            Ok(handle) => Arc::new(handle),
            Err(error) => {
                session.abandon(&parent_path, worktree);
                return Err(OpError::new(crate::rpc::types::RpcErrorCode::Failed, error));
            }
        };
        let kind = crate::acp_client::AcpAgentKind::detect(handle.agent_name(), Some(profile));
        if let Err(err) =
            sync_acp_handle_permissions(svc, &handle, &id, kind, &child_perms, child_mode, false)
        {
            tracing::warn!(
                profile = %profile,
                session_id = %id,
                error = %err,
                "failed to sync inherited permissions on spawned ACP agent"
            );
        }
        if let Some(mode) = requested_mode {
            match apply_acp_handle_mode(svc, &config, &handle, profile, &id, kind, mode) {
                Ok((_, synced)) => {
                    if let Some(preset) = synced
                        && let Ok(perms) = Permissions::parse(&preset)
                    {
                        let _ = session.run_control(&config, perms.into());
                    }
                }
                Err(err) => {
                    tracing::warn!(
                        profile = %profile,
                        session_id = %id,
                        mode = %mode.as_str(),
                        error = %err.message,
                        "failed to apply initial mode on spawned ACP agent"
                    );
                }
            }
        }
        apply_acp_model_and_effort(&handle, profile, &id, model.as_deref(), effort.as_deref());
        let lifecycle = svc.lifecycle.lock().unwrap();
        if svc.stopping.load(Ordering::Relaxed) {
            drop(lifecycle);
            acp_runtime().block_on(handle.close());
            session.abandon(&parent_path, worktree);
            return Err(OpError::new(
                crate::rpc::types::RpcErrorCode::Failed,
                "daemon is stopping",
            ));
        }
        if let Some(max) = max
            && running_children(svc, &project) >= max
        {
            drop(lifecycle);
            acp_runtime().block_on(handle.close());
            session.abandon(&parent_path, worktree);
            return Err(OpError::new(
                crate::rpc::types::RpcErrorCode::Limit,
                format!("max_running {max} reached"),
            ));
        }
        if let Err(error) = history::set_acp_session_id(&svc.state, &id, handle.acp_session_id()) {
            drop(lifecycle);
            acp_runtime().block_on(handle.close());
            session.abandon(&parent_path, worktree);
            return Err(OpError::classify(error));
        }
        persist_acp_config_if_changed(&svc.state, &mut session, "control", &handle);
        acp_handle = Some(handle);
        lifecycle
    } else {
        lifecycle
    };
    let cleanup_spawn =
        |session: Session, handle: Option<Arc<crate::acp_client::AcpSessionHandle>>| {
            if let Some(handle) = handle {
                acp_runtime().block_on(handle.close());
            }
            session.abandon(&parent_path, worktree);
        };
    let stored_name = match session.name() {
        Ok(name) => name,
        Err(error) => {
            cleanup_spawn(session, acp_handle);
            return Err(OpError::classify(error));
        }
    };
    let assigned = match set_spawn_group(svc, &id, group_name.as_deref()) {
        Ok(name) => name,
        Err(error) => {
            cleanup_spawn(session, acp_handle);
            return Err(error);
        }
    };
    let turn = match session.next_turn() {
        Ok(turn) => Turn::new(
            turn,
            acp_handle.as_ref().is_none_or(|h| h.supports_steer()),
            parent_depth + 1,
        ),
        Err(error) => {
            cleanup_spawn(session, acp_handle);
            return Err(OpError::classify(error));
        }
    };
    if let Some(owner) = owner {
        let mut children = owner.children.lock().unwrap();
        let Some(list) = children
            .as_mut()
            .filter(|_| !owner.cancellation.is_cancelled())
        else {
            drop(children);
            cleanup_spawn(session, acp_handle);
            return Err(expired());
        };
        list.push(Arc::downgrade(&turn));
    }
    let session_slot = match slot(&svc.registry, &svc.state, &id) {
        Ok(slot) => slot,
        Err(error) => {
            cleanup_spawn(session, acp_handle);
            return Err(OpError::classify(error));
        }
    };
    session.set_event_lock(Arc::clone(&session_slot.event_lock));
    let mut payload = json!({
        "childSessionId": id,
        "task": task_title(prompt),
        "name": stored_name,
        "detached": detach,
    });
    if let Some(profile) = profile {
        payload["backend"] = json!("acp");
        payload["backend_profile"] = json!(profile);
    }
    if let Ok(parent_slot) = slot(&svc.registry, &svc.state, caller) {
        let _events = parent_slot.event_lock.lock().unwrap();
        let mut guard = parent_slot.entry.lock().unwrap();
        match history::publish(
            &svc.state,
            caller,
            parent_turn,
            "agent_spawned",
            &payload,
            |event| {
                notify_watchers(
                    caller,
                    &parent_slot.workspace,
                    &parent_slot.project,
                    &svc.watchers,
                    event,
                )
            },
        ) {
            Ok(event) => send_event(&mut guard, &event),
            Err(error) => {
                drop(guard);
                drop(_events);
                cleanup_spawn(session, acp_handle);
                return Err(OpError::classify(error));
            }
        }
    }
    if let Some(handle) = acp_handle {
        svc.acp_sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.clone(), handle);
    }
    {
        let mut guard = session_slot.entry.lock().unwrap();
        guard.active = Some(Arc::clone(&turn));
        guard.working = true;
    }
    svc.notify_turn_change();
    observe(&mut session, &session_slot, svc);
    drop(lifecycle);
    let child_turn = turn.id.clone();
    if let Some(name) = &assigned {
        publish_on(
            svc,
            &id,
            &child_turn,
            "group_changed",
            &json!({"session_id": id, "group": name}),
        );
    }
    if notify != Some(false) {
        let _ = history::insert_notify(
            &svc.state,
            history::NewNotify {
                automatic: notify.is_none(),
                holder: caller,
                depth: parent_depth,
                target: &id,
                source_seq: None,
                turn_id: Some(&child_turn),
                holder_turn: holder_turn.as_deref(),
            },
        );
    }
    let work = Work {
        op: TurnOp::Message(prompt.to_owned()),
        images: Vec::new(),
        source_seq: None,
        origin: None,
        from: Some(caller.to_owned()),
        from_name: session_name(svc, caller),
        surface: None,
        injected: Vec::new(),
        turn,
    };
    let svc_clone = svc.clone();
    thread::spawn(move || drive(session, config, session_slot, work, svc_clone));
    Ok(id)
}

/// The group a spawn will join, recorded before the child row exists.
/// `None` leaves the child ungrouped.
fn spawn_group_name(
    svc: &Service,
    caller: &str,
    requested: Option<&str>,
) -> std::result::Result<Option<String>, OpError> {
    match requested.map(str::trim).filter(|name| !name.is_empty()) {
        Some(name) => {
            history::ensure_group(&svc.state, name, caller).map_err(OpError::classify)?;
            // An existing group admits a spawn only from its creator or a member.
            require_group(svc, caller, name)?;
            Ok(Some(name.to_owned()))
        }
        None => history::session_group(&svc.state, caller).map_err(OpError::classify),
    }
}

fn set_spawn_group(
    svc: &Service,
    child: &str,
    name: Option<&str>,
) -> std::result::Result<Option<String>, OpError> {
    let Some(name) = name else {
        return Ok(None);
    };
    history::set_group(&svc.state, child, name).map_err(OpError::classify)?;
    Ok(Some(name.to_owned()))
}

pub(crate) struct GroupDelivery {
    pub session_id: String,
    pub seq: i64,
    pub duplicate: bool,
}

pub(crate) struct GroupWaitView {
    pub idle: Vec<String>,
    pub working: Vec<String>,
}

fn require_group(
    svc: &Service,
    caller: &str,
    name: &str,
) -> std::result::Result<Vec<history::GroupMember>, OpError> {
    if name.is_empty() {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            "group needs a name",
        ));
    }
    let Some(creator) = history::group_creator(&svc.state, name).map_err(OpError::classify)? else {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::NotFound,
            format!("unknown group {name}"),
        ));
    };
    let members = history::group_members(&svc.state, name).map_err(OpError::classify)?;
    if !caller.is_empty() && caller != creator && !members.iter().any(|member| member.id == caller)
    {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Denied,
            "only a member or the creator can use this group",
        ));
    }
    if let Some(ws) = history::bot_workspace(&svc.state, caller).map_err(OpError::classify)?
        && members.iter().any(|member| member.workspace != ws)
    {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Denied,
            "group includes another workspace",
        ));
    }
    Ok(members)
}

pub(crate) fn group_get_op(
    svc: &Service,
    caller: &str,
    name: &str,
) -> std::result::Result<(String, String), OpError> {
    if name.is_empty() {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            "group needs a name",
        ));
    }
    history::ensure_group(&svc.state, name, caller).map_err(OpError::classify)?;
    let creator = history::group_creator(&svc.state, name)
        .map_err(OpError::classify)?
        .ok_or_else(|| {
            OpError::new(
                crate::rpc::types::RpcErrorCode::NotFound,
                format!("unknown group {name}"),
            )
        })?;
    Ok((name.to_owned(), creator))
}

pub(crate) fn group_add_op(
    svc: &Service,
    caller: &str,
    name: &str,
    raw_target: &str,
) -> std::result::Result<(), OpError> {
    require_group(svc, caller, name)?;
    let target = caller_target_op(svc, caller, raw_target)?;
    history::set_group(&svc.state, &target, name).map_err(OpError::classify)?;
    publish_on(
        svc,
        &target,
        "inbox",
        "group_changed",
        &json!({"session_id": target, "group": name}),
    );
    svc.notify_group_change();
    Ok(())
}

pub(crate) fn group_members_op(
    svc: &Service,
    caller: &str,
    name: &str,
) -> std::result::Result<Vec<Value>, OpError> {
    let members = require_group(svc, caller, name)?;
    let mut rows = Vec::new();
    for member in members {
        rows.push(
            history::describe_agent(
                &svc.state,
                &member.id,
                member.name.as_deref(),
                child_running(svc, &member.id),
                None,
            )
            .map_err(OpError::classify)?,
        );
    }
    Ok(rows)
}

pub(crate) fn group_list_op(
    svc: &Service,
) -> std::result::Result<Vec<history::GroupInfo>, OpError> {
    history::list_groups(&svc.state).map_err(OpError::classify)
}

fn expand_address(
    svc: &Service,
    name: &str,
    to: &str,
    caller: &str,
    members: &[history::GroupMember],
) -> std::result::Result<Vec<String>, OpError> {
    let running = if to == "@all" || to == format!("@{name}") {
        None
    } else if to == "@idle" {
        Some(false)
    } else if to == "@running" {
        Some(true)
    } else {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            format!("unknown group address {to}"),
        ));
    };
    Ok(members
        .iter()
        .filter(|member| {
            member.id != caller && running.is_none_or(|want| child_running(svc, &member.id) == want)
        })
        .map(|member| member.id.clone())
        .collect())
}

fn user_deliver(
    svc: &Service,
    target: &str,
    text: &str,
    how: &str,
) -> std::result::Result<(i64, bool), OpError> {
    match how {
        "queue" => {
            let workspace = history::workspace(&svc.state, target)
                .map_err(OpError::classify)?
                .ok_or_else(|| {
                    OpError::new(
                        crate::rpc::types::RpcErrorCode::NotFound,
                        format!("unknown session {target}"),
                    )
                })?;
            let stored = history::stored_config(&svc.state, target).map_err(OpError::classify)?;
            let (seq, _) = queue_op(
                svc,
                target,
                text,
                Vec::new(),
                None,
                false,
                false,
                Options {
                    workspace: Some(PathBuf::from(workspace)),
                    state_dir: Some(svc.state.clone()),
                    config: stored.config_path,
                    ..Default::default()
                },
                None,
                None,
                None,
                |_, _| Value::Null,
            )?;
            Ok((seq, false))
        }
        "steer" => {
            let (_, seq, _) = steer_op(
                svc,
                target,
                text,
                Vec::new(),
                None,
                None,
                false,
                None,
                None,
                |_, _, _| Value::Null,
            )?;
            Ok((seq, false))
        }
        "redirect" => {
            let (_, seq) = redirect_op(
                svc,
                target,
                text,
                Vec::new(),
                None,
                None,
                false,
                None,
                None,
                None,
                |_, _| Value::Null,
            )?;
            Ok((seq, false))
        }
        _ => Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            "how must be queue, steer or redirect",
        )),
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn group_send_op(
    svc: &Service,
    caller: &str,
    name: &str,
    to: &str,
    text: &str,
    how: &str,
    notify: Option<bool>,
    origin: Option<Value>,
) -> std::result::Result<Vec<GroupDelivery>, OpError> {
    if text.trim().is_empty() {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            "group.send needs text",
        ));
    }
    if !matches!(how, "queue" | "steer" | "redirect" | "inject") {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            "how must be queue, steer, redirect or inject",
        ));
    }
    let members = require_group(svc, caller, name)?;
    let targets = expand_address(svc, name, to, caller, &members)?;
    let mut sent = Vec::new();
    for target in targets {
        let (seq, duplicate) = if caller.is_empty() {
            user_deliver(svc, &target, text, how)?
        } else {
            let (_, posted) = session_send_op(
                svc,
                caller,
                &target,
                text,
                how,
                notify,
                origin.as_ref(),
                None,
            )?;
            (posted.seq, posted.duplicate)
        };
        sent.push(GroupDelivery {
            session_id: target,
            seq,
            duplicate,
        });
    }
    if !sent.is_empty() {
        svc.notify_group_change();
    }
    Ok(sent)
}

pub(crate) fn group_wait_view(
    svc: &Service,
    caller: &str,
    name: &str,
) -> std::result::Result<GroupWaitView, OpError> {
    let members = require_group(svc, caller, name)?;
    let mut idle = Vec::new();
    let mut working = Vec::new();
    for member in members {
        if member.id == caller {
            continue;
        }
        if child_running(svc, &member.id) {
            working.push(member.id);
        } else {
            idle.push(member.id);
        }
    }
    Ok(GroupWaitView { idle, working })
}

pub(crate) fn group_cancel_op(
    svc: &Service,
    caller: &str,
    name: &str,
) -> std::result::Result<Vec<String>, OpError> {
    let members = require_group(svc, caller, name)?;
    let mut cancelled = Vec::new();
    for member in members {
        if member.id != caller && cancel_running_turn(svc, &member.id, None).is_ok() {
            cancelled.push(member.id);
        }
    }
    if !cancelled.is_empty() {
        svc.notify_group_change();
    }
    Ok(cancelled)
}

pub(crate) fn agent_list_op(
    svc: &Service,
    caller: &str,
) -> std::result::Result<Vec<Value>, OpError> {
    let rows = history::children_of(&svc.state, caller).map_err(OpError::classify)?;
    let mut agents = Vec::new();
    for (id, name) in rows {
        let mut row = history::describe_agent(
            &svc.state,
            &id,
            name.as_deref(),
            child_running(svc, &id),
            None,
        )
        .map_err(OpError::classify)?;
        let hints = history::agent_snapshot(&svc.state, &id).map_err(OpError::classify)?;
        row.as_object_mut()
            .unwrap()
            .extend(hints.as_object().unwrap().clone());
        agents.push(row);
    }
    Ok(agents)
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

pub(crate) fn agent_reuse_op(
    svc: &Service,
    params: crate::rpc::types::AgentReuseParams,
) -> std::result::Result<String, OpError> {
    use crate::{ops::ReuseCompact, rpc::types::RpcErrorCode};
    let caller = &params.session_id;
    let id = history::resolve_session(&svc.state, &params.target).map_err(OpError::classify)?;
    require_child_op(svc, caller, &id)?;
    if params.prompt.as_ref().is_some_and(|p| p.trim().is_empty()) {
        return Err(OpError::new(
            RpcErrorCode::Invalid,
            "reuse prompt cannot be empty",
        ));
    }
    if params.compact != ReuseCompact::Always
        && (params.prompt.is_none() || params.instructions.is_some())
    {
        return Err(OpError::new(
            RpcErrorCode::Invalid,
            "compaction instructions or compact-only requests require always",
        ));
    }
    wait_for_turn_cleanup(svc, &id)?;
    let turn = sender_turn(svc, caller);
    let send = AgentSend {
        text: params.prompt.as_deref().unwrap_or_default(),
        how: "queue",
        from: caller,
        from_name: session_name(svc, caller),
        sender_depth: sender_depth(svc, caller),
        sender_turn: &turn,
        callback: false,
        retain_when_idle: false,
        notify: params.notify,
        question_id: None,
        origin: None,
        claim_due_schedule: None,
    };
    post_queue_inner(svc, &id, &send, Some(&params), None).map_err(OpError::classify)?;
    Ok(id)
}

pub(crate) fn agent_send_op(
    svc: &Service,
    caller: &str,
    target: &str,
    text: &str,
    how: &str,
    notify: Option<bool>,
    turn_id: Option<&str>,
) -> std::result::Result<(String, Posted), OpError> {
    if text.trim().is_empty() {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            "agent.send needs text",
        ));
    }
    if !matches!(how, "queue" | "steer" | "redirect" | "inject") {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            "how must be queue, steer, redirect or inject",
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
    let posted = post_to_turn(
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
            question_id: None,
            origin: None,
            claim_due_schedule: None,
        },
        turn_id,
    )
    .map_err(OpError::classify)?;
    Ok((dest, posted))
}

fn check_target_turn(id: &str, expected: Option<&str>, active: Option<&Arc<Turn>>) -> Result<()> {
    if let Some(expected) = expected
        && active.is_none_or(|turn| turn.id != expected)
    {
        let current = active.map_or("none", |turn| turn.id.as_str());
        return Err(format!(
            "session {id} has no matching active turn {expected}, current turn {current}"
        )
        .into());
    }
    Ok(())
}

fn cancel_running_turn(
    svc: &Service,
    target: &str,
    turn_id: Option<&str>,
) -> std::result::Result<(), OpError> {
    let slot = svc.registry.lock().unwrap().get(target).cloned();
    let active = slot
        .as_ref()
        .and_then(|slot| slot.entry.lock().unwrap().active.clone());
    check_target_turn(target, turn_id, active.as_ref()).map_err(OpError::classify)?;
    if let Some(turn) = active
        && turn.cancellation.cancel()
    {
        turn.accepting_steer.store(false, Ordering::Release);
        let _ = history::clear_notifies_for_turn(&svc.state, target, &turn.id);
        if let Some(slot) = slot {
            notify_decisions(&slot.entry.lock().unwrap());
        }
        Ok(())
    } else {
        Err(OpError::new(
            RpcErrorCode::Invalid,
            format!("session {target} has no active turn"),
        ))
    }
}

pub(crate) fn agent_cancel_op(
    svc: &Service,
    caller: &str,
    target: &str,
    turn_id: Option<&str>,
) -> std::result::Result<(), OpError> {
    require_child_op(svc, caller, target)?;
    cancel_running_turn(svc, target, turn_id)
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
    notify: Option<bool>,
    /// Set when this send is a question. The inbox event carries the id.
    question_id: Option<&'a str>,
    /// The remote origin a group send came from.
    origin: Option<&'a Value>,
    /// Due schedule to claim atomically inside `post_message`.
    claim_due_schedule: Option<&'a history::ScheduleRow>,
}

pub(crate) struct Posted {
    pub(crate) seq: i64,
    pub(crate) duplicate: bool,
    retained: bool,
    /// Turn this send is bound to, when it already has one.
    turn_id: Option<String>,
    /// Fire the notify immediately with this body. A steer that meets an open decision.
    poke: Option<String>,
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

/// The turn a session is running right now, without a historical fallback.
fn active_sender_turn(svc: &Service, id: &str) -> Option<String> {
    svc.registry.lock().unwrap().get(id).and_then(|slot| {
        slot.entry
            .lock()
            .unwrap()
            .active
            .as_ref()
            .map(|turn| turn.id.clone())
    })
}

fn sender_turn(svc: &Service, id: &str) -> String {
    if let Some(active) = active_sender_turn(svc, id) {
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
    if !send.callback
        && send.question_id.is_none()
        && !send.from.starts_with("schedule:")
        && send.from != "auto"
    {
        payload["sender_managed"] = json!(true);
    }
    if send.callback && send.from != "auto" && !send.sender_turn.is_empty() {
        payload["reminder_turn"] = json!(send.sender_turn);
    }
    if let Some(name) = &send.from_name {
        payload["from_name"] = json!(name);
    }
    if let Some(turn) = target_turn {
        payload["target_turn"] = json!(turn);
    }
    if let Some(id) = send.question_id {
        payload["kind"] = json!("question");
        payload["question_id"] = json!(id);
    }
    if let Some(origin) = send.origin {
        payload["origin"] = origin.clone();
    }
    if let Some(due) = send.claim_due_schedule {
        payload["schedule_id"] = json!(&due.id);
        payload["scheduled_at"] = json!(due.next_at);
        payload["schedule_version"] = json!(due.version);
    }
    payload
}

fn inbox_message(seq: i64, send: &AgentSend<'_>, depth: u32) -> InboxMessage {
    InboxMessage {
        seq,
        images: Vec::new(),
        text: send.text.to_owned(),
        origin: send.origin.cloned(),
        from: Some(send.from.to_owned()),
        from_name: send.from_name.clone(),
        depth,
        how: send.how.to_owned(),
        todo: None,
        mode: None,
        sandbox: None,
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
    svc.agents()
        .max_wake_depth
        .is_some_and(|limit| send.sender_depth >= limit)
}

fn claim_or_append_send(
    svc: &Service,
    slot: &SessionSlot,
    guard: &mut Entry,
    send: &AgentSend<'_>,
    kind: &str,
    payload: Value,
) -> Result<Option<history::Event>> {
    if let Some(due) = send.claim_due_schedule {
        let Some(event) =
            history::claim_schedule_and_publish(&svc.state, due, kind, &payload, |event| {
                notify_watchers(
                    &slot.id,
                    &slot.workspace,
                    &slot.project,
                    &svc.watchers,
                    event,
                )
            })?
        else {
            return Ok(None);
        };
        send_event(guard, &event);
        match history::delivery_gate_for_event(&svc.state, event.seq)? {
            history::DeliveryGate::Cancelled(reason) => {
                reject_scheduled_event(svc, slot, guard, event.seq, &reason)?;
                Ok(None)
            }
            _ => Ok(Some(event)),
        }
    } else {
        Ok(Some(append_inbox(
            svc, slot, guard, "inbox", kind, payload, None, None,
        )?))
    }
}

/// Record why a scheduled delivery can no longer start and hide its inbox
/// event permanently so it also never revives after a restart.
fn reject_scheduled_event(
    svc: &Service,
    slot: &SessionSlot,
    guard: &mut Entry,
    event_seq: i64,
    reason: &str,
) -> Result<()> {
    let event = history::reject_schedule_delivery(&svc.state, &slot.id, event_seq, reason)?;
    tracing::info!(
        session_id = %slot.id,
        delivery_seq = event_seq,
        reason = %reason,
        "scheduled delivery revoked"
    );
    send_event(guard, &event);
    Ok(())
}

/// Keep a message for the user without starting or queueing a turn.
fn retain_send(
    svc: &Service,
    slot: &SessionSlot,
    guard: &mut Entry,
    send: &AgentSend<'_>,
    depth: u32,
) -> Result<Posted> {
    let mut payload = send_payload(send, depth, Some("inbox"));
    payload["paused"] = json!(true);
    let Some(event) = claim_or_append_send(svc, slot, guard, send, kind_of(send.how), payload)?
    else {
        return Ok(noop_posted());
    };
    Ok(Posted {
        seq: event.seq,
        duplicate: false,
        retained: true,
        turn_id: None,
        poke: None,
    })
}

fn publish_unattended_limit(svc: &Service, slot: &SessionSlot, guard: &mut Entry) -> Result<()> {
    let event = history::publish(
        &svc.state,
        &slot.id,
        "inbox",
        "unattended_limit",
        &json!({"text": "已达无人值守上限"}),
        |event| {
            notify_watchers(
                &slot.id,
                &slot.workspace,
                &slot.project,
                &svc.watchers,
                event,
            )
        },
    )?;
    send_event(guard, &event);
    Ok(())
}

/// `true` when another session may start one more turn here. At the cap, record the marker.
fn admit_unattended(svc: &Service, slot: &SessionSlot, guard: &mut Entry) -> Result<bool> {
    let max = svc.agents().max_unattended_wakes;
    let count = history::unattended_wakes(&svc.state, &slot.id)?;
    if max.is_some_and(|limit| count >= limit) {
        publish_unattended_limit(svc, slot, guard)?;
        return Ok(false);
    }
    history::set_unattended(&svc.state, &slot.id, count + 1)?;
    Ok(true)
}

fn over_unattended(svc: &Service, slot: &SessionSlot, guard: &mut Entry) -> Result<bool> {
    let count = history::unattended_wakes(&svc.state, &slot.id)?;
    if svc
        .agents()
        .max_unattended_wakes
        .is_none_or(|limit| count < limit)
    {
        return Ok(false);
    }
    publish_unattended_limit(svc, slot, guard)?;
    Ok(true)
}

/// Deliver one message from a session to a session this daemon can reach.
fn post_message(svc: &Service, id: &str, send: AgentSend<'_>) -> Result<Posted> {
    post_to_turn(svc, id, send, None)
}

fn duplicate_send(
    svc: &Service,
    id: &str,
    send: &AgentSend<'_>,
    turn_id: Option<&str>,
) -> Result<Option<Posted>> {
    if let Some((seq, retained)) = history::duplicate_pending(
        &svc.state,
        id,
        send.from,
        send.sender_turn,
        send.how,
        send.text,
        turn_id,
    )? {
        return Ok(Some(Posted {
            seq,
            duplicate: true,
            retained,
            turn_id: None,
            poke: None,
        }));
    }
    Ok(None)
}

fn post_to_turn(
    svc: &Service,
    id: &str,
    send: AgentSend<'_>,
    turn_id: Option<&str>,
) -> Result<Posted> {
    post_to_turn_with(svc, id, send, turn_id, None)
}

fn post_to_turn_with(
    svc: &Service,
    id: &str,
    send: AgentSend<'_>,
    turn_id: Option<&str>,
    callback_turn: Option<&str>,
) -> Result<Posted> {
    if history::worktree_removed(&svc.state, id)? {
        return Err(format!("session {id} worktree was removed").into());
    }
    if !matches!(send.how, "queue" | "steer" | "redirect" | "inject") {
        return Err("how must be queue, steer, redirect or inject".into());
    }
    if send.how == "queue" {
        if turn_id.is_some() {
            return Err("queue does not accept turn_id".into());
        }
        if let Some(posted) = duplicate_send(svc, id, &send, None)? {
            return Ok(posted);
        }
    }
    let mut posted = match send.how {
        "queue" => match callback_turn {
            Some(turn) => post_queue_inner(svc, id, &send, None, Some(turn))?,
            None => post_queue(svc, id, &send)?,
        },
        "steer" => post_steer(svc, id, &send, turn_id)?,
        "redirect" => post_redirect(svc, id, &send, turn_id)?,
        "inject" => post_inject(svc, id, &send, turn_id)?,
        _ => unreachable!(),
    };
    if let Some(body) = posted.poke.take()
        && let Some(turn) = posted.turn_id.as_deref()
    {
        fire_notifies(svc, id, turn, &body, None);
    }
    Ok(posted)
}

fn arm_notify(
    svc: &Service,
    id: &str,
    send: &AgentSend<'_>,
    seq: i64,
    turn_id: Option<&str>,
    holder_turn: Option<&str>,
) {
    if send.notify != Some(false) {
        let _ = history::insert_notify(
            &svc.state,
            history::NewNotify {
                automatic: send.notify.is_none(),
                holder: send.from,
                depth: send.sender_depth,
                target: id,
                source_seq: Some(seq),
                turn_id,
                holder_turn,
            },
        );
    }
}

fn publish_question_asked(
    svc: &Service,
    slot: &SessionSlot,
    guard: &mut Entry,
    send: &AgentSend<'_>,
    turn: &str,
) {
    if let Some(qid) = send.question_id {
        publish_on_locked(
            svc,
            slot,
            guard,
            turn,
            "question_asked",
            &json!({
                "question_id": qid,
                "from": send.from,
                "text": send.text,
            }),
        );
    }
}

fn queue_busy_send(
    svc: &Service,
    slot: &SessionSlot,
    guard: &mut Entry,
    id: &str,
    send: &AgentSend<'_>,
    depth: u32,
    holder_turn: Option<&str>,
) -> Result<Posted> {
    let Some(event) = claim_or_append_send(
        svc,
        slot,
        guard,
        send,
        "inbox_queued",
        send_payload(send, depth, None),
    )?
    else {
        return Ok(noop_posted());
    };
    guard.queue.push_back(inbox_message(event.seq, send, depth));
    publish_question_asked(svc, slot, guard, send, "inbox");
    arm_notify(svc, id, send, event.seq, None, holder_turn);
    Ok(Posted {
        seq: event.seq,
        duplicate: false,
        retained: false,
        turn_id: None,
        poke: None,
    })
}

fn noop_posted() -> Posted {
    Posted {
        seq: 0,
        duplicate: false,
        retained: false,
        turn_id: None,
        poke: None,
    }
}

fn post_queue(svc: &Service, id: &str, send: &AgentSend<'_>) -> Result<Posted> {
    post_queue_inner(svc, id, send, None, None)
}

fn post_queue_inner(
    svc: &Service,
    id: &str,
    send: &AgentSend<'_>,
    reuse: Option<&crate::rpc::types::AgentReuseParams>,
    callback_turn: Option<&str>,
) -> Result<Posted> {
    let depth = message_depth(send);
    let auto = send.from == "auto";
    let is_quota_park = send
        .claim_due_schedule
        .is_some_and(|due| due.purpose == crate::schedule::SchedulePurpose::QuotaPark);
    let holder_turn = active_sender_turn(svc, send.from);
    let agents = svc.agents();
    let slot = slot(&svc.registry, &svc.state, id)?;
    let lifecycle = svc.lifecycle.lock().unwrap();
    let full = agents.max_running.filter(|&limit| {
        !auto && slot.is_subagent() && running_children(svc, &slot.project) >= limit
    });
    if svc.stopping.load(Ordering::Relaxed) {
        return Err("daemon is stopping".into());
    }
    let _events = slot.event_lock.lock().unwrap();
    let mut guard = slot.entry.lock().unwrap();
    if guard.undoing {
        return Err(format!("session {id} has an undo in progress").into());
    }
    // Re-check a notification's arming turn under the holder's event and
    // entry locks. A cancel racing with the earlier fire_notifies check
    // therefore cannot leave a stale wake behind.
    if let Some(armed) = callback_turn
        && (guard
            .active
            .as_ref()
            .is_some_and(|active| active.id == armed && active.cancellation.is_cancelled())
            || history::turn_was_cancelled(&svc.state, id, armed).unwrap_or(false))
    {
        let _ = history::clear_notifies_for_turn(&svc.state, id, armed);
        return Ok(noop_posted());
    }
    if reuse.is_some() {
        if guard.working || guard.user_paused || guard.queue_paused || !guard.queue.is_empty() {
            return Err(format!("session {id} has work in progress or is paused").into());
        }
        if history::is_archived(&svc.state, id)? {
            return Err("archived session cannot be reused".into());
        }
        if history::worktree_removed(&svc.state, id)? {
            return Err(format!("session {id} worktree was removed").into());
        }
        if depth_blocked(svc, send) {
            return Err("max_wake_depth reached".into());
        }
    }
    if auto {
        // A busy session will reconsider continuation in close(). Never queue a second wake.
        if guard.working || history::is_archived(&svc.state, id)? {
            return Ok(noop_posted());
        }
        let Some(state) = history::auto_state_at(&svc.state, id)? else {
            return Ok(noop_posted());
        };
        if let Some(reason) = auto_budget_stop(&state) {
            publish_on_locked(
                svc,
                &slot,
                &mut guard,
                "auto",
                "auto_stopped",
                &json!({"reason": reason}),
            );
            return Ok(noop_posted());
        }
        if let Some(at) = next_auto_wake(&state, crate::schedule::now_millis()) {
            let (lock, ready) = &*svc.scheduler_wake;
            let mut scheduler = lock.lock().unwrap();
            scheduler.auto_wakes.insert(id.to_owned(), at);
            scheduler.woken = true;
            ready.notify_one();
            return Ok(noop_posted());
        }
    }
    if is_quota_park && guard.working {
        tracing::debug!(
            session_id = %id,
            "quota_park wake skipped; session already working"
        );
        if let Some(due) = send.claim_due_schedule {
            let _ = history::delete_due_schedule(&svc.state, &due.id, due.next_at)?;
        }
        return Ok(noop_posted());
    }
    // A child can address its parent by alias, id or group. Keep reports out of
    // the parent's turn queue, including while the parent is busy. Questions,
    // explicit callbacks and watches retain their own delivery semantics.
    let child_report = send.question_id.is_none()
        && send.claim_due_schedule.is_none()
        && !auto
        && (!send.callback || !send.sender_turn.is_empty())
        && history::identity(&svc.state, send.from)?
            .is_some_and(|(parent, _)| parent.as_deref() == Some(id));
    if child_report || (!is_quota_park && guard.user_paused) || (!auto && depth_blocked(svc, send))
    {
        return retain_send(svc, &slot, &mut guard, send, depth);
    }
    ensure_not_foreground(&svc.state, id, &guard)?;
    if guard.working || (!is_quota_park && guard.queue_paused) {
        return queue_busy_send(
            svc,
            &slot,
            &mut guard,
            id,
            send,
            depth,
            holder_turn.as_deref(),
        );
    }
    if let Some(limit) = full {
        return Err(format!("max_running {limit} reached").into());
    }
    let stored = history::stored_config(&svc.state, id)?;
    let config = Config::load_for(
        Options {
            workspace: Some(PathBuf::from(&slot.workspace)),
            state_dir: Some(svc.state.clone()),
            config: stored.config_path,
            ..Default::default()
        },
        Some(CatalogUse::Turn),
    )?;
    let mut session = Session::resume(&config, id)?;
    let unattended = if !auto && !is_quota_park {
        Some(history::unattended_wakes(&svc.state, &slot.id)?)
    } else {
        None
    };
    if unattended
        .zip(agents.max_unattended_wakes)
        .is_some_and(|(count, limit)| count >= limit)
    {
        if reuse.is_some() {
            return Err("max_unattended_wakes reached".into());
        }
        let posted = retain_send(svc, &slot, &mut guard, send, depth)?;
        if posted.seq > 0 {
            publish_unattended_limit(svc, &slot, &mut guard)?;
        }
        return Ok(posted);
    }
    if let Some(params) = reuse {
        if params.prompt.is_some() {
            session.reuse_compact = params.compact;
        }
        session.compact_instructions = params.instructions.clone();
    }
    let compact_only = reuse.is_some_and(|p| p.prompt.is_none());
    let (op, turn, source_seq, injected) = if compact_only {
        let turn = Turn::new(format!("compact-{:x}", rand::random::<u64>()), false, depth);
        (
            TurnOp::Compact {
                instructions: session.compact_instructions.take(),
            },
            turn,
            None,
            Vec::new(),
        )
    } else {
        let next_id = session.next_turn()?;
        let mut payload = send_payload(send, depth, None);
        // Only this turn knows the compaction prerequisite. A crash before
        // user_message must not turn the body into an ordinary queued send.
        if session.reuse_compact == crate::ops::ReuseCompact::Always {
            payload["paused"] = json!(true);
        }
        let Some(event) =
            claim_or_append_send(svc, &slot, &mut guard, send, "inbox_queued", payload)?
        else {
            return Ok(noop_posted());
        };
        if let history::DeliveryGate::Cancelled(reason) =
            history::start_schedule_delivery(&svc.state, event.seq)?
        {
            reject_scheduled_event(svc, &slot, &mut guard, event.seq, &reason)?;
            return Ok(noop_posted());
        }
        guard.delivering.insert(event.seq);
        let turn = Turn::new(next_id, message_steerable(svc, id), depth);
        publish_question_asked(svc, &slot, &mut guard, send, &turn.id);
        arm_notify(
            svc,
            id,
            send,
            event.seq,
            Some(&turn.id),
            holder_turn.as_deref(),
        );
        (
            TurnOp::Message(send.text.to_owned()),
            turn,
            Some(event.seq),
            guard.take_injected(),
        )
    };
    if let Some(count) = unattended {
        history::set_unattended(&svc.state, &slot.id, count + 1)?;
    }
    let turn_id = turn.id.clone();
    guard.active = Some(Arc::clone(&turn));
    guard.working = true;
    session.set_event_lock(Arc::clone(&slot.event_lock));
    drop(guard);
    drop(_events);
    observe(&mut session, &slot, svc);
    drop(lifecycle);
    svc.notify_turn_change();
    let work = Work {
        op,
        images: Vec::new(),
        source_seq,
        origin: send.origin.cloned(),
        from: Some(send.from.to_owned()),
        from_name: send.from_name.clone(),
        surface: None,
        injected,
        turn,
    };
    if is_quota_park {
        tracing::info!(
            session_id = %id,
            turn_id = %turn_id,
            delivery_seq = source_seq.unwrap_or_default(),
            "quota_park wake started turn"
        );
    }
    let svc = svc.clone();
    thread::spawn(move || drive(session, config, slot, work, svc));
    Ok(Posted {
        seq: source_seq.unwrap_or_default(),
        duplicate: false,
        retained: false,
        turn_id: Some(turn_id),
        poke: None,
    })
}

/// Client-initiated `inbox/inject`: deliver inline when an accepting turn is
/// active, otherwise buffer in `Entry.injected` without starting a turn.
#[allow(clippy::too_many_arguments)]
pub(crate) fn inject_op(
    svc: &Service,
    id: &str,
    text: &str,
    images: Vec<ImageRef>,
    origin: Option<Value>,
    claim: Option<Claim>,
    make_claim: impl FnOnce(i64, Option<&str>) -> Value,
) -> std::result::Result<(i64, Option<String>), OpError> {
    if text.trim().is_empty() {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            "inject message cannot be empty",
        ));
    }
    if history::worktree_removed(&svc.state, id).map_err(OpError::classify)? {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            format!("session {id} worktree was removed"),
        ));
    }
    let session_slot = slot(&svc.registry, &svc.state, id).map_err(OpError::classify)?;
    let (seq, target_turn) = {
        let _events = session_slot.event_lock.lock().unwrap();
        let mut guard = session_slot.entry.lock().unwrap();
        ensure_not_foreground(&svc.state, id, &guard).map_err(OpError::classify)?;
        let inline_turn = guard
            .working
            .then(|| guard.active.clone())
            .flatten()
            .filter(|active| {
                active.steerable.load(Ordering::Acquire)
                    && active.accepting_steer.load(Ordering::Acquire)
                    && guard.decision_summary.is_none()
            })
            .map(|active| active.id.clone());
        let mut payload = with_images(json!({"text": text, "how": "inject"}), &images);
        if let Some(turn_id) = &inline_turn {
            payload["target_turn"] = json!(turn_id);
        }
        let turn_label = inline_turn.as_deref().unwrap_or("inbox");
        let event = append_inbox(
            svc,
            &session_slot,
            &mut guard,
            turn_label,
            "inbox_queued",
            payload,
            None,
            origin.as_ref(),
        )
        .map_err(OpError::classify)?;
        let msg = InboxMessage {
            seq: event.seq,
            images,
            text: text.to_owned(),
            origin,
            from: None,
            from_name: None,
            depth: 0,
            how: "inject".into(),
            todo: None,
            mode: None,
            sandbox: None,
        };
        if inline_turn.is_some() {
            guard.push_steer(msg);
        } else {
            guard.injected.push_back(msg);
        }
        (event.seq, inline_turn)
    };
    let claim_val = make_claim(seq, target_turn.as_deref());
    answered(claim, &claim_val).map_err(OpError::classify)?;
    Ok((seq, target_turn))
}

fn post_inject(
    svc: &Service,
    id: &str,
    send: &AgentSend<'_>,
    turn_id: Option<&str>,
) -> Result<Posted> {
    let depth = message_depth(send);
    let holder_turn = active_sender_turn(svc, send.from);
    let slot = slot(&svc.registry, &svc.state, id)?;
    let _events = slot.event_lock.lock().unwrap();
    let mut guard = slot.entry.lock().unwrap();
    check_target_turn(id, turn_id, guard.active.as_ref())?;
    if let Some(posted) = duplicate_send(svc, id, send, turn_id)? {
        return Ok(posted);
    }
    ensure_not_foreground(&svc.state, id, &guard)?;
    let inline_turn = guard
        .working
        .then(|| guard.active.clone())
        .flatten()
        .filter(|active| {
            active.steerable.load(Ordering::Acquire)
                && active.accepting_steer.load(Ordering::Acquire)
                && guard.decision_summary.is_none()
        })
        .map(|active| active.id.clone());
    let mut payload = send_payload(send, depth, inline_turn.as_deref());
    payload["how"] = json!("inject");
    let turn_label = inline_turn.as_deref().unwrap_or("inbox");
    let event = append_inbox(
        svc,
        &slot,
        &mut guard,
        turn_label,
        "inbox_queued",
        payload,
        None,
        None,
    )?;
    let message = inbox_message(event.seq, send, depth);
    if inline_turn.is_some() {
        guard.push_steer(message);
    } else {
        guard.injected.push_back(message);
    }
    arm_notify(
        svc,
        id,
        send,
        event.seq,
        inline_turn.as_deref(),
        holder_turn.as_deref(),
    );
    Ok(Posted {
        seq: event.seq,
        duplicate: false,
        retained: false,
        turn_id: inline_turn,
        poke: None,
    })
}

fn post_steer(
    svc: &Service,
    id: &str,
    send: &AgentSend<'_>,
    turn_id: Option<&str>,
) -> Result<Posted> {
    let depth = message_depth(send);
    let holder_turn = active_sender_turn(svc, send.from);
    let slot = slot(&svc.registry, &svc.state, id)?;
    let _events = slot.event_lock.lock().unwrap();
    let mut guard = slot.entry.lock().unwrap();
    check_target_turn(id, turn_id, guard.active.as_ref())?;
    if let Some(posted) = duplicate_send(svc, id, send, turn_id)? {
        return Ok(posted);
    }
    ensure_not_foreground(&svc.state, id, &guard)?;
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
    if !active.steerable.load(Ordering::Acquire) && summary.is_none() {
        return Err(format!("active turn {} does not accept steer", active.id).into());
    }
    if summary.is_none() && !active.accepting_steer.load(Ordering::Acquire) {
        return retain_send(svc, &slot, &mut guard, send, depth);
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
        guard.push_steer(message);
    } else {
        let _ = history::mark_retained(&svc.state, &slot.id, event.seq);
        return Ok(Posted {
            seq: event.seq,
            duplicate: false,
            retained: true,
            turn_id: None,
            poke: None,
        });
    }
    arm_notify(
        svc,
        id,
        send,
        event.seq,
        Some(&target_turn),
        holder_turn.as_deref(),
    );
    Ok(Posted {
        seq: event.seq,
        duplicate: false,
        retained: false,
        turn_id: Some(target_turn),
        poke: summary.map(|text| format!("decision_opened\n{text}")),
    })
}

fn post_redirect(
    svc: &Service,
    id: &str,
    send: &AgentSend<'_>,
    turn_id: Option<&str>,
) -> Result<Posted> {
    let depth = message_depth(send);
    let holder_turn = active_sender_turn(svc, send.from);
    let slot = slot(&svc.registry, &svc.state, id)?;
    let (posted, cancellation) = {
        let _events = slot.event_lock.lock().unwrap();
        let mut guard = slot.entry.lock().unwrap();
        check_target_turn(id, turn_id, guard.active.as_ref())?;
        if let Some(posted) = duplicate_send(svc, id, send, turn_id)? {
            return Ok(posted);
        }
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
        arm_notify(svc, id, send, event.seq, None, holder_turn.as_deref());
        if guard.decision_summary.is_some() {
            guard.held.push_back(message);
            return Ok(Posted {
                seq: event.seq,
                duplicate: false,
                retained: false,
                turn_id: None,
                poke: None,
            });
        }
        pause_queue(svc, &slot, &mut guard, "session was redirected");
        clear_steers(svc, &slot, &mut guard);
        active.accepting_steer.store(false, Ordering::Release);
        if let Some(overridden) = guard.set_redirect(message) {
            abandon(
                svc,
                &slot,
                &mut guard,
                overridden.seq,
                None,
                Some(event.seq),
            )?;
        }
        (
            Posted {
                seq: event.seq,
                duplicate: false,
                retained: false,
                turn_id: None,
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
        let how = if watch.wake {
            "queue"
        } else if watch.inject {
            "inject"
        } else {
            "steer"
        };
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
                notify: Some(false),
                question_id: None,
                origin: None,
                claim_due_schedule: None,
            },
        );
        if delivered.is_ok() && watch.once {
            let _ = history::delete_watch(&svc.state, &watch.holder, &watch.id);
        }
    }
}

// Reading can race with the end of drive. Remove either the armed reminder
// or its queued message, never an explicit callback or an already started turn.
pub(crate) fn read_result(svc: &Service, caller: &str, target: &str, turn: &str) {
    let Ok(source) = slot(&svc.registry, &svc.state, target) else {
        return;
    };
    let _replies = source.replies.lock().unwrap();
    if let Ok(Some(seq)) = history::consume_reminder(&svc.state, caller, target, turn)
        && let Ok(holder) = slot(&svc.registry, &svc.state, caller)
    {
        let _events = holder.event_lock.lock().unwrap();
        let mut guard = holder.entry.lock().unwrap();
        let _ = abandon(svc, &holder, &mut guard, seq, None, None);
    }
}

/// A callback armed by a turn that is now cancelled must not wake its holder.
fn notify_suppressed(svc: &Service, holder: &str, holder_turn: Option<&str>) -> bool {
    let Some(turn) = holder_turn else {
        return false;
    };
    if let Ok(holder_slot) = slot(&svc.registry, &svc.state, holder) {
        let guard = holder_slot.entry.lock().unwrap();
        if guard
            .active
            .as_ref()
            .is_some_and(|active| active.id == turn && active.cancellation.is_cancelled())
        {
            return true;
        }
    }
    history::turn_was_cancelled(&svc.state, holder, turn).unwrap_or(false)
}

fn fire_notifies(svc: &Service, target: &str, turn_id: &str, body: &str, report: Option<String>) {
    let Ok(source) = slot(&svc.registry, &svc.state, target) else {
        return;
    };
    let _replies = source.replies.lock().unwrap();
    let notes = match history::take_notifies(
        &svc.state,
        target,
        turn_id,
        body.starts_with("turn_finished\n"),
    ) {
        Ok(notes) => notes,
        Err(_) => return,
    };
    let name = session_name(svc, target);
    let mut reminded = HashSet::new();
    for note in notes {
        if notify_suppressed(svc, &note.holder, note.holder_turn.as_deref()) {
            if let Some(turn) = note.holder_turn.as_deref() {
                let _ = history::clear_notifies_for_turn(&svc.state, &note.holder, turn);
            }
            continue;
        }
        let auto = note.automatic && body.starts_with("turn_finished\n");
        let summary;
        let text = if auto {
            if !reminded.insert(note.holder.clone()) {
                continue;
            }
            let result = body.trim_start_matches("turn_finished\n");
            let original = result;
            let result = report.as_deref().unwrap_or(result);
            let mut preview = result.chars().take(240).collect::<String>();
            if preview.len() < result.len() {
                preview.push('…');
            }
            if (report.is_some() || preview.len() < original.len())
                && let Some((_, worktree)) = original.rsplit_once("\nworktree ")
            {
                preview.push_str(&format!("\nworktree {worktree}"));
            }
            summary = format!("已完成 · {preview}");
            &summary
        } else {
            body
        };
        let _ = post_to_turn_with(
            svc,
            &note.holder,
            AgentSend {
                text,
                how: "queue",
                from: target,
                from_name: name.clone(),
                sender_depth: note.depth,
                sender_turn: if auto { turn_id } else { "" },
                callback: true,
                retain_when_idle: false,
                notify: Some(false),
                question_id: None,
                origin: None,
                claim_due_schedule: None,
            },
            None,
            note.holder_turn.as_deref(),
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
        resolve_dropped_question(svc, slot, guard, seq, "session was cancelled");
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
            let next = message.seq;
            if let Some(previous) = redirect.replace(message) {
                let _ = abandon(svc, slot, guard, previous.seq, None, Some(next));
            }
        } else if message.how == "steer" {
            steers.push(message);
        }
    }
    if let Some(message) = redirect {
        if let Some(current) = &guard.redirect
            && current.seq > message.seq
        {
            let _ = abandon(svc, slot, guard, message.seq, None, Some(current.seq));
            return None;
        }
        pause_queue(svc, slot, guard, "session was redirected");
        clear_steers(svc, slot, guard);
        let cancel = guard.active.as_ref().map(|active| {
            active.accepting_steer.store(false, Ordering::Release);
            active.cancellation.clone()
        });
        let next = message.seq;
        if let Some(overridden) = guard.set_redirect(message) {
            let _ = abandon(svc, slot, guard, overridden.seq, None, Some(next));
        }
        return cancel;
    }
    if guard.redirect.is_some() {
        return None;
    }
    let accepting = guard
        .active
        .as_ref()
        .is_some_and(|active| active.accepting_steer.load(Ordering::Acquire));
    if accepting {
        for message in steers {
            guard.push_steer(message);
        }
    } else if !guard.user_paused {
        guard.queue.extend(steers);
    }
    None
}

pub(crate) fn schedule_add_op(
    svc: &Service,
    caller: &str,
    session_ref: &str,
    prompt: &str,
    kind: crate::schedule::ScheduleKind,
    spec: &str,
) -> std::result::Result<history::ScheduleRow, OpError> {
    use crate::rpc::types::RpcErrorCode;
    if prompt.trim().is_empty() {
        return Err(OpError::new(
            RpcErrorCode::Invalid,
            "schedule needs a prompt",
        ));
    }
    let target = caller_target_op(svc, caller, session_ref)?;
    if history::worktree_removed(&svc.state, &target).map_err(OpError::classify)? {
        return Err(OpError::new(
            RpcErrorCode::Invalid,
            format!("session {target} worktree was removed"),
        ));
    }
    let now = crate::schedule::now_millis();
    let (spec, next_at) = crate::schedule::first_run(kind, spec, now)
        .map_err(|e| OpError::new(RpcErrorCode::Invalid, e.to_string()))?;
    let created_by = (!caller.is_empty()).then_some(caller);
    let row = history::insert_schedule(
        &svc.state,
        &target,
        prompt,
        kind,
        &spec,
        next_at,
        created_by,
        now,
        crate::schedule::SchedulePurpose::User,
    )
    .map_err(OpError::classify)?;
    svc.wake_scheduler();
    Ok(row)
}

pub(crate) fn schedule_update_op(
    svc: &Service,
    caller: &str,
    id: &str,
    version: u64,
    prompt: Option<&str>,
    kind: Option<crate::schedule::ScheduleKind>,
    spec: Option<&str>,
) -> std::result::Result<history::ScheduleRow, OpError> {
    use crate::rpc::types::RpcErrorCode;
    let Some(row) = history::get_schedule(&svc.state, id).map_err(OpError::classify)? else {
        return Err(OpError::new(
            RpcErrorCode::NotFound,
            format!("unknown schedule {id}"),
        ));
    };
    if row.purpose != crate::schedule::SchedulePurpose::User {
        return Err(OpError::new(
            RpcErrorCode::Denied,
            "quota recovery wakes are not editable plans",
        ));
    }
    if !caller.is_empty() && row.session_id != caller && row.created_by.as_deref() != Some(caller) {
        return Err(OpError::new(
            RpcErrorCode::Denied,
            format!("schedule {id} belongs to another session"),
        ));
    }
    if kind.is_some() != spec.is_some() {
        return Err(OpError::new(
            RpcErrorCode::Invalid,
            "schedule kind and spec must be updated together",
        ));
    }
    let prompt = match prompt {
        Some(prompt) if prompt.trim().is_empty() => {
            return Err(OpError::new(
                RpcErrorCode::Invalid,
                "schedule needs a prompt",
            ));
        }
        Some(prompt) => prompt.trim().to_owned(),
        None => row.prompt.clone(),
    };
    let now = crate::schedule::now_millis();
    let reschedule = kind.is_some() || row.claimed_at.is_some() || row.next_at <= now;
    let (kind, spec) = match (kind, spec) {
        (Some(kind), Some(spec)) => (kind, spec.trim().to_owned()),
        _ => (row.kind, row.spec.clone()),
    };
    let (kind, spec, next_at) = if reschedule {
        let (spec, next_at) = crate::schedule::first_run(kind, &spec, now)
            .map_err(|e| OpError::new(RpcErrorCode::Invalid, e.to_string()))?;
        (kind, spec, next_at)
    } else {
        (kind, spec, row.next_at)
    };
    match history::update_schedule_checked(&svc.state, id, version, &prompt, kind, &spec, next_at)
        .map_err(OpError::classify)?
    {
        history::ScheduleUpdate::Updated(row) => {
            svc.wake_scheduler();
            Ok(row)
        }
        history::ScheduleUpdate::NotFound => Err(OpError::new(
            RpcErrorCode::NotFound,
            format!("unknown schedule {id}"),
        )),
        history::ScheduleUpdate::Conflict => Err(OpError::new(
            RpcErrorCode::Conflict,
            format!("schedule {id} changed since version {version}"),
        )),
    }
}

pub(crate) fn schedule_cancel_wait_op(
    svc: &Service,
    caller: &str,
    session_ref: &str,
) -> std::result::Result<Option<String>, OpError> {
    use crate::rpc::types::RpcErrorCode;
    let target = caller_target_op(svc, caller, session_ref)?;
    if !caller.is_empty() && target != caller {
        return Err(OpError::new(
            RpcErrorCode::Denied,
            format!("session {caller} cannot cancel the wait of session {target}"),
        ));
    }
    let removed =
        history::cancel_quota_park_schedules(&svc.state, &target).map_err(OpError::classify)?;
    if removed.is_some() {
        svc.wake_scheduler();
    }
    Ok(removed)
}

pub(crate) fn schedule_list_op(
    svc: &Service,
    caller: &str,
    session_ref: Option<&str>,
    include_system: bool,
) -> std::result::Result<Vec<history::ScheduleRow>, OpError> {
    let target = match session_ref.filter(|s| !s.is_empty()) {
        Some(raw) => Some(caller_target_op(svc, caller, raw)?),
        None => None,
    };
    let caller_filter = (!caller.is_empty()).then_some(caller);
    history::list_schedules(&svc.state, target.as_deref(), caller_filter, include_system)
        .map_err(OpError::classify)
}

pub(crate) fn schedule_remove_op(
    svc: &Service,
    caller: &str,
    id: &str,
    version: Option<u64>,
) -> std::result::Result<(), OpError> {
    use crate::rpc::types::RpcErrorCode;
    let Some(row) = history::get_schedule(&svc.state, id).map_err(OpError::classify)? else {
        return Err(OpError::new(
            RpcErrorCode::NotFound,
            format!("unknown schedule {id}"),
        ));
    };
    if row.purpose != crate::schedule::SchedulePurpose::User {
        return Err(OpError::new(
            RpcErrorCode::Denied,
            "quota recovery wakes are cancelled through schedule/cancelWait",
        ));
    }
    if !caller.is_empty() && row.session_id != caller && row.created_by.as_deref() != Some(caller) {
        return Err(OpError::new(
            RpcErrorCode::Denied,
            format!("schedule {id} belongs to another session"),
        ));
    }
    match history::delete_schedule_checked(&svc.state, id, version).map_err(OpError::classify)? {
        history::ScheduleDelete::Deleted => Ok(()),
        history::ScheduleDelete::NotFound => Err(OpError::new(
            RpcErrorCode::NotFound,
            format!("unknown schedule {id}"),
        )),
        history::ScheduleDelete::Conflict => Err(OpError::new(
            RpcErrorCode::Conflict,
            format!("schedule {id} changed since the version the caller supplied"),
        )),
    }
}

const JOB_DEFAULT_READ_BYTES: usize = 8192;
const JOB_MAX_READ_BYTES: usize = 64 * 1024;
const JOB_WATCH_POLL: Duration = Duration::from_millis(100);

fn job_wake_text(state: &Path, fresh: &history::JobRow, event_cursor: Option<i64>) -> String {
    let label = match fresh.name.as_deref() {
        Some(name) if !name.is_empty() => format!("{name} ({})", fresh.id),
        _ => fresh.id.clone(),
    };
    let duration = match (fresh.started_at, fresh.ended_at) {
        (Some(start), Some(end)) if end >= start => {
            format!("{:.1}s", (end - start) as f64 / 1000.0)
        }
        _ => "unknown".into(),
    };
    let outcome = match fresh.exit_code {
        Some(code) => format!("{} (exit {code})", fresh.state),
        None => fresh.state.clone(),
    };
    let reason = fresh
        .reason
        .as_deref()
        .filter(|r| !r.is_empty())
        .map(|r| format!("，原因：{r}"))
        .unwrap_or_default();
    let summary = format!(
        "持久作业 {label} 已结束：{outcome}，耗时 {duration}{reason}。日志引用：{}，可用 await (await praxis.jobs.get(\"{}\")).read() 查看。若用户要求持续迭代，请核验结果，在授权和预算内继续下一步，并确认后续唤醒安排。",
        fresh.output_id, fresh.id
    );
    let cursor = event_cursor.or_else(|| {
        history::find_job_exited_cursor(state, &fresh.session_id, &fresh.id)
            .ok()
            .flatten()
    });
    let prompts = cursor
        .and_then(|c| history::matching_w2_job_prompts(state, &fresh.session_id, &fresh.id, c).ok())
        .unwrap_or_default();
    if prompts.is_empty() {
        summary
    } else {
        format!("{}\n{summary}", prompts.join("\n"))
    }
}

fn deliver_job_wake(svc: &Service, row: &history::JobRow) -> bool {
    if !row.wake || row.wake_status != "pending" {
        return true;
    }
    if !matches!(row.state.as_str(), "succeeded" | "failed") {
        return true;
    }
    if svc.stopping.load(Ordering::Acquire) {
        return true;
    }
    {
        let mut jobs = svc.jobs.lock().unwrap();
        if !jobs.wake_in_flight.insert(row.id.clone()) {
            return false;
        }
    }
    let _clear = JobWakeGuard {
        jobs: Arc::clone(&svc.jobs),
        id: row.id.clone(),
    };
    let fresh = match history::get_job(&svc.state, &row.id) {
        Ok(Some(fresh)) => fresh,
        Ok(None) => return true,
        Err(_) => return false,
    };
    if !fresh.wake || fresh.wake_status != "pending" {
        return true;
    }
    if !matches!(fresh.state.as_str(), "succeeded" | "failed") {
        return true;
    }
    if let Ok(Some(seq)) = history::find_job_wake_event(&svc.state, &fresh.session_id, &fresh.id) {
        let _ = history::set_job_wake_delivered(&svc.state, &fresh.id, seq);
        return true;
    }
    let from = format!("job:{}", fresh.id);
    let origin = json!({"channel": &from});
    let text = job_wake_text(&svc.state, &fresh, None);
    let depth = sender_depth(svc, &fresh.session_id);
    match post_message(
        svc,
        &fresh.session_id,
        AgentSend {
            text: &text,
            how: "queue",
            from: &from,
            from_name: fresh.name.clone(),
            sender_depth: depth,
            sender_turn: "",
            callback: true,
            retain_when_idle: false,
            notify: Some(false),
            question_id: None,
            origin: Some(&origin),
            claim_due_schedule: None,
        },
    ) {
        Ok(posted) if posted.seq > 0 => {
            let _ = history::set_job_wake_delivered(&svc.state, &fresh.id, posted.seq);
            true
        }
        Ok(_) => false,
        Err(err) if schedule_error_is_transient(&err) => false,
        Err(_) if svc.stopping.load(Ordering::Acquire) => true,
        Err(err) => {
            tracing::warn!(
                job_id = %fresh.id,
                session_id = %fresh.session_id,
                error = %err,
                "job wake delivery failed"
            );
            if schedule_error_is_permanent(&err) {
                let _ = history::set_job_wake_skipped(&svc.state, &fresh.id);
                true
            } else {
                false
            }
        }
    }
}

struct JobWakeGuard {
    jobs: Arc<Mutex<JobsState>>,
    id: String,
}

impl Drop for JobWakeGuard {
    fn drop(&mut self) {
        if let Ok(mut jobs) = self.jobs.lock() {
            jobs.wake_in_flight.remove(&self.id);
        }
    }
}

fn settle_job(
    svc: &Service,
    session: &str,
    id: &str,
    end: history::JobEnd<'_>,
) -> Result<Option<history::JobRow>> {
    let slot = slot(&svc.registry, &svc.state, session)?;
    let _events = slot.event_lock.lock().unwrap();
    let mut guard = slot.entry.lock().unwrap();
    history::settle_job(&svc.state, id, end, |event| {
        notify_watchers(
            session,
            &slot.workspace,
            &slot.project,
            &svc.watchers,
            event,
        );
        send_event(&mut guard, event);
        svc.wake_scheduler();
    })
}

fn finish_running_job_exit(svc: &Service, mut task: RunningJob) {
    if let (Some(child), Some(group)) = (task.child.take(), task.group.take()) {
        let _ = group.stop(child);
    }
    if let Ok(meta) = fs::metadata(&task.log_path) {
        let _ = history::update_artifact_size_in(
            &svc.state,
            &task.session_id,
            &task.output_id,
            meta.len(),
        );
    }
}

fn ensure_job_watcher(svc: &Service) {
    let mut jobs = svc.jobs.lock().unwrap();
    if jobs.watcher_active {
        return;
    }
    jobs.watcher_active = true;
    drop(jobs);
    let svc = svc.clone();
    thread::spawn(move || {
        loop {
            let mut exited: Vec<(Option<history::JobRow>, RunningJob)> = Vec::new();
            let has_tasks = {
                let mut jobs = svc.jobs.lock().unwrap();
                let mut finished_ids = Vec::new();
                for (id, task) in &jobs.tasks {
                    if let (Some(child), Some(group)) = (&task.child, &task.group)
                        && let Ok(Some(code)) = group.observe_exit(child)
                    {
                        finished_ids.push((id.clone(), code));
                    }
                }
                for (id, code) in finished_ids {
                    let session = &jobs.tasks[&id].session_id;
                    match settle_job(&svc, session, &id, history::JobEnd::Exited(code)) {
                        Ok(row) => exited.push((row, jobs.tasks.remove(&id).unwrap())),
                        Err(err) => {
                            tracing::warn!(job_id = %id, error = %err, "job exit not committed")
                        }
                    }
                }
                if jobs.tasks.is_empty() {
                    jobs.watcher_active = false;
                    false
                } else {
                    true
                }
            };
            for (settled, task) in exited {
                finish_running_job_exit(&svc, task);
                if let Some(row) = settled {
                    deliver_job_wake(&svc, &row);
                }
            }
            if !has_tasks {
                return;
            }
            thread::sleep(JOB_WATCH_POLL);
        }
    });
}

fn shutdown_jobs(svc: &Service) {
    let tasks = std::mem::take(&mut svc.jobs.lock().unwrap().tasks);
    for (id, task) in tasks {
        let end = history::JobEnd::Stopped("daemon", Some("daemon shutdown"));
        if let Err(err) = settle_job(svc, &task.session_id, &id, end) {
            tracing::warn!(job_id = %id, error = %err, "job shutdown not committed");
        }
        finish_running_job_exit(svc, task);
    }
}

pub(crate) fn job_start_op(
    svc: &Service,
    session_id: &str,
    turn_id: &str,
    command: &str,
    name: Option<&str>,
    wake: bool,
) -> std::result::Result<history::JobRow, OpError> {
    use crate::rpc::types::RpcErrorCode;
    if command.trim().is_empty() {
        return Err(OpError::new(
            RpcErrorCode::Invalid,
            "jobs.start requires a non-empty command string",
        ));
    }
    if svc.stopping.load(Ordering::Acquire) {
        return Err(OpError::new(RpcErrorCode::Failed, "daemon is stopping"));
    }
    let slot = slot(&svc.registry, &svc.state, session_id).map_err(OpError::classify)?;
    {
        let guard = slot.entry.lock().unwrap();
        let active_match = guard.active.as_ref().is_some_and(|turn| turn.id == turn_id);
        if !active_match {
            return Err(OpError::new(
                RpcErrorCode::Invalid,
                format!("turn {turn_id} is not active on session {session_id}"),
            ));
        }
    }
    let workspace = PathBuf::from(&slot.workspace);
    let mut stored = history::stored_config(&svc.state, session_id).map_err(OpError::classify)?;
    let options = Options {
        workspace: Some(workspace.clone()),
        config: stored.config_path.clone().or_else(|| svc.config.clone()),
        state_dir: Some(svc.state.clone()),
        model: None,
        effort: None,
        base_url: None,
    };
    let config = Config::load_for(options, None).map_err(OpError::classify)?;
    // Follow Session::open: keep the session's stored execution/sandbox/model
    // env references across turns, and refresh MCP and catalog exclusions.
    stored.mcp_env_references = config.mcp_env_references.clone();
    config
        .model_catalog
        .add_env_references(&mut stored.model.env_references);
    let mut env_refs = stored.env_references();
    env_refs.extend(config.env_references.iter().cloned());
    let plan = history::session_mode(&svc.state, session_id).map_err(OpError::classify)?;
    let session_perms =
        history::session_permissions(&svc.state, session_id).map_err(OpError::classify)?;
    let permissions =
        crate::agent::effective_permissions(plan, session_perms, stored.sandbox.permissions());
    stored.sandbox.mode = permissions.sandbox;
    stored.sandbox.approval = permissions.approval;
    if let Some(network) = permissions.network {
        stored.sandbox.network = network;
    }
    if let Some(gpu) = permissions.gpu {
        stored.sandbox.gpu = gpu;
    }
    if let Some(roots) = permissions.writable_roots {
        stored.sandbox.writable_roots = roots;
    }

    let id = history::new_job_id();
    let output_id = history::new_job_id();
    let relative = format!("artifacts/{output_id}.log");
    let log_path = svc.state.join(&relative);
    fs::create_dir_all(svc.state.join("artifacts")).map_err(OpError::classify)?;
    let stdout = fs::File::create(&log_path).map_err(OpError::classify)?;
    let stderr = stdout.try_clone().map_err(OpError::classify)?;
    history::register_job_artifact(&svc.state, session_id, &output_id, &relative, 0)
        .map_err(OpError::classify)?;

    let created_at = crate::schedule::now_millis();
    let clean_name = name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let mut row = history::JobRow {
        id: id.clone(),
        session_id: session_id.to_owned(),
        turn_id: turn_id.to_owned(),
        name: clean_name.clone(),
        command: command.to_owned(),
        cwd: workspace.display().to_string(),
        state: "starting".into(),
        pid: None,
        output_id: output_id.clone(),
        log_path: log_path.display().to_string(),
        exit_code: None,
        reason: None,
        stopped_by: None,
        wake,
        wake_status: "none".into(),
        wake_seq: None,
        created_at,
        started_at: None,
        ended_at: None,
    };
    let cancellation = {
        let _lifecycle = svc.lifecycle.lock().unwrap();
        if svc.stopping.load(Ordering::Acquire) {
            return Err(OpError::new(RpcErrorCode::Failed, "daemon is stopping"));
        }
        let guard = slot.entry.lock().unwrap();
        let Some(turn) = guard.active.as_ref().filter(|turn| turn.id == turn_id) else {
            return Err(OpError::new(
                RpcErrorCode::Invalid,
                format!("turn {turn_id} is not active on session {session_id}"),
            ));
        };
        turn.cancellation.clone()
    };

    // Stop must not settle a visible starting row before its child is registered.
    let mut jobs = svc.jobs.lock().unwrap();
    if svc.stopping.load(Ordering::Acquire) {
        return Err(OpError::new(RpcErrorCode::Failed, "daemon is stopping"));
    }
    history::insert_job(&svc.state, &row).map_err(OpError::classify)?;
    let spawn_result = (|| -> Result<Child> {
        let mut cmd = crate::sandbox::command(
            &stored.sandbox,
            &workspace,
            &svc.state.join("artifacts"),
            &stored.execution.shell,
        )?;
        stored.execution.filter_env(&mut cmd, &env_refs);
        cmd.process_group(0);
        cmd.arg("-c")
            .arg(command)
            .current_dir(&workspace)
            .stdin(Stdio::null())
            .stdout(Stdio::from(stdout))
            .stderr(Stdio::from(stderr));
        cancellation.while_running(|| Ok(crate::runtime::spawn_daemon_child(cmd)?))
    })();

    let failed = |reason: String| {
        let end = history::JobEnd::StartFailed(&reason);
        if let Err(err) = settle_job(svc, session_id, &id, end) {
            tracing::warn!(job_id = %id, error = %err, "job start failure not committed");
        }
    };
    let mut child = match spawn_result {
        Ok(child) => child,
        Err(err) => {
            failed(err.to_string());
            drop(jobs);
            return Err(OpError::new(
                RpcErrorCode::Failed,
                format!("failed to start job: {err}"),
            ));
        }
    };
    let pid = child.id();
    let group = match crate::cancel::ProcessGroup::new(&Cancellation::new(), pid as i32) {
        Ok(group) => group,
        Err(err) => {
            failed(err.to_string());
            drop(jobs);
            crate::cancel::kill_group(pid as i32);
            let _ = child.wait();
            return Err(OpError::classify(err));
        }
    };
    let started_at = crate::schedule::now_millis();
    if let Err(err) = history::mark_job_running(&svc.state, &id, pid, started_at) {
        failed(err.to_string());
        drop(jobs);
        let _ = group.stop(child);
        return Err(OpError::classify(err));
    }
    if svc.stopping.load(Ordering::Acquire) {
        let end = history::JobEnd::Stopped("daemon", Some("daemon shutdown"));
        if let Err(err) = settle_job(svc, session_id, &id, end) {
            tracing::warn!(job_id = %id, error = %err, "job shutdown not committed");
        }
        drop(jobs);
        let _ = group.stop(child);
        return Err(OpError::new(RpcErrorCode::Failed, "daemon is stopping"));
    }
    row.state = "running".into();
    row.pid = Some(pid);
    row.started_at = Some(started_at);
    jobs.tasks.insert(
        id.clone(),
        RunningJob {
            child: Some(child),
            group: Some(group),
            session_id: session_id.to_owned(),
            output_id: output_id.clone(),
            log_path,
        },
    );
    drop(jobs);
    publish_on(
        svc,
        session_id,
        turn_id,
        "job_started",
        &json!({
            "id": id,
            "name": clean_name,
            "command": command,
            "cwd": row.cwd,
            "pid": pid,
            "outputId": output_id,
            "wake": wake,
            "started_at": started_at,
        }),
    );
    ensure_job_watcher(svc);
    Ok(row)
}

pub(crate) fn job_list_op(
    svc: &Service,
    session_filter: Option<&str>,
    state_filter: Option<&str>,
) -> std::result::Result<Vec<history::JobRow>, OpError> {
    history::list_jobs(&svc.state, session_filter, state_filter).map_err(OpError::classify)
}

pub(crate) fn job_get_op(
    svc: &Service,
    reference: &str,
    session_scope: Option<&str>,
) -> std::result::Result<history::JobRow, OpError> {
    use crate::rpc::types::RpcErrorCode;
    let row = match history::resolve_job(&svc.state, reference, session_scope) {
        Ok(Some(row)) => row,
        Ok(None) => {
            return Err(OpError::new(
                RpcErrorCode::NotFound,
                format!("unknown job {reference}"),
            ));
        }
        Err(err) => {
            let msg = err.to_string();
            let code = if msg.starts_with("ambiguous job name ") {
                RpcErrorCode::Invalid
            } else {
                RpcErrorCode::Failed
            };
            return Err(OpError::new(code, msg));
        }
    };
    Ok(row)
}

pub(crate) fn job_read_op(
    svc: &Service,
    id: &str,
    offset: u64,
    limit: Option<u64>,
    tail_bytes: Option<u64>,
) -> std::result::Result<crate::rpc::types::JobsReadResult, OpError> {
    use crate::rpc::types::RpcErrorCode;
    use std::io::{Read, Seek, SeekFrom};
    if offset > 0 && tail_bytes.is_some() {
        return Err(OpError::new(
            RpcErrorCode::Invalid,
            "jobs.read tail_bytes cannot be combined with a non-zero offset",
        ));
    }
    let (requested, is_tail) = match tail_bytes {
        Some(0) => {
            return Err(OpError::new(
                RpcErrorCode::Invalid,
                "jobs.read tail_bytes must be positive",
            ));
        }
        Some(n) => (n, true),
        None => {
            let limit = limit.unwrap_or(JOB_DEFAULT_READ_BYTES as u64);
            if limit == 0 {
                return Err(OpError::new(
                    RpcErrorCode::Invalid,
                    "jobs.read limit must be positive",
                ));
            }
            (limit, false)
        }
    };
    let capped = requested > JOB_MAX_READ_BYTES as u64;
    let max_bytes = requested.min(JOB_MAX_READ_BYTES as u64);

    // Opportunistically observe natural exit before reporting running status.
    let exited = {
        let mut jobs = svc.jobs.lock().unwrap();
        if let Some(task) = jobs.tasks.get(id)
            && let (Some(child), Some(group)) = (&task.child, &task.group)
            && let Ok(Some(code)) = group.observe_exit(child)
        {
            let settled = settle_job(svc, &task.session_id, id, history::JobEnd::Exited(code))
                .map_err(OpError::classify)?;
            jobs.tasks.remove(id).map(|task| (settled, task))
        } else {
            None
        }
    };
    if let Some((settled, task)) = exited {
        finish_running_job_exit(svc, task);
        if let Some(settled) = settled {
            deliver_job_wake(svc, &settled);
        }
    }

    let Some(row) = history::get_job(&svc.state, id).map_err(OpError::classify)? else {
        return Err(OpError::new(
            RpcErrorCode::NotFound,
            format!("unknown job {id}"),
        ));
    };
    let mut file = fs::File::open(&row.log_path).map_err(OpError::classify)?;
    let size = file.metadata().map_err(OpError::classify)?.len();
    let start = if is_tail {
        size.saturating_sub(max_bytes)
    } else {
        offset
    };
    file.seek(SeekFrom::Start(start))
        .map_err(OpError::classify)?;
    let mut bytes = Vec::new();
    (&mut file)
        .take(max_bytes)
        .read_to_end(&mut bytes)
        .map_err(OpError::classify)?;
    let mut trim = 0usize;
    if is_tail && start > 0 {
        while trim < bytes.len() && trim < 3 && (bytes[trim] & 0xC0) == 0x80 {
            trim += 1;
        }
    }
    let slice = &bytes[trim..];
    let _ = history::update_artifact_size_in(&svc.state, &row.session_id, &row.output_id, size);
    let next_offset = start + trim as u64 + slice.len() as u64;
    let running = matches!(row.state.as_str(), "starting" | "running");
    Ok(crate::rpc::types::JobsReadResult {
        text: String::from_utf8_lossy(slice).into_owned(),
        next_offset,
        eof: next_offset >= size,
        state: row.state,
        exit_code: row.exit_code,
        running,
        capped,
    })
}

pub(crate) fn job_stop_op(
    svc: &Service,
    id: &str,
    stopped_by: &str,
) -> std::result::Result<history::JobRow, OpError> {
    use crate::rpc::types::RpcErrorCode;
    let Some(existing) = history::get_job(&svc.state, id).map_err(OpError::classify)? else {
        return Err(OpError::new(
            RpcErrorCode::NotFound,
            format!("unknown job {id}"),
        ));
    };
    let (task, settled) = {
        let mut jobs = svc.jobs.lock().unwrap();
        let end = history::JobEnd::Stopped(stopped_by, None);
        let settled = settle_job(svc, &existing.session_id, id, end).map_err(OpError::classify)?;
        (jobs.tasks.remove(id), settled)
    };
    if let Some(task) = task {
        finish_running_job_exit(svc, task);
    }
    if let Some(row) = settled {
        return Ok(row);
    }
    Ok(history::get_job(&svc.state, id)
        .map_err(OpError::classify)?
        .unwrap_or(existing))
}

const ARTIFACT_MAX_READ_BYTES: usize = 64 * 1024;

pub(crate) fn web_search_list_op(
    svc: &Service,
    session_id: &str,
    before: Option<i64>,
    limit: usize,
) -> std::result::Result<(Vec<history::WebSearchRow>, bool, Option<i64>), OpError> {
    history::list_web_searches(&svc.state, session_id, before, limit).map_err(OpError::classify)
}

pub(crate) fn artifact_list_op(
    svc: &Service,
    session_id: &str,
    turn_id: Option<&str>,
) -> std::result::Result<Vec<history::ArtifactRow>, OpError> {
    history::list_artifacts(&svc.state, session_id, turn_id).map_err(OpError::classify)
}

pub(crate) fn artifact_get_op(
    svc: &Service,
    reference: &str,
    session_scope: Option<&str>,
    caller: Option<&str>,
    from_origin: bool,
) -> std::result::Result<history::ArtifactRow, OpError> {
    use crate::rpc::types::RpcErrorCode;
    if reference.trim().is_empty() {
        return Err(OpError::new(
            RpcErrorCode::Invalid,
            "artifacts ref must not be empty",
        ));
    }
    if session_scope.is_none()
        && let Some(caller) = caller.filter(|s| !s.is_empty())
        && let Some(own) =
            history::get_artifact(&svc.state, caller, reference).map_err(OpError::classify)?
    {
        return Ok(own);
    }
    match history::find_artifact(&svc.state, reference, session_scope) {
        Ok(Some(row)) => Ok(row),
        Ok(None) => Err(OpError::new(
            RpcErrorCode::NotFound,
            format!("unknown artifact {reference}"),
        )),
        Err(err) => {
            let msg = err.to_string();
            if from_origin && msg.starts_with("ambiguous artifact id ") {
                return Err(OpError::new(
                    RpcErrorCode::Invalid,
                    "artifact id is ambiguous; specify session_id",
                ));
            }
            let code = if msg.starts_with("ambiguous artifact id ") {
                RpcErrorCode::Invalid
            } else {
                RpcErrorCode::Failed
            };
            Err(OpError::new(code, msg))
        }
    }
}

pub(crate) fn artifact_read_op(
    svc: &Service,
    row: history::ArtifactRow,
    offset: u64,
    limit: Option<u64>,
) -> std::result::Result<crate::rpc::types::ArtifactReadResult, OpError> {
    use crate::rpc::types::RpcErrorCode;
    use base64::{Engine, engine::general_purpose::STANDARD};
    use std::io::{Read, Seek, SeekFrom};
    let requested = limit.unwrap_or(ARTIFACT_MAX_READ_BYTES as u64);
    if requested == 0 {
        return Err(OpError::new(
            RpcErrorCode::Invalid,
            "artifacts.read limit must be positive",
        ));
    }
    let capped = requested > ARTIFACT_MAX_READ_BYTES as u64;
    let max_bytes = requested.min(ARTIFACT_MAX_READ_BYTES as u64);
    let mut file = fs::File::open(svc.state.join(&row.path)).map_err(OpError::classify)?;
    let size = file.metadata().map_err(OpError::classify)?.len();
    let start = offset.min(size);
    file.seek(SeekFrom::Start(start))
        .map_err(OpError::classify)?;
    let mut bytes = Vec::new();
    (&mut file)
        .take(max_bytes)
        .read_to_end(&mut bytes)
        .map_err(OpError::classify)?;
    let next_offset = start + bytes.len() as u64;
    Ok(crate::rpc::types::ArtifactReadResult {
        id: row.id,
        session_id: row.session_id,
        name: row.name,
        mime: row.mime,
        size,
        sha256: row.sha256,
        data: STANDARD.encode(&bytes),
        next_offset,
        eof: next_offset >= size,
        capped,
    })
}

fn validate_form_answers(
    questions: &Value,
    answers: Option<&Value>,
) -> std::result::Result<(), String> {
    let Some(qs) = questions.as_array() else {
        return Ok(());
    };
    let has_form = qs.iter().any(|q| q["type"].as_str() == Some("form"));
    let Some(answers) = answers else {
        return if has_form {
            Err("accepted form decision requires answers".into())
        } else {
            Ok(())
        };
    };
    let Some(ans_list) = answers.as_array() else {
        return Err("decision answers must be an array".into());
    };
    if has_form && ans_list.len() != qs.len() {
        return Err(format!(
            "expected {} answers for decision, got {}",
            qs.len(),
            ans_list.len()
        ));
    }
    for (idx, q) in qs.iter().enumerate() {
        if q["type"].as_str() != Some("form") {
            continue;
        }
        let Some(fields) = q["fields"].as_array() else {
            continue;
        };
        let Some(values) = ans_list.get(idx).and_then(|a| a["values"].as_object()) else {
            return Err(format!("question {idx} requires form values object"));
        };
        for field in fields {
            let name = field["name"].as_str().unwrap_or_default();
            let required = field["required"].as_bool().unwrap_or(false);
            let Some(val) = values.get(name).filter(|v| !v.is_null()) else {
                if required {
                    return Err(format!("form field '{name}' is required"));
                }
                continue;
            };
            match field["type"].as_str().unwrap_or("text") {
                "text" => {
                    let Some(text) = val.as_str() else {
                        return Err(format!("form field '{name}' must be a string"));
                    };
                    if required && text.trim().is_empty() {
                        return Err(format!("form field '{name}' is required"));
                    }
                }
                "number" => {
                    if !val.is_number() {
                        return Err(format!("form field '{name}' must be a number"));
                    }
                }
                "select" => {
                    let Some(chosen) = val.as_str() else {
                        return Err(format!("form field '{name}' must be a string option"));
                    };
                    if let Some(options) = field["options"].as_array() {
                        let valid = options.iter().any(|opt| {
                            opt.as_str() == Some(chosen)
                                || opt["value"].as_str() == Some(chosen)
                                || opt["label"].as_str() == Some(chosen)
                        });
                        if !valid {
                            return Err(format!(
                                "form field '{name}' has invalid option '{chosen}'"
                            ));
                        }
                    }
                }
                other => return Err(format!("unsupported form field type '{other}'")),
            }
        }
    }
    Ok(())
}

pub(crate) fn ui_panels_op(
    svc: &Service,
    session_id: &str,
) -> std::result::Result<Vec<Value>, OpError> {
    history::list_panels(&svc.state, session_id).map_err(OpError::classify)
}

fn schedule_error_is_transient(err: &impl std::fmt::Display) -> bool {
    let classified = OpError::classify(err);
    matches!(
        classified.code,
        crate::rpc::types::RpcErrorCode::Busy | crate::rpc::types::RpcErrorCode::Limit
    ) || classified.message.contains("foreground")
}

fn schedule_error_is_permanent(err: &impl std::fmt::Display) -> bool {
    if schedule_error_is_transient(err) {
        return false;
    }
    let classified = OpError::classify(err);
    matches!(
        classified.code,
        crate::rpc::types::RpcErrorCode::NotFound
            | crate::rpc::types::RpcErrorCode::Invalid
            | crate::rpc::types::RpcErrorCode::Denied
    ) || classified.message.contains("revoked or unset")
        || classified.message.contains("workspace must be a directory")
        || classified.message.contains("not trusted")
        || classified.message.contains("does not exist")
}

fn cleanup_stale_uploads() {
    let root = std::env::temp_dir().join("praxis-uploads");
    let Ok(sessions) = fs::read_dir(&root) else {
        return;
    };
    let Some(cutoff) = SystemTime::now().checked_sub(Duration::from_secs(24 * 3600)) else {
        return;
    };
    for session_entry in sessions.flatten() {
        if !session_entry.file_type().ok().is_some_and(|ft| ft.is_dir()) {
            continue;
        }
        let session_dir = session_entry.path();
        if let Ok(uploads) = fs::read_dir(&session_dir) {
            for upload_entry in uploads.flatten() {
                if !upload_entry.file_type().ok().is_some_and(|ft| ft.is_dir()) {
                    continue;
                }
                let upload_dir = upload_entry.path();
                if is_upload_dir_older_than(&upload_dir, cutoff) {
                    let _ = fs::remove_dir_all(&upload_dir);
                }
            }
        }
        if fs::read_dir(&session_dir)
            .ok()
            .is_some_and(|mut it| it.next().is_none())
        {
            let _ = fs::remove_dir(&session_dir);
        }
    }
}

fn is_upload_dir_older_than(dir: &Path, cutoff: SystemTime) -> bool {
    let Ok(meta) = fs::metadata(dir) else {
        return false;
    };
    let Ok(modified) = meta.modified() else {
        return false;
    };
    if modified >= cutoff {
        return false;
    }
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            if let Ok(em) = entry.metadata()
                && let Ok(mt) = em.modified()
                && mt >= cutoff
            {
                return false;
            }
        }
    }
    true
}

fn start_scheduler(svc: Service) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut last_upload_cleanup: Option<Instant> = None;
        let mut consecutive_failures: u32 = 0;
        loop {
            if svc.stopping.load(Ordering::Acquire) {
                break;
            }
            if last_upload_cleanup.is_none_or(|t| t.elapsed() >= Duration::from_secs(3600)) {
                last_upload_cleanup = Some(Instant::now());
                cleanup_stale_uploads();
            }
            let due_auto = {
                let now = crate::schedule::now_millis();
                let mut scheduler = svc.scheduler_wake.0.lock().unwrap();
                scheduler.woken = false;
                scheduler
                    .auto_wakes
                    .extract_if(|_, at| *at <= now)
                    .collect::<Vec<_>>()
            };
            for (id, _) in due_auto {
                if let Err(error) = start_auto_on_idle(&svc, &id) {
                    tracing::warn!(session_id = %id, %error, "failed to resume auto");
                }
            }
            let mut had_deferred = false;
            let mut had_unclassified_error = false;
            let now = crate::schedule::now_millis();
            let due = match history::due_schedules(&svc.state, now) {
                Ok(due) => due,
                Err(err) => {
                    tracing::warn!(error = %err, "failed to query due schedules");
                    Vec::new()
                }
            };
            for job in due {
                if svc.stopping.load(Ordering::Acquire) {
                    return;
                }
                match history::workspace(&svc.state, &job.session_id) {
                    Ok(Some(ws)) if !Path::new(&ws).is_dir() => {
                        tracing::warn!(
                            schedule_id = %job.id,
                            session_id = %job.session_id,
                            workspace = %ws,
                            "schedule skipped; session workspace unavailable"
                        );
                        if job.kind == crate::schedule::ScheduleKind::At {
                            let _ = history::delete_due_schedule(&svc.state, &job.id, job.next_at);
                        } else {
                            had_unclassified_error = true;
                        }
                        continue;
                    }
                    Ok(None) => {
                        tracing::warn!(
                            schedule_id = %job.id,
                            session_id = %job.session_id,
                            "schedule skipped; unknown session"
                        );
                        let _ = history::delete_due_schedule(&svc.state, &job.id, job.next_at);
                        continue;
                    }
                    _ => {}
                }
                let from = format!("schedule:{}", job.id);
                let origin = json!({"channel": &from});
                let is_quota_park = job.purpose == crate::schedule::SchedulePurpose::QuotaPark;
                let depth = if is_quota_park {
                    0
                } else {
                    job.created_by
                        .as_deref()
                        .map_or(0, |creator| sender_depth(&svc, creator))
                };
                let callback = is_quota_park
                    || job
                        .created_by
                        .as_deref()
                        .is_none_or(|creator| creator == job.session_id);
                match post_message(
                    &svc,
                    &job.session_id,
                    AgentSend {
                        text: &job.prompt,
                        how: "queue",
                        from: &from,
                        from_name: None,
                        sender_depth: depth,
                        sender_turn: "",
                        callback,
                        retain_when_idle: false,
                        notify: Some(false),
                        question_id: None,
                        origin: Some(&origin),
                        claim_due_schedule: Some(&job),
                    },
                ) {
                    Ok(posted) => {
                        if posted.seq > 0 && !posted.duplicate {
                            tracing::info!(
                                schedule_id = %job.id,
                                session_id = %job.session_id,
                                kind = job.kind.as_str(),
                                delivery_seq = posted.seq,
                                is_quota_park,
                                "schedule fired"
                            );
                        }
                    }
                    Err(err) if schedule_error_is_transient(&err) => {
                        tracing::debug!(
                            schedule_id = %job.id,
                            session_id = %job.session_id,
                            is_quota_park,
                            error = %err,
                            "schedule delivery deferred"
                        );
                        had_deferred = true;
                        continue;
                    }
                    Err(_) if svc.stopping.load(Ordering::Acquire) => return,
                    Err(err) => {
                        tracing::warn!(
                            schedule_id = %job.id,
                            session_id = %job.session_id,
                            is_quota_park,
                            error = %err,
                            "schedule delivery failed"
                        );
                        if schedule_error_is_permanent(&err) {
                            let _ = history::delete_due_schedule(&svc.state, &job.id, job.next_at);
                        } else {
                            had_unclassified_error = true;
                        }
                        continue;
                    }
                }
            }
            if had_unclassified_error {
                consecutive_failures = consecutive_failures.saturating_add(1);
            } else {
                consecutive_failures = 0;
            }
            if let Ok(pending) = history::pending_job_wakes(&svc.state) {
                for job in pending {
                    if svc.stopping.load(Ordering::Acquire) {
                        return;
                    }
                    if !deliver_job_wake(&svc, &job) {
                        had_deferred = true;
                    }
                }
            }
            let has_scoped_watches = dispatch_scoped_watches(&svc);
            let wait = if had_unclassified_error {
                let backoff_ms = 250u64
                    .saturating_mul(1u64 << consecutive_failures.saturating_sub(1).min(7))
                    .min(30_000);
                Duration::from_millis(backoff_ms)
            } else if had_deferred {
                Duration::from_millis(250)
            } else {
                let base = match history::next_schedule_due_ms(&svc.state).ok().flatten() {
                    Some(next_at) => {
                        let ms = (next_at - crate::schedule::now_millis()).max(1) as u64;
                        Duration::from_millis(ms.min(30_000))
                    }
                    None => Duration::from_secs(30),
                };
                if has_scoped_watches {
                    base.min(Duration::from_secs(2))
                } else {
                    base
                }
            };
            let (lock, cvar) = &*svc.scheduler_wake;
            let woken = lock.lock().unwrap_or_else(|e| e.into_inner());
            if !woken.woken && !svc.stopping.load(Ordering::Acquire) {
                let wait = match woken.auto_wakes.values().min() {
                    Some(at) => wait.min(Duration::from_millis(
                        (*at - crate::schedule::now_millis()).max(0) as u64,
                    )),
                    None => wait,
                };
                let _ = cvar
                    .wait_timeout(woken, wait)
                    .unwrap_or_else(|e| e.into_inner());
            }
        }
    })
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
    let target = if raw == "parent" {
        match history::identity(&svc.state, caller).map_err(OpError::classify)? {
            Some((Some(parent), _)) => Ok(parent),
            _ => Err(OpError::new(
                crate::rpc::types::RpcErrorCode::Invalid,
                "this session has no owner",
            )),
        }
    } else {
        history::resolve_session(&svc.state, raw).map_err(OpError::classify)
    }?;
    history::check_bot_target(&svc.state, caller, &target)
        .map_err(|e| OpError::new(crate::rpc::types::RpcErrorCode::Denied, e.to_string()))?;
    Ok(target)
}

fn session_running(svc: &Service, id: &str) -> bool {
    child_running(svc, id)
}

pub(crate) fn session_peers_op(
    svc: &Service,
    caller: &str,
) -> std::result::Result<Vec<Value>, OpError> {
    let running: HashSet<String> = svc
        .registry
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, slot)| slot.entry.lock().unwrap().working)
        .map(|(id, _)| id.clone())
        .collect();
    let workspace = history::bot_workspace(&svc.state, caller).map_err(OpError::classify)?;
    let rows = history::peer_statuses(&svc.state, &running, workspace.as_deref())
        .map_err(OpError::classify)?;
    let sessions = rows
        .into_iter()
        .map(|(row, status)| {
            json!({
                "session_id": row.id,
                "name": row.name,
                "workspace": row.workspace,
                "project": row.project,
                "is_bot": row.is_bot,
                "bot_scope": row.is_bot.then_some(if row.workspace_bot { "workspace" } else { "global" }),
                "archived": row.archived,
                "parent": row.parent,
                "fork_parent": row.fork_parent,
                "status": status,
            })
        })
        .collect();
    Ok(sessions)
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

#[allow(clippy::too_many_arguments)]
pub(crate) fn session_send_op(
    svc: &Service,
    caller: &str,
    raw_target: &str,
    text: &str,
    how: &str,
    notify: Option<bool>,
    origin: Option<&Value>,
    turn_id: Option<&str>,
) -> std::result::Result<(String, Posted), OpError> {
    if text.trim().is_empty() {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            "session.send needs text",
        ));
    }
    if !matches!(how, "queue" | "steer" | "redirect" | "inject") {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            "how must be queue, steer, redirect or inject",
        ));
    }
    let target = caller_target_op(svc, caller, raw_target)?;
    let turn = sender_turn(svc, caller);
    let posted = post_to_turn(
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
            question_id: None,
            origin,
            claim_due_schedule: None,
        },
        turn_id,
    )
    .map_err(OpError::classify)?;
    Ok((target, posted))
}

/// Queue a question and return its id. The asker waits on the subscription.
pub(crate) fn session_ask_op(
    svc: &Service,
    caller: &str,
    raw_target: &str,
    text: &str,
) -> std::result::Result<String, OpError> {
    if text.trim().is_empty() {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            "session.ask needs text",
        ));
    }
    let target = caller_target_op(svc, caller, raw_target)?;
    if target == caller {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            "a session cannot ask itself",
        ));
    }
    let id = history::new_id();
    let depth = sender_depth(svc, caller);
    history::insert_question(&svc.state, &id, caller, depth, &target, text)
        .map_err(OpError::classify)?;
    let sender_turn_id = sender_turn(svc, caller);
    let posted = match post_message(
        svc,
        &target,
        AgentSend {
            text,
            how: "queue",
            from: caller,
            from_name: session_name(svc, caller),
            sender_depth: depth,
            sender_turn: &sender_turn_id,
            callback: false,
            retain_when_idle: false,
            notify: Some(false),
            question_id: Some(&id),
            origin: None,
            claim_due_schedule: None,
        },
    ) {
        Ok(posted) => posted,
        Err(error) => {
            let _ = history::delete_question(&svc.state, &id);
            return Err(OpError::classify(error));
        }
    };
    if posted.duplicate {
        let _ = history::delete_question(&svc.state, &id);
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            "duplicate question",
        ));
    }
    if posted.retained {
        let _ = history::delete_question(&svc.state, &id);
        let agents = svc.agents();
        let limit = agents.max_wake_depth;
        if let Some(limit) = limit
            && depth >= limit
        {
            return Err(OpError::new(
                crate::rpc::types::RpcErrorCode::Limit,
                format!("max_wake_depth {limit} reached"),
            ));
        }
        let cap = agents.max_unattended_wakes;
        let wakes = history::unattended_wakes(&svc.state, &target).map_err(OpError::classify)?;
        if let Some(cap) = cap
            && wakes >= cap
        {
            return Err(OpError::new(
                crate::rpc::types::RpcErrorCode::Limit,
                format!("max_unattended_wakes {cap} reached"),
            ));
        }
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Busy,
            format!("session {target} is paused"),
        ));
    }
    Ok(id)
}

/// The asked session answers. A second answer is `already_resolved`.
pub(crate) fn question_reply_op(
    svc: &Service,
    caller: &str,
    question_id: &str,
    text: &str,
) -> std::result::Result<(), OpError> {
    let Some(target) =
        history::question_target(&svc.state, question_id).map_err(OpError::classify)?
    else {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::NotFound,
            format!("unknown question {question_id}"),
        ));
    };
    if target != caller {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Denied,
            "only the asked session can reply",
        ));
    }
    let Some(answered) =
        history::resolve_question(&svc.state, question_id, text).map_err(OpError::classify)?
    else {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::AlreadyResolved,
            "already_resolved",
        ));
    };
    svc.notify_question_change();
    publish_on(
        svc,
        &answered.target,
        "inbox",
        "question_answered",
        &json!({"question_id": question_id, "text": text}),
    );
    if !answered.waiting {
        queue_answer(
            svc,
            &answered.asker,
            answered.asker_depth,
            &answered.target,
            text,
        );
    }
    Ok(())
}

/// The asker left before the answer. A reply that already landed is queued;
/// one that arrives later sees `waiting=0` and queues itself.
pub(crate) fn release_asker(svc: &Service, id: &str) {
    let text = match history::stop_waiting(&svc.state, id) {
        Ok(history::WaitStop::Answer(text)) => text,
        _ => return,
    };
    let Ok(Some(route)) = history::question_route(&svc.state, id) else {
        return;
    };
    queue_answer(svc, &route.asker, route.asker_depth, &route.target, &text);
}

fn queue_answer(svc: &Service, asker: &str, depth: u32, target: &str, text: &str) {
    let _ = post_message(
        svc,
        asker,
        AgentSend {
            text,
            how: "queue",
            from: target,
            from_name: session_name(svc, target),
            sender_depth: depth,
            sender_turn: "",
            callback: true,
            retain_when_idle: false,
            notify: Some(false),
            question_id: None,
            origin: None,
            claim_due_schedule: None,
        },
    );
}

fn publish_on_locked(
    svc: &Service,
    slot: &SessionSlot,
    guard: &mut Entry,
    turn: &str,
    kind: &str,
    payload: &Value,
) {
    if let Ok(event) = history::publish(&svc.state, &slot.id, turn, kind, payload, |event| {
        notify_watchers(
            &slot.id,
            &slot.workspace,
            &slot.project,
            &svc.watchers,
            event,
        );
    }) {
        send_event(guard, &event);
        if is_scoped_watch_kind(kind) {
            svc.wake_scheduler();
        }
    }
}

fn publish_on(svc: &Service, session: &str, turn: &str, kind: &str, payload: &Value) {
    let Ok(slot) = slot(&svc.registry, &svc.state, session) else {
        return;
    };
    let _events = slot.event_lock.lock().unwrap();
    let mut guard = slot.entry.lock().unwrap();
    publish_on_locked(svc, &slot, &mut guard, turn, kind, payload);
}

fn pause_queue(svc: &Service, slot: &SessionSlot, guard: &mut Entry, reason: &str) {
    for dropped in &guard.queue {
        if let Err(error) = history::mark_retained(&svc.state, &slot.id, dropped.seq) {
            tracing::warn!(session_id = %slot.id, seq = dropped.seq, %error, "failed to retain dropped queue item");
        }
    }
    clear_queue_questions(svc, slot, guard, reason);
}

fn clear_queue_questions(svc: &Service, slot: &SessionSlot, guard: &mut Entry, reason: &str) {
    while let Some(dropped) = guard.queue.pop_front() {
        resolve_dropped_question(svc, slot, guard, dropped.seq, reason);
    }
}

fn resolve_dropped_question(
    svc: &Service,
    slot: &SessionSlot,
    guard: &mut Entry,
    seq: i64,
    reason: &str,
) {
    let Ok(Some(question_id)) = history::event_question(&svc.state, &slot.id, seq) else {
        return;
    };
    if history::resolve_question(&svc.state, &question_id, reason)
        .ok()
        .flatten()
        .is_some()
    {
        svc.notify_question_change();
        publish_on_locked(
            svc,
            slot,
            guard,
            "inbox",
            "question_answered",
            &json!({"question_id": question_id, "text": reason}),
        );
    }
}

pub(crate) fn turn_watch(svc: &Service, id: &str) -> Result<history::TurnWatch> {
    let slot = svc.registry.lock().unwrap().get(id).cloned();
    if let Some(slot) = slot {
        let guard = slot.entry.lock().unwrap();
        if guard.undoing {
            return Ok(history::TurnWatch::Pending);
        }
        if guard.working {
            let active_turn = guard.active.as_ref().map(|t| t.id.clone());
            drop(guard);
            if let Some(active_turn) = active_turn {
                if let Some(event) = history::turn_outcome(&svc.state, id)?
                    && event.turn == active_turn
                {
                    return Ok(history::TurnWatch::Finished(event));
                }
                return Ok(history::TurnWatch::Pending);
            }
        }
    }
    history::turn_watch(&svc.state, id)
}

/// A turn that ends without `reply` answers the questions it was showing.
fn deliver_answers(svc: &Service, target: &str, turn_id: &str, text: &str) {
    let ids = match history::unresolved_questions(&svc.state, target, turn_id) {
        Ok(ids) => ids,
        Err(_) => return,
    };
    for id in ids {
        let answered = match history::resolve_question(&svc.state, &id, text) {
            Ok(Some(row)) => row,
            _ => continue,
        };
        svc.notify_question_change();
        publish_on(
            svc,
            target,
            turn_id,
            "question_answered",
            &json!({"question_id": id, "text": text}),
        );
        if !answered.waiting {
            queue_answer(
                svc,
                &answered.asker,
                answered.asker_depth,
                &answered.target,
                text,
            );
        }
    }
}

pub(crate) fn session_peer_cancel_op(
    svc: &Service,
    caller: &str,
    raw_target: &str,
    turn_id: Option<&str>,
) -> std::result::Result<(), OpError> {
    let target = caller_target_op(svc, caller, raw_target)?;
    cancel_running_turn(svc, &target, turn_id)
}

pub(crate) fn session_peer_control_op(
    svc: &Service,
    caller: &str,
    raw_target: &str,
    op: ControlOp,
) -> std::result::Result<String, OpError> {
    let is_set_model = matches!(&op, ControlOp::SetModel(_));
    if matches!(op, ControlOp::SetPermissions { .. }) {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Denied,
            "the model cannot change the sandbox",
        ));
    }
    let target = caller_target_op(svc, caller, raw_target)?;
    let slot = slot(&svc.registry, &svc.state, &target).map_err(OpError::classify)?;
    let stored = history::stored_config(&svc.state, &target).map_err(OpError::classify)?;
    let wanted = match &op {
        ControlOp::SetModel(name) => CatalogUse::Model(name),
        _ => CatalogUse::Turn,
    };
    let config = Config::load_for(
        Options {
            workspace: Some(PathBuf::from(&slot.workspace)),
            state_dir: Some(svc.state.clone()),
            config: stored.config_path,
            ..Default::default()
        },
        Some(wanted),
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
        turn_notify: svc.turn_notify.clone(),
    };
    svc.notify_turn_change();
    let result: std::result::Result<String, OpError> = (|| {
        let mut session = Session::resume(&config, &target).map_err(OpError::classify)?;
        session.set_event_lock(Arc::clone(&slot.event_lock));
        observe(&mut session, &slot, svc);
        let (backend, backend_profile, acp_session_id) =
            history::session_backend(&svc.state, &target).map_err(OpError::classify)?;
        if backend == "acp" {
            let profile = backend_profile.as_deref().ok_or_else(|| {
                OpError::new(
                    crate::rpc::types::RpcErrorCode::Failed,
                    "ACP session is missing backend_profile",
                )
            })?;
            run_acp_control(
                svc,
                &config,
                &mut session,
                profile,
                acp_session_id.as_deref(),
                op,
            )
        } else {
            session.run_control(&config, op).map_err(OpError::classify)
        }
    })();
    drop(flag);
    flush_pending_idle_reload(svc, &slot);
    let report = result?;
    if is_set_model {
        let _ = history::delete_quota_park_schedules(&svc.state, &target);
    }
    Ok(report)
}

fn watch_matches_source(watch: &history::ScopedWatch, event: &Event) -> bool {
    let Some(expected) = watch.source_id.as_deref() else {
        return true;
    };
    match event.kind.as_str() {
        "job_exited" | "result_published" => event.payload["id"].as_str() == Some(expected),
        "agent_report" => {
            event.payload["turn_id"].as_str() == Some(expected) || event.turn == expected
        }
        "decision_opened" => event.payload["decision_id"].as_str() == Some(expected),
        "turn_finished" | "turn_failed" => event.turn == expected,
        _ => false,
    }
}

fn format_scoped_watch_text(watch: &history::ScopedWatch, event: &Event) -> String {
    let p = &event.payload;
    let summary = match event.kind.as_str() {
        "job_exited" => {
            let id = p["id"].as_str().unwrap_or_default();
            let state = p["state"].as_str().unwrap_or_default();
            let exit = p["exitCode"]
                .as_i64()
                .map_or_else(|| "none".to_owned(), |c| c.to_string());
            let name = p["name"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(|n| format!(" ({n})"))
                .unwrap_or_default();
            format!("job_exited {id}{name} state={state} exit={exit}")
        }
        "result_published" => {
            let id = p["id"].as_str().unwrap_or_default();
            let title = p["title"].as_str().unwrap_or_default();
            let count = p["artifacts"].as_array().map_or(0, Vec::len);
            format!("result_published {id} title={title} artifacts={count}")
        }
        "agent_report" => {
            let raw = p["summary"].as_str().unwrap_or_default().trim();
            let brief: String = raw.chars().take(120).collect();
            format!("agent_report turn={} {brief}", event.turn)
        }
        "decision_opened" => {
            let id = p["decision_id"].as_str().unwrap_or_default();
            format!("decision_opened {id}")
        }
        other => format!("{other} turn={}", event.turn),
    };
    match watch.prompt.as_deref().filter(|s| !s.is_empty()) {
        Some(prompt) => format!("{prompt}\n[{summary}]"),
        None => summary,
    }
}

fn finish_watch_event(svc: &Service, watch: &history::ScopedWatch, cursor: i64) -> bool {
    if watch.once {
        let _ = history::delete_watch(&svc.state, &watch.holder, &watch.id);
        true
    } else {
        let _ = history::advance_watch_cursor(&svc.state, &watch.id, cursor);
        false
    }
}

fn dispatch_scoped_watches(svc: &Service) -> bool {
    let Ok(watches) = history::scoped_watches(&svc.state) else {
        return false;
    };
    let has_watches = !watches.is_empty();
    for watch in watches {
        if svc.stopping.load(Ordering::Acquire) {
            return has_watches;
        }
        let Ok(events) = history::watch_events_since(&svc.state, &watch.target, watch.last_cursor)
        else {
            continue;
        };
        if events.is_empty() {
            continue;
        }
        let target_name = session_name(svc, &watch.target);
        for event in events {
            if svc.stopping.load(Ordering::Acquire) {
                return has_watches;
            }
            if !watch.on.iter().any(|kind| kind == &event.kind)
                || !watch_matches_source(&watch, &event)
            {
                let _ = history::advance_watch_cursor(&svc.state, &watch.id, event.cursor);
                continue;
            }
            if watch.wake {
                let shared_job = if event.kind == "job_exited" && watch.holder == watch.target {
                    // A manual stop also cancels the owner's watch-based wake.
                    if event.payload["state"] == "stopped" {
                        if watch.once && watch.source_id.is_some() {
                            let _ = history::delete_watch(&svc.state, &watch.holder, &watch.id);
                            break;
                        }
                        let _ = history::advance_watch_cursor(&svc.state, &watch.id, event.cursor);
                        continue;
                    }
                    event.payload["id"]
                        .as_str()
                        .and_then(|id| history::get_job(&svc.state, id).ok().flatten())
                        .filter(|job| {
                            job.wake && matches!(job.state.as_str(), "succeeded" | "failed")
                        })
                } else {
                    None
                };
                let _job_guard = if let Some(job) = &shared_job {
                    let mut jobs = svc.jobs.lock().unwrap();
                    if !jobs.wake_in_flight.insert(job.id.clone()) {
                        break;
                    }
                    Some(JobWakeGuard {
                        jobs: Arc::clone(&svc.jobs),
                        id: job.id.clone(),
                    })
                } else {
                    None
                };
                let from = match &shared_job {
                    Some(job) => format!("job:{}", job.id),
                    None => format!("watch:{}:{}", watch.id, event.cursor),
                };
                if let Ok(Some(seq)) =
                    history::find_inbox_event_by_from(&svc.state, &watch.holder, &from)
                {
                    if let Some(job) = &shared_job
                        && job.wake_status == "pending"
                    {
                        let _ = history::set_job_wake_delivered(&svc.state, &job.id, seq);
                    }
                    if finish_watch_event(svc, &watch, event.cursor) {
                        break;
                    }
                    continue;
                }
                let text = match &shared_job {
                    Some(job) => job_wake_text(&svc.state, job, Some(event.cursor)),
                    None => format_scoped_watch_text(&watch, &event),
                };
                let from_name = shared_job
                    .as_ref()
                    .and_then(|job| job.name.clone())
                    .or_else(|| target_name.clone());
                let origin = json!({"channel": &from});
                match post_message(
                    svc,
                    &watch.holder,
                    AgentSend {
                        text: &text,
                        how: "queue",
                        from: &from,
                        from_name,
                        sender_depth: watch.setter_depth,
                        sender_turn: "",
                        callback: true,
                        retain_when_idle: false,
                        notify: Some(false),
                        question_id: None,
                        origin: Some(&origin),
                        claim_due_schedule: None,
                    },
                ) {
                    Ok(posted) if posted.seq > 0 || posted.duplicate => {
                        if let Some(job) = &shared_job
                            && posted.seq > 0
                        {
                            let _ =
                                history::set_job_wake_delivered(&svc.state, &job.id, posted.seq);
                        }
                        if finish_watch_event(svc, &watch, event.cursor) {
                            break;
                        }
                    }
                    Ok(_) => break,
                    Err(err) if schedule_error_is_transient(&err) => {
                        break;
                    }
                    Err(_) if svc.stopping.load(Ordering::Acquire) => return has_watches,
                    Err(err) => {
                        tracing::warn!(
                            watch_id = %watch.id,
                            session_id = %watch.holder,
                            error = %err,
                            "watch delivery failed"
                        );
                        if schedule_error_is_permanent(&err) {
                            let _ = history::delete_watch(&svc.state, &watch.holder, &watch.id);
                        }
                        break;
                    }
                }
            } else if watch.inject {
                let from = format!("watch:{}:{}", watch.id, event.cursor);
                if let Ok(Some(_)) =
                    history::find_inbox_event_by_from(&svc.state, &watch.holder, &from)
                {
                    if finish_watch_event(svc, &watch, event.cursor) {
                        break;
                    }
                    continue;
                }
                let text = format_scoped_watch_text(&watch, &event);
                let origin = json!({"channel": &from});
                match post_message(
                    svc,
                    &watch.holder,
                    AgentSend {
                        text: &text,
                        how: "inject",
                        from: &from,
                        from_name: target_name.clone(),
                        sender_depth: watch.setter_depth,
                        sender_turn: "",
                        callback: true,
                        retain_when_idle: false,
                        notify: Some(false),
                        question_id: None,
                        origin: Some(&origin),
                        claim_due_schedule: None,
                    },
                ) {
                    Ok(posted) if posted.seq > 0 || posted.duplicate => {
                        if finish_watch_event(svc, &watch, event.cursor) {
                            break;
                        }
                    }
                    Ok(_) => break,
                    Err(err) if schedule_error_is_transient(&err) => break,
                    Err(_) if svc.stopping.load(Ordering::Acquire) => return has_watches,
                    Err(err) => {
                        tracing::warn!(
                            watch_id = %watch.id,
                            session_id = %watch.holder,
                            error = %err,
                            "watch inject delivery failed"
                        );
                        if schedule_error_is_permanent(&err) {
                            let _ = history::delete_watch(&svc.state, &watch.holder, &watch.id);
                        }
                        break;
                    }
                }
            } else {
                // Notify-only W2 watches record a replayable session_notice and never wake or steer.
                let from = format!("watch:{}", watch.id);
                if let Ok(Some(_)) =
                    history::find_watch_notice_event(&svc.state, &watch.holder, &from, event.cursor)
                {
                    if finish_watch_event(svc, &watch, event.cursor) {
                        break;
                    }
                    continue;
                }
                let text = format_scoped_watch_text(&watch, &event);
                let payload = json!({
                    "text": text,
                    "level": "info",
                    "from": from,
                    "source_session": watch.target,
                    "source_kind": event.kind,
                    "source_turn": event.turn,
                    "source_cursor": event.cursor,
                    "source_id": watch.source_id,
                    "created_at": crate::schedule::now_millis(),
                });
                let Ok(holder_slot) = slot(&svc.registry, &svc.state, &watch.holder) else {
                    let _ = history::delete_watch(&svc.state, &watch.holder, &watch.id);
                    break;
                };
                match history::publish(
                    &svc.state,
                    &holder_slot.id,
                    "watch",
                    "session_notice",
                    &payload,
                    |ev| {
                        notify_watchers(
                            &holder_slot.id,
                            &holder_slot.workspace,
                            &holder_slot.project,
                            &svc.watchers,
                            ev,
                        );
                    },
                ) {
                    Ok(published) => {
                        let mut guard = holder_slot.entry.lock().unwrap();
                        send_event(&mut guard, &published);
                        drop(guard);
                        if finish_watch_event(svc, &watch, event.cursor) {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        }
    }
    has_watches
}

pub(crate) fn session_watch_op(
    svc: &Service,
    params: &crate::rpc::types::SessionWatchParams,
) -> std::result::Result<String, OpError> {
    let on = &params.on;
    if on.is_empty()
        || !on.iter().all(|kind| {
            matches!(
                kind.as_str(),
                "turn_finished"
                    | "turn_failed"
                    | "decision_opened"
                    | "job_exited"
                    | "agent_report"
                    | "result_published"
            )
        })
    {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            "watch on must be turn_finished, turn_failed, decision_opened, job_exited, agent_report or result_published",
        ));
    }
    let clean_source = params
        .source_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let clean_prompt = params
        .prompt
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let has_w2_kind = on.iter().any(|kind| {
        matches!(
            kind.as_str(),
            "job_exited" | "agent_report" | "result_published"
        )
    });
    let scoped = clean_source.is_some() || clean_prompt.is_some() || has_w2_kind;
    let target = caller_target_op(svc, &params.session_id, &params.target)?;
    let depth = sender_depth(svc, &params.session_id);
    let watch_id = history::replace_watch_with_inject(
        &svc.state,
        history::NewWatch {
            holder: &params.session_id,
            target: &target,
            on,
            wake: params.wake.unwrap_or(false),
            once: params.once.unwrap_or(false),
            setter_depth: depth,
            source_id: clean_source,
            prompt: clean_prompt,
            scoped,
        },
        params.inject,
    )
    .map_err(OpError::classify)?;
    if scoped {
        svc.wake_scheduler();
    }
    Ok(watch_id)
}

pub(crate) fn session_unwatch_target_op(
    svc: &Service,
    caller: &str,
    raw_target: &str,
) -> std::result::Result<(), OpError> {
    let target = caller_target_op(svc, caller, raw_target)?;
    history::clear_watch(&svc.state, caller, &target).map_err(OpError::classify)
}

fn model(session: &Session, observer: Shared, turn_id: &str) -> Result<Chat> {
    let mut model = session.model()?;
    model.set_cancellation(session.cancellation().clone());
    let turn_id = turn_id.to_owned();
    model.set_delta_sink(Box::new(move |delta| {
        let mut guard = observer.lock().unwrap();
        if let Some(turn) = guard.active.as_ref().filter(|t| t.id == turn_id) {
            turn.stream.lock().unwrap().delta(&delta);
        }
        if guard.subscribers.is_empty() {
            return;
        }
        let notif = match delta {
            Delta::Text(text) => SessionNotification::Delta {
                turn_id: Some(turn_id.clone()),
                delta: text.to_owned(),
            },
            Delta::Reasoning(text) => SessionNotification::ReasoningDelta {
                turn_id: Some(turn_id.clone()),
                delta: text.to_owned(),
            },
            Delta::ToolCall => SessionNotification::ToolCallStarted {
                turn_id: Some(turn_id.clone()),
            },
        };
        send_all(&mut guard, Frame::Session(Arc::new(notif)));
    }));
    Ok(model)
}

/// Hand every event a session writes to its subscribers, and every lifecycle
/// event to the watchers.
fn observe(session: &mut Session, slot: &SessionSlot, svc: &Service) {
    let (id, workspace, project) = (
        slot.id.clone(),
        slot.workspace.clone(),
        slot.project.clone(),
    );
    let watchers = Arc::clone(&svc.watchers);
    session.set_publisher(Box::new(move |event: &Event| {
        notify_watchers(&id, &workspace, &project, &watchers, event)
    }));
    let entry = Arc::clone(&slot.entry);
    let scheduler_wake = Arc::clone(&svc.scheduler_wake);
    let turn_notify = svc.turn_notify.clone();
    session.observe(Box::new(move |event: &Event| {
        let mut guard = entry.lock().unwrap();
        let mut rollback = None;
        if let Some(turn) = guard.active.as_ref().filter(|t| t.id == event.turn) {
            let mut stream = turn.stream.lock().unwrap();
            stream.event(event);
            if event.kind == "model_retry" {
                rollback = Some((stream.committed_text, stream.committed_reasoning));
            }
        }
        if !guard.subscribers.is_empty() {
            let mut payload = event.payload.clone();
            if let Some((text_bytes, reasoning_bytes)) = rollback {
                payload["rollback"] = json!(true);
                payload["text_bytes"] = json!(text_bytes);
                payload["reasoning_bytes"] = json!(reasoning_bytes);
            }
            send_all(
                &mut guard,
                Frame::Session(Arc::new(SessionNotification::Event {
                    seq: event.seq,
                    cursor: event.cursor,
                    at: event.at.clone(),
                    turn_id: event.turn.clone(),
                    kind: event.kind.clone(),
                    payload,
                })),
            );
        }
        drop(guard);
        if is_scoped_watch_kind(&event.kind) {
            wake_scheduler(&scheduler_wake);
        }
        if matches!(
            event.kind.as_str(),
            "turn_finished" | "turn_failed" | "turn_cancelled"
        ) {
            turn_notify.send_modify(|v| *v = v.wrapping_add(1));
        }
    }));
}

/// Hand the events of a session opened for reading to its subscribers.
pub(crate) fn observe_reader(svc: &Service, session: &mut Session) -> Result<()> {
    let slot = slot(&svc.registry, &svc.state, session.id())?;
    observe(session, &slot, svc);
    Ok(())
}

struct DriveGuard {
    slot: SessionSlot,
    turn_notify: watch::Sender<u64>,
    armed: bool,
}

impl Drop for DriveGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if let Ok(mut guard) = self.slot.entry.lock() {
            guard.active = None;
            guard.working = false;
            guard.delivering.clear();
            guard.queue.clear();
            guard.ops.clear();
            guard.pending_acp_controls.clear();
            guard.steers.clear();
            guard.held.clear();
            guard.redirect = None;
            notify_decisions(&guard);
            guard.decisions.clear();
            guard.decision_summary = None;
            send_idle(&mut guard);
        }
        self.slot.turn_released.notify_all();
        self.turn_notify.send_modify(|v| *v = v.wrapping_add(1));
    }
}

/// Run the turns of a session one after another while it has work: the one
/// that was submitted, then the queued or redirected ones.
fn drive(
    mut session: Session,
    mut config: Config,
    slot: SessionSlot,
    mut work: Work,
    svc: Service,
) {
    let mut exit_guard = DriveGuard {
        slot: slot.clone(),
        turn_notify: svc.turn_notify.clone(),
        armed: true,
    };
    session.set_hosted();
    // Child kernels belong to this drive loop. Dropping the session after
    // the queue drains reaps both process groups, even on cancellation.
    if !slot.is_subagent() {
        session.kernels = slot.kernels.clone();
    }
    let mut session = Some(session);
    loop {
        let Work {
            op,
            images,
            source_seq,
            origin,
            from,
            from_name,
            surface,
            injected,
            turn,
        } = work;
        let is_compact = matches!(op, TurnOp::Compact { .. });
        let is_message = matches!(op, TurnOp::Message(_));
        svc.clear_auto_wake(&slot.id);
        let _ = history::delete_quota_park_schedules(&svc.state, &slot.id);
        let active = session.as_mut().unwrap();
        active.set_cancellation(turn.cancellation.clone());
        active.set_ask(asker(&svc, &slot, &turn.id, &turn.cancellation));
        active.set_confirm(confirmer(&svc, &slot, &turn.id, &turn.cancellation));
        active.set_inbox(turn.steerable.load(Ordering::Acquire).then(|| {
            Box::new(DaemonInbox {
                entry: Arc::clone(&slot.entry),
                turn: Arc::clone(&turn),
            }) as Box<dyn Inbox>
        }));
        active.set_client_surface(if is_message { surface } else { None });
        active.set_pending_injects(if is_message { injected } else { Vec::new() });
        let question_id = if matches!(op, TurnOp::Message(_)) {
            let question_id = source_seq.and_then(|seq| {
                history::event_question(&svc.state, active.id(), seq)
                    .ok()
                    .flatten()
            });
            if let Some(id) = &question_id {
                let _ = history::bind_question(&svc.state, id, &turn.id);
            }
            question_id
        } else {
            None
        };
        let outcome = history::unattended_wakes(&svc.state, active.id())
            .and_then(|unattended| {
                if let Some(sender) = from.as_deref().filter(|s| s.starts_with("remote:")) {
                    history::delivery::claim(
                        &svc.state,
                        active.id(),
                        source_seq.ok_or("missing remote delivery sequence")?,
                        &turn.id,
                        sender,
                    )?;
                }
                let started_at = turn.stream.lock().unwrap().view.started_at;
                active.turn_started(
                    &turn.id,
                    started_at,
                    op.kind(),
                    origin.as_ref(),
                    turn.depth,
                    from.as_deref().map(|id| (id, from_name.as_deref())),
                    unattended,
                )
            })
            .and_then(|()| {
                if let Some(auto) = history::auto_state_at(&svc.state, active.id())?
                    && let Some(ms) = auto.budget.time_ms
                {
                    let deadline_ms = auto.started_at.saturating_add(ms as i64);
                    if crate::schedule::now_millis() >= deadline_ms {
                        turn.cancellation
                            .cancel_because("budget exhausted: time limit reached");
                    } else {
                        spawn_auto_deadline(&svc, active.id(), &turn, auto.started_at, deadline_ms);
                    }
                }
                let mut decider = Decider {
                    svc: &svc,
                    slot: &slot,
                    turn: &turn.id,
                    cancellation: Some(active.cancellation().clone()),
                    gone: None,
                    rule: svc.decisions().write,
                };
                let (backend, backend_profile, acp_session_id) =
                    history::session_backend(&svc.state, active.id())?;
                if backend == "acp" {
                    drive_acp_turn(
                        active,
                        &config,
                        &slot,
                        &svc,
                        &turn,
                        op,
                        &images,
                        source_seq,
                        origin.as_ref(),
                        from.as_deref(),
                        from_name.as_deref(),
                        question_id.as_deref(),
                        &mut decider,
                        backend_profile.as_deref(),
                        acp_session_id.as_deref(),
                    )
                } else {
                    match op {
                        TurnOp::Message(text) => {
                            let source = from.as_ref().map(|id| AgentSource {
                                id: id.as_str(),
                                name: from_name.as_deref(),
                                depth: turn.depth,
                                question_id: question_id.as_deref(),
                            });
                            let entry = Arc::clone(&slot.entry);
                            let model_turn = turn.id.clone();
                            active.turn_from_with(
                                |session| model(session, entry, &model_turn),
                                &text,
                                &images,
                                source_seq,
                                origin.as_ref(),
                                source.as_ref(),
                                &mut decider,
                            )
                        }
                        op => {
                            let res = active.run_turn_op(&config, op, &mut decider, |session| {
                                model(session, Arc::clone(&slot.entry), &turn.id)
                            });
                            if is_compact {
                                res.and_then(|report| {
                                    active.finish_compact(&turn.id, &report)?;
                                    Ok(report)
                                })
                            } else {
                                res
                            }
                        }
                    }
                }
            });
        // A failure before the turn's last event leaves no end in history;
        // whoever follows the session must still learn that the turn is over.
        if let Err(error) = &outcome {
            let _ = active.fail_turn(&turn.id, &error.to_string());
        }
        let quota_park = if is_message
            && !turn.cancellation.is_cancelled()
            && let Err(error) = &outcome
            && let Some(parked) = error.downcast_ref::<crate::provider::chat::QuotaParked>()
        {
            Some((parked.wait, parked.reason.clone()))
        } else {
            None
        };
        let turn_id = turn.id.clone();
        let watch = match &outcome {
            Ok(text) => Some((
                "turn_finished",
                format!(
                    "turn_finished\n{text}{}",
                    worktree_notice(&svc, active.id(), &slot.workspace)
                ),
            )),
            Err(error) if !turn.cancellation.is_cancelled() => Some((
                "turn_failed",
                format!(
                    "turn_failed\n{error}{}",
                    worktree_notice(&svc, active.id(), &slot.workspace)
                ),
            )),
            _ => None,
        };
        let children = turn.children.lock().unwrap().take().unwrap();
        for child in children.into_iter().filter_map(|child| child.upgrade()) {
            child.cancellation.cancel_because(OWNER_ENDED);
        }
        match &outcome {
            Ok(text) => deliver_answers(&svc, &slot.id, &turn_id, text),
            Err(error) => deliver_answers(&svc, &slot.id, &turn_id, &error.to_string()),
        }
        flush_pending_acp_controls(&svc, &slot, session.as_mut().unwrap(), &config);
        flush_pending_session_reload(&svc, &slot, session.as_mut().unwrap(), &mut config);
        let (next, auto_prompt) = close(&svc, &slot, &turn, outcome, quota_park, &mut session);
        slot.turn_released.notify_all();
        if let Some((kind, body)) = watch {
            fire_watches(&svc, &slot.id, kind, &body);
            let report = turn.stream.lock().unwrap().report.take();
            fire_notifies(&svc, &slot.id, &turn_id, &body, report);
        } else if turn.cancellation.is_cancelled() {
            let _ = history::clear_notifies_for_turn(&svc.state, &slot.id, &turn_id);
            let _ = history::take_notifies(&svc.state, &slot.id, &turn_id, false);
        }
        match next {
            Some(next) => work = next,
            None => {
                flush_pending_idle_reload(&svc, &slot);
                exit_guard.armed = false;
                if let Some(prompt) = auto_prompt
                    && !svc.stopping.load(Ordering::Acquire)
                {
                    continue_auto(&svc, &slot.id, &turn_id, &prompt);
                }
                return;
            }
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
    /// Whoever asked stopped waiting; the question is then rejected.
    gone: Option<&'a dyn Fn() -> bool>,
    rule: Decision,
}

impl Decider<'_> {
    /// Write the question, wait for its answer and record it. The answer is
    /// a rejection when the turn was cancelled while the question was open.
    /// A `question` carries what `praxis.ask_user` asked.
    fn ask(
        &mut self,
        kind: &str,
        summary: String,
        paths: Vec<String>,
        diff: &str,
        questions: Option<Value>,
    ) -> Result<Reply> {
        if self.cancelled() {
            return Ok(Self::rejected());
        }
        let deadline = self.rule.timeout.map(|timeout| Instant::now() + timeout);
        let id = history::new_id();
        let body = format!("decision_opened\n{summary}");
        let stored = summary.clone();
        let mut opened = json!({
            "decision_id": id,
            "kind": kind,
            "summary": summary,
            "paths": paths,
            "diff": diff,
        });
        if let Some(questions) = questions {
            opened["questions"] = questions;
        }
        if let Some(timeout) = self.rule.timeout {
            opened["expires_at"] = json!(now_millis() + timeout.as_millis() as u64);
            opened["on_timeout"] = json!(self.rule.on_timeout);
        }
        let (answer, proposals) = std::sync::mpsc::channel();
        {
            let _events = self.slot.event_lock.lock().unwrap();
            let mut guard = self.slot.entry.lock().unwrap();
            let event = history::publish(
                &self.svc.state,
                &self.slot.id,
                self.turn,
                "decision_opened",
                &opened,
                |event| self.notify(event),
            )?;
            if let Some(turn) = &guard.active {
                turn.stream.lock().unwrap().set_phase("decision");
            }
            guard.decisions.insert(id.clone(), answer);
            guard.decision_summary = Some(stored);
            send_event(&mut guard, &event);
        }
        self.svc.wake_scheduler();
        fire_watches(self.svc, &self.slot.id, "decision_opened", &body);
        fire_notifies(self.svc, &self.slot.id, self.turn, &body, None);
        let (mut reply, receipt) = loop {
            let poll = Duration::from_millis(200);
            let wait = deadline.map_or(poll, |d| {
                d.saturating_duration_since(Instant::now()).min(poll)
            });
            let proposal = match proposals.recv_timeout(wait) {
                Ok(proposal) => proposal,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    return Err("decision closed".into());
                }
            };
            if self.cancelled() || deadline.is_some_and(|d| Instant::now() >= d) {
                break (Self::rejected(), proposal.map(|p| p.receipt));
            }
            let Some(DecisionProposal { reply, receipt }) = proposal else {
                continue;
            };
            if reply.remember && (!reply.accepted || kind != "escalate") {
                let _ = receipt.send(Err(OpError::new(
                    crate::rpc::types::RpcErrorCode::Invalid,
                    "remember requires an accepted escalation",
                )));
                continue;
            }
            if reply.accepted
                && opened["questions"][0]["id"] == "plan_execution"
                && let Err(error) = crate::mode::plan::validate(
                    reply.answers.as_ref().unwrap_or(&Value::Null),
                    reply.can_control,
                )
            {
                let _ = receipt.send(Err(error));
                continue;
            }
            // ACP maps the first selected label back to its original option ID.
            if reply.origin.is_some()
                && reply.accepted
                && let Some(label) = reply
                    .answers
                    .as_ref()
                    .and_then(|a| a[0]["choices"][0].as_str())
                && opened["questions"][0]["options"]
                    .as_array()
                    .is_some_and(|options| {
                        options.iter().any(|option| {
                            option["label"] == label
                                && matches!(
                                    option["acp_kind"].as_str(),
                                    Some("allow_always" | "reject_always")
                                )
                        })
                    })
            {
                let _ = receipt.send(Err(OpError::new(
                    crate::rpc::types::RpcErrorCode::Denied,
                    "remote decisions cannot persist ACP permissions",
                )));
                continue;
            }
            if reply.accepted
                && let Some(questions) = opened.get("questions")
                && let Err(msg) = validate_form_answers(questions, reply.answers.as_ref())
            {
                let _ = receipt.send(Err(OpError::new(
                    crate::rpc::types::RpcErrorCode::Invalid,
                    msg,
                )));
                continue;
            }
            break (reply, Some(receipt));
        };
        // Match History::finish_turn: cancellation precedes the event lock.
        // The caller's gone callback may itself check cancellation.
        let gone = self.gone.is_some_and(|gone| gone());
        let slot = self.slot;
        let mut commit = |cancelled: bool| {
            let events = slot.event_lock.lock().unwrap();
            let committed = history::resolve_decision(
                &self.svc.state,
                &self.slot.id,
                self.turn,
                &id,
                || {
                    if cancelled {
                        reply = Self::rejected();
                        return json!({"accepted": false, "source": "cancelled"});
                    }
                    if deadline.is_some_and(|d| Instant::now() >= d) {
                        reply = Reply {
                            accepted: self.rule.on_timeout == OnTimeout::Accept,
                            origin: Some(json!({"channel": "timeout"})),
                            ..Self::rejected()
                        };
                        return json!({"accepted": reply.accepted, "source": "timeout",
                            "origin": reply.origin, "on_timeout": self.rule.on_timeout});
                    }
                    let mut resolved = json!({"accepted": reply.accepted, "source": "answer"});
                    if reply.remember {
                        resolved["remember"] = json!(true);
                    }
                    if let Some(answers) = &reply.answers {
                        resolved["answers"] = answers.clone();
                    }
                    if let Some(origin) = &reply.origin {
                        resolved["origin"] = origin.clone();
                    }
                    resolved
                },
                |event| self.notify(event),
            );
            (events, committed)
        };
        let (events, committed) = match &self.cancellation {
            Some(token) if !gone => {
                // Keep storage failures inside Ok so they never trigger a second write.
                token
                    .while_running(|| Ok(commit(false)))
                    .unwrap_or_else(|_| commit(true))
            }
            _ => commit(gone),
        };
        let cancel = {
            let mut guard = self.slot.entry.lock().unwrap();
            guard.decisions.remove(&id);
            if guard.decisions.is_empty() {
                guard.decision_summary = None;
                if let Some(turn) = &guard.active {
                    let mut stream = turn.stream.lock().unwrap();
                    if stream.view.phase == "decision" {
                        let executing = stream.view.execution_id.is_some();
                        stream.set_phase(if executing { "executing" } else { "waiting" });
                    }
                }
            }
            if let Ok(event) = &committed {
                send_event(&mut guard, event);
            }
            flush_held(self.svc, self.slot, &mut guard)
        };
        drop(events);
        if let Some(cancel) = cancel {
            cancel.cancel();
        }
        if let Some(receipt) = receipt {
            let _ = receipt.send(match &committed {
                Err(err) => Err(OpError::classify(err)),
                Ok(event) if event.payload["source"] == "answer" => Ok(()),
                Ok(_) => Err(OpError::new(
                    crate::rpc::types::RpcErrorCode::AlreadyResolved,
                    "already_resolved",
                )),
            });
        }
        committed?;
        Ok(reply)
    }

    /// Put the questions of `praxis.ask_user` to the user. `None` when they
    /// were not answered.
    fn question(&mut self, questions: Value) -> Result<Option<Value>> {
        let summary = questions[0]["question"]
            .as_str()
            .unwrap_or("question")
            .to_owned();
        let reply = self.ask("question", summary, Vec::new(), "", Some(questions))?;
        Ok(reply.answers.filter(|_| reply.accepted))
    }

    fn notify(&self, event: &Event) {
        notify_watchers(
            &self.slot.id,
            &self.slot.workspace,
            &self.slot.project,
            &self.svc.watchers,
            event,
        );
    }

    fn rejected() -> Reply {
        Reply {
            can_control: false,
            remember: false,
            accepted: false,
            answers: None,
            origin: None,
        }
    }

    fn cancelled(&self) -> bool {
        self.cancellation
            .as_ref()
            .is_some_and(|token| token.is_cancelled() || token.is_closed())
            || self.gone.is_some_and(|gone| gone())
    }
}

impl Approver for Decider<'_> {
    fn confirm(&mut self, path: &str, diff: &str) -> Result<bool> {
        self.ask(
            "write",
            format!("write {path}"),
            vec![path.to_owned()],
            diff,
            None,
        )
        .map(|reply| reply.accepted)
    }

    /// The question waits for the user: a timeout never lets a program out.
    fn escalate(&mut self, python: bool, code: &str, justification: &str) -> Result<bool> {
        let key = (python, code.to_owned());
        if self
            .slot
            .entry
            .lock()
            .unwrap()
            .approved_programs
            .contains(&key)
        {
            return Ok(true);
        }
        self.rule = Decision::default();
        let summary = match justification.trim() {
            "" => "run outside the sandbox",
            text => text,
        };
        let reply = self.ask("escalate", summary.to_owned(), Vec::new(), code, None)?;
        if reply.accepted && reply.remember {
            self.slot
                .entry
                .lock()
                .unwrap()
                .approved_programs
                .insert(key);
        }
        Ok(reply.accepted)
    }
}

impl UndoApprover for Decider<'_> {
    fn confirm(&mut self, paths: &[String], preview: &str) -> Result<bool> {
        self.ask(
            "undo",
            preview.lines().next().unwrap_or(UNDO).to_owned(),
            paths.to_vec(),
            preview,
            None,
        )
        .map(|reply| reply.accepted)
    }
}

/// Present structured user questions via the Praxis decision UI and wait for an answer.
pub(crate) fn ask_user_op(
    svc: &Service,
    session_id: &str,
    questions: Value,
    disconnected: Arc<AtomicBool>,
) -> std::result::Result<(bool, Option<Value>), OpError> {
    let Some(list) = questions.as_array() else {
        return Err(OpError::new(
            RpcErrorCode::Invalid,
            "questions must be a non-empty array",
        ));
    };
    if list.is_empty() {
        return Err(OpError::new(
            RpcErrorCode::Invalid,
            "questions must be a non-empty array",
        ));
    }
    for (idx, q) in list.iter().enumerate() {
        let has_question = q
            .get("question")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty());
        if !has_question {
            return Err(OpError::new(
                RpcErrorCode::Invalid,
                format!("question[{idx}] must include a non-empty \"question\" string"),
            ));
        }
        if q["type"].as_str() == Some("form") && q["fields"].as_array().is_none_or(Vec::is_empty) {
            return Err(OpError::new(
                RpcErrorCode::Invalid,
                "invalid form question: fields must be a non-empty list",
            ));
        }
    }
    let slot = slot(&svc.registry, &svc.state, session_id).map_err(OpError::classify)?;
    let (turn_id, cancellation) = {
        let guard = slot.entry.lock().unwrap();
        match &guard.active {
            Some(active) => (active.id.clone(), active.cancellation.clone()),
            None => ("mcp".to_owned(), Cancellation::new()),
        }
    };
    let gone_flag = || disconnected.load(Ordering::Acquire) || svc.stopping.load(Ordering::Acquire);
    let summary = questions[0]["question"]
        .as_str()
        .unwrap_or("question")
        .to_owned();
    let mut decider = Decider {
        svc,
        slot: &slot,
        turn: &turn_id,
        cancellation: Some(cancellation),
        gone: Some(&gone_flag),
        rule: Decision {
            timeout: svc.decisions().question.timeout,
            on_timeout: OnTimeout::Deny,
        },
    };
    let reply = decider
        .ask("question", summary, Vec::new(), "", Some(questions))
        .map_err(OpError::classify)?;
    Ok((reply.accepted, reply.answers.filter(|_| reply.accepted)))
}

/// How a program of this turn asks the user: a `question` decision.
fn asker(svc: &Service, slot: &SessionSlot, turn: &str, cancellation: &Cancellation) -> Ask {
    let (svc, slot, turn, cancellation) = (
        svc.clone(),
        slot.clone(),
        turn.to_owned(),
        cancellation.clone(),
    );
    Arc::new(move |questions, gone| {
        Decider {
            svc: &svc,
            slot: &slot,
            turn: &turn,
            cancellation: Some(cancellation.clone()),
            gone: Some(gone),
            rule: Decision {
                timeout: svc.decisions().question.timeout,
                on_timeout: OnTimeout::Deny,
            },
        }
        .question(questions)
    })
}

/// How a program of this turn asks the user to approve autonomous mode or a
/// revert: a `kind="auto"` or `kind="undo"` decision.
fn confirmer(
    svc: &Service,
    slot: &SessionSlot,
    turn: &str,
    cancellation: &Cancellation,
) -> Confirm {
    let (svc, slot, turn, cancellation) = (
        svc.clone(),
        slot.clone(),
        turn.to_owned(),
        cancellation.clone(),
    );
    Arc::new(move |kind, summary, paths, diff, gone| {
        let decisions = svc.decisions();
        let rule = match kind {
            "auto" => decisions.auto,
            "undo" => decisions.undo,
            _ => decisions.write,
        };
        Decider {
            svc: &svc,
            slot: &slot,
            turn: &turn,
            cancellation: Some(cancellation.clone()),
            gone: Some(gone),
            rule,
        }
        .ask(kind, summary, paths, &diff, None)
        .map(|reply| reply.accepted)
    })
}

/// Queue a model-requested refine or distill turn behind the active turn.
pub(crate) fn enqueue_turn_op(
    svc: &Service,
    id: &str,
    op: TurnOp,
) -> std::result::Result<(), OpError> {
    if !matches!(op, TurnOp::Refine { .. } | TurnOp::Distill { .. }) {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            "session/enqueue only accepts refine and distill",
        ));
    }
    if matches!(&op, TurnOp::Distill { goal, .. } if goal.trim().is_empty()) {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Invalid,
            "distill needs a goal",
        ));
    }
    let session_slot = slot(&svc.registry, &svc.state, id).map_err(OpError::classify)?;
    let _events = session_slot.event_lock.lock().unwrap();
    let mut guard = session_slot.entry.lock().unwrap();
    if !guard.working {
        return Err(OpError::new(
            crate::rpc::types::RpcErrorCode::Busy,
            format!("session {id} has no active turn"),
        ));
    }
    guard.ops.push_back(op);
    Ok(())
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn send_idle(entry: &mut Entry) {
    if entry.subscribers.is_empty() {
        return;
    }
    send_all(
        entry,
        Frame::Session(Arc::new(SessionNotification::State {
            progress: None,
            caught_up: true,
            busy: false,
            turn_id: None,
            model: None,
            effort: None,
            committed_text: None,
            committed_reasoning: None,
        })),
    );
}

/// End one turn. If a redirect is pending, or the turn finished normally and a
/// queued message is waiting, keep the session writer open and return the next
/// work item; otherwise drop the session lock and tell every subscriber idle.
fn close(
    svc: &Service,
    slot: &SessionSlot,
    turn: &Arc<Turn>,
    outcome: Result<String>,
    quota_park: Option<(std::time::Duration, String)>,
    session: &mut Option<Session>,
) -> (Option<Work>, Option<String>) {
    let _events = slot.event_lock.lock().unwrap();
    let mut guard = slot.entry.lock().unwrap();
    if guard
        .active
        .as_ref()
        .is_none_or(|active| !Arc::ptr_eq(active, turn))
    {
        session.take();
        return (None, None);
    }
    let cancelled = turn.cancellation.is_cancelled();
    let cancel_reason = turn.cancellation.reason();
    if cancelled && turn.cancellation.is_user_cancelled() && !guard.user_paused {
        guard.user_paused = true;
        retain_foreign(svc, slot, &mut guard);
    }
    // Undelivered steers stay in SQLite. Flush any in-memory todo/mode
    // edits so they survive cancellation or failure; a user cancel already
    // moved other sessions' messages to retained.
    clear_steers(svc, slot, &mut guard);
    if guard.user_paused {
        pause_queue(svc, slot, &mut guard, "session was paused");
        guard.held.clear();
        guard.ops.clear();
    }
    if cancelled || outcome.is_err() {
        guard.ops.clear();
    }

    let redirect = guard.take_redirect();
    let redirected = redirect.is_some();
    if redirected {
        guard.ops.clear();
    }
    let mut unattended_hit = false;
    let mut first = redirect;
    let next_message = loop {
        let message = if let Some(redirect) = first.take() {
            Some(redirect)
        } else if !guard.user_paused && outcome.is_ok() && !cancelled {
            if guard.queue_paused {
                break None;
            }
            guard.take_queued()
        } else {
            // A failed turn retains queued work so it stays recoverable.
            // A non-user cancel (model/peer/owner) leaves the baseline
            // behavior: dropped messages are not marked retained, so a model
            // canceling another session does not pin that session's queue.
            if guard.user_paused || (!cancelled && outcome.is_err()) {
                pause_queue(
                    svc,
                    slot,
                    &mut guard,
                    "target turn ended before queued question started",
                );
            } else {
                clear_queue_questions(
                    svc,
                    slot,
                    &mut guard,
                    "target turn ended before queued question started",
                );
            }
            None
        };
        let Some(message) = message else {
            break None;
        };
        if message.from.is_none() {
            guard.user_paused = false;
            let _ = history::set_unattended(&svc.state, &slot.id, 0);
        } else if message.from.as_deref() != Some("auto")
            && let Ok(false) = admit_unattended(svc, slot, &mut guard)
        {
            unattended_hit = true;
            guard.delivering.remove(&message.seq);
            guard.surfaces.remove(&message.seq);
            let _ = history::mark_retained(&svc.state, &slot.id, message.seq);
            resolve_dropped_question(
                svc,
                slot,
                &mut guard,
                message.seq,
                "unattended wake limit reached",
            );
            if message.how == "redirect" {
                break None;
            }
            continue;
        }
        match history::start_schedule_delivery(&svc.state, message.seq) {
            Ok(history::DeliveryGate::Cancelled(reason)) => {
                guard.delivering.remove(&message.seq);
                guard.surfaces.remove(&message.seq);
                let _ = reject_scheduled_event(svc, slot, &mut guard, message.seq, &reason);
                if message.how == "redirect" {
                    break None;
                }
                continue;
            }
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(
                    session_id = %slot.id,
                    delivery_seq = message.seq,
                    error = %error,
                    "failed to gate scheduled delivery"
                );
                guard.delivering.remove(&message.seq);
                guard.surfaces.remove(&message.seq);
                if message.how == "redirect" {
                    break None;
                }
                continue;
            }
        }
        break Some(message);
    };

    const MAX_CONSECUTIVE_PARKS: u32 = 8;
    let parks_used = history::consecutive_quota_parks(&svc.state, &slot.id).unwrap_or(0);
    let auto = history::auto_state_at(&svc.state, &slot.id).ok().flatten();
    let budget_stop = auto.as_ref().and_then(auto_budget_stop);
    let auto_budget_exhausted = budget_stop.is_some();
    let will_park = quota_park.is_some()
        && !svc.stopping.load(Ordering::Acquire)
        && parks_used < MAX_CONSECUTIVE_PARKS
        && !auto_budget_exhausted;

    let mut auto_prompt = None;
    if let Some(auto) = auto {
        let stop_reason = if will_park || redirected {
            None
        } else if cancelled {
            Some(if svc.stopping.load(Ordering::Acquire) {
                "daemon stopping".to_owned()
            } else if cancel_reason.starts_with("budget") {
                cancel_reason
            } else {
                "cancelled by user".to_owned()
            })
        } else if let Err(error) = &outcome {
            Some(format!("turn failed: {error}"))
        } else if unattended_hit {
            Some("unattended wake limit reached".to_owned())
        } else if let Ok(Some((reason, _))) = history::goal_blocked(&svc.state, &slot.id) {
            Some(format!("blocked: {reason}"))
        } else {
            let goal = history::goal_state_at(&svc.state, &slot.id).ok().flatten();
            let until_todos = goal.as_ref().is_some_and(|goal| {
                !auto.budget.overnight && auto_until_todos(svc, &slot.id, goal)
            });
            if goal.as_ref().is_none_or(|g| g.done) {
                Some("goal completed".to_owned())
            } else if until_todos && todos_all_done(svc, &slot.id) {
                Some("all todos done".to_owned())
            } else if budget_stop.is_some() {
                budget_stop
            } else {
                if next_message.is_none() && !guard.user_paused {
                    let next_turn = auto.turns_used + 1;
                    auto_prompt = Some(auto_continuation_prompt(
                        &goal.unwrap().text,
                        next_turn,
                        &auto,
                        until_todos,
                    ));
                }
                None
            }
        };
        if let Some(reason) = stop_reason {
            if reason.starts_with("budget exhausted") {
                guard.ops.clear();
            }
            if reason.starts_with("blocked:")
                || reason.starts_with("turn failed:")
                || reason == "unattended wake limit reached"
            {
                tracing::warn!(session_id = %slot.id, reason = %reason, "auto stopped");
            } else {
                tracing::info!(session_id = %slot.id, reason = %reason, "auto stopped");
            }
            publish_on_locked(
                svc,
                slot,
                &mut guard,
                "auto",
                "auto_stopped",
                &json!({"reason": reason}),
            );
        }
    }

    let no_next_message = next_message.is_none();
    if let Some(message) = next_message
        && let Ok(next_id) = session.as_ref().unwrap().next_turn()
    {
        let _ = history::bind_notify(&svc.state, &slot.id, message.seq, &next_id);
        let next_turn = Turn::new(next_id, message_steerable(svc, &slot.id), message.depth);
        let surface = guard.surfaces.remove(&message.seq);
        let injected = guard.take_injected();
        guard.active = Some(Arc::clone(&next_turn));
        return (
            Some(Work {
                op: TurnOp::Message(message.text),
                images: message.images,
                source_seq: Some(message.seq),
                origin: message.origin,
                from: message.from,
                from_name: message.from_name,
                surface,
                injected,
                turn: next_turn,
            }),
            None,
        );
    }

    if no_next_message
        && outcome.is_ok()
        && !cancelled
        && !redirected
        && !guard.user_paused
        && let Some(op) = guard.ops.pop_front()
        && let Ok(next_id) = session.as_ref().unwrap().next_turn()
    {
        let next_turn = Turn::new(next_id, false, 0);
        guard.active = Some(Arc::clone(&next_turn));
        return (
            Some(Work {
                op,
                images: Vec::new(),
                source_seq: None,
                origin: None,
                from: None,
                from_name: None,
                surface: None,
                injected: Vec::new(),
                turn: next_turn,
            }),
            None,
        );
    }

    guard.active = None;
    guard.working = false;
    guard.delivering.clear();
    if let Some((wait, reason)) = quota_park {
        if will_park {
            const QUOTA_RESUME_PROMPT: &str = "<quota_resumed>\n模型额度或限流冷却已结束，这是自动恢复。请从中断处继续完成之前的任务。\n</quota_resumed>";
            let now = crate::schedule::now_millis();
            let resume_at = now.saturating_add(i64::try_from(wait.as_millis()).unwrap_or(i64::MAX));
            let spec = chrono::DateTime::from_timestamp_millis(resume_at)
                .map(|dt| dt.to_rfc3339())
                .unwrap_or_else(|| format!("{}s", wait.as_secs().max(1)));
            let _ = history::delete_quota_park_schedules(&svc.state, &slot.id);
            match history::insert_schedule(
                &svc.state,
                &slot.id,
                QUOTA_RESUME_PROMPT,
                crate::schedule::ScheduleKind::At,
                &spec,
                resume_at,
                None,
                now,
                crate::schedule::SchedulePurpose::QuotaPark,
            ) {
                Ok(row) => {
                    svc.wake_scheduler();
                    tracing::info!(
                        session_id = %slot.id,
                        turn_id = %turn.id,
                        schedule_id = %row.id,
                        park_count = parks_used + 1,
                        wait_ms = wait.as_millis() as u64,
                        resume_at,
                        reason = %reason,
                        "scheduled quota_park wake"
                    );
                    publish_on_locked(
                        svc,
                        slot,
                        &mut guard,
                        &turn.id,
                        "quota_parked",
                        &json!({
                            "resume_at": resume_at,
                            "reason": reason,
                            "schedule_id": row.id,
                            "park_count": parks_used + 1,
                        }),
                    );
                }
                Err(err) => {
                    tracing::warn!(
                        session_id = %slot.id,
                        turn_id = %turn.id,
                        error = %err,
                        "failed to schedule quota_park wake"
                    );
                }
            }
        } else if !svc.stopping.load(Ordering::Acquire) {
            tracing::warn!(
                session_id = %slot.id,
                turn_id = %turn.id,
                parks_used,
                auto_budget_exhausted,
                reason = %reason,
                "quota_park skipped"
            );
        }
    }
    // Once the entry is unlocked, an inbox request must not mistake our
    // outgoing writer for a foreground process. Drop the runtimes outside the locks.
    if let Some(writer) = session {
        writer.history.release_writer();
    }
    send_idle(&mut guard);
    drop(guard);
    drop(_events);
    svc.notify_turn_change();
    session.take();
    (None, auto_prompt)
}

fn spawn_auto_deadline(
    svc: &Service,
    session_id: &str,
    turn: &Arc<Turn>,
    started_at: i64,
    deadline_ms: i64,
) {
    let cancel = turn.cancellation.clone();
    let state = svc.state.clone();
    let session_id = session_id.to_owned();
    thread::spawn(move || {
        while !cancel.is_closed() && !cancel.is_cancelled() {
            let now = crate::schedule::now_millis();
            if now >= deadline_ms {
                if history::auto_state_at(&state, &session_id)
                    .ok()
                    .flatten()
                    .is_some_and(|auto| {
                        auto.started_at == started_at
                            && auto
                                .budget
                                .time_ms
                                .is_some_and(|ms| now >= auto.started_at.saturating_add(ms as i64))
                    })
                {
                    cancel.cancel_because("budget exhausted: time limit reached");
                }
                break;
            }
            let remaining = Duration::from_millis((deadline_ms - now) as u64);
            if cancel.wait(remaining) {
                break;
            }
        }
    });
}

fn continue_auto(svc: &Service, session_id: &str, turn_id: &str, prompt: &str) {
    let origin = json!({"channel": "auto"});
    match post_message(
        svc,
        session_id,
        AgentSend {
            text: prompt,
            how: "queue",
            from: "auto",
            from_name: None,
            sender_depth: 0,
            sender_turn: turn_id,
            callback: true,
            retain_when_idle: false,
            notify: Some(false),
            question_id: None,
            origin: Some(&origin),
            claim_due_schedule: None,
        },
    ) {
        Ok(posted) if posted.retained => {
            tracing::warn!(
                session_id = %session_id,
                turn_id = %turn_id,
                reason = "paused or unattended wake limit reached",
                "auto stopped"
            );
            publish_on(
                svc,
                session_id,
                "auto",
                "auto_stopped",
                &json!({"reason": "paused or unattended wake limit reached"}),
            );
        }
        Ok(_) => {}
        Err(err) => {
            tracing::warn!(
                session_id = %session_id,
                turn_id = %turn_id,
                error = %err,
                "auto stopped: failed to continue"
            );
            publish_on(
                svc,
                session_id,
                "auto",
                "auto_stopped",
                &json!({"reason": format!("failed to continue: {err}")}),
            );
        }
    }
}

/// The slot of a session that exists in history. An id from a request that
/// names no session never gets a registry entry.
pub(crate) fn slot(registry: &Registry, state: &Path, id: &str) -> Result<SessionSlot> {
    {
        let guard = registry.lock().unwrap();
        if let Some(slot) = guard.get(id) {
            return Ok(slot.clone());
        }
    }
    let meta = history::slot_meta(state, id)?.ok_or_else(|| format!("unknown session {id}"))?;
    let pending = history::pending_inbox_messages(state, id)?;
    let mut guard = registry.lock().unwrap();
    Ok(guard
        .entry(id.to_owned())
        .or_insert_with(|| {
            let mut queue = VecDeque::new();
            let mut injected = VecDeque::new();
            let mut redirect = None;
            for msg in pending {
                match msg.how.as_str() {
                    "queue" => queue.push_back(msg),
                    "inject" => injected.push_back(msg),
                    "redirect" => redirect = Some(msg),
                    _ => {}
                }
            }
            SessionSlot {
                entry: Arc::new(Mutex::new(Entry {
                    queue,
                    injected,
                    redirect,
                    queue_paused: meta.queue_paused,
                    ..Default::default()
                })),
                id: id.to_owned(),
                workspace: meta.workspace,
                project: meta.project,
                parent: meta.parent,
                model_fork: meta.model_fork,
                ..Default::default()
            }
        })
        .clone())
}

/// Remove a session that never got a user message and is not running, with
/// its registry entry. Returns whether it was removed.
pub(crate) fn discard_unused(svc: &Service, id: &str) -> Result<bool> {
    let mut registry = svc.registry.lock().unwrap();
    if registry
        .get(id)
        .is_some_and(|slot| slot.entry.lock().unwrap().working)
    {
        return Ok(false);
    }
    let workspace =
        history::workspace(&svc.state, id)?.ok_or_else(|| format!("unknown session {id}"))?;
    let wt_record = history::worktree_record(&svc.state, id)?;
    let wt_parent_ws = match wt_record.as_ref().and_then(|r| r.branch.as_ref()) {
        Some(_) => match wt_record.as_ref().and_then(|r| r.parent.as_deref()) {
            Some(parent) => history::workspace(&svc.state, parent)?,
            None => history::project(&svc.state, id)?,
        },
        None => None,
    };
    if let Some(ref record) = wt_record
        && let Some(ref branch) = record.branch
    {
        let dest = Path::new(&record.workspace);
        if dest.exists() {
            let Some(ref parent_ws) = wt_parent_ws else {
                return Ok(false);
            };
            if registry
                .iter()
                .any(|(other_id, slot)| other_id != id && slot.workspace == record.workspace)
                || history::workspace_has_other_session(&svc.state, &record.workspace, id)?
            {
                return Ok(false);
            }
            let base = history::worktree_tip(&svc.state, id)?.map(|(_, base)| base);
            if let Err(err) = check_worktree_removable(
                &svc.state,
                Path::new(parent_ws),
                dest,
                branch,
                base.as_deref(),
                false,
            ) {
                if matches!(
                    err.code,
                    crate::rpc::types::RpcErrorCode::Busy
                        | crate::rpc::types::RpcErrorCode::Invalid
                ) {
                    return Ok(false);
                }
                return Err(err.message.into());
            }
        }
    }
    let removed =
        history::History::open(Path::new(&workspace), &svc.state, id, true)?.discard_unused()?;
    if removed {
        registry.remove(id);
        drop(registry);
        close_acp_session(svc, id);
        if let Some(record) = wt_record
            && let Some(branch) = record.branch
        {
            if let Some(parent_ws) = wt_parent_ws {
                let parent_path = Path::new(&parent_ws);
                let dest = Path::new(&record.workspace);
                if let Err(err) = crate::worktree::remove(parent_path, dest, false) {
                    tracing::debug!(
                        session_id = %id,
                        workspace = %record.workspace,
                        error = %err,
                        "failed to remove unused worktree directory"
                    );
                }
                if let Err(err) = crate::worktree::delete_clean_branch(parent_path, &branch) {
                    tracing::debug!(
                        session_id = %id,
                        branch = %branch,
                        error = %err,
                        "failed to delete unused worktree branch"
                    );
                }
            } else {
                tracing::warn!(
                    session_id = %id,
                    branch = %branch,
                    "discarded unused worktree session without parent or project workspace"
                );
            }
        }
    }
    Ok(removed)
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
    replaced_by: Option<i64>,
) -> Result<()> {
    guard.ensure_undelivered(&slot.id, seq)?;
    if !history::pending_inbox(&svc.state, &slot.id)?
        .iter()
        .any(|entry| entry.seq == seq)
    {
        return Err(format!("session {} has no pending message seq {seq}", slot.id).into());
    }
    let mut payload = json!({"source_seq": seq});
    if let Some(next) = replaced_by {
        payload["replaced_by"] = json!(next);
    }
    if let Some(origin) = origin {
        payload["origin"] = origin.clone();
    }
    let event = history::publish(
        &svc.state,
        &slot.id,
        "inbox",
        "inbox_dismissed",
        &payload,
        |event| {
            notify_watchers(
                &slot.id,
                &slot.workspace,
                &slot.project,
                &svc.watchers,
                event,
            )
        },
    )?;
    send_event(guard, &event);
    guard.forget(seq);
    resolve_dropped_question(svc, slot, guard, seq, "question was dismissed");
    Ok(())
}

fn send_event(entry: &mut Entry, event: &Event) {
    if entry.subscribers.is_empty() {
        return;
    }
    send_all(
        entry,
        Frame::Session(Arc::new(SessionNotification::Event {
            seq: event.seq,
            cursor: event.cursor,
            at: event.at.clone(),
            turn_id: event.turn.clone(),
            kind: event.kind.clone(),
            payload: event.payload.clone(),
        })),
    );
}

/// Give one frame to every live subscriber. A subscriber that went away or
/// fell behind its buffer is dropped, so the writer never waits for a terminal.
fn send_all(entry: &mut Entry, frame: Frame) {
    entry
        .subscribers
        .retain(|sub| match sub.tx.try_send(frame.clone()) {
            Ok(()) => true,
            Err(tokio::sync::mpsc::error::TrySendError::Full(_)) => {
                tracing::warn!(
                    session_id = %sub.session_id,
                    subscriber_id = sub.id,
                    lagged = true,
                    capacity = SUBSCRIBER_CHANNEL_CAP,
                    "evicting lagged session subscriber"
                );
                false
            }
            Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => {
                tracing::debug!(
                    session_id = %sub.session_id,
                    subscriber_id = sub.id,
                    "dropping closed session subscriber"
                );
                false
            }
        });
}

/// Give a lifecycle event to every watcher of its project, with the session,
/// the directory it runs in, and the project. It runs while the event is
/// written, so that every watcher receives the events in cursor order.
fn notify_watchers(
    id: &str,
    workspace: &str,
    project: &str,
    watchers: &Mutex<Vec<Watcher>>,
    event: &Event,
) {
    if !history::LIFECYCLE.contains(&event.kind.as_str()) {
        return;
    }
    let mut list = watchers.lock().unwrap();
    if list.is_empty() {
        return;
    }
    let mut frame: Option<Frame> = None;
    list.retain(|watcher| {
        let matched = match &watcher.projects {
            None => true,
            Some(list) => list.iter().any(|watched| watched == project),
        };
        if !matched {
            return true;
        }
        let f = frame.get_or_insert_with(|| {
            Frame::Watch(Arc::new(WatchNotification::Event {
                session_id: id.to_owned(),
                workspace: workspace.to_owned(),
                project: project.to_owned(),
                seq: event.seq,
                cursor: event.cursor,
                at: event.at.clone(),
                turn_id: event.turn.clone(),
                kind: event.kind.clone(),
                payload: event.payload.clone(),
            }))
        });
        match watcher.tx.try_send(f.clone()) {
            Ok(()) => true,
            Err(tokio::sync::mpsc::error::TrySendError::Full(_)) => {
                tracing::warn!(
                    session_id = %id,
                    watcher_id = watcher.id,
                    lagged = true,
                    capacity = SUBSCRIBER_CHANNEL_CAP,
                    "evicting lagged event watcher"
                );
                false
            }
            Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => false,
        }
    });
}

pub(crate) fn event_frame(event: &Event) -> Value {
    json!({
        "type": "event",
        "seq": event.seq,
        "cursor": event.cursor,
        "at": event.at,
        "turn_id": event.turn,
        "kind": event.kind,
        "payload": event.payload,
    })
}

#[cfg(test)]
pub(crate) fn test_service(state: &Path, config: Option<PathBuf>) -> Service {
    Service {
        state: state.to_path_buf(),
        config,
        settings: Arc::new(Settings::default()),
        hot_settings: Arc::default(),
        registry: Arc::new(Mutex::new(HashMap::new())),
        watchers: Arc::new(Mutex::new(Vec::new())),
        lifecycle: Arc::new(Mutex::new(())),
        stopping: Arc::new(AtomicBool::new(false)),
        bridges: Arc::new(Mutex::new(Vec::new())),
        jobs: Arc::new(Mutex::new(JobsState::default())),
        btw_cancels: Arc::new(Mutex::new(HashMap::new())),
        acp_sessions: Arc::new(Mutex::new(HashMap::new())),
        pty: Arc::new(crate::pty::PtyManager::new()),
        ports: Arc::new(crate::ports::PortManager::new()),
        started: Instant::now(),
        started_at: 0,
        listener: Arc::new(UnixListener::bind(state.join("test-helper.sock")).unwrap()),
        scheduler_wake: Default::default(),
        turn_notify: watch::channel(0).0,
        question_notify: watch::channel(0).0,
        group_notify: watch::channel(0).0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acp_model_and_effort_prefer_categories_over_conflicting_ids() {
        let option = |id: &str, category: &str| crate::acp_client::AcpConfigOption {
            id: id.into(),
            name: id.into(),
            description: None,
            category: Some(category.into()),
            current_value: id.into(),
            options: Vec::new(),
        };
        let options = [
            option("model", "mode"),
            option("effort", "mode"),
            option("provider_model", "model"),
            option("reasoning", "thought_level"),
        ];
        assert_eq!(
            acp_effective_fields(&options),
            (Some("provider_model".into()), Some("reasoning".into()))
        );
        assert_eq!(
            acp_model_option(&options, "model", &["model"]).unwrap().id,
            "provider_model"
        );
    }

    #[test]
    fn acp_fork_applies_plan_before_binding() -> Result<()> {
        let root = tempfile::tempdir()?;
        let state = root.path().join("state");
        fs::create_dir_all(&state)?;
        let fixture = root.path().join("fork.py");
        fs::write(
            &fixture,
            r#"
import json, sys
mode = dict(id='mode', name='Mode', category='mode', type='select', currentValue='build',
            options=[dict(value=v, name=v) for v in ('build', 'plan')])
for line in sys.stdin:
    req = json.loads(line)
    if 'id' not in req:
        continue
    reply = dict(jsonrpc='2.0', id=req['id'])
    if req['method'] == 'initialize':
        reply['result'] = dict(protocolVersion=1, agentCapabilities=dict(sessionCapabilities=dict(fork={})))
    elif req['method'] == 'session/fork':
        child = req['params']['sessionId'] + '-child'
        reply['result'] = dict(sessionId=child, configOptions=[mode])
    else:
        assert req['method'] == 'session/set_config_option'
        assert req['params'] == dict(sessionId=child, configId='mode', value='plan')
        if child == 'reject-child':
            reply['error'] = dict(code=-32602, message='plan denied')
        else:
            mode['currentValue'] = 'plan'
            reply['result'] = dict(configOptions=[mode])
    print(json.dumps(reply), flush=True)
"#,
        )?;
        let path = root.path().join("config.toml");
        fs::write(
            &path,
            format!(
                r#"[agents]
discover_acp = false
[agents.profiles.fixture]
name = "Fork fixture"
command = "python3"
args = [{fixture:?}]
"#
            ),
        )?;
        let config = Config::load(Options {
            workspace: Some(root.path().to_owned()),
            state_dir: Some(state.clone()),
            config: Some(path),
            ..Default::default()
        })?;
        let svc = test_service(&state, None);
        let mut parent = Session::create(&config)?;
        history::set_session_backend(&state, parent.id(), "acp", Some("fixture"))?;
        parent.record_event_in("control", "mode_changed", &json!({"mode": "plan"}))?;
        for source in ["reject", "accept"] {
            let fork = parent.history.prepare_fork(None, None, false)?;
            let result = fork_acp_session(
                &svc,
                &config,
                &parent,
                &fork,
                "fixture",
                source.into(),
                None,
            );
            let id = &fork.session_id;
            if source == "reject" {
                assert!(result.unwrap_err().to_string().contains("plan denied"));
                assert!(history::workspace(&state, id)?.is_none());
                assert!(acp_config_options(&svc, id).is_none());
            } else {
                result?;
                assert_eq!(history::session_mode(&state, id)?, Mode::Plan);
                assert_eq!(
                    acp_config_options(&svc, id).unwrap()[0].current_value,
                    "plan"
                );
                close_acp_session(&svc, id);
            }
        }
        Ok(())
    }

    #[test]
    fn acp_config_waits_for_the_turn_and_upstream_before_changing_permissions() {
        use crate::acp_client::{
            AcpAgentKind, AcpLaunchSpec, AcpSessionHandle, PRAXIS_PERMISSIONS_CONFIG_ID,
        };

        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        let ws = root.path().join("ws");
        let cfg_path = root.path().join("config.toml");
        fs::create_dir_all(&state).unwrap();
        fs::create_dir_all(&ws).unwrap();
        fs::write(&cfg_path, "").unwrap();
        let config = Config::load(Options {
            workspace: Some(ws.clone()),
            state_dir: Some(state.clone()),
            config: Some(cfg_path),
            ..Default::default()
        })
        .unwrap();
        let svc = test_service(&state, None);
        let mut session = Session::create(&config).unwrap();
        let id = session.id().to_owned();
        history::set_session_backend(&state, &id, "acp", Some("fixture")).unwrap();
        session
            .record_event_in("control", "mode_changed", &json!({"mode": "plan"}))
            .unwrap();
        let slot = slot(&svc.registry, &state, &id).unwrap();
        slot.entry.lock().unwrap().working = true;
        queue_user_acp_config(
            &svc,
            &slot,
            &mut slot.entry.lock().unwrap(),
            PRAXIS_PERMISSIONS_CONFIG_ID.into(),
            "full-access".into(),
        )
        .unwrap();
        assert_eq!(slot.entry.lock().unwrap().pending_acp_controls.len(), 1);
        assert_eq!(history::session_mode(&state, &id).unwrap(), Mode::Plan);
        assert!(history::session_permissions(&state, &id).unwrap().is_none());

        let handle = Arc::new(
            acp_runtime()
                .block_on(AcpSessionHandle::connect(
                    AcpLaunchSpec {
                        profile: "fixture".into(),
                        command: "python3".into(),
                        args: vec![format!(
                            "{}/../../tests/fixtures/acp_echo.py",
                            env!("CARGO_MANIFEST_DIR")
                        )],
                        env: Default::default(),
                        workspace: ws,
                        mcp_servers: Vec::new(),
                        http_mcp_servers: Default::default(),
                        timeouts: Default::default(),
                        inject_mcp: false,
                    },
                    None,
                ))
                .unwrap(),
        );
        acp_runtime().block_on(handle.close());
        let err = apply_acp_config_option(
            &svc,
            &config,
            &mut session,
            &handle,
            "fixture",
            AcpAgentKind::Generic,
            PRAXIS_PERMISSIONS_CONFIG_ID,
            "low",
        )
        .unwrap_err();
        assert!(err.message.contains("process is not running"));
        assert_eq!(history::session_mode(&state, &id).unwrap(), Mode::Plan);
        assert!(history::session_permissions(&state, &id).unwrap().is_none());
    }

    #[test]
    fn turn_progress_rolls_back_only_the_uncommitted_suffix() {
        let mut state = TurnStream::default();
        let event = |kind: &str| {
            serde_json::from_value(json!({"seq":1, "turn_id":"t", "kind":kind, "payload":[]}))
                .unwrap()
        };
        state.delta(&Delta::Text("已完成"));
        state.delta(&Delta::Reasoning("🌟"));
        state.event(&event("model_output"));
        state.delta(&Delta::Text("partial"));
        state.delta(&Delta::Reasoning("partial"));
        state.event(&event("model_retry"));
        assert_eq!(state.view.text, "已完成");
        assert_eq!(state.view.reasoning, "🌟");
        assert_eq!((state.committed_text, state.committed_reasoning), (9, 4));
        state.delta(&Delta::Text("续写"));
        assert_eq!(state.view.text, "已完成续写");
        let mut completed: history::Event = event("model_output");
        completed.payload = json!([{"content":[{"type":"output_text","text":"续写完成"}]}]);
        state.event(&completed);
        assert_eq!(state.view.text, "已完成续写完成");
    }

    fn message(seq: i64) -> InboxMessage {
        InboxMessage {
            seq,
            images: Vec::new(),
            text: format!("m{seq}"),
            origin: None,
            from: None,
            from_name: None,
            depth: 0,
            how: "queue".into(),
            todo: None,
            mode: None,
            sandbox: None,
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

    #[test]
    fn watch_scope_keeps_empty_set_empty_and_retains_across_unmatched_workspaces() {
        let watchers: Watchers = Arc::new(Mutex::new(Vec::new()));
        let (tx_empty, mut rx_empty) = tokio::sync::mpsc::channel(SUBSCRIBER_CHANNEL_CAP);
        let (tx_a, mut rx_a) = tokio::sync::mpsc::channel(SUBSCRIBER_CHANNEL_CAP);
        let _w_empty = Watching::push(&watchers, tx_empty, Some(Vec::new()));
        let _w_a = Watching::push(&watchers, tx_a, Some(vec!["ws-a".to_owned()]));

        let event = |seq, kind: &str| crate::history::Event {
            seq,
            cursor: seq,
            at: String::new(),
            turn: "t1".to_owned(),
            kind: kind.to_owned(),
            payload: json!({}),
        };

        notify_watchers("s-b", "ws-b", "ws-b", &watchers, &event(1, "turn_started"));
        assert!(rx_empty.try_recv().is_err());
        assert!(rx_a.try_recv().is_err());
        assert_eq!(watchers.lock().unwrap().len(), 2);

        notify_watchers("s-a", "ws-a", "ws-a", &watchers, &event(2, "turn_finished"));
        assert!(rx_empty.try_recv().is_err());
        assert!(rx_a.try_recv().is_ok());
    }

    #[test]
    fn op_error_classify_recognizes_invalid_messages() {
        use crate::rpc::types::RpcErrorCode;
        for msg in [
            "ambiguous session abcd",
            "unknown model gpt-x",
            "unknown reasoning effort",
            "name worker is already in use",
            "seq 3 is not a user message of this session",
        ] {
            assert_eq!(OpError::classify(msg).code, RpcErrorCode::Invalid, "{msg}");
        }
    }

    #[test]
    fn flush_held_keeps_newer_redirect_and_queues_non_steerable_steers() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        let workspace = root.path().join("work");
        fs::create_dir_all(&workspace).unwrap();
        let h = crate::history::History::create(
            &workspace,
            &state,
            &crate::config::SessionConfig::default(),
            &json!({}),
            None,
        )
        .unwrap();
        let sid = h.session.clone();
        drop(h);

        let svc = Service {
            state: state.clone(),
            settings: Arc::new(Settings::default()),
            hot_settings: Arc::default(),
            registry: Arc::new(Mutex::new(HashMap::new())),
            watchers: Arc::new(Mutex::new(Vec::new())),
            lifecycle: Arc::new(Mutex::new(())),
            stopping: Arc::new(AtomicBool::new(false)),
            bridges: Arc::new(Mutex::new(Vec::new())),
            config: None,
            jobs: Arc::new(Mutex::new(JobsState::default())),
            btw_cancels: Arc::new(Mutex::new(HashMap::new())),
            acp_sessions: Arc::new(Mutex::new(HashMap::new())),
            pty: Arc::new(crate::pty::PtyManager::new()),
            ports: Arc::new(crate::ports::PortManager::new()),
            started: Instant::now(),
            started_at: 0,
            listener: Arc::new(UnixListener::bind(state.join("test.sock")).unwrap()),
            scheduler_wake: Default::default(),
            turn_notify: watch::channel(0).0,
            question_notify: watch::channel(0).0,
            group_notify: watch::channel(0).0,
        };
        let slot = slot(&svc.registry, &svc.state, &sid).unwrap();
        let e1 = crate::history::publish(
            &svc.state,
            &sid,
            "t1",
            "inbox_redirected",
            &json!({"text": "old-held", "target_turn": "t1"}),
            |_| {},
        )
        .unwrap();
        let e2 = crate::history::publish(
            &svc.state,
            &sid,
            "t1",
            "inbox_redirected",
            &json!({"text": "newer-user", "target_turn": "t1"}),
            |_| {},
        )
        .unwrap();

        let _ev = slot.event_lock.lock().unwrap();
        let mut guard = slot.entry.lock().unwrap();
        guard.active = Some(Turn::new("t1".into(), false, 0));
        guard.set_redirect(InboxMessage {
            seq: e2.seq,
            images: Vec::new(),
            text: "newer-user".into(),
            origin: None,
            from: None,
            from_name: None,
            depth: 0,
            how: "redirect".into(),
            todo: None,
            mode: None,
            sandbox: None,
        });
        guard.held.push_back(InboxMessage {
            seq: e1.seq,
            images: Vec::new(),
            text: "old-held".into(),
            origin: None,
            from: None,
            from_name: None,
            depth: 0,
            how: "redirect".into(),
            todo: None,
            mode: None,
            sandbox: None,
        });
        assert!(flush_held(&svc, &slot, &mut guard).is_none());
        assert_eq!(guard.redirect.as_ref().unwrap().seq, e2.seq);

        guard.redirect = None;
        guard.held.push_back(InboxMessage {
            seq: 99,
            images: Vec::new(),
            text: "steered".into(),
            origin: None,
            from: Some("other".into()),
            from_name: None,
            depth: 1,
            how: "steer".into(),
            todo: None,
            mode: None,
            sandbox: None,
        });
        assert!(flush_held(&svc, &slot, &mut guard).is_none());
        assert_eq!(guard.queue.len(), 1);
        assert_eq!(guard.queue[0].seq, 99);
    }
    #[test]
    fn status_counts_workspaces_not_projects() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        fs::create_dir_all(&state).unwrap();
        let registry = Arc::new(Mutex::new(HashMap::new()));
        for (id, workspace) in [("s1", "/w/one"), ("s2", "/w/two")] {
            registry.lock().unwrap().insert(
                id.to_owned(),
                SessionSlot {
                    id: id.to_owned(),
                    workspace: workspace.to_owned(),
                    project: "/w/main".to_owned(),
                    entry: Arc::new(Mutex::new(Entry::default())),
                    ..Default::default()
                },
            );
        }
        let svc = Service {
            state: state.clone(),
            settings: Arc::new(Settings::default()),
            hot_settings: Arc::default(),
            registry,
            watchers: Arc::new(Mutex::new(Vec::new())),
            lifecycle: Arc::new(Mutex::new(())),
            stopping: Arc::new(AtomicBool::new(false)),
            bridges: Arc::new(Mutex::new(Vec::new())),
            config: None,
            jobs: Arc::new(Mutex::new(JobsState::default())),
            btw_cancels: Arc::new(Mutex::new(HashMap::new())),
            acp_sessions: Arc::new(Mutex::new(HashMap::new())),
            pty: Arc::new(crate::pty::PtyManager::new()),
            ports: Arc::new(crate::ports::PortManager::new()),
            started: Instant::now(),
            started_at: 0,
            listener: Arc::new(UnixListener::bind(state.join("test.sock")).unwrap()),
            scheduler_wake: Default::default(),
            turn_notify: watch::channel(0).0,
            question_notify: watch::channel(0).0,
            group_notify: watch::channel(0).0,
        };
        let result = status(&svc, true, None).unwrap();
        assert_eq!(result.counts.workspaces, 2);
    }

    #[test]
    fn status_collects_system_and_runtime_stats_and_hides_remote_state_dir() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        fs::create_dir_all(state.join("worktrees").join("s1")).unwrap();
        fs::create_dir_all(state.join("worktrees").join("s2")).unwrap();
        drop(history::connect(&state).unwrap());

        let svc = Service {
            state: state.clone(),
            settings: Arc::new(Settings::default()),
            hot_settings: Arc::default(),
            registry: Arc::new(Mutex::new(HashMap::new())),
            watchers: Arc::new(Mutex::new(Vec::new())),
            lifecycle: Arc::new(Mutex::new(())),
            stopping: Arc::new(AtomicBool::new(false)),
            bridges: Arc::new(Mutex::new(Vec::new())),
            config: None,
            jobs: Arc::new(Mutex::new(JobsState::default())),
            btw_cancels: Arc::new(Mutex::new(HashMap::new())),
            acp_sessions: Arc::new(Mutex::new(HashMap::new())),
            pty: Arc::new(crate::pty::PtyManager::new()),
            ports: Arc::new(crate::ports::PortManager::new()),
            started: Instant::now(),
            started_at: 0,
            listener: Arc::new(UnixListener::bind(state.join("test.sock")).unwrap()),
            scheduler_wake: Default::default(),
            turn_notify: watch::channel(0).0,
            question_notify: watch::channel(0).0,
            group_notify: watch::channel(0).0,
        };

        let local = status(&svc, true, None).unwrap();
        assert!(!local.system.arch.is_empty());
        assert!(local.system.logical_cores >= 1);
        assert!(local.system.memory_total_bytes > 0);
        assert!(local.system.disk_state_total_bytes.is_some());
        assert_eq!(local.runtime.state_dir, state.display().to_string());
        assert!(local.runtime.db_bytes > 0);
        assert_eq!(local.runtime.worktrees_count, 2);
        assert_eq!(
            local.runtime.max_running_agents,
            svc.settings.agents.max_running
        );
        assert_eq!(
            local.runtime.max_wake_depth,
            svc.settings.agents.max_wake_depth
        );
        assert_eq!(
            local.runtime.max_unattended_wakes,
            svc.settings.agents.max_unattended_wakes
        );
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        assert!(local.runtime.open_fds.is_some_and(|n| n > 0));

        let remote = status(&svc, true, Some(&[])).unwrap();
        assert!(remote.runtime.state_dir.is_empty());

        // Verify runtime_stats sums history.db + -wal + -shm.
        let sum_root = tempfile::tempdir().unwrap();
        let sum_state = sum_root.path().join("state");
        fs::create_dir_all(&sum_state).unwrap();
        fs::write(sum_state.join("history.db"), vec![0u8; 64]).unwrap();
        fs::write(sum_state.join("history.db-wal"), vec![0u8; 32]).unwrap();
        fs::write(sum_state.join("history.db-shm"), vec![0u8; 16]).unwrap();
        let sum_svc = Service {
            state: sum_state.clone(),
            listener: Arc::new(UnixListener::bind(sum_state.join("test.sock")).unwrap()),
            ..svc
        };
        assert_eq!(runtime_stats(&sum_svc, false).db_bytes, 112);
    }

    #[test]
    fn register_btw_cancel_cancels_overlapping_token_and_guards_newer_entry() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        fs::create_dir_all(&state).unwrap();
        let svc = Service {
            state: state.clone(),
            settings: Arc::new(Settings::default()),
            hot_settings: Arc::default(),
            registry: Arc::new(Mutex::new(HashMap::new())),
            watchers: Arc::new(Mutex::new(Vec::new())),
            lifecycle: Arc::new(Mutex::new(())),
            stopping: Arc::new(AtomicBool::new(false)),
            bridges: Arc::new(Mutex::new(Vec::new())),
            config: None,
            jobs: Arc::new(Mutex::new(JobsState::default())),
            btw_cancels: Arc::new(Mutex::new(HashMap::new())),
            acp_sessions: Arc::new(Mutex::new(HashMap::new())),
            pty: Arc::new(crate::pty::PtyManager::new()),
            ports: Arc::new(crate::ports::PortManager::new()),
            started: Instant::now(),
            started_at: 0,
            listener: Arc::new(UnixListener::bind(state.join("test.sock")).unwrap()),
            scheduler_wake: Default::default(),
            turn_notify: watch::channel(0).0,
            question_notify: watch::channel(0).0,
            group_notify: watch::channel(0).0,
        };

        // Distinct request_ids in the same session coexist independently.
        let (first, guard1) = register_btw_cancel(&svc, "s1", Some("req-1".into()));
        let (second, guard2) = register_btw_cancel(&svc, "s1", Some("req-2".into()));
        assert!(!first.is_cancelled());
        assert!(!second.is_cancelled());

        // Overlapping the same request_id cancels only the older token for that key.
        let (first_v2, guard1_v2) = register_btw_cancel(&svc, "s1", Some("req-1".into()));
        assert!(first.is_cancelled());
        assert!(!first_v2.is_cancelled());
        assert!(!second.is_cancelled());

        // Dropping the superseded guard must not remove the newer entry for the same key.
        drop(guard1);
        assert!(cancel_btw(&svc, "s1", Some("req-1")));
        assert!(first_v2.is_cancelled());
        assert!(!second.is_cancelled());
        drop(guard1_v2);
        assert!(!cancel_btw(&svc, "s1", Some("req-1")));

        assert!(cancel_btw(&svc, "s1", Some("req-2")));
        assert!(second.is_cancelled());
        drop(guard2);

        // request_id: None cancels all active BTW tokens for the session.
        let (third, guard3) = register_btw_cancel(&svc, "s1", Some("req-3".into()));
        let (untagged, guard_untagged) = register_btw_cancel(&svc, "s1", None);
        assert!(cancel_btw(&svc, "s1", None));
        assert!(third.is_cancelled());
        assert!(untagged.is_cancelled());
        drop(guard3);
        drop(guard_untagged);
        assert!(!cancel_btw(&svc, "s1", None));
    }

    #[test]
    fn undo_flag_drop_broadcasts_idle_and_dismiss_allows_retained_foreign_item() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        fs::create_dir_all(&state).unwrap();
        let ws = root.path().join("ws");
        fs::create_dir_all(&ws).unwrap();
        let h = crate::history::History::create(
            &ws,
            &state,
            &crate::config::SessionConfig::default(),
            &json!({}),
            None,
        )
        .unwrap();
        let id = h.session.clone();
        drop(h);

        let svc = Service {
            state: state.clone(),
            settings: Arc::new(Settings::default()),
            hot_settings: Arc::default(),
            registry: Arc::new(Mutex::new(HashMap::new())),
            watchers: Arc::new(Mutex::new(Vec::new())),
            lifecycle: Arc::new(Mutex::new(())),
            stopping: Arc::new(AtomicBool::new(false)),
            bridges: Arc::new(Mutex::new(Vec::new())),
            config: None,
            jobs: Arc::new(Mutex::new(JobsState::default())),
            btw_cancels: Arc::new(Mutex::new(HashMap::new())),
            acp_sessions: Arc::new(Mutex::new(HashMap::new())),
            pty: Arc::new(crate::pty::PtyManager::new()),
            ports: Arc::new(crate::ports::PortManager::new()),
            started: Instant::now(),
            started_at: 0,
            listener: Arc::new(UnixListener::bind(state.join("test.sock")).unwrap()),
            scheduler_wake: Default::default(),
            turn_notify: watch::channel(0).0,
            question_notify: watch::channel(0).0,
            group_notify: watch::channel(0).0,
        };

        // 1. UndoFlag::drop sends idle state when !working.
        let slot_entry = Arc::new(Mutex::new(Entry {
            undoing: true,
            ..Default::default()
        }));
        let (tx, mut rx) = tokio::sync::mpsc::channel(SUBSCRIBER_CHANNEL_CAP);
        let _sub = {
            let mut guard = slot_entry.lock().unwrap();
            Subscription::push(&slot_entry, &mut guard, &id, tx)
        };
        drop(UndoFlag {
            entry: Arc::clone(&slot_entry),
            turn_notify: svc.turn_notify.clone(),
        });
        let Frame::Session(notif) = rx.try_recv().unwrap() else {
            panic!("expected session frame");
        };
        assert!(matches!(
            notif.as_ref(),
            SessionNotification::State {
                progress: None,
                caught_up: true,
                busy: false,
                turn_id: None,
                model: None,
                effort: None,
                committed_text: None,
                committed_reasoning: None,
            }
        ));

        // 2. dismiss_op denies active foreign queue and held items, allows retained (non-in-memory) foreign item.
        let slot = slot(&svc.registry, &svc.state, &id).unwrap();
        let (active_seq, held_seq, retained_seq) = {
            let _events = slot.event_lock.lock().unwrap();
            let mut guard = slot.entry.lock().unwrap();
            let active_ev = append_inbox(
                &svc,
                &slot,
                &mut guard,
                "inbox",
                "inbox_queued",
                json!({"text": "active-foreign", "from": "child", "order_seq": 1}),
                None,
                None,
            )
            .unwrap();
            guard.queue.push_back(InboxMessage {
                seq: active_ev.seq,
                images: Vec::new(),
                text: "active-foreign".into(),
                origin: None,
                from: Some("child".into()),
                from_name: None,
                depth: 1,
                how: "queue".into(),
                todo: None,
                mode: None,
                sandbox: None,
            });
            let held_ev = append_inbox(
                &svc,
                &slot,
                &mut guard,
                "inbox",
                "inbox_steered",
                json!({"text": "held-foreign", "from": "child", "target_turn": "t1", "order_seq": 2}),
                None,
                None,
            )
            .unwrap();
            guard.held.push_back(InboxMessage {
                seq: held_ev.seq,
                images: Vec::new(),
                text: "held-foreign".into(),
                origin: None,
                from: Some("child".into()),
                from_name: None,
                depth: 1,
                how: "steer".into(),
                todo: None,
                mode: None,
                sandbox: None,
            });
            let retained_ev = append_inbox(
                &svc,
                &slot,
                &mut guard,
                "inbox",
                "inbox_queued",
                json!({"text": "retained-foreign", "from": "child", "target_turn": "inbox", "paused": true, "order_seq": 3}),
                None,
                None,
            )
            .unwrap();
            (active_ev.seq, held_ev.seq, retained_ev.seq)
        };

        let active_err = dismiss_op(&svc, &id, active_seq, None, None).unwrap_err();
        assert_eq!(active_err.code, crate::rpc::types::RpcErrorCode::Denied);
        let held_err = dismiss_op(&svc, &id, held_seq, None, None).unwrap_err();
        assert_eq!(held_err.code, crate::rpc::types::RpcErrorCode::Denied);
        assert_eq!(
            delivery_op(&svc, &id, active_seq, Some("other"))
                .unwrap_err()
                .code,
            RpcErrorCode::Denied
        );
        assert!(delivery_op(&svc, &id, retained_seq, None).is_ok_and(|d| d.state == "retained"));
        slot.entry.lock().unwrap().take_queued().unwrap();
        assert!(
            delivery_op(&svc, &id, active_seq, Some("child"))
                .is_ok_and(|d| d.state == "delivering" && d.turn_id.is_none())
        );
        assert!(dismiss_op(&svc, &id, retained_seq, None, None).is_ok());
    }

    #[test]
    fn schedule_foreground_error_is_transient_and_mark_retained_sets_paused() {
        let fg = foreground_message("s1");
        assert!(schedule_error_is_transient(&fg));
        assert!(!schedule_error_is_permanent(&fg));

        let missing = "unknown session s1";
        assert!(!schedule_error_is_transient(&missing));
        assert!(schedule_error_is_permanent(&missing));

        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        fs::create_dir_all(&state).unwrap();
        let ws = root.path().join("ws");
        fs::create_dir_all(&ws).unwrap();
        let h = crate::history::History::create(
            &ws,
            &state,
            &crate::config::SessionConfig::default(),
            &json!({}),
            None,
        )
        .unwrap();
        let ev = crate::history::publish(
            &state,
            &h.session,
            "inbox",
            "inbox_queued",
            &json!({"text": "child-msg", "from": "child", "target_turn": "t1"}),
            |_| {},
        )
        .unwrap();
        crate::history::mark_retained(&state, &h.session, ev.seq).unwrap();
        let events = crate::history::read(&state, &h.session, 0).unwrap();
        let updated = events.into_iter().find(|e| e.seq == ev.seq).unwrap();
        assert_eq!(updated.payload["target_turn"], "inbox");
        assert_eq!(updated.payload["paused"], true);
    }

    #[test]
    fn close_after_user_cancel_pauses_session_and_post_steer_retains_when_unsteerable() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        fs::create_dir_all(&state).unwrap();
        let ws = root.path().join("ws");
        fs::create_dir_all(&ws).unwrap();
        let h = crate::history::History::create(
            &ws,
            &state,
            &crate::config::SessionConfig::default(),
            &json!({}),
            None,
        )
        .unwrap();
        let id = h.session.clone();
        drop(h);

        let svc = Service {
            state: state.clone(),
            settings: Arc::new(Settings::default()),
            hot_settings: Arc::default(),
            registry: Arc::new(Mutex::new(HashMap::new())),
            watchers: Arc::new(Mutex::new(Vec::new())),
            lifecycle: Arc::new(Mutex::new(())),
            stopping: Arc::new(AtomicBool::new(false)),
            bridges: Arc::new(Mutex::new(Vec::new())),
            config: None,
            jobs: Arc::new(Mutex::new(JobsState::default())),
            btw_cancels: Arc::new(Mutex::new(HashMap::new())),
            acp_sessions: Arc::new(Mutex::new(HashMap::new())),
            pty: Arc::new(crate::pty::PtyManager::new()),
            ports: Arc::new(crate::ports::PortManager::new()),
            started: Instant::now(),
            started_at: 0,
            listener: Arc::new(UnixListener::bind(state.join("test.sock")).unwrap()),
            scheduler_wake: Default::default(),
            turn_notify: watch::channel(0).0,
            question_notify: watch::channel(0).0,
            group_notify: watch::channel(0).0,
        };

        // 1. User cancel beats close() or close() beats cancel_turn_op re-locking: close() still pauses and retains foreign queue.
        let slot = slot(&svc.registry, &svc.state, &id).unwrap();
        let turn1 = Turn::new("t1".into(), true, 0);
        let q_seq = {
            let _events = slot.event_lock.lock().unwrap();
            let mut guard = slot.entry.lock().unwrap();
            guard.active = Some(Arc::clone(&turn1));
            guard.working = true;
            let ev = append_inbox(
                &svc,
                &slot,
                &mut guard,
                "inbox",
                "inbox_queued",
                json!({"text": "foreign-q", "from": "child", "order_seq": 1}),
                None,
                None,
            )
            .unwrap();
            guard.queue.push_back(InboxMessage {
                seq: ev.seq,
                images: Vec::new(),
                text: "foreign-q".into(),
                origin: None,
                from: Some("child".into()),
                from_name: None,
                depth: 1,
                how: "queue".into(),
                todo: None,
                mode: None,
                sandbox: None,
            });
            ev.seq
        };
        assert!(turn1.cancellation.cancel_by_user());
        let mut session = None;
        let (next, auto) = close(
            &svc,
            &slot,
            &turn1,
            Err("turn cancelled".into()),
            None,
            &mut session,
        );
        assert!(next.is_none());
        assert!(auto.is_none());
        {
            let guard = slot.entry.lock().unwrap();
            assert!(guard.user_paused);
            assert!(guard.active.is_none());
        }
        let events = crate::history::read(&svc.state, &id, 0).unwrap();
        let retained_ev = events.into_iter().find(|e| e.seq == q_seq).unwrap();
        assert_eq!(retained_ev.payload["target_turn"], "inbox");
        assert_eq!(retained_ev.payload["paused"], true);

        // 2. post_steer after accepting_steer=false writes paused/retained event that dismiss_op accepts.
        let turn2 = Turn::new("t2".into(), true, 0);
        turn2.accepting_steer.store(false, Ordering::Release);
        {
            let mut guard = slot.entry.lock().unwrap();
            guard.user_paused = false;
            guard.active = Some(Arc::clone(&turn2));
            guard.working = true;
        }
        let posted = post_steer(
            &svc,
            &id,
            &AgentSend {
                text: "late-steer",
                how: "steer",
                from: "child",
                from_name: None,
                sender_depth: 0,
                sender_turn: "c1",
                callback: false,
                retain_when_idle: false,
                notify: Some(false),
                question_id: None,
                origin: None,
                claim_due_schedule: None,
            },
            None,
        )
        .unwrap();
        assert!(posted.retained);
        let events = crate::history::read(&svc.state, &id, 0).unwrap();
        let steer_ev = events.into_iter().find(|e| e.seq == posted.seq).unwrap();
        assert_eq!(steer_ev.payload["target_turn"], "inbox");
        assert_eq!(steer_ev.payload["paused"], true);
        assert!(dismiss_op(&svc, &id, posted.seq, None, None).is_ok());
    }

    #[test]
    fn turn_stream_tracks_progress_ignores_stale_calls_and_preserves_retry_at() {
        let mut stream = TurnStream::default();
        let ev = |seq: i64, kind: &str, payload: Value| Event {
            seq,
            cursor: seq,
            turn: "t1".into(),
            kind: kind.into(),
            payload,
            at: String::new(),
        };
        stream.event(&ev(
            1,
            "execution_started",
            json!({"tool": "python", "execution_id": "e1"}),
        ));
        for i in 1..=10 {
            stream.event(&ev(
                1 + i,
                "progress_updated",
                json!({"key": "batch", "label": "处理中", "current": i, "total": 10, "execution_id": "e1", "updated_at": 1000 + i}),
            ));
        }
        let item = stream.view.progress.as_ref().unwrap();
        assert_eq!(item.current, Some(10));
        assert_eq!(item.total, Some(10));
        assert_eq!(item.key.as_deref(), Some("batch"));

        // session_notice does not change phase or progress.
        stream.event(&ev(
            12,
            "session_notice",
            json!({"text": "hi", "level": "info", "created_at": 1020}),
        ));
        assert_eq!(stream.view.phase, "executing");
        assert_eq!(stream.view.progress.as_ref().unwrap().current, Some(10));

        // Next call clears old progress; stale update for e1 must be ignored.
        stream.event(&ev(13, "execution_finished", json!({"execution_id": "e1"})));
        assert!(stream.view.progress.is_none());
        stream.event(&ev(
            14,
            "execution_started",
            json!({"tool": "python", "execution_id": "e2"}),
        ));
        stream.event(&ev(
            15,
            "progress_updated",
            json!({"key": "batch", "label": "stale", "current": 1, "total": 10, "execution_id": "e1", "updated_at": 1030}),
        ));
        assert!(stream.view.progress.is_none());

        // model_retry preserves attempt and server-side retry_at and clears progress.
        stream.event(&ev(
            16,
            "progress_updated",
            json!({"label": "active", "execution_id": "e2", "updated_at": 1040}),
        ));
        stream.event(&ev(
            17,
            "model_retry",
            json!({"attempt": 2, "max_attempts": 5, "delay_ms": 1500, "retry_at": 99999, "error": "429"}),
        ));
        assert_eq!(stream.view.phase, "retrying");
        assert!(stream.view.progress.is_none());
        let retry = stream.view.retry.as_ref().unwrap();
        assert_eq!(
            (
                retry.attempt,
                retry.max_attempts,
                retry.delay_ms,
                retry.retry_at
            ),
            (2, 5, 1500, Some(99999))
        );
        assert_eq!(retry.error.as_deref(), Some("429"));

        // Delta clears retry; turn_cancelled clears any remaining progress/retry.
        stream.delta(&Delta::Text("ok"));
        assert!(stream.view.retry.is_none());
        stream.event(&ev(18, "turn_cancelled", json!({})));
        assert_eq!(stream.view.phase, "finished");
        assert!(stream.view.progress.is_none());
        assert!(stream.view.retry.is_none());
    }

    #[test]
    fn slot_restores_pending_queue_and_redirect_only() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        fs::create_dir_all(&state).unwrap();
        let ws = root.path().join("ws");
        fs::create_dir_all(&ws).unwrap();
        let h = crate::history::History::create(
            &ws,
            &state,
            &crate::config::SessionConfig::default(),
            &json!({}),
            None,
        )
        .unwrap();
        let id = h.session.clone();
        drop(h);

        let delivered = crate::history::publish(
            &state,
            &id,
            "inbox",
            "inbox_queued",
            &json!({"text": "already-delivered"}),
            |_| {},
        )
        .unwrap();
        crate::history::publish(
            &state,
            &id,
            "t1",
            "user_message",
            &json!({"text": "already-delivered", "source_seq": delivered.seq}),
            |_| {},
        )
        .unwrap();
        let q1 = crate::history::publish(
            &state,
            &id,
            "inbox",
            "inbox_queued",
            &json!({
                "text": "second-by-order",
                "from": "worker",
                "from_name": "Worker",
                "depth": 2,
                "origin": {"channel": "cli"},
                "order_seq": 20,
            }),
            |_| {},
        )
        .unwrap();
        let q2 = crate::history::publish(
            &state,
            &id,
            "inbox",
            "inbox_queued",
            &json!({"text": "first-by-order", "order_seq": 10}),
            |_| {},
        )
        .unwrap();
        crate::history::publish(
            &state,
            &id,
            "inbox",
            "inbox_queued",
            &json!({"text": "retained", "paused": true}),
            |_| {},
        )
        .unwrap();
        crate::history::publish(
            &state,
            &id,
            "inbox",
            "inbox_steered",
            &json!({"text": "stale-steer"}),
            |_| {},
        )
        .unwrap();
        let redir = crate::history::publish(
            &state,
            &id,
            "inbox",
            "inbox_redirected",
            &json!({"text": "latest-redirect", "from": "parent", "depth": 1}),
            |_| {},
        )
        .unwrap();
        crate::history::publish(
            &state,
            &id,
            "inbox",
            "inbox_pause",
            &json!({"paused": true}),
            |_| {},
        )
        .unwrap();

        let registry: Registry = Arc::new(Mutex::new(HashMap::new()));
        let loaded = slot(&registry, &state, &id).unwrap();
        let guard = loaded.entry.lock().unwrap();
        assert!(guard.queue_paused);
        let queued: Vec<_> = guard.queue.iter().collect();
        assert_eq!(queued.len(), 2);
        assert_eq!(queued[0].seq, q2.seq);
        assert_eq!(queued[0].text, "first-by-order");
        assert_eq!(queued[1].seq, q1.seq);
        assert_eq!(queued[1].text, "second-by-order");
        assert_eq!(queued[1].from.as_deref(), Some("worker"));
        assert_eq!(queued[1].from_name.as_deref(), Some("Worker"));
        assert_eq!(queued[1].depth, 2);
        assert_eq!(queued[1].origin, Some(json!({"channel": "cli"})));
        assert_eq!(queued[1].how, "queue");
        let redirect = guard.redirect.as_ref().expect("restored redirect");
        assert_eq!(redirect.seq, redir.seq);
        assert_eq!(redirect.text, "latest-redirect");
        assert_eq!(redirect.from.as_deref(), Some("parent"));
        assert_eq!(redirect.depth, 1);
        assert_eq!(redirect.how, "redirect");
        drop(guard);
        let svc = super::test_service(&state, None);
        super::pause_queue(
            &svc,
            &loaded,
            &mut loaded.entry.lock().unwrap(),
            "session was redirected",
        );
        registry.lock().unwrap().clear();
        assert!(
            slot(&registry, &state, &id)
                .unwrap()
                .entry
                .lock()
                .unwrap()
                .queue
                .is_empty()
        );
        assert!(
            crate::history::pending_inbox(&state, &id)
                .unwrap()
                .iter()
                .any(|m| m.seq == q2.seq)
        );
    }

    #[test]
    fn quota_park_bypasses_queue_pause_and_scheduler_deletes_permanent_every() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        fs::create_dir_all(&state).unwrap();
        let ws = root.path().join("ws");
        fs::create_dir_all(&ws).unwrap();
        let h = crate::history::History::create(
            &ws,
            &state,
            &crate::config::SessionConfig {
                config_path: Some(root.path().join("missing.toml")),
                ..Default::default()
            },
            &json!({}),
            None,
        )
        .unwrap();
        let id = h.session.clone();
        drop(h);

        let svc = Service {
            state: state.clone(),
            settings: Arc::new(Settings::default()),
            hot_settings: Arc::default(),
            registry: Arc::new(Mutex::new(HashMap::new())),
            watchers: Arc::new(Mutex::new(Vec::new())),
            lifecycle: Arc::new(Mutex::new(())),
            stopping: Arc::new(AtomicBool::new(false)),
            bridges: Arc::new(Mutex::new(Vec::new())),
            config: None,
            jobs: Arc::new(Mutex::new(JobsState::default())),
            btw_cancels: Arc::new(Mutex::new(HashMap::new())),
            acp_sessions: Arc::new(Mutex::new(HashMap::new())),
            pty: Arc::new(crate::pty::PtyManager::new()),
            ports: Arc::new(crate::ports::PortManager::new()),
            started: Instant::now(),
            started_at: 0,
            listener: Arc::new(UnixListener::bind(state.join("test.sock")).unwrap()),
            scheduler_wake: Default::default(),
            turn_notify: watch::channel(0).0,
            question_notify: watch::channel(0).0,
            group_notify: watch::channel(0).0,
        };

        let s = slot(&svc.registry, &svc.state, &id).unwrap();
        s.entry.lock().unwrap().queue_paused = true;

        let due = crate::history::insert_schedule(
            &state,
            &id,
            "resume",
            crate::schedule::ScheduleKind::At,
            "1",
            1,
            None,
            1,
            crate::schedule::SchedulePurpose::QuotaPark,
        )
        .unwrap();
        let res = post_queue(
            &svc,
            &id,
            &AgentSend {
                text: "resume",
                how: "queue",
                from: "schedule:park",
                from_name: None,
                sender_depth: 0,
                sender_turn: "",
                callback: true,
                retain_when_idle: false,
                notify: Some(false),
                question_id: None,
                origin: None,
                claim_due_schedule: Some(&due),
            },
        );
        // Missing config error proves quota_park bypassed queue_paused instead of queuing.
        assert!(res.is_err());
        assert!(s.entry.lock().unwrap().queue.is_empty());

        let normal = post_queue(
            &svc,
            &id,
            &AgentSend {
                text: "normal",
                how: "queue",
                from: "child",
                from_name: None,
                sender_depth: 0,
                sender_turn: "t0",
                callback: false,
                retain_when_idle: false,
                notify: Some(false),
                question_id: None,
                origin: None,
                claim_due_schedule: None,
            },
        )
        .unwrap();
        assert!(normal.seq > 0);
        assert_eq!(s.entry.lock().unwrap().queue.len(), 1);

        fs::rename(&ws, root.path().join("offline")).unwrap();
        let deferred = crate::history::insert_schedule(
            &state,
            &id,
            "ping",
            crate::schedule::ScheduleKind::Every,
            "60s",
            1,
            None,
            1,
            crate::schedule::SchedulePurpose::User,
        )
        .unwrap();
        let recurring = crate::history::insert_schedule(
            &state,
            "missing-session",
            "ping",
            crate::schedule::ScheduleKind::Every,
            "60s",
            1,
            None,
            1,
            crate::schedule::SchedulePurpose::User,
        )
        .unwrap();
        let handle = start_scheduler(svc.clone());
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if crate::history::due_schedules(&state, 10)
                .unwrap()
                .iter()
                .all(|j| j.id != recurring.id)
            {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        svc.stopping.store(true, Ordering::Release);
        {
            let (lock, cvar) = &*svc.scheduler_wake;
            lock.lock().unwrap().woken = true;
            cvar.notify_all();
        }
        handle.join().unwrap();
        let remaining = crate::history::due_schedules(&state, 10).unwrap();
        assert!(remaining.iter().all(|j| j.id != recurring.id));
        assert!(
            remaining
                .iter()
                .any(|j| j.id == deferred.id && j.next_at == 1)
        );
    }

    #[test]
    fn post_inject_buffers_idle_restores_and_delivers_on_next_turn() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        fs::create_dir_all(&state).unwrap();
        let ws = root.path().join("ws");
        fs::create_dir_all(&ws).unwrap();
        let h = crate::history::History::create(
            &ws,
            &state,
            &crate::config::SessionConfig::default(),
            &json!({}),
            None,
        )
        .unwrap();
        let id = h.session.clone();
        drop(h);

        let svc = Service {
            state: state.clone(),
            settings: Arc::new(Settings::default()),
            hot_settings: Arc::default(),
            registry: Arc::new(Mutex::new(HashMap::new())),
            watchers: Arc::new(Mutex::new(Vec::new())),
            lifecycle: Arc::new(Mutex::new(())),
            stopping: Arc::new(AtomicBool::new(false)),
            bridges: Arc::new(Mutex::new(Vec::new())),
            config: None,
            jobs: Arc::new(Mutex::new(JobsState::default())),
            btw_cancels: Arc::new(Mutex::new(HashMap::new())),
            acp_sessions: Arc::new(Mutex::new(HashMap::new())),
            pty: Arc::new(crate::pty::PtyManager::new()),
            ports: Arc::new(crate::ports::PortManager::new()),
            started: Instant::now(),
            started_at: 0,
            listener: Arc::new(UnixListener::bind(state.join("test.sock")).unwrap()),
            scheduler_wake: Default::default(),
            turn_notify: watch::channel(0).0,
            question_notify: watch::channel(0).0,
            group_notify: watch::channel(0).0,
        };

        let posted = post_inject(
            &svc,
            &id,
            &AgentSend {
                text: "remember this",
                how: "inject",
                from: "watch:w1:1",
                from_name: None,
                sender_depth: 0,
                sender_turn: "",
                callback: true,
                retain_when_idle: false,
                notify: Some(false),
                question_id: None,
                origin: None,
                claim_due_schedule: None,
            },
            None,
        )
        .unwrap();
        assert!(posted.turn_id.is_none());
        assert_eq!(crate::history::unattended_wakes(&state, &id).unwrap(), 0);
        let delivery =
            delivery_op(&svc, &id, posted.seq, None).unwrap_or_else(|e| panic!("{}", e.message));
        assert_eq!(delivery.state, "injected");
        {
            let s = slot(&svc.registry, &svc.state, &id).unwrap();
            let guard = s.entry.lock().unwrap();
            assert!(!guard.working);
            assert_eq!(guard.injected.len(), 1);
            assert_eq!(guard.injected[0].seq, posted.seq);
        }

        // Simulate daemon restart: drop registry entry and recover via slot().
        svc.registry.lock().unwrap().clear();
        let recovered = slot(&svc.registry, &svc.state, &id).unwrap();
        let taken = {
            let mut guard = recovered.entry.lock().unwrap();
            assert_eq!(guard.injected.len(), 1);
            let drained = guard.take_injected();
            assert!(guard.injected.is_empty());
            assert!(guard.delivering.contains(&posted.seq));
            drained
        };
        assert_eq!(taken.len(), 1);
        assert_eq!(taken[0].text, "remember this");
        assert_eq!(taken[0].how, "inject");
    }

    #[test]
    fn restart_closes_auto_when_goal_event_preceded_crash() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        fs::create_dir_all(&state).unwrap();
        let svc = test_service(&state, None);
        for (kind, expected) in [
            ("goal_done", "goal completed"),
            ("goal_blocked", "blocked: waiting"),
        ] {
            let mut h = history::History::create(
                root.path(),
                &state,
                &crate::config::SessionConfig::default(),
                &json!({}),
                None,
            )
            .unwrap();
            h.event_in("goal", "goal_set", &json!({"text": "ship it"}))
                .unwrap();
            h.event_in("auto", "auto_started", &json!({"budget": {}}))
                .unwrap();
            h.event_in("t1", kind, &json!({"reason": "waiting"}))
                .unwrap();

            let id = h.session.clone();
            drop(h);
            resume_auto_after_restart(&svc, &id).unwrap();
            assert!(history::auto_state_at(&state, &id).unwrap().is_none());
            let events = history::read(&state, &id, 0).unwrap();
            let stopped = events.last().unwrap();
            assert_eq!(stopped.kind, "auto_stopped");
            assert_eq!(stopped.payload["reason"], expected);
        }
    }

    #[test]
    fn goal_blocked_stops_auto_continuation() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        fs::create_dir_all(&state).unwrap();
        let ws = root.path().join("ws");
        fs::create_dir_all(&ws).unwrap();
        let h = crate::history::History::create(
            &ws,
            &state,
            &crate::config::SessionConfig::default(),
            &json!({}),
            None,
        )
        .unwrap();
        let id = h.session.clone();
        drop(h);

        let svc = Service {
            state: state.clone(),
            settings: Arc::new(Settings::default()),
            hot_settings: Arc::default(),
            registry: Arc::new(Mutex::new(HashMap::new())),
            watchers: Arc::new(Mutex::new(Vec::new())),
            lifecycle: Arc::new(Mutex::new(())),
            stopping: Arc::new(AtomicBool::new(false)),
            bridges: Arc::new(Mutex::new(Vec::new())),
            config: None,
            jobs: Arc::new(Mutex::new(JobsState::default())),
            btw_cancels: Arc::new(Mutex::new(HashMap::new())),
            acp_sessions: Arc::new(Mutex::new(HashMap::new())),
            pty: Arc::new(crate::pty::PtyManager::new()),
            ports: Arc::new(crate::ports::PortManager::new()),
            started: Instant::now(),
            started_at: 0,
            listener: Arc::new(UnixListener::bind(state.join("test.sock")).unwrap()),
            scheduler_wake: Default::default(),
            turn_notify: watch::channel(0).0,
            question_notify: watch::channel(0).0,
            group_notify: watch::channel(0).0,
        };

        let s = slot(&svc.registry, &svc.state, &id).unwrap();
        let turn = Turn::new("t1".into(), true, 0);
        {
            let mut guard = s.entry.lock().unwrap();
            guard.active = Some(Arc::clone(&turn));
            guard.working = true;
        }
        publish_on(&svc, &id, "goal", "goal_set", &json!({"text": "ship it"}));
        publish_on(
            &svc,
            &id,
            "auto",
            "auto_started",
            &json!({"budget": {}, "started_at": crate::schedule::now_millis()}),
        );
        publish_on(
            &svc,
            &id,
            "t1",
            "goal_blocked",
            &json!({"reason": "waiting on API credentials", "category": "external"}),
        );

        let mut session = None;
        let (next, auto_prompt) = close(&svc, &s, &turn, Ok("paused".into()), None, &mut session);
        assert!(next.is_none());
        assert!(auto_prompt.is_none());

        let events = crate::history::read(&state, &id, 0).unwrap();
        let stopped = events
            .into_iter()
            .rfind(|ev| ev.kind == "auto_stopped")
            .expect("auto_stopped emitted");
        assert_eq!(
            stopped.payload["reason"],
            "blocked: waiting on API credentials"
        );
    }

    #[test]
    fn refresh_sessions_for_project_root_reloads_idle_and_marks_busy() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        let ws_a = root.path().join("proj-a");
        let ws_b = root.path().join("proj-b");
        let cfg_path = root.path().join("config.toml");
        fs::create_dir_all(&state).unwrap();
        fs::create_dir_all(&ws_a).unwrap();
        fs::create_dir_all(&ws_b).unwrap();
        fs::write(&cfg_path, "").unwrap();

        let svc = test_service(&state, Some(cfg_path.clone()));
        let make_session = |ws: &Path| {
            let cfg = Config::load(Options {
                workspace: Some(ws.to_path_buf()),
                state_dir: Some(state.clone()),
                config: Some(cfg_path.clone()),
                ..Default::default()
            })
            .unwrap();
            let s = Session::create(&cfg).unwrap();
            s.id().to_owned()
        };
        let idle_a = make_session(&ws_a);
        let busy_a = make_session(&ws_a);
        let idle_b = make_session(&ws_b);

        let _slot_idle_a = slot(&svc.registry, &svc.state, &idle_a).unwrap();
        let slot_busy_a = slot(&svc.registry, &svc.state, &busy_a).unwrap();
        let slot_idle_b = slot(&svc.registry, &svc.state, &idle_b).unwrap();
        slot_busy_a.entry.lock().unwrap().working = true;

        assert!(
            !crate::history::snapshot_body(&state, &idle_a).unwrap()["project_trusted"]
                .as_bool()
                .unwrap()
        );

        let trust = ProjectTrust::from_options(&Options {
            workspace: Some(ws_a.clone()),
            state_dir: Some(state.clone()),
            ..Default::default()
        })
        .unwrap();
        trust.record(true).unwrap();

        refresh_sessions_for_project_root(&svc, &trust.root);

        assert!(
            crate::history::snapshot_body(&state, &idle_a).unwrap()["project_trusted"]
                .as_bool()
                .unwrap()
        );
        assert!(slot_busy_a.entry.lock().unwrap().pending_reload);
        assert!(!slot_idle_b.entry.lock().unwrap().pending_reload);
        assert!(
            !crate::history::snapshot_body(&state, &idle_b).unwrap()["project_trusted"]
                .as_bool()
                .unwrap()
        );
    }

    #[test]
    fn hot_settings_reload_agents_and_decisions_on_change_and_preserve_on_error() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        let cfg_path = root.path().join("config.toml");
        fs::create_dir_all(&state).unwrap();
        fs::write(
            &cfg_path,
            "[agents]\nmax_running = 3\nmax_wake_depth = 4\nmax_unattended_wakes = 5\n\
             [decisions.write]\ntimeout = \"12s\"\non_timeout = \"accept\"\n",
        )
        .unwrap();

        let svc = test_service(&state, Some(cfg_path.clone()));
        let agents = svc.agents();
        assert_eq!(agents.max_running, Some(3));
        assert_eq!(agents.max_wake_depth, Some(4));
        assert_eq!(agents.max_unattended_wakes, Some(5));
        assert_eq!(svc.decisions().write.timeout, Some(Duration::from_secs(12)));
        assert_eq!(svc.decisions().write.on_timeout, OnTimeout::Accept);

        // Invalid TOML keeps the previously loaded settings.
        fs::write(&cfg_path, "not valid toml = [").unwrap();
        assert_eq!(svc.agents().max_running, Some(3));
        assert_eq!(svc.decisions().write.timeout, Some(Duration::from_secs(12)));

        // Valid update with changed length/mtime applies on demand.
        fs::write(
            &cfg_path,
            "[agents]\nmax_running = 9\nmax_wake_depth = 7\nmax_unattended_wakes = 11\n\
             [decisions.write]\ntimeout = \"45s\"\non_timeout = \"deny\"\n",
        )
        .unwrap();
        let updated_agents = svc.agents();
        assert_eq!(updated_agents.max_running, Some(9));
        assert_eq!(updated_agents.max_wake_depth, Some(7));
        assert_eq!(updated_agents.max_unattended_wakes, Some(11));
        assert_eq!(svc.decisions().write.timeout, Some(Duration::from_secs(45)));
        assert_eq!(svc.decisions().write.on_timeout, OnTimeout::Deny);
    }

    #[test]
    fn running_children_is_scoped_per_project() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        fs::create_dir_all(&state).unwrap();
        let svc = test_service(&state, None);

        for (id, project, parent, working) in [
            ("p-a", "/w/proj-a", None, true),
            ("c-a1", "/w/proj-a", Some("p-a"), true),
            ("c-a2", "/w/proj-a", Some("p-a"), false),
            ("c-b1", "/w/proj-b", Some("p-b"), true),
            ("c-b2", "/w/proj-b", Some("p-b"), true),
        ] {
            svc.registry.lock().unwrap().insert(
                id.to_owned(),
                SessionSlot {
                    id: id.to_owned(),
                    workspace: project.to_owned(),
                    project: project.to_owned(),
                    parent: parent.map(str::to_owned),
                    entry: Arc::new(Mutex::new(Entry {
                        working,
                        ..Default::default()
                    })),
                    ..Default::default()
                },
            );
        }

        assert_eq!(running_children(&svc, "/w/proj-a"), 1);
        assert_eq!(running_children(&svc, "/w/proj-b"), 2);
    }

    #[test]
    fn run_control_op_allows_mode_todo_goal_and_pin_while_working() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        let ws = root.path().join("ws");
        let cfg_path = root.path().join("config.toml");
        fs::create_dir_all(&state).unwrap();
        fs::create_dir_all(&ws).unwrap();
        fs::write(&cfg_path, "").unwrap();

        let opts = Options {
            workspace: Some(ws.clone()),
            state_dir: Some(state.clone()),
            config: Some(cfg_path.clone()),
            ..Default::default()
        };
        let cfg = Config::load(opts.clone()).unwrap();
        let id = Session::create(&cfg).unwrap().id().to_owned();
        let msg = crate::history::publish(
            &state,
            &id,
            "t1",
            "user_message",
            &json!({"content": "keep this constraint"}),
            |_| {},
        )
        .unwrap();

        let svc = test_service(&state, Some(cfg_path.clone()));
        let s = slot(&svc.registry, &svc.state, &id).unwrap();
        s.entry.lock().unwrap().working = true;

        assert_eq!(
            run_control_op(&svc, &id, ControlOp::SetFast(Some(true)), opts.clone())
                .unwrap_err()
                .code,
            RpcErrorCode::Busy
        );
        assert!(run_control_op(&svc, &id, ControlOp::SetMode(Mode::Plan), opts.clone()).is_ok());
        assert!(
            run_control_op(
                &svc,
                &id,
                ControlOp::SetTodo(vec![crate::todo::TodoInput::Text("ship".into())]),
                opts.clone(),
            )
            .is_ok()
        );
        assert!(
            run_control_op(
                &svc,
                &id,
                ControlOp::SetGoal {
                    text: "finish".into(),
                    check: None,
                },
                opts.clone(),
            )
            .is_ok()
        );
        assert!(run_control_op(&svc, &id, ControlOp::Pin(msg.seq), opts.clone()).is_ok());
        assert!(run_control_op(&svc, &id, ControlOp::Unpin(msg.seq), opts.clone()).is_ok());
        assert!(run_control_op(&svc, &id, ControlOp::ClearGoal {}, opts.clone()).is_ok());
        assert_eq!(
            run_control_op(&svc, &id, ControlOp::Reload {}, opts)
                .unwrap_err()
                .code,
            RpcErrorCode::Busy
        );
    }

    #[test]
    fn queue_op_preserves_fifo_when_idle_session_has_restored_queue() {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::net::TcpListener;

        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        let ws = root.path().join("ws");
        let cfg_path = root.path().join("config.toml");
        fs::create_dir_all(&state).unwrap();
        fs::create_dir_all(&ws).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut headers = String::new();
                while !headers.ends_with("\r\n\r\n") {
                    reader.read_line(&mut headers).unwrap();
                }
                let content_len = headers
                    .lines()
                    .find_map(|line| {
                        let (k, v) = line.split_once(':')?;
                        k.eq_ignore_ascii_case("content-length")
                            .then(|| v.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                let mut body = vec![0; content_len];
                reader.read_exact(&mut body).unwrap();
                let sse = concat!(
                    "event: response.output_text.delta\r\n",
                    "data: {\"type\":\"response.output_text.delta\",\"output_index\":0,\"content_index\":0,\"delta\":\"ok\"}\r\n\r\n",
                    "event: response.completed\r\n",
                    "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"r1\",\"model\":\"local\",\"status\":\"completed\",\"output\":[{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"ok\"}]}],\"usage\":{\"input_tokens\":2,\"output_tokens\":1}}}\r\n\r\n",
                );
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                    sse.len()
                )
                .unwrap();
            }
        });

        fs::write(
            &cfg_path,
            format!("[model]\nname='local'\nbase_url='http://{addr}/v1'\napi_key_env=''\n"),
        )
        .unwrap();
        let opts = Options {
            workspace: Some(ws.clone()),
            state_dir: Some(state.clone()),
            config: Some(cfg_path.clone()),
            ..Default::default()
        };
        let cfg = Config::load(opts.clone()).unwrap();
        let id = Session::create(&cfg).unwrap().id().to_owned();

        // Simulate an un-delivered queued message left in SQLite before daemon restart.
        let old_event = crate::history::publish(
            &state,
            &id,
            "inbox",
            "inbox_queued",
            &json!({"text": "first-from-db"}),
            |_| {},
        )
        .unwrap();

        let svc = test_service(&state, Some(cfg_path));
        let loaded = slot(&svc.registry, &svc.state, &id).unwrap();
        {
            let guard = loaded.entry.lock().unwrap();
            assert!(!guard.working);
            assert!(!guard.queue_paused);
            assert_eq!(guard.queue.len(), 1);
            assert_eq!(guard.queue[0].seq, old_event.seq);
        }

        let (new_seq, turn_id) = queue_op(
            &svc,
            &id,
            "second-new-message",
            Vec::new(),
            None,
            false,
            false,
            opts,
            None,
            None,
            None,
            |seq, turn_id| json!({"seq": seq, "turn_id": turn_id}),
        )
        .unwrap();
        assert!(turn_id.is_none(), "new message must queue behind old one");

        let deadline = Instant::now() + Duration::from_secs(5);
        while loaded.entry.lock().unwrap().working && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(!loaded.entry.lock().unwrap().working);
        server.join().unwrap();

        let history = crate::history::History::open(&ws, &state, &id, false).unwrap();
        let events = history.events(0, 100).unwrap();
        let user_messages: Vec<(Option<i64>, String)> = events
            .iter()
            .filter(|e| e.kind == "user_message")
            .map(|e| {
                (
                    e.payload["source_seq"].as_i64(),
                    e.payload["content"].as_str().unwrap_or_default().to_owned(),
                )
            })
            .collect();
        let summary: Vec<_> = events
            .iter()
            .map(|e| (e.seq, e.kind.as_str(), &e.payload))
            .collect();
        assert_eq!(
            user_messages,
            vec![
                (Some(old_event.seq), "first-from-db".to_owned()),
                (Some(new_seq), "second-new-message".to_owned()),
            ],
            "events: {summary:?}"
        );
    }
    #[test]
    fn scheduled_delivery_denied_by_unattended_limit_stays_claimed_for_retry() {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::net::TcpListener;

        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        let ws = root.path().join("ws");
        let cfg_path = root.path().join("config.toml");
        fs::create_dir_all(&state).unwrap();
        fs::create_dir_all(&ws).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut headers = String::new();
            while !headers.ends_with("\r\n\r\n") {
                reader.read_line(&mut headers).unwrap();
            }
            let content_len = headers
                .lines()
                .find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    k.eq_ignore_ascii_case("content-length")
                        .then(|| v.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            let mut body = vec![0; content_len];
            reader.read_exact(&mut body).unwrap();
            let sse = concat!(
                "event: response.output_text.delta\r\n",
                "data: {\"type\":\"response.output_text.delta\",\"output_index\":0,\"content_index\":0,\"delta\":\"ok\"}\r\n\r\n",
                "event: response.completed\r\n",
                "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"r1\",\"model\":\"local\",\"status\":\"completed\",\"output\":[{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"ok\"}]}],\"usage\":{\"input_tokens\":2,\"output_tokens\":1}}}\r\n\r\n",
            );
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                sse.len()
            )
            .unwrap();
        });

        fs::write(
            &cfg_path,
            format!(
                "[model]\nname='local'\nbase_url='http://{addr}/v1'\napi_key_env=''\n[agents]\nmax_unattended_wakes = 0\n"
            ),
        )
        .unwrap();
        let opts = Options {
            workspace: Some(ws.clone()),
            state_dir: Some(state.clone()),
            config: Some(cfg_path.clone()),
            ..Default::default()
        };
        let cfg = Config::load(opts.clone()).unwrap();
        let id = Session::create(&cfg).unwrap().id().to_owned();

        let sched = crate::history::insert_schedule(
            &state,
            &id,
            "scheduled-once",
            crate::schedule::ScheduleKind::At,
            "1s",
            1,
            None,
            0,
            crate::schedule::SchedulePurpose::User,
        )
        .unwrap();
        let due = crate::history::get_schedule(&state, &sched.id)
            .unwrap()
            .unwrap();
        let delivery = crate::history::claim_schedule_and_publish(
            &state,
            &due,
            "inbox_queued",
            &json!({"text": "scheduled-once", "from": format!("schedule:{}", sched.id)}),
            |_| {},
        )
        .unwrap()
        .unwrap();

        let svc = test_service(&state, Some(cfg_path));
        let loaded = slot(&svc.registry, &svc.state, &id).unwrap();
        assert_eq!(loaded.entry.lock().unwrap().queue.len(), 1);
        let _ = queue_op(
            &svc,
            &id,
            "user-follow-up",
            Vec::new(),
            None,
            false,
            false,
            opts,
            None,
            None,
            None,
            |seq, turn_id| json!({"seq": seq, "turn_id": turn_id}),
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while loaded.entry.lock().unwrap().working && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        server.join().unwrap();

        let kept = crate::history::get_schedule(&state, &sched.id)
            .unwrap()
            .unwrap();
        assert!(kept.claimed_at.is_some());
        assert!(matches!(
            crate::history::delivery_gate_for_event(&state, delivery.seq).unwrap(),
            crate::history::DeliveryGate::Ready
        ));
        let history = crate::history::History::open(&ws, &state, &id, false).unwrap();
        let events = history.events(0, 100).unwrap();
        let user_messages: Vec<_> = events
            .iter()
            .filter(|e| e.kind == "user_message")
            .map(|e| e.payload["content"].as_str().unwrap_or_default().to_owned())
            .collect();
        assert_eq!(user_messages, vec!["user-follow-up".to_owned()]);
    }

    #[test]
    fn schedule_update_rearms_a_claimed_at_plan() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        let ws = root.path().join("ws");
        fs::create_dir_all(&state).unwrap();
        fs::create_dir_all(&ws).unwrap();
        let h = crate::history::History::create(
            &ws,
            &state,
            &crate::config::SessionConfig::default(),
            &json!({}),
            None,
        )
        .unwrap();
        let id = h.session.clone();
        drop(h);
        let svc = test_service(&state, None);
        let row = crate::history::insert_schedule(
            &state,
            &id,
            "old",
            crate::schedule::ScheduleKind::At,
            "10m",
            1,
            None,
            0,
            crate::schedule::SchedulePurpose::User,
        )
        .unwrap();
        let due = crate::history::get_schedule(&state, &row.id)
            .unwrap()
            .unwrap();
        crate::history::claim_schedule_and_publish(
            &state,
            &due,
            "inbox_queued",
            &json!({"text": "old", "from": format!("schedule:{}", row.id)}),
            |_| {},
        )
        .unwrap()
        .unwrap();
        let claimed = crate::history::get_schedule(&state, &row.id)
            .unwrap()
            .unwrap();
        assert!(claimed.claimed_at.is_some());
        let updated = super::schedule_update_op(
            &svc,
            "",
            &row.id,
            claimed.version,
            Some("new prompt"),
            None,
            None,
        )
        .unwrap();
        assert_eq!(updated.prompt, "new prompt");
        assert!(updated.claimed_at.is_none());
        assert!(updated.next_at > crate::schedule::now_millis());
    }
}
