//! The state of the conversation. Keys, terminal events and daemon frames go
//! in; changed state and a list of effects for the driver come out. Nothing
//! here reads a file or a socket.

#[path = "fork.rs"]
mod fork;
use super::{
    cell::{self, Cell, Detail, Exec, Running},
    commands::{
        self, BtwCommand, Command, DropTarget, ExternalCommand, HandoffCommand, InboxTarget,
        MemoryCommand, PaletteAction, PortsCommand, Query,
    },
    editor::{Editor, EditorImage, EditorSnapshot},
    markdown,
    popup::{
        self, Answered, Ask, BtwView, Confirm, ConfirmKind, FormKind, InboxView, JobsView, Pager,
        PagerSource, PermissionsEdit, Picker, PickerKind, PickerRow, Popup, Question, TodoEdit,
    },
};
use crate::{
    ControlOp, TurnOp,
    auth::AuthCommand,
    config::Permissions,
    images::ImageRef,
    mode::Mode,
    rpc::types::{
        BtwTurn, ExternalImportParams, ExternalListParams, ExternalReadParams, ImageInput,
        QuestionAnswer,
    },
    schedule::ScheduleKind,
    todo::{TodoInput, TodoItem},
};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent, MouseEventKind};
use praxis_store::Event;
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

/// Immutable workspace file list shared across `App` and all open tabs/peeks.
#[derive(Clone, Default)]
pub struct SharedFiles(Arc<[String]>);

impl SharedFiles {
    pub fn clear(&mut self) {
        self.0 = Arc::from([]);
    }
}

impl From<Vec<String>> for SharedFiles {
    fn from(files: Vec<String>) -> Self {
        Self(files.into())
    }
}

impl std::ops::Deref for SharedFiles {
    type Target = [String];
    fn deref(&self) -> &[String] {
        &self.0
    }
}

impl<'a> IntoIterator for &'a SharedFiles {
    type Item = &'a String;
    type IntoIter = std::slice::Iter<'a, String>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

pub struct FileSummary {
    pub path: String,
    pub status: String,
    pub added: u64,
    pub removed: u64,
    pub binary: bool,
}

#[derive(Clone)]
pub struct WorkerConfig {
    pub workspace: PathBuf,
    pub state_dir: PathBuf,
    pub tabs_dir: Option<PathBuf>,
    pub config_path: PathBuf,
    pub config_explicit: bool,
    pub model: Option<String>,
    pub base_url: Option<String>,
    pub effort: Option<String>,
    pub context_window: usize,
    pub remote: Option<String>,
    /// The configured sandbox mode and approval of the workspace, for the
    /// info bar and picker.
    pub permissions: Permissions,
    /// Permissions for sessions created by this TUI, from `--permissions`.
    pub new_permissions: Option<Permissions>,
    /// The whole session runs on the alternate screen with the mouse captured.
    pub fullscreen: bool,
    /// Inline quick-chat mode (`praxis chat`): compact bottom area, never
    /// clears terminal history, and prints a resume command on exit.
    pub quick: bool,
    pub theme: crate::config::TuiTheme,
    pub images: crate::config::ImageMode,
    /// The widest the conversation gets, in columns; 0 for no limit.
    pub max_width: u16,
}

pub enum Link {
    Connecting,
    Ready,
    Offline(String),
}

/// How the last turn ended, shown until the next one starts.
#[derive(Clone, Copy, Eq, PartialEq)]
pub enum End {
    Cancelled,
    Failed,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum InboxKind {
    Queue,
    Steer,
    Redirect,
}

/// A message the daemon holds for the session. Built only from inbox events.
#[derive(Clone)]
pub struct InboxItem {
    pub seq: i64,
    pub order_seq: i64,
    pub can_route: bool,
    pub injected: bool,
    pub kind: InboxKind,
    pub text: String,
    pub images: Vec<ImageRef>,
    pub origin: Option<String>,
    pub from: Option<String>,
    /// The turn a steer or redirect was sent to.
    pub turn: Option<String>,
    /// A steer that entered its turn. It leaves when that turn ends.
    pub delivered: bool,
    /// A queued message the daemon will not start by itself any more.
    pub paused: bool,
}

impl InboxItem {
    pub fn routable(&self) -> bool {
        self.is_editable() || (!self.delivered && self.can_route)
    }

    pub fn is_editable(&self) -> bool {
        !self.delivered && self.from.is_none() && self.kind != InboxKind::Redirect
    }
}

pub struct QueueEditState {
    pub seq: i64,
    pub kind: InboxKind,
    pub turn: Option<String>,
    pub original: String,
    pub original_images: Vec<EditorImage>,
    pub draft: EditorSnapshot,
}

/// What a quick request to the daemon was for.
pub enum Reply {
    Control,
    Queued {
        text: String,
        images: Vec<EditorImage>,
        replaces: Option<i64>,
    },
    Steered {
        replaces: Option<i64>,
        restore: Option<(String, Vec<EditorImage>)>,
    },
    Redirected {
        replaces: Option<i64>,
        restore: Option<(String, Vec<EditorImage>)>,
    },
    Edited {
        seq: i64,
        text: String,
        images: Vec<EditorImage>,
    },
    /// A message the board sent to a session; the board shows the outcome.
    Told,
}

/// Typed inbox mutation sent over JSON-RPC.
pub enum InboxAction {
    Control {
        session: String,
        action: &'static str,
        seq: Option<i64>,
        before: Option<i64>,
    },
    Queue {
        session: String,
        text: String,
        images: Vec<EditorImage>,
        replaces: Option<i64>,
        preserve_paused: bool,
        replace_images: bool,
    },
    Steer {
        session: String,
        text: String,
        images: Vec<EditorImage>,
        turn: String,
        replaces: Option<i64>,
        replace_images: bool,
    },
    Redirect {
        session: String,
        text: String,
        images: Vec<EditorImage>,
        turn: String,
        replaces: Option<i64>,
        replace_images: bool,
    },
}

/// An event worth a line in the catch-up of a session.
#[derive(Clone)]
enum Note {
    /// A turn ended, with the last line of its answer.
    Done(Option<String>),
    Failed,
    Program,
    ProgramFailed,
}

fn payload_text(payload: &Value) -> &str {
    payload["text"].as_str().unwrap_or_default()
}

/// What happened in a session after the cursor the user last saw.
pub struct CatchUp {
    pub done: usize,
    pub failed: usize,
    pub programs: usize,
    pub program_failures: usize,
    /// Questions and decisions that wait for an answer, whenever they came.
    pub asking: usize,
    /// The last line of the answer, when a turn ended.
    pub last: Option<String>,
}

/// Work for the driver.
pub enum Effect {
    Images(Option<crate::config::ImageMode>),
    Sidebar(String),
    Connect,
    Turn {
        op: TurnOp,
        session: Option<String>,
        model: Option<String>,
        /// The images of a message.
        images: Vec<EditorImage>,
        /// Switch the session to this mode before calling `turn/start`.
        ensure_mode: Option<Mode>,
    },
    /// Ctrl+V: attach the image on the clipboard, if there is one.
    PasteImage,
    /// `/image <path>`: attach an image file.
    AttachImage(String),
    /// /dequeue / /drop: remove or withdraw a queued message from the daemon.
    Dismiss {
        session: String,
        seq: i64,
        text: String,
        images: Vec<ImageRef>,
        restore: bool,
    },
    Undo(String),
    Send(InboxAction, Reply),
    Complete(String),
    Control {
        op: ControlOp,
        session: Option<String>,
    },
    Cancel {
        session: String,
        turn: String,
    },
    /// Read the model, effort and context window the session now stores.
    SyncSession(String),
    Answer {
        session: String,
        decision: String,
        accepted: bool,
        remember: bool,
        /// The answers to a question.
        answers: Option<Vec<QuestionAnswer>>,
    },
    /// `/turn-review <备注>`: leave a review note on the latest turn.
    Review {
        session: String,
        turn: String,
        note: String,
    },
    Attach {
        session: String,
        after: i64,
        snapshot_only: bool,
    },
    Query(Query),
    /// `/trust`: `None` shows the picker, `Some` sets the decision.
    Trust(Option<bool>),
    TrustAll(bool),
    /// `/name`
    Name {
        session: String,
        name: String,
    },
    /// `/archive` and `/unarchive`
    Archive {
        session: String,
        archived: bool,
    },
    /// `/watches`
    Watches(String),
    /// `/schedule`
    Schedules(String),
    /// `/schedule <spec> <prompt>`
    ScheduleAdd {
        session: String,
        kind: ScheduleKind,
        spec: String,
        prompt: String,
        restore_prompt: Option<String>,
    },
    /// `d` in `/schedule` picker
    ScheduleRemove(String),
    /// `d` on a system quota-recovery row in `/schedule`
    ScheduleCancelWait {
        session: String,
        id: String,
    },
    Sessions,
    AgentProfiles,
    CreateAcpSession(String),
    /// Open the model picker; `refresh` fetches every catalog first.
    Models {
        preview: bool,
        refresh: bool,
    },
    Providers,
    Login(AuthCommand),
    /// A login form was filled in.
    Settings,
    Form(FormKind, Vec<String>),
    Copy(String),
    DiagramRender(super::vector_diagram::DiagramJob),
    /// Edit the draft in `$VISUAL` or `$EDITOR`.
    Edit(String),
    Fork {
        revert: bool,
        target: Option<(String, crate::rpc::types::ForkBoundary)>,
        session: String,
        prompt: Option<String>,
        btw_turns: Vec<BtwTurn>,
        draft: Option<String>,
        from_btw: bool,
        btw_req_id: Option<u64>,
    },
    /// `/btw`
    Btw {
        session: String,
        req_id: u64,
        question: String,
        history: Vec<BtwTurn>,
    },
    /// Cancel any in-flight `/btw` request for this tab.
    CancelBtw,
    /// Show a session in a tab of its own, or an empty new session.
    Open(Option<String>),
    /// Close the shown tab.
    Close,
    /// Open the board.
    Board,
    Search(crate::rpc::types::SessionSearchParams),
    ReadHit(crate::rpc::types::SearchHit),
    JumpHit {
        hit: crate::rpc::types::SearchHit,
        new_tab: bool,
    },
    LoadHistoryAround {
        session: String,
        seq: i64,
        before: i64,
        after: i64,
        mode: HistoryWindowMode,
    },
    /// Follow a session the board shows, without a tab.
    Peek(String),
    /// Read the board's rows again.
    Refresh,
    /// Open a workspace file tab (raw `/open` argument).
    OpenFile(String),
    /// Open a workspace file tab directly in edit mode (raw `/edit` argument).
    EditFile(String),
    /// Peek a workspace file without creating a tab (raw `/preview` argument).
    PreviewFile(String),
    /// Open a read-only archived artifact peek by id.
    OpenArtifact(String),
    /// Open the `/files` fuzzy picker.
    Files,
    /// Fetch a workspace file over RPC for a file tab or peek.
    ReadFile(super::files::FileReadRequest),
    /// Write a workspace file over RPC (`expected_revision: None` creates a new file).
    WriteFile(super::files::FileWriteRequest),
    ExportFile(super::files::FileWriteRequest),
    /// Fetch a read-only archived artifact over RPC for a file tab or peek.
    ReadArtifact(super::files::ArtifactReadRequest),
    /// Refresh `workspace_files` via `workspace/complete(recursive=true)`.
    RefreshWorkspaceFiles,
    Diff(super::diff::Request),
    /// `/terminal`: open a standalone terminal tab.
    NewTerminal,
    /// Create and subscribe to a daemon PTY terminal for a `TerminalTab`.
    OpenTerminal {
        tab_id: u64,
        workspace: PathBuf,
        cols: u16,
        rows: u16,
    },
    /// Write input bytes to a daemon PTY terminal.
    TerminalWrite {
        terminal_id: String,
        data: Vec<u8>,
    },
    /// Resize a daemon PTY terminal.
    TerminalResize {
        terminal_id: String,
        cols: u16,
        rows: u16,
    },
    /// Close a daemon PTY terminal.
    TerminalClose {
        terminal_id: String,
    },
    /// `/handoff`: create or inspect a cross-agent handoff via the daemon.
    Handoff {
        session: Option<String>,
        command: HandoffCommand,
    },
    /// `/memory`: inspect or update persistent memories via the daemon.
    Memory(MemoryCommand),
    /// `/digest`: distill memories from the active session.
    Digest {
        session: String,
        global: bool,
    },
    /// `/ports`: manage daemon-forwarded local loopback ports.
    Ports {
        session: Option<String>,
        command: PortsCommand,
    },
    /// `/advisor`: open a read-only second-opinion tab with handoff context.
    Advisor {
        session: String,
        target: Option<String>,
        question: String,
        default_model: Option<String>,
        default_effort: Option<String>,
    },
    /// `/attention`: jump to the highest-priority background tab needing input.
    Attention,
    /// `/workspace [--git] <path>`: create or add a workspace and switch to a new tab.
    CreateWorkspace {
        path: String,
        git_init: bool,
    },
    ListExternal(ExternalListParams),
    ReadExternal(ExternalReadParams, Option<Arc<()>>),
    ImportExternal(ExternalImportParams),
    /// `/star [seq]` (`/fav`): favorite an assistant answer to the workspace forum post.
    FavoriteAnswer {
        workspace: String,
        session_id: Option<String>,
        seq: Option<i64>,
        question: Option<String>,
        answer: String,
    },
    /// `/search forum <query>`: search forum posts and favorites via `forum/list`.
    SearchForum {
        query: String,
        offset: usize,
    },
    /// Open a forum post with replies in a pager via `forum/get`.
    ReadForumPost {
        req_id: u64,
        post_id: String,
    },
    Quit,
}

#[derive(Clone, Debug, Default)]
struct TurnTrace {
    turn_id: String,
    label: String,
    status: &'static str,
    tools: usize,
    tool_failures: usize,
    exec_ms: u64,
    requests: usize,
    input: u64,
    output: u64,
    cached: Option<u64>,
    cached_input: u64,
    cost: Option<f64>,
}

#[derive(Default)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    /// Input tokens the provider reported as cache hits. `None` until one
    /// request reports any, so a provider without caching shows no hit line.
    pub cached: Option<u64>,
    /// Input tokens summed over requests that reported `cached_input_tokens`,
    /// used as the hit-rate denominator so non-reporting requests do not dilute it.
    pub cached_input: u64,
    pub cost: Option<f64>,
}

#[derive(Default)]
struct Stream {
    text: String,
    /// Bytes of `text` already written to the scrollback.
    committed: usize,
    /// Reasoning of the reply, until the reply's answer starts.
    reasoning: String,
    /// The reasoning of the reply is a record already.
    reasoned: bool,
    /// Whether the model started emitting tool call arguments on this request.
    calling: bool,
    /// First cell index emitted by this in-flight stream attempt (for retry rollback).
    cells_start: Option<usize>,
}

pub const JUMP_WINDOW_HALF: i64 = 40;
pub(crate) const WINDOW_TOP_NOTICE: &str = "↑ 更早历史未载入 · 向上翻页继续加载";
pub(crate) const WINDOW_BOTTOM_NOTICE: &str = "↓ 后续历史未载入 · 向下翻页继续加载";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryWindowMode {
    Replace,
    Prepend,
    Append,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HistoryWindow {
    pub first_seq: i64,
    pub last_seq: i64,
    pub before_truncated: bool,
    pub after_truncated: bool,
    pub loading_before: bool,
    pub loading_after: bool,
}

/// Deferred scroll target while a session's history is being loaded.
/// Strictly distinguishes session-local `seq` from global event `cursor`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingJump {
    pub session_id: String,
    pub seq: i64,
    pub cursor: i64,
}

/// How a background tab ended its last turn, until somebody looks at it.
#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Unseen {
    Done,
    Failed,
}

/// A background process started by the session via `process.start`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProcessJob {
    pub id: String,
    pub command: String,
    pub started_at: i64,
    pub ended_at: Option<i64>,
    pub exit_code: Option<i64>,
    pub unknown: bool,
    pub exited: bool,
}

pub struct BtwState {
    pub turns: Vec<BtwTurn>,
    pub pending: Option<String>,
    pub streaming: String,
    pub failed: Option<String>,
    pub error: Option<String>,
    pub unread: bool,
    pub draft: Option<EditorSnapshot>,
    pub scroll: usize,
    pub stick_bottom: bool,
    pub req_id: u64,
}

impl Default for BtwState {
    fn default() -> Self {
        Self {
            turns: Vec::new(),
            pending: None,
            streaming: String::new(),
            failed: None,
            error: None,
            unread: false,
            draft: None,
            scroll: 0,
            stick_bottom: true,
            req_id: 0,
        }
    }
}

/// Everything that belongs to one open session: what the user is typing, the
/// records, the messages the daemon holds, the popups and the connection that
/// follows it. The terminal keeps a list of them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebSourceEntry {
    pub title: String,
    pub url: String,
    pub snippet: String,
    pub published_at: Option<String>,
    pub backend: String,
    pub query: String,
}

pub struct Tab {
    /// Names the tab in messages from the driver; never reused.
    pub id: u64,
    /// The worker that follows the session now. Frames of earlier ones are dropped.
    pub generation: u64,
    pub unseen: Option<Unseen>,
    pub session: Option<String>,
    /// Session workspace when it differs from the TUI launch workspace.
    pub workspace: Option<PathBuf>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub fast: Option<bool>,
    pub fast_override: Option<bool>,
    /// The stored context window, once a turn ended; else the configured one.
    pub context_window: Option<usize>,
    pub context_threshold: Option<u64>,
    pub capabilities: Value,
    pub title: Option<String>,
    /// The session nickname, when it has one.
    pub name: Option<String>,
    /// Session backend ("native" or "acp") and named ACP profile, when applicable.
    pub backend: Option<String>,
    pub backend_profile: Option<String>,
    pub acp_steer: bool,
    acp_commands: Vec<(String, String)>,
    acp_models: Vec<PickerRow>,
    pub editor: Editor,
    pub popups: Vec<Popup>,
    pub schedule_runs: Vec<crate::rpc::types::ScheduleRun>,
    pub btw: BtwState,
    pub(super) message_turns: HashMap<i64, String>,
    /// The records of the conversation; the first `printed` are in the scrollback.
    pub cells: Vec<Cell>,
    /// Event `seq` associated with each entry in `cells` (kept in lockstep with `cells`).
    pub cell_seqs: Vec<Option<i64>>,
    /// Incremented on in-place cell updates or truncations so cached views refresh.
    pub cells_rev: u64,
    /// Aggregated file changes from `workspace_changed` events for O(1) sidebar reads.
    pub changed_files: Vec<FileSummary>,
    changed_files_index: HashMap<String, usize>,
    /// Structured `(path, mode, line)` targets for `ui_open_file` notices keyed by `cells` index.
    pub open_file_notices: HashMap<usize, (String, String, Option<usize>)>,
    /// Map from web search `call_id` to its `Cell::WebSearch` index in `cells`.
    web_searches: HashMap<String, usize>,
    pub rendered: super::view::Timeline,
    pub printed: usize,
    pub panel_updates: Vec<usize>,
    stream: Stream,
    pub(crate) activity: crate::exec::Activity,
    pub running: Vec<Running>,
    pub inbox: Vec<InboxItem>,
    pub queue_paused: bool,
    pub queue_edit: Option<QueueEditState>,
    palette_draft: Option<EditorSnapshot>,
    /// The questions of the session that nobody has answered yet, oldest first.
    pub questions: Vec<Question>,
    /// Decisions this terminal submitted and is waiting to see confirmed.
    decisions_submitted: HashSet<String>,
    /// The session's todo list from `todo_updated` events.
    pub todo: Vec<TodoItem>,
    /// Phases the user opened or collapsed in the todo panel. A phase not
    /// listed is open when it is the current one.
    pub todo_open: HashMap<String, bool>,
    /// The executions this tab shows expanded on their own, whatever the
    /// global level. Keyed by event seq and call_id, never by screen row.
    pub exec_open: HashSet<(i64, Option<String>)>,
    /// Reasoning and changes cells opened individually by cell index.
    pub cell_open: HashSet<usize>,
    /// Counts the changes of `exec_open` and `cell_open`, so the layout is
    /// anchored again after one.
    pub exec_open_rev: u64,
    /// Replies and calls that finished while the timeline was not following
    /// the end. Shown on the dynamic line until the view returns to the end.
    pub unread: usize,
    /// Background processes started in this session via `process_*` events.
    pub jobs: Vec<ProcessJob>,
    /// Active autonomous mode progress `(turns_used, max_turns)` from `auto_*` events.
    pub auto: Option<(u32, Option<u32>)>,
    /// Active goal block reason from `goal_blocked` events, cleared on user message or goal change.
    pub blocked: Option<crate::rpc::types::GoalBlockInfo>,
    /// Next auto-resume wall-clock timestamp (epoch ms) and schedule ID while quota-parked.
    pub parked_until: Option<i64>,
    pub park_schedule_id: Option<String>,
    /// The session's build or plan mode from `mode_changed` events.
    pub mode: Mode,
    /// The session's override from `sandbox_changed` events.
    pub permissions: Option<Permissions>,
    /// The configured permissions, used when the session has no override.
    pub permissions_default: Permissions,
    /// While `true` the events are history: a question they open is not put
    /// to the user until the whole history is read.
    replay: bool,
    pub ended_turns: HashSet<String>,
    pub accepted_turn: Option<String>,
    pub busy: bool,
    pub submitting: bool,
    pub turn_id: Option<String>,
    pub turn_started: Option<Instant>,
    /// Who started this turn, when it was another session.
    pub woke: Option<String>,
    pub usage: Usage,
    /// What the whole session has cost so far.
    pub spent: Option<f64>,
    pub context_tokens: u64,
    traces: Vec<TurnTrace>,
    trace_index: HashMap<String, usize>,
    /// The full-screen layout's view of the records.
    pub timeline: Pager,
    /// Ctrl+X r: the next frame scrolls the latest reply to the top.
    pub jump_reply: bool,
    pub jump_cell: Option<usize>,
    pub pending_jump: Option<PendingJump>,
    pub history_window: Option<HistoryWindow>,
    window_events: Vec<Event>,
    pub snapshot_pending: bool,
    pub end: Option<End>,
    /// A short message for the status line, until the next key.
    pub hint: Option<String>,
    pub menu_index: usize,
    menu_off: bool,
    pub model_preview: Option<Vec<PickerRow>>,
    pub skills: Vec<(String, String)>,
    pub workspace_files: SharedFiles,
    pub mention_sessions: Vec<(String, String, String)>,
    quit_armed: Option<Instant>,
    seen: HashSet<i64>,
    pub pending_read: i64,
    pub last_seq: i64,
    /// The cursor of the newest event applied.
    pub last_cursor: i64,
    /// What happened, for the board's catch-up of a session.
    log: Vec<(i64, Note)>,
    calls: HashMap<String, (&'static str, String)>,
    last_answer: Option<String>,
    turn_answers: HashMap<String, [u8; 32]>,
    turn_answer_order: VecDeque<String>,
    deferred_streams: HashMap<String, Stream>,
    /// The time of the latest event, as RFC 3339. A streamed answer
    /// takes it too: it follows that event closely.
    clock: String,
    /// The result of the running operation is a report, not an answer.
    plain_result: bool,
    /// Turns that refine or distill: the model's output is a proposal
    /// and the turn ends with a report of its own.
    plain_turns: HashSet<String>,
    pub initial: Option<String>,
    /// `initial` is a message to send as it is, not a line to parse.
    pub initial_literal: bool,
    pub state_loaded: bool,
    /// Whether the `/sessions` picker includes archived sessions.
    pub sessions_include_archived: bool,
    pub picking_bots: bool,
    pub bot_workspaces: std::collections::HashMap<String, PathBuf>,
    /// Effects of a submit that failed, such as asking the daemon again.
    side: Vec<Effect>,
}

impl Tab {
    /// Whether the todo panel shows the items of the phase `name`.
    pub fn todo_expanded(&self, name: &str) -> bool {
        self.todo_open.get(name).copied().unwrap_or_else(|| {
            let phases = crate::todo::phases(&self.todo);
            crate::todo::current_phase(&phases).is_some_and(|at| phases[at].name == name)
        })
    }

    pub fn toggle_phase(&mut self, name: &str) {
        let open = self.todo_expanded(name);
        self.todo_open.insert(name.to_owned(), !open);
    }

    pub fn new(
        id: u64,
        session: Option<String>,
        model: Option<String>,
        effort: Option<String>,
        initial: Option<String>,
    ) -> Self {
        let state_loaded = session.is_none();
        Self {
            id,
            generation: 0,
            unseen: None,
            session,
            workspace: None,
            model,
            effort,
            fast: None,
            fast_override: None,
            context_window: None,
            context_threshold: None,
            capabilities: Value::Null,
            title: None,
            name: None,
            backend: None,
            backend_profile: None,
            acp_steer: false,
            acp_commands: Vec::new(),
            acp_models: Vec::new(),
            editor: Editor::bare(),
            popups: Vec::new(),
            schedule_runs: Vec::new(),
            btw: BtwState::default(),
            message_turns: HashMap::new(),
            cells: Vec::new(),
            cell_seqs: Vec::new(),
            cells_rev: 0,
            changed_files: Vec::new(),
            changed_files_index: HashMap::new(),
            open_file_notices: HashMap::new(),
            web_searches: HashMap::new(),
            rendered: Default::default(),
            printed: 0,
            panel_updates: Vec::new(),
            stream: Stream::default(),
            activity: Default::default(),
            running: Vec::new(),
            inbox: Vec::new(),
            queue_paused: false,
            queue_edit: None,
            palette_draft: None,
            questions: Vec::new(),
            decisions_submitted: HashSet::new(),
            todo: Vec::new(),
            todo_open: HashMap::new(),
            exec_open: HashSet::new(),
            cell_open: HashSet::new(),
            exec_open_rev: 0,
            unread: 0,
            jobs: Vec::new(),
            auto: None,
            blocked: None,
            parked_until: None,
            park_schedule_id: None,
            mode: Mode::Build,
            permissions: None,
            permissions_default: Permissions::default(),
            replay: false,
            ended_turns: HashSet::new(),
            accepted_turn: None,
            busy: false,
            submitting: false,
            turn_id: None,
            turn_started: None,
            woke: None,
            usage: Usage::default(),
            spent: None,
            context_tokens: 0,
            traces: Vec::new(),
            trace_index: HashMap::new(),
            timeline: Pager::new("", PagerSource::Transcript),
            jump_reply: false,
            jump_cell: None,
            pending_jump: None,
            history_window: None,
            window_events: Vec::new(),
            snapshot_pending: false,
            end: None,
            hint: None,
            menu_index: 0,
            menu_off: false,
            model_preview: None,
            skills: Vec::new(),
            workspace_files: SharedFiles::default(),
            mention_sessions: Vec::new(),
            quit_armed: None,
            seen: HashSet::new(),
            pending_read: 0,
            last_seq: 0,
            calls: HashMap::new(),
            last_answer: None,
            last_cursor: 0,
            log: Vec::new(),
            turn_answers: HashMap::new(),
            turn_answer_order: VecDeque::new(),
            deferred_streams: HashMap::new(),
            clock: String::new(),
            plain_result: false,
            plain_turns: HashSet::new(),
            state_loaded,
            sessions_include_archived: false,
            picking_bots: false,
            bot_workspaces: Default::default(),
            initial,
            initial_literal: false,
            side: Vec::new(),
        }
    }

    pub fn effective_permissions(&self) -> Permissions {
        Permissions::resolve(
            self.mode == Mode::Plan,
            self.permissions.as_ref(),
            &self.permissions_default,
        )
    }

    // ---- the conversation -------------------------------------------------

    fn push(&mut self, cell: Cell) {
        self.cells.push(cell);
        self.cell_seqs.push(None);
    }

    fn push_seq(&mut self, seq: i64, cell: Cell) {
        self.cells.push(cell);
        self.cell_seqs.push(Some(seq));
    }

    /// Find the cell matching `seq`. Prefers an exact match, otherwise the
    /// closest cell at or before `seq` when `seq` is within the loaded range.
    pub fn cell_index_for_seq(&self, seq: i64) -> Option<usize> {
        if let Some(idx) = self.cell_seqs.iter().position(|s| *s == Some(seq)) {
            return Some(idx);
        }
        let earliest = self.cell_seqs.iter().flatten().copied().min()?;
        let latest = self.cell_seqs.iter().flatten().copied().max()?;
        if seq < earliest || seq > latest {
            return None;
        }
        self.cell_seqs
            .iter()
            .enumerate()
            .rev()
            .find_map(|(idx, s)| s.filter(|&n| n <= seq).map(|_| idx))
    }

    /// Resolve `pending_jump` against loaded cells. When `exhausted` is true and
    /// `seq` is still absent, clears `pending_jump` and sets a status hint.
    pub fn resolve_pending_jump(&mut self, exhausted: bool) -> bool {
        let Some(pending) = self.pending_jump.as_ref() else {
            return false;
        };
        if self.session.as_deref() != Some(pending.session_id.as_str()) {
            self.pending_jump = None;
            self.hint = Some("命中事件已无法定位".into());
            return false;
        }
        if let Some(idx) = self.cell_index_for_seq(pending.seq) {
            self.jump_cell = Some(idx);
            self.pending_jump = None;
            return true;
        }
        if exhausted {
            self.pending_jump = None;
            self.hint = Some("命中事件已无法定位".into());
        }
        false
    }

    fn reset_conversation(&mut self) {
        self.cells.clear();
        self.cell_seqs.clear();
        self.cells_rev = self.cells_rev.wrapping_add(1);
        self.rendered = Default::default();
        self.printed = 0;
        self.panel_updates.clear();
        self.stream.cells_start = None;
        self.message_turns.clear();
        self.changed_files.clear();
        self.changed_files_index.clear();
        self.open_file_notices.clear();
        self.web_searches.clear();
        self.seen.clear();
        self.last_seq = 0;
        self.last_cursor = 0;
        self.pending_read = 0;
        self.log.clear();
        self.calls.clear();
        self.cell_open.clear();
        self.running.clear();
        self.last_answer = None;
        self.turn_answers.clear();
        self.turn_answer_order.clear();
        self.usage = Usage::default();
        self.spent = None;
        self.context_tokens = 0;
        self.traces.clear();
        self.trace_index.clear();
        self.questions.clear();
        self.decisions_submitted.clear();
        self.todo.clear();
        self.jobs.clear();
        self.inbox.clear();
        self.ended_turns.clear();
        self.accepted_turn = None;
        self.plain_turns.clear();
        self.clock.clear();
        self.blocked = None;
    }

    fn rebuild_window_cells(
        &mut self,
        events: Vec<Event>,
        before_truncated: bool,
        after_truncated: bool,
        prev_last_seq: i64,
        prev_last_cursor: i64,
    ) {
        self.reset_conversation();
        if before_truncated {
            self.push(Cell::Notice(WINDOW_TOP_NOTICE.into()));
        }
        self.replay = true;
        for event in &events {
            self.apply(event.clone());
        }
        self.replay = false;
        if after_truncated {
            self.push(Cell::Notice(WINDOW_BOTTOM_NOTICE.into()));
        }
        self.last_seq = self.last_seq.max(prev_last_seq);
        self.last_cursor = self.last_cursor.max(prev_last_cursor);
        self.state_loaded = true;
        self.unseen = None;
        if (before_truncated || after_truncated)
            && let (Some(first), Some(last)) = (events.first(), events.last())
        {
            self.history_window = Some(HistoryWindow {
                first_seq: first.seq,
                last_seq: last.seq,
                before_truncated,
                after_truncated,
                loading_before: false,
                loading_after: false,
            });
            self.window_events = events;
        } else {
            self.history_window = None;
            self.window_events.clear();
        }
    }

    /// Apply a bounded history window fetched via `session/historyAround`,
    /// preserving the editor draft, popups, `pending_jump`, and max live cursor.
    pub fn apply_history_window(
        &mut self,
        mode: HistoryWindowMode,
        events: Vec<Event>,
        before_truncated: bool,
        after_truncated: bool,
    ) {
        match mode {
            HistoryWindowMode::Replace => {
                let prev_last_seq = self.last_seq;
                let prev_last_cursor = self.last_cursor;
                self.rebuild_window_cells(
                    events,
                    before_truncated,
                    after_truncated,
                    prev_last_seq,
                    prev_last_cursor,
                );
            }
            HistoryWindowMode::Prepend => {
                let Some(win) = self.history_window else {
                    return;
                };
                let prev_last_seq = self.last_seq;
                let prev_last_cursor = self.last_cursor;
                let anchor_seq = win.first_seq;
                let mut merged: Vec<Event> =
                    events.into_iter().filter(|e| e.seq < anchor_seq).collect();
                merged.append(&mut self.window_events);
                self.rebuild_window_cells(
                    merged,
                    before_truncated,
                    win.after_truncated,
                    prev_last_seq,
                    prev_last_cursor,
                );
                self.jump_cell = self.cell_index_for_seq(anchor_seq);
            }
            HistoryWindowMode::Append => {
                let Some(mut win) = self.history_window else {
                    return;
                };
                win.loading_after = false;
                let prev_last_seq = self.last_seq;
                let prev_last_cursor = self.last_cursor;
                let new_events: Vec<Event> = events
                    .into_iter()
                    .filter(|e| e.seq > win.last_seq)
                    .collect();
                if matches!(
                    self.cells.last(),
                    Some(Cell::Notice(text)) if text == WINDOW_BOTTOM_NOTICE
                ) {
                    let keep = self.cells.len() - 1;
                    self.cells.pop();
                    self.cell_seqs.pop();
                    self.rendered.truncate_cells(keep);
                }
                self.replay = true;
                for event in new_events {
                    win.last_seq = win.last_seq.max(event.seq);
                    self.window_events.push(event.clone());
                    self.apply(event);
                }
                self.replay = false;
                win.after_truncated = after_truncated;
                if win.after_truncated {
                    self.push(Cell::Notice(WINDOW_BOTTOM_NOTICE.into()));
                }
                self.cells_rev = self.cells_rev.wrapping_add(1);
                self.last_seq = self.last_seq.max(prev_last_seq);
                self.last_cursor = self.last_cursor.max(prev_last_cursor);
                if win.before_truncated || win.after_truncated {
                    self.history_window = Some(win);
                } else {
                    self.history_window = None;
                    self.window_events.clear();
                }
            }
        }
    }

    pub fn maybe_load_window_edge(&mut self, dir: isize) -> Option<Effect> {
        let session = self.session.as_ref()?;
        let win = self.history_window.as_mut()?;
        if dir < 0 && self.timeline.scroll == 0 && win.before_truncated && !win.loading_before {
            win.loading_before = true;
            return Some(Effect::LoadHistoryAround {
                session: session.clone(),
                seq: win.first_seq,
                before: JUMP_WINDOW_HALF,
                after: 0,
                mode: HistoryWindowMode::Prepend,
            });
        }
        if dir > 0 && self.timeline.at_end() && win.after_truncated && !win.loading_after {
            win.loading_after = true;
            return Some(Effect::LoadHistoryAround {
                session: session.clone(),
                seq: win.last_seq,
                before: 0,
                after: JUMP_WINDOW_HALF,
                mode: HistoryWindowMode::Append,
            });
        }
        None
    }

    /// A part of an answer. The first part after other records is headed;
    /// the first heading after the user's message carries the time.
    fn answer(&mut self, text: String) {
        let head = !matches!(self.cells.last(), Some(Cell::Assistant { .. }));
        let first = !self
            .cells
            .iter()
            .rev()
            .take_while(|cell| !matches!(cell, Cell::User { .. }))
            .any(|cell| matches!(cell, Cell::Assistant { head: true, .. }));
        let at = if head && first {
            self.clock.clone()
        } else {
            String::new()
        };
        self.push(Cell::Assistant { text, head, at });
    }

    pub fn notice(&mut self, text: impl Into<String>) {
        self.push(Cell::Notice(text.into()));
    }

    pub fn error(&mut self, text: impl Into<String>) {
        self.push(Cell::Error(text.into()));
    }

    /// Fill the tab with the history of its session. A question that is still
    /// open is put to the user again. Returns what follows the session.
    pub fn load(&mut self, events: Vec<Event>) -> Vec<Effect> {
        self.replay = true;
        for event in events {
            self.apply(event);
        }
        self.replay = false;
        self.unseen = None;
        if let Some(question) = self.questions.last().cloned() {
            self.ask(question);
        }
        match &self.session {
            Some(session) => vec![Effect::Attach {
                session: session.clone(),
                after: self.last_seq,
                snapshot_only: false,
            }],
            None => Vec::new(),
        }
    }

    /// The summary of what happened after `since`, none when nothing did.
    /// It is read from the records; no model is asked.
    pub fn catch_up(&self, since: i64) -> Option<CatchUp> {
        let count = |want: fn(&Note) -> bool| {
            self.log
                .iter()
                .filter(|(cursor, note)| *cursor > since && want(note))
                .count()
        };
        let done = count(|note| matches!(note, Note::Done(_)));
        let failed = count(|note| matches!(note, Note::Failed));
        let program_failures = count(|note| matches!(note, Note::ProgramFailed));
        let programs = count(|note| matches!(note, Note::Program)) + program_failures;
        if done + failed + programs + self.questions.len() == 0 {
            return None;
        }
        let last = self.log.iter().rev().find_map(|(cursor, note)| match note {
            Note::Done(line) if *cursor > since => line.clone(),
            _ => None,
        });
        Some(CatchUp {
            done,
            failed,
            programs,
            program_failures,
            asking: self.questions.len(),
            last,
        })
    }

    pub fn streaming(&self) -> bool {
        self.stream.committed < self.stream.text.len()
    }

    pub fn tool_calling(&self) -> bool {
        self.stream.calling
    }

    pub fn tool_call_started(&mut self) {
        self.activity.model_resumed();
        self.flush_reasoning();
        self.stream.calling = true;
    }

    /// Text of the answer that is still being written.
    pub fn tail(&self) -> &str {
        &self.stream.text[self.stream.committed..]
    }

    /// Reasoning of the reply that is still being written.
    pub fn thinking(&self) -> &str {
        &self.stream.reasoning
    }

    pub fn reasoning(&mut self, delta: &str) {
        self.activity.model_resumed();
        // Text the reply wrote before this reasoning stays above it.
        if self.streaming() {
            let rest = self.stream.text[self.stream.committed..].to_owned();
            self.stream.committed = self.stream.text.len();
            self.stream.cells_start.get_or_insert(self.cells.len());
            self.answer(rest);
        }
        self.stream.reasoning.push_str(delta);
    }

    /// The reasoning of the reply becomes a record, before its answer.
    fn flush_reasoning(&mut self) {
        let text = std::mem::take(&mut self.stream.reasoning);
        if !text.trim().is_empty() {
            self.stream.cells_start.get_or_insert(self.cells.len());
            self.push(Cell::Reasoning(text));
            self.stream.reasoned = true;
        }
    }

    pub fn accepts_delta(&self, turn_id: Option<&str>) -> bool {
        self.busy
            && turn_id.is_none_or(|t| {
                !self.ended_turns.contains(t) && self.turn_id.as_deref().is_none_or(|own| own == t)
            })
    }

    fn answer_digest(text: &str) -> [u8; 32] {
        use sha2::{Digest, Sha256};
        Sha256::digest(text.as_bytes()).into()
    }

    fn record_turn_answer_digest(&mut self, turn: String, digest: [u8; 32]) {
        const MAX_TURN_ANSWERS: usize = 32;
        if self.turn_answers.insert(turn.clone(), digest).is_none() {
            self.turn_answer_order.push_back(turn);
            while self.turn_answer_order.len() > MAX_TURN_ANSWERS {
                if let Some(old) = self.turn_answer_order.pop_front() {
                    self.turn_answers.remove(&old);
                }
            }
        }
    }

    fn record_changed_files(&mut self, files: &[cell::Change]) {
        for file in files {
            if let Some(&at) = self.changed_files_index.get(&file.path) {
                let entry = &mut self.changed_files[at];
                entry.status.clone_from(&file.status);
                entry.added += file.added;
                entry.removed += file.removed;
                entry.binary |= file.binary;
            } else {
                let at = self.changed_files.len();
                self.changed_files_index.insert(file.path.clone(), at);
                self.changed_files.push(FileSummary {
                    path: file.path.clone(),
                    status: file.status.clone(),
                    added: file.added,
                    removed: file.removed,
                    binary: file.binary,
                });
            }
        }
    }

    pub fn delta(&mut self, delta: &str) {
        self.activity.model_resumed();
        self.flush_reasoning();
        let prev_line_blank = self.stream.text[self.stream.committed..]
            .bytes()
            .rev()
            .find(|&b| !matches!(b, b' ' | b'\t' | b'\r'))
            == Some(b'\n');
        self.stream.text.push_str(delta);
        if delta.contains('\n')
            || (prev_line_blank && !delta.bytes().all(|b| matches!(b, b' ' | b'\t' | b'\r')))
        {
            let rest = &self.stream.text[self.stream.committed..];
            let closed = markdown::closed_prefix(rest);
            if closed > 0 {
                let chunk = rest[..closed].to_owned();
                self.stream.committed += closed;
                self.stream.cells_start.get_or_insert(self.cells.len());
                self.answer(chunk);
            }
        }
    }

    fn discard_one_stream(&mut self, stream: Stream) {
        if let Some(start) = stream.cells_start {
            let keep = start.max(self.printed);
            self.cells.truncate(keep);
            self.cell_seqs.truncate(keep);
            self.rendered.truncate_cells(keep);
            self.cells_rev = self.cells_rev.wrapping_add(1);
        }
    }

    fn discard_stream(&mut self) {
        let stream = std::mem::take(&mut self.stream);
        self.discard_one_stream(stream);
    }

    fn flush_one_stream(&mut self, stream: Stream, turn: Option<&str>) -> bool {
        if !stream.reasoning.trim().is_empty() {
            self.push(Cell::Reasoning(stream.reasoning));
        }
        let rest = &stream.text[stream.committed..];
        if !rest.trim().is_empty() {
            self.answer(rest.to_owned());
        }
        if !stream.text.trim().is_empty() {
            if let Some(turn) = turn {
                let digest = Self::answer_digest(&stream.text);
                self.record_turn_answer_digest(turn.to_owned(), digest);
            }
            self.last_answer = Some(stream.text);
            true
        } else {
            false
        }
    }

    fn flush_stream(&mut self) -> bool {
        self.flush_reasoning();
        let stream = std::mem::take(&mut self.stream);
        let turn = self.turn_id.clone();
        self.flush_one_stream(stream, turn.as_deref())
    }

    /// An assistant message that is complete. What the deltas already wrote
    /// is not written again.
    fn assistant_message(&mut self, turn: &str, text: &str, stored_reasoning: &str) {
        let same_stream = self.turn_id.as_deref().is_none_or(|cur| cur == turn);
        let matched_deferred = self
            .deferred_streams
            .get(turn)
            .is_some_and(|stream| {
                (!stream.text.is_empty() && text.starts_with(&stream.text))
                    || (stream.text.is_empty() && (!stream.reasoning.is_empty() || stream.reasoned))
                    || (stream.committed > 0 && text.starts_with(&stream.text[..stream.committed]))
            })
            .then(|| self.deferred_streams.remove(turn))
            .flatten();
        let stream = if same_stream
            && (!self.stream.text.is_empty()
                || !self.stream.reasoning.is_empty()
                || self.stream.reasoned)
        {
            Some(std::mem::take(&mut self.stream))
        } else {
            matched_deferred
        };
        let reasoned = stream.as_ref().is_some_and(|s| s.reasoned);
        let buffered = stream.as_ref().map_or("", |s| s.reasoning.as_str());
        let reasoning = if !reasoned && !stored_reasoning.trim().is_empty() {
            stored_reasoning
        } else {
            buffered
        };
        if !reasoning.trim().is_empty() {
            self.push(Cell::Reasoning(reasoning.to_owned()));
        }
        let from = stream
            .as_ref()
            .filter(|s| s.committed > 0 && text.starts_with(&s.text[..s.committed]))
            .map_or(0, |s| s.committed);
        if !text[from..].trim().is_empty() {
            self.answer(text[from..].to_owned());
        }
        self.last_answer = Some(text.to_owned());
        self.count_unread();
    }

    /// A finished reply or call arrived. While the timeline is not at its
    /// end it stays where it is and the count grows until the view returns.
    fn count_unread(&mut self) {
        if self.timeline.scroll != usize::MAX {
            self.unread += 1;
        }
    }

    /// The key of an execution: its call_id when it had one, else the seq
    /// of its event.
    pub fn exec_key(exec: &Exec) -> (i64, Option<String>) {
        (exec.seq, exec.id.clone())
    }

    /// Whether this tab shows the execution expanded on its own.
    pub fn exec_is_open(&self, exec: &Exec) -> bool {
        self.exec_open.contains(&Self::exec_key(exec))
    }

    /// Open or close one execution on this tab. The result is whether it is
    /// open now.
    pub fn toggle_exec_key(&mut self, key: &(i64, Option<String>)) -> bool {
        let key = key.clone();
        let open = !self.exec_open.remove(&key);
        if open {
            self.exec_open.insert(key);
        }
        self.exec_open_rev += 1;
        open
    }

    pub fn cell_is_open(&self, index: usize) -> bool {
        self.cell_open.contains(&index)
    }

    pub fn toggle_cell_open(&mut self, index: usize) -> bool {
        let open = !self.cell_open.remove(&index);
        if open {
            self.cell_open.insert(index);
        }
        self.exec_open_rev += 1;
        open
    }

    /// The cells the user can open: executions, reasoning, and changes, by index.
    /// In `Detail::Summary`, mixed activity groups expose only their `Exec` cells
    /// (matching the `N 次调用` header); pure-reasoning groups expose their
    /// `Reasoning` cells.
    pub fn expandable(&self, detail: Detail) -> Vec<usize> {
        if detail != Detail::Summary {
            return self
                .cells
                .iter()
                .enumerate()
                .filter_map(|(index, cell)| {
                    matches!(cell, Cell::Exec(_) | Cell::Reasoning(_) | Cell::Changes(_))
                        .then_some(index)
                })
                .collect();
        }
        let mut out = Vec::new();
        let mut at = 0;
        while at < self.cells.len() {
            let group = cell::activity_len(&self.cells[at..]);
            if group > 0 {
                let slice = &self.cells[at..at + group];
                let has_exec = slice.iter().any(|c| matches!(c, Cell::Exec(_)));
                for (offset, c) in slice.iter().enumerate() {
                    if (has_exec && matches!(c, Cell::Exec(_)))
                        || (!has_exec && matches!(c, Cell::Reasoning(_)))
                    {
                        out.push(at + offset);
                    }
                }
                at += group;
            } else {
                if matches!(
                    self.cells[at],
                    Cell::Exec(_) | Cell::Reasoning(_) | Cell::Changes(_)
                ) {
                    out.push(at);
                }
                at += 1;
            }
        }
        out
    }

    fn trace_entry_mut(&mut self, turn_id: &str) -> Option<&mut TurnTrace> {
        let turn_id = turn_id.trim();
        if turn_id.is_empty() {
            return None;
        }
        if let Some(&idx) = self.trace_index.get(turn_id) {
            return self.traces.get_mut(idx);
        }
        let idx = self.traces.len();
        let label = if turn_id.starts_with("compact-") {
            "上下文压缩".to_owned()
        } else {
            String::new()
        };
        self.traces.push(TurnTrace {
            turn_id: turn_id.to_owned(),
            label,
            status: "进行中",
            ..Default::default()
        });
        self.trace_index.insert(turn_id.to_owned(), idx);
        self.traces.get_mut(idx)
    }

    fn latest_assistant_reply(&self) -> Option<String> {
        if let Some(last) = self.last_answer.as_ref().filter(|s| !s.trim().is_empty()) {
            return Some(last.clone());
        }
        let mut parts = Vec::new();
        for cell in self.cells.iter().rev() {
            if let Cell::Assistant { text, head, .. } = cell {
                if !text.trim().is_empty() {
                    parts.push(text.as_str());
                }
                if *head {
                    break;
                }
            } else if !parts.is_empty() {
                break;
            }
        }
        if parts.is_empty() {
            None
        } else {
            parts.reverse();
            Some(parts.concat())
        }
    }

    pub(super) fn assistant_block_at(
        &self,
        idx: usize,
    ) -> Option<(Option<i64>, Option<String>, String)> {
        if !matches!(self.cells.get(idx), Some(Cell::Assistant { .. })) {
            return None;
        }
        let mut start = idx;
        while start > 0 {
            if matches!(self.cells[start], Cell::Assistant { head: true, .. }) {
                break;
            }
            if matches!(self.cells[start - 1], Cell::Assistant { .. }) {
                start -= 1;
            } else {
                break;
            }
        }
        let mut end = idx + 1;
        while end < self.cells.len() {
            if matches!(self.cells[end], Cell::Assistant { head: false, .. }) {
                end += 1;
            } else {
                break;
            }
        }
        let mut parts = Vec::new();
        let mut seq = None;
        for i in start..end {
            if let Cell::Assistant { text, .. } = &self.cells[i]
                && !text.trim().is_empty()
            {
                parts.push(text.as_str());
            }
            if let Some(s) = self.cell_seqs.get(i).copied().flatten() {
                seq = Some(s);
            }
        }
        if parts.is_empty() {
            return None;
        }
        let question = self.cells[..start].iter().rev().find_map(|cell| {
            if let Cell::User { text, .. } = cell
                && !text.trim().is_empty()
            {
                Some(text.clone())
            } else {
                None
            }
        });
        Some((seq, question, parts.concat()))
    }

    fn star_target(
        &self,
        target_seq: Option<i64>,
    ) -> Result<(Option<i64>, Option<String>, String), String> {
        if let Some(target) = target_seq {
            if let Some(idx) = self
                .cell_seqs
                .iter()
                .position(|s| *s == Some(target))
                .filter(|&i| matches!(self.cells.get(i), Some(Cell::Assistant { .. })))
                && let Some(found) = self.assistant_block_at(idx)
            {
                return Ok(found);
            }
            if let Some(user_idx) = (0..self.cells.len()).find(|&i| {
                matches!(self.cells.get(i), Some(Cell::User { seq: s, .. })
                    if *s == Some(target) || self.cell_seqs.get(i).copied().flatten() == Some(target))
            }) {
                let end = ((user_idx + 1)..self.cells.len())
                    .find(|&i| matches!(self.cells.get(i), Some(Cell::User { .. })))
                    .unwrap_or(self.cells.len());
                for i in ((user_idx + 1)..end).rev() {
                    if let Some((seq, question, answer)) = self.assistant_block_at(i) {
                        return Ok((seq.or(Some(target)), question, answer));
                    }
                }
            }
            return Err(format!("未找到 seq {target} 对应的助手回答"));
        }
        for i in (0..self.cells.len()).rev() {
            if let Some(found) = self.assistant_block_at(i) {
                return Ok(found);
            }
        }
        Err("当前没有可收藏的助手回答".into())
    }

    fn format_trace(&self) -> String {
        use crate::rpc::format::{compact, format_cost, format_latency};
        let total_turns = self.traces.len();
        let total_tools: usize = if !self.traces.is_empty() {
            self.traces.iter().map(|t| t.tools).sum()
        } else {
            self.cells
                .iter()
                .filter(|c| matches!(c, Cell::Exec(_)))
                .count()
        };
        let total_failures: usize = if !self.traces.is_empty() {
            self.traces.iter().map(|t| t.tool_failures).sum()
        } else {
            self.cells
                .iter()
                .filter(|c| matches!(c, Cell::Exec(exec) if exec.failed))
                .count()
        };
        let total_exec_ms: u64 = if !self.traces.is_empty() {
            self.traces.iter().map(|t| t.exec_ms).sum()
        } else {
            self.cells
                .iter()
                .filter_map(|c| match c {
                    Cell::Exec(exec) => Some(exec.millis),
                    _ => None,
                })
                .sum()
        };
        let cache_rate = match (self.usage.cached, self.usage.cached_input > 0) {
            (Some(cached), true) => format!(
                "{:.1}% ({}/{})",
                cached as f64 * 100.0 / self.usage.cached_input as f64,
                compact(cached),
                compact(self.usage.cached_input),
            ),
            (Some(cached), false) => format!("{} (未报告基数)", compact(cached)),
            (None, _) => "0.0% (无缓存命中)".to_owned(),
        };
        let cost = self
            .usage
            .cost
            .or(self.spent)
            .map_or_else(|| "未知".to_owned(), format_cost);
        let window_note = if self.history_window.is_some_and(|w| w.before_truncated) {
            " · 仅统计当前已载入窗口"
        } else {
            ""
        };
        let mut lines = vec![format!(
            "Trace · {total_turns} 轮 · {total_tools} 次工具调用（失败 {total_failures} · 耗时 {}）{window_note}",
            format_latency(total_exec_ms),
        )];
        lines.push(format!(
            "Token: ↑{} ↓{} · Prompt Cache 命中率: {cache_rate} · 估算费用: {cost}",
            compact(self.usage.input),
            compact(self.usage.output),
        ));
        if self.traces.is_empty() {
            lines.push("暂无已载入的回合明细".to_owned());
            return lines.join("\n");
        }
        let max_rows = 20usize;
        let skip = self.traces.len().saturating_sub(max_rows);
        if skip > 0 {
            lines.push(format!(
                "… 已省略更早 {skip} 轮，仅展示最近 {max_rows} 轮："
            ));
        }
        for (idx, turn) in self.traces.iter().enumerate().skip(skip) {
            let num = idx + 1;
            let label = if turn.label.is_empty() {
                let short: String = turn.turn_id.chars().take(10).collect();
                short
            } else {
                turn.label.clone()
            };
            let turn_cache = match (turn.cached, turn.cached_input > 0) {
                (Some(c), true) => format!(
                    " · 命中 {:.0}%",
                    c as f64 * 100.0 / turn.cached_input as f64
                ),
                _ => String::new(),
            };
            let turn_cost = turn
                .cost
                .map(|c| format!(" · {}", format_cost(c)))
                .unwrap_or_default();
            let fail_note = if turn.tool_failures > 0 {
                format!("(失败{})", turn.tool_failures)
            } else {
                String::new()
            };
            lines.push(format!(
                "  #{num} [{}] {label} · 工具 {}{fail_note} · {} 请求 ↑{} ↓{}{turn_cache}{turn_cost}",
                turn.status,
                turn.tools,
                turn.requests,
                compact(turn.input),
                compact(turn.output),
            ));
        }
        lines.join("\n")
    }

    /// Apply one event of the shown session. Returns whether it was new.
    pub fn apply(&mut self, event: Event) -> bool {
        if matches!(
            event.kind.as_str(),
            "turn_started" | "turn_finished" | "turn_failed" | "turn_cancelled"
        ) && self.accepted_turn.as_deref() == Some(event.turn.as_str())
        {
            self.accepted_turn = None;
        }
        if !self.replay
            && let Some(win) = self.history_window
            && win.after_truncated
            && event.seq > win.last_seq
        {
            let fresh = event.seq > self.last_seq;
            self.last_seq = self.last_seq.max(event.seq);
            self.last_cursor = self.last_cursor.max(event.cursor);
            if matches!(
                event.kind.as_str(),
                "turn_finished" | "turn_failed" | "turn_cancelled"
            ) && !event.turn.starts_with("compact-")
            {
                self.pending_read = self.pending_read.max(event.seq);
            }
            if fresh {
                match event.kind.as_str() {
                    "turn_finished" => self.unseen = Some(Unseen::Done),
                    "turn_failed" => {
                        if let Some(entry) = self.trace_entry_mut(&event.turn) {
                            entry.status = "失败";
                        }
                        self.unseen = Some(Unseen::Failed);
                        if self.turn_id.as_deref().is_none_or(|cur| cur == event.turn) {
                            self.woke = None;
                            self.running.clear();
                            self.end = Some(End::Failed);
                        }
                        let reason = event.payload["reason"].as_str().unwrap_or("turn failed");
                        let text = if event.payload["can_continue"] == true {
                            "服务重启打断了请求，输入 /continue 核对进度并继续".to_owned()
                        } else if reason == "output_limit" {
                            "模型输出达到上限".to_owned()
                        } else {
                            reason.to_owned()
                        };
                        self.hint = Some(format!("回合失败 · {text}"));
                    }
                    "decision_opened" => {
                        let question = Question::opened(&event.payload);
                        if !self.questions.iter().any(|q| q.id == question.id) {
                            self.questions.push(question.clone());
                        }
                        self.ask(question);
                    }
                    "decision_resolved" => self.resolved(&event.payload),
                    _ => {}
                }
            }
            return fresh;
        }
        if !self.seen.insert(event.seq) {
            return false;
        }
        if !self.replay
            && let Some(win) = self.history_window.as_mut()
            && !win.after_truncated
            && event.seq > win.last_seq
        {
            win.last_seq = event.seq;
            self.window_events.push(event.clone());
        }
        if matches!(
            event.kind.as_str(),
            "turn_finished" | "turn_failed" | "turn_cancelled"
        ) && !event.turn.starts_with("compact-")
        {
            self.pending_read = self.pending_read.max(event.seq);
        }
        self.last_seq = self.last_seq.max(event.seq);
        self.last_cursor = self.last_cursor.max(event.cursor);
        self.clock = event.at.clone();
        let note = match event.kind.as_str() {
            "turn_finished" => Some(Note::Done(
                payload_text(&event.payload)
                    .lines()
                    .rev()
                    .map(str::trim)
                    .find(|line| !line.is_empty())
                    .map(str::to_owned),
            )),
            "turn_failed" => Some(Note::Failed),
            _ => None,
        };
        if let Some(note) = note {
            self.log.push((event.cursor, note));
        }
        if !self.replay && self.turn_id.as_deref() == Some(&event.turn) {
            self.activity.update(&event.kind, &event.payload);
        }
        self.track_inbox(&event);
        let payload = &event.payload;
        match event.kind.as_str() {
            "result_published" => self.notice(crate::exec::artifacts::published(payload)),
            "session_notice" => self.notice(crate::exec::notice_text(payload)),
            "ui_open_file" => {
                if let Some(path) = payload["path"].as_str().filter(|s| !s.is_empty()) {
                    let mode = payload["mode"].as_str().unwrap_or("preview");
                    let line = payload["line"]
                        .as_u64()
                        .and_then(|n| usize::try_from(n).ok())
                        .filter(|&n| n >= 1);
                    let suffix = line.map(|n| format!(":{n}")).unwrap_or_default();
                    self.notice(format!("可点击查看 {path}{suffix} [{mode}]"));
                    self.open_file_notices.insert(
                        self.cells.len() - 1,
                        (path.to_owned(), mode.to_owned(), line),
                    );
                }
            }
            "model_settings_changed" => {
                self.model = payload["model"].as_str().map(str::to_owned);
                self.effort = payload["effort"].as_str().map(str::to_owned);
                self.fast = payload["fast"].as_bool();
                self.fast_override = payload["fast_override"].as_bool();
            }
            "artifact_added" if payload["generated_image"] == true => {
                if let Some(id) = payload["id"].as_str() {
                    self.notice(format!(
                        "已生成图片 · /artifacts {id} 预览，/artifacts {id} <路径> 保存"
                    ));
                }
            }
            "tool_images" => {
                if let Ok(images) = serde_json::from_value(payload["images"].clone()) {
                    self.push(Cell::Pictures(images));
                }
            }
            "user_message" => {
                let text = payload["content"].as_str().unwrap_or_default();
                if text.is_empty() || is_refine_request(text) {
                    return true;
                }
                if payload["from"].as_str().is_none_or(str::is_empty) {
                    self.blocked = None;
                }
                if self.title.is_none() {
                    self.title = text
                        .lines()
                        .next()
                        .map(|line| line.chars().take(40).collect());
                }
                if !payload["from"].is_string() {
                    self.editor.remember(text);
                }
                let images: Vec<ImageRef> = payload
                    .get("images")
                    .and_then(|images| serde_json::from_value(images.clone()).ok())
                    .unwrap_or_default();
                self.message_turns.insert(event.seq, event.turn.clone());
                if let Some(entry) = self.trace_entry_mut(&event.turn)
                    && entry.label.is_empty()
                {
                    let first_line = text
                        .lines()
                        .map(str::trim)
                        .find(|l| !l.is_empty())
                        .unwrap_or(text);
                    entry.label = first_line.chars().take(36).collect();
                }
                self.push_seq(
                    event.seq,
                    Cell::User {
                        text: text.to_owned(),
                        seq: Some(event.seq),
                        at: event.at.clone(),
                        sender: sender_label(payload),
                        origin: origin(payload),
                        images,
                    },
                );
            }
            "model_output" => {
                let same_stream = self.turn_id.as_deref().is_none_or(|cur| cur == event.turn);
                let mut texts = Vec::new();
                let stored: Vec<&str> = payload
                    .as_array()
                    .into_iter()
                    .flatten()
                    .flat_map(|item| item["reasoning_content"].as_array().into_iter().flatten())
                    .filter_map(Value::as_str)
                    .collect();
                let stored_reasoning = stored.join("\n\n");
                for item in payload.as_array().into_iter().flatten() {
                    if item["type"] == "function_call" {
                        let language = if item["name"] == "python" {
                            "python"
                        } else {
                            "shell"
                        };
                        let code = item["arguments"]
                            .as_str()
                            .and_then(|arguments| serde_json::from_str::<Value>(arguments).ok())
                            .and_then(|arguments| {
                                arguments["command"]
                                    .as_str()
                                    .or(arguments["code"].as_str())
                                    .map(str::to_owned)
                            })
                            .unwrap_or_default();
                        let id = item["call_id"].as_str().unwrap_or_default().to_owned();
                        self.calls.insert(id, (language, code));
                    } else if item["type"] == "message" && item["role"] == "assistant" {
                        for part in item["content"].as_array().into_iter().flatten() {
                            if part["type"] == "output_text"
                                && let Some(text) = part["text"].as_str()
                            {
                                texts.push(text.to_owned());
                            }
                        }
                    }
                }
                if texts.is_empty() {
                    if let Some(mut stream) = self.deferred_streams.remove(&event.turn) {
                        if !stream.reasoned && !stored_reasoning.trim().is_empty() {
                            stream.reasoning = stored_reasoning;
                        }
                        self.flush_one_stream(stream, Some(&event.turn));
                    } else if same_stream {
                        if !self.stream.reasoned && !stored_reasoning.trim().is_empty() {
                            self.stream.reasoning = stored_reasoning;
                        }
                        self.flush_stream();
                    } else if !stored_reasoning.trim().is_empty() {
                        self.push(Cell::Reasoning(stored_reasoning));
                    }
                } else {
                    let combined = texts.join("\n\n");
                    let digest = Self::answer_digest(&combined);
                    // ACP can repeat a segment across tool or plan boundaries.
                    // `seen` already rejects delivery of the same event twice.
                    if self.backend.as_deref() == Some("acp")
                        || self.turn_answers.get(&event.turn) != Some(&digest)
                    {
                        let before = self.cells.len();
                        self.assistant_message(&event.turn, &combined, &stored_reasoning);
                        if self.cells.len() > before
                            && matches!(self.cells.last(), Some(Cell::Assistant { .. }))
                        {
                            self.message_turns.insert(event.seq, event.turn.clone());
                            *self.cell_seqs.last_mut().unwrap() = Some(event.seq);
                        }
                        self.record_turn_answer_digest(event.turn.clone(), digest);
                    } else {
                        self.deferred_streams.remove(&event.turn);
                        if same_stream {
                            self.discard_stream();
                        }
                    }
                }
            }
            "execution_started" => {
                let id = payload["call_id"].as_str().unwrap_or_default();
                // A program the user ran names itself; a model call was named
                // by its `model_output`.
                if let Some(command) = payload["command"].as_str() {
                    let language = if payload["python"] == true {
                        "python"
                    } else {
                        "shell"
                    };
                    self.calls
                        .insert(id.to_owned(), (language, command.to_owned()));
                }
                let (language, code) = self
                    .calls
                    .get(id)
                    .cloned()
                    .unwrap_or(("shell", String::new()));
                self.running.push(Running {
                    execution_id: payload["execution_id"].as_str().unwrap_or(id).to_owned(),
                    output: String::new(),
                    language,
                    code,
                    started: Instant::now(),
                });
            }
            "execution_progress" => {
                if let Some(running) = self
                    .running
                    .iter_mut()
                    .find(|r| payload["execution_id"] == r.execution_id)
                    && let Some(output) = payload["output"].as_str()
                {
                    running.output = output.to_owned();
                }
            }
            "acp_compaction" => {
                if let Some(status) = payload["status"].as_str() {
                    self.notice(format!("ACP 上下文压缩 · {status}"));
                }
            }
            "execution_finished" => {
                let id = payload["call_id"].as_str().unwrap_or_default();
                let (language, code) = self.calls.remove(id).unwrap_or(("shell", String::new()));
                let execution_id = payload["execution_id"].as_str().unwrap_or(id);
                self.running.retain(|r| r.execution_id != execution_id);
                let mut exec = Exec::finished(language, code, payload);
                exec.id = (!id.is_empty()).then(|| id.to_owned());
                exec.seq = event.seq;
                if let Some(entry) = self.trace_entry_mut(&event.turn) {
                    entry.tools += 1;
                    if exec.failed {
                        entry.tool_failures += 1;
                    }
                    entry.exec_ms += exec.millis;
                }
                self.log.push((
                    event.cursor,
                    if exec.failed {
                        Note::ProgramFailed
                    } else {
                        Note::Program
                    },
                ));
                self.count_unread();
                self.push_seq(event.seq, Cell::Exec(exec));
            }
            "workspace_changed" => {
                let files = cell::Change::parse(payload);
                if !files.is_empty() {
                    self.record_changed_files(&files);
                    self.push(Cell::Changes(files));
                }
            }
            "model_usage" => {
                let input = payload["input_tokens"].as_u64().unwrap_or_default();
                let output = payload["output_tokens"].as_u64().unwrap_or_default();
                let cached = payload["cached_input_tokens"].as_u64();
                let cost = payload["cost_usd"].as_f64();
                self.usage.input += input;
                self.usage.output += output;
                if let Some(cached) = cached {
                    *self.usage.cached.get_or_insert(0) += cached;
                    self.usage.cached_input += input;
                }
                if let Some(cost) = cost {
                    *self.usage.cost.get_or_insert(0.0) += cost;
                    *self.spent.get_or_insert(0.0) += cost;
                }
                if let Some(entry) = self.trace_entry_mut(&event.turn) {
                    entry.requests += 1;
                    entry.input += input;
                    entry.output += output;
                    if let Some(cached) = cached {
                        *entry.cached.get_or_insert(0) += cached;
                        entry.cached_input += input;
                    }
                    if let Some(cost) = cost {
                        *entry.cost.get_or_insert(0.0) += cost;
                    }
                }
                if payload["purpose"].as_str().is_none_or(|p| p == "turn") {
                    let reported = if self.backend.as_deref() == Some("acp") {
                        if let Some(window) = payload["context_window"].as_u64().filter(|&n| n > 0)
                        {
                            self.context_window = Some(window as usize);
                        }
                        payload["context_used"].as_u64()
                    } else {
                        payload["input_tokens"].as_u64().filter(|&n| n > 0)
                    };
                    if let Some(used) = reported {
                        self.context_tokens = used;
                    }
                }
            }
            "turn_started" => {
                let _ = self.trace_entry_mut(&event.turn);
                self.parked_until = None;
                self.park_schedule_id = None;
                if payload["kind"] != "message" {
                    self.plain_turns.insert(event.turn.clone());
                } else {
                    self.plain_turns.remove(&event.turn);
                }
                if self.turn_id.as_deref().is_none_or(|cur| cur == event.turn) {
                    self.woke = payload["from"].as_str().map(|id| {
                        payload["from_name"]
                            .as_str()
                            .filter(|name| !name.is_empty())
                            .unwrap_or(id)
                            .to_owned()
                    });
                }
                if let Some((used, _)) = &mut self.auto
                    && !event.turn.starts_with("compact-")
                {
                    *used += 1;
                }
            }
            "turn_finished" => {
                self.message_turns.insert(event.seq, event.turn.clone());
                if let Some(entry) = self.trace_entry_mut(&event.turn) {
                    entry.status = "完成";
                }
                let before = self.cells.len();
                let same_stream = self.turn_id.as_deref().is_none_or(|cur| cur == event.turn);
                if same_stream {
                    self.woke = None;
                }
                self.unseen = Some(Unseen::Done);
                let text = payload["text"].as_str().unwrap_or_default();
                if self.plain_turns.remove(&event.turn) {
                    if same_stream {
                        self.flush_stream();
                    } else if let Some(stream) = self.deferred_streams.remove(&event.turn) {
                        self.flush_one_stream(stream, Some(&event.turn));
                    }
                    if !text.is_empty() {
                        // The `result` frame of the terminal that ran the turn
                        // repeats the report, and a terminal that follows the
                        // turn gets it from here.
                        self.notice(text);
                        if same_stream {
                            self.plain_result = false;
                        }
                    }
                } else if !text.is_empty() {
                    let digest = Self::answer_digest(text);
                    if payload["acp"] != true && self.turn_answers.get(&event.turn) != Some(&digest)
                    {
                        self.assistant_message(&event.turn, text, "");
                        self.record_turn_answer_digest(event.turn.clone(), digest);
                    } else if same_stream {
                        self.discard_stream();
                    }
                    self.deferred_streams.remove(&event.turn);
                } else if !self.turn_answers.contains_key(&event.turn) {
                    if same_stream {
                        self.flush_stream();
                    } else if let Some(stream) = self.deferred_streams.remove(&event.turn) {
                        self.flush_one_stream(stream, Some(&event.turn));
                    }
                } else {
                    self.deferred_streams.remove(&event.turn);
                }
                if self.cells.len() > before {
                    let idx = self
                        .cells
                        .iter()
                        .enumerate()
                        .skip(before)
                        .rev()
                        .find_map(|(i, c)| matches!(c, Cell::Assistant { .. }).then_some(i))
                        .unwrap_or(self.cells.len() - 1);
                    self.cell_seqs[idx] = Some(event.seq);
                } else if let Some(idx) = self
                    .cells
                    .iter()
                    .enumerate()
                    .rev()
                    .take_while(|(_, c)| !matches!(c, Cell::User { .. }))
                    .find_map(|(i, c)| matches!(c, Cell::Assistant { .. }).then_some(i))
                    && self.cell_seqs[idx]
                        .is_none_or(|seq| self.message_turns.get(&seq) == Some(&event.turn))
                {
                    self.cell_seqs[idx] = Some(event.seq);
                }
                if same_stream {
                    self.end = None;
                }
            }
            "agent_report" => {
                let text = ["summary", "validation", "blockers"]
                    .into_iter()
                    .filter_map(|key| payload[key].as_str().filter(|s| !s.is_empty()))
                    .collect::<Vec<_>>()
                    .join("\n");
                if !text.is_empty() {
                    self.push_seq(event.seq, Cell::Notice(text));
                }
            }
            "turn_cancelled" => {
                if let Some(entry) = self.trace_entry_mut(&event.turn) {
                    entry.status = "已取消";
                }
                let same_stream = self.turn_id.as_deref().is_none_or(|cur| cur == event.turn);
                self.plain_turns.remove(&event.turn);
                if let Some(stream) = self.deferred_streams.remove(&event.turn) {
                    self.flush_one_stream(stream, Some(&event.turn));
                }
                if same_stream {
                    self.woke = None;
                    self.flush_stream();
                    self.running.clear();
                    self.end = Some(End::Cancelled);
                }
                self.notice("回合已取消");
            }
            "turn_failed" => {
                if let Some(entry) = self.trace_entry_mut(&event.turn) {
                    entry.status = "失败";
                }
                let same_stream = self.turn_id.as_deref().is_none_or(|cur| cur == event.turn);
                self.plain_turns.remove(&event.turn);
                self.unseen = Some(Unseen::Failed);
                if let Some(stream) = self.deferred_streams.remove(&event.turn) {
                    self.flush_one_stream(stream, Some(&event.turn));
                }
                if same_stream {
                    self.woke = None;
                    self.flush_stream();
                    self.running.clear();
                    self.end = Some(End::Failed);
                }
                let reason = payload["reason"].as_str().unwrap_or("turn failed");
                let text = if payload["can_continue"] == true {
                    "服务重启打断了请求，输入 /continue 核对进度并继续".to_owned()
                } else if reason == "output_limit" {
                    "模型输出达到上限".to_owned()
                } else {
                    reason.to_owned()
                };
                self.push_seq(event.seq, Cell::Error(text));
            }
            "compact_started" => self.hint = Some("正在压缩上下文".into()),
            "compact_failed" | "compact_skipped" => {
                self.hint = None;
                self.push(Cell::Compaction(
                    if event.kind == "compact_failed" {
                        "压缩失败"
                    } else {
                        "压缩未缩短上下文"
                    }
                    .into(),
                ));
            }
            "context_compact" => {
                self.hint = None;
                use crate::rpc::format::compact;
                let reason = payload["reason"].as_str();
                let mut message = match (
                    payload["emergency"] == true,
                    reason,
                    payload["auto"] == true,
                ) {
                    (true, _, _) => "自动压缩 · 上下文溢出（应急）".to_owned(),
                    (false, Some("context_overflow"), _) => "自动压缩 · 上下文溢出".to_owned(),
                    (false, Some("threshold"), _) => "自动压缩 · 达到阈值".to_owned(),
                    (false, Some("model_request"), _) => "模型请求压缩".to_owned(),
                    (false, Some("manual"), _) => "手动压缩".to_owned(),
                    (false, _, true) => "上下文已自动压缩".to_owned(),
                    (false, _, false) => "上下文已压缩".to_owned(),
                };
                if let Some(after) = payload["estimated_after"].as_u64() {
                    self.context_tokens = after;
                    if let Some(before) = payload["estimated_before"].as_u64() {
                        message.push_str(&format!(
                            " · {} → {} tokens",
                            compact(before),
                            compact(after)
                        ));
                    }
                }
                self.push(Cell::Compaction(message));
            }
            "context_fold" if payload["auto"] == true => {
                self.notice("上下文过长，已自动折叠工具输出")
            }
            "quota_parked" => {
                let resume_at = payload["resume_at"].as_i64();
                self.parked_until = resume_at;
                self.park_schedule_id = payload["schedule_id"].as_str().map(str::to_owned);
                let reason = payload["reason"].as_str().unwrap_or("rate limit");
                let at = resume_at
                    .map(crate::schedule::format_local)
                    .unwrap_or_else(|| "冷却结束".into());
                self.notice(format!(
                    "模型限流冷却中 · {reason} · 将于 {at} 自动恢复（发送消息或 /schedule 可取消）"
                ));
            }
            "model_retry" => {
                if let Some(stream) = self.deferred_streams.remove(&event.turn) {
                    self.discard_one_stream(stream);
                }
                if self.turn_id.as_deref().is_none_or(|cur| cur == event.turn) {
                    self.discard_stream();
                }
                let error = payload["error"].as_str().unwrap_or_default();
                if let Some(failover) = payload["failover"].as_str().filter(|s| !s.is_empty()) {
                    self.notice(format!("模型请求失败 · {error} · {failover}"));
                } else {
                    let seconds = payload["delay_ms"].as_u64().unwrap_or_default() as f64 / 1000.0;
                    let attempt = payload["attempt"].as_u64().unwrap_or_default();
                    let max = payload["max_attempts"].as_u64().unwrap_or_default();
                    let http1 = if payload["http1"] == true {
                        " · 降级 HTTP/1.1"
                    } else {
                        ""
                    };
                    if max > 0 {
                        self.notice(format!(
                            "模型请求失败 · {error} · {seconds:.1} 秒后第 {attempt}/{max} 次重试{http1}"
                        ));
                    } else {
                        self.notice(format!(
                            "模型请求失败 · {error} · {seconds:.1} 秒后第 {attempt} 次重试{http1}"
                        ));
                    }
                }
            }
            "workspace_snapshot_unavailable" => {
                let error = payload["error"].as_str().unwrap_or_default();
                self.notice(format!("工作区快照不可用 · {error}"));
            }
            "todo_updated" => {
                self.todo = serde_json::from_value(payload["items"].clone()).unwrap_or_default();
                for popup in &mut self.popups {
                    if let Popup::Todo(todo) = popup
                        && todo.editing.is_none()
                    {
                        todo.items = self.todo.clone();
                        todo.selected = todo.selected.min(todo.items.len().saturating_sub(1));
                    }
                }
            }
            "auto_started" => {
                let used = payload["base_turns"].as_u64().unwrap_or(0) as u32;
                let max = payload["budget"]["turns"].as_u64().map(|n| n as u32);
                self.auto = Some((used, max));
            }
            "auto_stopped" => {
                self.auto = None;
                if !self.replay {
                    let reason = payload["reason"].as_str().unwrap_or("stopped");
                    self.notice(format!("自主模式已停止 · {reason}"));
                }
            }
            "goal_blocked" => {
                let reason = payload["reason"].as_str().unwrap_or("blocked").to_owned();
                let category = payload["category"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let label = match &category {
                    Some(cat) => format!("目标受阻 [{cat}] · {reason}"),
                    None => format!("目标受阻 · {reason}"),
                };
                self.blocked = Some(crate::rpc::types::GoalBlockInfo { reason, category });
                if !self.replay {
                    self.notice(label);
                }
            }
            "goal_set" | "goal_done" | "goal_cleared" => {
                self.blocked = None;
            }
            "acp_commands_updated" if !self.replay => {
                self.update_acp_commands(&payload["commands"]);
            }
            "acp_config_updated" if !self.replay => {
                self.update_acp_models(&payload["options"]);
            }
            "mode_changed" => {
                self.mode = serde_json::from_value(payload["mode"].clone()).unwrap_or(Mode::Build);
            }
            "sandbox_changed" => {
                self.permissions = serde_json::from_value(payload.clone()).ok();
            }
            // What a hook said where no model reads it.
            "hook_output" => {
                let text = payload["text"].as_str().unwrap_or_default();
                self.notice(text);
            }
            "decision_opened" => {
                let question = Question::opened(payload);
                self.questions.push(question.clone());
                if !self.replay {
                    self.ask(question);
                }
            }
            "decision_resolved" => self.resolved(payload),
            "process_started" => {
                let id = payload["id"].as_str().unwrap_or_default().to_owned();
                if !id.is_empty() && !self.jobs.iter().any(|job| job.id == id) {
                    self.jobs.push(ProcessJob {
                        id,
                        command: payload["command"].as_str().unwrap_or_default().to_owned(),
                        started_at: payload["started_at"]
                            .as_i64()
                            .unwrap_or_else(crate::schedule::now_millis),
                        ended_at: None,
                        exit_code: None,
                        unknown: false,
                        exited: false,
                    });
                }
            }
            "process_exited" => {
                let id = payload["id"].as_str().unwrap_or_default();
                if let Some(job) = self.jobs.iter_mut().find(|job| job.id == id) {
                    job.exited = true;
                    job.exit_code = payload["exitCode"].as_i64();
                    job.ended_at = payload["ended_at"].as_i64();
                    job.unknown = payload["unknown"] == true;
                }
            }
            "ui_table" => {
                let columns = payload["columns"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|col| col.as_str().unwrap_or_default().to_owned())
                    .collect();
                let rows = payload["rows"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|row| {
                        row.as_array()
                            .into_iter()
                            .flatten()
                            .map(|val| match val {
                                Value::String(s) => s.clone(),
                                Value::Null => String::new(),
                                other => other.to_string(),
                            })
                            .collect()
                    })
                    .collect();
                let title = payload["title"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                self.push(Cell::Table {
                    title,
                    columns,
                    rows,
                });
            }
            "ui_panel" => {
                let id = payload["id"].as_str().unwrap_or_default().to_owned();
                let revision = payload["revision"].as_u64().unwrap_or(1);
                let title = payload["title"].as_str().unwrap_or_default().to_owned();
                let body = payload["body"].as_str().unwrap_or_default().to_owned();
                let actions = payload["actions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|action| {
                        action["label"]
                            .as_str()
                            .or(action["name"].as_str())
                            .unwrap_or_default()
                            .to_owned()
                    })
                    .filter(|label| !label.is_empty())
                    .collect();
                let existing = self
                    .cells
                    .iter()
                    .enumerate()
                    .find_map(|(index, cell)| match cell {
                        Cell::Panel {
                            id: key, revision, ..
                        } if *key == id => Some((index, *revision)),
                        _ => None,
                    });
                let panel = Cell::Panel {
                    id,
                    revision,
                    title,
                    body,
                    actions,
                };
                if let Some((index, previous)) = existing {
                    if revision > previous {
                        self.cells[index] = panel;
                        self.rendered.invalidate_cell(index);
                        self.cells_rev = self.cells_rev.wrapping_add(1);
                        // Inline scrollback is immutable. Print just the latest revision next frame.
                        if index < self.printed && !self.panel_updates.contains(&index) {
                            self.panel_updates.push(index);
                        }
                    }
                } else {
                    self.push(panel);
                }
            }
            "web_search_started" => {
                let call_id = payload["call_id"].as_str().unwrap_or_default().to_owned();
                if !call_id.is_empty() && !self.web_searches.contains_key(&call_id) {
                    let event = crate::web_search::WebSearchEvent {
                        session_id: payload["session_id"].as_str().map(str::to_owned),
                        turn_id: payload["turn_id"].as_str().map(str::to_owned),
                        call_id: call_id.clone(),
                        backend: "searching".into(),
                        query: payload["query"].as_str().unwrap_or_default().to_owned(),
                        provider_executed: payload["provider_executed"] == true,
                        results: Vec::new(),
                        citations: Vec::new(),
                        error: None,
                    };
                    let idx = self.cells.len();
                    self.push(Cell::WebSearch(event));
                    self.web_searches.insert(call_id, idx);
                }
            }
            "web_search_call"
            | "web_search_result"
            | "web_search_finished"
            | "web_search_failed" => {
                if let Ok(event) =
                    serde_json::from_value::<crate::web_search::WebSearchEvent>(payload.clone())
                {
                    self.apply_web_search(event);
                }
            }
            _ => {}
        }
        true
    }

    /// Put a question to the user without stealing focus from an active question.
    pub fn ask(&mut self, question: Question) {
        let shown = self
            .popups
            .iter()
            .any(|popup| matches!(popup, Popup::Confirm(_) | Popup::Ask(_)));
        if shown {
            return;
        }
        self.popups.push(if question.kind == ConfirmKind::Question {
            Popup::Ask(Ask::new(question))
        } else {
            Popup::Confirm(Confirm {
                question,
                scroll: 0,
            })
        });
    }

    /// Claim a decision before its answer leaves this terminal; a second
    /// submit for the same id is ignored until the outcome is known.
    pub fn claim_decision(&mut self, decision: &str) -> bool {
        self.decisions_submitted.insert(decision.to_owned())
    }

    /// Allow retrying a decision after the answer failed or was unconfirmed.
    pub fn release_decision(&mut self, decision: &str) {
        self.decisions_submitted.remove(decision);
    }

    /// Whether this tab still holds a pending question or popup for `decision`.
    pub fn decision_pending(&self, decision: &str) -> bool {
        self.questions.iter().any(|q| q.id == decision)
            || self.popups.iter().any(|popup| match popup {
                Popup::Confirm(confirm) => confirm.question.id == decision,
                Popup::Ask(ask) => ask.question.id == decision,
                _ => false,
            })
    }

    /// The latest committed turn a review note can attach to. A running turn
    /// has no complete diff snapshot yet, so it is skipped.
    pub fn latest_turn_id(&self) -> Option<String> {
        let running = self.turn_id.as_deref();
        self.traces
            .iter()
            .rev()
            .filter(|turn| turn.status != "进行中")
            .find(|turn| Some(turn.turn_id.as_str()) != running)
            .map(|turn| turn.turn_id.clone())
    }

    /// The question has an answer, from this terminal or from another.
    pub fn resolved(&mut self, payload: &Value) {
        let id = payload["decision_id"].as_str().unwrap_or_default();
        self.decisions_submitted.remove(id);
        self.questions.retain(|question| question.id != id);
        let before = self.popups.len();
        self.popups.retain(|popup| match popup {
            Popup::Confirm(Confirm { question, .. }) | Popup::Ask(Ask { question, .. }) => {
                question.id != id
            }
            _ => true,
        });
        if self.popups.len() != before {
            let accepted = payload["accepted"] == true;
            self.hint = Some(match (payload["origin"]["channel"].as_str(), accepted) {
                // The daemon answers by itself when nobody does in time.
                (Some("timeout"), true) => "超时，已自动接受".to_owned(),
                (Some("timeout"), false) => "超时，已自动拒绝".to_owned(),
                (_, true) => "已由别处接受".to_owned(),
                (_, false) => "已由别处拒绝".to_owned(),
            });
        }
        self.ask_next();
    }

    /// The daemon no longer knows the question, so nothing will resolve it.
    pub fn moot(&mut self, decision: &str) {
        self.decisions_submitted.remove(decision);
        self.questions.retain(|question| question.id != decision);
        let before = self.popups.len();
        self.popups.retain(|popup| match popup {
            Popup::Confirm(Confirm { question, .. }) | Popup::Ask(Ask { question, .. }) => {
                question.id != decision
            }
            _ => true,
        });
        if self.popups.len() != before {
            self.hint = Some("问题已失效".to_owned());
        }
        self.ask_next();
    }

    /// With no question on screen, put the oldest one that is still open.
    /// Several can be open at once, and a tab that loads the history shows
    /// only one of them.
    fn ask_next(&mut self) {
        let shown = self
            .popups
            .iter()
            .any(|popup| matches!(popup, Popup::Confirm(_) | Popup::Ask(_)));
        if !self.replay
            && !shown
            && let Some(question) = self.questions.first().cloned()
        {
            self.ask(question);
        }
    }

    /// A lifecycle event of this tab's session as it happens. A turn that
    /// started elsewhere is followed from here. The events before it come
    /// from the subscription, so it does not move `last_seq` past them.
    pub fn watch(&mut self, event: Event) -> Vec<Effect> {
        let kind = event.kind.clone();
        let turn = event.turn.clone();
        let terminal = matches!(
            kind.as_str(),
            "turn_finished" | "turn_failed" | "turn_cancelled"
        );
        if terminal && event.seq > self.last_seq + 1 {
            self.ended_turns.insert(turn.clone());
            self.unseen = Some(if kind == "turn_failed" {
                Unseen::Failed
            } else {
                Unseen::Done
            });
            if self.busy && self.turn_id.as_deref().is_none_or(|id| id == turn) {
                if kind == "turn_finished"
                    && self
                        .stream
                        .cells_start
                        .is_none_or(|start| start >= self.printed)
                {
                    self.discard_stream();
                } else {
                    let stream = std::mem::take(&mut self.stream);
                    if !stream.text.is_empty() || !stream.reasoning.is_empty() || stream.reasoned {
                        self.deferred_streams.insert(turn.clone(), stream);
                    }
                }
                self.end_state();
            }
            return Vec::new();
        }
        let last_seq = self.last_seq;
        let fresh = self.apply(event);
        self.last_seq = last_seq;
        if terminal && self.busy && self.turn_id.as_deref().is_none_or(|id| id == turn) {
            self.ended(None);
        }
        match &self.session {
            Some(session) if fresh && kind == "turn_started" && !self.busy => {
                let session = session.clone();
                self.begin(Some(turn));
                vec![Effect::Attach {
                    session,
                    after: self.last_seq,
                    snapshot_only: false,
                }]
            }
            _ => Vec::new(),
        }
    }

    /// A confirmation or quota-park countdown shows the time left.
    pub fn counting_down(&self) -> bool {
        if self
            .parked_until
            .is_some_and(|until| until > crate::schedule::now_millis())
        {
            return true;
        }
        match self.popups.last() {
            Some(Popup::Confirm(Confirm { question, .. }) | Popup::Ask(Ask { question, .. })) => {
                question.deadline.is_some()
            }
            _ => false,
        }
    }

    /// Keep the pending messages in step with the daemon's inbox events.
    fn track_inbox(&mut self, event: &Event) {
        let payload = &event.payload;
        match event.kind.as_str() {
            "inbox_pause" => self.queue_paused = payload["paused"] == true,
            "inbox_order" => {
                for item in &mut self.inbox {
                    if let Some(rank) = payload[item.seq.to_string()].as_i64() {
                        item.order_seq = rank;
                    }
                }
                self.inbox.sort_by_key(|m| (m.order_seq, m.seq));
                self.sync_inbox_popup();
            }
            "inbox_queued" | "inbox_steered" | "inbox_redirected" => {
                let kind = match event.kind.as_str() {
                    "inbox_queued" => InboxKind::Queue,
                    "inbox_steered" => InboxKind::Steer,
                    _ => InboxKind::Redirect,
                };
                if kind == InboxKind::Redirect {
                    self.pause_queue();
                }
                self.inbox.push(InboxItem {
                    seq: event.seq,
                    can_route: praxis_protocol::values::can_route_agent_message(payload),
                    injected: payload["how"] == "inject",
                    order_seq: payload["order_seq"].as_i64().unwrap_or(event.seq),
                    kind,
                    text: payload["text"].as_str().unwrap_or_default().to_owned(),
                    images: serde_json::from_value(payload["images"].clone()).unwrap_or_default(),
                    origin: sender_label(payload).or_else(|| origin(payload)),
                    from: payload["from"].as_str().map(str::to_owned),
                    turn: payload["target_turn"].as_str().map(str::to_owned),
                    delivered: false,
                    paused: payload["paused"].as_bool().unwrap_or(false)
                        || (payload["from"].is_string()
                            && payload["target_turn"].as_str() == Some("inbox")),
                });
                self.inbox.sort_by_key(|item| (item.order_seq, item.seq));
                self.sync_inbox_popup();
            }
            "inbox_dismissed" => {
                let Some(seq) = payload["source_seq"].as_i64() else {
                    return;
                };
                self.inbox.retain(|item| item.seq != seq);
                self.resolve_lost_queue_edit(seq);
                self.sync_inbox_popup();
            }
            "user_message" => {
                let Some(source) = payload["source_seq"].as_i64() else {
                    return;
                };
                if let Some(item) = self.inbox.iter_mut().find(|item| item.seq == source) {
                    item.delivered = item.kind == InboxKind::Steer;
                }
                self.inbox
                    .retain(|item| item.seq != source || item.kind == InboxKind::Steer);
                self.resolve_lost_queue_edit(source);
                self.sync_inbox_popup();
            }
            "turn_finished" | "turn_cancelled" | "turn_failed" => {
                if event.kind != "turn_finished" {
                    self.pause_queue();
                }
                if event.kind == "turn_cancelled" {
                    for item in &mut self.inbox {
                        if item.from.is_some() && !item.delivered {
                            item.paused = true;
                        }
                    }
                }
                self.inbox
                    .retain(|item| !(item.delivered && item.turn.as_deref() == Some(&event.turn)));
                self.ended_turns.insert(event.turn.clone());
                self.sync_inbox_popup();
            }
            _ => {}
        }
    }

    fn resolve_lost_queue_edit(&mut self, seq: i64) {
        if self.queue_edit.as_ref().is_some_and(|edit| edit.seq == seq) {
            let edit = self.queue_edit.take().unwrap();
            let unchanged = self.editor.expanded() == edit.original
                && self.editor.attached() == edit.original_images;
            if unchanged {
                self.editor.restore_snapshot(edit.draft);
                self.hint = Some(format!("#{seq} 已开始交付"));
            } else {
                let text = self.editor.expanded();
                let images = self.editor.attached();
                self.editor.restore_snapshot(edit.draft);
                self.editor.prepend(&text, images);
                self.hint = Some(format!("#{seq} 已开始交付，当前修改与原草稿已合并保留"));
            }
        }
    }

    fn sync_inbox_popup(&mut self) {
        let items = self.pending_inbox();
        let len = items.len();
        let seqs: Vec<i64> = items.iter().map(|item| item.seq).collect();
        if let Some(index) = self
            .popups
            .iter()
            .position(|popup| matches!(popup, Popup::Inbox(_)))
        {
            if len == 0 {
                self.popups.remove(index);
            } else if let Some(Popup::Inbox(view)) = self.popups.get_mut(index) {
                if let Some(seq) = view.selected_seq
                    && let Some(pos) = seqs.iter().position(|&s| s == seq)
                {
                    view.selected = pos;
                } else {
                    view.selected = view.selected.min(len - 1);
                    view.selected_seq = seqs.get(view.selected).copied();
                }
            }
        }
    }

    pub fn pending_inbox(&self) -> Vec<&InboxItem> {
        let mut out = Vec::new();
        for item in &self.inbox {
            if !item.delivered && item.kind == InboxKind::Steer && !item.paused {
                out.push(item);
            }
        }
        for item in &self.inbox {
            if !item.delivered
                && matches!(item.kind, InboxKind::Queue | InboxKind::Redirect)
                && !item.paused
            {
                out.push(item);
            }
        }
        for item in &self.inbox {
            if !item.delivered && item.paused {
                out.push(item);
            }
        }
        out
    }

    pub fn editable_inbox(&self) -> Vec<&InboxItem> {
        self.pending_inbox()
            .into_iter()
            .filter(|item| item.is_editable())
            .collect()
    }

    pub fn queue_edit_position(&self) -> Option<(usize, usize)> {
        let edit = self.queue_edit.as_ref()?;
        let items = self.editable_inbox();
        let pos = items.iter().position(|item| item.seq == edit.seq)?;
        Some((pos + 1, items.len()))
    }

    pub fn open_inbox(&mut self) {
        let first_seq = self.pending_inbox().first().map(|item| item.seq);
        if first_seq.is_none() && self.session.is_none() {
            self.hint = Some("当前没有待交付消息".into());
            return;
        }
        if !matches!(self.popups.last(), Some(Popup::Inbox(_))) {
            self.popups.push(Popup::Inbox(InboxView {
                selected: 0,
                selected_seq: first_seq,
            }));
        }
    }

    /// Cancel, failure and redirect leave the queued messages with the daemon
    /// but it no longer starts them.
    fn pause_queue(&mut self) {
        for item in &mut self.inbox {
            item.paused |= item.kind == InboxKind::Queue;
        }
    }

    pub fn inbox_state(&self, item: &InboxItem) -> &'static str {
        match item.kind {
            InboxKind::Queue if item.injected && !item.paused => "待注入",
            InboxKind::Queue if self.queue_paused && !item.paused => "整队暂停",
            InboxKind::Queue if item.paused => "已暂停",
            InboxKind::Queue => "排队",
            InboxKind::Redirect if item.paused => "改向 保留",
            InboxKind::Redirect => "改向待交付",
            InboxKind::Steer if item.delivered => "补充 已进入",
            InboxKind::Steer
                if item.paused
                    || item
                        .turn
                        .as_ref()
                        .is_some_and(|turn| self.ended_turns.contains(turn)) =>
            {
                "补充 保留"
            }
            InboxKind::Steer => "补充 待交付",
        }
    }

    pub fn pending_count(&self) -> usize {
        self.inbox
            .iter()
            .filter(|item| !item.delivered && !item.paused)
            .count()
    }

    // ---- daemon -----------------------------------------------------------

    /// The first message of the terminal, once the daemon is there.
    pub fn send_initial(&mut self, link: &mut Link) -> Vec<Effect> {
        match self.initial.take() {
            Some(message) if self.initial_literal => {
                self.message(message).unwrap_or_else(|error| {
                    self.hint = Some(error);
                    Vec::new()
                })
            }
            Some(message) => {
                self.editor.insert(&message);
                self.submit(link)
            }
            None => Vec::new(),
        }
    }

    pub fn begin(&mut self, turn: Option<String>) {
        if !self.busy {
            self.turn_started = Some(Instant::now());
        }
        if turn.is_some() && turn != self.turn_id {
            self.activity = Default::default();
        }
        if turn.is_some() {
            self.submitting = false;
        }
        self.busy = true;
        self.end = None;
        self.turn_id = turn.or(self.turn_id.take());
    }

    pub fn select_model(&mut self, model: Option<String>, effort: Option<String>) {
        if self.backend.as_deref() == Some("acp") {
            // ACP selections come from session/show and acp_config_updated.
            return;
        }
        if let Some(model) = model {
            self.model = Some(model);
        }
        if let Some(effort) = effort {
            self.effort = Some(effort);
        }
    }

    pub fn set_notice(&mut self, text: &str) {
        if self.plain_result && !text.is_empty() {
            self.notice(text);
        }
        self.plain_result = false;
    }

    /// Apply one event arriving from this tab's session subscription.
    /// Returns `(fresh, over)` where `over` is whether a turn ended.
    pub fn sub_event(&mut self, event: Event) -> (bool, bool) {
        let kind = event.kind.clone();
        let turn = event.turn.clone();
        let fresh = self.apply(event);
        let over = matches!(
            kind.as_str(),
            "turn_finished" | "turn_failed" | "turn_cancelled"
        );
        let ended = over && self.busy && self.turn_id.as_deref().is_none_or(|id| id == turn);
        match kind.as_str() {
            "turn_started" if fresh && !self.busy && !self.ended_turns.contains(&turn) => {
                self.begin(Some(turn));
            }
            "turn_finished" | "turn_failed" | "turn_cancelled" if ended => {
                self.ended(None);
            }
            _ => {}
        }
        (fresh, over)
    }

    fn end_state(&mut self) {
        self.activity = Default::default();
        self.running.clear();
        self.busy = false;
        self.submitting = false;
        self.accepted_turn = None;
        self.turn_id = None;
        self.turn_started = None;
        self.woke = None;
        self.plain_result = false;
        self.hint = None;
    }

    /// The worker that followed the daemon is done. A question the session
    /// still waits for stays on screen: it ends with its `decision_resolved`.
    pub fn ended(&mut self, error: Option<String>) {
        self.flush_stream();
        self.end_state();
        if let Some(error) = error {
            self.unseen = Some(Unseen::Failed);
            self.error(error);
            self.end = Some(End::Failed);
        }
    }

    pub fn reply(&mut self, reply: Reply, result: Result<Value, String>) -> Vec<Effect> {
        let frame = match result {
            Ok(frame) => frame,
            Err(error) => {
                match reply {
                    Reply::Queued { text, images, .. } => {
                        if let Some(edit) = self.queue_edit.as_mut() {
                            edit.draft.prepend(&text, images);
                        } else {
                            self.editor.prepend(&text, images);
                        }
                    }
                    Reply::Edited { seq, text, images } => {
                        if let Some(edit) = self.queue_edit.as_mut() {
                            edit.draft.prepend(&text, images);
                            self.hint =
                                Some(format!("#{seq} 保存失败，修改已存回原草稿 · {error}"));
                        } else {
                            self.editor.prepend(&text, images);
                            self.hint = Some(format!(
                                "#{seq} 保存失败（可能已开始交付），修改已保留在草稿 · {error}"
                            ));
                        }
                        return Vec::new();
                    }
                    Reply::Steered {
                        restore: Some((text, images)),
                        ..
                    }
                    | Reply::Redirected {
                        restore: Some((text, images)),
                        ..
                    } => {
                        if let Some(edit) = self.queue_edit.as_mut() {
                            edit.draft.prepend(&text, images);
                        } else {
                            self.editor.prepend(&text, images);
                        }
                    }
                    _ => {}
                }
                self.hint = Some(error);
                return Vec::new();
            }
        };
        let seq = frame["seq"].as_i64().unwrap_or_default();
        match reply {
            Reply::Queued { replaces, .. } => {
                if let Some(replaces) = replaces {
                    self.inbox.retain(|item| item.seq != replaces);
                }
                if let Some(turn_id) = frame["turn_id"].as_str()
                    && !self.ended_turns.contains(turn_id)
                    && self.turn_id.as_deref().is_none_or(|cur| cur == turn_id)
                {
                    // The session was idle: the daemon started the turn at once.
                    if self.turn_id.is_none() {
                        self.accepted_turn = Some(turn_id.to_owned());
                    }
                    self.begin(Some(turn_id.to_owned()));
                    if let Some(session) = self.session.clone() {
                        return vec![Effect::Attach {
                            session,
                            after: self.last_seq,
                            snapshot_only: false,
                        }];
                    }
                }
                self.hint = Some(if self.queue_only() && self.busy {
                    format!("已排队 · #{seq} · ACP 不插入当前回合")
                } else {
                    format!("已排队 · #{seq}")
                });
            }
            Reply::Steered { replaces, .. } => {
                if let Some(replaces) = replaces {
                    self.inbox.retain(|item| item.seq != replaces);
                }
                self.hint = Some(if frame["retained"] == true {
                    format!("#{seq} 未能进入当前回合，已保留 · /requeue {seq} 重新排队")
                } else {
                    format!("补充 #{seq} 已发送")
                });
            }
            Reply::Redirected { replaces, .. } => {
                if let Some(replaces) = replaces {
                    self.inbox.retain(|item| item.seq != replaces);
                }
                self.hint = Some(format!("正在改向 · #{seq}"));
            }
            Reply::Edited { seq: old_seq, .. } => {
                self.inbox.retain(|item| item.seq != old_seq);
                self.sync_inbox_popup();
                self.hint = Some(if frame["retained"] == true {
                    format!("#{seq} 未能进入当前回合，已保留 · /requeue {seq} 重新排队")
                } else {
                    format!("已更新 #{old_seq} → #{seq}")
                });
            }
            Reply::Control | Reply::Told => {}
        }
        Vec::new()
    }

    /// The daemon answered a withdrawn queued message; put its text and images
    /// back in front of the draft when `restore` is true.
    pub fn dismissed(
        &mut self,
        seq: i64,
        text: String,
        restore: bool,
        result: Result<Vec<ImageInput>, String>,
    ) {
        match result {
            Ok(images) => {
                self.inbox.retain(|item| item.seq != seq);
                self.resolve_lost_queue_edit(seq);
                self.sync_inbox_popup();
                if restore {
                    let images = images.into_iter().map(EditorImage::Inline).collect();
                    if let Some(edit) = self.queue_edit.as_mut() {
                        edit.draft.prepend(&text, images);
                        self.hint = Some(format!("#{seq} 已取回原草稿"));
                    } else {
                        self.editor.prepend(&text, images);
                        self.hint = Some(format!("#{seq} 已取回草稿"));
                    }
                } else {
                    self.hint = Some(format!("已删除 #{seq}"));
                }
            }
            Err(error) if error.contains("already delivered") => {
                self.hint = Some(format!("#{seq} 已交付 · 模型已收到"));
            }
            Err(error) => self.hint = Some(error),
        }
    }

    // ---- input ------------------------------------------------------------

    pub fn paste(&mut self, text: &str) {
        match self.popups.last_mut() {
            None => self.editor.paste(text),
            Some(Popup::Form(form)) => form.paste(text),
            Some(Popup::Permissions(edit)) => edit.paste(text),
            Some(Popup::Ask(ask)) => ask.paste(text),
            Some(Popup::Todo(todo)) => {
                if let Some((_, field)) = &mut todo.editing {
                    field.push_str(text.trim());
                }
            }
            Some(Popup::Picker(p))
                if !matches!(p.kind, PickerKind::Schedules | PickerKind::ScheduleSend) =>
            {
                p.filter.push_str(&text.replace(['\r', '\n'], ""));
                p.selected = 0;
            }
            Some(Popup::Btw(btw)) => btw.editor.paste(text),
            Some(_) => {}
        }
    }

    pub fn mouse(&mut self, mouse: MouseEvent) {
        let rows = match mouse.kind {
            MouseEventKind::ScrollUp => -3,
            MouseEventKind::ScrollDown => 3,
            _ => return,
        };
        let inbox_seqs: Vec<i64> = self.pending_inbox().iter().map(|item| item.seq).collect();
        let inbox_max = inbox_seqs.len().saturating_sub(1);
        match self.popups.last_mut() {
            Some(Popup::Pager(pager)) if rows < 0 => pager.up(3),
            Some(Popup::Pager(pager)) => pager.down(3),
            Some(Popup::Picker(picker)) if picker.preview.focused => picker.preview.scroll_by(rows),
            Some(Popup::Picker(picker)) => picker.step(rows > 0),
            Some(Popup::Confirm(confirm)) => {
                confirm.scroll = confirm.scroll.saturating_add_signed(rows);
            }
            Some(Popup::Ask(ask)) => ask.scroll(rows),
            Some(Popup::Jobs(jobs)) => jobs.scroll(rows),
            Some(Popup::Inbox(view)) => {
                if rows < 0 {
                    view.selected = view.selected.saturating_sub(1);
                } else {
                    view.selected = (view.selected + 1).min(inbox_max);
                }
                view.selected_seq = inbox_seqs.get(view.selected).copied();
            }
            Some(Popup::Btw(btw)) => btw.scroll_by(rows),
            Some(Popup::Form(_)) | Some(Popup::Todo(_)) | Some(Popup::Permissions(_)) | None => {}
        }
    }

    /// A click on option `index` of the question on screen.
    pub fn click(&mut self, index: usize) -> Vec<Effect> {
        match self.popups.last_mut() {
            Some(Popup::Ask(ask)) => {
                let answered = ask.click(index);
                self.answered(answered)
            }
            _ => Vec::new(),
        }
    }

    /// The questions on screen are answered, or declined with `None`.
    fn answered(&mut self, answered: Answered) -> Vec<Effect> {
        let Some(answers) = answered else {
            return Vec::new();
        };
        let Some(Popup::Ask(ask)) = self.popups.pop() else {
            unreachable!()
        };
        let decision = ask.question.id;
        if !self.claim_decision(&decision) {
            self.hint = Some("已提交，等待主机确认".into());
            return Vec::new();
        }
        self.hint = Some(if answers.is_some() {
            "已回答".into()
        } else {
            "已拒绝回答".into()
        });
        vec![Effect::Answer {
            session: self.session.clone().unwrap_or_default(),
            decision,
            accepted: answers.is_some(),
            remember: false,
            answers,
        }]
    }

    fn skill_token_at_cursor(&self) -> Option<(usize, String)> {
        let (row, col) = self.editor.cursor();
        let lines = self.editor.lines();
        let line = lines.get(row)?;
        if row == 0 && line.starts_with('/') {
            return None;
        }
        let is_token_char = |ch: char| {
            !ch.is_whitespace()
                && !matches!(
                    ch,
                    ',' | ';'
                        | ':'
                        | '!'
                        | '?'
                        | '('
                        | ')'
                        | '['
                        | ']'
                        | '{'
                        | '}'
                        | '<'
                        | '>'
                        | '"'
                        | '\''
                        | '`'
                        | '$'
                        | '，'
                        | '。'
                        | '；'
                        | '：'
                        | '！'
                        | '？'
                        | '（'
                        | '）'
                        | '、'
                )
        };
        let chars: Vec<char> = line.chars().take(col).collect();
        let mut start = chars.len();
        while start > 0 {
            let ch = chars[start - 1];
            if is_token_char(ch) {
                start -= 1;
            } else {
                break;
            }
        }
        if start == 0 || chars[start - 1] != '$' {
            return None;
        }
        let dollar = start - 1;
        if dollar > 0 && (is_token_char(chars[dollar - 1]) || chars[dollar - 1] == '$') {
            return None;
        }
        let prefix: String = chars[start..].iter().collect();
        Some((chars.len() - dollar, prefix))
    }

    fn skill_matches(&self, prefix: &str) -> Vec<(String, String)> {
        if self.skills.is_empty() {
            return Vec::new();
        }
        let needle = prefix.to_ascii_lowercase();
        let mut starts = Vec::new();
        let mut contains = Vec::new();
        for (name, desc) in &self.skills {
            let lower = name.to_ascii_lowercase();
            if lower.starts_with(&needle) {
                starts.push((format!("${name}"), desc.clone()));
            } else if lower.contains(&needle) || desc.to_ascii_lowercase().contains(&needle) {
                contains.push((format!("${name}"), desc.clone()));
            }
        }
        starts.extend(contains);
        starts
    }

    fn mention_token_at_cursor(&self) -> Option<(usize, String)> {
        let (row, col) = self.editor.cursor();
        let lines = self.editor.lines();
        let line = lines.get(row)?;
        if row == 0 && line.starts_with('/') {
            return None;
        }
        let chars: Vec<char> = line.chars().take(col).collect();
        let mut start = chars.len();
        while start > 0 && !chars[start - 1].is_whitespace() {
            start -= 1;
        }
        if chars.get(start) != Some(&'@') {
            return None;
        }
        let query: String = chars[start + 1..].iter().collect();
        Some((chars.len() - start, query))
    }

    fn mention_matches(&self, query: &str) -> Vec<(String, String)> {
        let (include_files, include_sessions, rest) = if let Some(q) = query.strip_prefix("file:") {
            (true, false, q)
        } else if let Some(q) = query.strip_prefix("f:") {
            (true, false, q)
        } else if let Some(q) = query.strip_prefix("session:") {
            (false, true, q)
        } else if let Some(q) = query.strip_prefix("s:") {
            (false, true, q)
        } else if let Some(q) = query.strip_prefix("会话:") {
            (false, true, q)
        } else {
            (true, true, query)
        };
        let rest = rest.trim();
        if rest.is_empty() {
            let mut out = Vec::new();
            if include_sessions {
                for (id, label, ws) in self
                    .mention_sessions
                    .iter()
                    .filter(|(id, ..)| self.session.as_deref() != Some(id.as_str()))
                    .take(6)
                {
                    out.push((format!("@session:{id}"), format!("会话 · {label} · {ws}")));
                }
            }
            if include_files {
                for path in self.workspace_files.iter().take(10) {
                    out.push((format!("@{path}"), "文件".to_owned()));
                }
            }
            return out;
        }
        let needle = rest.to_ascii_lowercase();
        let mut ranked: Vec<(u8, String, String)> = Vec::new();
        if include_sessions {
            for (id, label, ws) in &self.mention_sessions {
                if self.session.as_deref() == Some(id.as_str()) {
                    continue;
                }
                let tag = format!("session:{id}");
                let rank = [id.as_str(), tag.as_str(), label.as_str(), ws.as_str()]
                    .into_iter()
                    .filter_map(|cand| mention_rank(cand, &needle))
                    .min();
                if let Some(rank) = rank {
                    ranked.push((
                        rank,
                        format!("@session:{id}"),
                        format!("会话 · {label} · {ws}"),
                    ));
                }
            }
        }
        if include_files {
            for path in &self.workspace_files {
                if let Some(rank) = mention_rank(path, &needle) {
                    ranked.push((rank, format!("@{path}"), "文件".to_owned()));
                }
            }
        }
        ranked.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| a.1.len().cmp(&b.1.len()))
                .then_with(|| a.1.cmp(&b.1))
        });
        ranked.truncate(20);
        ranked
            .into_iter()
            .map(|(_, item, desc)| (item, desc))
            .collect()
    }

    pub fn update_acp_commands(&mut self, commands: &Value) {
        let mut seen = HashSet::new();
        self.acp_commands = commands
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|cmd| {
                let name = cmd["name"].as_str()?.trim_start_matches('/');
                if name.is_empty() || name.contains(char::is_whitespace) || !seen.insert(name) {
                    return None;
                }
                let mut key = format!("/{name}");
                if commands::is_known_command(&key) || key == "/acp" {
                    key = format!("/acp {key}");
                }
                let mut label =
                    format!("ACP · {}", cmd["description"].as_str().unwrap_or_default());
                if let Some(hint) = cmd["hint"].as_str() {
                    label.push_str(&format!(" · {hint}"));
                }
                Some((key, label))
            })
            .collect();
        self.menu_index = 0;
        if let Some(Popup::Picker(p)) = self.popups.last_mut()
            && p.kind == PickerKind::Palette
        {
            p.rows = commands::palette_rows(&self.acp_commands);
            p.selected = 0;
            p.cache = Default::default();
        }
    }

    pub fn update_acp_models(&mut self, options: &Value) {
        let options = options.as_array().map(Vec::as_slice).unwrap_or_default();
        let model = options
            .iter()
            .find(|o| o["category"] == "model")
            .or_else(|| {
                options.iter().find(|o| {
                    o["id"]
                        .as_str()
                        .is_some_and(|id| id.eq_ignore_ascii_case("model"))
                })
            });
        self.model = model
            .and_then(|o| o["current_value"].as_str())
            .filter(|id| !id.is_empty())
            .map(str::to_owned);
        self.acp_models = model
            .and_then(|o| o["options"].as_array())
            .into_iter()
            .flatten()
            .filter_map(|choice| {
                let id = choice["value"].as_str()?;
                let name = choice["name"].as_str().unwrap_or_default();
                Some(popup::model_row(
                    id,
                    &format!("{id} {name}"),
                    true,
                    self.model.as_deref() == Some(id),
                ))
            })
            .collect();
        if self.model_preview.is_some() {
            self.model_preview = Some(self.acp_models.clone());
        }
        if matches!(self.popups.last(), Some(Popup::Picker(p)) if p.kind == PickerKind::Models) {
            self.popups.pop();
            self.show_acp_models(false);
        }
    }

    pub fn show_acp_models(&mut self, preview: bool) {
        if preview {
            self.model_preview = Some(self.acp_models.clone());
        } else if self.acp_models.is_empty() {
            self.hint = Some("当前 ACP 会话未提供可选模型".into());
        } else {
            let selected = self
                .acp_models
                .iter()
                .position(|row| self.model.as_ref() == Some(&row.id))
                .unwrap_or(0);
            self.show_picker(
                PickerKind::Models,
                "ACP 模型",
                self.acp_models.clone(),
                selected,
            );
        }
    }

    pub fn model_query(&self) -> Option<&str> {
        if self.busy
            || self.queue_edit.is_some()
            || self.menu_off
            || self.editor.browsing_history()
            || !self.popups.is_empty()
        {
            return None;
        }
        self.editor.single_line()?.strip_prefix("/model ")
    }

    pub fn sync_model_preview(&mut self) -> bool {
        if self.model_query().is_none() {
            self.model_preview = None;
        } else if self.model_preview.is_none() {
            self.model_preview = Some(Vec::new());
            return true;
        }
        false
    }

    fn model_matches(&self) -> Vec<(&str, &str)> {
        let (Some(query), Some(rows)) = (self.model_query(), &self.model_preview) else {
            return Vec::new();
        };
        let mut ranked = super::list::rank(rows, query.trim(), |row| &row.search);
        if let Some(i) = ranked.iter().position(|&i| rows[i].id == query.trim()) {
            ranked[..=i].rotate_right(1);
        }
        ranked
            .into_iter()
            .map(|i| {
                let id = rows[i].id.as_str();
                (
                    id,
                    if self.model.as_deref() == Some(id) {
                        "  当前"
                    } else {
                        ""
                    },
                )
            })
            .collect()
    }

    fn command_matches(&self, input: &str) -> Vec<(&str, &str)> {
        let mut items: Vec<(&str, &str)> = commands::matches(input);
        if self.backend.as_deref() == Some("acp")
            && !input.contains(char::is_whitespace)
            && !commands::is_known_command(input)
        {
            if "/acp".starts_with(input) {
                items.push(("/acp", "直接发送外部命令 · /acp /命令 [参数]"));
            }
            items.extend(
                self.acp_commands
                    .iter()
                    .filter(|(name, _)| name.starts_with(input))
                    .map(|(name, label)| (name.as_str(), label.as_str())),
            );
            items.sort_by_key(|(name, _)| (*name != input, !name.starts_with(input)));
        }
        items
    }

    fn menu(&self) -> Vec<(String, String)> {
        if self.menu_off || self.editor.browsing_history() {
            return Vec::new();
        }
        if self.queue_edit.is_none()
            && let Some(input) = self.editor.single_line()
            && input.starts_with('/')
        {
            let models = self.model_matches();
            if !models.is_empty() {
                return models
                    .into_iter()
                    .map(|(id, label)| (id.to_owned(), label.to_owned()))
                    .collect();
            }
            let items = self.command_matches(input);
            let list: Vec<(&str, &str)> = if items.is_empty() {
                // Arguments are being typed: keep the command's help on screen.
                commands::active(input).into_iter().collect()
            } else {
                items
            };
            return list
                .into_iter()
                .map(|(name, desc)| {
                    let desc = if name == "/steer" && self.queue_only() {
                        "运行中转为排队 · 不插入当前回合"
                    } else {
                        desc
                    };
                    (name.to_owned(), desc.to_owned())
                })
                .collect();
        }
        if let Some((_, prefix)) = self.skill_token_at_cursor() {
            return self.skill_matches(&prefix);
        }
        if let Some((_, query)) = self.mention_token_at_cursor() {
            return self.mention_matches(&query);
        }
        Vec::new()
    }

    /// Whether the menu is completing a command name, `$skill`, or `@mention`,
    /// so the keys act on it rather than only showing the help of a command
    /// that already has arguments.
    pub fn menu_completing(&self) -> bool {
        if self.menu_off || self.editor.browsing_history() {
            return false;
        }
        if self.queue_edit.is_none()
            && self.editor.single_line().is_some_and(|input| {
                input.starts_with('/')
                    && (!self.command_matches(input).is_empty() || !self.model_matches().is_empty())
            })
        {
            return true;
        }
        if self
            .skill_token_at_cursor()
            .is_some_and(|(_, prefix)| !self.skill_matches(&prefix).is_empty())
        {
            return true;
        }
        self.mention_token_at_cursor()
            .is_some_and(|(_, query)| !self.mention_matches(&query).is_empty())
    }

    pub fn menu_items(&self) -> (Vec<(String, String)>, usize) {
        let items = self.menu();
        let index = self.menu_index.min(items.len().saturating_sub(1));
        (items, index)
    }

    pub fn key(&mut self, key: KeyEvent, link: &mut Link) -> Vec<Effect> {
        if key.kind == KeyEventKind::Release {
            return Vec::new();
        }
        self.hint = None;
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && key.code == KeyCode::Char('q') {
            return vec![Effect::Quit];
        }
        if ctrl
            && key.code == KeyCode::Char('d')
            && self.popups.is_empty()
            && self.editor.text().is_empty()
        {
            return vec![Effect::Quit];
        }
        if key.modifiers == (KeyModifiers::ALT | KeyModifiers::SHIFT)
            && matches!(key.code, KeyCode::Up | KeyCode::Down)
            && (self.popups.is_empty() || matches!(self.popups.last(), Some(Popup::Inbox(_))))
        {
            return self.move_queue(key.code == KeyCode::Up);
        }
        if !self.popups.is_empty() {
            return self.popup_key(key, link);
        }
        if key.code == KeyCode::Enter
            && key.kind == KeyEventKind::Repeat
            && self.palette_draft.is_some()
        {
            return Vec::new();
        }
        if key.code == KeyCode::Esc && self.queue_edit.is_none() && self.restore_palette_draft() {
            return Vec::new();
        }
        if let Some(effects) = self.menu_key(key, link) {
            return effects;
        }
        if key.modifiers == KeyModifiers::ALT {
            match key.code {
                KeyCode::Up => {
                    self.step_queue_edit(true);
                    return Vec::new();
                }
                KeyCode::Down => {
                    self.step_queue_edit(false);
                    return Vec::new();
                }
                _ => {}
            }
        }
        match key.code {
            KeyCode::Char('c') if ctrl => return self.ctrl_c(),
            KeyCode::Char('t') if ctrl => {
                self.popups.push(Popup::Pager(Pager::new(
                    "完整记录",
                    PagerSource::Transcript,
                )));
            }
            KeyCode::Char('p') if ctrl => {
                self.picking_bots = false;
                self.sessions_include_archived = false;
                return vec![Effect::Sessions];
            }
            KeyCode::Char('g') if ctrl => return vec![Effect::Board],
            #[cfg(not(unix))]
            KeyCode::Char('z') if ctrl => {
                self.toggle_latest_queue_edit();
                return Vec::new();
            }
            KeyCode::Char('v') if ctrl => return vec![Effect::PasteImage],
            KeyCode::Esc => return self.escape(),
            KeyCode::Enter if key.modifiers.is_empty() => return self.submit(link),
            KeyCode::Tab => return self.complete_path(),
            _ => {
                if self.editor.key(key) {
                    self.menu_off = false;
                }
            }
        }
        Vec::new()
    }

    /// Esc leaves one layer: the expanded editor, queue editing, and then the turn.
    fn escape(&mut self) -> Vec<Effect> {
        if !self.editor.shrink() && !self.cancel_queue_edit() && self.busy {
            return self.cancel();
        }
        Vec::new()
    }

    fn cancel(&mut self) -> Vec<Effect> {
        match self.session.clone().zip(self.turn_id.clone()) {
            Some((session, turn)) => {
                self.hint = Some("正在取消".into());
                vec![Effect::Cancel { session, turn }]
            }
            None => {
                self.hint = Some("等待回合编号".into());
                Vec::new()
            }
        }
    }

    fn ctrl_c(&mut self) -> Vec<Effect> {
        if self.busy {
            return self.cancel();
        }
        if !self.editor.is_blank() {
            self.editor.clear();
        } else if self
            .quit_armed
            .is_some_and(|at| at.elapsed() < Duration::from_secs(2))
        {
            return vec![Effect::Quit];
        } else {
            self.quit_armed = Some(Instant::now());
            self.hint = Some("再按一次 Ctrl+C 退出".into());
        }
        Vec::new()
    }

    fn menu_key(&mut self, key: KeyEvent, link: &mut Link) -> Option<Vec<Effect>> {
        // Only a command name or `$skill` being completed takes the keys; the help
        // shown while command arguments are typed leaves Tab and Enter to the draft.
        // Esc closes that help instead of cancelling the turn.
        if key.code == KeyCode::Esc
            && key.modifiers.is_empty()
            && !self.menu().is_empty()
            && !self.menu_completing()
        {
            self.menu_off = true;
            return Some(Vec::new());
        }
        if !key.modifiers.is_empty() || self.menu_off || self.editor.browsing_history() {
            return None;
        }
        if self.queue_edit.is_none()
            && let Some(input) = self.editor.single_line()
            && input.starts_with('/')
        {
            let models = self.model_matches();
            let preview = !models.is_empty();
            let items = if preview {
                models
            } else {
                self.command_matches(input)
            };
            if items.is_empty() {
                return None;
            }
            let index = self.menu_index.min(items.len() - 1);
            match key.code {
                KeyCode::Up => {
                    self.menu_index = index.checked_sub(1).unwrap_or(items.len() - 1);
                }
                KeyCode::Down => self.menu_index = (index + 1) % items.len(),
                KeyCode::Esc => self.menu_off = true,
                KeyCode::Tab | KeyCode::Enter
                    if key.code == KeyCode::Tab || key.modifiers.is_empty() =>
                {
                    if preview {
                        self.editor.set(&format!("/model {}", items[index].0));
                        self.menu_index = 0;
                        return Some(if key.code == KeyCode::Enter {
                            self.submit(link)
                        } else {
                            Vec::new()
                        });
                    }
                    let name = items[index].0.to_owned();
                    self.menu_index = 0;
                    if commands::takes_argument(&name) || name == "/acp" {
                        self.editor.set(&format!("{name} "));
                        self.menu_off = true;
                    } else {
                        self.editor.set(&name);
                        self.menu_off = true;
                        if key.code == KeyCode::Enter {
                            return Some(self.submit(link));
                        }
                    }
                }
                _ => {
                    self.menu_index = 0;
                    return None;
                }
            }
            return Some(Vec::new());
        }
        if let Some((back, prefix)) = self.skill_token_at_cursor() {
            let items = self.skill_matches(&prefix);
            let token = format!("${prefix}");
            return self.complete_menu_token(key, back, &token, &items);
        }
        if let Some((back, query)) = self.mention_token_at_cursor() {
            let items = self.mention_matches(&query);
            let token = format!("@{query}");
            return self.complete_menu_token(key, back, &token, &items);
        }
        None
    }

    fn complete_menu_token(
        &mut self,
        key: KeyEvent,
        back: usize,
        token: &str,
        items: &[(String, String)],
    ) -> Option<Vec<Effect>> {
        if items.is_empty() {
            return None;
        }
        let index = self.menu_index.min(items.len() - 1);
        match key.code {
            KeyCode::Up => {
                self.menu_index = index.checked_sub(1).unwrap_or(items.len() - 1);
            }
            KeyCode::Down => self.menu_index = (index + 1) % items.len(),
            KeyCode::Esc => self.menu_off = true,
            KeyCode::Tab | KeyCode::Enter
                if key.code == KeyCode::Tab || key.modifiers.is_empty() =>
            {
                let picked = &items[index].0;
                if key.code == KeyCode::Enter && token == picked {
                    self.menu_index = 0;
                    return None;
                }
                self.menu_index = 0;
                self.editor
                    .replace_before_cursor(back, &format!("{picked} "));
            }
            _ => {
                self.menu_index = 0;
                return None;
            }
        }
        Some(Vec::new())
    }

    /// Tab on a path: ask the daemon for matching entries in the workspace.
    fn complete_path(&self) -> Vec<Effect> {
        let (row, column) = self.editor.cursor();
        let Some(line) = self.editor.lines().get(row) else {
            return Vec::new();
        };
        let before: String = line.chars().take(column).collect();
        let word = before
            .rsplit(char::is_whitespace)
            .next()
            .unwrap_or_default();
        if word.is_empty() {
            Vec::new()
        } else {
            vec![Effect::Complete(word.to_owned())]
        }
    }

    pub fn apply_completion(&mut self, word: &str, names: &[String]) {
        let (_, prefix) = word
            .rsplit_once('/')
            .map_or(("", word), |(dir, rest)| (dir, rest));
        let Some(first) = names.first() else {
            return;
        };
        let mut common = first.clone();
        for name in names {
            let shared = common
                .chars()
                .zip(name.chars())
                .take_while(|(a, b)| a == b)
                .count();
            common = common.chars().take(shared).collect();
        }
        let added: String = common.chars().skip(prefix.chars().count()).collect();
        if added.is_empty() && names.len() > 1 {
            self.hint = Some(names.join("  "));
        } else {
            self.editor.insert(&added);
        }
    }

    fn queue_edit_dirty(&self) -> bool {
        self.queue_edit.as_ref().is_some_and(|edit| {
            self.editor.expanded() != edit.original
                || self.editor.attached() != edit.original_images
        })
    }

    fn start_queue_edit(&mut self, seq: i64) -> bool {
        if self.queue_edit_dirty() {
            self.hint = Some("当前修改未保存 · Enter 保存或 Esc 放弃".into());
            return false;
        }
        let Some(item) = self
            .inbox
            .iter()
            .find(|item| item.seq == seq && item.is_editable())
            .cloned()
        else {
            self.hint = Some("该消息不支持编辑".into());
            return false;
        };
        let draft = match self.queue_edit.take() {
            Some(existing) => existing.draft,
            None => self.editor.snapshot(),
        };
        let existing_images = item.images.clone();
        self.editor
            .load_for_edit(&item.text, existing_images.clone());
        let original = self.editor.expanded();
        let original_images = existing_images
            .into_iter()
            .map(EditorImage::Stored)
            .collect();
        self.queue_edit = Some(QueueEditState {
            seq: item.seq,
            kind: item.kind,
            turn: item.turn,
            original,
            original_images,
            draft,
        });
        self.menu_off = true;
        true
    }

    pub(super) fn cancel_queue_edit(&mut self) -> bool {
        let Some(edit) = self.queue_edit.take() else {
            return false;
        };
        self.editor.restore_snapshot(edit.draft);
        self.hint = Some("已取消队列编辑".into());
        true
    }

    #[cfg(not(unix))]
    fn toggle_latest_queue_edit(&mut self) {
        if self.cancel_queue_edit() {
            return;
        }
        let items = self.editable_inbox();
        let Some(item) = items
            .iter()
            .rev()
            .find(|item| item.kind == InboxKind::Queue)
            .or_else(|| items.last())
            .copied()
        else {
            self.hint = Some("没有可编辑的待交付消息".into());
            return;
        };
        let seq = item.seq;
        self.start_queue_edit(seq);
    }

    fn step_queue_edit(&mut self, older: bool) {
        let items = self.editable_inbox();
        if let Some(edit) = &self.queue_edit {
            if self.queue_edit_dirty() {
                self.hint = Some("当前修改未保存 · Enter 保存或 Esc 放弃".into());
                return;
            }
            let seqs: Vec<i64> = items.iter().map(|item| item.seq).collect();
            let Some(pos) = seqs.iter().position(|&seq| seq == edit.seq) else {
                self.cancel_queue_edit();
                return;
            };
            if older {
                if pos == 0 {
                    self.hint = Some("已是第一条待交付消息".into());
                } else {
                    self.start_queue_edit(seqs[pos - 1]);
                }
            } else if pos + 1 >= seqs.len() {
                self.cancel_queue_edit();
            } else {
                self.start_queue_edit(seqs[pos + 1]);
            }
        } else if older {
            let Some(seq) = items.last().map(|item| item.seq) else {
                self.hint = Some("没有可编辑的待交付消息".into());
                return;
            };
            self.start_queue_edit(seq);
        }
    }

    // ---- popups -----------------------------------------------------------

    fn move_queue(&mut self, up: bool) -> Vec<Effect> {
        let Some(session) = self.session.clone() else {
            return vec![];
        };
        let items = self
            .pending_inbox()
            .into_iter()
            .filter(|m| m.kind == InboxKind::Queue && !m.injected)
            .collect::<Vec<_>>();
        let selected = match self.popups.last() {
            Some(Popup::Inbox(view)) => view.selected_seq,
            _ => self
                .queue_edit
                .as_ref()
                .map(|e| e.seq)
                .or_else(|| items.iter().rev().find(|m| m.is_editable()).map(|m| m.seq)),
        };
        let Some(i) = items
            .iter()
            .position(|m| Some(m.seq) == selected && m.routable())
        else {
            return vec![];
        };
        let Some(other) = items.get(if up { i.wrapping_sub(1) } else { i + 1 }) else {
            return vec![];
        };
        if other.paused != items[i].paused {
            return vec![];
        }
        let before = if up {
            Some(other.seq)
        } else {
            items.get(i + 2).map(|m| m.seq)
        };
        vec![Effect::Send(
            InboxAction::Control {
                session,
                action: "inbox/move",
                seq: selected,
                before,
            },
            Reply::Control,
        )]
    }

    fn inbox_popup_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        match key.code {
            KeyCode::Char('p') => {
                return self
                    .session
                    .clone()
                    .map(|session| {
                        Effect::Send(
                            InboxAction::Control {
                                session,
                                action: if self.queue_paused {
                                    "inbox/resume"
                                } else {
                                    "inbox/pause"
                                },
                                seq: None,
                                before: None,
                            },
                            Reply::Control,
                        )
                    })
                    .into_iter()
                    .collect();
            }
            KeyCode::Char('K' | 'J') => return self.move_queue(key.code == KeyCode::Char('K')),
            _ => {}
        }
        let items = self
            .pending_inbox()
            .into_iter()
            .cloned()
            .collect::<Vec<_>>();
        if items.is_empty() {
            self.popups.pop();
            return Vec::new();
        }
        let selected = match self.popups.last_mut() {
            Some(Popup::Inbox(view)) => {
                if let Some(seq) = view.selected_seq
                    && let Some(pos) = items.iter().position(|item| item.seq == seq)
                {
                    view.selected = pos;
                } else {
                    view.selected = view.selected.min(items.len() - 1);
                    view.selected_seq = Some(items[view.selected].seq);
                }
                view.selected
            }
            _ => return Vec::new(),
        };
        let item = &items[selected];
        match key.code {
            KeyCode::Esc | KeyCode::Char('q')
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                self.popups.pop();
                Vec::new()
            }
            KeyCode::Up | KeyCode::Char('k') => {
                if let Some(Popup::Inbox(view)) = self.popups.last_mut() {
                    let next = selected.saturating_sub(1);
                    view.selected = next;
                    view.selected_seq = Some(items[next].seq);
                }
                Vec::new()
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if let Some(Popup::Inbox(view)) = self.popups.last_mut() {
                    let next = (selected + 1).min(items.len() - 1);
                    view.selected = next;
                    view.selected_seq = Some(items[next].seq);
                }
                Vec::new()
            }
            KeyCode::Char('e') | KeyCode::Enter => {
                if !item.is_editable() {
                    self.hint = Some("跨会话/定时消息为只读".into());
                    return Vec::new();
                }
                if self.queue_edit_dirty() {
                    self.hint = Some("当前修改未保存 · Enter 保存或 Esc 放弃".into());
                    return Vec::new();
                }
                let seq = item.seq;
                self.popups.pop();
                self.start_queue_edit(seq);
                Vec::new()
            }
            KeyCode::Char('d') | KeyCode::Backspace | KeyCode::Delete => {
                if !item.is_editable() {
                    self.hint = Some("跨会话/定时消息不支持直接删除".into());
                    return Vec::new();
                }
                let Some(session) = self.session.clone() else {
                    return Vec::new();
                };
                let seq = item.seq;
                let text = item.text.clone();
                let images = item.images.clone();
                if items.len() <= 1 {
                    self.popups.pop();
                }
                vec![Effect::Dismiss {
                    session,
                    seq,
                    text,
                    images,
                    restore: false,
                }]
            }
            KeyCode::Char('w') => {
                if !item.is_editable() {
                    self.hint = Some("跨会话/定时消息不支持取回草稿".into());
                    return Vec::new();
                }
                let Some(session) = self.session.clone() else {
                    return Vec::new();
                };
                let seq = item.seq;
                let text = item.text.clone();
                let images = item.images.clone();
                let editing_this = self.queue_edit.as_ref().is_some_and(|e| e.seq == seq);
                let restore = if editing_this && self.queue_edit_dirty() {
                    // Merge the edited text/images into the original draft immediately so
                    // pressing Esc before the RPC finishes cannot drop the user's edits.
                    let edit = self.queue_edit.take().unwrap();
                    let edited_text = self.editor.expanded();
                    let edited_images = self.editor.attached();
                    self.editor.restore_snapshot(edit.draft);
                    self.editor.prepend(&edited_text, edited_images);
                    self.hint = Some(format!("#{seq} 正在取回并保留已修改内容"));
                    false
                } else {
                    if editing_this {
                        self.cancel_queue_edit();
                    }
                    true
                };
                self.popups.pop();
                vec![Effect::Dismiss {
                    session,
                    seq,
                    text,
                    images,
                    restore,
                }]
            }
            KeyCode::Char('s') => {
                if !item.routable() || (item.can_route && self.queue_only()) {
                    self.hint = Some("当前消息或后端不支持转补充".into());
                    return Vec::new();
                }
                let seq = item.seq;
                let text = item.text.clone();
                match self.direct(
                    "steer",
                    text,
                    Some(seq),
                    Vec::new(),
                    false,
                    Reply::Steered {
                        replaces: Some(seq),
                        restore: None,
                    },
                ) {
                    Ok(effects) => {
                        self.popups.pop();
                        effects
                    }
                    Err(err) => {
                        self.hint = Some(err);
                        Vec::new()
                    }
                }
            }
            KeyCode::Char('r') => {
                if !item.routable() {
                    self.hint = Some("当前消息不支持直接改向".into());
                    return Vec::new();
                }
                let seq = item.seq;
                let text = item.text.clone();
                match self.direct(
                    "redirect",
                    text,
                    Some(seq),
                    Vec::new(),
                    false,
                    Reply::Redirected {
                        replaces: Some(seq),
                        restore: None,
                    },
                ) {
                    Ok(effects) => {
                        self.popups.pop();
                        effects
                    }
                    Err(err) => {
                        self.hint = Some(err);
                        Vec::new()
                    }
                }
            }
            KeyCode::Char('R') => {
                if !item.routable()
                    || (!item.paused && item.kind == InboxKind::Queue && !item.injected)
                {
                    self.hint = Some("当前消息不能重新排队".into());
                    return Vec::new();
                }
                let seq = item.seq;
                let text = item.text.clone();
                match self.queue(text, Some(seq), Vec::new()) {
                    Ok(effects) => {
                        self.popups.pop();
                        effects
                    }
                    Err(err) => {
                        self.hint = Some(err);
                        Vec::new()
                    }
                }
            }
            _ => Vec::new(),
        }
    }

    fn popup_key(&mut self, key: KeyEvent, link: &mut Link) -> Vec<Effect> {
        if matches!(self.popups.last(), Some(Popup::Inbox(_))) {
            return self.inbox_popup_key(key);
        }
        if matches!(self.popups.last(), Some(Popup::Btw(_))) {
            return self.btw_popup_key(key);
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let Some(popup) = self.popups.last_mut() else {
            return Vec::new();
        };
        match popup {
            Popup::Confirm(confirm) => {
                let write = confirm.question.kind != ConfirmKind::Revert;
                let remember = confirm.question.kind == ConfirmKind::Escalate
                    && matches!(key.code, KeyCode::Char('s' | 'S'))
                    && !ctrl;
                let answer = match key.code {
                    _ if remember => Some(true),
                    KeyCode::Char('y' | 'Y') => Some(true),
                    KeyCode::Char('n' | 'N') | KeyCode::Esc => Some(false),
                    KeyCode::Char('c') if ctrl => Some(false),
                    KeyCode::PageUp => {
                        confirm.scroll = confirm.scroll.saturating_sub(10);
                        None
                    }
                    KeyCode::PageDown => {
                        confirm.scroll = confirm.scroll.saturating_add(10);
                        None
                    }
                    KeyCode::Up => {
                        confirm.scroll = confirm.scroll.saturating_sub(1);
                        None
                    }
                    KeyCode::Down => {
                        confirm.scroll = confirm.scroll.saturating_add(1);
                        None
                    }
                    _ => None,
                };
                let Some(accepted) = answer else {
                    return Vec::new();
                };
                let decision = confirm.question.id.clone();
                let path = confirm.question.path.clone();
                let hint = match (accepted, write) {
                    (true, true) => format!("已接受 {path}"),
                    (false, true) => format!("已拒绝 {path}"),
                    (true, false) => "已接受撤销".into(),
                    (false, false) => "已拒绝撤销".into(),
                };
                if !self.claim_decision(&decision) {
                    self.popups.pop();
                    self.hint = Some("已提交，等待主机确认".into());
                    return Vec::new();
                }
                self.popups.pop();
                self.hint = Some(hint);
                let session = self.session.clone().unwrap_or_default();
                let mut effects = vec![Effect::Answer {
                    session,
                    decision,
                    accepted,
                    remember,
                    answers: None,
                }];
                if ctrl && write {
                    effects.extend(self.cancel());
                }
                effects
            }
            Popup::Ask(ask) => {
                let answered = ask.key(key);
                self.answered(answered)
            }
            Popup::Pager(pager) => {
                if key.code == KeyCode::Char('p')
                    && key.modifiers.is_empty()
                    && let PagerSource::External(page) = &mut pager.source
                    && page.before > 0
                    && page.pending.is_none()
                {
                    let request = Arc::new(());
                    page.pending = Some(request.clone());
                    page.error = None;
                    return vec![Effect::ReadExternal(
                        ExternalReadParams {
                            source: page.source.clone(),
                            id: page.id.clone(),
                            before: Some(page.before),
                            limit: None,
                            origin: None,
                        },
                        Some(request),
                    )];
                }
                if let PagerSource::Diff(browser) = &mut pager.source {
                    if key.code == KeyCode::Esc && browser.anchor.take().is_some() {
                        return vec![];
                    }
                    if key.code == KeyCode::Enter
                        && let Some(note) = browser.annotation()
                    {
                        self.popups.pop();
                        self.editor.insert(&note);
                        self.hint = Some("Diff 选区已插入草稿，请填写批注".into());
                        return vec![];
                    }
                    if !matches!(key.code, KeyCode::Esc | KeyCode::Char('q')) {
                        return browser.key(key.code);
                    }
                }
                if key.code == KeyCode::Char('y')
                    && key.modifiers.is_empty()
                    && let PagerSource::Message(text) = &pager.source
                {
                    let copy = text.clone();
                    self.hint = Some("已复制到剪贴板".into());
                    return vec![Effect::Copy(copy)];
                }
                if pager.key(key, pager.page) {
                    self.popups.pop();
                }
                Vec::new()
            }
            Popup::Todo(todo) => {
                if todo.editing.is_some() {
                    let mut changed = false;
                    match key.code {
                        KeyCode::Esc => {
                            todo.editing = None;
                            todo.field = popup::TodoField::Text;
                        }
                        KeyCode::Backspace => {
                            if let Some((_, text)) = &mut todo.editing {
                                text.pop();
                            }
                        }
                        KeyCode::Enter => {
                            changed = todo.commit_text();
                        }
                        KeyCode::Char(ch)
                            if !key
                                .modifiers
                                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                        {
                            if let Some((_, text)) = &mut todo.editing {
                                text.push(ch);
                            }
                        }
                        _ => {}
                    }
                    if changed {
                        let items = todo_inputs(&todo.items);
                        return vec![Effect::Control {
                            op: ControlOp::SetTodo(items),
                            session: self.session.clone(),
                        }];
                    }
                    return Vec::new();
                }
                let shift = key.modifiers.contains(KeyModifiers::SHIFT);
                let mut changed = false;
                match key.code {
                    KeyCode::Esc => {
                        self.popups.pop();
                        return Vec::new();
                    }
                    KeyCode::Up if shift => {
                        todo.move_item(true);
                        changed = true;
                    }
                    KeyCode::Down if shift => {
                        todo.move_item(false);
                        changed = true;
                    }
                    KeyCode::Up => {
                        todo.selected = todo.selected.saturating_sub(1);
                    }
                    KeyCode::Down => {
                        todo.selected = (todo.selected + 1).min(todo.items.len().saturating_sub(1));
                    }
                    KeyCode::Char(' ') => {
                        todo.cycle_status();
                        changed = true;
                    }
                    KeyCode::Char('a') => {
                        todo.editing = Some((None, String::new()));
                    }
                    KeyCode::Char('e') | KeyCode::Enter => {
                        if let Some(item) = todo.items.get(todo.selected) {
                            todo.editing = Some((Some(todo.selected), item.text.clone()));
                        }
                    }
                    KeyCode::Char('p') => {
                        if let Some(item) = todo.items.get(todo.selected) {
                            todo.editing =
                                Some((Some(todo.selected), item.phase.clone().unwrap_or_default()));
                            todo.field = popup::TodoField::Phase;
                        }
                    }
                    KeyCode::Char('n') => {
                        if let Some(item) = todo.items.get(todo.selected) {
                            todo.editing =
                                Some((Some(todo.selected), item.notes.clone().unwrap_or_default()));
                            todo.field = popup::TodoField::Notes;
                        }
                    }
                    KeyCode::Char('d') => {
                        todo.remove_selected();
                        changed = true;
                    }
                    _ => {}
                }
                if changed {
                    let items = todo_inputs(&todo.items);
                    return vec![Effect::Control {
                        op: ControlOp::SetTodo(items),
                        session: self.session.clone(),
                    }];
                }
                Vec::new()
            }
            Popup::Permissions(edit) => match key.code {
                KeyCode::Esc => {
                    self.popups.pop();
                    Vec::new()
                }
                KeyCode::Up | KeyCode::BackTab => {
                    edit.focus = edit.focus.saturating_sub(1);
                    Vec::new()
                }
                KeyCode::Down | KeyCode::Tab => {
                    edit.focus = (edit.focus + 1).min(2);
                    Vec::new()
                }
                KeyCode::Char(' ') if edit.focus == 0 => {
                    edit.network = !edit.network;
                    Vec::new()
                }
                KeyCode::Char(' ') if edit.focus == 1 => {
                    edit.gpu = !edit.gpu;
                    Vec::new()
                }
                KeyCode::Backspace if edit.focus == 2 => {
                    edit.writable.pop();
                    Vec::new()
                }
                KeyCode::Char(ch)
                    if edit.focus == 2
                        && !key
                            .modifiers
                            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                {
                    edit.writable.push(ch);
                    Vec::new()
                }
                KeyCode::Enter => {
                    let permissions = edit.to_permissions();
                    self.popups.pop();
                    vec![Effect::Control {
                        op: permissions.into(),
                        session: self.session.clone(),
                    }]
                }
                _ => Vec::new(),
            },
            Popup::Form(form) => {
                if key.code == KeyCode::Esc {
                    self.popups.pop();
                    return Vec::new();
                }
                let Some(values) = form.key(key) else {
                    return Vec::new();
                };
                let Some(Popup::Form(form)) = self.popups.pop() else {
                    unreachable!()
                };
                vec![Effect::Form(form.kind, values)]
            }
            Popup::Picker(picker) if picker.kind == PickerKind::Schedules => match key.code {
                KeyCode::Esc | KeyCode::Char('q')
                    if !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                {
                    self.popups.pop();
                    Vec::new()
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    picker.step(false);
                    Vec::new()
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    picker.step(true);
                    Vec::new()
                }
                KeyCode::PageUp | KeyCode::PageDown => {
                    picker.turn(key.code == KeyCode::PageDown);
                    Vec::new()
                }
                KeyCode::Char('d')
                    if !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                {
                    let Some((id, group)) = picker
                        .current()
                        .map(|row| (row.id.clone(), row.group.clone()))
                    else {
                        return Vec::new();
                    };
                    if id.starts_with('#') {
                        return Vec::new();
                    }
                    if group.as_deref() == Some("限流恢复") {
                        let session = self.session.clone().unwrap_or_default();
                        self.hint = Some("正在取消限流恢复等待…".into());
                        vec![Effect::ScheduleCancelWait { session, id }]
                    } else {
                        self.hint = Some("正在删除定时任务…".into());
                        vec![Effect::ScheduleRemove(id)]
                    }
                }
                KeyCode::Char('r' | 'b') | KeyCode::Enter if key.modifiers.is_empty() => {
                    let Some(run) = picker
                        .current()
                        .and_then(|row| row.id.strip_prefix('#'))
                        .and_then(|s| s.parse::<i64>().ok())
                        .and_then(|id| self.schedule_runs.iter().find(|r| r.id == id))
                    else {
                        return Vec::new();
                    };
                    if key.code == KeyCode::Char('r') {
                        let effect = Effect::ScheduleAdd {
                            session: run.session_id.clone(),
                            kind: crate::schedule::ScheduleKind::At,
                            spec: "1s".into(),
                            prompt: run.prompt.clone(),
                            restore_prompt: None,
                        };
                        self.popups.pop();
                        return vec![effect];
                    }
                    let evidence = format!(
                        "运行 #{} · 计划 {} · 会话 {} · seq {} · turn {}",
                        run.id,
                        run.schedule_id,
                        run.session_id,
                        run.seq,
                        run.turn_id.as_deref().unwrap_or("—")
                    );
                    let result = run.result.as_deref().unwrap_or("");
                    if key.code == KeyCode::Enter {
                        let mut details = format!(
                            "{evidence}\n{} · 触发 {} · 入队 {} · 投递 {}\n{}\n{}",
                            run.status,
                            crate::schedule::format_local(run.scheduled_at),
                            crate::schedule::format_local(run.queued_at),
                            run.delivered_at.as_deref().unwrap_or("—"),
                            run.prompt,
                            result
                        );
                        if let Some(seconds) = run.elapsed_seconds {
                            details.push_str(&format!(" · {seconds}s"));
                        }
                        if let Some(tokens) = run.tokens {
                            details.push_str(&format!(" · {tokens} tokens"));
                        }
                        if let Some(cost) = run.cost_usd {
                            details.push_str(&format!(" · ${cost:.4}"));
                        }
                        self.popups.pop();
                        self.notice(details);
                    } else if run.status == "failed" {
                        let tail =
                            &result[result.char_indices().rev().nth(999).map_or(0, |(i, _)| i)..];
                        let draft = format!(
                            "请诊断失败原因，不要重跑。证据：{evidence}\n原指令：{}\n错误尾部：{tail}",
                            run.prompt
                        );
                        self.open_btw();
                        if let Some(Popup::Btw(view)) = self.popups.last_mut() {
                            view.editor.paste(&draft);
                        }
                    }
                    Vec::new()
                }
                _ => Vec::new(),
            },
            Popup::Inbox(_) | Popup::Btw(_) => unreachable!(),
            Popup::Jobs(jobs) => {
                if jobs.key(key) {
                    self.popups.pop();
                }
                Vec::new()
            }
            Popup::Picker(picker) => {
                if let Some((close, effects)) = super::search::Search::handle_key(picker, key) {
                    if close {
                        self.popups.pop();
                    }
                    return effects;
                }
                match key.code {
                    KeyCode::Tab if picker.kind == PickerKind::Sessions => {
                        picker.preview.focused =
                            !picker.preview.focused && picker.current().is_some();
                        Vec::new()
                    }
                    KeyCode::Char('a')
                        if picker.kind == PickerKind::Sessions
                            && key.modifiers.contains(KeyModifiers::CONTROL) =>
                    {
                        self.sessions_include_archived = !self.sessions_include_archived;
                        vec![Effect::Sessions]
                    }
                    code if picker.preview.focused && code != KeyCode::Enter => {
                        let page = picker.page.get() as isize;
                        match code {
                            KeyCode::Esc => picker.preview.focused = false,
                            KeyCode::Up => picker.preview.scroll_by(-1),
                            KeyCode::Down => picker.preview.scroll_by(1),
                            KeyCode::PageUp => picker.preview.scroll_by(-page),
                            KeyCode::PageDown => picker.preview.scroll_by(page),
                            _ => {}
                        }
                        Vec::new()
                    }
                    KeyCode::Char(c @ ('f' | 'r'))
                        if picker.kind == PickerKind::Outline
                            && key.modifiers.contains(KeyModifiers::CONTROL) =>
                    {
                        let Some(id) = picker.current().map(|row| row.id.clone()) else {
                            return Vec::new();
                        };
                        self.popups.pop();
                        self.preview_fork(&id, c == 'r')
                    }
                    KeyCode::Esc => {
                        self.popups.pop();
                        Vec::new()
                    }
                    KeyCode::Up => {
                        picker.step(false);
                        Vec::new()
                    }
                    KeyCode::Down => {
                        picker.step(true);
                        Vec::new()
                    }
                    KeyCode::PageUp | KeyCode::PageDown => {
                        picker.turn(key.code == KeyCode::PageDown);
                        Vec::new()
                    }
                    KeyCode::Enter => {
                        let Some(id) = picker.current().map(|row| row.id.clone()) else {
                            return Vec::new();
                        };
                        let kind = picker.kind.clone();
                        self.popups.pop();
                        if kind == PickerKind::ScheduleSend {
                            return self.pick_schedule_send(&id, link);
                        }
                        self.pick(kind, id)
                    }
                    KeyCode::Char('j' | 'k')
                        if picker.kind == PickerKind::ScheduleSend
                            && !key
                                .modifiers
                                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                    {
                        picker.step(key.code == KeyCode::Char('j'));
                        Vec::new()
                    }
                    _ if picker.kind == PickerKind::ScheduleSend => Vec::new(),
                    _ => {
                        picker.filter_key(key);
                        Vec::new()
                    }
                }
            }
        }
    }

    fn pick(&mut self, kind: PickerKind, id: String) -> Vec<Effect> {
        match kind {
            PickerKind::Rewind => self.preview_fork(&id, true),
            PickerKind::Messages => {
                if let Ok(index) = id.parse() {
                    self.message_actions(index);
                }
                Vec::new()
            }
            PickerKind::MessageActions(index) => self.message_action(index, &id),
            PickerKind::Fork(turn, boundary, revert) => vec![Effect::Fork {
                revert,
                session: id,
                target: Some((turn, boundary)),
                prompt: None,
                btw_turns: Vec::new(),
                draft: None,
                from_btw: false,
                btw_req_id: None,
            }],
            PickerKind::Outline => {
                self.jump_cell = id.parse().ok();
                Vec::new()
            }
            PickerKind::Sessions => vec![Effect::Open(Some(id))],
            PickerKind::AgentProfiles => vec![Effect::CreateAcpSession(id)],
            PickerKind::Palette
            | PickerKind::Remote
            | PickerKind::Schedules
            | PickerKind::ScheduleSend
            | PickerKind::Search(_)
            | PickerKind::ForumSearch(_) => Vec::new(),
            PickerKind::Models => vec![Effect::Control {
                op: ControlOp::SetModel(id),
                session: self.session.clone(),
            }],
            PickerKind::Auth => {
                let command = if id == crate::auth::CUSTOM_PROVIDER_ID {
                    AuthCommand::LoginCustom {
                        provider: None,
                        account: None,
                        base_url: None,
                        api: None,
                    }
                } else if id == crate::auth::ADD_ACCOUNT_ID {
                    AuthCommand::AddAccount
                } else if let Some(rest) = id.strip_prefix("use:") {
                    let (provider, account) = crate::auth::split_account_key(rest);
                    AuthCommand::Use {
                        provider: provider.to_owned(),
                        account: account.map(str::to_owned),
                    }
                } else {
                    let provider = id.strip_prefix("login:").unwrap_or(&id).to_owned();
                    AuthCommand::Login {
                        provider,
                        account: None,
                    }
                };
                vec![Effect::Login(command)]
            }
            PickerKind::Trust => match id.as_str() {
                "all-on" => vec![Effect::TrustAll(true)],
                "all-off" => vec![Effect::TrustAll(false)],
                _ => vec![Effect::Trust(Some(id == "on"))],
            },
            PickerKind::Files => vec![Effect::PreviewFile(id)],
            PickerKind::FileOutline
            | PickerKind::FileLinks
            | PickerKind::FileCheckboxes
            | PickerKind::TableActions
            | PickerKind::FileHandoff
            | PickerKind::Sources => Vec::new(),
            PickerKind::Fast => vec![Effect::Control {
                op: ControlOp::SetFast(match id.as_str() {
                    "on" => Some(true),
                    "off" => Some(false),
                    _ => None,
                }),
                session: self.session.clone(),
            }],
            PickerKind::Permissions => {
                if id == "auto" {
                    let edit = PermissionsEdit::new(&self.effective_permissions());
                    self.popups.push(Popup::Permissions(edit));
                    Vec::new()
                } else {
                    match Permissions::parse(&id) {
                        Ok(permissions) => vec![Effect::Control {
                            op: permissions.into(),
                            session: self.session.clone(),
                        }],
                        Err(_) => Vec::new(),
                    }
                }
            }
        }
    }

    fn apply_web_search(&mut self, event: crate::web_search::WebSearchEvent) {
        let key = event.call_id.clone();
        if let Some(&idx) = self.web_searches.get(&key)
            && let Some(Cell::WebSearch(prev)) = self.cells.get_mut(idx)
        {
            if !event.backend.is_empty() && event.backend != "searching" {
                prev.backend = event.backend;
            }
            if !event.query.is_empty() {
                prev.query = event.query;
            }
            prev.provider_executed |= event.provider_executed;
            if !event.results.is_empty() {
                prev.results = event.results;
            }
            if !event.citations.is_empty() {
                prev.citations = event.citations;
            }
            prev.error = event.error;
            self.rendered.invalidate_cell(idx);
            self.cells_rev = self.cells_rev.wrapping_add(1);
            if idx < self.printed && !self.panel_updates.contains(&idx) {
                self.panel_updates.push(idx);
            }
            return;
        }
        let idx = self.cells.len();
        self.push(Cell::WebSearch(event));
        self.web_searches.insert(key, idx);
    }

    pub fn web_search_sources(&self, call_id: Option<&str>) -> Vec<WebSourceEntry> {
        let mut out: Vec<WebSourceEntry> = Vec::new();
        for cell in &self.cells {
            let Cell::WebSearch(event) = cell else {
                continue;
            };
            if call_id.is_some_and(|want| event.call_id != want) {
                continue;
            }
            for item in &event.results {
                if !out.iter().any(|e| e.url == item.url) {
                    out.push(WebSourceEntry {
                        title: item.title.clone(),
                        url: item.url.clone(),
                        snippet: item.snippet.clone(),
                        published_at: item.published_at.clone(),
                        backend: event.backend.clone(),
                        query: event.query.clone(),
                    });
                }
            }
            for cite in &event.citations {
                if !out.iter().any(|e| e.url == cite.url) {
                    out.push(WebSourceEntry {
                        title: cite.title.clone().unwrap_or_else(|| cite.url.clone()),
                        url: cite.url.clone(),
                        snippet: String::new(),
                        published_at: None,
                        backend: event.backend.clone(),
                        query: event.query.clone(),
                    });
                }
            }
        }
        out
    }

    pub fn web_search_sources_markdown(&self, focus_url: Option<&str>) -> String {
        let entries = self.web_search_sources(None);
        let mut md = String::from("# 搜索来源与引用\n\n");
        if let Some(url) = focus_url
            && let Some(item) = entries.iter().find(|e| e.url == url)
        {
            md.push_str(&format!(
                "## 当前选定来源\n\n- **标题**：{}\n- **URL**：<{}>\n- **后端**：`{}`\n",
                item.title, item.url, item.backend
            ));
            if !item.query.is_empty() {
                md.push_str(&format!("- **查询**：{}\n", item.query));
            }
            if let Some(date) = item.published_at.as_deref().filter(|s| !s.is_empty()) {
                md.push_str(&format!("- **时间**：{date}\n"));
            }
            if !item.snippet.trim().is_empty() {
                md.push_str(&format!(
                    "\n> {}\n",
                    item.snippet.trim().replace('\n', "\n> ")
                ));
            }
            md.push_str("\n---\n\n");
        }
        md.push_str("## 全部来源\n\n");
        for (idx, item) in entries.iter().enumerate() {
            md.push_str(&format!(
                "{}. [{}]({})",
                idx + 1,
                item.title.replace(['[', ']'], ""),
                item.url
            ));
            if let Some(date) = item.published_at.as_deref().filter(|s| !s.is_empty()) {
                md.push_str(&format!(" ({date})"));
            }
            md.push_str(&format!(" — `{}`\n", item.backend));
            if !item.snippet.trim().is_empty() {
                md.push_str(&format!(
                    "   - {}\n",
                    item.snippet.trim().replace('\n', " ")
                ));
            }
        }
        md
    }

    pub fn open_sources(&mut self, call_id: Option<&str>) {
        let entries = self.web_search_sources(call_id);
        if entries.is_empty() {
            self.notice("当前会话暂无搜索来源");
            return;
        }
        let rows = entries
            .into_iter()
            .map(|item| {
                let group = if item.query.is_empty() {
                    item.backend.clone()
                } else {
                    format!("{} · {}", item.backend, item.query)
                };
                PickerRow {
                    id: item.url.clone(),
                    search: format!("{} {} {}", item.title, item.url, item.snippet),
                    line: ratatui::text::Line::from(vec![
                        ratatui::text::Span::styled(
                            item.title,
                            super::theme::accent().add_modifier(ratatui::style::Modifier::BOLD),
                        ),
                        ratatui::text::Span::styled(
                            format!("  {}", item.url),
                            super::theme::muted(),
                        ),
                    ]),
                    group: Some(group),
                }
            })
            .collect();
        self.show_picker(PickerKind::Sources, "搜索来源与引用", rows, 0);
    }

    pub fn open_outline(&mut self) {
        self.show_picker(
            PickerKind::Outline,
            "回复目录 · Ctrl+F 分叉 · Ctrl+R 重新提问",
            self.outline_rows(),
            0,
        );
    }

    fn outline_rows(&self) -> Vec<PickerRow> {
        let mut replies: Vec<(usize, &str, &str, String)> = Vec::new();
        let mut question = "";
        for (index, cell) in self.cells.iter().enumerate() {
            if let Cell::User { text, .. } = cell {
                question = text;
            } else if let Cell::Assistant { text, head, at } = cell {
                if *head {
                    replies.push((index, at, question, text.clone()));
                } else if let Some((_, _, _, reply)) = replies.last_mut() {
                    reply.push_str(text);
                }
            }
        }
        replies
            .into_iter()
            .enumerate()
            .rev()
            .map(|(i, (index, at, question, text))| {
                let preview = text
                    .trim()
                    .chars()
                    .take(100)
                    .collect::<String>()
                    .replace(['\n', '\r'], " ");
                let label = format!("#{}  {at}  {preview}", i + 1);
                PickerRow {
                    id: index.to_string(),
                    search: format!("#{} {at} {question} {text}", i + 1),
                    line: label.into(),
                    group: None,
                }
            })
            .collect()
    }

    pub fn show_picker(
        &mut self,
        kind: PickerKind,
        title: &str,
        rows: Vec<PickerRow>,
        selected: usize,
    ) {
        self.popups.push(Popup::Picker(Picker {
            kind,
            title: title.to_owned(),
            rows,
            filter: String::new(),
            selected,
            page: std::cell::Cell::new(10),
            preview: Default::default(),
            instance: Default::default(),
            cache: Default::default(),
        }));
    }

    pub fn open_btw(&mut self) {
        self.btw.unread = false;
        if let Some(Popup::Btw(view)) = self.popups.last_mut() {
            view.stick_bottom = true;
            return;
        }
        self.popups.retain(|p| !matches!(p, Popup::Btw(_)));
        let mut view = BtwView::new();
        if let Some(draft) = self.btw.draft.take() {
            view.editor.restore_snapshot(draft);
        }
        view.scroll = self.btw.scroll;
        view.stick_bottom = self.btw.stick_bottom;
        self.popups.push(Popup::Btw(view));
    }

    pub fn close_btw(&mut self) {
        if matches!(self.popups.last(), Some(Popup::Btw(_)))
            && let Some(Popup::Btw(view)) = self.popups.pop()
        {
            self.btw.draft = (!view.editor.text().is_empty() || !view.editor.attached().is_empty())
                .then(|| view.editor.snapshot());
            self.btw.scroll = view.scroll;
            self.btw.stick_bottom = view.stick_bottom;
        }
    }

    pub fn toggle_btw(&mut self) {
        if matches!(self.popups.last(), Some(Popup::Btw(_))) {
            self.close_btw();
        } else if self.session.is_none() {
            self.hint = Some("没有活动会话".into());
        } else {
            self.open_btw();
        }
    }

    pub fn submit_btw(&mut self, question: String) -> Result<Vec<Effect>, String> {
        let Some(session) = self.session.clone() else {
            return Err("没有活动会话".into());
        };
        if self.btw.pending.is_some() {
            self.open_btw();
            if let Some(Popup::Btw(view)) = self.popups.last_mut()
                && view.editor.is_blank()
            {
                view.editor.set(&question);
            }
            self.hint = Some("等待上一条旁路答复完成（Ctrl+C 可取消）".into());
            return Ok(Vec::new());
        }
        self.btw.req_id += 1;
        let req_id = self.btw.req_id;
        let history = self.btw.turns.clone();
        self.btw.pending = Some(question.clone());
        self.btw.streaming.clear();
        self.btw.failed = None;
        self.btw.error = None;
        self.btw.unread = false;
        self.open_btw();
        if let Some(Popup::Btw(view)) = self.popups.last_mut() {
            view.stick_bottom = true;
        }
        Ok(vec![Effect::Btw {
            session,
            req_id,
            question,
            history,
        }])
    }

    pub fn retry_btw(&mut self) -> Result<Vec<Effect>, String> {
        if self.btw.pending.is_some() {
            self.hint = Some("等待上一条旁路答复完成（Ctrl+C 可取消）".into());
            return Ok(Vec::new());
        }
        let Some(question) = self.btw.failed.clone() else {
            self.hint = Some("没有可重试的旁路问题".into());
            return Ok(Vec::new());
        };
        self.submit_btw(question)
    }

    pub fn clear_btw(&mut self) -> Vec<Effect> {
        let had_pending = self.btw.pending.take().is_some();
        self.btw.turns.clear();
        self.btw.streaming.clear();
        self.btw.failed = None;
        self.btw.error = None;
        self.btw.unread = false;
        self.btw.draft = None;
        self.btw.scroll = 0;
        self.btw.stick_bottom = true;
        self.btw.req_id += 1;
        if let Some(Popup::Btw(view)) = self.popups.last_mut() {
            view.scroll = 0;
            view.stick_bottom = true;
        }
        if had_pending {
            vec![Effect::CancelBtw]
        } else {
            Vec::new()
        }
    }

    pub fn btw_delta(&mut self, req_id: u64, chunk: &str) {
        if self.btw.req_id != req_id || self.btw.pending.is_none() {
            return;
        }
        self.btw.streaming.push_str(chunk);
    }

    pub fn btw_reset(&mut self, req_id: u64) {
        if self.btw.req_id != req_id || self.btw.pending.is_none() {
            return;
        }
        self.btw.streaming.clear();
    }

    pub fn btw_cancelled(&mut self, req_id: u64) {
        if self.btw.req_id != req_id {
            return;
        }
        let Some(question) = self.btw.pending.take() else {
            return;
        };
        self.btw.streaming.clear();
        self.btw.failed = Some(question);
        self.btw.error = None;
        self.hint = Some("旁路请求已取消（Ctrl+R 重试）".into());
    }

    pub fn finish_btw(&mut self, req_id: u64, result: Result<String, String>) {
        if self.btw.req_id != req_id {
            return;
        }
        let Some(question) = self.btw.pending.take() else {
            return;
        };
        self.btw.streaming.clear();
        match result {
            Ok(answer) => {
                self.btw.turns.push(BtwTurn { question, answer });
                self.btw.error = None;
                self.btw.failed = None;
                if let Some(Popup::Btw(view)) = self.popups.last_mut() {
                    view.stick_bottom = true;
                    self.btw.unread = false;
                } else {
                    self.btw.unread = true;
                }
            }
            Err(error) => {
                self.btw.error = Some(error);
                self.btw.failed = Some(question);
                if let Some(Popup::Btw(view)) = self.popups.last_mut() {
                    view.stick_bottom = true;
                }
            }
        }
    }

    pub fn promote_btw(&mut self, prompt: Option<String>) -> Result<Vec<Effect>, String> {
        let Some(session) = self.session.clone() else {
            return Err("没有活动会话".into());
        };
        if self.btw.pending.is_some() {
            self.hint = Some("等待当前旁路答复完成后再派生（或 Ctrl+C 取消）".into());
            return Ok(Vec::new());
        }
        let btw_turns = self.btw.turns.clone();
        let draft = if prompt.is_none() {
            if let Some(Popup::Btw(view)) = self.popups.last_mut() {
                if !view.editor.is_blank() {
                    let text = view.editor.text();
                    let trimmed = text.trim();
                    if matches!(trimmed, "/tab" | "/fork")
                        || trimmed
                            .split_once(char::is_whitespace)
                            .is_some_and(|(cmd, _)| matches!(cmd, "/tab" | "/fork"))
                    {
                        view.editor.clear();
                        None
                    } else {
                        Some(view.editor.take())
                    }
                } else {
                    None
                }
            } else {
                self.btw
                    .draft
                    .take()
                    .map(|s| s.expanded())
                    .filter(|text| !text.trim().is_empty())
            }
        } else {
            if let Some(Popup::Btw(view)) = self.popups.last_mut() {
                view.editor.clear();
            }
            self.btw.draft = None;
            None
        };
        self.popups.retain(|p| !matches!(p, Popup::Btw(_)));
        Ok(vec![Effect::Fork {
            revert: false,
            target: None,
            session,
            prompt,
            btw_turns,
            draft,
            from_btw: true,
            btw_req_id: Some(self.btw.req_id),
        }])
    }

    pub fn restore_btw_draft(&mut self, draft: String, error: String) {
        self.btw.error = Some(error);
        self.open_btw();
        if let Some(Popup::Btw(view)) = self.popups.last_mut() {
            if view.editor.is_blank() {
                view.editor.set(&draft);
            } else {
                let existing = view.editor.text();
                if existing.trim() != draft.trim() {
                    view.editor.set(&format!("{draft}\n\n{existing}"));
                }
            }
        }
    }

    fn btw_popup_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let was_leader = match self.popups.last_mut() {
            Some(Popup::Btw(view)) => std::mem::take(&mut view.leader),
            _ => return Vec::new(),
        };
        if was_leader && key.code == KeyCode::Char('b') && !ctrl && !alt {
            self.close_btw();
            return Vec::new();
        }
        if key.code == KeyCode::Char('x') && ctrl && !alt {
            if let Some(Popup::Btw(view)) = self.popups.last_mut() {
                view.leader = true;
            }
            return Vec::new();
        }
        match key.code {
            KeyCode::Esc => {
                self.close_btw();
                Vec::new()
            }
            KeyCode::Char('c') if ctrl => {
                if let Some(question) = self.btw.pending.take() {
                    self.btw.req_id += 1;
                    self.btw.streaming.clear();
                    self.btw.failed = Some(question);
                    self.btw.error = None;
                    self.hint = Some("已取消旁路请求（Ctrl+R 重试）".into());
                    return vec![Effect::CancelBtw];
                }
                if let Some(Popup::Btw(view)) = self.popups.last_mut()
                    && !view.editor.is_blank()
                {
                    view.editor.clear();
                    return Vec::new();
                }
                self.close_btw();
                Vec::new()
            }
            KeyCode::Char('r') if ctrl && !alt => match self.retry_btw() {
                Ok(effects) => effects,
                Err(error) => {
                    self.hint = Some(error);
                    Vec::new()
                }
            },
            KeyCode::Char('n' | 'l') if ctrl => {
                if let Some(Popup::Btw(view)) = self.popups.last_mut() {
                    view.editor.clear();
                }
                self.clear_btw()
            }
            KeyCode::Char('t') if ctrl => match self.promote_btw(None) {
                Ok(effects) => effects,
                Err(error) => {
                    self.hint = Some(error);
                    Vec::new()
                }
            },
            KeyCode::Char('y') if ctrl => {
                if let Some(last) = self.btw.turns.last() {
                    self.hint = Some("已复制旁路答复".into());
                    vec![Effect::Copy(last.answer.clone())]
                } else {
                    self.hint = Some("没有可复制的旁路答复".into());
                    Vec::new()
                }
            }
            KeyCode::PageUp => {
                if let Some(Popup::Btw(view)) = self.popups.last_mut() {
                    let step = -(view.page.get().max(1) as isize);
                    view.scroll_by(step);
                }
                Vec::new()
            }
            KeyCode::PageDown => {
                if let Some(Popup::Btw(view)) = self.popups.last_mut() {
                    let step = view.page.get().max(1) as isize;
                    view.scroll_by(step);
                }
                Vec::new()
            }
            KeyCode::Up
                if self
                    .popups
                    .last()
                    .is_some_and(|p| matches!(p, Popup::Btw(v) if v.editor.is_blank())) =>
            {
                if let Some(Popup::Btw(view)) = self.popups.last_mut() {
                    view.scroll_by(-1);
                }
                Vec::new()
            }
            KeyCode::Down
                if self
                    .popups
                    .last()
                    .is_some_and(|p| matches!(p, Popup::Btw(v) if v.editor.is_blank())) =>
            {
                if let Some(Popup::Btw(view)) = self.popups.last_mut() {
                    view.scroll_by(1);
                }
                Vec::new()
            }
            KeyCode::Enter if !shift && !alt && !ctrl => {
                let raw = match self.popups.last_mut() {
                    Some(Popup::Btw(view)) => view.editor.text(),
                    _ => return Vec::new(),
                };
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Vec::new();
                }
                if matches!(trimmed, "/clear" | "/new") {
                    if let Some(Popup::Btw(view)) = self.popups.last_mut() {
                        view.editor.clear();
                    }
                    return self.clear_btw();
                }
                if trimmed == "/copy" {
                    if let Some(Popup::Btw(view)) = self.popups.last_mut() {
                        view.editor.clear();
                    }
                    if let Some(last) = self.btw.turns.last() {
                        self.hint = Some("已复制旁路答复".into());
                        return vec![Effect::Copy(last.answer.clone())];
                    }
                    self.hint = Some("没有可复制的旁路答复".into());
                    return Vec::new();
                }
                if trimmed == "/retry" {
                    if let Some(Popup::Btw(view)) = self.popups.last_mut() {
                        view.editor.clear();
                    }
                    return match self.retry_btw() {
                        Ok(effects) => effects,
                        Err(error) => {
                            self.hint = Some(error);
                            Vec::new()
                        }
                    };
                }
                if matches!(trimmed, "/tab" | "/fork") {
                    return match self.promote_btw(None) {
                        Ok(effects) => effects,
                        Err(error) => {
                            self.hint = Some(error);
                            Vec::new()
                        }
                    };
                }
                if let Some((cmd, rest)) = trimmed.split_once(char::is_whitespace)
                    && matches!(cmd, "/tab" | "/fork")
                {
                    let rest = rest.trim();
                    let prompt = (!rest.is_empty()).then(|| rest.to_owned());
                    return match self.promote_btw(prompt) {
                        Ok(effects) => effects,
                        Err(error) => {
                            self.hint = Some(error);
                            Vec::new()
                        }
                    };
                }
                if self.btw.pending.is_some() {
                    self.hint = Some("等待上一条旁路答复完成（Ctrl+C 可取消）".into());
                    return Vec::new();
                }
                let question = match self.popups.last_mut() {
                    Some(Popup::Btw(view)) => view.editor.take(),
                    _ => return Vec::new(),
                };
                match self.submit_btw(question.clone()) {
                    Ok(effects) => effects,
                    Err(error) => {
                        if let Some(Popup::Btw(view)) = self.popups.last_mut() {
                            view.editor.set(&question);
                        }
                        self.hint = Some(error);
                        Vec::new()
                    }
                }
            }
            _ => {
                if let Some(Popup::Btw(view)) = self.popups.last_mut() {
                    view.editor.key(key);
                }
                Vec::new()
            }
        }
    }

    // ---- submitting -------------------------------------------------------

    pub fn submit(&mut self, link: &mut Link) -> Vec<Effect> {
        if let Some(edit) = self.queue_edit.as_ref() {
            if self.editor.is_blank() {
                self.hint = Some(format!(
                    "内容为空 · 删除请用 /drop #{} 或 /queue 按 d，取消请按 Esc",
                    edit.seq
                ));
                return Vec::new();
            }
            if !matches!(link, Link::Ready) {
                if matches!(link, Link::Offline(_)) {
                    *link = Link::Connecting;
                    self.side.push(Effect::Connect);
                }
                self.hint = Some("连接中 · 编辑内容已保留".into());
                return std::mem::take(&mut self.side);
            }
            let Some(session) = self.session.clone() else {
                self.hint = Some("等待会话编号".into());
                return Vec::new();
            };
            let text = self.editor.expanded();
            let images = self.editor.attached();
            let edit = self.queue_edit.take().unwrap();
            self.editor.restore_snapshot(edit.draft);
            let reply = Reply::Edited {
                seq: edit.seq,
                text: text.clone(),
                images: images.clone(),
            };
            let action = if !self.queue_only()
                && edit.kind == InboxKind::Steer
                && self.busy
                && self.turn_id.is_some()
                && edit.turn == self.turn_id
            {
                InboxAction::Steer {
                    session,
                    text,
                    images,
                    turn: self.turn_id.clone().unwrap(),
                    replaces: Some(edit.seq),
                    replace_images: true,
                }
            } else {
                InboxAction::Queue {
                    session,
                    text,
                    images,
                    replaces: Some(edit.seq),
                    preserve_paused: true,
                    replace_images: true,
                }
            };
            return vec![Effect::Send(action, reply)];
        }
        let text = self.editor.expanded();
        if text.trim().is_empty() {
            return Vec::new();
        }
        if let Some(path) = commands::image_path(&text) {
            self.editor.set("");
            self.restore_palette_draft();
            return vec![Effect::AttachImage(path.to_owned())];
        }
        let mut effects = match self.run(&text, link) {
            Ok(effects) => {
                self.editor.take();
                self.restore_palette_draft();
                self.menu_index = 0;
                effects
            }
            Err(error) => {
                self.hint = Some(error);
                Vec::new()
            }
        };
        effects.append(&mut self.side);
        effects
    }

    pub fn open_palette(&mut self) {
        let rows = commands::palette_rows(&self.acp_commands);
        self.show_picker(PickerKind::Palette, "命令面板", rows, 0);
    }

    pub fn restore_palette_draft(&mut self) -> bool {
        let Some(saved) = self.palette_draft.take() else {
            return false;
        };
        self.editor.restore_snapshot(saved);
        self.menu_index = 0;
        true
    }

    // Only explicitly identified pages and read-only actions can run on selection.
    pub fn palette_action(&self, name: &str, link: &Link) -> Result<PaletteAction, &'static str> {
        let parsed = commands::parse(name);
        if let Ok(command) = &parsed {
            if self.busy && !command.runs_during_turn() {
                return Err("等待当前回合结束");
            }
            if command.needs_daemon() && !matches!(link, Link::Ready) {
                return Err("未连接 Daemon");
            }
            match command {
                Command::Close if self.session.is_none() && !self.editor.is_blank() => {
                    return Err("新标签页有未发送草稿");
                }
                Command::Cancel if !self.busy => return Err("没有活动回合"),
                Command::Copy if self.last_answer.is_none() => return Err("没有可复制的答复"),
                Command::Verify(_) if self.latest_assistant_reply().is_none() => {
                    return Err("当前没有可校验的助手回复");
                }
                Command::Expand(_) if !self.cells.iter().any(|c| matches!(c, Cell::Exec(_))) => {
                    return Err("没有可展开的执行记录");
                }
                Command::Watches
                | Command::Schedules
                | Command::Fork(_)
                | Command::Btw(_)
                | Command::Digest { .. }
                | Command::Verify(_)
                | Command::Revert
                    if self.session.is_none() =>
                {
                    return Err("没有活动会话");
                }
                Command::Query(_)
                | Command::Help
                | Command::Version
                | Command::Bots
                | Command::Sessions(_)
                | Command::Agent(_)
                | Command::Board
                | Command::New
                | Command::Terminal
                | Command::Close
                | Command::Settings
                | Command::Login
                | Command::Models { .. }
                | Command::Permissions
                | Command::Trust(None)
                | Command::Watches
                | Command::Schedules
                | Command::Jobs
                | Command::Files
                | Command::Todo
                | Command::Messages
                | Command::Outline
                | Command::Timeline
                | Command::Rewind
                | Command::QueueOpen
                | Command::Btw(BtwCommand::Open)
                | Command::Memory(MemoryCommand::List)
                | Command::Ports(PortsCommand::List)
                | Command::Digest { .. }
                | Command::Verify(_)
                | Command::Trace
                | Command::Attention
                | Command::Diff(_)
                | Command::Copy
                | Command::Expand(_) => return Ok(PaletteAction::Run),
                _ => {}
            }
        }
        if self.queue_edit.is_some() {
            return Err("请先结束队列编辑");
        }
        Ok(PaletteAction::Draft)
    }

    pub fn palette_command(
        &mut self,
        name: &str,
        action: PaletteAction,
        link: &mut Link,
    ) -> Vec<Effect> {
        if matches!(action, PaletteAction::Draft) {
            if self.palette_draft.is_none() {
                self.palette_draft = Some(self.editor.snapshot());
            }
            self.editor.clear();
            self.editor.set(&format!("{name} "));
            self.menu_index = 0;
            self.menu_off = false;
            self.hint = Some("编辑命令 · Enter 提交 · Esc 返回草稿".into());
            return Vec::new();
        }
        self.run(name, link).unwrap_or_else(|error| {
            self.hint = Some(error);
            Vec::new()
        })
    }

    pub fn trigger_schedule_shortcut(&mut self, link: &mut Link) -> Vec<Effect> {
        if self.queue_edit.is_some() {
            self.hint = Some("请先结束队列编辑".into());
            return Vec::new();
        }
        if self.editor.is_blank() {
            let mut effects = self.run("/schedule", link).unwrap_or_else(|error| {
                self.hint = Some(error);
                Vec::new()
            });
            effects.append(&mut self.side);
            return effects;
        }
        if self.session.is_none() {
            self.hint = Some("没有活动会话".into());
            return Vec::new();
        }
        self.show_picker(
            PickerKind::ScheduleSend,
            "定时 / 周期发送",
            popup::schedule_send_rows(),
            0,
        );
        Vec::new()
    }

    fn pick_schedule_send(&mut self, id: &str, link: &mut Link) -> Vec<Effect> {
        if id == "custom" {
            let draft = self.editor.text();
            let trimmed = draft.trim();
            self.queue_edit = None;
            self.editor.set(&format!("/schedule <spec> {trimmed}"));
            self.editor.move_cursor_to(0, "/schedule ".chars().count());
            self.menu_index = 0;
            self.menu_off = true;
            self.hint =
                Some("请修改 <spec>（如 10m、every:30m、\"cron:0 9 * * 1-5\"）后按 Enter".into());
            return Vec::new();
        }
        let Some(&(_, label, Some((kind, spec)))) = popup::SCHEDULE_SEND_PRESETS
            .iter()
            .find(|&&(pid, ..)| pid == id)
        else {
            return Vec::new();
        };
        if !matches!(link, Link::Ready) {
            if matches!(link, Link::Offline(_)) {
                *link = Link::Connecting;
                self.side.push(Effect::Connect);
            }
            self.hint = Some("连接中 · 草稿已保留".into());
            return std::mem::take(&mut self.side);
        }
        let prompt = self.editor.expanded().trim().to_owned();
        if prompt.is_empty() {
            return Vec::new();
        }
        let Some(session) = self.session.clone() else {
            self.hint = Some("没有活动会话".into());
            return Vec::new();
        };
        self.queue_edit = None;
        self.editor.clear();
        self.menu_index = 0;
        self.menu_off = false;
        self.hint = Some(format!("正在添加定时发送（{label}）…"));
        vec![Effect::ScheduleAdd {
            session,
            kind,
            spec: spec.to_owned(),
            prompt: prompt.clone(),
            restore_prompt: Some(prompt),
        }]
    }

    fn run(&mut self, text: &str, link: &mut Link) -> Result<Vec<Effect>, String> {
        let input = text.trim_start();
        let token = input.split_whitespace().next().unwrap_or_default();
        let command = if self.backend.as_deref() == Some("acp") && token == "/acp" {
            let message = input[token.len()..].trim_start();
            if !message.starts_with('/') || message.split_whitespace().next() == Some("/") {
                return Err("用法: /acp /命令 [参数]".into());
            }
            Command::Message(message.to_owned())
        } else if self.acp_commands.iter().any(|(key, _)| key == token) {
            Command::Message(input.to_owned())
        } else {
            commands::parse(text).map_err(|error| error.to_string())?
        };
        if matches!(command, Command::Turn(TurnOp::Compact { .. }))
            && !self.editor.attached().is_empty()
        {
            return Err("压缩不接受图片，请先移除附件".into());
        }
        if self.busy && !command.runs_during_turn() {
            return Err("等待当前回合结束".into());
        }
        if command.needs_daemon() && !matches!(link, Link::Ready) {
            if matches!(link, Link::Offline(_)) {
                *link = Link::Connecting;
                self.side.push(Effect::Connect);
            }
            return Err("连接中 · 草稿已保留".into());
        }
        self.execute_command(command)
    }

    fn execute_command(&mut self, command: Command) -> Result<Vec<Effect>, String> {
        Ok(match command {
            Command::Message(message) => {
                if self.model.is_none() && self.backend.as_deref() != Some("acp") {
                    return self.need_login();
                }
                self.message(message)?
            }
            Command::Turn(op) => {
                self.plain_result = true;
                self.start(op)
            }
            Command::Control(op) => vec![Effect::Control {
                op,
                session: self.session.clone(),
            }],
            Command::Steer(target) => self.direct_target(true, target)?,
            Command::Redirect(target) => self.direct_target(false, target)?,
            Command::Source(seq) => {
                self.jump_cell = Some(
                    self.cells
                        .iter()
                        .rposition(|cell| matches!(cell,Cell::User{seq:Some(n),..} if *n<=seq))
                        .ok_or("未载入该回合")?,
                );
                Vec::new()
            }
            Command::Timeline => {
                let rows = super::archive::timeline(&self.cells, self.running.last());
                let last = rows.len().saturating_sub(1);
                self.show_picker(PickerKind::Outline, "会话时间轴", rows, last);
                Vec::new()
            }
            Command::Jump(number) => {
                let rows = self.outline_rows();
                let row = rows
                    .iter()
                    .rev()
                    .nth(number.checked_sub(1).ok_or("编号从 1 开始")?)
                    .ok_or("没有这个回复编号")?;
                self.pick(PickerKind::Outline, row.id.clone())
            }
            Command::Find(query) => {
                let session = self.session.clone().ok_or("当前还没有会话")?;
                self.start_search(
                    crate::rpc::types::SearchScope {
                        session_id: Some(session),
                        ..Default::default()
                    },
                    query,
                )
            }
            Command::Search(scope, query) => self.start_search(scope, query),
            Command::SearchForum(query) => self.start_forum_search(query),
            Command::Rewind => {
                self.show_picker(
                    PickerKind::Rewind,
                    "重新提问 · 选择回复",
                    self.outline_rows(),
                    0,
                );
                Vec::new()
            }
            Command::Messages => {
                self.open_messages();
                Vec::new()
            }
            Command::Outline => {
                self.open_outline();
                Vec::new()
            }
            Command::Sources => {
                self.open_sources(None);
                Vec::new()
            }
            Command::QueueOpen => {
                self.open_inbox();
                Vec::new()
            }
            Command::QueueEdit { seq, text } => {
                let item = self
                    .inbox
                    .iter()
                    .find(|item| item.seq == seq && !item.delivered)
                    .ok_or_else(|| format!("没有待交付消息 #{seq}"))?;
                if !item.is_editable() {
                    return Err("跨会话/定时消息不支持直接修改".into());
                }
                if !self.queue_only()
                    && item.kind == InboxKind::Steer
                    && self.busy
                    && self.turn_id.is_some()
                    && item.turn == self.turn_id
                {
                    let images = self.editor.attached();
                    self.direct(
                        "steer",
                        text.clone(),
                        Some(seq),
                        images.clone(),
                        false,
                        Reply::Steered {
                            replaces: Some(seq),
                            restore: Some((text, images)),
                        },
                    )?
                } else {
                    self.queue_replace(text, seq, self.editor.attached(), true, false)?
                }
            }
            Command::Requeue { seq, text } => {
                let item = self
                    .inbox
                    .iter()
                    .find(|item| item.seq == seq && !item.delivered)
                    .ok_or_else(|| format!("没有待交付消息 #{seq}"))?;
                if item.can_route && text.is_none() {
                    return self.queue(item.text.clone(), Some(seq), Vec::new());
                }
                if !item.is_editable() {
                    return Err("跨会话/定时消息不支持直接修改或重新排队".into());
                }
                let text = text.unwrap_or_else(|| item.text.clone());
                self.queue_replace(text, seq, self.editor.attached(), false, false)?
            }
            Command::Dequeue(seq) => self.dequeue(seq)?,
            Command::Drop(target) => self.drop_inbox(target)?,
            Command::Images(mode) => vec![Effect::Images(mode)],
            Command::Sidebar(mode) => vec![Effect::Sidebar(mode)],
            Command::Query(Query::Artifacts(arg)) => {
                let trimmed = arg.trim();
                if !trimmed.is_empty() && !trimmed.contains(char::is_whitespace) {
                    vec![Effect::OpenArtifact(trimmed.to_owned())]
                } else {
                    vec![Effect::Query(Query::Artifacts(arg))]
                }
            }
            Command::Query(query) => vec![Effect::Query(query)],
            Command::Review(note) => {
                let session = self.session.clone().ok_or("没有活动会话")?;
                let turn = self.latest_turn_id().ok_or("没有可审阅的回合")?;
                self.hint = Some("正在提交回合审阅…".into());
                vec![Effect::Review {
                    session,
                    turn,
                    note,
                }]
            }
            Command::Trust(set) => vec![Effect::Trust(set)],
            Command::TrustAll(set) => vec![Effect::TrustAll(set)],
            Command::Name(name) => {
                let session = self.session.clone().ok_or("没有活动会话")?;
                vec![Effect::Name { session, name }]
            }
            Command::Archive(target) => {
                let session = target
                    .or_else(|| self.session.clone())
                    .ok_or("没有活动会话")?;
                vec![Effect::Archive {
                    session,
                    archived: true,
                }]
            }
            Command::Unarchive(target) => {
                let session = target
                    .or_else(|| self.session.clone())
                    .ok_or("没有活动会话")?;
                vec![Effect::Archive {
                    session,
                    archived: false,
                }]
            }
            Command::Watches => {
                let session = self.session.clone().ok_or("没有活动会话")?;
                vec![Effect::Watches(session)]
            }
            Command::Todo => {
                self.popups.push(Popup::Todo(TodoEdit::new(&self.todo)));
                Vec::new()
            }
            Command::Plan(None) => vec![Effect::Control {
                op: ControlOp::SetMode(self.mode.toggled()),
                session: self.session.clone(),
            }],
            Command::Plan(Some(prompt)) => {
                if self.busy || self.queue_paused {
                    let mut effects = Vec::new();
                    if self.mode != Mode::Plan {
                        effects.push(Effect::Control {
                            op: ControlOp::SetMode(Mode::Plan),
                            session: self.session.clone(),
                        });
                    }
                    effects.extend(self.queue(prompt, None, self.editor.attached())?);
                    effects
                } else {
                    if self.model.is_none() {
                        return self.need_login();
                    }
                    let images = self.editor.attached();
                    let ensure_mode = (self.mode != Mode::Plan).then_some(Mode::Plan);
                    self.start_with_mode(TurnOp::Message(prompt), images, ensure_mode)
                }
            }
            Command::Permissions => {
                let current = self.effective_permissions();
                let rows = Permissions::PRESETS
                    .iter()
                    .map(|(name, _)| {
                        crate::popup::permissions_row(name, current.preset() == Some(*name))
                    })
                    .collect();
                let selected = Permissions::PRESETS
                    .iter()
                    .position(|(name, _)| current.preset() == Some(*name))
                    .unwrap_or(1);
                self.show_picker(PickerKind::Permissions, "权限", rows, selected);
                Vec::new()
            }
            Command::Schedules => {
                let session = self.session.clone().ok_or("没有活动会话")?;
                vec![Effect::Schedules(session)]
            }
            Command::ScheduleAdd { kind, spec, prompt } => {
                let session = self.session.clone().ok_or("没有活动会话")?;
                vec![Effect::ScheduleAdd {
                    session,
                    kind,
                    spec,
                    prompt,
                    restore_prompt: None,
                }]
            }
            Command::Jobs => {
                self.popups.push(Popup::Jobs(JobsView::new()));
                Vec::new()
            }
            Command::Settings => vec![Effect::Settings],
            Command::Auth(command) => vec![Effect::Login(command)],
            Command::Login => vec![Effect::Providers],
            Command::Models { refresh } => vec![Effect::Models {
                refresh,
                preview: false,
            }],
            Command::Effort => {
                let effort = self.effort.as_deref().unwrap_or("default");
                let state = match self.fast {
                    Some(true) => "开",
                    Some(false) => "关",
                    None if self.backend.as_deref() == Some("acp") => "默认或未声明",
                    None => "未获取",
                };
                let title = format!("effort {effort} · Fast {state}");
                self.notice(title.clone());
                if !self.busy && (self.backend.as_deref() != Some("acp") || self.fast.is_some()) {
                    let rows = [
                        ("default", "恢复默认"),
                        ("on", "开启 Fast（费用由上游决定）"),
                        ("off", "关闭 Fast"),
                    ]
                    .into_iter()
                    .map(|(id, label)| PickerRow {
                        id: id.into(),
                        search: format!("fast {id} {label}"),
                        line: label.into(),
                        group: None,
                    })
                    .collect();
                    self.show_picker(
                        PickerKind::Fast,
                        &title,
                        rows,
                        match self.fast_override {
                            None => 0,
                            Some(true) => 1,
                            Some(false) => 2,
                        },
                    );
                }
                Vec::new()
            }
            Command::Palette => {
                self.open_palette();
                Vec::new()
            }
            Command::Help => {
                let width = commands::COMMANDS
                    .iter()
                    .map(|(name, ..)| name.len())
                    .max()
                    .unwrap_or(0);
                let help = commands::COMMANDS
                    .iter()
                    .map(|(name, text, _)| format!("{name:<width$}  {text}"))
                    .chain(
                        self.acp_commands
                            .iter()
                            .map(|(name, text)| format!("{name:<width$}  {text}")),
                    )
                    .collect::<Vec<_>>()
                    .join("\n");
                self.notice(help);
                Vec::new()
            }
            Command::Version => {
                self.notice(concat!("praxis ", env!("CARGO_PKG_VERSION")));
                Vec::new()
            }
            Command::Quit => vec![Effect::Quit],
            Command::New => vec![Effect::Open(None)],
            Command::Terminal => vec![Effect::NewTerminal],
            Command::Close => vec![Effect::Close],
            Command::Board => vec![Effect::Board],
            Command::Bots => {
                self.picking_bots = true;
                self.sessions_include_archived = false;
                vec![Effect::Sessions]
            }
            Command::Sessions(archived) => {
                self.picking_bots = false;
                self.sessions_include_archived = archived;
                vec![Effect::Sessions]
            }
            Command::Agent(None) => vec![Effect::AgentProfiles],
            Command::Agent(Some(profile)) => vec![Effect::CreateAcpSession(profile)],
            Command::Fork(prompt) => vec![Effect::Fork {
                revert: false,
                target: None,
                session: self.session.clone().ok_or("没有活动会话")?,
                prompt,
                btw_turns: Vec::new(),
                draft: None,
                from_btw: false,
                btw_req_id: None,
            }],
            Command::Btw(cmd) => match cmd {
                BtwCommand::Open => {
                    if self.session.is_none() {
                        return Err("没有活动会话".into());
                    }
                    self.open_btw();
                    Vec::new()
                }
                BtwCommand::Clear => self.clear_btw(),
                BtwCommand::Fork(prompt) => self.promote_btw(prompt)?,
                BtwCommand::Ask(question) => self.submit_btw(question)?,
            },
            Command::Cancel => {
                if !self.busy {
                    return Err("没有活动回合".into());
                }
                self.cancel()
            }
            Command::Copy => {
                let answer = self.last_answer.clone().ok_or("没有可复制的答复")?;
                self.hint = Some("已复制最近一条答复".into());
                vec![Effect::Copy(answer)]
            }
            Command::Expand(n) => {
                // The nth latest execution, at the light level, in a pager
                // that scrolls. The draft in the input stays as it is.
                let width = self.editor.width();
                let lines = self
                    .cells
                    .iter()
                    .rev()
                    .filter_map(|cell| match cell {
                        Cell::Exec(_) => {
                            Some(cell.lines(width, None, super::cell::Detail::Light, false))
                        }
                        _ => None,
                    })
                    .nth(n - 1)
                    .ok_or("没有可展开的执行记录")?;
                let mut pager = Pager::new("执行记录", PagerSource::Lines(lines));
                pager.scroll = usize::MAX;
                self.popups.push(Popup::Pager(pager));
                Vec::new()
            }
            Command::Diff(revision) => {
                let browser = super::diff::Browser::new(revision);
                let request = browser.request.clone();
                self.popups.push(Popup::Pager(Pager::new(
                    "差异",
                    PagerSource::Diff(Box::new(browser)),
                )));
                vec![Effect::Diff(request)]
            }
            Command::OpenFile(target) => vec![Effect::OpenFile(target)],
            Command::PreviewFile(target) => vec![Effect::PreviewFile(target)],
            Command::EditFile(target) => vec![Effect::EditFile(target)],
            Command::Files => vec![Effect::Files],
            Command::Handoff(command) => {
                if matches!(
                    command,
                    HandoffCommand::Create { .. } | HandoffCommand::Open { .. }
                ) && self.session.is_none()
                {
                    return Err("当前还没有会话，请先发送一条消息后再生成交接".into());
                }
                self.hint = Some(match command {
                    HandoffCommand::Create { .. } => "正在生成跨 Agent 交接…".into(),
                    HandoffCommand::Open { .. } => "正在生成交接并打开新会话…".into(),
                    HandoffCommand::Show { .. } => "正在读取交接记录…".into(),
                });
                vec![Effect::Handoff {
                    session: self.session.clone(),
                    command,
                }]
            }
            Command::Memory(command) => vec![Effect::Memory(command)],
            Command::Digest { global } => {
                let session = self.session.clone().ok_or("没有活动会话")?;
                self.hint = Some("正在从当前会话提炼记忆…".into());
                vec![Effect::Digest { session, global }]
            }
            Command::Ports(command) => vec![Effect::Ports {
                session: self.session.clone(),
                command,
            }],
            Command::Advisor { target, question } => {
                let session = self.session.clone().ok_or("没有活动会话")?;
                self.hint = Some("正在准备独立顾问会话…".into());
                vec![Effect::Advisor {
                    session,
                    target,
                    question,
                    default_model: self.model.clone(),
                    default_effort: self.effort.clone(),
                }]
            }
            Command::Verify(focus) => {
                let reply = self
                    .latest_assistant_reply()
                    .ok_or("当前没有可校验的助手回复")?;
                let mut excerpt: String = reply.chars().take(8000).collect();
                if reply.chars().count() > 8000 {
                    excerpt.push_str("\n…（已截断）");
                }
                let mut prompt = String::from(
                    "请对上一条助手回复做只读核查（不要修改任何文件，不要编造未在上下文中观察到的结果）：\n\
                     逐项核对其中引用的所有 `file:line` 路径、符号/函数/类型名、命令与测试结论、以及 URL，\
                     明确区分哪些已在上下文文件内容或工具输出中证实，哪些属于推断、未核验或存在偏差。\n",
                );
                if let Some(focus) = focus.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    prompt.push_str(&format!("重点关注: {focus}\n"));
                }
                prompt.push_str(&format!("\n待核查回复：\n{excerpt}"));
                self.submit_btw(prompt)?
            }
            Command::Trace => {
                let summary = self.format_trace();
                self.notice(summary);
                Vec::new()
            }
            Command::Attention => vec![Effect::Attention],
            Command::Workspace { path, git_init } => {
                self.hint = Some(format!("正在准备工作区 {path}…"));
                vec![Effect::CreateWorkspace { path, git_init }]
            }
            Command::External(command) => vec![match command {
                ExternalCommand::List { source } => Effect::ListExternal(ExternalListParams {
                    source,
                    origin: None,
                }),
                ExternalCommand::Open { source, id } => Effect::ReadExternal(
                    ExternalReadParams {
                        source,
                        id,
                        before: None,
                        limit: None,
                        origin: None,
                    },
                    None,
                ),
                ExternalCommand::Import {
                    source,
                    id,
                    workspace,
                    resume,
                } => Effect::ImportExternal(ExternalImportParams {
                    config: None,
                    source,
                    id,
                    workspace,
                    resume,
                    origin: None,
                }),
            }],
            Command::Star(target_seq) => {
                let (seq, question, answer) = self.star_target(target_seq)?;
                let workspace = self
                    .workspace
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                self.hint = Some("正在收藏回答…".into());
                vec![Effect::FavoriteAnswer {
                    workspace,
                    session_id: self.session.clone(),
                    seq,
                    question,
                    answer,
                }]
            }
            Command::Revert => {
                let session = self.session.clone().ok_or("没有活动会话")?;
                self.plain_result = true;
                self.busy = true;
                self.submitting = true;
                self.turn_started = Some(Instant::now());
                vec![Effect::Undo(session)]
            }
        })
    }

    /// The draft stays; the user chooses an account first.
    fn need_login(&mut self) -> Result<Vec<Effect>, String> {
        self.side.push(Effect::Providers);
        Err("尚未选择模型 · 请先登录".into())
    }

    fn start(&mut self, op: TurnOp) -> Vec<Effect> {
        self.start_with(op, Vec::new())
    }

    fn start_with(&mut self, op: TurnOp, images: Vec<EditorImage>) -> Vec<Effect> {
        self.start_with_mode(op, images, None)
    }

    fn start_with_mode(
        &mut self,
        op: TurnOp,
        images: Vec<EditorImage>,
        ensure_mode: Option<Mode>,
    ) -> Vec<Effect> {
        let mut effects = Vec::new();
        if self.history_window.is_some_and(|w| w.after_truncated) {
            self.history_window = None;
            self.window_events.clear();
            if let Some(session) = self.session.clone() {
                self.reset_conversation();
                self.state_loaded = false;
                self.timeline.scroll = usize::MAX;
                effects.push(Effect::Attach {
                    session,
                    after: 0,
                    snapshot_only: false,
                });
            }
        }
        self.busy = true;
        self.submitting = true;
        self.turn_started = Some(Instant::now());
        self.turn_id = None;
        self.end = None;
        let model = self.session.is_none().then(|| self.model.clone()).flatten();
        effects.push(Effect::Turn {
            op,
            session: self.session.clone(),
            model,
            images,
            ensure_mode,
        });
        effects
    }

    fn message(&mut self, text: String) -> Result<Vec<Effect>, String> {
        let images = self.editor.attached();
        if !self.busy && !self.queue_paused {
            Ok(self.start_with(TurnOp::Message(text), images))
        } else {
            self.queue(text, None, images)
        }
    }

    fn queue_replace(
        &mut self,
        text: String,
        seq: i64,
        images: Vec<EditorImage>,
        preserve_paused: bool,
        replace_images: bool,
    ) -> Result<Vec<Effect>, String> {
        let session = self.session.clone().ok_or("等待会话编号")?;
        Ok(vec![Effect::Send(
            InboxAction::Queue {
                session,
                text: text.clone(),
                images: images.clone(),
                replaces: Some(seq),
                preserve_paused,
                replace_images,
            },
            Reply::Queued {
                text,
                images,
                replaces: Some(seq),
            },
        )])
    }

    fn queue(
        &mut self,
        text: String,
        replaces: Option<i64>,
        images: Vec<EditorImage>,
    ) -> Result<Vec<Effect>, String> {
        let session = self.session.clone().ok_or("等待会话编号")?;
        Ok(vec![Effect::Send(
            InboxAction::Queue {
                session,
                text: text.clone(),
                images: images.clone(),
                replaces,
                preserve_paused: false,
                replace_images: false,
            },
            Reply::Queued {
                text,
                images,
                replaces,
            },
        )])
    }

    fn dequeue(&self, seq: Option<i64>) -> Result<Vec<Effect>, String> {
        let item = match seq {
            Some(seq) => self
                .inbox
                .iter()
                .find(|item| item.seq == seq && !item.delivered)
                .ok_or_else(|| format!("没有待交付消息 #{seq}"))?
                .clone(),
            None => self
                .inbox
                .iter()
                .rev()
                .find(|item| item.is_editable() && item.kind == InboxKind::Queue)
                .or_else(|| self.inbox.iter().rev().find(|item| item.is_editable()))
                .ok_or("没有可取回的待交付消息")?
                .clone(),
        };
        if item.from.is_some() {
            return Err("跨会话/定时消息不支持取回草稿".into());
        }
        let session = self.session.clone().ok_or("没有活动会话")?;
        Ok(vec![Effect::Dismiss {
            session,
            seq: item.seq,
            text: item.text,
            images: item.images,
            restore: true,
        }])
    }

    fn drop_inbox(&self, target: DropTarget) -> Result<Vec<Effect>, String> {
        let session = self.session.clone().ok_or("没有活动会话")?;
        match target {
            DropTarget::All => {
                let items: Vec<InboxItem> = self.editable_inbox().into_iter().cloned().collect();
                if items.is_empty() {
                    return Err("没有可删除的待交付消息".into());
                }
                Ok(items
                    .into_iter()
                    .map(|item| Effect::Dismiss {
                        session: session.clone(),
                        seq: item.seq,
                        text: item.text,
                        images: item.images,
                        restore: false,
                    })
                    .collect())
            }
            DropTarget::Seq(seq) => {
                let item = self
                    .inbox
                    .iter()
                    .find(|item| item.seq == seq && !item.delivered)
                    .ok_or_else(|| format!("没有待交付消息 #{seq}"))?
                    .clone();
                let retained_steer = item.kind == InboxKind::Steer
                    && item
                        .turn
                        .as_deref()
                        .is_some_and(|turn| self.ended_turns.contains(turn));
                if item.from.is_some() && !item.paused && !retained_steer {
                    return Err("跨会话/定时消息不支持直接删除".into());
                }
                Ok(vec![Effect::Dismiss {
                    session,
                    seq: item.seq,
                    text: item.text,
                    images: item.images,
                    restore: false,
                }])
            }
            DropTarget::Latest => {
                let item = self
                    .inbox
                    .iter()
                    .rev()
                    .find(|item| item.is_editable() && item.kind == InboxKind::Queue)
                    .or_else(|| self.inbox.iter().rev().find(|item| item.is_editable()))
                    .ok_or("没有可删除的待交付消息")?
                    .clone();
                Ok(vec![Effect::Dismiss {
                    session,
                    seq: item.seq,
                    text: item.text,
                    images: item.images,
                    restore: false,
                }])
            }
        }
    }

    fn queue_only(&self) -> bool {
        self.backend.as_deref() == Some("acp") && !self.acp_steer
    }

    fn direct_target(&mut self, steer: bool, target: InboxTarget) -> Result<Vec<Effect>, String> {
        let op = if steer { "steer" } else { "redirect" };
        match target {
            InboxTarget::Text(text) => {
                let images = self.editor.attached();
                let reply = if steer {
                    Reply::Steered {
                        replaces: None,
                        restore: Some((text.clone(), images.clone())),
                    }
                } else {
                    Reply::Redirected {
                        replaces: None,
                        restore: Some((text.clone(), images.clone())),
                    }
                };
                self.direct(op, text, None, images, false, reply)
            }
            InboxTarget::Seq(seq) => {
                let item = self
                    .inbox
                    .iter()
                    .find(|item| item.seq == seq && !item.delivered)
                    .ok_or_else(|| format!("没有待交付消息 #{seq}"))?;
                if !item.routable() || (steer && item.can_route && self.queue_only()) {
                    return Err("当前消息或后端不支持此操作".into());
                }
                let text = item.text.clone();
                let reply = if steer {
                    Reply::Steered {
                        replaces: Some(seq),
                        restore: None,
                    }
                } else {
                    Reply::Redirected {
                        replaces: Some(seq),
                        restore: None,
                    }
                };
                self.direct(op, text, Some(seq), Vec::new(), false, reply)
            }
            InboxTarget::Replace { seq, text } => {
                let item = self
                    .inbox
                    .iter()
                    .find(|item| item.seq == seq && !item.delivered)
                    .ok_or_else(|| format!("没有待交付消息 #{seq}"))?;
                if !item.is_editable() {
                    return Err("跨会话/定时消息不支持直接修改或改向".into());
                }
                let images = self.editor.attached();
                let reply = if steer {
                    Reply::Steered {
                        replaces: Some(seq),
                        restore: Some((text.clone(), images.clone())),
                    }
                } else {
                    Reply::Redirected {
                        replaces: Some(seq),
                        restore: Some((text.clone(), images.clone())),
                    }
                };
                self.direct(op, text, Some(seq), images, false, reply)
            }
        }
    }

    /// `/steer` adds to the active turn, `/redirect` replaces it.
    fn direct(
        &mut self,
        op: &str,
        text: String,
        replaces: Option<i64>,
        images: Vec<EditorImage>,
        replace_images: bool,
        reply: Reply,
    ) -> Result<Vec<Effect>, String> {
        if op == "steer" && self.busy && self.queue_only() {
            return self.queue(text, replaces, images);
        }
        let (session, turn) = self
            .session
            .clone()
            .zip(self.turn_id.clone())
            .filter(|_| self.busy)
            .ok_or("没有活动回合 · 直接发送消息")?;
        let action = match op {
            "steer" => InboxAction::Steer {
                session,
                text,
                images,
                turn,
                replaces,
                replace_images,
            },
            _ => InboxAction::Redirect {
                session,
                text,
                images,
                turn,
                replaces,
                replace_images,
            },
        };
        Ok(vec![Effect::Send(action, reply)])
    }

    /// Handle completion of `schedule/add`: record sent prompt on success, or
    /// restore `original_prompt` when the input box is empty on failure.
    pub fn schedule_added(
        &mut self,
        result: Result<String, String>,
        restore_prompt: Option<String>,
    ) {
        match result {
            Ok(text) => {
                if self.hint.as_deref().is_some_and(|h| h.starts_with("正在")) {
                    self.hint = None;
                }
                if let Some(prompt) = restore_prompt {
                    self.editor.remember(&prompt);
                }
                self.notice(text);
            }
            Err(error) => {
                if let Some(prompt) = restore_prompt
                    && self.editor.is_blank()
                {
                    self.editor.set(&prompt);
                }
                self.hint = Some(error);
            }
        }
    }

    /// Handle completion of `schedule/remove`: clear countdown and picker row
    /// only after the daemon confirms deletion succeeded.
    pub fn schedule_removed(&mut self, id: &str, result: Result<(), String>) {
        match result {
            Ok(()) => {
                if self.park_schedule_id.as_deref() == Some(id) {
                    self.parked_until = None;
                    self.park_schedule_id = None;
                }
                let mut emptied = false;
                if let Some(Popup::Picker(picker)) = self.popups.last_mut()
                    && picker.kind == PickerKind::Schedules
                {
                    picker.rows.retain(|row| row.id != id);
                    picker.selected = picker.selected.min(picker.rows.len().saturating_sub(1));
                    emptied = picker.rows.is_empty();
                }
                if emptied {
                    self.popups.pop();
                    self.hint = Some("已删除定时任务（当前无定时任务）".into());
                } else {
                    self.hint = Some("已删除定时任务".into());
                }
            }
            Err(error) => {
                self.hint = Some(format!("删除失败: {error}"));
            }
        }
    }

    /// Handle completion of `schedule/cancelWait`: only remove a row and clear
    /// the quota-park countdown when the daemon actually cancelled a wait.
    /// Returns the session to refresh the schedule list when it did not.
    pub fn schedule_wait_cancelled(
        &mut self,
        selected_id: &str,
        result: Result<crate::rpc::types::ScheduleCancelWaitResult, String>,
    ) -> Option<String> {
        match result {
            Ok(result) if result.cancelled => {
                let id = result.schedule_id.as_deref().unwrap_or(selected_id);
                self.parked_until = None;
                self.park_schedule_id = None;
                let mut emptied = false;
                if let Some(Popup::Picker(picker)) = self.popups.last_mut()
                    && picker.kind == PickerKind::Schedules
                {
                    picker.rows.retain(|row| row.id != id);
                    picker.selected = picker.selected.min(picker.rows.len().saturating_sub(1));
                    emptied = picker.rows.is_empty();
                }
                if emptied {
                    self.popups.pop();
                    self.hint = Some("已取消限流恢复等待（当前无定时任务）".into());
                } else {
                    self.hint = Some("已取消限流恢复等待".into());
                }
                None
            }
            Ok(_) => {
                self.hint = Some("当前没有可取消的限流恢复等待".into());
                self.session.clone()
            }
            Err(error) => {
                self.hint = Some(format!("取消限流恢复等待失败: {error}"));
                None
            }
        }
    }
}

fn todo_inputs(items: &[TodoItem]) -> Vec<TodoInput> {
    items.iter().map(TodoInput::from).collect()
}

fn sender_label(payload: &Value) -> Option<String> {
    let id = payload["from"].as_str()?;
    let label = match id.split_once(':') {
        Some(("schedule", _)) => "定时任务",
        Some(("job", _)) => "后台任务",
        Some(("watch", _)) => "订阅通知",
        Some(("remote", _)) => "远程 Agent",
        _ if id == "auto" => return Some("自动继续".into()),
        _ => "Agent",
    };
    let name = payload["from_name"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or(id);
    Some(format!(
        "{label} · {}",
        name.chars().take(20).collect::<String>()
    ))
}

/// The channel a message came from, when it did not come from a terminal.
fn origin(payload: &Value) -> Option<String> {
    payload["origin"]["channel"].as_str().map(str::to_owned)
}

fn is_refine_request(text: &str) -> bool {
    text.starts_with("Refine the project memory of this session.")
        || text.starts_with("Refine the global memory of this session.")
}

fn mention_rank(candidate: &str, needle: &str) -> Option<u8> {
    let lower = candidate.to_ascii_lowercase();
    if lower.starts_with(needle) {
        return Some(0);
    }
    if lower
        .split(['/', '-', '_', '.', ' '])
        .any(|seg| seg.starts_with(needle))
    {
        return Some(1);
    }
    if lower.contains(needle) {
        return Some(2);
    }
    is_subsequence(&lower, needle).then_some(3)
}

fn is_subsequence(haystack: &str, needle: &str) -> bool {
    let mut chars = needle.chars();
    let Some(mut target) = chars.next() else {
        return true;
    };
    for ch in haystack.chars() {
        if ch == target {
            match chars.next() {
                Some(next) => target = next,
                None => return true,
            }
        }
    }
    false
}
