//! The event loop. It owns the terminal and the daemon RPC connection, turns
//! terminal events and RPC notifications into state changes, and runs the effects
//! the state asks for.

#[cfg(feature = "local")]
use super::popup::{Field, Form, FormKind};
use super::{
    app::{App, Effects, Selection},
    commands::{HandoffCommand, MemoryCommand, PortsCommand, Query},
    editor::EditorImage,
    popup::{self, JobRequest, JobUpdate, PickerKind, Popup, SessionInfo},
    state::{Effect, HistoryWindowMode, InboxAction, Reply, WorkerConfig},
    term::Term,
    theme, vector_diagram, view,
};
use crate::{
    ControlOp, Result, TurnOp, images,
    rpc::{
        client::{RpcClient, RpcClientError, RpcTarget, rpc_error, rpc_error_code, watch_to_event},
        format as rpc_format,
        types::{
            AgentProfileInfo, AgentsProfilesParams, AgentsProfilesResult, ArtifactReadResult,
            ArtifactsReadParams, AuthStatusParams, AuthStatusResult, ConfigShowParams,
            ControlApplyParams, ControlApplyResult, DaemonStatusResult, DecisionAnswerParams,
            DecisionAnswerResult, DecisionGetParams, DecisionGetResult, DoctorRunParams,
            ExternalImportResult, ExternalListResult, ExternalMessage, ExternalReadResult,
            ForumFavoriteParams, ForumFavoriteResult, ForumGetParams, ForumGetResult,
            ForumListParams, ForumListResult, ForwardedPortInfo, GoalBlockInfo, HandoffFormat,
            HandoffResult, ImageInput, InboxDismissParams, InboxDismissResult, InboxQueueParams,
            InboxQueueResult, InboxRedirectParams, InboxRedirectResult, InboxSteerParams,
            InboxSteerResult, JobsGetParams, JobsListParams, JobsListResult, JobsStopParams,
            MemoryCreateParams, MemoryDeleteResult, MemoryDigestParams, MemoryDigestResult,
            MemoryIdParams, MemoryInfo, MemoryListParams, MemoryListResult, MemorySearchParams,
            MemorySearchResult, MemorySetSettingsParams, MemorySettingsInfo, MemoryUpdateParams,
            ModelsListParams, PortsForwardParams, PortsIdParams, PortsListParams, PortsListResult,
            QuotaSnapshot, ScheduleAddParams, ScheduleCancelWaitParams, ScheduleCancelWaitResult,
            ScheduleInfo, ScheduleListParams, ScheduleListResult, ScheduleRemoveParams,
            ScheduleRunsParams, ScheduleRunsResult, SessionArchiveParams, SessionArchiveResult,
            SessionBlobParams, SessionBlobResult, SessionBtwCancelParams, SessionBtwNotification,
            SessionBtwParams, SessionCreateParams, SessionCreateResult, SessionForkParams,
            SessionForkResult, SessionHandoffParams, SessionHandoffReadParams,
            SessionHistoryAroundParams, SessionHistoryAroundResult, SessionHistoryPageParams,
            SessionHistoryPageResult, SessionHistoryParams, SessionHistoryResult, SessionIdParams,
            SessionNameParams, SessionNameResult, SessionNotification, SessionRevertResult,
            SessionReviewParams, SessionRunState, SessionSummary, SessionWatchesParams,
            SessionWatchesResult, SessionsListParams, SessionsListResult, TerminalCloseParams,
            TerminalCreateParams, TerminalInfo, TerminalListParams, TerminalListResult,
            TerminalOutputNotification, TerminalResizeParams, TerminalSubscribeParams,
            TerminalWriteParams, TrustStatusKind, TurnCancelParams, TurnCancelResult,
            TurnStartParams, TurnStartResult, WatchNotification, WorkspaceCompleteParams,
            WorkspaceCompleteResult, WorkspaceConfigParams, WorkspaceCreateParams,
            WorkspaceCreateResult, WorkspaceDiffParams, WorkspaceDiffResult,
            WorkspaceFileReadParams, WorkspaceFileReadResult, WorkspaceFileWriteParams,
            WorkspaceFileWriteResult, WorkspaceGitResult, WorkspaceTrustParams,
            WorkspaceTrustResult,
        },
    },
    schedule::format_local,
};
#[cfg(feature = "local")]
use crate::{
    auth::{AuthCommand, AuthMethod, AuthStore},
    config::{self, Config},
};
use base64::Engine as _;
use crossterm::{
    cursor::{Hide, Show},
    event::{
        DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
        Event, EventStream, KeyCode, KeyEventKind, KeyModifiers, KeyboardEnhancementFlags,
        PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
    },
    execute,
    terminal::{
        EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
        supports_keyboard_enhancement,
    },
};
use futures_util::StreamExt;
use ratatui::{backend::CrosstermBackend, layout::Size};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    io::{self, BufWriter, Stdout, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
    task::AbortHandle,
};

const FRAME: Duration = Duration::from_millis(16);
const TICK: Duration = Duration::from_millis(100);
const RESIZE: Duration = Duration::from_millis(75);
const SECOND: Duration = Duration::from_secs(1);
/// How long the watch of the workspace waits before it tries the daemon again.
const RETRY: Duration = Duration::from_millis(500);

type BoardData = (
    Vec<praxis_store::BoardSession>,
    Vec<(String, Option<String>)>,
    Vec<(String, GoalBlockInfo)>,
    HashSet<String>,
);

type InboxWork = (u64, RpcTarget, Option<Arc<RpcClient>>, InboxAction, Reply);

enum PtyWork {
    Write {
        target: RpcTarget,
        client: Option<Arc<RpcClient>>,
        terminal_id: String,
        data: Vec<u8>,
    },
    Resize {
        target: RpcTarget,
        client: Option<Arc<RpcClient>>,
        terminal_id: String,
        cols: u16,
        rows: u16,
    },
}

pub(super) struct StatusOverview {
    pub daemon: DaemonStatusResult,
    pub show: Option<Value>,
    pub usage: Option<Value>,
    pub context: Option<Value>,
    pub mcp: Option<Value>,
    pub quotas: Vec<QuotaSnapshot>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DeltaKind {
    Text,
    Reasoning,
    ToolCall,
}

/// What the answer worker learned from `decision/answer` and `decision/get`.
enum AnswerOutcome {
    Answered,
    Moot,
    Reconciled { session: String, payload: Value },
    Unconfirmed,
}

enum Msg {
    /// An image file of the full-screen timeline; empty when it could not be had.
    Image(String, Option<image::DynamicImage>),
    ImageAttached(u64, std::result::Result<Option<ImageInput>, String>),
    DiagramDone(vector_diagram::DiagramResult),
    WatchReady(Arc<RpcClient>, Vec<SessionSummary>),
    SubState {
        progress: Option<Box<crate::rpc::types::TurnProgress>>,
        tab: u64,
        session: String,
        events: Vec<praxis_store::Event>,
        busy: bool,
        turn_id: Option<String>,
        model: Option<String>,
        effort: Option<String>,
    },
    SubEvent(u64, String, praxis_store::Event),
    /// Effective session settings and capabilities from session/show.
    SessionSynced(u64, String, Value),
    /// A live piece of the reply.
    SubDelta(u64, String, Option<String>, String, DeltaKind),
    SubClosed(u64, String, u64),
    Resubscribe(u64, String),
    TurnAccepted(u64, u64, TurnStartResult),
    UndoDone(u64, u64, std::result::Result<String, String>),
    Ended(u64, u64, Option<String>, Option<(String, Vec<EditorImage>)>),
    Watched {
        session: String,
        title: Option<String>,
        backlog: bool,
        event: praxis_store::Event,
    },
    CaughtUp(Vec<SessionSummary>, i64),
    /// `/name` succeeded: the session and the name now stored.
    Renamed(String, String),
    /// `/archive` or `/unarchive` completed, with an optional fresh `sessions/list`.
    Archived(
        u64,
        std::result::Result<(String, bool, Option<Vec<SessionSummary>>), String>,
    ),
    Moot(String),
    Reconciled {
        session: String,
        payload: Value,
    },
    Reply(u64, Reply, std::result::Result<Value, String>),
    Dismissed {
        tab: u64,
        seq: i64,
        text: String,
        restore: bool,
        images: std::result::Result<Vec<crate::rpc::types::ImageInput>, String>,
    },
    Ready(std::result::Result<(), String>),
    #[allow(clippy::type_complexity)]
    Control(
        u64,
        std::result::Result<(ControlOp, String, Option<(String, Option<String>)>), String>,
    ),
    SearchDone(
        u64,
        crate::rpc::types::SessionSearchParams,
        std::result::Result<crate::rpc::types::SessionSearchResult, String>,
    ),
    HitDone(
        u64,
        crate::rpc::types::SearchHit,
        std::result::Result<crate::rpc::types::SessionEvent, String>,
    ),
    ForumSearchDone(
        u64,
        String,
        usize,
        std::result::Result<ForumListResult, String>,
    ),
    ForumPostDone(u64, u64, std::result::Result<ForumGetResult, String>),
    WorkspaceCreated(u64, std::result::Result<WorkspaceCreateResult, String>),
    ExternalListed(u64, String, std::result::Result<ExternalListResult, String>),
    ExternalRead(
        u64,
        Option<Arc<()>>,
        std::result::Result<ExternalReadResult, String>,
    ),
    ExternalImported(u64, bool, std::result::Result<ExternalImportResult, String>),
    FavoriteDone(u64, std::result::Result<ForumFavoriteResult, String>),
    #[allow(clippy::type_complexity)]
    HistoryWindowLoaded(
        u64,
        String,
        HistoryWindowMode,
        std::result::Result<(Vec<praxis_store::Event>, bool, bool), String>,
    ),
    QueryDone(u64, std::result::Result<String, String>),
    HandoffDone {
        tab: u64,
        result: std::result::Result<
            (HandoffResult, Option<std::result::Result<String, String>>),
            String,
        >,
    },
    #[allow(clippy::type_complexity)]
    SessionOpened {
        tab: u64,
        result: std::result::Result<
            (
                SessionCreateResult,
                TurnStartResult,
                Option<String>,
                bool,
                Option<String>,
            ),
            String,
        >,
    },
    StatusDone(u64, std::result::Result<Box<StatusOverview>, String>),
    /// The trust of the project, and whether it was just set.
    TrustDone(u64, bool, std::result::Result<WorkspaceTrustResult, String>),
    AgentProfilesDone(u64, std::result::Result<Vec<AgentProfileInfo>, String>),
    AcpSessionCreated(
        u64,
        String,
        std::result::Result<SessionCreateResult, String>,
    ),
    #[allow(clippy::type_complexity)]
    SessionsDone(
        u64,
        Option<Arc<()>>,
        std::result::Result<SessionPickerData, String>,
    ),
    ModelsDone(
        u64,
        bool,
        std::result::Result<(Vec<popup::PickerRow>, usize), String>,
    ),
    SchedulesDone(
        u64,
        std::result::Result<(Vec<ScheduleInfo>, ScheduleRunsResult), String>,
    ),
    ScheduleAdded(u64, std::result::Result<String, String>, Option<String>),
    ScheduleRemoved(u64, String, std::result::Result<(), String>),
    ScheduleWaitCancelled(
        u64,
        String,
        std::result::Result<ScheduleCancelWaitResult, String>,
    ),
    #[cfg(feature = "local")]
    ProvidersDone(std::result::Result<Vec<popup::PickerRow>, String>),
    ForkDone {
        revert: bool,
        source_tab: u64,
        result: std::result::Result<(SessionForkResult, Vec<EditorImage>), String>,
        prompt: Option<String>,
        draft: Option<String>,
        from_btw: bool,
        btw_req_id: Option<u64>,
    },
    JobsDone(u64, u64, std::result::Result<JobUpdate, String>),
    BtwDelta(u64, u64, String),
    BtwReset(u64, u64),
    BtwCancelled(u64, u64),
    BtwDone(u64, u64, std::result::Result<String, String>),
    PreviewDone(
        Arc<()>,
        std::result::Result<SessionHistoryPageResult, String>,
    ),
    PeekDone(
        String,
        std::result::Result<(Selection, Vec<praxis_store::Event>, Option<String>), String>,
    ),
    BoardDone(std::result::Result<BoardData, String>),
    DiffDone(
        u64,
        super::diff::Request,
        std::result::Result<Box<WorkspaceDiffResult>, String>,
    ),
    FileReadDone {
        id: u64,
        epoch: u64,
        base_edit_gen: u64,
        fallback: Option<String>,
        fallback_line: Option<usize>,
        workspace: String,
        result: std::result::Result<WorkspaceFileReadResult, (Option<String>, String)>,
    },
    FileWriteDone {
        id: u64,
        epoch: u64,
        result: std::result::Result<WorkspaceFileWriteResult, (Option<String>, String)>,
    },
    FileExportDone(std::result::Result<WorkspaceFileWriteResult, String>),
    DocImageDone {
        id: u64,
        epoch: u64,
        image_gen: u64,
        path: String,
        result: std::result::Result<(crate::images::ImageRef, image::DynamicImage), String>,
    },
    ArtifactReadDone {
        id: u64,
        epoch: u64,
        result: std::result::Result<super::files::ArtifactReadPayload, String>,
    },
    CompleteDone(u64, String, Vec<String>),
    /// What the user has to open or type in the browser to log in.
    #[cfg(feature = "local")]
    LoginPrompt(String),
    /// A login ended; the provider it was for, when there is one.
    #[cfg(feature = "local")]
    LoginDone(Option<String>, std::result::Result<String, String>),
    AnswerFailed(String, String),
    Hint(String),
    /// The git branch of the workspace.
    Branch(PathBuf, WorkspaceGitResult),
    McpCount(PathBuf, usize, usize),
    SkillsLoaded(PathBuf, Vec<(String, String)>),
    WorkspaceFilesLoaded(PathBuf, Vec<String>),
    TerminalOpened {
        tab_id: u64,
        info: TerminalInfo,
    },
    TerminalOpenFailed {
        tab_id: u64,
        error: String,
    },
    TerminalDisconnected {
        tab_id: u64,
        sub_id: u64,
        error: String,
    },
    TerminalsSynced {
        targets: Vec<(u64, String)>,
        result: std::result::Result<Vec<TerminalInfo>, String>,
    },
    TerminalOutput {
        tab_id: u64,
        notif: TerminalOutputNotification,
    },
    Quit,
}

struct BtwTask {
    req_id: u64,
    session_id: String,
    request_id: String,
    handle: AbortHandle,
}

struct Driver {
    app: App,
    target: RpcTarget,
    client: Option<Arc<RpcClient>>,
    tab_subs: HashMap<u64, (String, u64, AbortHandle)>,
    terminal_subs: HashMap<u64, (String, u64, AbortHandle)>,
    next_sub_id: u64,
    btw_tasks: HashMap<u64, BtwTask>,
    tabs_restored: bool,
    tabs_path: Option<PathBuf>,
    inbox_tx: UnboundedSender<InboxWork>,
    pty_tx: UnboundedSender<PtyWork>,
    term: Term<BufWriter<Stdout>>,
    alt: Option<ratatui::Terminal<CrosstermBackend<Stdout>>>,
    tx: UnboundedSender<Msg>,
    rx: UnboundedReceiver<Msg>,
    /// The number of the last worker started; each tab keeps its own.
    generation: u64,
    /// The login that runs in the background; Esc stops it.
    login: Option<AbortHandle>,
    dirty: bool,
    last_draw: Instant,
    resize: Option<Instant>,
    deferred_reflow: bool,
    /// The draft to edit in an external editor, once the event loop is idle.
    editing: Option<String>,
    diagram_tx: Option<vector_diagram::DiagramSender>,
    tabs_save_seq: Arc<AtomicU64>,
}

pub enum RemoteChoice {
    Workspace(String),
    Session {
        workspace: String,
        session_id: String,
    },
}

/// Ask which remote workspace or session to open when `--remote` starts the TUI
/// without `--workspace` or `--session`.
pub fn pick_remote_target(
    host: &str,
    workspaces: &[(String, usize)],
    sessions: &[SessionSummary],
    theme_mode: crate::config::TuiTheme,
) -> Result<Option<RemoteChoice>> {
    theme::init(theme_mode);
    let mut session_workspaces = HashMap::new();
    let mut rows: Vec<popup::PickerRow> = workspaces
        .iter()
        .map(|(path, count)| popup::workspace_row(path, *count))
        .collect();
    for s in sessions.iter().rev() {
        if s.parent.is_some() && !s.waiting && s.unread_count == 0 {
            continue;
        }
        session_workspaces.insert(s.session_id.clone(), s.workspace.clone());
        rows.push(popup::session_row(&SessionInfo {
            id: s.session_id.clone(),
            name: s.name.clone(),
            title: if s.title.is_empty() {
                "（空会话）".into()
            } else {
                s.title.clone()
            },
            workspace: s.workspace.clone(),
            busy: s.state == SessionRunState::Running,
            waiting: s.waiting,
            failed: s.failed,
            unread_count: s.unread_count,
            pending: s.pending,
            children: s.children,
            backend: s.backend.clone(),
            backend_profile: s.backend_profile.clone(),
            archived: s.archived_at.is_some(),
        }));
    }
    let base_rows = rows;
    let mut picker = popup::Picker {
        kind: PickerKind::Remote,
        title: format!("远端 · {host}"),
        rows: base_rows.clone(),
        filter: String::new(),
        selected: 0,
        page: std::cell::Cell::new(10),
        preview: Default::default(),
        instance: Default::default(),
        cache: Default::default(),
    };
    install_panic_restore_hook();
    enable_raw_mode()?;
    TERMINAL_ACTIVE.store(true, Ordering::Relaxed);
    let _guard = Guard;
    ALT.store(true, Ordering::Relaxed);
    execute!(io::stdout(), EnterAlternateScreen, Hide)?;
    let mut terminal = ratatui::Terminal::new(CrosstermBackend::new(io::stdout()))?;
    loop {
        terminal.draw(|frame| {
            view::draw_picker(
                &picker,
                frame.area(),
                frame.buffer_mut(),
                Some(
                    "↑↓ 选择 · PgUp/PgDn 翻页 · 输入过滤或远端路径 (/ 或 ~) · Enter 确认 · Esc 取消",
                ),
            );
        })?;
        let Event::Key(key) = crossterm::event::read()? else {
            continue;
        };
        if !matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) {
            continue;
        }
        match key.code {
            KeyCode::Esc => return Ok(None),
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                return Ok(None);
            }
            KeyCode::Up => picker.step(false),
            KeyCode::Down => picker.step(true),
            KeyCode::PageUp | KeyCode::PageDown => picker.turn(key.code == KeyCode::PageDown),
            KeyCode::Enter => {
                if let Some(row) = picker.current() {
                    if let Some(ws) = row.id.strip_prefix("workspace:") {
                        return Ok(Some(RemoteChoice::Workspace(ws.to_owned())));
                    }
                    if let Some(ws) = session_workspaces.get(&row.id) {
                        return Ok(Some(RemoteChoice::Session {
                            workspace: ws.clone(),
                            session_id: row.id.clone(),
                        }));
                    }
                }
            }
            _ => {
                if picker.filter_key(key) {
                    let raw = picker.filter.trim();
                    let target_id = format!("workspace:{raw}");
                    if (raw.starts_with('/') || raw.starts_with('~'))
                        && !base_rows.iter().any(|r| r.id == target_id)
                    {
                        picker.rows = std::iter::once(popup::remote_path_row(raw))
                            .chain(base_rows.iter().cloned())
                            .collect();
                    } else {
                        picker.rows = base_rows.clone();
                    }
                }
            }
        }
    }
}

pub fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

#[allow(clippy::too_many_arguments)]
pub fn resume_command(
    program: &str,
    chat: bool,
    session_id: &str,
    workspace: &Path,
    remote: Option<&str>,
    config: Option<&Path>,
    state_dir: Option<&Path>,
    model: Option<&str>,
) -> Option<String> {
    let session_id = session_id.trim();
    if session_id.is_empty() {
        return None;
    }
    let mut parts = vec![program.to_owned()];
    if chat {
        parts.push("chat".to_owned());
    }
    parts.push("--session".to_owned());
    parts.push(shell_quote(session_id));
    if let Some(host) = remote.filter(|h| !h.is_empty()) {
        parts.push("--remote".to_owned());
        parts.push(shell_quote(host));
    }
    let ws = workspace.to_string_lossy();
    if !ws.is_empty() {
        parts.push("--workspace".to_owned());
        parts.push(shell_quote(&ws));
    }
    if let Some(cfg) = config {
        let cfg = cfg.to_string_lossy();
        if !cfg.is_empty() {
            parts.push("--config".to_owned());
            parts.push(shell_quote(&cfg));
        }
    }
    if remote.is_none()
        && let Some(dir) = state_dir
    {
        let dir = dir.to_string_lossy();
        if !dir.is_empty() {
            parts.push("--state-dir".to_owned());
            parts.push(shell_quote(&dir));
        }
    }
    if let Some(model) = model.filter(|m| !m.is_empty()) {
        parts.push("--model".to_owned());
        parts.push(shell_quote(model));
    }
    Some(parts.join(" "))
}

pub fn quick_resume_command(
    session_id: &str,
    workspace: &Path,
    remote: Option<&str>,
    config: Option<&Path>,
    state_dir: Option<&Path>,
    model: Option<&str>,
) -> Option<String> {
    resume_command(
        "praxis", true, session_id, workspace, remote, config, state_dir, model,
    )
}

/// Run the interactive terminal front end. Returns the active session ID on
/// exit when one exists.
pub fn run(
    target: RpcTarget,
    cfg: WorkerConfig,
    density: crate::config::Density,
    client: Option<Arc<RpcClient>>,
    session: Option<String>,
    first_message: Option<String>,
) -> Result<(Option<String>, bool)> {
    run_inner(target, cfg, density, client, session, first_message, None)
}

/// Run the standalone file workbench without attaching or creating any session.
pub fn run_open(
    target: RpcTarget,
    cfg: WorkerConfig,
    density: crate::config::Density,
    client: Arc<RpcClient>,
    path: String,
    preview: bool,
) -> Result<()> {
    let _ = run_inner(
        target,
        cfg,
        density,
        Some(client),
        None,
        None,
        Some((path, preview)),
    )?;
    Ok(())
}

fn run_inner(
    target: RpcTarget,
    cfg: WorkerConfig,
    density: crate::config::Density,
    client: Option<Arc<RpcClient>>,
    session: Option<String>,
    first_message: Option<String>,
    open_only: Option<(String, bool)>,
) -> Result<(Option<String>, bool)> {
    let standalone = open_only.is_some();
    #[cfg(feature = "local")]
    if !target.is_remote() && !standalone {
        crate::config::refresh_models_background(cfg.state_dir.clone());
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let initial_sessions: Vec<SessionSummary> = if standalone {
        Vec::new()
    } else {
        match &client {
            Some(client) => runtime
                .block_on(client.sessions_list(SessionsListParams {
                    workspace: Some(cfg.workspace.to_string_lossy().into_owned()),
                    all: Some(true),
                    include_archived: None,
                    config: None,
                    origin: None,
                }))
                .map(|list| list.sessions)
                .unwrap_or_default(),
            None => Vec::new(),
        }
    };

    let model = cfg.model.clone();
    let effort = cfg.effort.clone();
    let mut app = App::new(cfg, model, effort);
    app.density = density;
    app.standalone = standalone;
    let tabs_path = tabs_path(&app.cfg);
    if !standalone {
        app.sync_sessions(&initial_sessions, true);
    }
    install_panic_restore_hook();
    TERMINAL_ACTIVE.store(true, Ordering::Relaxed);
    let _guard = Guard;
    theme::init(app.cfg.theme);
    let (width, height, top) = setup(!app.cfg.fullscreen)?;
    app.layout.screen_width = width;
    app.layout.screen_height = height;
    if app.cfg.fullscreen {
        app.pictures.detect(app.cfg.images);
    }
    let (tx, rx) = unbounded_channel();
    // SIGTERM and SIGHUP end the terminal the way Ctrl+Q does, so the screen
    // and the modes are given back.
    #[cfg(unix)]
    {
        let mut signals = signal_hook::iterator::Signals::new([
            signal_hook::consts::SIGTERM,
            signal_hook::consts::SIGHUP,
        ])?;
        let signalled = tx.clone();
        std::thread::spawn(move || {
            if signals.forever().next().is_some() {
                let _ = signalled.send(Msg::Quit);
            }
        });
    }
    #[cfg(not(unix))]
    {
        let signalled = tx.clone();
        runtime.spawn(async move {
            if tokio::signal::ctrl_c().await.is_ok() {
                let _ = signalled.send(Msg::Quit);
            }
        });
    }
    let (inbox_tx, mut inbox_rx) = unbounded_channel::<InboxWork>();
    let inbox_msg_tx = tx.clone();
    let inbox_cfg = app.cfg.clone();
    let inbox_handle = runtime.spawn(async move {
        while let Some((tab, target, existing, action, reply)) = inbox_rx.recv().await {
            let result = send_inbox(&target, existing, &inbox_cfg, action).await;
            let _ = inbox_msg_tx.send(Msg::Reply(tab, reply, result));
        }
    });
    let (pty_tx, mut pty_rx) = unbounded_channel::<PtyWork>();
    let pty_handle = runtime.spawn(async move {
        while let Some(work) = pty_rx.recv().await {
            match work {
                PtyWork::Write {
                    target,
                    client,
                    terminal_id,
                    data,
                } => {
                    if let Ok(client) = rpc_connect(&target, client).await {
                        let data_base64 = base64::engine::general_purpose::STANDARD.encode(&data);
                        if let Err(err) = client
                            .request::<_, crate::rpc::types::EmptyResult>(
                                "terminal/write",
                                TerminalWriteParams {
                                    terminal_id,
                                    data_base64,
                                    origin: None,
                                },
                            )
                            .await
                        {
                            tracing::warn!(error = %rpc_error(err), "terminal/write failed");
                        }
                    }
                }
                PtyWork::Resize {
                    target,
                    client,
                    terminal_id,
                    cols,
                    rows,
                } => {
                    if let Ok(client) = rpc_connect(&target, client).await
                        && let Err(err) = client
                            .request::<_, crate::rpc::types::EmptyResult>(
                                "terminal/resize",
                                TerminalResizeParams {
                                    terminal_id,
                                    cols,
                                    rows,
                                    origin: None,
                                },
                            )
                            .await
                    {
                        tracing::warn!(error = %rpc_error(err), "terminal/resize failed");
                    }
                }
            }
        }
    });
    let watch_handle = (!standalone).then(|| {
        runtime.spawn(watch_loop(
            tx.clone(),
            target.clone(),
            app.cfg.workspace.to_string_lossy().into_owned(),
        ))
    });
    let tabs_restored = standalone || client.is_some();
    let mut driver = Driver {
        app,
        target,
        client,
        tab_subs: HashMap::new(),
        terminal_subs: HashMap::new(),
        next_sub_id: 0,
        btw_tasks: HashMap::new(),
        tabs_restored,
        tabs_path,
        inbox_tx,
        pty_tx,
        term: Term::new(
            BufWriter::with_capacity(1 << 16, io::stdout()),
            Size::new(width, height),
            top,
        ),
        alt: None,
        tx,
        rx,
        generation: 0,
        login: None,
        dirty: true,
        last_draw: Instant::now() - FRAME,
        resize: None,
        deferred_reflow: false,
        editing: None,
        diagram_tx: None,
        tabs_save_seq: Arc::new(AtomicU64::new(0)),
    };
    let _enter = runtime.enter();
    if let Some((path, preview)) = open_only {
        driver.app.link = super::state::Link::Ready;
        let effects = if preview {
            driver.app.open_file_peek(&path)
        } else {
            driver.app.open_file(&path)
        };
        driver.effects(effects);
        driver.refresh_workspace_files();
    } else {
        let known: HashSet<String> = initial_sessions
            .iter()
            .map(|s| s.session_id.clone())
            .collect();
        driver.restore(session, first_message, &known);
        driver.app.reflow = false;
        if driver.client.is_some() {
            driver.effects(vec![(driver.app.id, Effect::Connect)]);
        }
    }
    drop(_enter);
    let outcome = runtime.block_on(driver.run());
    let open_terminals: Vec<String> = driver
        .app
        .terminals
        .iter()
        .filter_map(|t| t.terminal_id.clone())
        .collect();
    if !open_terminals.is_empty() {
        let (target, client) = driver.rpc_slot();
        runtime.block_on(async move {
            let _ = tokio::time::timeout(Duration::from_millis(1500), async move {
                if let Ok(client) = rpc_connect(&target, client).await {
                    let mut set = tokio::task::JoinSet::new();
                    for terminal_id in open_terminals {
                        let client = Arc::clone(&client);
                        set.spawn(async move {
                            let _ = client
                                .request::<_, crate::rpc::types::EmptyResult>(
                                    "terminal/close",
                                    TerminalCloseParams {
                                        terminal_id,
                                        origin: None,
                                    },
                                )
                                .await;
                        });
                    }
                    while set.join_next().await.is_some() {}
                }
            })
            .await;
        });
    }
    if let Some(handle) = watch_handle {
        handle.abort();
    }
    inbox_handle.abort();
    pty_handle.abort();
    for (_, (_, _, handle)) in driver.tab_subs.drain() {
        handle.abort();
    }
    for (_, (_, _, handle)) in driver.terminal_subs.drain() {
        handle.abort();
    }
    driver.alt = None;
    leave_alt();
    let _ = driver.term.finish();
    let session_id = driver
        .app
        .session
        .clone()
        .filter(|id| !id.trim().is_empty());
    let busy = driver.app.busy;
    drop(driver);
    drop(_guard);
    outcome.map(|()| (session_id, busy))
}

/// Whether the keyboard protocol was pushed, and whether a full-screen view
/// holds the alternate screen. `restore` undoes both, also from the panic hook.
static TERMINAL_ACTIVE: AtomicBool = AtomicBool::new(false);
static KITTY: AtomicBool = AtomicBool::new(false);
static ALT_KITTY: AtomicBool = AtomicBool::new(false);
static ALT: AtomicBool = AtomicBool::new(false);

fn install_panic_restore_hook() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if TERMINAL_ACTIVE.swap(false, Ordering::Relaxed) {
                restore();
            }
            hook(info);
        }));
    });
}

/// Raw mode, bracketed paste and, where the terminal has it, the keyboard
/// protocol that tells Shift+Enter from Enter. Returns the size and the row
/// the cursor is on.
fn setup(query_cursor: bool) -> Result<(u16, u16, u16)> {
    enable_raw_mode()?;
    let (width, height) = crossterm::terminal::size()?;
    let mut out = io::stdout();
    let row = if query_cursor {
        let (column, mut row) = crossterm::cursor::position().unwrap_or((0, 0));
        if column > 0 {
            write!(out, "\r\n")?;
            row = (row + 1).min(height.saturating_sub(1));
        }
        row
    } else {
        0
    };
    let kitty = supports_keyboard_enhancement().unwrap_or(false);
    execute!(out, EnableBracketedPaste, Hide)?;
    if kitty {
        execute!(
            out,
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        )?;
        KITTY.store(true, Ordering::Relaxed);
    }
    Ok((width, height, row))
}

fn enter_alt() -> io::Result<()> {
    ALT.store(true, Ordering::Relaxed);
    let mut out = io::stdout();
    execute!(out, EnterAlternateScreen, EnableMouseCapture)?;
    // Kitty keyboard stacks are per screen, so the alternate screen must push
    // disambiguation itself.
    if KITTY.load(Ordering::Relaxed) {
        execute!(
            out,
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        )?;
        ALT_KITTY.store(true, Ordering::Relaxed);
    }
    Ok(())
}

fn leave_alt() {
    if ALT.swap(false, Ordering::Relaxed) {
        let mut out = io::stdout();
        if ALT_KITTY.swap(false, Ordering::Relaxed) {
            let _ = execute!(out, PopKeyboardEnhancementFlags);
        }
        let _ = execute!(out, DisableMouseCapture, LeaveAlternateScreen);
    }
}

fn restore() {
    leave_alt();
    let mut out = io::stdout();
    if KITTY.swap(false, Ordering::Relaxed) {
        let _ = execute!(out, PopKeyboardEnhancementFlags);
    }
    let _ = execute!(out, DisableBracketedPaste, DisableMouseCapture, Show);
    let _ = disable_raw_mode();
}

struct Guard;

impl Drop for Guard {
    fn drop(&mut self) {
        TERMINAL_ACTIVE.store(false, Ordering::Relaxed);
        restore();
    }
}

impl Driver {
    async fn run(&mut self) -> Result<()> {
        let mut events = EventStream::new();
        let mut job_seq = 0;
        loop {
            let now = Instant::now();
            let mut wake = Duration::from_secs(3600);
            if self.app.board.is_none()
                && let Some(Popup::Jobs(jobs)) = self.app.popups.last_mut()
                && let Some(at) = jobs.deadline()
            {
                if at > now {
                    wake = wake.min(at - now);
                } else {
                    job_seq += 1;
                    let request = jobs.begin(job_seq);
                    let (target, client) = self.rpc_slot();
                    let (tab, tx) = (self.app.id, self.tx.clone());
                    tokio::spawn(async move {
                        let result = request_jobs(&target, client, request).await;
                        let _ = tx.send(Msg::JobsDone(tab, job_seq, result));
                    });
                }
            }
            if self.dirty {
                wake = wake.min((self.last_draw + FRAME).saturating_duration_since(now));
            }
            if self.app.animated() {
                wake = wake.min(TICK);
            }
            if self.app.counting_down() {
                wake = wake.min(SECOND);
            }
            if let Some(delay) = self.app.next_file_poll_delay() {
                if delay.is_zero() {
                    let refresh = self.app.refresh_visible_files(false);
                    self.effects(refresh);
                    if let Some(next) = self.app.next_file_poll_delay() {
                        wake = wake.min(next);
                    }
                } else {
                    wake = wake.min(delay);
                }
            }
            if let Some(at) = self.resize {
                wake = wake.min(at.saturating_duration_since(now));
            }
            let mut first_msg: Option<Msg> = None;
            tokio::select! {
                event = events.next() => match event {
                    #[cfg(unix)]
                    Some(Ok(Event::Key(key))) if key.code == KeyCode::Char('z')
                        && key.modifiers == KeyModifiers::CONTROL && key.kind == KeyEventKind::Press
                        && !(self.app.active_terminal.is_some() && self.app.popups.is_empty()) => {
                        drop(events);
                        self.suspend()?;
                        events = EventStream::new();
                    }
                    Some(Ok(event)) => self.terminal_event(event),
                    Some(Err(error)) => return Err(error.into()),
                    None => break,
                },
                Some(msg) = self.rx.recv() => first_msg = Some(msg),
                () = tokio::time::sleep(wake) => {}
            }
            let mut pending: Option<Msg> = None;
            let mut incoming = first_msg;
            while let Some(m) = incoming.take().or_else(|| self.rx.try_recv().ok()) {
                match (&mut pending, m) {
                    (
                        Some(Msg::SubDelta(id1, s1, t1, d1, k1)),
                        Msg::SubDelta(id2, s2, t2, d2, k2),
                    ) if *id1 == id2
                        && *s1 == s2
                        && *t1 == t2
                        && *k1 == k2
                        && *k1 != DeltaKind::ToolCall =>
                    {
                        d1.push_str(&d2);
                    }
                    (Some(Msg::BtwDelta(id1, r1, t1)), Msg::BtwDelta(id2, r2, t2))
                        if *id1 == id2 && *r1 == r2 =>
                    {
                        t1.push_str(&t2);
                    }
                    (slot, m) => {
                        if let Some(prev) = slot.replace(m) {
                            self.message(prev);
                        }
                    }
                }
            }
            if let Some(prev) = pending {
                self.message(prev);
            }
            if let Some(text) = self.editing.take() {
                // The editor reads the terminal, so the event stream stops.
                drop(events);
                self.edit(&text).await?;
                events = EventStream::new();
            }
            if self.app.animated() && self.last_draw.elapsed() >= TICK {
                self.app.tick();
                self.dirty = true;
            }
            if self.app.counting_down() && self.last_draw.elapsed() >= SECOND {
                self.dirty = true;
            }
            if self.resize.is_some_and(|at| at <= Instant::now()) {
                self.resize = None;
                self.resized()?;
            }
            if self.app.tabs_changed {
                self.save_tabs();
            }
            if self.app.quit {
                break;
            }
            if self.dirty && self.last_draw.elapsed() >= FRAME {
                self.render()?;
            }
        }
        Ok(())
    }

    /// Release the terminal before stopping. The daemon runs in its own session.
    #[cfg(unix)]
    fn suspend(&mut self) -> Result<()> {
        if self.alt.take().is_none() {
            self.term.finish()?;
        }
        restore();
        signal_hook::low_level::raise(signal_hook::consts::SIGTSTP)?;
        // fg resumes here. The shell may have scrolled or resized the terminal.
        let (width, height, top) = setup(!self.app.cfg.fullscreen)?;
        self.term = Term::new(
            BufWriter::with_capacity(1 << 16, io::stdout()),
            Size::new(width, height),
            top,
        );
        self.app.leader = false;
        self.render()
    }

    /// Give the terminal to `$VISUAL` or `$EDITOR` (`vi` on Unix,
    /// `notepad.exe` on Windows) on a temp file holding the draft, then take it
    /// back and put the result in the draft.
    async fn edit(&mut self, text: &str) -> Result<()> {
        let default = if cfg!(windows) { "notepad.exe" } else { "vi" };
        let editor = ["VISUAL", "EDITOR"]
            .iter()
            .find_map(|name| std::env::var(name).ok().filter(|v| !v.is_empty()))
            .unwrap_or_else(|| default.into());
        let mut file = tempfile::Builder::new().suffix(".md").tempfile()?;
        file.write_all(text.as_bytes())?;
        file.flush()?;
        self.term.writer().flush()?;
        self.alt = None;
        restore();
        #[cfg(not(windows))]
        let status = tokio::process::Command::new("sh")
            .arg("-c")
            .arg(format!("{editor} \"$1\""))
            .arg("sh")
            .arg(file.path())
            .status()
            .await;
        #[cfg(windows)]
        let status = {
            use std::os::windows::process::CommandExt;
            let mut command = std::ffi::OsString::from(format!("\"{editor} \""));
            command.push(file.path());
            command.push("\"\"");
            let mut std_cmd = std::process::Command::new("cmd");
            std_cmd.args(["/S", "/C"]).raw_arg(command);
            tokio::process::Command::from(std_cmd).status().await
        };
        setup(false)?;
        // The scrollback stays; only the live area is painted again.
        self.term.invalidate()?;
        self.dirty = true;
        match status {
            Ok(status) if status.success() => {
                let edited = std::fs::read_to_string(file.path())?;
                self.app.editor.replace(edited.trim_end_matches('\n'));
            }
            Ok(status) => self.app.hint = Some(format!("编辑器退出：{status}，草稿未改")),
            Err(error) => self.app.hint = Some(format!("无法启动 {editor}：{error}")),
        }
        Ok(())
    }

    fn terminal_event(&mut self, event: Event) {
        self.dirty = true;
        let prev_ws = self.app.active_workspace().to_path_buf();
        let effects = match event {
            Event::Key(key)
                if key.code == KeyCode::Esc
                    && key.kind == KeyEventKind::Press
                    && self.login.is_some()
                    && self.app.popups.is_empty()
                    && self.app.board.is_none() =>
            {
                if let Some(login) = self.login.take() {
                    login.abort();
                }
                self.app.notice("登录已取消");
                Vec::new()
            }
            Event::Key(key) => self.app.key(key),
            Event::Paste(text) => {
                self.app.leader = false;
                self.app.body = None;
                let mut paste_effects = Vec::new();
                if let Some(board) = &mut self.app.board {
                    if let Some((_, _, editor)) = &mut board.input {
                        editor.paste(&text);
                    } else if let Some((_, buf)) = &mut board.edit {
                        buf.push_str(&text.replace(['\r', '\n'], ""));
                    }
                } else if let Some(prompt) = &mut self.app.file_prompt {
                    let clean = text.replace(['\r', '\n'], "");
                    match prompt {
                        super::app::FilePrompt::SaveAs { buf, .. }
                        | super::app::FilePrompt::Search { buf, .. }
                        | super::app::FilePrompt::TableFilter { buf, .. }
                        | super::app::FilePrompt::TableExport { buf, .. }
                        | super::app::FilePrompt::LogFilter { buf, .. } => buf.push_str(&clean),
                        super::app::FilePrompt::ReplaceFind { find, .. } => find.push_str(&clean),
                        super::app::FilePrompt::ReplaceWith { with, .. } => with.push_str(&clean),
                    }
                } else if (self.app.active_file.is_some() || self.app.active_terminal.is_some())
                    && !self.app.popups.is_empty()
                {
                    self.app.paste(&text);
                } else if let Some(tid) = self.app.active_terminal
                    && self.app.popups.is_empty()
                {
                    paste_effects = self.app.paste_terminal(tid, &text);
                } else if let Some(fid) = self.app.active_file
                    && self.app.popups.is_empty()
                    && let Some(doc) = self.app.file_mut(fid)
                {
                    if doc.editing {
                        doc.paste_edit(&text);
                    } else if doc.table_editing() {
                        match doc.table_paste_cell(&text) {
                            Ok(()) => {
                                self.app.hint =
                                    Some("已粘贴到当前单元格（Enter 提交，Esc 取消）".into());
                            }
                            Err(err) => self.app.hint = Some(err),
                        }
                    } else if doc.mode == super::files::ViewMode::Table {
                        match doc.table_paste_tsv(&text) {
                            Ok(()) => {
                                self.app.hint =
                                    Some("已粘贴 TSV 区域（u/Ctrl+Z 可一步撤销）".into());
                            }
                            Err(err) => self.app.hint = Some(err),
                        }
                    }
                } else if self.app.active_file.is_none() && self.app.active_terminal.is_none() {
                    // After `/image ` or `/open ` the paste is the argument, not an attachment.
                    let draft = self.app.editor.text();
                    let trimmed = draft.trim_start();
                    let wants_path = trimmed.starts_with("/image")
                        || trimmed.starts_with("/open")
                        || trimmed.starts_with("/edit");
                    let path = images::pasted_path(&text)
                        .filter(|_| self.app.popups.is_empty() && !wants_path);
                    match path {
                        Some(path) => self.attach_path(self.app.id, &path),
                        None => self.app.paste(&text),
                    }
                }
                paste_effects
            }
            Event::Mouse(mouse) if self.app.board.is_none() => self.app.mouse(mouse),
            Event::Resize(..) => {
                self.resize = Some(Instant::now() + RESIZE);
                Vec::new()
            }
            _ => Vec::new(),
        };
        self.effects(effects);
        if self.app.active_workspace() != prev_ws.as_path() {
            self.refresh_active_workspace();
        }
        self.prune_tab_subs();
    }

    /// The terminal has stopped changing size. A new width needs the history
    /// written again; a new height only moves the bottom area.
    fn resized(&mut self) -> Result<()> {
        self.dirty = true;
        let (width, height) = crossterm::terminal::size()?;
        let size = Size::new(width, height);
        let resize_effects = self.app.sync_terminal_size(size);
        self.effects(resize_effects);
        // The full-screen layout is drawn from the records on every frame.
        if self.app.cfg.fullscreen {
            return Ok(());
        }
        if width != self.term.size().width {
            self.term.set_size(size)?;
            if !self.app.compact_inline() {
                if self.app.streaming() {
                    self.deferred_reflow = true;
                } else {
                    self.app.reflow = true;
                }
            }
        } else if height != self.term.size().height {
            self.term.set_size(size)?;
        }
        Ok(())
    }

    fn message(&mut self, msg: Msg) {
        // Skip repaints for failed image fetches, unchanged file polls,
        // empty clipboard pastes, and deltas handled individually below.
        let set_dirty = !matches!(
            &msg,
            Msg::Image(_, None)
                | Msg::ImageAttached(_, Ok(None))
                | Msg::SubDelta(..)
                | Msg::BtwDelta(..)
                | Msg::FileReadDone {
                    result: Ok(WorkspaceFileReadResult {
                        unchanged: true,
                        ..
                    }),
                    ..
                }
        );
        if set_dirty {
            self.dirty = true;
        }
        let prev_ws = self.app.active_workspace().to_path_buf();
        let skip_ws_refresh = matches!(&msg, Msg::WatchReady(..));
        let effects = match msg {
            Msg::WatchReady(client, sessions) => {
                self.client = Some(client);
                let effects = self.app.ready(Ok(()));
                self.app.sync_sessions(&sessions, true);
                if !self.tabs_restored {
                    self.tabs_restored = true;
                    let keep_initial = !self.app.tabs().is_empty()
                        && (self.app.tabs()[0].busy
                            || self.app.tabs()[0].submitting
                            || self.app.tabs()[0].initial.is_some());
                    let known: HashSet<String> =
                        sessions.iter().map(|s| s.session_id.clone()).collect();
                    let saved = load_tabs(self.tabs_path.as_deref());
                    for id in saved.sessions {
                        if known.contains(&id) {
                            self.open(Some(id));
                        }
                    }
                    if keep_initial {
                        self.app.switch(0);
                    } else if let Some(index) = saved.active.and_then(|id| self.app.tab_of(&id)) {
                        self.app.switch(index);
                    }
                }
                let reconnect: Vec<(u64, String, i64, bool)> = self
                    .app
                    .tabs()
                    .iter()
                    .filter_map(|tab| {
                        let session = tab.session.as_ref()?;
                        if self
                            .tab_subs
                            .get(&tab.id)
                            .is_some_and(|(s, _, _)| s == session)
                        {
                            return None;
                        }
                        let snapshot_only = tab.history_window.is_some() || tab.snapshot_pending;
                        Some((tab.id, session.clone(), tab.last_seq, snapshot_only))
                    })
                    .collect();
                for (tab_id, session, after, snapshot_only) in reconnect {
                    self.ensure_subscribed(tab_id, &session, after, snapshot_only);
                }
                let reconnect_terms: Vec<(u64, String)> = self
                    .app
                    .terminals
                    .iter()
                    .filter_map(|term| term.terminal_id.as_ref().map(|tid| (term.id, tid.clone())))
                    .collect();
                for (tab_id, _) in &reconnect_terms {
                    if let Some((_, _, handle)) = self.terminal_subs.remove(tab_id) {
                        handle.abort();
                    }
                }
                if !reconnect_terms.is_empty() {
                    let (target, client) = self.rpc_slot();
                    let tx = self.tx.clone();
                    tokio::spawn(async move {
                        let result = async {
                            let client = rpc_connect(&target, client).await?;
                            let list: TerminalListResult = client
                                .request("terminal/list", TerminalListParams::default())
                                .await
                                .map_err(|e| rpc_error(e).to_string())?;
                            Ok::<_, String>(list.terminals)
                        }
                        .await;
                        let _ = tx.send(Msg::TerminalsSynced {
                            targets: reconnect_terms,
                            result,
                        });
                    });
                }
                self.refresh_branch();
                self.refresh_skills();
                self.refresh_workspace_files();
                effects
            }
            Msg::SubState {
                progress,
                tab: id,
                session,
                events,
                busy,
                turn_id,
                model,
                effort,
            } => {
                let mut effects = Vec::new();
                let is_active = self.app.active_file.is_none()
                    && self.app.active_terminal.is_none()
                    && self.app.id == id;
                if let Some(tab) = self.app.find(id)
                    && tab.session.as_deref() == Some(&session)
                {
                    let spawned: Vec<Value> = events
                        .iter()
                        .filter(|event| event.kind == "agent_spawned")
                        .map(|event| event.payload.clone())
                        .collect();
                    if !events.is_empty() && tab.history_window.is_none() && !tab.snapshot_pending {
                        effects = tab.load(events).into_iter().map(|e| (id, e)).collect();
                    }
                    tab.select_model(model, effort);
                    effects.push((id, Effect::SyncSession(session.clone())));
                    // A turn this terminal started and the daemon has not
                    // acknowledged yet is not over.
                    if busy {
                        if turn_id
                            .as_deref()
                            .is_none_or(|turn| !tab.ended_turns.contains(turn))
                        {
                            tab.begin(turn_id);
                            tab.activity.restore(progress, tab.turn_id.as_deref());
                        } else if tab.busy && tab.turn_id == turn_id {
                            tab.ended(None);
                        }
                    } else if tab.busy
                        && (tab.turn_id.is_some() || !tab.submitting)
                        && !tab.accepted_turn.as_deref().is_some_and(|t| {
                            tab.turn_id.as_deref() == Some(t) && !tab.ended_turns.contains(t)
                        })
                    {
                        tab.ended(None);
                    }
                    if is_active {
                        tab.unseen = None;
                    }
                    for payload in spawned {
                        self.app.note_spawned(&session, &payload);
                    }
                    effects.extend(self.app.finish_sub_state(id));
                }
                effects
            }
            Msg::SubEvent(id, session, event) => {
                let is_active = self.app.active_file.is_none()
                    && self.app.active_terminal.is_none()
                    && self.app.id == id;
                let spawned = (event.kind == "agent_spawned").then(|| event.payload.clone());
                if let Some(tab) = self.app.find(id)
                    && tab.session.as_deref() == Some(&session)
                {
                    let (fresh, over) = tab.sub_event(event);
                    if is_active {
                        tab.unseen = None;
                    }
                    // A turn may have changed the branch.
                    if over && fresh {
                        self.refresh_branch_for(self.app.tab_workspace(id).to_path_buf());
                    }
                    if let Some(payload) = spawned {
                        self.app.note_spawned(&session, &payload);
                    }
                    if over && fresh {
                        vec![(id, Effect::SyncSession(session))]
                    } else {
                        Vec::new()
                    }
                } else {
                    Vec::new()
                }
            }
            Msg::SessionSynced(id, session, mut shown) => {
                let shown_ws = shown["workspace"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from);
                let default_ws = self.app.cfg.workspace.clone();
                let synced_skills = shown_ws.as_deref().map(|p| self.app.skills_for(p));
                if let Some(tab) = self.app.find(id)
                    && tab.session.as_deref() == Some(&session)
                {
                    tab.model = shown["model"].as_str().map(str::to_owned);
                    tab.fast = shown["fast"].as_bool();
                    tab.fast_override = shown["fast_override"].as_bool();
                    tab.effort = shown["effort"].as_str().map(str::to_owned);
                    tab.backend = shown["backend"].as_str().map(str::to_owned);
                    tab.acp_steer = shown["acp_steer"] == true;
                    tab.backend_profile = shown["backend_profile"].as_str().map(str::to_owned);
                    if tab.backend.as_deref() == Some("acp") {
                        tab.update_acp_commands(&shown["acp_commands"]);
                        tab.update_acp_models(&shown["acp_config_options"]);
                    }
                    tab.context_window = shown["context_window"].as_u64().map(|n| n as usize);
                    tab.context_threshold = shown["context"]["auto_compact_at"].as_u64();
                    tab.capabilities = shown["capabilities"].take();
                    if let Some(path) = shown_ws {
                        let next_ws = (path != default_ws).then_some(path);
                        if tab.workspace != next_ws {
                            tab.workspace = next_ws;
                            tab.workspace_files = Default::default();
                            if let Some(skills) = synced_skills {
                                tab.skills = skills;
                            }
                        }
                    }
                    if let Ok(permissions) = serde_json::from_value(shown["permissions"].take()) {
                        tab.permissions_default = permissions;
                    }
                }
                Vec::new()
            }
            Msg::SubDelta(id, session, turn_id, delta, kind) => {
                let is_active = self.app.active_file.is_none()
                    && self.app.active_terminal.is_none()
                    && self.app.id == id;
                let is_visible = ((self.app.active_file.is_none()
                    && self.app.active_terminal.is_none())
                    || self.app.split_doc == self.app.active_file)
                    && self.app.id == id;
                let board_open = self.app.board.is_some();
                if let Some(tab) = self.app.find(id)
                    && tab.session.as_deref() == Some(&session)
                    && tab.accepts_delta(turn_id.as_deref())
                {
                    let prev_mark = App::mark(tab);
                    match kind {
                        DeltaKind::Text => tab.delta(&delta),
                        DeltaKind::Reasoning => tab.reasoning(&delta),
                        DeltaKind::ToolCall => tab.tool_call_started(),
                    }
                    if is_active {
                        tab.unseen = None;
                    }
                    if (is_visible && !board_open) || board_open || App::mark(tab) != prev_mark {
                        self.dirty = true;
                    }
                }
                Vec::new()
            }
            Msg::SubClosed(id, session, sub_id) => {
                if self
                    .tab_subs
                    .get(&id)
                    .is_some_and(|(s, sid, _)| s == &session && *sid == sub_id)
                {
                    self.tab_subs.remove(&id);
                    let tx = self.tx.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        let _ = tx.send(Msg::Resubscribe(id, session));
                    });
                }
                Vec::new()
            }
            Msg::Resubscribe(id, session) => {
                let target = self
                    .app
                    .find(id)
                    .filter(|t| t.session.as_deref() == Some(&session))
                    .map(|t| (t.last_seq, t.history_window.is_some() || t.snapshot_pending));
                if let Some((after, snapshot_only)) = target {
                    self.ensure_subscribed(id, &session, after, snapshot_only);
                }
                Vec::new()
            }
            Msg::TurnAccepted(id, generation, started) => {
                let is_active = self.app.id == id;
                let session_id = started.session_id.clone();
                let nick = started.name.clone();
                if let Some(tab) = self.app.find(id).filter(|t| t.generation == generation) {
                    let prev = tab.session.clone();
                    tab.session = Some(session_id.clone());
                    tab.submitting = false;
                    if !tab.ended_turns.contains(&started.turn_id)
                        && tab
                            .turn_id
                            .as_deref()
                            .is_none_or(|cur| cur == started.turn_id)
                    {
                        if tab.turn_id.is_none() {
                            tab.accepted_turn = Some(started.turn_id.clone());
                        }
                        tab.begin(Some(started.turn_id));
                    }
                    tab.select_model(started.model, started.effort);
                    if is_active {
                        tab.unseen = None;
                        if tab.session != prev {
                            self.app.tabs_changed = true;
                        }
                    }
                    self.ensure_subscribed(id, &session_id, 0, false);
                }
                self.app.note_name(&session_id, nick);
                Vec::new()
            }
            Msg::Image(sha256, file) => {
                self.app.pictures.insert(sha256, file);
                Vec::new()
            }
            Msg::ImageAttached(tab_id, result) => {
                match result {
                    Ok(Some(image)) => {
                        if let Some(tab) = self.app.find(tab_id) {
                            tab.editor.attach(image);
                        }
                    }
                    Ok(None) => {}
                    Err(error) => self.app.hint = Some(format!("无法附加图片: {error}")),
                }
                Vec::new()
            }
            Msg::DiagramDone(result) => {
                self.app.diagram_done(result);
                Vec::new()
            }
            Msg::UndoDone(id, generation, result) => {
                if let Some(tab) = self.app.find(id).filter(|t| t.generation == generation) {
                    match result {
                        Ok(text) => {
                            tab.set_notice(&text);
                            tab.ended(None);
                        }
                        Err(err) => tab.ended(Some(err)),
                    }
                }
                Vec::new()
            }
            Msg::Watched {
                session,
                title,
                backlog,
                event,
            } => {
                if backlog {
                    self.app.backlog(&session, event);
                    Vec::new()
                } else {
                    let finished = event.kind == "turn_finished";
                    let ws_changed = event.kind == "workspace_changed";
                    let mut effects = self.app.watch(&session, title, event);
                    self.refresh_sessions();
                    if finished {
                        self.refresh_workspace_files();
                    }
                    if ws_changed || finished {
                        effects.extend(self.app.refresh_visible_files(true));
                    }
                    if self.app.board.is_some() {
                        self.effect(self.app.id, Effect::Refresh);
                    }
                    effects
                }
            }
            Msg::CaughtUp(sessions, cursor) => {
                self.app.caught_up(cursor);
                self.app.sync_sessions(&sessions, true);
                for id in self.app.unnamed() {
                    let title = sessions
                        .iter()
                        .find(|s| s.session_id == id)
                        .map(|s| {
                            s.name
                                .clone()
                                .filter(|name| !name.is_empty())
                                .unwrap_or_else(|| s.title.clone())
                        })
                        .unwrap_or_default();
                    self.app.name(&id, title);
                }
                Vec::new()
            }
            Msg::Renamed(session, name) => {
                self.app.note_name(&session, Some(name));
                Vec::new()
            }
            Msg::Archived(tab, result) => {
                match result {
                    Ok((session, archived, sessions)) => {
                        if let Some(sessions) = sessions {
                            self.app.sync_sessions(&sessions, false);
                        }
                        self.refresh_sessions();
                        if self.app.board.is_some() {
                            self.effect(self.app.id, Effect::Refresh);
                        }
                        if let Some(tab) = self.app.find(tab) {
                            let short: String = session.chars().take(8).collect();
                            tab.notice(if archived {
                                format!("已归档会话 {short}")
                            } else {
                                format!("已取消归档会话 {short}")
                            });
                        }
                    }
                    Err(error) => {
                        if let Some(tab) = self.app.find(tab) {
                            tab.hint = Some(error);
                        }
                    }
                }
                Vec::new()
            }
            Msg::Moot(decision) => {
                self.app.moot(&decision);
                Vec::new()
            }
            Msg::Reconciled { session, payload } => {
                self.app.reconciled(&session, &payload);
                Vec::new()
            }
            Msg::Ended(tab, generation, error, restore) => {
                self.app.ended(tab, generation, error, restore);
                Vec::new()
            }
            Msg::Reply(tab, reply, result) => self.app.reply(tab, reply, result),
            Msg::Dismissed {
                tab,
                seq,
                text,
                restore,
                images,
            } => {
                if let Some(tab) = self.app.find(tab) {
                    tab.dismissed(seq, text, restore, images);
                }
                Vec::new()
            }
            Msg::Ready(result) => self.app.ready(result),
            Msg::Control(tab, Ok((op, report, created))) => {
                if let Some((id, name)) = created {
                    let after = self.app.find(tab).map(|t| t.last_seq).unwrap_or_default();
                    self.app.created(tab, id.clone(), name);
                    self.ensure_subscribed(tab, &id, after, false);
                }
                let sync = matches!(
                    &op,
                    ControlOp::SetModel(_)
                        | ControlOp::SetFast(_)
                        | ControlOp::SetEffort(_)
                        | ControlOp::SetPermissions { .. }
                        | ControlOp::SetMode(_)
                        | ControlOp::Reload {}
                );
                if let Some(tab) = self.app.find(tab) {
                    let quiet = matches!(
                        &op,
                        ControlOp::SetTodo(_)
                            | ControlOp::SetMode(_)
                            | ControlOp::SetPermissions { .. }
                            | ControlOp::StopAuto {}
                    );
                    let mut reload_skills = false;
                    match op {
                        ControlOp::SetModel(model) => {
                            tab.model = Some(model);
                            tab.parked_until = None;
                            tab.park_schedule_id = None;
                        }
                        ControlOp::SetEffort(effort) => tab.effort = Some(effort),
                        ControlOp::Reload {} => reload_skills = true,
                        _ => {}
                    }
                    if !quiet {
                        tab.notice(report);
                    }
                    if reload_skills {
                        self.refresh_skills();
                        self.refresh_workspace_files();
                    }
                }
                if sync && let Some(session) = self.app.find(tab).and_then(|t| t.session.clone()) {
                    vec![(tab, Effect::SyncSession(session))]
                } else {
                    Vec::new()
                }
            }
            Msg::Control(tab, Err(error)) => {
                if let Some(tab) = self.app.find(tab) {
                    tab.hint = Some(error);
                }
                Vec::new()
            }
            Msg::SearchDone(tab, params, result) => {
                if let Some(tab) = self.app.find(tab) {
                    tab.search_page(params, result);
                }
                Vec::new()
            }
            Msg::HitDone(tab, hit, result) => {
                if let Some(tab) = self.app.find(tab) {
                    tab.show_hit(hit, result);
                }
                Vec::new()
            }
            Msg::ForumSearchDone(tab, query, offset, result) => {
                if let Some(tab) = self.app.find(tab) {
                    tab.forum_search_page(query, offset, result);
                }
                Vec::new()
            }
            Msg::ForumPostDone(tab, req_id, result) => {
                if let Some(tab) = self.app.find(tab) {
                    tab.show_forum_post(req_id, result);
                }
                Vec::new()
            }
            Msg::WorkspaceCreated(tab, result) => {
                if let Some(source) = self.app.find(tab)
                    && source
                        .hint
                        .as_deref()
                        .is_some_and(|h| h.starts_with("正在准备工作区"))
                {
                    source.hint = None;
                }
                match result {
                    Ok(res) => {
                        let ws_path = PathBuf::from(&res.workspace);
                        self.open_in(None, Some(ws_path));
                        let action = if res.created {
                            "已创建工作区"
                        } else {
                            "已切换到工作区"
                        };
                        let git_note = if res.git_initialized {
                            " (git init)"
                        } else {
                            ""
                        };
                        let trust_note = if res.trusted { "" } else { "（未信任）" };
                        let msg = format!("{action} {}{git_note}{trust_note}", res.workspace);
                        self.app.hint = Some(msg.clone());
                        self.app.notice(msg);
                    }
                    Err(error) => {
                        if let Some(tab) = self.app.find(tab) {
                            tab.hint = Some(format!("工作区操作失败 · {error}"));
                        }
                    }
                }
                Vec::new()
            }
            Msg::ExternalListed(tab, source, result) => {
                if let Some(tab) = self.app.find(tab) {
                    match result {
                        Ok(res) => {
                            let count = res.sessions.len();
                            let lines = res
                                .sessions
                                .into_iter()
                                .map(|session| {
                                    let child = if session.child { " · 子会话" } else { "" };
                                    let unavailable = if session.available {
                                        ""
                                    } else {
                                        " · 不可用"
                                    };
                                    ratatui::text::Line::raw(external_text(&format!(
                                        "{}  {}  {}{child}{unavailable}",
                                        session.id, session.title, session.workspace,
                                    )))
                                })
                                .collect();
                            let mut pager = popup::Pager::new(
                                &format!("{source} 外部会话 · {count} 个"),
                                popup::PagerSource::Lines(lines),
                            );
                            pager.scroll = 0;
                            tab.popups.push(Popup::Pager(pager));
                        }
                        Err(error) => tab.hint = Some(error),
                    }
                }
                Vec::new()
            }
            Msg::ExternalRead(tab, request, result) => {
                if let Some(tab) = self.app.find(tab) {
                    show_external_page(tab, request, result);
                }
                Vec::new()
            }
            Msg::ExternalImported(tab, resume, result) => {
                match result {
                    Ok(res) => {
                        self.open_in(Some(res.session_id), Some(PathBuf::from(res.workspace)));
                        self.app.hint = Some(if resume {
                            "已继续原会话".into()
                        } else {
                            "已导入会话副本".into()
                        });
                    }
                    Err(error) => {
                        if let Some(tab) = self.app.find(tab) {
                            tab.hint = Some(error);
                        }
                    }
                }
                Vec::new()
            }
            Msg::FavoriteDone(tab, result) => {
                if let Some(tab) = self.app.find(tab) {
                    match result {
                        Ok(res) => {
                            let msg = if res.created_post {
                                format!("已收藏到工作区论坛帖（新建收藏帖 {}）", res.post_id)
                            } else {
                                format!("已追加到工作区收藏帖 {}", res.post_id)
                            };
                            tab.hint = Some(msg.clone());
                            tab.notice(msg);
                        }
                        Err(error) => {
                            tab.hint = Some(format!("收藏失败 · {error}"));
                        }
                    }
                }
                Vec::new()
            }
            Msg::HistoryWindowLoaded(tab_id, session, mode, result) => {
                let fullscreen = self.app.cfg.fullscreen;
                if let Some(tab) = self.app.find(tab_id)
                    && tab.session.as_deref() == Some(&session)
                {
                    if mode == HistoryWindowMode::Replace {
                        tab.snapshot_pending = false;
                    }
                    match result {
                        Ok((events, before_truncated, after_truncated)) => {
                            tab.apply_history_window(
                                mode,
                                events,
                                before_truncated,
                                after_truncated,
                            );
                            if mode == HistoryWindowMode::Replace
                                && tab.resolve_pending_jump(true)
                                && !fullscreen
                                && !matches!(
                                    tab.popups.last(),
                                    Some(Popup::Pager(p))
                                        if matches!(p.source, popup::PagerSource::Transcript)
                                )
                            {
                                tab.popups.push(Popup::Pager(popup::Pager::new(
                                    "完整记录",
                                    popup::PagerSource::Transcript,
                                )));
                            }
                        }
                        Err(_) => match mode {
                            HistoryWindowMode::Replace => {
                                tab.pending_jump = None;
                                tab.state_loaded = true;
                                tab.hint = Some("命中事件已无法定位".into());
                            }
                            HistoryWindowMode::Prepend => {
                                if let Some(win) = tab.history_window.as_mut() {
                                    win.loading_before = false;
                                }
                            }
                            HistoryWindowMode::Append => {
                                if let Some(win) = tab.history_window.as_mut() {
                                    win.loading_after = false;
                                }
                            }
                        },
                    }
                }
                Vec::new()
            }
            Msg::QueryDone(tab, result) => {
                if let Some(tab) = self.app.find(tab) {
                    match result {
                        Ok(text) => {
                            if tab.hint.as_deref().is_some_and(|h| h.starts_with("正在")) {
                                tab.hint = None;
                            }
                            tab.notice(text);
                        }
                        Err(error) => tab.hint = Some(error),
                    }
                }
                Vec::new()
            }
            Msg::SessionOpened { tab, result } => {
                if let Some(source) = self.app.find(tab)
                    && source
                        .hint
                        .as_deref()
                        .is_some_and(|h| h.starts_with("正在"))
                {
                    source.hint = None;
                }
                match result {
                    Ok((created, started, acp_profile, is_advisor, written_note)) => {
                        let session_id = created.session_id.clone();
                        let short: String = session_id.chars().take(8).collect();
                        self.app.note_name(&session_id, created.name.clone());
                        let label = if let Some(ref profile) = acp_profile {
                            format!("acp:{profile}")
                        } else {
                            started
                                .model
                                .clone()
                                .or(created.model.clone())
                                .unwrap_or_default()
                        };
                        let fallback_ws = (self.app.tab_workspace(tab)
                            != self.app.cfg.workspace.as_path())
                        .then(|| self.app.tab_workspace(tab).to_path_buf());
                        let opened_workspace = created
                            .workspace
                            .as_deref()
                            .filter(|s| !s.is_empty())
                            .map(PathBuf::from)
                            .map(|ws| {
                                (ws.as_path() != self.app.cfg.workspace.as_path()).then_some(ws)
                            })
                            .unwrap_or(fallback_ws);
                        if let Some(profile) = acp_profile {
                            let effects = self.app.open_acp_tab_in(
                                session_id.clone(),
                                created.name,
                                profile,
                                opened_workspace,
                            );
                            self.effects(effects);
                        } else {
                            self.open_in(Some(session_id.clone()), opened_workspace);
                        }
                        self.app.begin(Some(started.turn_id));
                        self.app.select_model(started.model, started.effort);
                        if is_advisor {
                            self.app.mode = praxis_protocol::values::Mode::Plan;
                        }
                        let suffix = if label.is_empty() {
                            String::new()
                        } else {
                            format!(" · {label}")
                        };
                        let write_note = written_note
                            .map(|note| format!(" · {note}"))
                            .unwrap_or_default();
                        self.app.notice(if is_advisor {
                            format!("已开启独立顾问会话 {short}{suffix}（只读）")
                        } else {
                            format!("已开启交接会话 {short}{suffix}{write_note}")
                        });
                    }
                    Err(error) => {
                        if let Some(tab) = self.app.find(tab) {
                            tab.hint = Some(error);
                        }
                    }
                }
                Vec::new()
            }
            Msg::HandoffDone { tab, result } => {
                if let Some(tab) = self.app.find(tab) {
                    match result {
                        Ok((handoff, written)) => {
                            let short_id: String = handoff.handoff_id.chars().take(8).collect();
                            let title = format!(
                                "交接 {} · seq {} · {} 附件",
                                short_id,
                                handoff.through_seq,
                                handoff.artifacts.len()
                            );
                            let mut pager = popup::Pager::new(
                                &title,
                                popup::PagerSource::Message(handoff.prompt.clone()),
                            );
                            pager.scroll = 0;
                            tab.popups.push(Popup::Pager(pager));
                            let write_note = match written {
                                Some(Ok(path)) => format!(" · 已写入 {path}"),
                                Some(Err(err)) => format!(" · 写入文件失败：{err}"),
                                None => String::new(),
                            };
                            tab.hint = Some(format!(
                                "交接 {} 已就绪（按 y 复制，Esc 关闭）{write_note}",
                                short_id
                            ));
                            tab.notice(format!(
                                "交接 {}（seq {}，{} 个附件）· `praxis handoff show {}`{write_note}",
                                handoff.handoff_id,
                                handoff.through_seq,
                                handoff.artifacts.len(),
                                handoff.handoff_id
                            ));
                        }
                        Err(error) => tab.hint = Some(error),
                    }
                }
                Vec::new()
            }
            Msg::StatusDone(tab, result) => {
                match result {
                    Ok(data) => {
                        if let Some(target_tab) = self.app.tabs().iter().find(|t| t.id == tab) {
                            let lines = view::status_overview_lines(&self.app, target_tab, &data);
                            if let Some(target_tab) = self.app.find(tab) {
                                let mut pager = popup::Pager::new(
                                    "Overview · /status",
                                    popup::PagerSource::Lines(lines),
                                );
                                pager.scroll = 0;
                                target_tab.popups.push(Popup::Pager(pager));
                            }
                        }
                    }
                    Err(error) => {
                        if let Some(tab) = self.app.find(tab) {
                            tab.hint = Some(error);
                        }
                    }
                }
                Vec::new()
            }
            Msg::TrustDone(tab, set, result) => {
                let mut effects = Vec::new();
                let mut reload_skills = false;
                if let Some(tab_state) = self.app.find(tab) {
                    match result {
                        Ok(res) if set => {
                            reload_skills = true;
                            let word = rpc_format::trust_word(res.trust);
                            match tab_state.session.clone() {
                                Some(session) => {
                                    if tab_state.busy {
                                        tab_state.notice(format!(
                                            "{}: {word}，将在当前回合结束后重载配置",
                                            res.root
                                        ));
                                    } else {
                                        tab_state.notice(format!(
                                            "{}: {word}，已重载会话配置",
                                            res.root
                                        ));
                                        effects.push((tab, Effect::SyncSession(session)));
                                    }
                                }
                                None => {
                                    tab_state.notice(format!("{}: {word}，新会话生效", res.root))
                                }
                            }
                        }
                        Ok(res) => {
                            let status = match res.trust {
                                TrustStatusKind::Trusted => "已信任",
                                TrustStatusKind::Untrusted => "不信任",
                                TrustStatusKind::Unset => "未设置",
                                TrustStatusKind::Changed => "项目配置自上次信任后已变更",
                            };
                            let rows = vec![
                                popup::trust_row("on", "信任此项目"),
                                popup::trust_row("off", "不信任此项目"),
                                popup::trust_row(
                                    "all-on",
                                    "默认信任本机已有和新增工作区（单项决定优先）",
                                ),
                                popup::trust_row("all-off", "关闭本机默认信任"),
                            ];
                            tab_state.show_picker(
                                PickerKind::Trust,
                                &format!("{} · {status}", res.root),
                                rows,
                                0,
                            );
                        }
                        Err(error) => tab_state.hint = Some(error),
                    }
                }
                if reload_skills {
                    self.refresh_skills();
                    self.refresh_workspace_files();
                }
                effects
            }
            Msg::PreviewDone(request, result) => {
                self.app.finish_preview(&request, result);
                Vec::new()
            }
            Msg::SessionsDone(tab, instance, result) => {
                if self.app.id != tab || instance.is_some_and(|id| !matches!(self.app.popups.last(), Some(Popup::Picker(p)) if Arc::ptr_eq(&id, &p.instance))) {
                    return;
                }
                let open = matches!(
                    self.app.popups.last(),
                    Some(Popup::Picker(picker)) if picker.kind == PickerKind::Sessions
                );
                match result {
                    Ok((rows, selected, sessions)) => {
                        self.app.bot_workspaces.clear();
                        for session in sessions {
                            self.app.note_name(&session.session_id, session.name);
                            if session.bot_instructions.is_some() {
                                self.app
                                    .bot_workspaces
                                    .insert(session.session_id, session.workspace.into());
                            }
                        }
                        let title = if self.app.picking_bots {
                            "Bots"
                        } else if self.app.sessions_include_archived {
                            "会话（含归档）"
                        } else {
                            "会话"
                        };
                        if open {
                            self.app.sessions_changed(rows);
                            if let Some(Popup::Picker(picker)) = self.app.popups.last_mut()
                                && picker.kind == PickerKind::Sessions
                            {
                                picker.title = title.to_owned();
                            }
                        } else if rows.is_empty() {
                            self.app.hint = Some(if self.app.picking_bots {
                                "还没有 Bot，请运行 praxis bots 新建".into()
                            } else if self.app.sessions_include_archived {
                                "此工作区没有会话".into()
                            } else {
                                "此工作区没有会话（可用 /sessions archived 查看归档）".into()
                            });
                        } else {
                            self.app
                                .show_picker(PickerKind::Sessions, title, rows, selected);
                        }
                    }
                    Err(error) => self.app.hint = Some(format!("会话不可用 · {error}")),
                }
                Vec::new()
            }
            Msg::AgentProfilesDone(tab, result) => {
                if let Some(tab) = self.app.find(tab) {
                    match result {
                        Ok(profiles) if profiles.is_empty() => {
                            tab.hint = Some(
                                "未配置 ACP Agent profile（请在 config.toml 中添加 [agents.profiles.<name>]）"
                                    .into(),
                            );
                        }
                        Ok(profiles) => {
                            let rows = profiles.iter().map(popup::agent_profile_row).collect();
                            tab.show_picker(PickerKind::AgentProfiles, "ACP Agent", rows, 0);
                        }
                        Err(error) => tab.hint = Some(format!("ACP Agent 不可用 · {error}")),
                    }
                }
                Vec::new()
            }
            Msg::AcpSessionCreated(_tab, profile, result) => match result {
                Ok(created) => {
                    let effects = self
                        .app
                        .open_acp_tab(created.session_id, created.name, profile);
                    self.app.hint = None;
                    effects
                }
                Err(error) => {
                    self.app.hint = Some(format!("启动 ACP Agent 失败 · {error}"));
                    Vec::new()
                }
            },
            Msg::ModelsDone(tab, preview, result) => {
                if let Some(tab) = self.app.find(tab) {
                    if tab.backend.as_deref() == Some("acp")
                        || (preview && tab.model_query().is_none())
                    {
                        return;
                    }
                    match result {
                        Ok((rows, _)) if preview => tab.model_preview = Some(rows),
                        Ok((rows, selected)) => {
                            tab.show_picker(PickerKind::Models, "模型", rows, selected)
                        }
                        Err(error) => tab.hint = Some(error),
                    }
                }
                Vec::new()
            }
            Msg::SchedulesDone(tab, result) => {
                if let Some(tab) = self.app.find(tab) {
                    match result {
                        Ok((plans, runs)) if plans.is_empty() && runs.items.is_empty() => {
                            let stale = matches!(
                                tab.popups.last(),
                                Some(Popup::Picker(picker))
                                    if picker.kind == PickerKind::Schedules
                            );
                            if stale {
                                tab.popups.pop();
                            }
                            tab.notice("无定时任务")
                        }
                        Ok((plans, runs)) => {
                            tab.schedule_runs = runs.items;
                            let rows = plans
                                .into_iter()
                                .map(|row| {
                                    let mut item = popup::schedule_row(
                                        &row.id,
                                        row.kind.as_str(),
                                        &row.spec,
                                        &format_local(row.next_at),
                                        &row.prompt,
                                    );
                                    item.group = Some(
                                        if row.purpose
                                            == crate::schedule::SchedulePurpose::QuotaPark
                                        {
                                            "限流恢复"
                                        } else {
                                            "下次触发"
                                        }
                                        .into(),
                                    );
                                    item
                                })
                                .chain(tab.schedule_runs.iter().map(popup::run_row))
                                .collect();
                            tab.show_picker(PickerKind::Schedules, "定时任务", rows, 0);
                        }
                        Err(error) => tab.hint = Some(error),
                    }
                }
                Vec::new()
            }
            Msg::ScheduleAdded(tab, result, restore_prompt) => {
                if let Some(tab) = self.app.find(tab) {
                    tab.schedule_added(result, restore_prompt);
                }
                Vec::new()
            }
            Msg::ScheduleRemoved(tab, id, result) => {
                if let Some(tab) = self.app.find(tab) {
                    tab.schedule_removed(&id, result);
                }
                Vec::new()
            }
            Msg::ScheduleWaitCancelled(tab_id, id, result) => {
                let mut effects = Vec::new();
                if let Some(tab) = self.app.find(tab_id)
                    && let Some(session) = tab.schedule_wait_cancelled(&id, result)
                {
                    effects.push((tab_id, Effect::Schedules(session)));
                }
                effects
            }
            #[cfg(feature = "local")]
            Msg::ProvidersDone(result) => {
                match result {
                    Ok(rows) => self.app.show_picker(PickerKind::Auth, "登录", rows, 0),
                    Err(error) => self.app.hint = Some(format!("登录方式不可用 · {error}")),
                }
                Vec::new()
            }
            Msg::JobsDone(tab, seq, result) => {
                if let Some(tab) = self.app.find(tab)
                    && let Some(Popup::Jobs(jobs)) = tab
                        .popups
                        .iter_mut()
                        .rev()
                        .find(|popup| matches!(popup, Popup::Jobs(_)))
                {
                    jobs.finish(seq, result);
                }
                Vec::new()
            }
            Msg::BtwDelta(tab, req_id, text) => {
                let is_active = self.app.id == tab;
                let btw_open = is_active && matches!(self.app.popups.last(), Some(Popup::Btw(_)));
                if let Some(tab) = self.app.find(tab) {
                    let was_empty = tab.btw.streaming.is_empty();
                    tab.btw_delta(req_id, &text);
                    if btw_open || (is_active && was_empty && !tab.btw.streaming.is_empty()) {
                        self.dirty = true;
                    }
                }
                Vec::new()
            }
            Msg::BtwReset(tab, req_id) => {
                if let Some(tab) = self.app.find(tab) {
                    tab.btw_reset(req_id);
                }
                Vec::new()
            }
            Msg::BtwCancelled(tab, req_id) => {
                if self.btw_tasks.get(&tab).is_some_and(|t| t.req_id == req_id) {
                    self.btw_tasks.remove(&tab);
                }
                if let Some(tab) = self.app.find(tab) {
                    tab.btw_cancelled(req_id);
                }
                Vec::new()
            }
            Msg::BtwDone(tab, req_id, result) => {
                if self.btw_tasks.get(&tab).is_some_and(|t| t.req_id == req_id) {
                    self.btw_tasks.remove(&tab);
                }
                if let Some(tab) = self.app.find(tab) {
                    tab.finish_btw(req_id, result);
                }
                Vec::new()
            }
            Msg::ForkDone {
                revert,
                source_tab,
                result,
                prompt,
                draft,
                from_btw,
                btw_req_id,
            } => {
                match result {
                    Ok((result, images)) => {
                        let fork = result.session_id;
                        if from_btw
                            && let Some(source) = self.app.find(source_tab)
                            && source.btw.pending.is_none()
                            && btw_req_id.is_some_and(|id| source.btw.req_id == id)
                        {
                            let _ = source.clear_btw();
                        }
                        let source_ws = self.app.tab_workspace(source_tab);
                        let fork_workspace = (!result.workspace.is_empty())
                            .then(|| PathBuf::from(&result.workspace))
                            .filter(|ws| {
                                ws.as_path() != source_ws
                                    || ws.as_path() != self.app.cfg.workspace.as_path()
                            });
                        self.open_in(Some(fork.clone()), fork_workspace);
                        if prompt.is_some() {
                            self.app.initial = prompt;
                            self.app.initial_literal = true;
                        } else if let Some(original) = result.draft {
                            self.app.editor.prepend(&original.content, images);
                        } else if let Some(draft) = draft {
                            self.app.editor.set(&draft);
                        }
                        let short: String = fork.chars().take(8).collect();
                        self.app.notice(if revert {
                            format!("已回退到回合前 · 新会话 {short} · 原对话已保留")
                        } else if from_btw {
                            format!("已从 /btw 派生新标签页 · {short}")
                        } else if let Some(boundary) = result.boundary {
                            let at = match boundary {
                                crate::rpc::types::ForkBoundary::Before => "回合前",
                                crate::rpc::types::ForkBoundary::After => "回合后",
                            };
                            format!("已分叉 · {short} · {at} · #{}", result.through_seq)
                        } else {
                            format!("已分叉 · {short}")
                        });
                    }
                    Err(error) => {
                        self.app.hint = Some(if revert {
                            format!("回退未完成 · {error}")
                        } else {
                            error.clone()
                        });
                        if from_btw
                            && let Some(draft) = draft
                            && let Some(source) = self.app.find(source_tab)
                        {
                            source.restore_btw_draft(draft, error);
                        }
                    }
                }
                Vec::new()
            }
            Msg::PeekDone(session, Ok((selection, events, name))) => {
                self.app.note_name(&session, name);
                self.app.peek(session, selection, events)
            }
            Msg::PeekDone(session, Err(error)) => {
                self.app.peek_failed(session, error);
                Vec::new()
            }
            Msg::BoardDone(result) => match result {
                Ok((rows, busy, blocked, acp_sessions)) => {
                    if let Some(board) = &mut self.app.board {
                        board.acp_sessions = acp_sessions;
                    }
                    for row in &rows {
                        self.app.note_name(&row.id, row.name.clone());
                    }
                    self.app.set_blocked(blocked);
                    self.app.board_data(rows, busy)
                }
                Err(error) => {
                    self.app.hint = Some(format!("看板不可用 · {error}"));
                    Vec::new()
                }
            },
            Msg::DiffDone(tab, request, result) => {
                if let Some(tab) = self.app.find(tab)
                    && let Some(Popup::Pager(pager)) = tab.popups.last_mut()
                    && let popup::PagerSource::Diff(browser) = &mut pager.source
                    && browser.request == request
                {
                    browser.set_result(result);
                }
                Vec::new()
            }
            Msg::FileReadDone {
                id,
                epoch,
                base_edit_gen,
                fallback,
                fallback_line,
                workspace,
                result,
            } => match result {
                Ok(read) => {
                    if read.unchanged {
                        self.app.finish_file_unchanged(id, epoch);
                        return;
                    }
                    let decoded = read
                        .bytes_base64
                        .as_deref()
                        .ok_or_else(|| "daemon 返回了空的 fileRead 响应".to_owned())
                        .and_then(|b64| {
                            base64::engine::general_purpose::STANDARD
                                .decode(b64)
                                .map_err(|e| format!("无法解码文件内容: {e}"))
                        })
                        .map(|bytes| (read.path, read.revision, bytes));
                    self.app.finish_file_read(id, epoch, base_edit_gen, decoded);
                    Vec::new()
                }
                Err((Some(code), _)) if code == "not_found" && fallback.is_some() => self
                    .app
                    .file_read_fallback(id, epoch, workspace, fallback.unwrap(), fallback_line),
                Err((_, message)) => {
                    self.app
                        .finish_file_read(id, epoch, base_edit_gen, Err(message));
                    Vec::new()
                }
            },
            Msg::FileWriteDone { id, epoch, result } => match result {
                Ok(written) => {
                    self.refresh_workspace_files();
                    self.app
                        .finish_file_save_ok(id, epoch, written.path, written.revision)
                }
                Err((code, message)) => self.app.finish_file_save_err(id, epoch, code, message),
            },
            Msg::FileExportDone(result) => {
                match result {
                    Ok(written) => {
                        self.refresh_workspace_files();
                        self.app.hint = Some(format!("已导出到 {}（原文件未改动）", written.path));
                    }
                    Err(message) => {
                        self.app.hint = Some(format!("导出失败：{message}"));
                    }
                }
                Vec::new()
            }
            Msg::DocImageDone {
                id,
                epoch,
                image_gen,
                path,
                result,
            } => {
                self.app
                    .finish_doc_image(id, epoch, image_gen, path, result);
                Vec::new()
            }
            Msg::ArtifactReadDone { id, epoch, result } => {
                self.app.finish_artifact_read(id, epoch, result);
                Vec::new()
            }
            #[cfg(feature = "local")]
            Msg::LoginPrompt(text) => {
                self.app.notice(text);
                Vec::new()
            }
            #[cfg(feature = "local")]
            Msg::LoginDone(provider, result) => {
                self.login = None;
                self.login_done(provider, result);
                Vec::new()
            }
            Msg::CompleteDone(tab_id, word, names) => {
                if let Some(tab) = self.app.find(tab_id) {
                    tab.apply_completion(&word, &names);
                }
                Vec::new()
            }
            Msg::AnswerFailed(decision, error) => {
                self.app.reask(&decision, &error);
                Vec::new()
            }
            Msg::Hint(error) => {
                self.app.hint = Some(error);
                Vec::new()
            }
            Msg::McpCount(ws, enabled, total) => {
                self.app.set_mcp_count_for(&ws, enabled, total);
                Vec::new()
            }
            Msg::Branch(ws, value) => {
                self.app.set_workspace_git(&ws, value);
                Vec::new()
            }
            Msg::SkillsLoaded(ws, skills) => {
                self.app.set_skills_for(&ws, skills);
                Vec::new()
            }
            Msg::WorkspaceFilesLoaded(workspace, files) => {
                self.app.set_workspace_files_for(&workspace, files);
                Vec::new()
            }
            Msg::TerminalOpened { tab_id, info } => {
                let terminal_id = info.terminal_id.clone();
                let mut effects = self.app.terminal_opened(tab_id, info);
                if self.app.terminal(tab_id).is_some() {
                    self.ensure_terminal_subscribed(tab_id, &terminal_id);
                    if let Some(size) = self.alt.as_ref().and_then(|alt| alt.size().ok()) {
                        effects.extend(self.app.sync_terminal_size(size));
                    }
                }
                effects
            }
            Msg::TerminalOpenFailed { tab_id, error } => {
                self.app.terminal_open_failed(tab_id, error);
                Vec::new()
            }
            Msg::TerminalDisconnected {
                tab_id,
                sub_id,
                error,
            } => {
                if self
                    .terminal_subs
                    .get(&tab_id)
                    .is_some_and(|(_, sid, _)| *sid == sub_id)
                {
                    if let Some((_, _, handle)) = self.terminal_subs.remove(&tab_id) {
                        handle.abort();
                    }
                    self.app.terminal_disconnected(tab_id, error);
                }
                Vec::new()
            }
            Msg::TerminalsSynced { targets, result } => {
                match result {
                    Ok(terminals) => {
                        let by_id: HashMap<String, TerminalInfo> = terminals
                            .into_iter()
                            .map(|t| (t.terminal_id.clone(), t))
                            .collect();
                        for (tab_id, terminal_id) in targets {
                            let Some(term) = self.app.terminal(tab_id) else {
                                continue;
                            };
                            if term.terminal_id.as_deref() != Some(terminal_id.as_str())
                                || self.terminal_subs.contains_key(&tab_id)
                            {
                                continue;
                            }
                            match by_id.get(&terminal_id) {
                                Some(info) if info.alive => {
                                    self.ensure_terminal_subscribed(tab_id, &terminal_id);
                                }
                                Some(info) => {
                                    self.app.terminal_exited(tab_id, info.exit_code);
                                }
                                None => {
                                    self.app.terminal_closed_remotely(tab_id);
                                }
                            }
                        }
                    }
                    Err(error) => {
                        for (tab_id, terminal_id) in targets {
                            let Some(term) = self.app.terminal(tab_id) else {
                                continue;
                            };
                            if term.terminal_id.as_deref() == Some(terminal_id.as_str())
                                && term.alive
                                && !self.terminal_subs.contains_key(&tab_id)
                            {
                                self.app.terminal_disconnected(tab_id, error.clone());
                            }
                        }
                    }
                }
                Vec::new()
            }
            Msg::TerminalOutput { tab_id, notif } => {
                if notif.exited
                    && let Some((_, _, handle)) = self.terminal_subs.remove(&tab_id)
                {
                    handle.abort();
                }
                self.app.terminal_output(tab_id, notif);
                Vec::new()
            }
            Msg::Quit => vec![(self.app.id, Effect::Quit)],
        };
        self.effects(effects);
        if !skip_ws_refresh && self.app.active_workspace() != prev_ws.as_path() {
            self.refresh_active_workspace();
        }
        self.prune_tab_subs();
    }

    // ---- drawing ----------------------------------------------------------

    fn render(&mut self) -> Result<()> {
        if let Some((session_id, request)) = self.app.sync_session_preview() {
            let (target, client) = self.rpc_slot();
            let tx = self.tx.clone();
            tokio::spawn(async move {
                let result = async {
                    rpc_connect(&target, client)
                        .await?
                        .request(
                            "session/historyPage",
                            SessionHistoryPageParams {
                                timeline: false,
                                session_id,
                                before: None,
                                limit: 100,
                                outline: false,
                                turn_id: None,
                                origin: None,
                            },
                        )
                        .await
                        .map_err(|e| rpc_error(e).to_string())
                }
                .await;
                let _ = tx.send(Msg::PreviewDone(request, result));
            });
        }
        if self.app.sync_model_preview() {
            self.effect(
                self.app.id,
                Effect::Models {
                    refresh: false,
                    preview: true,
                },
            );
        }
        self.dirty = false;
        self.last_draw = Instant::now();
        self.sync_alt()?;
        if let Some(size) = self.alt.as_ref().and_then(|alt| alt.size().ok()) {
            let resize_effects = self.app.sync_terminal_size(size);
            self.effects(resize_effects);
        }
        if let Some(alt) = &mut self.alt {
            alt.draw(|frame| view::fullscreen(&mut self.app, frame))?;
            self.fetch_images();
            self.mark_visible_read();
            return Ok(());
        }
        if self.deferred_reflow && !self.app.streaming() {
            self.deferred_reflow = false;
            self.app.reflow = true;
        }
        if self.app.reflow {
            self.app.reflow = false;
            if self.app.compact_inline() {
                self.term.invalidate()?;
            } else {
                let (width, height) = crossterm::terminal::size()?;
                self.term.clear_all(Size::new(width, height))?;
                self.app.printed = 0;
            }
        }
        view::paint(&mut self.app, &mut self.term)?;
        self.mark_visible_read();
        Ok(())
    }

    fn mark_visible_read(&mut self) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let Some(params) = self.app.visible_read() else {
            return;
        };
        tokio::spawn(async move {
            let _ = client
                .request::<_, crate::rpc::types::UnreadStatus>("session/markRead", params)
                .await;
        });
    }

    /// Full-screen views use the alternate screen and the mouse; in the inline
    /// mode they give both back when they close, and the full-screen layout
    /// keeps them for the whole session.
    fn sync_alt(&mut self) -> Result<()> {
        let want = self.app.cfg.fullscreen
            || self.app.board.is_some()
            || self.app.active_file.is_some()
            || self.app.active_terminal.is_some()
            || self.app.file_peek.is_some()
            || self.app.popups.last().is_some_and(Popup::fullscreen);
        if want && self.alt.is_none() {
            self.term.writer().flush()?;
            enter_alt()?;
            self.alt = Some(ratatui::Terminal::new(CrosstermBackend::new(io::stdout()))?);
        } else if !want && self.alt.is_some() {
            self.alt = None;
            leave_alt();
            self.term.invalidate()?;
        }
        Ok(())
    }

    // ---- effects ----------------------------------------------------------

    fn effects(&mut self, effects: Effects) {
        for (tab, effect) in effects {
            self.effect(tab, effect);
        }
    }

    fn send_diagram_job(&mut self, job: vector_diagram::DiagramJob) {
        if self.diagram_tx.is_none() {
            let (dtx, drx) = vector_diagram::spawn_worker();
            let out = self.tx.clone();
            let _ = std::thread::Builder::new()
                .name("diagram-bridge".into())
                .spawn(move || {
                    while let Ok(res) = drx.recv() {
                        if out.send(Msg::DiagramDone(res)).is_err() {
                            break;
                        }
                    }
                });
            self.diagram_tx = Some(dtx);
        }
        let action = job.action;
        if let Some(dtx) = &self.diagram_tx
            && dtx.send(job).is_err()
            && action != vector_diagram::DiagramAction::Inline
        {
            self.app.hint = Some("图表渲染线程已退出".into());
        }
    }

    /// Fetch the image files the last frame needed, through the connection the
    /// terminal uses for everything else, so a remote daemon works too.
    fn fetch_images(&mut self) {
        for (doc_id, epoch, image_gen, workspace, path) in self.app.take_doc_image_requests() {
            let (target, client) = self.rpc_slot();
            let tx = self.tx.clone();
            tokio::spawn(async move {
                let result = async {
                    let client = rpc_connect(&target, client)
                        .await
                        .map_err(|e| e.to_string())?;
                    let read: WorkspaceFileReadResult = client
                        .request(
                            "workspace/fileRead",
                            WorkspaceFileReadParams {
                                workspace,
                                path: path.clone(),
                                origin: None,
                                if_revision: None,
                            },
                        )
                        .await
                        .map_err(|e| rpc_error(e).to_string())?;
                    let b64 = read
                        .bytes_base64
                        .ok_or_else(|| "empty image response".to_owned())?;
                    let path_for_ref = path.clone();
                    let (img_ref, img) = tokio::task::spawn_blocking(move || {
                        let bytes = base64::engine::general_purpose::STANDARD
                            .decode(b64.as_bytes())
                            .map_err(|e| format!("invalid image base64: {e}"))?;
                        let img = image::load_from_memory(&bytes)
                            .map_err(|e| format!("unsupported image: {e}"))?;
                        let sha256 = crate::sha256_hex(&bytes);
                        let img_ref = crate::images::ImageRef {
                            sha256,
                            mime: "image/png".into(),
                            width: img.width(),
                            height: img.height(),
                            name: Some(path_for_ref),
                        };
                        Ok::<_, String>((img_ref, img))
                    })
                    .await
                    .map_err(|e| format!("image decode task failed: {e}"))??;
                    Ok((img_ref, img))
                }
                .await;
                let _ = tx.send(Msg::DocImageDone {
                    id: doc_id,
                    epoch,
                    image_gen,
                    path,
                    result,
                });
            });
        }
        for req in self.app.pictures.take_rich_pending() {
            self.send_diagram_job(vector_diagram::DiagramJob {
                tab: 0,
                kind: req.kind,
                source: req.source,
                dark: req.dark,
                fg: req.fg,
                dpi: req.dpi,
                action: vector_diagram::DiagramAction::Inline,
                dir: std::path::PathBuf::from("."),
            });
        }
        let missing = self.app.pictures.take_missing();
        let Some(session) = self.app.session.clone().filter(|_| !missing.is_empty()) else {
            return;
        };
        for sha256 in missing {
            let (target, client) = self.rpc_slot();
            let (tx, session) = (self.tx.clone(), session.clone());
            tokio::spawn(async move {
                let file = async {
                    let client = rpc_connect(&target, client).await?;
                    let blob: SessionBlobResult = client
                        .request(
                            "session/blob",
                            SessionBlobParams {
                                session_id: session,
                                sha256: sha256.clone(),
                                origin: None,
                            },
                        )
                        .await
                        .map_err(|e| rpc_error(e).to_string())?;
                    Ok::<_, String>(blob.data)
                }
                .await;
                let decoded = match file {
                    Ok(data) => tokio::task::spawn_blocking(move || {
                        let bytes = base64::engine::general_purpose::STANDARD
                            .decode(data)
                            .ok()?;
                        image::load_from_memory(&bytes).ok()
                    })
                    .await
                    .ok()
                    .flatten(),
                    Err(_) => None,
                };
                let _ = tx.send(Msg::Image(sha256, decoded));
            });
        }
    }

    fn rpc_slot(&self) -> (RpcTarget, Option<Arc<RpcClient>>) {
        (self.target.clone(), self.client.clone())
    }

    fn ensure_subscribed(&mut self, tab: u64, session: &str, after: i64, snapshot_only: bool) {
        if self
            .tab_subs
            .get(&tab)
            .is_some_and(|(s, _, _)| s == session)
        {
            return;
        }
        if let Some((_, _, prev)) = self.tab_subs.remove(&tab) {
            prev.abort();
        }
        self.next_sub_id = self.next_sub_id.wrapping_add(1);
        let sub_id = self.next_sub_id;
        let (target, client) = self.rpc_slot();
        let tx = self.tx.clone();
        let session_owned = session.to_owned();
        let handle = tokio::spawn(subscribe_session_task(
            tab,
            sub_id,
            session_owned.clone(),
            after,
            snapshot_only,
            target,
            client,
            tx,
        ));
        self.tab_subs
            .insert(tab, (session_owned, sub_id, handle.abort_handle()));
    }

    fn prune_tab_subs(&mut self) {
        let dead: Vec<u64> = self
            .tab_subs
            .keys()
            .copied()
            .filter(|id| !self.app.has_tab(*id))
            .collect();
        for id in dead {
            if let Some((_, _, handle)) = self.tab_subs.remove(&id) {
                handle.abort();
            }
        }
        let dead_terms: Vec<u64> = self
            .terminal_subs
            .keys()
            .copied()
            .filter(|id| self.app.terminal(*id).is_none())
            .collect();
        for id in dead_terms {
            if let Some((_, _, handle)) = self.terminal_subs.remove(&id) {
                handle.abort();
            }
        }
    }

    fn ensure_terminal_subscribed(&mut self, tab_id: u64, terminal_id: &str) {
        if self
            .terminal_subs
            .get(&tab_id)
            .is_some_and(|(id, _, _)| id == terminal_id)
        {
            return;
        }
        if let Some((_, _, prev)) = self.terminal_subs.remove(&tab_id) {
            prev.abort();
        }
        self.next_sub_id = self.next_sub_id.wrapping_add(1);
        let sub_id = self.next_sub_id;
        let (target, client) = self.rpc_slot();
        let tx = self.tx.clone();
        let tid_owned = terminal_id.to_owned();
        let handle = tokio::spawn(subscribe_terminal_task(
            tab_id,
            sub_id,
            tid_owned.clone(),
            target,
            client,
            tx,
        ));
        self.terminal_subs
            .insert(tab_id, (tid_owned, sub_id, handle.abort_handle()));
    }

    /// Read an image file synchronously so follow-up keystrokes preserve cursor order.
    fn attach_path(&mut self, tab: u64, path: &std::path::Path) {
        match images::read(path) {
            Ok(image) => {
                if let Some(tab) = self.app.find(tab) {
                    tab.editor.attach(image);
                }
            }
            Err(error) => self.app.hint = Some(format!("无法附加图片: {error}")),
        }
    }

    fn effect(&mut self, tab: u64, effect: Effect) {
        let mut cfg = self.app.cfg.clone();
        if let Some(ws) = self.app.find(tab).and_then(|t| t.workspace.as_ref()) {
            cfg.workspace = ws.clone();
        }
        let tx = self.tx.clone();
        let (target, client) = self.rpc_slot();
        match effect {
            Effect::Connect => {
                tokio::spawn(async move {
                    let ready = match client {
                        Some(c) if c.inner().is_connected() => Ok(()),
                        _ => target
                            .connect_required(true, "praxis-tui")
                            .await
                            .map(|_| ())
                            .map_err(|e| e.to_string()),
                    };
                    let _ = tx.send(Msg::Ready(ready));
                });
            }
            Effect::Turn {
                op,
                session,
                model,
                images,
                ensure_mode,
            } => {
                let generation = self.follow(tab);
                if self
                    .app
                    .find(tab)
                    .is_some_and(|t| t.backend.as_deref() == Some("acp"))
                {
                    cfg.model = None;
                    cfg.effort = None;
                    cfg.base_url = None;
                }
                if let Some(sid) = &session {
                    let after = self.app.find(tab).map(|t| t.last_seq).unwrap_or_default();
                    self.ensure_subscribed(tab, sid, after, false);
                }
                let restore = match &op {
                    TurnOp::Message(text) => Some((text.clone(), images.clone())),
                    _ => None,
                };
                tokio::spawn(async move {
                    let res = async {
                        let client = rpc_connect(&target, client).await?;
                        let ws = cfg.workspace.to_string_lossy().into_owned();
                        let turn_model = model.or_else(|| cfg.model.clone());
                        let mut session = session;
                        if let Some(mode) = ensure_mode {
                            let mut turn_cfg = cfg.clone();
                            turn_cfg.model = turn_model.clone();
                            let (ctrl_op, report, created) = apply_control(
                                &target,
                                Some(client.clone()),
                                &turn_cfg,
                                session.clone(),
                                ControlOp::SetMode(mode),
                            )
                            .await?;
                            if let Some((ref id, _)) = created {
                                session = Some(id.clone());
                            }
                            let _ = tx.send(Msg::Control(tab, Ok((ctrl_op, report, created))));
                        } else if session.is_none()
                            && let Some(permissions) = cfg.new_permissions.clone()
                        {
                            let created: SessionCreateResult = client
                                .request(
                                    "session/create",
                                    SessionCreateParams {
                                        workspace: ws.clone(),
                                        model: turn_model.clone(),
                                        effort: cfg.effort.clone(),
                                        base_url: cfg.base_url.clone(),
                                        config: cfg_path(&cfg),
                                        backend: None,
                                        profile: None,
                                        worktree: None,
                                        branch: None,
                                        origin: None,
                                    },
                                )
                                .await
                                .map_err(|e| rpc_error(e).to_string())?;
                            let id = created.session_id;
                            let _: ControlApplyResult = client
                                .request(
                                    "control/apply",
                                    ControlApplyParams {
                                        session_id: id.clone(),
                                        control: permissions.into(),
                                        workspace: Some(ws.clone()),
                                        base_url: cfg.base_url.clone(),
                                        config: cfg_path(&cfg),
                                        origin: None,
                                    },
                                )
                                .await
                                .map_err(|e| rpc_error(e).to_string())?;
                            session = Some(id);
                        }
                        let images =
                            resolve_editor_images(&client, session.as_deref(), images).await?;
                        client
                            .request::<_, TurnStartResult>(
                                "turn/start",
                                TurnStartParams {
                                    workspace: ws,
                                    turn: op,
                                    session_id: session,
                                    model: turn_model,
                                    effort: cfg.effort.clone(),
                                    base_url: cfg.base_url.clone(),
                                    config: cfg_path(&cfg),
                                    origin: None,
                                    client_msg_id: None,
                                    images,
                                },
                            )
                            .await
                            .map_err(|e| rpc_error(e).to_string())
                    }
                    .await;
                    match res {
                        Ok(started) => {
                            let _ = tx.send(Msg::TurnAccepted(tab, generation, started));
                        }
                        Err(err) => {
                            let _ = tx.send(Msg::Ended(tab, generation, Some(err), restore));
                        }
                    }
                });
            }
            Effect::Undo(session) => {
                let generation = self.follow(tab);
                let after = self.app.find(tab).map(|t| t.last_seq).unwrap_or_default();
                self.ensure_subscribed(tab, &session, after, false);
                tokio::spawn(async move {
                    let res = async {
                        let client = rpc_connect(&target, client).await?;
                        let res: SessionRevertResult = client
                            .request(
                                "session/revert",
                                SessionIdParams {
                                    session_id: session,
                                    workspace: Some(cfg.workspace.to_string_lossy().into_owned()),
                                    config: cfg_path(&cfg),
                                    origin: None,
                                },
                            )
                            .await
                            .map_err(|e| rpc_error(e).to_string())?;
                        Ok::<_, String>(res.text)
                    }
                    .await;
                    let _ = tx.send(Msg::UndoDone(tab, generation, res));
                });
            }
            Effect::Send(action, reply) => {
                let _ = self.inbox_tx.send((tab, target, client, action, reply));
            }
            Effect::Dismiss {
                session,
                seq,
                text,
                images,
                restore,
            } => {
                tokio::spawn(async move {
                    let result = async {
                        let client = rpc_connect(&target, client).await?;
                        let mut loaded = Vec::new();
                        if restore {
                            loaded.reserve(images.len());
                            for image in images {
                                loaded.push(fetch_blob(&client, &session, image).await?);
                            }
                        }
                        let _: InboxDismissResult = client
                            .request(
                                "inbox/dismiss",
                                InboxDismissParams {
                                    session_id: session,
                                    seq,
                                    workspace: Some(cfg.workspace.to_string_lossy().into_owned()),
                                    origin: None,
                                },
                            )
                            .await
                            .map_err(|e| rpc_error(e).to_string())?;
                        Ok::<_, String>(loaded)
                    }
                    .await;
                    let _ = tx.send(Msg::Dismissed {
                        tab,
                        seq,
                        text,
                        restore,
                        images: result,
                    });
                });
            }
            Effect::Complete(word) => {
                tokio::spawn(async move {
                    if let Ok(client) = rpc_connect(&target, client).await
                        && let Ok(res) = client
                            .request::<_, WorkspaceCompleteResult>(
                                "workspace/complete",
                                WorkspaceCompleteParams {
                                    workspace: cfg.workspace.to_string_lossy().into_owned(),
                                    prefix: word.clone(),
                                    recursive: None,
                                    origin: None,
                                },
                            )
                            .await
                    {
                        let _ = tx.send(Msg::CompleteDone(tab, word, res.entries));
                    }
                });
            }
            Effect::Control { op, session } => {
                tokio::spawn(async move {
                    let result = apply_control(&target, client, &cfg, session, op).await;
                    let _ = tx.send(Msg::Control(tab, result));
                });
            }
            Effect::SyncSession(session) => {
                let explicit_ws = self
                    .app
                    .find(tab)
                    .and_then(|t| t.workspace.as_ref())
                    .map(|p| p.to_string_lossy().into_owned());
                tokio::spawn(async move {
                    let res = async {
                        let client = rpc_connect(&target, client).await?;
                        let shown: Value = client
                            .request(
                                "session/show",
                                SessionIdParams {
                                    session_id: session.clone(),
                                    workspace: explicit_ws,
                                    config: cfg_path(&cfg),
                                    origin: None,
                                },
                            )
                            .await
                            .map_err(|e| rpc_error(e).to_string())?;
                        Ok::<_, String>(shown)
                    }
                    .await;
                    if let Ok(shown) = res {
                        let _ = tx.send(Msg::SessionSynced(tab, session, shown));
                    }
                });
            }
            Effect::Cancel { session, turn } => {
                tokio::spawn(async move {
                    let res = async {
                        let client = rpc_connect(&target, client).await?;
                        client
                            .request::<_, TurnCancelResult>(
                                "turn/cancel",
                                TurnCancelParams {
                                    session_id: session,
                                    turn_id: Some(turn),
                                    origin: None,
                                },
                            )
                            .await
                            .map_err(|e| rpc_error(e).to_string())?;
                        Ok::<_, String>(())
                    }
                    .await;
                    if let Err(error) = res {
                        let _ = tx.send(Msg::Hint(format!("取消失败: {error}")));
                    }
                });
            }
            Effect::Answer {
                session,
                decision,
                accepted,
                remember,
                answers,
            } => {
                tokio::spawn(async move {
                    let res = async {
                        let client = rpc_connect(&target, client).await?;
                        let mut missing = false;
                        let answer = client
                            .request::<_, DecisionAnswerResult>(
                                "decision/answer",
                                DecisionAnswerParams {
                                    session_id: session.clone(),
                                    decision_id: decision.clone(),
                                    accepted,
                                    remember,
                                    answers,
                                    origin: None,
                                },
                            )
                            .await;
                        match answer {
                            Ok(r) if r.resolved => return Ok(AnswerOutcome::Answered),
                            Ok(_) => {}
                            Err(RpcClientError::Call(obj))
                                if obj
                                    .data()
                                    .is_some_and(|d| d.get().contains("already_resolved")) => {}
                            Err(RpcClientError::Call(obj))
                                if obj.data().is_some_and(|d| d.get().contains("not_found")) =>
                            {
                                missing = true;
                            }
                            Err(err) => return Err(rpc_error(err).to_string()),
                        }
                        // The answer may have been committed before this reply was
                        // lost, or another terminal may have answered first. Ask the
                        // host what it recorded; never resend `decision/answer`.
                        let record = client
                            .request::<_, DecisionGetResult>(
                                "decision/get",
                                DecisionGetParams {
                                    session_id: session.clone(),
                                    decision_id: decision.clone(),
                                    origin: None,
                                },
                            )
                            .await;
                        let payload = match record {
                            Ok(result) => result.resolution,
                            Err(_) if missing => return Ok(AnswerOutcome::Moot),
                            Err(err) => return Err(rpc_error(err).to_string()),
                        };
                        let Some(payload) = payload.filter(|value| {
                            value.get("accepted").and_then(Value::as_bool).is_some()
                                && value.get("decision_id").and_then(Value::as_str)
                                    == Some(decision.as_str())
                        }) else {
                            return Ok(if missing {
                                AnswerOutcome::Moot
                            } else {
                                AnswerOutcome::Unconfirmed
                            });
                        };
                        Ok(AnswerOutcome::Reconciled { session, payload })
                    }
                    .await;
                    match res {
                        Ok(AnswerOutcome::Answered) => {}
                        Ok(AnswerOutcome::Moot) => {
                            let _ = tx.send(Msg::Moot(decision));
                        }
                        Ok(AnswerOutcome::Reconciled { session, payload }) => {
                            let _ = tx.send(Msg::Reconciled { session, payload });
                        }
                        Ok(AnswerOutcome::Unconfirmed) => {
                            let _ = tx.send(Msg::AnswerFailed(
                                decision,
                                "回复未确认，请连接原主机核对决定记录".into(),
                            ));
                        }
                        Err(error) => {
                            let _ = tx.send(Msg::AnswerFailed(decision, error));
                        }
                    }
                });
            }
            Effect::Attach {
                session,
                after,
                snapshot_only,
            } => {
                if after == 0
                    && !snapshot_only
                    && self
                        .app
                        .find(tab)
                        .is_some_and(|t| !t.state_loaded && t.history_window.is_none())
                    && let Some((_, _, prev)) = self.tab_subs.remove(&tab)
                {
                    prev.abort();
                }
                self.ensure_subscribed(tab, &session, after, snapshot_only);
            }
            Effect::Name { session, name } => {
                tokio::spawn(async move {
                    let result = async {
                        let client = rpc_connect(&target, client).await?;
                        let named: SessionNameResult = client
                            .request(
                                "session/name",
                                SessionNameParams {
                                    session_id: session.clone(),
                                    name,
                                    origin: None,
                                },
                            )
                            .await
                            .map_err(|e| rpc_error(e).to_string())?;
                        Ok::<_, String>((session, named.name))
                    }
                    .await;
                    let result = match result {
                        Ok((session, name)) => {
                            let _ = tx.send(Msg::Renamed(session, name.clone()));
                            Ok(format!("名字 {name}"))
                        }
                        Err(error) => Err(error),
                    };
                    let _ = tx.send(Msg::QueryDone(tab, result));
                });
            }
            Effect::Archive { session, archived } => {
                tokio::spawn(async move {
                    let result = async {
                        let client = rpc_connect(&target, client).await?;
                        let res: SessionArchiveResult = client
                            .request(
                                "session/archive",
                                SessionArchiveParams {
                                    session_id: session.clone(),
                                    archived,
                                    origin: None,
                                },
                            )
                            .await
                            .map_err(|e| rpc_error(e).to_string())?;
                        let sessions = client
                            .sessions_list(SessionsListParams {
                                workspace: Some(cfg.workspace.to_string_lossy().into_owned()),
                                all: Some(true),
                                include_archived: None,
                                config: None,
                                origin: None,
                            })
                            .await
                            .map(|l| l.sessions)
                            .ok();
                        Ok::<_, String>((session, res.archived, sessions))
                    }
                    .await;
                    let _ = tx.send(Msg::Archived(tab, result));
                });
            }
            Effect::Watches(session) => {
                tokio::spawn(async move {
                    let result = async {
                        let client = rpc_connect(&target, client).await?;
                        let listed: SessionWatchesResult = client
                            .request(
                                "session/watches",
                                SessionWatchesParams {
                                    session_id: session,
                                    origin: None,
                                },
                            )
                            .await
                            .map_err(|e| rpc_error(e).to_string())?;
                        if listed.watches.is_empty() {
                            return Ok("无回调".to_owned());
                        }
                        Ok(listed
                            .watches
                            .iter()
                            .map(|row| {
                                format!(
                                    "{}\t{}\t{}\twake={}\tonce={}",
                                    row.id, row.target, row.on_kinds, row.wake, row.once
                                )
                            })
                            .collect::<Vec<_>>()
                            .join("\n"))
                    }
                    .await;
                    let _ = tx.send(Msg::QueryDone(tab, result));
                });
            }
            Effect::TrustAll(set) => {
                tokio::spawn(async move {
                    let result = async {
                        let client = rpc_connect(&target, client).await?;
                        let res: crate::rpc::types::WorkspaceTrustDefaultResult = client
                            .request("workspace/trustDefault", serde_json::json!({"set":set}))
                            .await
                            .map_err(|e| rpc_error(e).to_string())?;
                        Ok(format!(
                            "本机默认信任已{}，单项决定优先",
                            if res.trust_all { "开启" } else { "关闭" }
                        ))
                    }
                    .await;
                    let _ = tx.send(Msg::QueryDone(tab, result));
                });
            }
            Effect::Trust(set) => {
                tokio::spawn(async move {
                    let result = async {
                        let client = rpc_connect(&target, client).await?;
                        client
                            .request(
                                "workspace/trust",
                                WorkspaceTrustParams {
                                    workspace: cfg.workspace.to_string_lossy().into_owned(),
                                    set,
                                    origin: None,
                                },
                            )
                            .await
                            .map_err(|e| rpc_error(e).to_string())
                    }
                    .await;
                    let _ = tx.send(Msg::TrustDone(tab, set.is_some(), result));
                });
            }
            Effect::Query(query) => {
                let session = self.app.find(tab).and_then(|t| t.session.clone());
                tokio::spawn(async move {
                    if matches!(query, Query::Status) {
                        let result = fetch_status(&target, client, &cfg, session)
                            .await
                            .map(Box::new);
                        let _ = tx.send(Msg::StatusDone(tab, result));
                    } else {
                        let result = run_query(&target, client, &cfg, session, query).await;
                        let _ = tx.send(Msg::QueryDone(tab, result));
                    }
                });
            }
            Effect::Review {
                session,
                turn,
                note,
            } => {
                tokio::spawn(async move {
                    let result = run_review(&target, client, &cfg, &session, &turn, &note).await;
                    let _ = tx.send(Msg::QueryDone(tab, result));
                });
            }
            Effect::Schedules(session) => {
                tokio::spawn(async move {
                    let result = async {
                        let client = rpc_connect(&target, client).await?;
                        let listed: ScheduleListResult = client
                            .request(
                                "schedule/list",
                                ScheduleListParams {
                                    session_id: Some(session.clone()),
                                    caller: None,
                                    origin: None,
                                    include_system: Some(true),
                                },
                            )
                            .await
                            .map_err(|e| rpc_error(e).to_string())?;
                        let runs: ScheduleRunsResult = client
                            .request(
                                "schedule/runs",
                                ScheduleRunsParams {
                                    session_id: Some(session),
                                    ..Default::default()
                                },
                            )
                            .await
                            .map_err(|e| rpc_error(e).to_string())?;
                        Ok::<_, String>((listed.schedules, runs))
                    }
                    .await;
                    let _ = tx.send(Msg::SchedulesDone(tab, result));
                });
            }
            Effect::ScheduleAdd {
                session,
                kind,
                spec,
                prompt,
                restore_prompt,
            } => {
                tokio::spawn(async move {
                    let result = async {
                        let client = rpc_connect(&target, client).await?;
                        let added: ScheduleInfo = client
                            .request(
                                "schedule/add",
                                ScheduleAddParams {
                                    session_id: session,
                                    prompt,
                                    kind,
                                    spec,
                                    caller: None,
                                    origin: None,
                                    client_msg_id: None,
                                },
                            )
                            .await
                            .map_err(|e| rpc_error(e).to_string())?;
                        let short: String = added.id.chars().take(8).collect();
                        Ok::<_, String>(format!(
                            "已添加定时任务 {short} · 下次触发 {}",
                            format_local(added.next_at)
                        ))
                    }
                    .await;
                    let _ = tx.send(Msg::ScheduleAdded(tab, result, restore_prompt));
                });
            }
            Effect::ScheduleRemove(id) => {
                tokio::spawn(async move {
                    let id_sent = id.clone();
                    let res = async {
                        let client = rpc_connect(&target, client).await?;
                        let _: crate::rpc::types::EmptyResult = client
                            .request(
                                "schedule/remove",
                                ScheduleRemoveParams {
                                    id: id_sent,
                                    version: None,
                                    caller: None,
                                    origin: None,
                                },
                            )
                            .await
                            .map_err(|e| rpc_error(e).to_string())?;
                        Ok::<_, String>(())
                    }
                    .await;
                    let _ = tx.send(Msg::ScheduleRemoved(tab, id, res));
                });
            }
            Effect::ScheduleCancelWait { session, id } => {
                tokio::spawn(async move {
                    let res = async {
                        let client = rpc_connect(&target, client).await?;
                        client
                            .request::<_, ScheduleCancelWaitResult>(
                                "schedule/cancelWait",
                                ScheduleCancelWaitParams {
                                    session_id: session,
                                    caller: None,
                                    origin: None,
                                },
                            )
                            .await
                            .map_err(|e| rpc_error(e).to_string())
                    }
                    .await;
                    let _ = tx.send(Msg::ScheduleWaitCancelled(tab, id, res));
                });
            }
            Effect::Sessions => {
                let instance = match self.app.popups.last() {
                    Some(Popup::Picker(p)) if p.kind == PickerKind::Sessions => {
                        Some(p.instance.clone())
                    }
                    _ => None,
                };
                let current = self.app.session.clone();
                let prefer = self.app.waiting().map(|(id, _)| id.to_owned());
                let waiting = self.app.waiting_sessions();
                let params = SessionsListParams {
                    workspace: (!self.app.picking_bots)
                        .then(|| cfg.workspace.to_string_lossy().into_owned()),
                    all: Some(true),
                    include_archived: self.app.sessions_include_archived.then_some(true),
                    ..Default::default()
                };
                tokio::spawn(async move {
                    let result =
                        fetch_sessions(&target, client, &cfg, current, prefer, &waiting, params)
                            .await;
                    let _ = tx.send(Msg::SessionsDone(tab, instance, result));
                });
            }
            Effect::AgentProfiles => {
                tokio::spawn(async move {
                    let result = async {
                        let client = rpc_connect(&target, client).await?;
                        let res: AgentsProfilesResult = client
                            .request(
                                "agents/profiles",
                                AgentsProfilesParams {
                                    workspace: Some(cfg.workspace.to_string_lossy().into_owned()),
                                    config: cfg_path(&cfg),
                                    origin: None,
                                },
                            )
                            .await
                            .map_err(|e| rpc_error(e).to_string())?;
                        Ok::<_, String>(res.profiles)
                    }
                    .await;
                    let _ = tx.send(Msg::AgentProfilesDone(tab, result));
                });
            }
            Effect::CreateAcpSession(profile) => {
                self.app.hint = Some(format!("正在启动 ACP Agent ({profile})…"));
                tokio::spawn(async move {
                    let result = async {
                        let client = rpc_connect(&target, client).await?;
                        let created: SessionCreateResult = client
                            .request(
                                "session/create",
                                SessionCreateParams {
                                    workspace: cfg.workspace.to_string_lossy().into_owned(),
                                    model: None,
                                    effort: None,
                                    base_url: None,
                                    config: cfg_path(&cfg),
                                    backend: Some("acp".into()),
                                    profile: Some(profile.clone()),
                                    worktree: None,
                                    branch: None,
                                    origin: None,
                                },
                            )
                            .await
                            .map_err(|e| rpc_error(e).to_string())?;
                        Ok::<_, String>(created)
                    }
                    .await;
                    let _ = tx.send(Msg::AcpSessionCreated(tab, profile, result));
                });
            }
            Effect::Models { refresh, preview } => {
                if let Some(t) = self.app.find(tab)
                    && t.backend.as_deref() == Some("acp")
                {
                    t.show_acp_models(preview);
                    return;
                }
                let current_model = self.app.find(tab).and_then(|t| t.model.clone());
                if refresh {
                    self.app.notice("正在刷新模型列表、上下文和价格");
                }
                tokio::spawn(async move {
                    let result = fetch_models(&target, client, &cfg, current_model, refresh).await;
                    let _ = tx.send(Msg::ModelsDone(tab, preview, result));
                });
            }
            Effect::Providers => {
                #[cfg(feature = "local")]
                {
                    tokio::spawn(async move {
                        let result = fetch_providers(&target, client, &cfg).await;
                        let _ = tx.send(Msg::ProvidersDone(result));
                    });
                }
                #[cfg(not(feature = "local"))]
                {
                    let _ = (target, client, cfg, tx);
                    self.app.hint =
                        Some("远程模式下不支持登录，请在远程主机上运行 praxis auth login".into());
                }
            }
            Effect::Settings => {
                #[cfg(feature = "local")]
                if cfg.remote.is_none() {
                    match crate::config::Timeouts::load(&cfg.config_path) {
                        Ok(t) => {
                            let fields = [
                                ("ACP 连接与配置", t.acp_connect_ms),
                                ("ACP 命令目录", t.acp_commands_ms),
                                ("ACP 对话空闲", t.acp_idle_ms),
                                ("ACP 压缩空闲", t.acp_compact_ms),
                                ("Hook", t.hook_ms),
                                ("Shell", t.shell_ms),
                                ("目标检查", t.goal_check_ms),
                            ]
                            .into_iter()
                            .map(|(label, ms)| Field {
                                label,
                                value: ms.to_string(),
                                secret: false,
                            })
                            .collect();
                            self.app.popups.push(Popup::Form(Form::new(
                                FormKind::Timeouts,
                                "默认超时 · 毫秒 · 0 不限".into(),
                                fields,
                            )));
                        }
                        Err(e) => self.app.error(e.to_string()),
                    }
                    return;
                }
                self.app.error("请在运行 daemon 的主机上打开 /settings");
            }
            Effect::Login(command) => {
                #[cfg(feature = "local")]
                if cfg.remote.is_some() {
                    self.app.hint =
                        Some("远程模式下不支持登录，请在远程主机上运行 praxis auth login".into());
                } else {
                    self.auth(command);
                }
                #[cfg(not(feature = "local"))]
                {
                    let _ = command;
                    self.app.hint =
                        Some("远程模式下不支持登录，请在远程主机上运行 praxis auth login".into());
                }
            }
            Effect::Form(kind, values) => {
                #[cfg(feature = "local")]
                self.form(kind, values);
                #[cfg(not(feature = "local"))]
                let _ = (kind, values);
            }
            Effect::Edit(text) => self.editing = Some(text),
            Effect::PasteImage => {
                tokio::task::spawn_blocking(move || {
                    let res = images::from_clipboard().map_err(|e| e.to_string());
                    let _ = tx.send(Msg::ImageAttached(tab, res));
                });
            }
            Effect::AttachImage(path) => {
                let path = shellexpand::tilde(&path).into_owned();
                self.attach_path(tab, &cfg.workspace.join(path));
            }
            Effect::Copy(text) => {
                let local_clipboard = (cfg!(windows) || cfg!(target_os = "macos"))
                    && std::env::var_os("SSH_CONNECTION").is_none();
                if local_clipboard {
                    tokio::task::spawn_blocking(move || {
                        if let Err(error) = super::copy_text(&text) {
                            let _ = tx.send(Msg::Hint(error.to_string()));
                        }
                    });
                } else {
                    let _ = self.term.writer().flush();
                    if let Err(error) = super::copy_text(&text) {
                        self.app.hint = Some(error.to_string());
                    }
                }
            }
            Effect::DiagramRender(job) => {
                self.send_diagram_job(job);
            }
            Effect::Fork {
                revert,
                target: position,
                session,
                prompt,
                btw_turns,
                draft,
                from_btw,
                btw_req_id,
            } => {
                if revert {
                    let after = self.app.find(tab).map(|t| t.last_seq).unwrap_or_default();
                    self.ensure_subscribed(tab, &session, after, false);
                }
                tokio::spawn(async move {
                    let res = async {
                        let client = rpc_connect(&target, client).await?;
                        let forked: SessionForkResult = client
                            .request(
                                if revert {
                                    "session/revertFork"
                                } else {
                                    "session/fork"
                                },
                                SessionForkParams {
                                    expected_seq: None,
                                    turn_id: position.as_ref().map(|t| t.0.clone()),
                                    boundary: position.map(|t| t.1),
                                    session_id: session.clone(),
                                    workspace: Some(cfg.workspace.to_string_lossy().into_owned()),
                                    config: cfg_path(&cfg),
                                    origin: None,
                                    prompt: None,
                                    name: None,
                                    by_model: false,
                                    btw_turns,
                                },
                            )
                            .await
                            .map_err(|e| rpc_error(e).to_string())?;
                        // A rewound branch does not contain the original message.
                        let mut images = Vec::new();
                        if let Some(original) = &forked.draft {
                            for image in &original.images {
                                images.push(EditorImage::Inline(
                                    fetch_blob(&client, &session, image.clone()).await?,
                                ));
                            }
                        }
                        Ok::<_, String>((forked, images))
                    }
                    .await;
                    let _ = tx.send(Msg::ForkDone {
                        revert,
                        source_tab: tab,
                        result: res,
                        prompt,
                        draft,
                        from_btw,
                        btw_req_id,
                    });
                });
            }
            Effect::Btw {
                session,
                req_id,
                question,
                history,
            } => {
                if let Some(task) = self.btw_tasks.remove(&tab) {
                    task.handle.abort();
                }
                let request_id = format!("tui-{}-{tab}-{req_id}", std::process::id());
                let task_session = session.clone();
                let rpc_request_id = request_id.clone();
                let handle = tokio::spawn(async move {
                    let client = match rpc_connect(&target, client).await {
                        Ok(client) => client,
                        Err(error) => {
                            let _ = tx.send(Msg::BtwDone(tab, req_id, Err(error)));
                            return;
                        }
                    };
                    let mut sub = match client
                        .subscribe::<_, SessionBtwNotification>(
                            "session/btwSubscribe",
                            SessionBtwParams {
                                session_id: session,
                                question,
                                history,
                                request_id: Some(rpc_request_id.clone()),
                                workspace: Some(cfg.workspace.to_string_lossy().into_owned()),
                                config: cfg_path(&cfg),
                                origin: None,
                            },
                            "session/btwUnsubscribe",
                        )
                        .await
                    {
                        Ok(sub) => sub,
                        Err(error) => {
                            let _ = tx.send(Msg::BtwDone(
                                tab,
                                req_id,
                                Err(rpc_error(error).to_string()),
                            ));
                            return;
                        }
                    };
                    let matches_request =
                        |got: &Option<String>| got.as_deref().is_none_or(|id| id == rpc_request_id);
                    while let Some(frame) = sub.next().await {
                        let notif = match frame {
                            Ok(notif) => notif,
                            Err(error) => {
                                let _ = tx.send(Msg::BtwDone(tab, req_id, Err(error.to_string())));
                                return;
                            }
                        };
                        match notif {
                            SessionBtwNotification::Delta { request_id, text }
                                if matches_request(&request_id) =>
                            {
                                if tx.send(Msg::BtwDelta(tab, req_id, text)).is_err() {
                                    return;
                                }
                            }
                            SessionBtwNotification::Reset { request_id }
                                if matches_request(&request_id) =>
                            {
                                if tx.send(Msg::BtwReset(tab, req_id)).is_err() {
                                    return;
                                }
                            }
                            SessionBtwNotification::Done { request_id, text }
                                if matches_request(&request_id) =>
                            {
                                let _ = tx.send(Msg::BtwDone(tab, req_id, Ok(text)));
                                return;
                            }
                            SessionBtwNotification::Cancelled { request_id }
                                if matches_request(&request_id) =>
                            {
                                let _ = tx.send(Msg::BtwCancelled(tab, req_id));
                                return;
                            }
                            SessionBtwNotification::Error {
                                request_id,
                                message,
                            } if matches_request(&request_id) => {
                                let _ = tx.send(Msg::BtwDone(tab, req_id, Err(message)));
                                return;
                            }
                            _ => {}
                        }
                    }
                    let _ = tx.send(Msg::BtwDone(tab, req_id, Err("旁路连接已断开".into())));
                })
                .abort_handle();
                self.btw_tasks.insert(
                    tab,
                    BtwTask {
                        req_id,
                        session_id: task_session,
                        request_id,
                        handle,
                    },
                );
            }
            Effect::CancelBtw => {
                if let Some(task) = self.btw_tasks.remove(&tab) {
                    task.handle.abort();
                    tokio::spawn(async move {
                        if let Ok(client) = rpc_connect(&target, client).await {
                            let _: std::result::Result<crate::rpc::types::EmptyResult, _> = client
                                .request(
                                    "session/btwCancel",
                                    SessionBtwCancelParams {
                                        session_id: task.session_id,
                                        request_id: Some(task.request_id),
                                        workspace: Some(
                                            cfg.workspace.to_string_lossy().into_owned(),
                                        ),
                                        config: cfg_path(&cfg),
                                        origin: None,
                                    },
                                )
                                .await;
                        }
                    });
                }
            }
            Effect::Open(None) => {
                let ws = self.app.tab_workspace(tab);
                let inherited = (ws != self.app.cfg.workspace.as_path()).then(|| ws.to_path_buf());
                self.open_in(None, inherited);
            }
            Effect::Open(Some(session)) => {
                let workspace = self.app.bot_workspaces.get(&session).cloned();
                self.open_in(Some(session), workspace);
            }
            Effect::Search(params) => {
                tokio::spawn(async move {
                    let result = async {
                        let mut request = params.clone();
                        if let Some(path) = &mut request.scope.project
                            && !path.starts_with('~')
                        {
                            *path = cfg.workspace.join(&*path).to_string_lossy().into_owned();
                        }
                        rpc_connect(&target, client)
                            .await?
                            .request("session/search", request)
                            .await
                            .map_err(|e| rpc_error(e).to_string())
                    }
                    .await;
                    let _ = tx.send(Msg::SearchDone(tab, params, result));
                });
            }
            Effect::ReadHit(hit) => {
                tokio::spawn(async move {
                    let result = async {
                        let history: SessionHistoryResult = rpc_connect(&target, client)
                            .await?
                            .request(
                                "session/history",
                                SessionHistoryParams {
                                    session_id: hit.session_id.clone(),
                                    after: hit.seq - 1,
                                    limit: Some(1),
                                    origin: None,
                                },
                            )
                            .await
                            .map_err(|e| rpc_error(e).to_string())?;
                        history
                            .events
                            .into_iter()
                            .next()
                            .filter(|e| e.seq == hit.seq && e.cursor == hit.cursor)
                            .ok_or_else(|| "原消息已不存在".to_owned())
                    }
                    .await;
                    let _ = tx.send(Msg::HitDone(tab, hit, result));
                });
            }
            Effect::LoadHistoryAround {
                session,
                seq,
                before,
                after,
                mode,
            } => {
                tokio::spawn(async move {
                    let result = async {
                        let window: SessionHistoryAroundResult = rpc_connect(&target, client)
                            .await?
                            .request(
                                "session/historyAround",
                                SessionHistoryAroundParams {
                                    session_id: session.clone(),
                                    seq,
                                    before: Some(before),
                                    after: Some(after),
                                    origin: None,
                                },
                            )
                            .await
                            .map_err(|e| rpc_error(e).to_string())?;
                        let events = window
                            .events
                            .into_iter()
                            .map(|e| praxis_store::Event {
                                seq: e.seq,
                                cursor: e.cursor,
                                at: e.at,
                                turn: e.turn_id,
                                kind: e.kind,
                                payload: e.payload,
                            })
                            .collect();
                        Ok::<_, String>((events, window.before_truncated, window.after_truncated))
                    }
                    .await;
                    let _ = tx.send(Msg::HistoryWindowLoaded(tab, session, mode, result));
                });
            }
            Effect::SearchForum { query, offset } => {
                tokio::spawn(async move {
                    let result = async {
                        let trimmed = query.trim();
                        rpc_connect(&target, client)
                            .await?
                            .request(
                                "forum/list",
                                ForumListParams {
                                    search: (!trimmed.is_empty()).then(|| trimmed.to_owned()),
                                    limit: Some(30),
                                    offset: (offset > 0).then_some(offset),
                                    ..Default::default()
                                },
                            )
                            .await
                            .map_err(|e| rpc_error(e).to_string())
                    }
                    .await;
                    let _ = tx.send(Msg::ForumSearchDone(tab, query, offset, result));
                });
            }
            Effect::ReadForumPost { req_id, post_id } => {
                tokio::spawn(async move {
                    let result = async {
                        rpc_connect(&target, client)
                            .await?
                            .request(
                                "forum/get",
                                ForumGetParams {
                                    post_id,
                                    origin: None,
                                },
                            )
                            .await
                            .map_err(|e| rpc_error(e).to_string())
                    }
                    .await;
                    let _ = tx.send(Msg::ForumPostDone(tab, req_id, result));
                });
            }
            Effect::CreateWorkspace { path, git_init } => {
                tokio::spawn(async move {
                    let result = async {
                        rpc_connect(&target, client)
                            .await?
                            .request(
                                "workspace/create",
                                WorkspaceCreateParams {
                                    path,
                                    git_init: Some(git_init),
                                    trust: None,
                                    origin: None,
                                },
                            )
                            .await
                            .map_err(|e| rpc_error(e).to_string())
                    }
                    .await;
                    let _ = tx.send(Msg::WorkspaceCreated(tab, result));
                });
            }
            Effect::ListExternal(params) => {
                tokio::spawn(async move {
                    let source = params.source.clone();
                    let result = async {
                        rpc_connect(&target, client)
                            .await?
                            .request("external/list", params)
                            .await
                            .map_err(|e| rpc_error(e).to_string())
                    }
                    .await;
                    let _ = tx.send(Msg::ExternalListed(tab, source, result));
                });
            }
            Effect::ReadExternal(params, request) => {
                tokio::spawn(async move {
                    let result = async {
                        rpc_connect(&target, client)
                            .await?
                            .request("external/read", params)
                            .await
                            .map_err(|e| rpc_error(e).to_string())
                    }
                    .await;
                    let _ = tx.send(Msg::ExternalRead(tab, request, result));
                });
            }
            Effect::ImportExternal(mut params) => {
                params.config = cfg_path(&cfg);
                if let Some(workspace) = &mut params.workspace {
                    let path = Path::new(workspace);
                    if path.is_relative() && !path.starts_with("~") {
                        *workspace = cfg.workspace.join(path).to_string_lossy().into_owned();
                    }
                }
                tokio::spawn(async move {
                    let resume = params.resume;
                    let result = async {
                        rpc_connect(&target, client)
                            .await?
                            .request("external/import", params)
                            .await
                            .map_err(|e| rpc_error(e).to_string())
                    }
                    .await;
                    let _ = tx.send(Msg::ExternalImported(tab, resume, result));
                });
            }
            Effect::FavoriteAnswer {
                workspace,
                session_id,
                seq,
                question,
                answer,
            } => {
                let workspace = if workspace.is_empty() {
                    cfg.workspace.to_string_lossy().into_owned()
                } else {
                    workspace
                };
                tokio::spawn(async move {
                    let result = async {
                        rpc_connect(&target, client)
                            .await?
                            .request(
                                "forum/favorite",
                                ForumFavoriteParams {
                                    workspace,
                                    session_id,
                                    seq,
                                    question,
                                    answer,
                                    title: None,
                                    tags: None,
                                    origin: None,
                                },
                            )
                            .await
                            .map_err(|e| rpc_error(e).to_string())
                    }
                    .await;
                    let _ = tx.send(Msg::FavoriteDone(tab, result));
                });
            }
            Effect::JumpHit { .. } => {}
            Effect::Peek(session) => {
                tokio::spawn(async move {
                    let result = fetch_peek(&target, client, &cfg, &session).await;
                    let _ = tx.send(Msg::PeekDone(session, result));
                });
            }
            Effect::Refresh => {
                tokio::spawn(async move {
                    let res = fetch_board(&target, client, &cfg).await;
                    let _ = tx.send(Msg::BoardDone(res));
                });
            }
            // The app handles these itself.
            Effect::Close
            | Effect::Board
            | Effect::OpenFile(_)
            | Effect::EditFile(_)
            | Effect::PreviewFile(_)
            | Effect::OpenArtifact(_)
            | Effect::Files
            | Effect::NewTerminal => {}
            Effect::OpenTerminal {
                tab_id,
                workspace,
                cols,
                rows,
            } => {
                tokio::spawn(async move {
                    let res = async {
                        let client = rpc_connect(&target, client).await?;
                        let info: TerminalInfo = client
                            .request(
                                "terminal/create",
                                TerminalCreateParams {
                                    workspace: Some(workspace.to_string_lossy().into_owned()),
                                    session_id: None,
                                    cols: Some(cols),
                                    rows: Some(rows),
                                    title: None,
                                    origin: None,
                                },
                            )
                            .await
                            .map_err(|e| rpc_error(e).to_string())?;
                        Ok::<_, String>(info)
                    }
                    .await;
                    match res {
                        Ok(info) => {
                            let _ = tx.send(Msg::TerminalOpened { tab_id, info });
                        }
                        Err(error) => {
                            let _ = tx.send(Msg::TerminalOpenFailed { tab_id, error });
                        }
                    }
                });
            }
            Effect::TerminalWrite { terminal_id, data } => {
                let _ = self.pty_tx.send(PtyWork::Write {
                    target,
                    client,
                    terminal_id,
                    data,
                });
            }
            Effect::TerminalResize {
                terminal_id,
                cols,
                rows,
            } => {
                let _ = self.pty_tx.send(PtyWork::Resize {
                    target,
                    client,
                    terminal_id,
                    cols,
                    rows,
                });
            }
            Effect::TerminalClose { terminal_id } => {
                if let Some((_, _, handle)) = self.terminal_subs.remove(&tab) {
                    handle.abort();
                }
                tokio::spawn(async move {
                    if let Ok(client) = rpc_connect(&target, client).await {
                        let _ = client
                            .request::<_, crate::rpc::types::EmptyResult>(
                                "terminal/close",
                                TerminalCloseParams {
                                    terminal_id,
                                    origin: None,
                                },
                            )
                            .await;
                    }
                });
            }
            Effect::RefreshWorkspaceFiles => self.refresh_workspace_files(),
            Effect::Handoff { session, command } => {
                let source_ws = self.app.tab_workspace(tab).to_path_buf();
                let (default_model, default_effort) = self
                    .app
                    .find(tab)
                    .map(|t| (t.model.clone(), t.effort.clone()))
                    .unwrap_or((None, None));
                match command {
                    HandoffCommand::Open {
                        through_seq,
                        before,
                        after,
                        files,
                        format,
                        note,
                        output,
                        target: explicit_target,
                    } => {
                        tokio::spawn(async move {
                            let result = open_handoff_session(
                                &target,
                                client,
                                &cfg,
                                session,
                                HandoffOpenRequest {
                                    workspace: source_ws,
                                    through_seq,
                                    before,
                                    after,
                                    files,
                                    format,
                                    note,
                                    output,
                                    explicit_target,
                                    advisor_question: None,
                                    default_model,
                                    default_effort,
                                },
                            )
                            .await;
                            let _ = tx.send(Msg::SessionOpened { tab, result });
                        });
                    }
                    command => {
                        tokio::spawn(async move {
                            let result = async {
                                let client = rpc_connect(&target, client)
                                    .await
                                    .map_err(|e| e.to_string())?;
                                let (handoff, output_path): (HandoffResult, Option<String>) =
                                    match command {
                                        HandoffCommand::Create {
                                            through_seq,
                                            before,
                                            after,
                                            files,
                                            format,
                                            note,
                                            output,
                                        } => {
                                            let session_id = session.ok_or_else(|| {
                                                "当前还没有会话，请先发送一条消息后再生成交接"
                                                    .to_owned()
                                            })?;
                                            let res: HandoffResult = client
                                                .request(
                                                    "session/handoff",
                                                    SessionHandoffParams {
                                                        session_id,
                                                        through_seq,
                                                        before,
                                                        after,
                                                        files,
                                                        format,
                                                        note,
                                                        origin: None,
                                                    },
                                                )
                                                .await
                                                .map_err(|e| rpc_error(e).to_string())?;
                                            (res, output)
                                        }
                                        HandoffCommand::Show { handoff_id, output } => {
                                            let res: HandoffResult = client
                                                .request(
                                                    "session/handoffRead",
                                                    SessionHandoffReadParams {
                                                        handoff_id,
                                                        session_id: None,
                                                        origin: None,
                                                    },
                                                )
                                                .await
                                                .map_err(|e| rpc_error(e).to_string())?;
                                            (res, output)
                                        }
                                        HandoffCommand::Open { .. } => unreachable!(),
                                    };
                                let written = output_path.map(|path| {
                                    write_handoff_output(&path, &handoff.prompt)
                                        .map(|p| p.display().to_string())
                                });
                                Ok((handoff, written))
                            }
                            .await;
                            let _ = tx.send(Msg::HandoffDone { tab, result });
                        });
                    }
                }
            }
            Effect::Memory(command) => {
                let current_session = self.app.find(tab).and_then(|t| t.session.clone());
                tokio::spawn(async move {
                    let result =
                        run_memory_command(&target, client, &cfg, current_session, command).await;
                    let _ = tx.send(Msg::QueryDone(tab, result));
                });
            }
            Effect::Digest { session, global } => {
                tokio::spawn(async move {
                    let result = async {
                        let client = rpc_connect(&target, client).await?;
                        let ws = cfg.workspace.to_string_lossy().into_owned();
                        let res: MemoryDigestResult = client
                            .request(
                                "memory/digest",
                                MemoryDigestParams {
                                    session_id: session,
                                    scope: Some(if global { "global" } else { "project" }.into()),
                                    save: Some(true),
                                    workspace: Some(ws),
                                    origin: None,
                                },
                            )
                            .await
                            .map_err(|e| rpc_error(e).to_string())?;
                        if res.memories.is_empty() {
                            return Ok::<_, String>("未能从当前会话提炼出记忆".to_owned());
                        }
                        let mut lines =
                            vec![format!("已提炼并保存 {} 条记忆：", res.memories.len())];
                        for m in &res.memories {
                            lines.push(format!("  {} · {} — {}", m.id, m.title, m.file_path));
                        }
                        Ok(lines.join("\n"))
                    }
                    .await;
                    let _ = tx.send(Msg::QueryDone(tab, result));
                });
            }
            Effect::Ports { session, command } => {
                tokio::spawn(async move {
                    let result = run_ports_command(&target, client, &cfg, session, command).await;
                    let _ = tx.send(Msg::QueryDone(tab, result));
                });
            }
            Effect::Advisor {
                session,
                target: explicit_target,
                question,
                default_model,
                default_effort,
            } => {
                let source_ws = self.app.tab_workspace(tab).to_path_buf();
                tokio::spawn(async move {
                    let result = open_handoff_session(
                        &target,
                        client,
                        &cfg,
                        Some(session),
                        HandoffOpenRequest {
                            workspace: source_ws,
                            through_seq: None,
                            before: None,
                            after: None,
                            files: Vec::new(),
                            format: Some(HandoffFormat::Prompt),
                            note: None,
                            output: None,
                            explicit_target,
                            advisor_question: Some(question),
                            default_model,
                            default_effort,
                        },
                    )
                    .await;
                    let _ = tx.send(Msg::SessionOpened { tab, result });
                });
            }
            Effect::Attention => {}
            Effect::ReadArtifact(req) => {
                let id = req.id;
                let epoch = req.epoch;
                tokio::spawn(async move {
                    let result = async {
                        let client = rpc_connect(&target, client)
                            .await
                            .map_err(|e| e.to_string())?;
                        let chunk: ArtifactReadResult = client
                            .request(
                                "artifacts/read",
                                ArtifactsReadParams {
                                    session_id: Some(req.session),
                                    reference: req.reference,
                                    offset: 0,
                                    limit: Some(64 * 1024),
                                    caller: None,
                                    origin: None,
                                },
                            )
                            .await
                            .map_err(|e| rpc_error(e).to_string())?;
                        let bytes = base64::engine::general_purpose::STANDARD
                            .decode(chunk.data.as_bytes())
                            .map_err(|e| format!("无法解码归档内容: {e}"))?;
                        Ok((chunk.name, chunk.sha256, bytes, !chunk.eof))
                    }
                    .await;
                    let _ = tx.send(Msg::ArtifactReadDone { id, epoch, result });
                });
            }
            Effect::ReadFile(req) => {
                let workspace = req.workspace.clone();
                let fallback = req.fallback.clone();
                let fallback_line = req.fallback_line;
                let id = req.id;
                let epoch = req.epoch;
                let base_edit_gen = req.base_edit_gen;
                tokio::spawn(async move {
                    let result = async {
                        let client = rpc_connect(&target, client)
                            .await
                            .map_err(|e| (None, e.to_string()))?;
                        let read: WorkspaceFileReadResult = client
                            .request(
                                "workspace/fileRead",
                                WorkspaceFileReadParams {
                                    workspace: req.workspace,
                                    path: req.path,
                                    origin: None,
                                    if_revision: req.if_revision,
                                },
                            )
                            .await
                            .map_err(|e| (rpc_error_code(&e), rpc_error(e).to_string()))?;
                        Ok(read)
                    }
                    .await;
                    let _ = tx.send(Msg::FileReadDone {
                        id,
                        epoch,
                        base_edit_gen,
                        fallback,
                        fallback_line,
                        workspace,
                        result,
                    });
                });
            }
            Effect::WriteFile(req) => {
                let id = req.id;
                let epoch = req.epoch;
                let bytes_base64 = base64::engine::general_purpose::STANDARD.encode(&req.bytes);
                tokio::spawn(async move {
                    let result = async {
                        let client = rpc_connect(&target, client)
                            .await
                            .map_err(|e| (None, e.to_string()))?;
                        let written: WorkspaceFileWriteResult = client
                            .request(
                                "workspace/fileWrite",
                                WorkspaceFileWriteParams {
                                    workspace: req.workspace,
                                    path: req.path,
                                    expected_revision: req.expected_revision,
                                    bytes_base64,
                                    origin: None,
                                },
                            )
                            .await
                            .map_err(|e| (rpc_error_code(&e), rpc_error(e).to_string()))?;
                        Ok(written)
                    }
                    .await;
                    let _ = tx.send(Msg::FileWriteDone { id, epoch, result });
                });
            }
            Effect::ExportFile(req) => {
                let bytes_base64 = base64::engine::general_purpose::STANDARD.encode(&req.bytes);
                tokio::spawn(async move {
                    let result = async {
                        let client = rpc_connect(&target, client)
                            .await
                            .map_err(|e| e.to_string())?;
                        let written: WorkspaceFileWriteResult = client
                            .request(
                                "workspace/fileWrite",
                                WorkspaceFileWriteParams {
                                    workspace: req.workspace,
                                    path: req.path,
                                    expected_revision: None,
                                    bytes_base64,
                                    origin: None,
                                },
                            )
                            .await
                            .map_err(|e| rpc_error(e).to_string())?;
                        Ok(written)
                    }
                    .await;
                    let _ = tx.send(Msg::FileExportDone(result));
                });
            }
            Effect::Diff(request) => {
                tokio::spawn(async move {
                    let res = async {
                        let client = rpc_connect(&target, client).await?;
                        let diff: WorkspaceDiffResult = client
                            .request(
                                "workspace/diff",
                                WorkspaceDiffParams {
                                    scope: request.scope,
                                    revision: request.revision.clone(),
                                    path: request.path.clone(),
                                    workspace: cfg.workspace.to_string_lossy().into_owned(),
                                    origin: None,
                                },
                            )
                            .await
                            .map_err(|e| rpc_error(e).to_string())?;
                        Ok::<_, String>(Box::new(diff))
                    }
                    .await;
                    let _ = tx.send(Msg::DiffDone(tab, request, res));
                });
            }
            Effect::Images(mode) => {
                if let Some(mode) = mode {
                    self.app.pictures.set(mode);
                }
                self.app.hint = Some(format!("图片 · {}", self.app.pictures.label()));
            }
            Effect::Sidebar(mode) => {
                self.app.sidebar_mode = mode;
                self.app.reflow = true;
            }
            Effect::Quit => self.app.quit = true,
        }
    }

    fn refresh_active_workspace(&self) {
        self.refresh_branch();
        self.refresh_skills();
        self.refresh_workspace_files();
    }

    /// Read the branch and the changed lines of the active workspace in the background.
    fn refresh_branch(&self) {
        self.refresh_branch_for(self.app.active_workspace().to_path_buf());
    }

    fn refresh_branch_for(&self, ws_path: PathBuf) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let workspace = ws_path.to_string_lossy().into_owned();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            if let Ok(value) = client
                .request::<_, WorkspaceGitResult>(
                    "workspace/git",
                    WorkspaceDiffParams {
                        scope: Default::default(),
                        revision: None,
                        path: None,
                        workspace,
                        origin: None,
                    },
                )
                .await
            {
                let _ = tx.send(Msg::Branch(ws_path, value));
            }
        });
    }

    fn refresh_skills(&self) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let ws_path = self.app.active_workspace().to_path_buf();
        let ws = ws_path.to_string_lossy().into_owned();
        let cfg_file = cfg_path(&self.app.cfg);
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let Ok(val) = client
                .request::<_, Value>(
                    "skills/list",
                    WorkspaceConfigParams {
                        workspace: Some(ws.clone()),
                        config: cfg_file.clone(),
                        origin: None,
                    },
                )
                .await
            else {
                return;
            };
            let skills: Vec<(String, String)> = val["skills"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|skill| {
                    let name = skill["name"].as_str()?.to_owned();
                    let desc = skill["description"].as_str().unwrap_or_default().to_owned();
                    Some((name, desc))
                })
                .collect();
            let _ = tx.send(Msg::SkillsLoaded(ws_path.clone(), skills));
            if let Ok(value) = client
                .request::<_, Value>(
                    "mcp/list",
                    WorkspaceConfigParams {
                        workspace: Some(ws),
                        config: cfg_file,
                        origin: None,
                    },
                )
                .await
                && let Some(servers) = value["servers"].as_array()
            {
                let _ = tx.send(Msg::McpCount(
                    ws_path,
                    servers
                        .iter()
                        .filter(|s| s["enabled"].as_bool() == Some(true))
                        .count(),
                    servers.len(),
                ));
            }
        });
    }

    fn refresh_workspace_files(&self) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let ws_path = self.app.active_workspace().to_path_buf();
        let ws = ws_path.to_string_lossy().into_owned();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let Ok(res) = client
                .request::<_, WorkspaceCompleteResult>(
                    "workspace/complete",
                    WorkspaceCompleteParams {
                        workspace: ws,
                        prefix: String::new(),
                        recursive: Some(true),
                        origin: None,
                    },
                )
                .await
            else {
                return;
            };
            let _ = tx.send(Msg::WorkspaceFilesLoaded(ws_path, res.entries));
        });
    }

    /// A new worker follows the tab; the frames of the one before are dropped.
    fn follow(&mut self, tab: u64) -> u64 {
        self.generation += 1;
        if let Some(tab) = self.app.find(tab) {
            tab.generation = self.generation;
        }
        self.generation
    }

    /// The session picker shows the workspace as it is now, so it is read
    /// again whenever something happens in the workspace.
    fn refresh_sessions(&mut self) {
        if matches!(
            self.app.popups.last(),
            Some(Popup::Picker(picker)) if picker.kind == PickerKind::Sessions
        ) {
            self.effect(self.app.id, Effect::Sessions);
        }
    }

    /// Show a session in its tab, in a new one when it has none, or an empty
    /// new session.
    fn open(&mut self, session: Option<String>) {
        self.open_in(session, None);
    }

    fn open_in(&mut self, session: Option<String>, workspace: Option<PathBuf>) {
        let Some(id) = session else {
            let cross_ws = workspace
                .as_deref()
                .is_some_and(|ws| ws != self.app.cfg.workspace.as_path());
            self.app.new_tab_in(None, workspace);
            if cross_ws {
                self.refresh_workspace_files();
            }
            return;
        };
        if let Some(index) = self.app.tab_of(&id) {
            self.app.switch(index);
            if let Some(ws) = workspace
                && self.app.workspace.as_ref() != Some(&ws)
            {
                self.app.workspace = Some(ws);
                let active_id = self.app.id;
                if let Some(tab) = self.app.find(active_id) {
                    tab.workspace_files = Default::default();
                }
                self.refresh_workspace_files();
            }
            return;
        }
        let cross_ws = workspace
            .as_deref()
            .is_some_and(|ws| ws != self.app.cfg.workspace.as_path());
        let effects = self
            .app
            .open_tab_in(id, (None, None), Vec::new(), workspace);
        self.effects(effects);
        if cross_ws {
            self.refresh_workspace_files();
        }
    }

    /// The tabs of the last run in this workspace, then the session the
    /// command line names and the first message.
    fn restore(
        &mut self,
        session: Option<String>,
        first_message: Option<String>,
        known: &HashSet<String>,
    ) {
        let saved = load_tabs(self.tabs_path.as_deref());
        for id in saved.sessions {
            if known.contains(&id) {
                self.open(Some(id));
            }
        }
        if let Some(index) = saved.active.and_then(|id| self.app.tab_of(&id)) {
            self.app.switch(index);
        }
        // The first message goes to the session the command line names, or
        // starts a new one.
        if session.is_some() {
            self.open(session);
            if first_message.is_some() {
                self.app.initial = first_message;
            }
        } else if let Some(msg) = first_message {
            if self.app.tabs().len() == 1 && self.app.session.is_none() && self.app.cells.is_empty()
            {
                self.app.initial = Some(msg);
            } else {
                self.app.new_tab(Some(msg));
            }
        }
    }

    fn save_tabs(&mut self) {
        self.app.tabs_changed = false;
        let Some(path) = self.tabs_path.clone() else {
            return;
        };
        let (sessions, active) = self.app.open_sessions();
        let saved = SavedTabs { sessions, active };
        let bytes = match serde_json::to_vec(&saved) {
            Ok(bytes) => bytes,
            Err(error) => {
                self.app.hint = Some(format!("标签页未保存 · {error}"));
                return;
            }
        };
        let seq = self.tabs_save_seq.fetch_add(1, Ordering::AcqRel) + 1;
        if self.app.quit {
            let written = path
                .parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| std::fs::write(&path, &bytes));
            if let Err(error) = written {
                self.app.hint = Some(format!("标签页未保存 · {error}"));
            }
            return;
        }
        let latest = Arc::clone(&self.tabs_save_seq);
        let tx = self.tx.clone();
        tokio::task::spawn_blocking(move || {
            if seq != latest.load(Ordering::Acquire) {
                return;
            }
            let written = path
                .parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| std::fs::write(&path, &bytes));
            if let Err(error) = written {
                let _ = tx.send(Msg::Hint(format!("标签页未保存 · {error}")));
            }
        });
    }

    /// Ask for what a login needs in a form, or run it in the background. The
    /// terminal stays as it is: keys come from forms and Esc stops a login
    /// that waits for the browser.
    #[cfg(feature = "local")]
    fn auth(&mut self, command: AuthCommand) {
        let path = self.app.cfg.config_path.clone();
        let providers = Config::auth_providers_from(&path);
        let field = |label, value: Option<String>, secret| Field {
            label,
            value: value.unwrap_or_default(),
            secret,
        };
        let form = match command {
            AuthCommand::Login { provider, account } => {
                let Some(info) = providers.iter().find(|p| p.id == provider) else {
                    self.app
                        .error(format!("unknown login provider {provider:?}"));
                    return;
                };
                if info.method == AuthMethod::OAuth {
                    self.app
                        .notice(format!("正在登录 {} · Esc 取消", info.label));
                    let command = AuthCommand::Login { provider, account };
                    self.run_auth(command, path, providers);
                    return;
                }
                let title = match &account {
                    Some(name) => format!("{} ({name}) API key", info.label),
                    None => format!("{} API key", info.label),
                };
                let kind = FormKind::ApiKey {
                    label: info.label.clone(),
                    provider,
                    account,
                };
                Form::new(kind, title, vec![field("API key", None, true)])
            }
            AuthCommand::LoginCustom {
                provider,
                account,
                base_url,
                api,
            } => Form::new(
                FormKind::Custom { account },
                "自定义 provider".into(),
                vec![
                    field("Provider id", provider, false),
                    field("Base URL", base_url, false),
                    field(
                        "API format (1 openai-responses · 2 openai-completions · 3 anthropic-messages)",
                        api,
                        false,
                    ),
                    field("API key", None, true),
                ],
            ),
            AuthCommand::AddAccount => Form::new(
                FormKind::Account,
                "添加账号".into(),
                vec![
                    field("Provider id", None, false),
                    field("Account name", None, false),
                ],
            ),
            command => {
                self.run_auth(command, path, providers);
                return;
            }
        };
        self.app.popups.push(Popup::Form(form));
    }

    #[cfg(feature = "local")]
    fn run_auth(
        &mut self,
        command: AuthCommand,
        path: PathBuf,
        providers: Vec<crate::auth::AuthProvider>,
    ) {
        let provider = match &command {
            AuthCommand::Login { provider, .. } | AuthCommand::Use { provider, .. } => {
                Some(provider.clone())
            }
            _ => None,
        };
        let tx = self.tx.clone();
        self.spawn_login(provider, async move {
            let show = move |text: &str| {
                let _ = tx.send(Msg::LoginPrompt(text.to_owned()));
            };
            command
                .execute(&path, &AuthStore::new(&path), &providers, &show)
                .await
                .map_err(|error| error.to_string())
        });
    }

    #[cfg(feature = "local")]
    fn spawn_login(
        &mut self,
        provider: Option<String>,
        work: impl Future<Output = std::result::Result<String, String>> + Send + 'static,
    ) {
        let tx = self.tx.clone();
        let task = tokio::spawn(async move {
            let _ = tx.send(Msg::LoginDone(provider, work.await));
        });
        if let Some(earlier) = self.login.replace(task.abort_handle()) {
            earlier.abort();
        }
    }

    #[cfg(feature = "local")]
    fn form(&mut self, kind: FormKind, values: Vec<String>) {
        let path = self.app.cfg.config_path.clone();
        match kind {
            FormKind::Timeouts => {
                let parsed = values
                    .iter()
                    .map(|s| s.trim().parse::<u64>())
                    .collect::<std::result::Result<Vec<_>, _>>();
                let Ok(ms) = parsed else {
                    self.app.error("请输入非负整数毫秒数");
                    return;
                };
                let t = crate::config::Timeouts {
                    acp_connect_ms: ms[0],
                    acp_commands_ms: ms[1],
                    acp_idle_ms: ms[2],
                    acp_compact_ms: ms[3],
                    hook_ms: ms[4],
                    shell_ms: ms[5],
                    goal_check_ms: ms[6],
                };
                match t.save(&path) {
                    Ok(()) => self.app.notice("已保存，适用于新会话和新 ACP 连接"),
                    Err(e) => self.app.error(e.to_string()),
                }
            }
            FormKind::ApiKey {
                label,
                provider,
                account,
            } => {
                let result = AuthStore::new(&path)
                    .save_api_key(&provider, account.as_deref(), &values[0])
                    .map(|()| format!("{label} connected"))
                    .map_err(|error| error.to_string());
                self.login_done(Some(provider), result);
            }
            FormKind::Custom { account } => {
                let api = match crate::auth::parse_custom_api_choice(&values[2]) {
                    Ok(api) => api,
                    Err(error) => {
                        self.app.error(error.to_string());
                        return;
                    }
                };
                let id = values[0].trim().to_owned();
                let state_dir = self.app.cfg.state_dir.clone();
                self.app.notice(format!("正在连接 {id} · Esc 取消"));
                self.spawn_login(Some(id.clone()), async move {
                    let store = AuthStore::new(&path);
                    let connected = crate::auth::connect_custom(
                        &path,
                        &store,
                        &id,
                        account.as_deref(),
                        &values[1],
                        api,
                        &values[3],
                    )
                    .await
                    .map_err(|error| error.to_string())?;
                    // Models the provider lists without a context window take it
                    // from this data; a session opened before it arrives would
                    // keep the default.
                    let _ = tokio::task::spawn_blocking(move || {
                        crate::config::refresh_model_metadata_if_stale(&state_dir).is_ok()
                    })
                    .await;
                    Ok(connected)
                });
            }
            FormKind::Account => self.auth(AuthCommand::Login {
                provider: values[0].trim().to_owned(),
                account: Some(values[1].trim().to_owned()),
            }),
        }
    }

    /// Report a login. A tab without a model takes the default of the
    /// provider, or asks for one when the provider has none.
    #[cfg(feature = "local")]
    fn login_done(
        &mut self,
        provider: Option<String>,
        result: std::result::Result<String, String>,
    ) {
        self.dirty = true;
        match result {
            Ok(report) => self.app.notice(report),
            Err(error) => {
                self.app.error(error);
                return;
            }
        }
        let Some(id) = provider.filter(|_| self.app.model.is_none()) else {
            return;
        };
        let default = Config::auth_providers_from(&self.app.cfg.config_path)
            .into_iter()
            .find(|p| p.id == id)
            .and_then(|p| p.default_model);
        match default {
            Some(model) => self.app.model = Some(format!("{id}/{model}")),
            None => self.effect(
                self.app.id,
                Effect::Models {
                    refresh: false,
                    preview: false,
                },
            ),
        }
    }
}

fn cfg_path(cfg: &WorkerConfig) -> Option<String> {
    cfg.config_explicit
        .then(|| cfg.config_path.to_string_lossy().into_owned())
}

async fn request_jobs(
    target: &RpcTarget,
    existing: Option<Arc<RpcClient>>,
    request: JobRequest,
) -> std::result::Result<JobUpdate, String> {
    let client = rpc_connect(target, existing).await?;
    match request {
        JobRequest::List => client
            .request("jobs/list", JobsListParams::default())
            .await
            .map(|result: JobsListResult| JobUpdate::List(result.jobs)),
        JobRequest::Get(job_id) => client
            .request(
                "jobs/get",
                JobsGetParams {
                    job_id,
                    session_id: None,
                    caller: None,
                    origin: None,
                },
            )
            .await
            .map(JobUpdate::Info),
        JobRequest::Read(params) => client
            .request("jobs/read", params)
            .await
            .map(JobUpdate::Log),
        JobRequest::Stop(job_id) => client
            .request(
                "jobs/stop",
                JobsStopParams {
                    job_id,
                    stopped_by: Some("user".into()),
                    caller: None,
                    origin: None,
                },
            )
            .await
            .map(JobUpdate::Info),
    }
    .map_err(|e| rpc_error(e).to_string())
}

fn show_external_page(
    tab: &mut super::state::Tab,
    request: Option<Arc<()>>,
    result: std::result::Result<ExternalReadResult, String>,
) {
    if let Some(request) = request {
        for popup in tab.popups.iter_mut().rev() {
            if let Popup::Pager(pager) = popup
                && let popup::PagerSource::External(page) = &mut pager.source
                && page
                    .pending
                    .as_ref()
                    .is_some_and(|pending| Arc::ptr_eq(pending, &request))
            {
                page.pending = None;
                match result {
                    Ok(res) => {
                        let mut lines = external_message_lines(res.messages);
                        lines.append(&mut page.lines);
                        page.lines = lines;
                        page.before = res.before;
                        page.total = res.total;
                        pager.scroll = 0;
                    }
                    Err(error) => page.error = Some(error),
                }
                return;
            }
        }
        return;
    }
    match result {
        Ok(res) => {
            let session = res.session;
            let title = external_text(&format!(
                "{}/{} · {}",
                session.source, session.id, session.title
            ));
            let mut pager = popup::Pager::new(
                &title,
                popup::PagerSource::External(popup::ExternalPager {
                    source: session.source,
                    id: session.id,
                    lines: external_message_lines(res.messages),
                    before: res.before,
                    total: res.total,
                    pending: None,
                    error: None,
                }),
            );
            pager.scroll = 0;
            tab.popups.push(Popup::Pager(pager));
        }
        Err(error) => tab.hint = Some(error),
    }
}

fn external_message_lines(messages: Vec<ExternalMessage>) -> Vec<ratatui::text::Line<'static>> {
    use ratatui::text::Line;
    let mut lines = Vec::new();
    for message in messages {
        lines.push(Line::raw(external_text(&format!(
            "[{}] {}",
            message.at, message.role
        ))));
        lines.extend(
            message
                .text
                .lines()
                .map(|line| Line::raw(external_text(&line.replace('\t', "    ")))),
        );
        lines.push(Line::raw(""));
    }
    lines
}

fn external_text(text: &str) -> String {
    text.chars().filter(|ch| !ch.is_control()).collect()
}

async fn rpc_connect(
    target: &RpcTarget,
    existing: Option<Arc<RpcClient>>,
) -> std::result::Result<Arc<RpcClient>, String> {
    if let Some(client) = existing
        && client.inner().is_connected()
    {
        return Ok(client);
    }
    target
        .connect_required(true, "praxis-tui")
        .await
        .map(Arc::new)
        .map_err(|e| e.to_string())
}

#[allow(clippy::too_many_arguments)]
async fn subscribe_session_task(
    tab: u64,
    sub_id: u64,
    session: String,
    after: i64,
    snapshot_only: bool,
    target: RpcTarget,
    existing: Option<Arc<RpcClient>>,
    tx: UnboundedSender<Msg>,
) {
    let client = match rpc_connect(&target, existing).await {
        Ok(client) => client,
        Err(error) => {
            tracing::warn!(
                session_id = %session,
                error = %error,
                "session subscription connect failed"
            );
            let _ = tx.send(Msg::SubClosed(tab, session, sub_id));
            return;
        }
    };
    let sub_res = if snapshot_only {
        client.subscribe_session_snapshot(&session).await
    } else {
        client.subscribe_session(&session, after).await
    };
    let mut sub = match sub_res {
        Ok(sub) => sub,
        Err(error) => {
            tracing::warn!(
                session_id = %session,
                error = %error,
                "session subscribe failed"
            );
            let _ = tx.send(Msg::SubClosed(tab, session, sub_id));
            return;
        }
    };
    let mut caught_up = false;
    let mut backfill = Vec::new();
    while let Some(item) = sub.next().await {
        let notif = match item {
            Ok(notif) => notif,
            Err(error) => {
                tracing::warn!(
                    session_id = %session,
                    error = %error,
                    "session subscription stream error"
                );
                break;
            }
        };
        match notif {
            SessionNotification::Event {
                seq,
                cursor,
                at,
                turn_id,
                kind,
                payload,
            } => {
                let event = praxis_store::Event {
                    seq,
                    cursor,
                    at,
                    turn: turn_id,
                    kind,
                    payload,
                };
                if caught_up {
                    if tx.send(Msg::SubEvent(tab, session.clone(), event)).is_err() {
                        return;
                    }
                } else {
                    backfill.push(event);
                }
            }
            SessionNotification::Delta { turn_id, delta } if caught_up => {
                if tx
                    .send(Msg::SubDelta(
                        tab,
                        session.clone(),
                        turn_id,
                        delta,
                        DeltaKind::Text,
                    ))
                    .is_err()
                {
                    return;
                }
            }
            SessionNotification::ReasoningDelta { turn_id, delta } if caught_up => {
                if tx
                    .send(Msg::SubDelta(
                        tab,
                        session.clone(),
                        turn_id,
                        delta,
                        DeltaKind::Reasoning,
                    ))
                    .is_err()
                {
                    return;
                }
            }
            // The reply turned to a call: its reasoning is complete.
            SessionNotification::ToolCallStarted { turn_id } if caught_up => {
                if tx
                    .send(Msg::SubDelta(
                        tab,
                        session.clone(),
                        turn_id,
                        String::new(),
                        DeltaKind::ToolCall,
                    ))
                    .is_err()
                {
                    return;
                }
            }
            SessionNotification::Delta { .. }
            | SessionNotification::ReasoningDelta { .. }
            | SessionNotification::ToolCallStarted { .. } => {}
            SessionNotification::State {
                caught_up: true,
                progress,
                busy,
                turn_id,
                model,
                effort,
                ..
            } => {
                caught_up = true;
                let drained = std::mem::take(&mut backfill);
                if tx
                    .send(Msg::SubState {
                        progress,
                        tab,
                        session: session.clone(),
                        events: drained,
                        busy,
                        turn_id,
                        model,
                        effort,
                    })
                    .is_err()
                {
                    return;
                }
            }
            SessionNotification::State { .. } => {}
        }
    }
    tracing::debug!(session_id = %session, "session subscription closed");
    let _ = tx.send(Msg::SubClosed(tab, session, sub_id));
}

async fn fetch_blob(
    client: &RpcClient,
    session: &str,
    image: crate::images::ImageRef,
) -> std::result::Result<ImageInput, String> {
    let blob: SessionBlobResult = client
        .request(
            "session/blob",
            SessionBlobParams {
                session_id: session.to_owned(),
                sha256: image.sha256,
                origin: None,
            },
        )
        .await
        .map_err(|e| rpc_error(e).to_string())?;
    Ok(ImageInput {
        mime: blob.mime,
        data: blob.data,
        name: image.name,
    })
}

async fn resolve_editor_images(
    client: &RpcClient,
    session: Option<&str>,
    images: Vec<EditorImage>,
) -> std::result::Result<Vec<ImageInput>, String> {
    let mut resolved = Vec::with_capacity(images.len());
    for image in images {
        match image {
            EditorImage::Inline(input) => resolved.push(input),
            EditorImage::Stored(img_ref) => {
                let sid = session.ok_or("缺少会话编号，无法加载图片附件")?;
                resolved.push(fetch_blob(client, sid, img_ref).await?);
            }
        }
    }
    Ok(resolved)
}

async fn send_inbox(
    target: &RpcTarget,
    existing: Option<Arc<RpcClient>>,
    cfg: &WorkerConfig,
    action: InboxAction,
) -> std::result::Result<Value, String> {
    let client = rpc_connect(target, existing).await?;
    match action {
        InboxAction::Control {
            session,
            action,
            seq,
            before,
        } => {
            let workspace = Some(cfg.workspace.to_string_lossy().into_owned());
            let result: crate::rpc::types::SessionPendingResult = if let Some(seq) = seq {
                client
                    .request(
                        action,
                        crate::rpc::types::InboxMoveParams {
                            session_id: session,
                            workspace,
                            origin: None,
                            seq,
                            before,
                        },
                    )
                    .await
            } else {
                client
                    .request(
                        action,
                        SessionIdParams {
                            session_id: session,
                            workspace,
                            config: None,
                            origin: None,
                        },
                    )
                    .await
            }
            .map_err(|e| rpc_error(e).to_string())?;
            serde_json::to_value(result).map_err(|e| e.to_string())
        }
        InboxAction::Queue {
            session,
            text,
            images,
            replaces,
            preserve_paused,
            replace_images,
        } => {
            let images = resolve_editor_images(&client, Some(&session), images).await?;
            let res: InboxQueueResult = client
                .request(
                    "inbox/queue",
                    InboxQueueParams {
                        session_id: session,
                        text,
                        images,
                        replaces,
                        preserve_paused,
                        replace_images,
                        workspace: Some(cfg.workspace.to_string_lossy().into_owned()),
                        model: cfg.model.clone(),
                        base_url: cfg.base_url.clone(),
                        config: cfg_path(cfg),
                        origin: None,
                        client_msg_id: None,
                    },
                )
                .await
                .map_err(|e| rpc_error(e).to_string())?;
            serde_json::to_value(res).map_err(|e| e.to_string())
        }
        InboxAction::Steer {
            session,
            text,
            images,
            turn,
            replaces,
            replace_images,
        } => {
            let images = resolve_editor_images(&client, Some(&session), images).await?;
            let res: InboxSteerResult = client
                .request(
                    "inbox/steer",
                    InboxSteerParams {
                        session_id: session,
                        text,
                        images,
                        turn_id: Some(turn),
                        replaces,
                        replace_images,
                        origin: None,
                        client_msg_id: None,
                    },
                )
                .await
                .map_err(|e| rpc_error(e).to_string())?;
            serde_json::to_value(res).map_err(|e| e.to_string())
        }
        InboxAction::Redirect {
            session,
            text,
            images,
            turn,
            replaces,
            replace_images,
        } => {
            let images = resolve_editor_images(&client, Some(&session), images).await?;
            let res: InboxRedirectResult = client
                .request(
                    "inbox/redirect",
                    InboxRedirectParams {
                        session_id: session,
                        text,
                        images,
                        turn_id: Some(turn),
                        replaces,
                        replace_images,
                        origin: None,
                        client_msg_id: None,
                    },
                )
                .await
                .map_err(|e| rpc_error(e).to_string())?;
            serde_json::to_value(res).map_err(|e| e.to_string())
        }
    }
}

async fn apply_control(
    target: &RpcTarget,
    existing: Option<Arc<RpcClient>>,
    cfg: &WorkerConfig,
    session: Option<String>,
    op: ControlOp,
) -> std::result::Result<(ControlOp, String, Option<(String, Option<String>)>), String> {
    let client = rpc_connect(target, existing).await?;
    let ws = cfg.workspace.to_string_lossy().into_owned();
    let (id, created) = match session {
        Some(id) => (id, None),
        None => {
            let res: SessionCreateResult = client
                .request(
                    "session/create",
                    SessionCreateParams {
                        workspace: ws.clone(),
                        model: cfg.model.clone(),
                        effort: cfg.effort.clone(),
                        base_url: cfg.base_url.clone(),
                        config: cfg_path(cfg),
                        backend: None,
                        profile: None,
                        worktree: None,
                        branch: None,
                        origin: None,
                    },
                )
                .await
                .map_err(|e| rpc_error(e).to_string())?;
            (res.session_id.clone(), Some((res.session_id, res.name)))
        }
    };
    if created.is_some()
        && !matches!(op, ControlOp::SetPermissions { .. })
        && let Some(permissions) = cfg.new_permissions.clone()
    {
        let _: ControlApplyResult = client
            .request(
                "control/apply",
                ControlApplyParams {
                    session_id: id.clone(),
                    control: permissions.into(),
                    workspace: Some(ws.clone()),
                    base_url: cfg.base_url.clone(),
                    config: cfg_path(cfg),
                    origin: None,
                },
            )
            .await
            .map_err(|e| rpc_error(e).to_string())?;
    }
    let res: ControlApplyResult = client
        .request(
            "control/apply",
            ControlApplyParams {
                session_id: id,
                control: op.clone(),
                workspace: Some(ws),
                base_url: cfg.base_url.clone(),
                config: cfg_path(cfg),
                origin: None,
            },
        )
        .await
        .map_err(|e| rpc_error(e).to_string())?;
    Ok((op, res.report, created))
}

async fn run_review(
    target: &RpcTarget,
    existing: Option<Arc<RpcClient>>,
    cfg: &WorkerConfig,
    session: &str,
    turn: &str,
    note: &str,
) -> std::result::Result<String, String> {
    use crate::rpc::types::{SessionDiffParams, TurnRange};
    let client = rpc_connect(target, existing).await?;
    let ws = cfg.workspace.to_string_lossy().into_owned();
    let cfg_file = cfg_path(cfg);
    let diff: Value = client
        .request(
            "session/diff",
            SessionDiffParams {
                scope: SessionIdParams {
                    session_id: session.to_owned(),
                    workspace: Some(ws),
                    config: cfg_file,
                    origin: None,
                },
                range: TurnRange {
                    from_turn: turn.to_owned(),
                    to_turn: None,
                    path: None,
                },
            },
        )
        .await
        .map_err(|e| rpc_error(e).to_string())?;
    if diff["complete"] != true {
        return Err("回合差异证据不完整，无法记录审阅".into());
    }
    let version = diff["review_version"]
        .as_i64()
        .ok_or("该回合没有可审阅的工作区改动")?;
    let result: Value = client
        .request(
            "session/review",
            SessionReviewParams {
                session_id: session.to_owned(),
                turn_id: turn.to_owned(),
                version,
                note: note.trim().to_owned(),
                origin: None,
            },
        )
        .await
        .map_err(|e| rpc_error(e).to_string())?;
    let seq = result["seq"].as_i64().unwrap_or_default();
    let short: String = turn.chars().take(10).collect();
    Ok(format!("已记录回合审阅 · {short} · #{seq}"))
}

async fn run_query(
    target: &RpcTarget,
    existing: Option<Arc<RpcClient>>,
    cfg: &WorkerConfig,
    session: Option<String>,
    query: Query,
) -> std::result::Result<String, String> {
    let client = rpc_connect(target, existing).await?;
    let ws = cfg.workspace.to_string_lossy().into_owned();
    let cfg_file = cfg_path(cfg);
    match query {
        Query::Doctor => {
            let session_line = format!("ok   session: {}", session.as_deref().unwrap_or("none"));
            let val: Value = client
                .request(
                    "doctor/run",
                    DoctorRunParams {
                        workspace: Some(ws),
                        config: cfg_file,
                        session_id: session,
                        origin: None,
                    },
                )
                .await
                .map_err(|e| rpc_error(e).to_string())?;
            let report = rpc_format::doctor_report(&val);
            if report.contains('\n') {
                Ok(report.replacen('\n', &format!("\n{session_line}\n"), 1))
            } else {
                Ok(format!("{report}\n{session_line}"))
            }
        }
        Query::Status => unreachable!("handled by fetch_status"),
        Query::Usage => {
            let id = session.ok_or("没有活动会话")?;
            let val: Value = client
                .request(
                    "session/usage",
                    SessionIdParams {
                        session_id: id,
                        workspace: Some(ws),
                        config: cfg_file,
                        origin: None,
                    },
                )
                .await
                .map_err(|e| rpc_error(e).to_string())?;
            Ok(rpc_format::usage_report(&val))
        }
        Query::Artifacts(arg) => {
            let id = session.ok_or("没有活动会话")?;
            let (reference, output) = arg
                .split_once(char::is_whitespace)
                .map_or((arg.as_str(), None), |(id, path)| {
                    (id, Some(std::path::Path::new(path.trim())))
                });
            crate::exec::artifacts::browse(
                &client,
                &id,
                (!reference.is_empty()).then_some(reference),
                output,
                false,
            )
            .await
            .map_err(|e| e.to_string())
        }
        Query::Worktree(id) => {
            let id = if id.is_empty() {
                session.ok_or("没有活动会话")?
            } else {
                id
            };
            let info: Value = client
                .request("session/worktree", serde_json::json!({"session_id":id}))
                .await
                .map_err(|e| rpc_error(e).to_string())?;
            Ok(format!(
                "会话 {} · 父会话 {}\n项目 {}\n工作区 {}\n分支 {} · HEAD {}\n起点 {}\n未合入 {}\n活跃作业 {}\n未提交\n{}\n相对起点\n{}",
                info["session_id"],
                info["parent"],
                info["project"],
                info["workspace"],
                info["branch"],
                info["head"],
                info["base"],
                info["unmerged"],
                info["jobs"],
                info["status"].as_str().unwrap_or_default(),
                info["changes"].as_str().unwrap_or_default()
            ))
        }
        Query::TurnDiff(args) => {
            use crate::rpc::types::{SessionDiffParams, TurnRange};
            let (ids, path) = args
                .split_once(" -- ")
                .map_or((args.as_str(), None), |(a, b)| (a, Some(b.to_owned())));
            let mut ids = ids.split_whitespace();
            let from_turn = ids.next().ok_or("缺少回合 ID")?.into();
            let to_turn = ids.next().map(String::from);
            if ids.next().is_some() {
                return Err("/diff turn t1 [t2] [-- 路径]".into());
            }
            let v: Value = client
                .request(
                    "session/diff",
                    SessionDiffParams {
                        scope: SessionIdParams {
                            session_id: session.ok_or("没有活动会话")?,
                            workspace: Some(ws),
                            config: cfg_file,
                            origin: None,
                        },
                        range: TurnRange {
                            from_turn,
                            to_turn,
                            path,
                        },
                    },
                )
                .await
                .map_err(|e| rpc_error(e).to_string())?;
            let mut out = format!(
                "回合 {} · 修改来源未知 · 可撤销 {}\n",
                v["turns"],
                if v["can_revert"] == true {
                    "是"
                } else {
                    "否"
                }
            );
            if v["complete"] != true {
                out.push_str(&format!(
                    "证据不完整，无法连续重建 · 缺失 {} · 断点 {}\n",
                    v["missing"], v["gaps"]
                ));
            }
            for f in v["summaries"].as_array().unwrap() {
                out.push_str(&format!(
                    "仅摘要 {} {} +{} -{}\n",
                    f["turn_id"], f["path"], f["added"], f["removed"]
                ));
            }
            if v["complete"] == true && v["files"] == serde_json::json!([]) {
                out.push_str("无净变化\n");
            }
            for c in v["conflicts"].as_array().unwrap() {
                out.push_str(&format!("冲突 {c}\n"));
            }
            for f in v["files"].as_array().unwrap() {
                out.push_str(&format!(
                    "{} {} +{} -{}\n{}\n",
                    f["path"],
                    f["kind"],
                    f["added"],
                    f["removed"],
                    f["diff"].as_str().unwrap_or("二进制或差异过长")
                ));
            }
            if let Some(version) = v["review_version"].as_i64() {
                out.push_str(&format!("审阅版本 {version}\n"));
            }
            for review in v["reviews"].as_array().into_iter().flatten() {
                let note = review["note"].as_str().unwrap_or_default();
                if !note.is_empty() {
                    out.push_str(&format!("审阅: {note}\n"));
                }
            }
            Ok(out)
        }
        Query::Recap(_) | Query::Compactions => {
            let recap = matches!(query, Query::Recap(_));
            let id = match query {
                Query::Recap(id) if !id.is_empty() => id,
                _ => session.ok_or("没有活动会话")?,
            };
            let rows: Vec<Value> = client
                .request(
                    if recap {
                        "session/recap"
                    } else {
                        "session/compactions"
                    },
                    SessionIdParams {
                        session_id: id,
                        workspace: Some(ws),
                        config: cfg_file,
                        origin: None,
                    },
                )
                .await
                .map_err(|e| rpc_error(e).to_string())?;
            if recap {
                return Ok(rows[0]["text"].as_str().unwrap_or_default().into());
            }
            Ok(super::archive::render(&rows))
        }
        Query::Context => {
            let id = session.ok_or("没有活动会话")?;
            let val: Value = client
                .request(
                    "session/context",
                    SessionIdParams {
                        session_id: id,
                        workspace: Some(ws),
                        config: cfg_file,
                        origin: None,
                    },
                )
                .await
                .map_err(|e| rpc_error(e).to_string())?;
            Ok(rpc_format::context_report(&val))
        }
        Query::Goal => {
            let id = session.ok_or("没有活动会话")?;
            let shown: Value = client
                .request(
                    "session/show",
                    SessionIdParams {
                        session_id: id,
                        workspace: Some(ws),
                        config: cfg_file,
                        origin: None,
                    },
                )
                .await
                .map_err(|e| rpc_error(e).to_string())?;
            Ok(rpc_format::goal_report(&shown["goal"]))
        }
        Query::Config => {
            let val: Value = client
                .request(
                    "config/show",
                    ConfigShowParams {
                        workspace: Some(ws),
                        config: cfg_file,
                        sources: Some(false),
                        state_dir_cli: None,
                        env: None,
                        origin: None,
                    },
                )
                .await
                .map_err(|e| rpc_error(e).to_string())?;
            if let Some(error) = val["error"].as_str().filter(|error| !error.is_empty()) {
                return Err(error.to_owned());
            }
            Ok(rpc_format::config_summary(&val))
        }
        Query::Skills => {
            let val: Value = client
                .request(
                    "skills/list",
                    WorkspaceConfigParams {
                        workspace: Some(ws),
                        config: cfg_file,
                        origin: None,
                    },
                )
                .await
                .map_err(|e| rpc_error(e).to_string())?;
            Ok(rpc_format::skills_report(&val))
        }
        Query::Mcp => {
            let val: Value = client
                .request(
                    "mcp/list",
                    WorkspaceConfigParams {
                        workspace: Some(ws),
                        config: cfg_file,
                        origin: None,
                    },
                )
                .await
                .map_err(|e| rpc_error(e).to_string())?;
            Ok(rpc_format::mcp_report(&val))
        }
    }
}

async fn fetch_status(
    target: &RpcTarget,
    existing: Option<Arc<RpcClient>>,
    cfg: &WorkerConfig,
    session: Option<String>,
) -> std::result::Result<StatusOverview, String> {
    let client = rpc_connect(target, existing).await?;
    let ws = cfg.workspace.to_string_lossy().into_owned();
    let cfg_file = cfg_path(cfg);
    let daemon = client
        .daemon_status()
        .await
        .map_err(|e| rpc_error(e).to_string())?;
    let mcp = client
        .request::<_, Value>(
            "mcp/list",
            WorkspaceConfigParams {
                workspace: Some(ws.clone()),
                config: cfg_file.clone(),
                origin: None,
            },
        )
        .await
        .ok();
    let quotas = client
        .request::<_, AuthStatusResult>(
            "auth/status",
            AuthStatusParams {
                config: cfg_file.clone(),
                origin: None,
            },
        )
        .await
        .map(|auth| auth.quotas)
        .unwrap_or_default();
    let (show, usage, context) = match session {
        Some(id) => {
            let params = SessionIdParams {
                session_id: id,
                workspace: Some(ws),
                config: cfg_file,
                origin: None,
            };
            let show: Value = client
                .request("session/show", params.clone())
                .await
                .map_err(|e| rpc_error(e).to_string())?;
            let usage: Value = client
                .request("session/usage", params.clone())
                .await
                .map_err(|e| rpc_error(e).to_string())?;
            let context: Value = client
                .request("session/context", params)
                .await
                .map_err(|e| rpc_error(e).to_string())?;
            (Some(show), Some(usage), Some(context))
        }
        None => (None, None, None),
    };
    Ok(StatusOverview {
        daemon,
        show,
        usage,
        context,
        mcp,
        quotas,
    })
}

type SessionPickerData = (
    Vec<popup::PickerRow>,
    usize,
    Vec<crate::rpc::types::SessionSummary>,
);

async fn fetch_sessions(
    target: &RpcTarget,
    existing: Option<Arc<RpcClient>>,
    cfg: &WorkerConfig,
    current: Option<String>,
    prefer: Option<String>,
    waiting: &[String],
    params: SessionsListParams,
) -> std::result::Result<SessionPickerData, String> {
    let client = rpc_connect(target, existing).await?;
    let bots = params.workspace.is_none();
    let mut listed: SessionsListResult = client
        .sessions_list(params)
        .await
        .map_err(|e| rpc_error(e).to_string())?;
    listed.sessions.retain(|s| {
        s.bot_instructions.is_some() == bots
            && (s.bot_scope != Some(crate::rpc::types::BotScope::Workspace)
                || std::path::Path::new(&s.workspace) == cfg.workspace)
    });
    // Surface children with pending decisions or unread results.
    listed.sessions.retain(|s| {
        s.parent.is_none()
            || s.project != s.workspace
            || s.unread_count > 0
            || s.waiting
            || waiting.contains(&s.session_id)
    });
    listed.sessions.reverse();
    // One group per workspace: this one first, the others by their newest
    // session. The sort is stable, so each group keeps its order.
    let mut groups: Vec<&String> = Vec::new();
    for s in &listed.sessions {
        if !groups.contains(&&s.workspace) {
            groups.push(&s.workspace);
        }
    }
    let here = cfg.workspace.to_string_lossy();
    let rank: Vec<usize> = listed
        .sessions
        .iter()
        .map(|s| {
            if *s.workspace == *here {
                0
            } else {
                1 + groups.iter().position(|g| **g == s.workspace).unwrap_or(0)
            }
        })
        .collect();
    let mut order: Vec<usize> = (0..rank.len()).collect();
    order.sort_by_key(|&index| rank[index]);
    listed.sessions = order
        .into_iter()
        .map(|index| listed.sessions[index].clone())
        .collect();
    let rows: Vec<popup::PickerRow> = listed
        .sessions
        .iter()
        .map(|s| {
            let mut row = popup::session_row(&SessionInfo {
                id: s.session_id.clone(),
                name: s.name.clone(),
                title: if s.title.is_empty() {
                    "（空会话）".into()
                } else {
                    s.title.clone()
                },
                workspace: s.workspace.clone(),
                busy: s.state == SessionRunState::Running,
                waiting: s.waiting || waiting.contains(&s.session_id),
                failed: s.failed,
                unread_count: s.unread_count,
                pending: s.pending,
                children: s.children,
                backend: s.backend.clone(),
                backend_profile: s.backend_profile.clone(),
                archived: s.archived_at.is_some(),
            });
            if bots {
                let label = if s.bot_scope == Some(crate::rpc::types::BotScope::Workspace) {
                    "[当前工作区] "
                } else {
                    "[全局] "
                };
                row.line.spans.insert(0, ratatui::text::Span::raw(label));
            }
            if current.as_ref() == Some(&row.id) {
                row.line.spans.insert(0, ratatui::text::Span::raw("当前 "));
            }
            row
        })
        .collect();
    let find_idx = |id: &str| listed.sessions.iter().position(|s| s.session_id == id);
    let selected = prefer
        .as_deref()
        .and_then(find_idx)
        .or_else(|| current.as_deref().and_then(find_idx))
        .unwrap_or(0);
    Ok((rows, selected, listed.sessions))
}

async fn fetch_models(
    target: &RpcTarget,
    existing: Option<Arc<RpcClient>>,
    cfg: &WorkerConfig,
    current_model: Option<String>,
    refresh: bool,
) -> std::result::Result<(Vec<popup::PickerRow>, usize), String> {
    let client = rpc_connect(target, existing).await?;
    let ws = cfg.workspace.to_string_lossy().into_owned();
    let cfg_file = cfg_path(cfg);
    let models_val: Value = client
        .request(
            "models/list",
            ModelsListParams {
                refresh: Some(refresh),
                workspace: Some(ws),
                config: cfg_file.clone(),
                origin: None,
            },
        )
        .await
        .map_err(|e| rpc_error(e).to_string())?;
    let auth: AuthStatusResult = client
        .request(
            "auth/status",
            AuthStatusParams {
                config: cfg_file,
                origin: None,
            },
        )
        .await
        .map_err(|e| rpc_error(e).to_string())?;
    let logged_in: HashSet<String> = auth
        .providers
        .into_iter()
        .filter(|p| p.logged_in)
        .map(|p| p.id)
        .collect();
    let current = current_model
        .or_else(|| models_val["current"].as_str().map(str::to_owned))
        .unwrap_or_default();
    // Hide models whose provider is not configured (no login, no key, no custom baseUrl),
    // always keeping the currently active model if present.
    let mut found: Vec<_> = models_val["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let key = m["key"].as_str()?;
            if m["usable"].as_bool() == Some(false) && key != current {
                return None;
            }
            let others = ["id", "provider"].map(|field| m[field].as_str().unwrap_or_default());
            Some((
                key.to_owned(),
                format!("{key} {} {}", others[0], others[1]),
                m["context_window"].as_u64().filter(|n| *n > 0),
            ))
        })
        .collect();
    if found.is_empty() {
        return Err("没有已配置的模型（请先使用 /login 或配置 API Key）".into());
    }
    let provider_of = |key: &str| -> String {
        key.split_once('/')
            .map_or_else(|| key.to_owned(), |(p, _)| p.to_owned())
    };
    found.sort_by_key(|(key, ..)| !logged_in.contains(&provider_of(key)));
    let selected = found
        .iter()
        .position(|(key, ..)| *key == current)
        .unwrap_or(0);
    let rows = found
        .iter()
        .map(|(key, search, window)| {
            let mut row = popup::model_row(
                key,
                search,
                logged_in.contains(&provider_of(key)),
                *key == current,
            );
            if let Some(window) = window {
                row.line.push_span(format!("  窗口 {window}"));
            }
            row
        })
        .collect();
    Ok((rows, selected))
}

#[cfg(feature = "local")]
async fn fetch_providers(
    target: &RpcTarget,
    existing: Option<Arc<RpcClient>>,
    cfg: &WorkerConfig,
) -> std::result::Result<Vec<popup::PickerRow>, String> {
    let client = rpc_connect(target, existing).await?;
    let auth: AuthStatusResult = client
        .request(
            "auth/status",
            AuthStatusParams {
                config: cfg_path(cfg),
                origin: None,
            },
        )
        .await
        .map_err(|e| rpc_error(e).to_string())?;
    let now_ms = crate::schedule::now_millis();
    let append_quota = |row: &mut popup::PickerRow, provider: &str, account: Option<&str>| {
        if let Some(q) = auth
            .quotas
            .iter()
            .find(|q| q.provider == provider && q.account.as_deref() == account)
        {
            let summary = view::quota_summary(q, now_ms);
            if !summary.is_empty() {
                let cooled = q.cooled_until.is_some_and(|until| until > now_ms);
                let style = if cooled {
                    theme::fg(theme::palette().warn)
                } else {
                    theme::muted()
                };
                row.line
                    .push_span(ratatui::text::Span::styled(format!("  {summary}"), style));
            }
        }
    };
    let mut rows = Vec::new();
    for p in auth.providers {
        if p.accounts.is_empty() {
            let mut row = popup::provider_row(
                &format!("login:{}", p.id),
                &p.label,
                "",
                false,
                &format!("{} {}", p.id, p.label),
            );
            append_quota(&mut row, &p.id, None);
            rows.push(row);
        } else {
            for account in p.accounts {
                let key = crate::auth::account_key(&p.id, account.name.as_deref())
                    .unwrap_or_else(|_| p.id.clone());
                let name = account.name.as_deref().unwrap_or("default");
                let method = if account.active { "active" } else { "saved" };
                let label = format!("{} ({name})", p.label);
                let search = format!("{} {label}", p.id);
                let mut row = popup::provider_row(
                    &format!("use:{key}"),
                    &label,
                    method,
                    account.active,
                    &search,
                );
                append_quota(&mut row, &p.id, account.name.as_deref());
                rows.push(row);
            }
        }
    }
    rows.push(popup::provider_row(
        crate::auth::ADD_ACCOUNT_ID,
        "add named account",
        "new",
        false,
        "add named account",
    ));
    rows.push(popup::provider_row(
        crate::auth::CUSTOM_PROVIDER_ID,
        "custom provider",
        "custom",
        false,
        "custom provider",
    ));
    Ok(rows)
}

async fn fetch_peek(
    target: &RpcTarget,
    existing: Option<Arc<RpcClient>>,
    cfg: &WorkerConfig,
    session: &str,
) -> std::result::Result<(Selection, Vec<praxis_store::Event>, Option<String>), String> {
    let client = rpc_connect(target, existing).await?;
    let shown: Value = client
        .request(
            "session/show",
            SessionIdParams {
                session_id: session.to_owned(),
                workspace: Some(cfg.workspace.to_string_lossy().into_owned()),
                config: cfg_path(cfg),
                origin: None,
            },
        )
        .await
        .map_err(|e| rpc_error(e).to_string())?;
    let hist: SessionHistoryResult = client
        .request(
            "session/history",
            SessionHistoryParams {
                session_id: session.to_owned(),
                after: 0,
                limit: None,
                origin: None,
            },
        )
        .await
        .map_err(|e| rpc_error(e).to_string())?;
    let model = shown["model"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| cfg.model.clone());
    let effort = shown["effort"].as_str().map(str::to_owned);
    let events = hist
        .events
        .into_iter()
        .map(|e| praxis_store::Event {
            seq: e.seq,
            cursor: e.cursor,
            at: e.at,
            turn: e.turn_id,
            kind: e.kind,
            payload: e.payload,
        })
        .collect();
    let name = shown["name"].as_str().map(str::to_owned);
    Ok(((model, effort), events, name))
}

async fn fetch_board(
    target: &RpcTarget,
    existing: Option<Arc<RpcClient>>,
    cfg: &WorkerConfig,
) -> std::result::Result<BoardData, String> {
    let client = rpc_connect(target, existing).await?;
    let listed: SessionsListResult = client
        .sessions_list(SessionsListParams {
            workspace: Some(cfg.workspace.to_string_lossy().into_owned()),
            all: Some(true),
            include_archived: None,
            config: None,
            origin: None,
        })
        .await
        .map_err(|e| rpc_error(e).to_string())?;
    let mut busy = Vec::new();
    let mut blocked = Vec::new();
    let mut acp_sessions = HashSet::new();
    let mut rows: Vec<praxis_store::BoardSession> = listed
        .sessions
        .into_iter()
        .map(|s| {
            if s.state == SessionRunState::Running {
                busy.push((s.session_id.clone(), s.turn_id.clone()));
            }
            if s.backend.as_deref() == Some("acp") {
                acp_sessions.insert(s.session_id.clone());
            }
            if let Some(info) = &s.blocked {
                blocked.push((s.session_id.clone(), info.clone()));
            }
            crate::board::from_summary(&s)
        })
        .collect();
    rows.reverse();
    Ok((rows, busy, blocked, acp_sessions))
}

/// Follow the lifecycle of every session of the workspace for as long as the
/// terminal runs. A connection that ends is replaced from the last cursor;
/// until then the status line says why the daemon is not there.
async fn watch_loop(tx: UnboundedSender<Msg>, target: RpcTarget, workspace: String) {
    let mut cursor = 0i64;
    loop {
        let error = match watched_once(&target, &workspace, &tx, &mut cursor).await {
            Ok(()) => "daemon disconnected".to_owned(),
            Err(error) => error,
        };
        let _ = tx.send(Msg::Ready(Err(error)));
        tokio::time::sleep(RETRY).await;
    }
}

async fn watched_once(
    target: &RpcTarget,
    workspace: &str,
    tx: &UnboundedSender<Msg>,
    cursor: &mut i64,
) -> std::result::Result<(), String> {
    let client = Arc::new(
        target
            .connect(!target.is_remote(), "praxis-tui")
            .await
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "daemon is not running".to_owned())?,
    );
    let known: Vec<SessionSummary> = client
        .sessions_list(SessionsListParams {
            workspace: Some(workspace.to_owned()),
            all: Some(true),
            include_archived: None,
            config: None,
            origin: None,
        })
        .await
        .map(|l| l.sessions)
        .unwrap_or_default();
    let _ = tx.send(Msg::WatchReady(Arc::clone(&client), known));
    let mut sub = client
        .subscribe_watch(Some(*cursor), Some(workspace.to_owned()))
        .await
        .map_err(|e| rpc_error(e).to_string())?;
    let mut backlog = *cursor == 0;
    while let Some(item) = sub.next().await {
        let notif = item.map_err(|e| e.to_string())?;
        match notif {
            WatchNotification::State { caught_up: true } => {
                backlog = false;
                let rows = client
                    .sessions_list(SessionsListParams {
                        workspace: Some(workspace.to_owned()),
                        all: Some(true),
                        include_archived: None,
                        config: None,
                        origin: None,
                    })
                    .await
                    .map(|l| l.sessions)
                    .unwrap_or_default();
                let _ = tx.send(Msg::CaughtUp(rows, *cursor));
            }
            WatchNotification::State { .. } => {}
            WatchNotification::Event { .. } => {
                let Some((session, event)) = watch_to_event(&notif) else {
                    continue;
                };
                *cursor = (*cursor).max(event.cursor);
                if backlog && !event.kind.starts_with("decision_") {
                    continue;
                }
                let title = if !backlog && event.kind == "decision_opened" {
                    client
                        .sessions_list(SessionsListParams {
                            workspace: Some(workspace.to_owned()),
                            all: Some(false),
                            include_archived: None,
                            config: None,
                            origin: None,
                        })
                        .await
                        .ok()
                        .and_then(|l| {
                            l.sessions
                                .into_iter()
                                .find(|s| s.session_id == session)
                                .map(|s| s.name.filter(|name| !name.is_empty()).unwrap_or(s.title))
                        })
                } else {
                    None
                };
                let _ = tx.send(Msg::Watched {
                    session,
                    title,
                    backlog,
                    event,
                });
            }
        }
    }
    Ok(())
}

/// The tabs of a workspace that are open when the terminal ends.
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct SavedTabs {
    sessions: Vec<String>,
    active: Option<String>,
}

fn tabs_path(cfg: &WorkerConfig) -> Option<PathBuf> {
    let dir = cfg.tabs_dir.as_ref()?;
    #[cfg(feature = "local")]
    let root = if cfg.remote.is_some() {
        cfg.workspace.clone()
    } else {
        config::project_root(&cfg.workspace).unwrap_or_else(|_| cfg.workspace.clone())
    };
    #[cfg(not(feature = "local"))]
    let root = cfg.workspace.clone();
    let key = match &cfg.remote {
        Some(host) => format!("remote@{host}\0{}", root.to_string_lossy()),
        None => root.to_string_lossy().into_owned(),
    };
    let hash = crate::sha256_hex(key.as_bytes());
    Some(dir.join(format!("{}.json", &hash[..16])))
}

fn load_tabs(path: Option<&Path>) -> SavedTabs {
    path.and_then(|path| std::fs::read(path).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn write_handoff_output(raw_path: &str, prompt: &str) -> std::result::Result<PathBuf, String> {
    use std::io::Write as _;

    let out_path = PathBuf::from(raw_path);
    let parent = out_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent).map_err(|e| format!("无法创建输出目录: {e}"))?;
    let mut tmp =
        tempfile::NamedTempFile::new_in(parent).map_err(|e| format!("无法创建临时文件: {e}"))?;
    tmp.write_all(prompt.as_bytes())
        .and_then(|_| tmp.flush())
        .map_err(|e| format!("写入失败: {e}"))?;
    tmp.persist_noclobber(&out_path).map_err(|e| {
        format!(
            "目标文件已存在或无法落盘 ({}): {}",
            out_path.display(),
            e.error
        )
    })?;
    Ok(out_path)
}

async fn subscribe_terminal_task(
    tab_id: u64,
    sub_id: u64,
    terminal_id: String,
    target: RpcTarget,
    existing: Option<Arc<RpcClient>>,
    tx: UnboundedSender<Msg>,
) {
    let client = match rpc_connect(&target, existing).await {
        Ok(client) => client,
        Err(error) => {
            let _ = tx.send(Msg::TerminalDisconnected {
                tab_id,
                sub_id,
                error,
            });
            return;
        }
    };
    let mut sub = match client
        .subscribe::<_, TerminalOutputNotification>(
            "terminal/subscribe",
            TerminalSubscribeParams {
                terminal_id: terminal_id.clone(),
                origin: None,
            },
            "terminal/unsubscribe",
        )
        .await
    {
        Ok(sub) => sub,
        Err(error) => {
            let _ = tx.send(Msg::TerminalDisconnected {
                tab_id,
                sub_id,
                error: rpc_error(error).to_string(),
            });
            return;
        }
    };
    while let Some(item) = sub.next().await {
        match item {
            Ok(notif) => {
                let exited = notif.exited;
                if tx.send(Msg::TerminalOutput { tab_id, notif }).is_err() || exited {
                    return;
                }
            }
            Err(error) => {
                tracing::warn!(
                    terminal_id = %terminal_id,
                    error = %error,
                    "terminal subscription stream error"
                );
                let _ = tx.send(Msg::TerminalDisconnected {
                    tab_id,
                    sub_id,
                    error: format!("终端订阅中断: {error}"),
                });
                return;
            }
        }
    }
    let _ = tx.send(Msg::TerminalDisconnected {
        tab_id,
        sub_id,
        error: "终端订阅已断开".into(),
    });
}

async fn run_memory_command(
    target: &RpcTarget,
    existing: Option<Arc<RpcClient>>,
    cfg: &WorkerConfig,
    current_session: Option<String>,
    command: MemoryCommand,
) -> std::result::Result<String, String> {
    let client = rpc_connect(target, existing).await?;
    let ws = cfg.workspace.to_string_lossy().into_owned();
    match command {
        MemoryCommand::List => {
            let res: MemoryListResult = client
                .request(
                    "memory/list",
                    MemoryListParams {
                        workspace: Some(ws),
                        ..Default::default()
                    },
                )
                .await
                .map_err(|e| rpc_error(e).to_string())?;
            let mut lines = vec![format!(
                "记忆模式: {} (max_items={}, max_chars={})",
                res.settings.mode, res.settings.max_items, res.settings.max_chars
            )];
            if res.memories.is_empty() {
                lines.push("暂无记忆记录".to_owned());
            } else {
                for m in &res.memories {
                    let star = if m.pinned { "★ " } else { "" };
                    lines.push(format!(
                        "{star}{} [{} · {}] {} — {}",
                        m.id, m.scope, m.kind, m.title, m.file_path
                    ));
                }
            }
            Ok(lines.join("\n"))
        }
        MemoryCommand::Mode(mode) => {
            let res: MemorySettingsInfo = client
                .request(
                    "memory/setSettings",
                    MemorySetSettingsParams {
                        mode,
                        max_items: None,
                        max_chars: None,
                        workspace: Some(ws),
                        origin: None,
                    },
                )
                .await
                .map_err(|e| rpc_error(e).to_string())?;
            Ok(format!(
                "记忆模式已设为 {} (max_items={}, max_chars={})",
                res.mode, res.max_items, res.max_chars
            ))
        }
        MemoryCommand::Search(query) => {
            let res: MemorySearchResult = client
                .request(
                    "memory/search",
                    MemorySearchParams {
                        query: query.clone(),
                        scope: None,
                        workspace: Some(ws),
                        kind: None,
                        limit: Some(20),
                        origin: None,
                    },
                )
                .await
                .map_err(|e| rpc_error(e).to_string())?;
            if res.hits.is_empty() {
                return Ok(format!("未找到匹配记忆: {query}"));
            }
            let mut lines = vec![format!(
                "记忆搜索 \"{query}\" · {} 条命中：",
                res.hits.len()
            )];
            for hit in &res.hits {
                let m = &hit.memory;
                let star = if m.pinned { "★ " } else { "" };
                lines.push(format!(
                    "{star}{} [{} · {} · {:.2}] {} ({}) — {}",
                    m.id, m.scope, m.kind, hit.score, m.title, hit.reason, m.file_path
                ));
            }
            Ok(lines.join("\n"))
        }
        MemoryCommand::Add {
            global,
            title,
            content,
        } => {
            let scope = if global { "global" } else { "project" }.to_owned();
            let res: MemoryInfo = client
                .request(
                    "memory/create",
                    MemoryCreateParams {
                        scope,
                        workspace: (!global).then_some(ws),
                        kind: "fact".into(),
                        title,
                        content,
                        tags: None,
                        importance: None,
                        pinned: None,
                        auto_inject: None,
                        source_session_id: current_session,
                        origin: None,
                    },
                )
                .await
                .map_err(|e| rpc_error(e).to_string())?;
            Ok(format!(
                "已保存记忆 {} [{}] {} — {}",
                res.id, res.scope, res.title, res.file_path
            ))
        }
        MemoryCommand::Pin { id, pinned } => {
            let res: MemoryInfo = client
                .request(
                    "memory/update",
                    MemoryUpdateParams {
                        id,
                        scope: None,
                        workspace: Some(ws),
                        kind: None,
                        title: None,
                        content: None,
                        tags: None,
                        importance: None,
                        pinned: Some(pinned),
                        auto_inject: None,
                        origin: None,
                    },
                )
                .await
                .map_err(|e| rpc_error(e).to_string())?;
            if res.pinned != pinned {
                return Err(format!(
                    "{} ({}) 保持置顶状态，未能切换为{}",
                    res.id,
                    res.title,
                    if pinned { "置顶" } else { "取消置顶" }
                ));
            }
            Ok(format!(
                "{} {} ({}) — {}",
                if res.pinned {
                    "已置顶"
                } else {
                    "已取消置顶"
                },
                res.id,
                res.title,
                res.file_path
            ))
        }
        MemoryCommand::Delete(id) => {
            let res: MemoryDeleteResult = client
                .request(
                    "memory/delete",
                    MemoryIdParams {
                        id: id.clone(),
                        workspace: Some(ws),
                        origin: None,
                    },
                )
                .await
                .map_err(|e| rpc_error(e).to_string())?;
            Ok(if res.deleted {
                format!("已删除记忆 {id}")
            } else {
                format!("未找到记忆 {id}")
            })
        }
    }
}

async fn run_ports_command(
    target: &RpcTarget,
    existing: Option<Arc<RpcClient>>,
    cfg: &WorkerConfig,
    session: Option<String>,
    command: PortsCommand,
) -> std::result::Result<String, String> {
    let client = rpc_connect(target, existing).await?;
    let ws = cfg.workspace.to_string_lossy().into_owned();
    match command {
        PortsCommand::List => {
            let res: PortsListResult = client
                .request("ports/list", PortsListParams::default())
                .await
                .map_err(|e| rpc_error(e).to_string())?;
            if res.ports.is_empty() {
                return Ok("当前没有活跃的端口转发".to_owned());
            }
            let lines: Vec<String> = res
                .ports
                .iter()
                .map(|p| {
                    let label = p.label.as_deref().unwrap_or("-");
                    format!(
                        "{} · 127.0.0.1:{} · {label} · {}",
                        p.id, p.port, p.proxy_path
                    )
                })
                .collect();
            Ok(lines.join("\n"))
        }
        PortsCommand::Forward { port, label } => {
            let res: ForwardedPortInfo = client
                .request(
                    "ports/forward",
                    PortsForwardParams {
                        port,
                        label,
                        session_id: session,
                        workspace: Some(ws),
                        origin: None,
                    },
                )
                .await
                .map_err(|e| rpc_error(e).to_string())?;
            let label = res.label.as_deref().unwrap_or("-");
            Ok(format!(
                "已转发 {} · 127.0.0.1:{} · {label} · {}",
                res.id, res.port, res.proxy_path
            ))
        }
        PortsCommand::Close(id) => {
            let res: ForwardedPortInfo = client
                .request("ports/close", PortsIdParams { id, origin: None })
                .await
                .map_err(|e| rpc_error(e).to_string())?;
            Ok(format!(
                "已关闭端口转发 {} (127.0.0.1:{})",
                res.id, res.port
            ))
        }
    }
}

enum ResolvedTarget {
    Default,
    Model(String),
    AcpProfile(String),
}

struct HandoffOpenRequest {
    workspace: PathBuf,
    through_seq: Option<i64>,
    before: Option<i64>,
    after: Option<i64>,
    files: Vec<String>,
    format: Option<HandoffFormat>,
    note: Option<String>,
    output: Option<String>,
    explicit_target: Option<String>,
    advisor_question: Option<String>,
    default_model: Option<String>,
    default_effort: Option<String>,
}

async fn resolve_target_spec(
    client: &RpcClient,
    ws: &str,
    cfg_file: Option<String>,
    explicit_target: Option<String>,
    text_opt: Option<String>,
    allow_bare_target: bool,
) -> (ResolvedTarget, Option<String>) {
    let fetch_profiles = || async {
        client
            .request::<_, AgentsProfilesResult>(
                "agents/profiles",
                AgentsProfilesParams {
                    workspace: Some(ws.to_owned()),
                    config: cfg_file.clone(),
                    origin: None,
                },
            )
            .await
            .map(|r| r.profiles)
            .unwrap_or_default()
    };

    if let Some(raw) = explicit_target {
        if let Some(profile) = raw.strip_prefix("acp:")
            && !profile.is_empty()
        {
            return (ResolvedTarget::AcpProfile(profile.to_owned()), text_opt);
        }
        if raw.contains('/') {
            return (ResolvedTarget::Model(raw), text_opt);
        }
        let profiles = fetch_profiles().await;
        if let Some(found) = profiles
            .iter()
            .find(|p| p.id == raw || p.name.as_deref() == Some(raw.as_str()))
        {
            return (ResolvedTarget::AcpProfile(found.id.clone()), text_opt);
        }
        return (ResolvedTarget::Model(raw), text_opt);
    }

    let Some(raw) = text_opt else {
        return (ResolvedTarget::Default, None);
    };
    let (first, rest) = raw
        .split_once(char::is_whitespace)
        .map_or((raw.as_str(), ""), |(f, r)| (f, r.trim()));
    if !allow_bare_target && rest.is_empty() {
        return (ResolvedTarget::Default, Some(raw));
    }
    if let Some(profile) = first.strip_prefix("acp:")
        && !profile.is_empty()
    {
        return (
            ResolvedTarget::AcpProfile(profile.to_owned()),
            (!rest.is_empty()).then(|| rest.to_owned()),
        );
    }
    if first.contains('/')
        && !first.starts_with('/')
        && !first.starts_with("./")
        && !first.starts_with("../")
        && !first.ends_with('/')
    {
        let is_model = match client
            .request::<_, serde_json::Value>(
                "models/list",
                ModelsListParams {
                    refresh: Some(false),
                    workspace: Some(ws.to_owned()),
                    config: cfg_file.clone(),
                    origin: None,
                },
            )
            .await
        {
            Ok(models_val) => {
                let models = models_val["models"].as_array();
                let exact = models
                    .is_some_and(|list| list.iter().any(|m| m["key"].as_str() == Some(first)));
                if exact {
                    true
                } else if std::path::Path::new(ws).join(first).exists() {
                    false
                } else if let Some((provider, _)) = first.split_once('/') {
                    models.is_some_and(|list| {
                        list.iter()
                            .any(|m| m["provider"].as_str() == Some(provider))
                    })
                } else {
                    false
                }
            }
            Err(_) => false,
        };
        if is_model {
            return (
                ResolvedTarget::Model(first.to_owned()),
                (!rest.is_empty()).then(|| rest.to_owned()),
            );
        }
    }
    let profiles = fetch_profiles().await;
    if let Some(found) = profiles
        .iter()
        .find(|p| p.id == first || p.name.as_deref() == Some(first))
    {
        return (
            ResolvedTarget::AcpProfile(found.id.clone()),
            (!rest.is_empty()).then(|| rest.to_owned()),
        );
    }
    (ResolvedTarget::Default, Some(raw))
}

async fn resolve_handoff_workspace(
    client: &RpcClient,
    session_id: &str,
    tab_workspace: &Path,
) -> String {
    if let Ok(info) = client
        .request::<_, Value>(
            "session/worktree",
            serde_json::json!({ "session_id": session_id }),
        )
        .await
        && let Some(project) = info["project"].as_str().filter(|s| !s.is_empty())
    {
        return project.to_owned();
    }
    if let Ok(shown) = client
        .request::<_, Value>(
            "session/show",
            SessionIdParams {
                session_id: session_id.to_owned(),
                workspace: Some(tab_workspace.to_string_lossy().into_owned()),
                config: None,
                origin: None,
            },
        )
        .await
        && let Some(ws) = shown["workspace"].as_str().filter(|s| !s.is_empty())
    {
        return ws.to_owned();
    }
    tab_workspace.to_string_lossy().into_owned()
}

async fn open_handoff_session(
    target: &RpcTarget,
    existing: Option<Arc<RpcClient>>,
    cfg: &WorkerConfig,
    session: Option<String>,
    req: HandoffOpenRequest,
) -> std::result::Result<
    (
        SessionCreateResult,
        TurnStartResult,
        Option<String>,
        bool,
        Option<String>,
    ),
    String,
> {
    let session_id =
        session.ok_or_else(|| "当前还没有会话，请先发送一条消息后再执行该操作".to_owned())?;
    let client = rpc_connect(target, existing).await?;
    let ws = resolve_handoff_workspace(&client, &session_id, &req.workspace).await;
    let cfg_file = cfg_path(cfg);
    let is_advisor = req.advisor_question.is_some();

    let (resolved_target, trailing_text) = if is_advisor {
        resolve_target_spec(
            &client,
            &ws,
            cfg_file.clone(),
            req.explicit_target,
            req.advisor_question,
            false,
        )
        .await
    } else {
        resolve_target_spec(
            &client,
            &ws,
            cfg_file.clone(),
            req.explicit_target,
            req.note,
            true,
        )
        .await
    };

    let handoff_note = trailing_text.clone();
    let handoff: HandoffResult = client
        .request(
            "session/handoff",
            SessionHandoffParams {
                session_id,
                through_seq: req.through_seq,
                before: req.before,
                after: req.after,
                files: req.files,
                format: req.format,
                note: handoff_note,
                origin: None,
            },
        )
        .await
        .map_err(|e| rpc_error(e).to_string())?;

    let written_note = req
        .output
        .map(|path| match write_handoff_output(&path, &handoff.prompt) {
            Ok(p) => format!("已写入 {}", p.display()),
            Err(err) => format!("写入文件失败：{err}"),
        });

    let (backend, acp_profile, model, effort) = match resolved_target {
        ResolvedTarget::AcpProfile(profile) => (Some("acp".to_owned()), Some(profile), None, None),
        ResolvedTarget::Model(model) => (None, None, Some(model), None),
        ResolvedTarget::Default => (
            None,
            None,
            req.default_model.or_else(|| cfg.model.clone()),
            req.default_effort.or_else(|| cfg.effort.clone()),
        ),
    };

    let created: SessionCreateResult = client
        .request(
            "session/create",
            SessionCreateParams {
                workspace: ws.clone(),
                model: model.clone(),
                effort: effort.clone(),
                base_url: cfg.base_url.clone(),
                config: cfg_file.clone(),
                backend,
                profile: acp_profile.clone(),
                worktree: None,
                branch: None,
                origin: None,
            },
        )
        .await
        .map_err(|e| rpc_error(e).to_string())?;

    if is_advisor {
        let mode_res = client
            .request::<_, ControlApplyResult>(
                "control/apply",
                ControlApplyParams {
                    session_id: created.session_id.clone(),
                    control: ControlOp::SetMode(praxis_protocol::values::Mode::Plan),
                    workspace: Some(ws.clone()),
                    base_url: cfg.base_url.clone(),
                    config: cfg_file.clone(),
                    origin: None,
                },
            )
            .await;
        if let Err(err) = mode_res {
            let allow_acp_readonly_fallback =
                acp_profile.is_some() && rpc_error_code(&err).as_deref() == Some("invalid");
            if !allow_acp_readonly_fallback {
                return Err(format!("无法切换顾问会话为只读模式：{}", rpc_error(err)));
            }
        }
        if acp_profile.is_some() {
            client
                .request::<_, ControlApplyResult>(
                    "control/apply",
                    ControlApplyParams {
                        session_id: created.session_id.clone(),
                        control: ControlOp::SetPermissions {
                            sandbox: crate::config::SandboxMode::ReadOnly,
                            approval: crate::config::Approval::OnRequest,
                            network: None,
                            gpu: None,
                            writable_roots: None,
                        },
                        workspace: Some(ws.clone()),
                        base_url: cfg.base_url.clone(),
                        config: cfg_file.clone(),
                        origin: None,
                    },
                )
                .await
                .map_err(|e| format!("无法切换顾问会话为只读模式：{}", rpc_error(e)))?;
        }
    }

    let turn_prompt = if let Some(question) = trailing_text.filter(|_| is_advisor) {
        format!(
            "你现在是独立顾问（只读评审角色）。请基于以下交接上下文独立思考并回答用户的问题：\n\
             - 给出独立判断、审视潜在盲点、指出边界条件与隐含风险；\n\
             - 仅做只读分析，不要修改工作区文件或执行写入操作；\n\
             - 严格区分已验证事实与推断。\n\n\
             ## 顾问问题\n{question}\n\n## 会话上下文交接\n{}",
            handoff.prompt
        )
    } else {
        handoff.prompt
    };

    let started: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: ws,
                turn: TurnOp::Message(turn_prompt),
                session_id: Some(created.session_id.clone()),
                model: created.model.clone().or(model),
                effort: created.effort.clone().or(effort),
                base_url: cfg.base_url.clone(),
                config: cfg_file,
                origin: None,
                client_msg_id: None,
                images: Vec::new(),
            },
        )
        .await
        .map_err(|e| rpc_error(e).to_string())?;

    Ok((created, started, acp_profile, is_advisor, written_note))
}
