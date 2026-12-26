//! What the terminal holds besides one conversation: the tabs, what is known
//! of the other sessions of the workspace, the connection to the daemon and
//! the board. The shown tab answers for the app wherever the app does not
//! define the name itself, so the drawing code reads `app.cells` and the like.

use super::{
    board::{self, Board, Tell},
    cell::{Cell, Detail},
    commands::{self, PaletteAction},
    editor::EditorSnapshot,
    files::{self, ArtifactReadRequest, FileDoc, FileReadRequest, PeekTarget},
    markdown,
    pictures::Pictures,
    popup::{self, ConfirmKind, Pager, PagerSource, PickerKind, PickerRow, Popup},
    state::{CatchUp, Effect, InboxAction, Link, Reply, Tab, Unseen, WorkerConfig},
    terminal_tab::{MIN_TERMINAL_COLS, MIN_TERMINAL_ROWS, TerminalTab},
    theme,
    vector_diagram::{self, DiagramAction, DiagramJob, DiagramOutput, DiagramResult},
};
use crate::{
    history::{BoardSession, Event},
    rpc::types::{
        GoalBlockInfo, SessionRunState, SessionSummary, TerminalInfo, TerminalOutputNotification,
        WorkspaceGitResult,
    },
};
use base64::Engine as _;
use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::{Position, Rect, Size};
use serde_json::Value;
use std::{
    collections::HashMap,
    ops::{Deref, DerefMut},
    path::PathBuf,
    time::{Duration, Instant},
};

/// Pending destructive file action waiting for save / discard / cancel confirmation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingFileAction {
    Close(u64),
    Quit(u64),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkspaceGit {
    pub branch: Option<String>,
    pub commit: Option<String>,
    pub subject: Option<String>,
    pub changes: Option<(u64, u64)>,
}

/// Active single-line prompt inside a file tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilePrompt {
    SaveAs {
        doc_id: u64,
        buf: String,
    },
    Search {
        doc_id: u64,
        buf: String,
    },
    ReplaceFind {
        doc_id: u64,
        find: String,
    },
    ReplaceWith {
        doc_id: u64,
        find: String,
        with: String,
    },
    TableFilter {
        doc_id: u64,
        buf: String,
    },
    TableExport {
        doc_id: u64,
        buf: String,
    },
    LogFilter {
        doc_id: u64,
        buf: String,
    },
}

fn apply_file_read_result(
    doc: &mut FileDoc,
    base_edit_gen: u64,
    canon_path: String,
    revision: String,
    bytes: &[u8],
) -> Option<&'static str> {
    if doc.state != files::FileState::Ready {
        doc.apply_read(canon_path, revision, bytes);
        return None;
    }
    if let Some(save) = doc.saving.as_mut() {
        save.refresh_after = true;
        doc.refreshing = false;
        return None;
    }
    if doc.is_dirty() || doc.edit_gen != base_edit_gen {
        doc.refreshing = false;
        if doc.revision.as_deref() != Some(revision.as_str()) {
            if doc.conflict_diff_open {
                return Some("磁盘又有新变动（当前对比已锁定） · O 仅覆盖已查看版本");
            }
            if doc.conflict.as_ref().map(|(r, _)| r.as_str()) != Some(revision.as_str()) {
                doc.conflict = Some((revision, bytes.to_vec()));
                doc.conflict_viewed_rev = None;
                return Some("外部已修改，本地有未保存更改 · c 对比 / R 重载 / A 另存");
            }
        }
        return None;
    }
    // Keep the tab's original path on refresh so a later symlink replacement never aliases two tabs.
    let keep_path = doc.path.clone();
    doc.apply_refresh(keep_path, revision, bytes);
    None
}

/// Entry shown in the tab bar, keeping session, file, and terminal tabs in a single stable order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabEntry {
    Session(u64),
    File(u64),
    Terminal(u64),
}

/// The model and the effort a session was given.
pub type Selection = (Option<String>, Option<String>);

/// Work for the driver, and the tab it comes from.
pub type Effects = Vec<(u64, Effect)>;

/// Where the full-screen layout drew what the mouse can reach, as of the
/// last frame.
#[derive(Default)]
pub struct Layout {
    pub tabs: Vec<(Rect, usize)>,
    /// The heading row of each phase in the todo panel, with the phase name.
    pub todo_heads: Vec<(Rect, String)>,
    pub help: Rect,
    /// The row of each option of the question on screen.
    pub options: Vec<(u16, usize)>,
    pub timeline: Rect,
    /// Right-hand split file pane rect when side-by-side mode is active.
    pub file_pane: Rect,
    /// Terminal viewport rect when a standalone terminal tab is active.
    pub terminal_area: Rect,
    /// Last rendered fullscreen width, used to gate 125-column split mode.
    pub screen_width: u16,
    /// Last rendered terminal height, used to size newly opened terminal tabs.
    pub screen_height: u16,
    /// The symbols of the timeline's cells, row by row (populated under cfg(test)
    /// for tests that inspect it directly).
    #[cfg(test)]
    pub cells: Vec<Vec<String>>,
    /// Raw cell snapshot of the timeline body, used lazily on click/drag.
    pub body_buf: ratatui::buffer::Buffer,
}

/// A session with a turn running, as far as the watch and `status` say.
pub struct Live {
    pub turn: Option<String>,
    pub since: Instant,
}

/// A child session spawned from a parent session.
#[derive(Clone, Debug)]
pub struct ChildSession {
    pub id: String,
    pub parent: String,
    pub name: Option<String>,
    pub title: String,
    pub failed: bool,
    pub cancelled: bool,
    pub started_at: Option<i64>,
    pub ended_at: Option<i64>,
}

/// Status shown for a row in `/jobs`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum JobStatus {
    Running,
    Exited(Option<i64>),
    Failed,
    Cancelled,
    Done,
}

/// One row of `/jobs`: either a background process or a child session.
pub struct JobRow {
    pub kind: &'static str,
    pub label: String,
    pub status: JobStatus,
    pub elapsed: Option<Duration>,
}

pub struct App {
    pub cfg: WorkerConfig,
    /// How much room the input and the messages leave around text, from
    /// `[tui].density`.
    pub density: crate::config::Density,
    pub link: Link,
    tabs: Vec<Tab>,
    active: usize,
    /// Open workspace files shown alongside session tabs.
    pub files: Vec<FileDoc>,
    /// When `Some`, focus is on the file with this id while `tabs[active]` stays the fallback session.
    pub active_file: Option<u64>,
    /// Standalone daemon PTY terminal tabs.
    pub terminals: Vec<TerminalTab>,
    /// When `Some`, focus is on the terminal tab with this id.
    pub active_terminal: Option<u64>,
    /// Tab bar order of session, file, and terminal tabs by stable id.
    entries: Vec<TabEntry>,
    /// Quick-view overlay borrowing an open file tab or holding a doc that moves
    /// into `files` on Enter without re-reading.
    pub file_peek: Option<PeekTarget>,
    /// Launched via `praxis open`: closing the last file exits without a session.
    pub standalone: bool,
    /// File tab id pinned in the right-hand split pane alongside chat (requires width >= 125).
    pub split_doc: Option<u64>,
    /// Last view mode (Source/Preview) remembered per `(remote, workspace, path)`.
    file_modes: HashMap<(Option<String>, String, String), files::ViewMode>,
    /// Confirmation prompt when closing a dirty file tab or quitting with unsaved files.
    pub pending_file_action: Option<PendingFileAction>,
    /// Active single-line file prompt (Save-As, Search, or Replace).
    pub file_prompt: Option<FilePrompt>,
    /// Snapshotted `(doc_id, content_rev, citation, ref_only)` while `PickerKind::FileHandoff` is open.
    pending_handoff: Option<(u64, u64, String, bool)>,
    /// Sessions the board shows that have no tab. They live while it is open.
    peeks: Vec<Tab>,
    next_id: u64,
    /// The sessions of the workspace that wait for a decision, with their
    /// titles when known.
    waiting: Vec<(String, Option<String>)>,
    live: HashMap<String, Live>,
    blocked_sessions: HashMap<String, GoalBlockInfo>,
    children: HashMap<String, ChildSession>,
    pub board: Option<Board>,
    pub agents: Vec<BoardSession>,
    board_prefs: board::Preferences,
    /// The cursor of the last event of each session the user looked at, kept
    /// in memory for this run of the TUI only.
    viewed: HashMap<String, i64>,
    /// The cursor of the newest turn end or decision of each session.
    heard_at: HashMap<String, i64>,
    /// The cursor of the history when the TUI started: what happened before
    /// it counts as seen.
    baseline: i64,
    pub frame: usize,
    /// The screen and the scrollback have to be written again.
    pub reflow: bool,
    pub quit: bool,
    /// The list of tabs changed and has to be saved.
    pub tabs_changed: bool,
    /// The git branch of the workspace, read again when a turn ends.
    pub branch: Option<String>,
    pub git_commit: Option<String>,
    pub git_subject: Option<String>,
    pub sidebar_mode: String,
    pub mcp_count: Option<(usize, usize)>,
    /// Lines added and removed in the working tree against HEAD.
    pub changes: Option<(u64, u64)>,
    pub layout: Layout,
    /// The cells a left-button drag over the timeline went from and to.
    wheel: Option<(Instant, bool)>,
    pub drag: Option<(Position, Position)>,
    /// Ctrl+X v: the record the keyboard selects in the timeline, by cell
    /// index; Enter opens it, Esc returns to the input.
    pub body: Option<usize>,
    /// Drafts of closed tabs by connection target and session, so reopening
    /// the session restores text, images and cursor. Lives in this process.
    drafts: HashMap<(Option<String>, String), EditorSnapshot>,
    /// Nicknames learned from create, list, show and `/name`.
    names: HashMap<String, String>,
    /// Discovered skills `(name, description)` for `$` completion.
    pub skills: Vec<(String, String)>,
    /// Per-workspace git branch/diff summary cache.
    git_by_workspace: HashMap<PathBuf, WorkspaceGit>,
    /// Per-workspace discovered skills cache.
    skills_by_workspace: HashMap<PathBuf, Vec<(String, String)>>,
    /// Per-workspace enabled/total MCP server counts.
    mcp_count_by_workspace: HashMap<PathBuf, (usize, usize)>,
    /// Per-workspace relative file paths cache for `@` completion.
    files_by_workspace: HashMap<PathBuf, super::state::SharedFiles>,
    /// Workspace relative file paths for `@` completion.
    workspace_files: super::state::SharedFiles,
    /// Known sessions `(id, label, workspace_label)` for `@session:` completion.
    mention_sessions: Vec<(String, String, String)>,
    /// Ctrl+O: how much of executions and reasoning is shown.
    pub detail: Detail,
    /// The images the full-screen timeline draws.
    pub pictures: Pictures,
    /// Ctrl+X was pressed: the next key picks a tab action.
    pub leader: bool,
}

impl Deref for App {
    type Target = Tab;
    fn deref(&self) -> &Tab {
        &self.tabs[self.active]
    }
}

impl DerefMut for App {
    fn deref_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.active]
    }
}

fn tag(id: u64, effects: Vec<Effect>) -> Effects {
    effects.into_iter().map(|effect| (id, effect)).collect()
}

impl App {
    /// An app with one empty tab.
    pub fn new(cfg: WorkerConfig, model: Option<String>, effort: Option<String>) -> Self {
        let mut first = Tab::new(0, None, model, effort, None);
        first.permissions_default = cfg.permissions.clone();
        let pictures = Pictures::new();
        Self {
            cfg,
            density: crate::config::Density::default(),
            link: Link::Connecting,
            tabs: vec![first],
            active: 0,
            files: Vec::new(),
            active_file: None,
            terminals: Vec::new(),
            active_terminal: None,
            entries: vec![TabEntry::Session(0)],
            file_peek: None,
            standalone: false,
            split_doc: None,
            file_modes: HashMap::new(),
            pending_file_action: None,
            file_prompt: None,
            pending_handoff: None,
            peeks: Vec::new(),
            next_id: 1,
            waiting: Vec::new(),
            live: HashMap::new(),
            blocked_sessions: HashMap::new(),
            children: HashMap::new(),
            board: None,
            agents: Vec::new(),
            board_prefs: Default::default(),
            viewed: HashMap::new(),
            heard_at: HashMap::new(),
            baseline: 0,
            frame: 0,
            reflow: false,
            quit: false,
            tabs_changed: false,
            branch: None,
            git_commit: None,
            git_subject: None,
            sidebar_mode: "auto".into(),
            mcp_count: None,
            changes: None,
            layout: Layout::default(),
            wheel: None,
            drag: None,
            names: HashMap::new(),
            skills: Vec::new(),
            git_by_workspace: HashMap::new(),
            skills_by_workspace: HashMap::new(),
            mcp_count_by_workspace: HashMap::new(),
            files_by_workspace: HashMap::new(),
            workspace_files: super::state::SharedFiles::default(),
            mention_sessions: Vec::new(),
            detail: Detail::default(),
            pictures,
            leader: false,
            body: None,
            drafts: HashMap::new(),
        }
    }

    // ---- tabs -------------------------------------------------------------

    pub fn tabs(&self) -> &[Tab] {
        &self.tabs
    }

    #[cfg(test)]
    pub fn active(&self) -> usize {
        self.active
    }

    pub fn entries(&self) -> &[TabEntry] {
        &self.entries
    }

    pub fn active_entry(&self) -> usize {
        let target = if let Some(id) = self.active_terminal {
            TabEntry::Terminal(id)
        } else if let Some(id) = self.active_file {
            TabEntry::File(id)
        } else {
            TabEntry::Session(self.tabs[self.active].id)
        };
        self.entries.iter().position(|e| *e == target).unwrap_or(0)
    }

    pub fn terminal(&self, id: u64) -> Option<&TerminalTab> {
        self.terminals.iter().find(|term| term.id == id)
    }

    pub fn terminal_mut(&mut self, id: u64) -> Option<&mut TerminalTab> {
        self.terminals.iter_mut().find(|term| term.id == id)
    }

    pub fn file(&self, id: u64) -> Option<&FileDoc> {
        self.files.iter().find(|doc| doc.id == id)
    }

    pub fn file_mut(&mut self, id: u64) -> Option<&mut FileDoc> {
        self.files.iter_mut().find(|doc| doc.id == id)
    }

    pub fn file_or_peek_mut(&mut self, id: u64) -> Option<&mut FileDoc> {
        let is_owned =
            matches!(self.file_peek.as_ref(), Some(PeekTarget::Owned(doc)) if doc.id == id);
        if is_owned {
            match self.file_peek.as_mut() {
                Some(PeekTarget::Owned(doc)) => Some(doc),
                _ => None,
            }
        } else {
            self.file_mut(id)
        }
    }

    pub fn peek_doc(&self) -> Option<&FileDoc> {
        match self.file_peek.as_ref()? {
            PeekTarget::Existing(id) => self.file(*id),
            PeekTarget::Owned(doc) => Some(doc),
        }
    }

    pub fn peek_doc_mut(&mut self) -> Option<&mut FileDoc> {
        match self.file_peek.take()? {
            PeekTarget::Existing(id) => {
                self.file_peek = Some(PeekTarget::Existing(id));
                self.file_mut(id)
            }
            PeekTarget::Owned(doc) => {
                self.file_peek = Some(PeekTarget::Owned(doc));
                match self.file_peek.as_mut() {
                    Some(PeekTarget::Owned(doc)) => Some(doc),
                    _ => None,
                }
            }
        }
    }

    pub(super) fn compact_inline(&self) -> bool {
        self.cfg.quick && !self.cfg.fullscreen
    }

    /// The tab or peek with this id.
    pub fn find(&mut self, id: u64) -> Option<&mut Tab> {
        self.tabs
            .iter_mut()
            .chain(self.peeks.iter_mut())
            .find(|tab| tab.id == id)
    }

    /// The tab, or else the peek, that shows the session.
    pub fn showing(&self, session: &str) -> Option<&Tab> {
        self.tabs
            .iter()
            .chain(self.peeks.iter())
            .find(|tab| tab.session.as_deref() == Some(session))
    }

    pub fn tab_of(&self, session: &str) -> Option<usize> {
        self.tabs
            .iter()
            .position(|tab| tab.session.as_deref() == Some(session))
    }

    pub fn tab_workspace(&self, id: u64) -> &std::path::Path {
        self.tabs
            .iter()
            .chain(self.peeks.iter())
            .find(|tab| tab.id == id)
            .and_then(|tab| tab.workspace.as_deref())
            .unwrap_or(&self.cfg.workspace)
    }

    pub fn active_workspace(&self) -> &std::path::Path {
        self.tabs[self.active]
            .workspace
            .as_deref()
            .unwrap_or(&self.cfg.workspace)
    }

    fn inherited_workspace(&self) -> Option<PathBuf> {
        let ws = self.active_workspace();
        (ws != self.cfg.workspace.as_path()).then(|| ws.to_path_buf())
    }

    fn inherited_workspace_for(&self, id: u64) -> Option<PathBuf> {
        let ws = self.tab_workspace(id);
        (ws != self.cfg.workspace.as_path()).then(|| ws.to_path_buf())
    }

    #[cfg(test)]
    pub fn set_skills(&mut self, skills: Vec<(String, String)>) {
        let workspace = self.cfg.workspace.clone();
        self.set_skills_for(&workspace, skills);
    }

    pub fn set_skills_for(&mut self, workspace: &std::path::Path, skills: Vec<(String, String)>) {
        self.skills_by_workspace
            .insert(workspace.to_path_buf(), skills.clone());
        if workspace == self.cfg.workspace {
            self.skills = skills.clone();
        }
        let default_ws = &self.cfg.workspace;
        for tab in self.tabs.iter_mut().chain(self.peeks.iter_mut()) {
            let tab_ws = tab.workspace.as_deref().unwrap_or(default_ws.as_path());
            if tab_ws == workspace {
                tab.skills = skills.clone();
            }
        }
    }

    pub fn skills_for(&self, workspace: &std::path::Path) -> Vec<(String, String)> {
        if let Some(skills) = self.skills_by_workspace.get(workspace) {
            skills.clone()
        } else if workspace == self.cfg.workspace.as_path() {
            self.skills.clone()
        } else {
            Vec::new()
        }
    }

    pub fn active_skills(&self) -> &[(String, String)] {
        let ws = self.active_workspace();
        if let Some(skills) = self.skills_by_workspace.get(ws) {
            skills
        } else if ws == self.cfg.workspace.as_path() {
            &self.skills
        } else {
            &[]
        }
    }

    pub fn set_mcp_count_for(&mut self, workspace: &std::path::Path, enabled: usize, total: usize) {
        self.mcp_count_by_workspace
            .insert(workspace.to_path_buf(), (enabled, total));
        if workspace == self.cfg.workspace {
            self.mcp_count = Some((enabled, total));
        }
    }

    pub fn active_mcp_count(&self) -> Option<(usize, usize)> {
        let ws = self.active_workspace();
        self.mcp_count_by_workspace.get(ws).copied().or_else(|| {
            (ws == self.cfg.workspace.as_path())
                .then_some(self.mcp_count)
                .flatten()
        })
    }

    pub fn set_workspace_git(&mut self, workspace: &std::path::Path, value: WorkspaceGitResult) {
        let changes = (value.branch.is_some() || value.commit.is_some())
            .then_some((value.added, value.removed));
        let git = WorkspaceGit {
            branch: value.branch,
            commit: value.commit,
            subject: value.subject,
            changes,
        };
        self.git_by_workspace
            .insert(workspace.to_path_buf(), git.clone());
        if workspace == self.cfg.workspace {
            self.changes = git.changes;
            self.branch = git.branch;
            self.git_commit = git.commit;
            self.git_subject = git.subject;
        }
    }

    pub fn active_git(&self) -> WorkspaceGit {
        let ws = self.active_workspace();
        if let Some(git) = self.git_by_workspace.get(ws) {
            git.clone()
        } else if ws == self.cfg.workspace.as_path() {
            WorkspaceGit {
                branch: self.branch.clone(),
                commit: self.git_commit.clone(),
                subject: self.git_subject.clone(),
                changes: self.changes,
            }
        } else {
            WorkspaceGit::default()
        }
    }

    #[cfg(test)]
    pub fn set_workspace_files(&mut self, files: Vec<String>) {
        let workspace = self.cfg.workspace.clone();
        self.set_workspace_files_for(&workspace, files);
    }

    pub fn set_workspace_files_for(&mut self, workspace: &std::path::Path, files: Vec<String>) {
        let shared = super::state::SharedFiles::from(files);
        self.files_by_workspace
            .insert(workspace.to_path_buf(), shared.clone());
        if workspace == self.cfg.workspace {
            self.workspace_files = shared.clone();
        }
        let default_ws = &self.cfg.workspace;
        for tab in self.tabs.iter_mut().chain(self.peeks.iter_mut()) {
            let tab_ws = tab.workspace.as_deref().unwrap_or(default_ws.as_path());
            if tab_ws != workspace {
                continue;
            }
            tab.workspace_files = shared.clone();
            if let Some(Popup::Picker(picker)) = tab.popups.last_mut()
                && picker.kind == PickerKind::Files
            {
                let rows = shared
                    .iter()
                    .map(|path| PickerRow {
                        id: path.clone(),
                        search: path.clone(),
                        group: None,
                        line: ratatui::text::Line::raw(path.clone()),
                    })
                    .collect();
                picker.rows = rows;
                picker.selected = picker.selected.min(picker.rows.len().saturating_sub(1));
            }
        }
    }

    pub fn set_mention_sessions(&mut self, sessions: &[SessionSummary]) {
        let list: Vec<(String, String, String)> = sessions
            .iter()
            .map(|s| {
                let label = s
                    .name
                    .as_deref()
                    .filter(|n| !n.is_empty())
                    .unwrap_or(&s.title)
                    .to_owned();
                let ws = popup::workspace_label(&s.workspace);
                (s.session_id.clone(), label, ws)
            })
            .collect();
        self.mention_sessions = list.clone();
        for tab in self.tabs.iter_mut().chain(self.peeks.iter_mut()) {
            tab.mention_sessions = list.clone();
        }
    }

    /// The sessions of the tabs and which one is shown, for the next start.
    pub fn open_sessions(&self) -> (Vec<String>, Option<String>) {
        (
            self.tabs
                .iter()
                .filter_map(|tab| tab.session.clone())
                .collect(),
            self.tabs[self.active].session.clone(),
        )
    }

    fn make(
        &mut self,
        session: Option<String>,
        selection: Selection,
        initial: Option<String>,
    ) -> Tab {
        let id = self.next_id;
        self.next_id += 1;
        let (model, effort) = match &session {
            Some(_) => selection,
            None => (
                self.cfg.model.clone().or_else(|| {
                    self.tabs
                        .get(self.active)
                        .filter(|tab| tab.backend.as_deref() != Some("acp"))
                        .and_then(|tab| tab.model.clone())
                }),
                None,
            ),
        };
        let mut tab = Tab::new(id, session, model, effort, initial);
        tab.permissions_default = self.cfg.permissions.clone();
        tab.skills = self.skills.clone();
        tab.workspace_files = self.workspace_files.clone();
        tab.mention_sessions = self.mention_sessions.clone();
        if let Some(id) = tab.session.clone() {
            tab.name = self.names.get(&id).cloned();
            // A draft left when the session's tab was closed comes back.
            if let Some(draft) = self.drafts.remove(&(self.cfg.remote.clone(), id)) {
                tab.editor.restore_snapshot(draft);
            }
        }
        tab
    }

    fn apply_workspace_caches(&self, tab: &mut Tab, workspace: Option<&std::path::Path>) {
        let Some(ws) = workspace.filter(|ws| *ws != self.cfg.workspace.as_path()) else {
            return;
        };
        tab.workspace_files = self
            .files_by_workspace
            .get(ws)
            .cloned()
            .or_else(|| {
                self.tabs
                    .iter()
                    .find(|t| t.workspace.as_deref() == Some(ws))
                    .map(|t| t.workspace_files.clone())
            })
            .unwrap_or_default();
        tab.skills = self
            .skills_by_workspace
            .get(ws)
            .cloned()
            .or_else(|| {
                self.tabs
                    .iter()
                    .find(|t| t.workspace.as_deref() == Some(ws))
                    .map(|t| t.skills.clone())
            })
            .unwrap_or_default();
    }

    /// An empty tab, shown. The first message goes out when the daemon is there.
    pub fn new_tab(&mut self, initial: Option<String>) -> u64 {
        self.new_tab_in(initial, None)
    }

    /// An empty tab in an explicit workspace, shown.
    pub fn new_tab_in(&mut self, initial: Option<String>, workspace: Option<PathBuf>) -> u64 {
        let mut tab = self.make(None, Default::default(), initial);
        self.apply_workspace_caches(&mut tab, workspace.as_deref());
        tab.workspace = workspace;
        self.add(tab)
    }

    /// A tab for a session, filled from its history, shown.
    #[cfg(test)]
    pub fn open_tab(
        &mut self,
        session: String,
        selection: Selection,
        events: Vec<Event>,
    ) -> Effects {
        self.open_tab_in(session, selection, events, None)
    }

    /// A tab for a session with an explicit workspace override, filled from its history, shown.
    pub fn open_tab_in(
        &mut self,
        session: String,
        selection: Selection,
        events: Vec<Event>,
        workspace: Option<PathBuf>,
    ) -> Effects {
        let mut tab = self.make(Some(session), selection, None);
        self.apply_workspace_caches(&mut tab, workspace.as_deref());
        tab.workspace = workspace;
        let effects = tab.load(events);
        let id = self.add(tab);
        tag(id, effects)
    }

    /// Open a newly created ACP session in a normal session tab with backend metadata.
    pub fn open_acp_tab(
        &mut self,
        session: String,
        name: Option<String>,
        profile: String,
    ) -> Effects {
        self.open_acp_tab_in(session, name, profile, None)
    }

    /// Open a newly created ACP session with an explicit workspace override.
    pub fn open_acp_tab_in(
        &mut self,
        session: String,
        name: Option<String>,
        profile: String,
        workspace: Option<PathBuf>,
    ) -> Effects {
        self.note_name(&session, name.clone());
        let mut tab = self.make(Some(session), (None, None), None);
        tab.name = name;
        tab.backend = Some("acp".to_owned());
        tab.backend_profile = Some(profile);
        self.apply_workspace_caches(&mut tab, workspace.as_deref());
        tab.workspace = workspace;
        let effects = tab.load(Vec::new());
        let id = self.add(tab);
        tag(id, effects)
    }

    /// An empty tab nobody has typed in is replaced instead of kept next to
    /// the one that is opened.
    fn add(&mut self, tab: Tab) -> u64 {
        let id = tab.id;
        self.leave();
        self.close_board();
        self.peeks.clear();
        let blank = &self.tabs[self.active];
        if self.tabs.len() == 1
            && blank.session.is_none()
            && blank.cells.is_empty()
            && blank.editor.is_blank()
            && blank.initial.is_none()
            && !blank.busy
            && !blank.submitting
            && tab.session.is_some()
        {
            let old_id = blank.id;
            self.tabs[0] = tab;
            self.active = 0;
            if let Some(slot) = self
                .entries
                .iter_mut()
                .find(|e| **e == TabEntry::Session(old_id))
            {
                *slot = TabEntry::Session(id);
            } else {
                self.entries.insert(0, TabEntry::Session(id));
            }
        } else {
            self.tabs.push(tab);
            self.active = self.tabs.len() - 1;
            self.entries.push(TabEntry::Session(id));
        }
        self.active_file = None;
        self.active_terminal = None;
        self.shown();
        id
    }

    /// The shown tab changed: the screen and the scrollback get its records.
    fn shown(&mut self) {
        let compact = self.compact_inline();
        let tab = &mut self.tabs[self.active];
        if self.active_file.is_none() && self.active_terminal.is_none() {
            tab.unseen = None;
        }
        if !compact {
            tab.printed = 0;
        }
        // The keyboard selection belongs to the tab it was made in.
        self.body = None;
        if !compact {
            self.reflow = true;
        }
        self.tabs_changed = true;
    }

    pub fn switch(&mut self, index: usize) {
        self.leave();
        self.close_board();
        self.peeks.clear();
        self.close_file_popups();
        self.file_peek = None;
        let left_file = self.active_file.take().is_some();
        let left_terminal = self.active_terminal.take().is_some();
        if index < self.tabs.len() && (index != self.active || left_file || left_terminal) {
            self.active = index;
            self.shown();
        }
    }

    fn close_file_popups(&mut self) {
        self.pending_handoff = None;
        self.tabs[self.active].popups.retain(|p| {
            !matches!(
                p,
                Popup::Picker(picker)
                    if matches!(
                        picker.kind,
                        PickerKind::FileOutline
                            | PickerKind::FileLinks
                            | PickerKind::FileCheckboxes
                            | PickerKind::TableActions
                            | PickerKind::FileHandoff
                    )
            )
        });
    }

    pub fn switch_entry(&mut self, index: usize) {
        let Some(&entry) = self.entries.get(index) else {
            return;
        };
        match entry {
            TabEntry::Session(id) => {
                if let Some(pos) = self.tabs.iter().position(|tab| tab.id == id) {
                    self.switch(pos);
                }
            }
            TabEntry::File(id) => self.switch_file(id),
            TabEntry::Terminal(id) => self.switch_terminal(id),
        }
    }

    pub fn open_terminal(&mut self, workspace: Option<PathBuf>) -> Effects {
        self.leave();
        self.close_board();
        self.peeks.clear();
        self.close_file_popups();
        self.file_peek = None;
        let id = self.next_id;
        self.next_id += 1;
        let ws = workspace.unwrap_or_else(|| self.active_workspace().to_path_buf());
        let (rows, cols) = if self.layout.terminal_area.width >= MIN_TERMINAL_COLS
            && self.layout.terminal_area.height >= MIN_TERMINAL_ROWS
        {
            (
                self.layout.terminal_area.height,
                self.layout.terminal_area.width,
            )
        } else if self.layout.screen_width >= MIN_TERMINAL_COLS
            && self.layout.screen_height >= MIN_TERMINAL_ROWS + 2
        {
            (
                self.layout.screen_height.saturating_sub(2),
                self.layout.screen_width,
            )
        } else {
            (24, 80)
        };
        let tab = TerminalTab::new(id, ws.clone(), rows, cols);
        let (rows, cols) = (tab.rows, tab.cols);
        self.terminals.push(tab);
        self.entries.push(TabEntry::Terminal(id));
        self.active_file = None;
        self.active_terminal = Some(id);
        self.body = None;
        if !self.compact_inline() {
            self.reflow = true;
        }
        vec![(
            id,
            Effect::OpenTerminal {
                tab_id: id,
                workspace: ws,
                cols,
                rows,
            },
        )]
    }

    pub fn switch_terminal(&mut self, id: u64) {
        if !self.terminals.iter().any(|t| t.id == id) {
            return;
        }
        self.leave();
        self.close_board();
        self.peeks.clear();
        self.close_file_popups();
        self.file_peek = None;
        let left_file = self.active_file.take().is_some();
        if self.active_terminal != Some(id) || left_file {
            self.active_terminal = Some(id);
            self.body = None;
            if !self.compact_inline() {
                self.reflow = true;
            }
        }
    }

    pub fn close_terminal(&mut self, id: u64) -> Effects {
        let pos = self
            .entries
            .iter()
            .position(|entry| *entry == TabEntry::Terminal(id));
        let removed_idx = self.terminals.iter().position(|t| t.id == id);
        let removed = removed_idx.map(|i| self.terminals.remove(i));
        self.entries
            .retain(|entry| *entry != TabEntry::Terminal(id));
        if self.active_terminal == Some(id) {
            if let Some(idx) = pos
                && !self.entries.is_empty()
            {
                self.switch_entry(idx.min(self.entries.len() - 1));
            }
            if self.active_terminal == Some(id) {
                self.active_terminal = None;
                self.shown();
            }
        }
        if let Some(term) = removed
            && let Some(terminal_id) = term.terminal_id
        {
            vec![(id, Effect::TerminalClose { terminal_id })]
        } else {
            Vec::new()
        }
    }

    pub fn terminal_opened(&mut self, tab_id: u64, info: TerminalInfo) -> Effects {
        let Some(term) = self.terminal_mut(tab_id) else {
            return vec![(
                tab_id,
                Effect::TerminalClose {
                    terminal_id: info.terminal_id,
                },
            )];
        };
        term.terminal_id = Some(info.terminal_id.clone());
        term.workspace = PathBuf::from(&info.workspace);
        term.shell = info.shell.clone();
        term.title = if !info.title.is_empty() {
            info.title
        } else {
            let ws_name = term
                .workspace
                .file_name()
                .and_then(|n| n.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("终端");
            if term.shell.is_empty() {
                format!("终端 · {ws_name}")
            } else {
                format!("{} · {ws_name}", term.shell)
            }
        };
        term.alive = info.alive;
        term.exit_code = info.exit_code;
        term.error = None;
        let _ = term.resize(info.rows, info.cols);
        if term.cols != info.cols || term.rows != info.rows {
            vec![(
                tab_id,
                Effect::TerminalResize {
                    terminal_id: info.terminal_id,
                    cols: term.cols,
                    rows: term.rows,
                },
            )]
        } else {
            Vec::new()
        }
    }

    pub fn terminal_open_failed(&mut self, tab_id: u64, error: String) {
        if let Some(term) = self.terminal_mut(tab_id) {
            term.alive = false;
            term.error = Some(error);
        }
    }

    pub fn terminal_disconnected(&mut self, tab_id: u64, error: String) {
        if let Some(term) = self.terminal_mut(tab_id) {
            term.error = Some(error);
        }
    }

    pub fn terminal_exited(&mut self, tab_id: u64, exit_code: Option<i32>) {
        if let Some(term) = self.terminal_mut(tab_id) {
            term.alive = false;
            term.exit_code = exit_code;
            term.error = None;
        }
    }

    pub fn terminal_closed_remotely(&mut self, tab_id: u64) {
        if let Some(term) = self.terminal_mut(tab_id) {
            let was_alive = term.alive;
            term.alive = false;
            if was_alive {
                term.exit_code = None;
                term.error = Some("终端已关闭".into());
            } else {
                term.error = None;
            }
        }
    }

    pub fn terminal_output(&mut self, tab_id: u64, notif: TerminalOutputNotification) {
        let Some(term) = self.terminal_mut(tab_id) else {
            return;
        };
        term.error = None;
        if !notif.data_base64.is_empty()
            && let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(&notif.data_base64)
        {
            if notif.replay {
                term.reset_parser();
            }
            if !bytes.is_empty() {
                term.feed(&bytes);
            }
        }
        if notif.exited {
            term.alive = false;
            term.exit_code = notif.exit_code;
        }
    }

    pub fn sync_terminal_size(&mut self, screen: Size) -> Effects {
        self.layout.screen_width = screen.width;
        self.layout.screen_height = screen.height;
        let Some(tid) = self.active_terminal else {
            return Vec::new();
        };
        let rows = screen.height.saturating_sub(2);
        let cols = screen.width;
        let Some(term) = self.terminal_mut(tid) else {
            return Vec::new();
        };
        if term.resize(rows, cols)
            && let Some(terminal_id) = term.terminal_id.clone()
        {
            vec![(
                tid,
                Effect::TerminalResize {
                    terminal_id,
                    cols: term.cols,
                    rows: term.rows,
                },
            )]
        } else {
            Vec::new()
        }
    }

    pub fn paste_terminal(&mut self, id: u64, text: &str) -> Effects {
        let Some(term) = self.terminal_mut(id) else {
            return Vec::new();
        };
        if !term.alive {
            return Vec::new();
        }
        let Some(terminal_id) = term.terminal_id.clone() else {
            return Vec::new();
        };
        term.reset_scroll();
        let mut data = Vec::new();
        if term.parser.screen().bracketed_paste() {
            data.extend_from_slice(b"\x1b[200~");
            data.extend_from_slice(text.as_bytes());
            data.extend_from_slice(b"\x1b[201~");
        } else {
            data.extend_from_slice(text.as_bytes());
        }
        if data.is_empty() {
            Vec::new()
        } else {
            vec![(id, Effect::TerminalWrite { terminal_id, data })]
        }
    }

    fn terminal_key(&mut self, id: u64, key: KeyEvent) -> Effects {
        if key.modifiers.contains(KeyModifiers::SHIFT)
            && matches!(key.code, KeyCode::PageUp | KeyCode::PageDown)
        {
            let page = usize::from(self.layout.terminal_area.height.saturating_sub(1).max(1));
            if let Some(term) = self.terminal_mut(id) {
                if key.code == KeyCode::PageUp {
                    term.scroll_up(page);
                } else {
                    term.scroll_down(page);
                }
            }
            return Vec::new();
        }
        let Some(term) = self.terminal_mut(id) else {
            return Vec::new();
        };
        if !term.alive {
            return Vec::new();
        }
        let Some(terminal_id) = term.terminal_id.clone() else {
            return Vec::new();
        };
        let Some(data) = TerminalTab::encode_key(key) else {
            return Vec::new();
        };
        term.reset_scroll();
        vec![(id, Effect::TerminalWrite { terminal_id, data })]
    }

    pub fn visible_file_ids(&self) -> Vec<u64> {
        let mut ids = Vec::new();
        if let Some(id) = self.active_file {
            ids.push(id);
        }
        if let Some(id) = self.split_doc
            && !ids.contains(&id)
            && !self.standalone
            && self.layout.screen_width >= super::view::SPLIT_MIN_WIDTH
        {
            ids.push(id);
        }
        if let Some(doc) = self.peek_doc()
            && !ids.contains(&doc.id)
        {
            ids.push(doc.id);
        }
        ids
    }

    pub fn request_file_refresh(&mut self, id: u64, force: bool) -> Effects {
        let Some(doc) = self.file_or_peek_mut(id) else {
            return Vec::new();
        };
        if doc.artifact_id.is_some() || doc.refreshing || doc.saving.is_some() {
            return Vec::new();
        }
        if !matches!(
            doc.state,
            files::FileState::Ready | files::FileState::Error(_)
        ) {
            return Vec::new();
        }
        if !force
            && doc
                .last_check
                .is_some_and(|t| t.elapsed() < Duration::from_secs(1))
        {
            return Vec::new();
        }
        if force {
            doc.invalidate_images();
        }
        doc.refreshing = true;
        doc.last_check = Some(Instant::now());
        let if_revision = if doc.state == files::FileState::Ready {
            doc.revision.clone()
        } else {
            None
        };
        vec![(
            id,
            Effect::ReadFile(FileReadRequest {
                id,
                epoch: doc.epoch,
                base_edit_gen: doc.edit_gen,
                workspace: doc.workspace.clone(),
                path: doc.path.clone(),
                fallback: None,
                fallback_line: None,
                if_revision,
            }),
        )]
    }

    pub fn refresh_visible_files(&mut self, force: bool) -> Effects {
        let mut out = Vec::new();
        for id in self.visible_file_ids() {
            out.extend(self.request_file_refresh(id, force));
        }
        out
    }

    pub fn next_file_poll_delay(&self) -> Option<Duration> {
        let ids = self.visible_file_ids();
        let mut best: Option<Duration> = None;
        for id in ids {
            let doc = self
                .peek_doc()
                .filter(|d| d.id == id)
                .or_else(|| self.file(id));
            let Some(doc) = doc else {
                continue;
            };
            if doc.artifact_id.is_some()
                || doc.refreshing
                || doc.saving.is_some()
                || doc.state != files::FileState::Ready
            {
                continue;
            }
            let wait = doc.last_check.map_or(Duration::ZERO, |t| {
                Duration::from_secs(1).saturating_sub(t.elapsed())
            });
            best = Some(best.map_or(wait, |b| b.min(wait)));
        }
        best
    }

    pub fn take_doc_image_requests(&mut self) -> Vec<(u64, u64, u64, String, String)> {
        let mut out = Vec::new();
        for id in self.visible_file_ids() {
            if let Some(doc) = self.file_or_peek_mut(id) {
                for (image_gen, path) in doc.image_requests.drain(..) {
                    out.push((doc.id, doc.epoch, image_gen, doc.workspace.clone(), path));
                }
            }
        }
        out
    }

    pub fn finish_doc_image(
        &mut self,
        id: u64,
        epoch: u64,
        image_gen: u64,
        path: String,
        result: Result<(crate::images::ImageRef, image::DynamicImage), String>,
    ) {
        let matches = self
            .file_or_peek_mut(id)
            .is_some_and(|doc| doc.epoch == epoch && doc.image_gen == image_gen);
        if !matches {
            return;
        }
        let loaded = match result {
            Ok((img_ref, img)) => {
                let key = img_ref.sha256.clone();
                self.pictures.insert_rich(key, Some((img_ref.clone(), img)));
                Some(img_ref)
            }
            Err(_) => None,
        };
        if let Some(doc) = self.file_or_peek_mut(id)
            && doc.epoch == epoch
            && doc.image_gen == image_gen
        {
            doc.apply_doc_image(path, loaded);
        }
    }

    pub fn finish_file_unchanged(&mut self, id: u64, epoch: u64) {
        if let Some(doc) = self.file_or_peek_mut(id)
            && doc.epoch == epoch
        {
            doc.apply_refresh_unchanged();
        }
    }

    pub fn finish_file_refresh_error(&mut self, id: u64, epoch: u64, message: String) {
        if let Some(doc) = self.file_or_peek_mut(id)
            && doc.epoch == epoch
        {
            if doc.state == files::FileState::Ready {
                doc.refreshing = false;
                self.hint = Some(format!("刷新失败：{message}"));
            } else {
                doc.apply_error(message);
            }
        }
    }

    pub fn switch_file(&mut self, id: u64) {
        if !self.files.iter().any(|doc| doc.id == id) {
            return;
        }
        self.leave();
        self.close_board();
        self.peeks.clear();
        self.file_peek = None;
        let left_terminal = self.active_terminal.take().is_some();
        if self.active_file != Some(id) || left_terminal {
            self.close_file_popups();
            self.active_file = Some(id);
            if let Some(doc) = self.file_mut(id) {
                doc.last_check = None;
            }
            self.body = None;
            if !self.compact_inline() {
                self.reflow = true;
            }
        }
    }

    pub fn return_from_file(&mut self) {
        if self.standalone {
            self.hint = Some("独立文件视图 · Ctrl+X w 或 Ctrl+Q 关闭退出".into());
            return;
        }
        let Some(fid) = self.active_file else {
            return;
        };
        let origin = self.file(fid).and_then(|doc| doc.origin_session);
        self.active_file = None;
        self.active_terminal = None;
        if let Some(origin_id) = origin
            && let Some(pos) = self.tabs.iter().position(|tab| tab.id == origin_id)
        {
            self.active = pos;
        }
        self.shown();
    }

    fn toggle_active_file_mode(&mut self) {
        let mut parse_err = None;
        let key_and_mode = if let Some(doc) = self.peek_doc_mut() {
            let res = doc.toggle_mode().map(|m| {
                (
                    (doc.remote.clone(), doc.workspace.clone(), doc.path.clone()),
                    m,
                )
            });
            if res.is_none() {
                parse_err = doc.table_error.clone();
            }
            res
        } else if let Some(fid) = self.active_file
            && let Some(doc) = self.file_mut(fid)
        {
            let res = doc.toggle_mode().map(|m| {
                (
                    (doc.remote.clone(), doc.workspace.clone(), doc.path.clone()),
                    m,
                )
            });
            if res.is_none() {
                parse_err = doc.table_error.clone();
            }
            res
        } else {
            None
        };
        if let Some((key, mode)) = key_and_mode {
            self.file_modes.insert(key, mode);
            self.hint = None;
        } else if let Some(err) = parse_err {
            self.hint = Some(err);
        }
    }

    fn open_file_outline(&mut self) {
        let Some(doc) = self.focused_file() else {
            return;
        };
        if doc.outline.is_empty() {
            self.hint = Some("当前文档没有标题".into());
            return;
        }
        let rows: Vec<PickerRow> = doc
            .outline
            .iter()
            .enumerate()
            .map(|(i, h)| {
                let indent = "  ".repeat(usize::from(h.level.saturating_sub(1)));
                let label = format!("{indent}{}  L{}", h.text, h.source_line);
                PickerRow {
                    id: format!("{i}"),
                    search: format!("{} {}", h.text, h.anchor),
                    group: None,
                    line: ratatui::text::Line::raw(label),
                }
            })
            .collect();
        self.tabs[self.active].show_picker(PickerKind::FileOutline, "文档目录", rows, 0);
    }

    fn open_file_links(&mut self) {
        let Some(doc) = self.focused_file() else {
            return;
        };
        if doc.links.is_empty() {
            self.hint = Some("当前文档没有链接".into());
            return;
        }
        let rows: Vec<PickerRow> = doc
            .links
            .iter()
            .enumerate()
            .map(|(i, l)| PickerRow {
                id: format!("{i}"),
                search: format!("{} {}", l.label, l.dest),
                group: None,
                line: ratatui::text::Line::raw(format!("{} -> {}", l.label, l.dest)),
            })
            .collect();
        self.tabs[self.active].show_picker(PickerKind::FileLinks, "文档链接", rows, 0);
    }

    fn open_table_actions(&mut self) {
        let rows: Vec<PickerRow> = super::table::TableAction::ALL
            .iter()
            .map(|&(_, id, label)| PickerRow {
                id: id.to_owned(),
                search: format!("{id} {label}"),
                group: None,
                line: ratatui::text::Line::raw(label),
            })
            .collect();
        self.tabs[self.active].show_picker(PickerKind::TableActions, "表格命令", rows, 0);
    }

    fn handle_table_action_pick(&mut self, id: &str) {
        let Some(action) = super::table::TableAction::from_id(id) else {
            return;
        };
        let Some(fid) = self.active_file else {
            return;
        };
        match action {
            super::table::TableAction::Filter => {
                let buf = self
                    .file(fid)
                    .and_then(|d| d.table.as_ref())
                    .map(|t| t.filter_query.clone())
                    .unwrap_or_default();
                self.file_prompt = Some(FilePrompt::TableFilter { doc_id: fid, buf });
                return;
            }
            super::table::TableAction::ColumnStats => {
                self.hint = self.file(fid).and_then(files::FileDoc::table_stats_summary);
                return;
            }
            super::table::TableAction::ExportSubset => {
                self.file_prompt = Some(FilePrompt::TableExport {
                    doc_id: fid,
                    buf: String::new(),
                });
                self.hint = None;
                return;
            }
            super::table::TableAction::ChartLine => {
                self.open_table_chart(fid, super::table::ChartKind::Line);
                return;
            }
            super::table::TableAction::ChartBar => {
                self.open_table_chart(fid, super::table::ChartKind::Bar);
                return;
            }
            super::table::TableAction::ChartScatter => {
                self.open_table_chart(fid, super::table::ChartKind::Scatter);
                return;
            }
            super::table::TableAction::ChartHistogram => {
                self.open_table_chart(fid, super::table::ChartKind::Histogram);
                return;
            }
            super::table::TableAction::HandoffSelection => {
                self.open_file_handoff();
                return;
            }
            _ => {}
        }
        if let Some(doc) = self.focused_file_mut() {
            match doc.table_action(action) {
                Ok(()) => {
                    self.hint = Some(match action {
                        super::table::TableAction::ClearFilter => "已清除筛选".into(),
                        super::table::TableAction::ClearSort => {
                            "已清除排序（恢复原文件顺序）".into()
                        }
                        super::table::TableAction::SortAsc => {
                            "已按当前列升序排列（视图临时排序）".into()
                        }
                        super::table::TableAction::SortDesc => {
                            "已按当前列降序排列（视图临时排序）".into()
                        }
                        super::table::TableAction::ApplySort => {
                            "已显式应用排序写回缓冲（隐藏行未改动，u/Ctrl+Z 可撤销）".into()
                        }
                        _ => "已执行表格操作（u/Ctrl+Z 可撤销）".into(),
                    });
                }
                Err(err) => self.hint = Some(err),
            }
        }
    }

    fn open_file_handoff(&mut self) {
        if self.standalone {
            self.hint = Some("独立文件视图没有会话可交接".into());
            return;
        }
        let Some(fid) = self.active_file else {
            return;
        };
        let Some(doc) = self.file(fid) else {
            return;
        };
        let (cite, ref_only) = match doc.handoff_citation() {
            Ok(pair) => pair,
            Err(msg) => {
                self.hint = Some(msg.into());
                return;
            }
        };
        self.pending_handoff = Some((fid, doc.content_rev, cite, ref_only));
        let rows = vec![
            PickerRow {
                id: "input".into(),
                search: "input draft 当前 会话 草稿".into(),
                group: None,
                line: ratatui::text::Line::raw("插入当前会话输入框（保留草稿，手动提交）"),
            },
            PickerRow {
                id: "btw".into(),
                search: "btw side 旁路".into(),
                group: None,
                line: ratatui::text::Line::raw("交给 BTW 旁路对话（保留草稿，手动提交）"),
            },
            PickerRow {
                id: "new_plain".into(),
                search: "new agent 新 会话".into(),
                group: None,
                line: ratatui::text::Line::raw("新 Agent 会话（预填引用，手动提交）"),
            },
            PickerRow {
                id: "new_clean".into(),
                search: "clean 清洗 数据 分析".into(),
                group: None,
                line: ratatui::text::Line::raw("新 Agent · 清洗/检查这些数据（手动提交）"),
            },
            PickerRow {
                id: "new_py".into(),
                search: "python py 脚本 生成".into(),
                group: None,
                line: ratatui::text::Line::raw("新 Agent · 生成处理 Python 脚本（手动提交）"),
            },
            PickerRow {
                id: "session_handoff".into(),
                search: "handoff 交接 跨 agent 快照 bundle".into(),
                group: None,
                line: ratatui::text::Line::raw(
                    "生成跨 Agent 交接包（/handoff，附带此文件快照，保留草稿）",
                ),
            },
        ];
        self.tabs[self.active].show_picker(PickerKind::FileHandoff, "交接选区给 Agent", rows, 0);
    }

    fn handle_file_handoff_pick(&mut self, target: &str) -> Effects {
        let Some((snap_id, snap_rev, cite, ref_only)) = self.pending_handoff.take() else {
            self.hint = Some("交接快照已失效，请重新按 @ 选择选区".into());
            return Vec::new();
        };
        let Some(fid) = self.active_file else {
            return Vec::new();
        };
        let Some(doc) = self.file(fid) else {
            return Vec::new();
        };
        if doc.id != snap_id || doc.content_rev != snap_rev {
            self.hint = Some("文档内容已更新，请重新确认选区后再按 @ 交接".into());
            return Vec::new();
        }
        let doc_rel_path = doc.path.clone();
        let doc_is_artifact = doc.artifact_id.is_some();
        let doc_dirty = doc.is_dirty();
        let doc_workspace = doc.workspace.clone();
        let append_text = |existing: &str, addition: &str| -> String {
            if existing.is_empty() {
                addition.to_owned()
            } else if existing.ends_with('\n') {
                format!("{existing}\n{addition}")
            } else {
                format!("{existing}\n\n{addition}")
            }
        };
        match target {
            "session_handoff" => {
                if !doc_is_artifact && doc_dirty {
                    self.hint =
                        Some("文件有未保存修改，请先 Ctrl+S 保存后再生成跨 Agent 交接包".into());
                    return Vec::new();
                }
                let expected_ws = self.active_workspace().to_string_lossy().into_owned();
                let tab = &mut self.tabs[self.active];
                let Some(session) = tab.session.clone() else {
                    self.hint = Some("当前标签还没有会话，请先发送一条消息后再生成交接".into());
                    return Vec::new();
                };
                if !doc_is_artifact && !doc_workspace.is_empty() && doc_workspace != expected_ws {
                    self.hint = Some("该文件不属于当前会话工作区，无法附带为交接快照".into());
                    return Vec::new();
                }
                let (files, format) = if doc_is_artifact {
                    (Vec::new(), Some(crate::rpc::types::HandoffFormat::Prompt))
                } else {
                    (
                        vec![doc_rel_path],
                        Some(crate::rpc::types::HandoffFormat::Bundle),
                    )
                };
                self.active_file = None;
                self.active_terminal = None;
                let tab_id = tab.id;
                tab.hint = Some("正在生成跨 Agent 交接包…".into());
                return vec![(
                    tab_id,
                    Effect::Handoff {
                        session: Some(session),
                        command: super::commands::HandoffCommand::Create {
                            through_seq: None,
                            before: None,
                            after: None,
                            files,
                            format,
                            note: Some(cite),
                            output: None,
                        },
                    },
                )];
            }
            "input" => {
                self.active_file = None;
                self.active_terminal = None;
                let existing = self.tabs[self.active].editor.text().to_owned();
                let next = append_text(&existing, &cite);
                self.tabs[self.active].editor.set(&next);
                self.hint = Some(if ref_only {
                    "已插入位置引用（超预算未内联，检查后手动 Enter 发送）".into()
                } else {
                    "已插入选区引用（保留原草稿，检查后手动 Enter 发送）".into()
                });
            }
            "btw" => {
                self.active_file = None;
                self.active_terminal = None;
                self.tabs[self.active].open_btw();
                if let Some(Popup::Btw(view)) = self.tabs[self.active].popups.last_mut() {
                    let existing = view.editor.text().to_owned();
                    let next = append_text(&existing, &cite);
                    view.editor.set(&next);
                }
                self.hint = Some(if ref_only {
                    "已放入 BTW 草稿（仅位置引用，检查后手动发送）".into()
                } else {
                    "已放入 BTW 草稿（保留原草稿，检查后手动发送）".into()
                });
            }
            "new_plain" | "new_clean" | "new_py" => {
                let prompt = match target {
                    "new_clean" => format!("请检查并给出清洗方案：\n\n{cite}"),
                    "new_py" => format!("请生成处理该数据的 Python 脚本：\n\n{cite}"),
                    _ => cite,
                };
                self.active_file = None;
                self.active_terminal = None;
                let ws = self.inherited_workspace();
                self.new_tab_in(None, ws);
                self.tabs[self.active].editor.set(&prompt);
                self.hint = Some(if ref_only {
                    "已在新会话预填位置引用（未发送，请检查后 Enter 提交）".into()
                } else {
                    "已在新会话预填选区引用（未发送，请检查后 Enter 提交）".into()
                });
            }
            _ => {}
        }
        Vec::new()
    }

    fn open_table_chart(&mut self, fid: u64, kind: super::table::ChartKind) {
        let Some(doc) = self.file(fid) else {
            return;
        };
        match doc.table_chart_spec(kind) {
            Ok((source, plotted, skipped)) => {
                let mut pager = Pager::new(
                    "表格图表",
                    PagerSource::Diagrams {
                        items: vec![markdown::Diagram {
                            kind: "vega-lite".into(),
                            source,
                        }],
                        index: 0,
                        source: false,
                    },
                );
                pager.scroll = 0;
                self.popups.push(Popup::Pager(pager));
                self.hint = Some(if skipped > 0 {
                    format!(
                        "已绘 {plotted} 点（跳过 {skipped} 条空值/非数值） · p PNG · v SVG · s 源码"
                    )
                } else {
                    format!("已绘 {plotted} 点 · p PNG · v SVG · s 源码")
                });
            }
            Err(err) => self.hint = Some(err),
        }
    }

    fn open_file_checkboxes(&mut self) {
        let Some(doc) = self.focused_file() else {
            return;
        };
        if doc.artifact_id.is_some() {
            self.hint = Some("归档产物为只读，不能勾选任务".into());
            return;
        }
        if doc.checkboxes.is_empty() {
            self.hint = Some("当前文档没有任务复选框".into());
            return;
        }
        let selected = doc
            .checkboxes
            .iter()
            .position(|cb| cb.source_line > doc.scroll)
            .unwrap_or(0);
        let rows: Vec<PickerRow> = doc
            .checkboxes
            .iter()
            .enumerate()
            .map(|(i, cb)| {
                let mark = if cb.checked { "[x]" } else { "[ ]" };
                PickerRow {
                    // Bind each entry to `(doc_id, content_rev, index)` so external refreshes
                    // cannot shift indices and toggle the wrong task.
                    id: format!("{}:{}:{i}", doc.id, doc.content_rev),
                    search: cb.text.clone(),
                    group: None,
                    line: ratatui::text::Line::raw(format!(
                        "{mark} {}  L{}",
                        cb.text, cb.source_line
                    )),
                }
            })
            .collect();
        self.tabs[self.active].show_picker(
            PickerKind::FileCheckboxes,
            "切换任务复选框",
            rows,
            selected,
        );
    }

    fn handle_file_checkbox_pick(&mut self, id: &str) {
        let mut parts = id.split(':');
        let (Some(doc_id), Some(expected_rev), Some(index)) = (
            parts.next().and_then(|s| s.parse::<u64>().ok()),
            parts.next().and_then(|s| s.parse::<u64>().ok()),
            parts.next().and_then(|s| s.parse::<usize>().ok()),
        ) else {
            return;
        };
        let matches = self
            .focused_file()
            .is_some_and(|doc| doc.id == doc_id && doc.content_rev == expected_rev);
        if !matches {
            self.open_file_checkboxes();
            self.hint = Some("文档已更新，请重新确认要勾选的任务".into());
            return;
        }
        if self.file_peek.is_some() {
            self.promote_file_peek();
        }
        if let Some(doc) = self.focused_file_mut() {
            if doc.toggle_checkbox_at(index) {
                self.hint = Some("已切换复选框（u/Ctrl+Z 可撤销 · Ctrl+S 保存）".into());
            } else {
                self.hint = Some("无法切换该任务".into());
            }
        }
    }

    fn focused_file(&self) -> Option<&FileDoc> {
        if let Some(doc) = self.peek_doc() {
            return Some(doc);
        }
        self.active_file.and_then(|id| self.file(id))
    }

    fn focused_file_mut(&mut self) -> Option<&mut FileDoc> {
        if self.file_peek.is_some() {
            return self.peek_doc_mut();
        }
        let id = self.active_file?;
        self.file_mut(id)
    }

    fn handle_file_outline_pick(&mut self, id: &str) {
        let Ok(index) = id.parse::<usize>() else {
            return;
        };
        if let Some(doc) = self.focused_file_mut()
            && let Some(h) = doc.outline.get(index).cloned()
        {
            doc.jump_to_heading(h.source_line, Some(h.anchor));
        }
    }

    fn handle_file_link_pick(&mut self, id: &str) -> Effects {
        let Ok(index) = id.parse::<usize>() else {
            return Vec::new();
        };
        let (base_path, dest) = match self.focused_file() {
            Some(doc) => match doc.links.get(index) {
                Some(l) => (doc.path.clone(), l.dest.clone()),
                None => return Vec::new(),
            },
            None => return Vec::new(),
        };
        let Some((rel_path, anchor)) = files::resolve_relative_link(&base_path, &dest) else {
            self.hint = Some(format!("外部链接：{dest}"));
            return Vec::new();
        };
        match (rel_path, anchor) {
            (None, Some(anchor)) => {
                if let Some(doc) = self.focused_file_mut()
                    && !doc.jump_to_anchor(&anchor)
                {
                    self.hint = Some(format!("未找到锚点 #{anchor}"));
                }
                Vec::new()
            }
            (Some(target), anchor) => {
                let eff = self.open_file(&target);
                if let Some(anchor) = anchor
                    && let Some(doc) = self.focused_file_mut()
                {
                    doc.pending_anchor = Some(anchor);
                    doc.pending_anchor_offset = 0;
                    if doc.state == files::FileState::Ready && doc.mode == files::ViewMode::Source {
                        doc.resolve_pending_anchor_source();
                    }
                }
                eff
            }
            (None, None) => Vec::new(),
        }
    }

    /// Open a workspace file tab, deduplicating by connection, workspace, and normalized path.
    pub fn open_file(&mut self, raw: &str) -> Effects {
        self.open_file_mode(raw, false)
    }

    /// Open a workspace file tab and enter edit mode once loaded.
    pub fn open_file_edit(&mut self, raw: &str) -> Effects {
        let eff = self.open_file_mode(raw, false);
        if let Some(fid) = self.active_file
            && let Some(doc) = self.file_mut(fid)
        {
            if doc.state == files::FileState::Ready {
                if let Err(msg) = doc.enter_edit() {
                    self.hint = Some(msg.into());
                }
            } else if doc.artifact_id.is_none() && doc.state == files::FileState::Loading {
                doc.editing = true;
            }
        }
        eff
    }

    /// Open a workspace file using structured `(path, mode, line)` from `ui_open_file`,
    /// independent of `workspace_files` cache or text parsing (handles spaces and root files).
    pub fn open_file_with_mode(
        &mut self,
        raw_path: &str,
        mode_name: &str,
        line: Option<usize>,
    ) -> Effects {
        let workspace = self.active_workspace().to_string_lossy().into_owned();
        let norm = files::normalize_rel(raw_path, &workspace);
        if norm.is_empty() {
            self.hint = Some("文件路径不能为空".into());
            return Vec::new();
        }
        let desired_mode = match mode_name {
            "source" => files::ViewMode::Source,
            "table" => files::ViewMode::Table,
            _ => files::ViewMode::Preview,
        };
        let origin_session = (!self.standalone).then(|| self.tabs[self.active].id);
        let remote = self.cfg.remote.clone();
        if let Some(existing) = self
            .files
            .iter_mut()
            .find(|doc| doc.matches_key(&remote, &workspace, &norm))
        {
            let id = existing.id;
            if origin_session.is_some() {
                existing.origin_session = origin_session;
            }
            if let Err(err) = existing.set_mode(desired_mode) {
                self.hint = Some(err);
                self.file_peek = None;
                self.switch_file(id);
                return Vec::new();
            }
            if let Some(l) = line {
                existing.target_line = Some(l);
                if existing.state == files::FileState::Ready {
                    match existing.mode {
                        files::ViewMode::Source => {
                            existing.jump_to_line(l);
                            existing.target_line = None;
                        }
                        files::ViewMode::Table => {
                            if let Some(t) = existing.table.as_mut()
                                && !t.rows.is_empty()
                            {
                                t.cursor.0 = l.saturating_sub(1).min(t.rows.len() - 1);
                                t.anchor = None;
                                t.ensure_cursor_visible();
                                existing.target_line = None;
                            }
                        }
                        files::ViewMode::Preview => {}
                    }
                }
            }
            self.file_peek = None;
            self.switch_file(id);
            return Vec::new();
        }
        let id = self.next_id;
        self.next_id += 1;
        let mut doc = FileDoc::new(
            id,
            remote.clone(),
            workspace.clone(),
            norm.clone(),
            line,
            origin_session,
        );
        doc.mode = desired_mode;
        let epoch = doc.epoch;
        let base_edit_gen = doc.edit_gen;
        self.file_peek = None;
        self.files.push(doc);
        self.entries.push(TabEntry::File(id));
        self.switch_file(id);
        vec![(
            id,
            Effect::ReadFile(FileReadRequest {
                id,
                epoch,
                base_edit_gen,
                workspace,
                path: norm,
                fallback: None,
                fallback_line: None,
                if_revision: None,
            }),
        )]
    }

    /// Open a workspace file in the peek overlay (reusing an existing tab doc when open).
    pub fn open_file_peek(&mut self, raw: &str) -> Effects {
        self.open_file_mode(raw, true)
    }

    fn open_file_mode(&mut self, raw: &str, peek: bool) -> Effects {
        let (primary, line, exact_literal) = files::split_path_line(raw);
        let workspace = self.active_workspace().to_string_lossy().into_owned();
        // Always probe the exact literal (e.g. `notes:2`) before interpreting `:2` as a line
        // number, unless the caller quoted the path or there is no `:line` suffix.
        let (chosen, initial_line, fallback, fallback_line) = if let Some(literal) = exact_literal {
            (literal, None, Some(primary), line)
        } else {
            (primary, line, None, None)
        };
        let norm = files::normalize_rel(&chosen, &workspace);
        if norm.is_empty() {
            self.hint = Some("文件路径不能为空".into());
            return Vec::new();
        }
        let norm_fallback = fallback.map(|fb| files::normalize_rel(&fb, &workspace));
        let origin_session = (!self.standalone).then(|| self.tabs[self.active].id);
        let remote = self.cfg.remote.clone();
        // Exact open tab match wins immediately (e.g. reopening `notes:2` or `notes`).
        if let Some(existing) = self
            .files
            .iter_mut()
            .find(|doc| doc.matches_key(&remote, &workspace, &norm))
        {
            let id = existing.id;
            if origin_session.is_some() {
                existing.origin_session = origin_session;
            }
            if let Some(line) = initial_line {
                existing.target_line = Some(line);
                if existing.state == files::FileState::Ready
                    && existing.mode == files::ViewMode::Source
                {
                    existing.jump_to_line(line);
                    existing.target_line = None;
                }
            }
            if peek {
                self.file_peek = Some(PeekTarget::Existing(id));
            } else {
                self.file_peek = None;
                self.switch_file(id);
            }
            return Vec::new();
        }
        let id = self.next_id;
        self.next_id += 1;
        let mut doc = FileDoc::new(
            id,
            remote.clone(),
            workspace.clone(),
            norm.clone(),
            initial_line,
            origin_session,
        );
        if let Some(&saved) = self
            .file_modes
            .get(&(remote, workspace.clone(), norm.clone()))
        {
            doc.mode = saved;
        }
        let epoch = doc.epoch;
        let base_edit_gen = doc.edit_gen;
        if peek {
            self.file_peek = Some(PeekTarget::Owned(Box::new(doc)));
        } else {
            self.file_peek = None;
            self.files.push(doc);
            self.entries.push(TabEntry::File(id));
            self.switch_file(id);
        }
        vec![(
            id,
            Effect::ReadFile(FileReadRequest {
                id,
                epoch,
                base_edit_gen,
                workspace,
                path: norm,
                fallback: norm_fallback,
                fallback_line,
                if_revision: None,
            }),
        )]
    }

    /// Fallback when probing literal `name:line` returned `NotFound`: reuse an
    /// already open `name` tab at `line` when present, otherwise request `name`.
    pub fn file_read_fallback(
        &mut self,
        id: u64,
        epoch: u64,
        workspace: String,
        fallback_path: String,
        fallback_line: Option<usize>,
    ) -> Effects {
        let is_peek = matches!(self.file_peek.as_ref(), Some(PeekTarget::Owned(doc)) if doc.id == id && doc.epoch == epoch);
        let (remote, origin_session, was_editing, base_edit_gen, valid) =
            match self.file_or_peek_mut(id) {
                Some(doc) if doc.epoch == epoch => (
                    doc.remote.clone(),
                    doc.origin_session,
                    doc.editing,
                    doc.edit_gen,
                    true,
                ),
                _ => (None, None, false, 0, false),
            };
        if !valid {
            return Vec::new();
        }
        if let Some(dup_id) = self
            .files
            .iter()
            .find(|other| other.id != id && other.matches_key(&remote, &workspace, &fallback_path))
            .map(|other| other.id)
        {
            if is_peek {
                self.file_peek = Some(PeekTarget::Existing(dup_id));
            } else {
                self.files.retain(|d| d.id != id);
                self.entries.retain(|e| *e != TabEntry::File(id));
                if self.active_file == Some(id) {
                    self.active_file = Some(dup_id);
                }
            }
            if let Some(dup) = self.file_mut(dup_id) {
                if origin_session.is_some() {
                    dup.origin_session = origin_session;
                }
                if let Some(line) = fallback_line {
                    if dup.state == files::FileState::Ready && dup.mode == files::ViewMode::Source {
                        dup.jump_to_line(line);
                        dup.target_line = None;
                    } else {
                        dup.target_line = Some(line);
                    }
                }
                if was_editing && dup.artifact_id.is_none() {
                    if dup.state == files::FileState::Ready {
                        let _ = dup.enter_edit();
                    } else if dup.state == files::FileState::Loading {
                        dup.editing = true;
                    }
                }
            }
            return Vec::new();
        }
        let saved_mode = self
            .file_modes
            .get(&(remote, workspace.clone(), fallback_path.clone()))
            .copied()
            .unwrap_or_else(|| files::default_mode(&fallback_path));
        if let Some(doc) = self.file_or_peek_mut(id) {
            doc.path = fallback_path.clone();
            doc.title = fallback_path
                .rsplit('/')
                .find(|p| !p.is_empty())
                .unwrap_or(&fallback_path)
                .to_owned();
            doc.mode = saved_mode;
            doc.target_line = fallback_line;
        }
        vec![(
            id,
            Effect::ReadFile(FileReadRequest {
                id,
                epoch,
                base_edit_gen,
                workspace,
                path: fallback_path,
                fallback: None,
                fallback_line: None,
                if_revision: None,
            }),
        )]
    }

    /// Open an archived artifact by id in read-only peek mode (never aliased to workspace files).
    pub fn open_artifact_peek(&mut self, reference: &str) -> Effects {
        let Some(session) = self.tabs[self.active].session.clone() else {
            self.hint = Some("没有活动会话".into());
            return Vec::new();
        };
        if let Some(existing) = self
            .files
            .iter()
            .find(|doc| doc.artifact_id.as_deref() == Some(reference))
        {
            self.file_peek = Some(PeekTarget::Existing(existing.id));
            return Vec::new();
        }
        let id = self.next_id;
        self.next_id += 1;
        let workspace = self.active_workspace().to_string_lossy().into_owned();
        let origin_session = (!self.standalone).then(|| self.tabs[self.active].id);
        let doc = FileDoc::new_artifact(
            id,
            self.cfg.remote.clone(),
            workspace,
            reference.to_owned(),
            origin_session,
        );
        let epoch = doc.epoch;
        self.file_peek = Some(PeekTarget::Owned(Box::new(doc)));
        vec![(
            id,
            Effect::ReadArtifact(ArtifactReadRequest {
                id,
                epoch,
                session,
                reference: reference.to_owned(),
            }),
        )]
    }

    fn open_sources_workbench(&mut self, focus_url: Option<&str>) {
        let origin_session = (!self.standalone).then(|| self.tabs[self.active].id);
        let content = self.tabs[self.active].web_search_sources_markdown(focus_url);
        let workspace = self.active_workspace().to_string_lossy().into_owned();
        if let Some(existing) = self
            .files
            .iter_mut()
            .find(|doc| doc.artifact_id.as_deref() == Some("web-sources"))
        {
            let id = existing.id;
            existing.mode = files::ViewMode::Preview;
            existing.scroll = 0;
            existing.apply_artifact_read(
                Some("web-sources.md".into()),
                None,
                content.as_bytes(),
                false,
            );
            self.switch_file(id);
            return;
        }
        let id = self.next_id;
        self.next_id += 1;
        let doc = FileDoc::new_readonly_markdown(
            id,
            self.cfg.remote.clone(),
            workspace,
            "web-sources".into(),
            "web-sources.md".into(),
            &content,
            origin_session,
        );
        self.files.push(doc);
        self.entries.push(TabEntry::File(id));
        self.switch_file(id);
    }

    /// Promote the current peek overlay into a tab without re-reading.
    pub fn promote_file_peek(&mut self) {
        let Some(target) = self.file_peek.take() else {
            return;
        };
        match target {
            PeekTarget::Existing(id) => self.switch_file(id),
            PeekTarget::Owned(doc) => {
                let doc = *doc;
                if doc.artifact_id.is_none()
                    && let Some(dup_id) = self
                        .files
                        .iter()
                        .find(|other| other.matches_key(&doc.remote, &doc.workspace, &doc.path))
                        .map(|other| other.id)
                {
                    if let Some(dup) = self.file_mut(dup_id) {
                        if doc.origin_session.is_some() {
                            dup.origin_session = doc.origin_session;
                        }
                        if let Some(line) = doc.target_line {
                            if dup.state == files::FileState::Ready
                                && dup.mode == files::ViewMode::Source
                            {
                                dup.jump_to_line(line);
                                dup.target_line = None;
                            } else {
                                dup.target_line = Some(line);
                            }
                        }
                    }
                    self.switch_file(dup_id);
                    return;
                }
                let id = doc.id;
                self.files.push(doc);
                self.entries.push(TabEntry::File(id));
                self.switch_file(id);
            }
        }
    }

    /// Close the peek overlay; standalone `--preview` exits if no file tabs remain.
    pub fn close_file_peek(&mut self) {
        if self.file_peek.take().is_some() && self.standalone && self.files.is_empty() {
            self.quit = true;
        }
    }

    /// Open the `/files` fuzzy picker using `workspace_files` and trigger a refresh.
    pub fn open_files_picker(&mut self) -> Effects {
        let rows: Vec<PickerRow> = self.tabs[self.active]
            .workspace_files
            .iter()
            .map(|path| PickerRow {
                id: path.clone(),
                search: path.clone(),
                group: None,
                line: ratatui::text::Line::raw(path.clone()),
            })
            .collect();
        self.tabs[self.active].show_picker(PickerKind::Files, "工作区文件", rows, 0);
        vec![(self.tabs[self.active].id, Effect::RefreshWorkspaceFiles)]
    }

    pub fn finish_file_read(
        &mut self,
        id: u64,
        epoch: u64,
        base_edit_gen: u64,
        result: Result<(String, String, Vec<u8>), String>,
    ) {
        let peek_match = match self.file_peek.as_ref() {
            Some(PeekTarget::Owned(doc)) if doc.id == id => {
                if doc.epoch != epoch {
                    return;
                }
                Some((
                    doc.remote.clone(),
                    doc.workspace.clone(),
                    doc.target_line,
                    doc.origin_session,
                ))
            }
            _ => None,
        };
        if let Some((remote, workspace, target_line, origin_session)) = peek_match {
            match result {
                Ok((canon_path, revision, bytes)) => {
                    if let Some(dup_id) = self
                        .files
                        .iter()
                        .find(|other| other.matches_key(&remote, &workspace, &canon_path))
                        .map(|other| other.id)
                    {
                        if let Some(dup) = self.file_mut(dup_id) {
                            if origin_session.is_some() {
                                dup.origin_session = origin_session;
                            }
                            if let Some(line) = target_line {
                                if dup.state == files::FileState::Ready
                                    && dup.mode == files::ViewMode::Source
                                {
                                    dup.jump_to_line(line);
                                    dup.target_line = None;
                                } else {
                                    dup.target_line = Some(line);
                                }
                            }
                        }
                        self.file_peek = Some(PeekTarget::Existing(dup_id));
                        return;
                    }
                    let hint = match self.file_peek.as_mut() {
                        Some(PeekTarget::Owned(doc)) => {
                            apply_file_read_result(doc, base_edit_gen, canon_path, revision, &bytes)
                        }
                        _ => None,
                    };
                    if let Some(msg) = hint {
                        self.hint = Some(msg.into());
                    }
                }
                Err(message) => {
                    self.finish_file_refresh_error(id, epoch, message);
                }
            }
            return;
        }
        let Some(doc) = self.file_mut(id) else {
            return;
        };
        if doc.epoch != epoch {
            return;
        }
        match result {
            Ok((canon_path, revision, bytes)) => {
                // Canonical symlink dedup runs ONLY on initial open, never on refresh,
                // so replacing a dirty file with a symlink never discards its tab/buffer.
                if doc.state == files::FileState::Loading {
                    let remote = doc.remote.clone();
                    let workspace = doc.workspace.clone();
                    let target_line = doc.target_line;
                    let origin_session = doc.origin_session;
                    if let Some(dup_id) = self
                        .files
                        .iter()
                        .find(|other| {
                            other.id != id && other.matches_key(&remote, &workspace, &canon_path)
                        })
                        .map(|other| other.id)
                    {
                        self.files.retain(|d| d.id != id);
                        self.entries.retain(|e| *e != TabEntry::File(id));
                        if let Some(dup) = self.file_mut(dup_id) {
                            dup.origin_session = origin_session;
                            if let Some(line) = target_line {
                                if dup.state == files::FileState::Ready {
                                    dup.jump_to_line(line);
                                } else {
                                    dup.target_line = Some(line);
                                }
                            }
                        }
                        if self.active_file == Some(id) {
                            self.active_file = Some(dup_id);
                        }
                        return;
                    }
                }
                let hint = self.file_mut(id).and_then(|doc| {
                    apply_file_read_result(doc, base_edit_gen, canon_path, revision, &bytes)
                });
                if let Some(msg) = hint {
                    self.hint = Some(msg.into());
                }
            }
            Err(message) => self.finish_file_refresh_error(id, epoch, message),
        }
    }

    pub fn finish_file_save_ok(
        &mut self,
        id: u64,
        epoch: u64,
        canon_path: String,
        new_rev: String,
    ) -> Effects {
        let Some(doc) = self.file_or_peek_mut(id) else {
            return Vec::new();
        };
        if doc.epoch != epoch {
            return Vec::new();
        }
        let (refresh_after, is_clean) = doc.finish_save_ok(canon_path, new_rev);
        self.hint = Some(if is_clean {
            "已保存".into()
        } else {
            "已保存快照（仍有未保存更改）".into()
        });
        match self.pending_file_action {
            Some(PendingFileAction::Close(fid)) if fid == id => {
                self.pending_file_action = None;
                if is_clean {
                    return self.force_close_file(fid);
                }
                self.hint = Some("保存期间有新改动，仍未关闭".into());
            }
            Some(PendingFileAction::Quit(_)) => {
                if !is_clean {
                    self.pending_file_action = None;
                    self.hint = Some("保存期间有新改动，已取消退出".into());
                } else {
                    let dirty_ids: Vec<u64> = self
                        .files
                        .iter()
                        .filter(|d| d.is_dirty())
                        .map(|d| d.id)
                        .collect();
                    if let Some(&next_dirty) = dirty_ids.first() {
                        self.switch_file(next_dirty);
                        self.pending_file_action = Some(PendingFileAction::Quit(next_dirty));
                        self.hint = Some(format!(
                            "还有 {} 个未保存文件 · s 保存 · d 放弃 · Esc 取消",
                            dirty_ids.len()
                        ));
                    } else {
                        self.pending_file_action = None;
                        self.quit = true;
                        return Vec::new();
                    }
                }
            }
            _ => {}
        }
        if refresh_after {
            self.request_file_refresh(id, true)
        } else {
            Vec::new()
        }
    }

    pub fn finish_file_save_err(
        &mut self,
        id: u64,
        epoch: u64,
        code: Option<String>,
        message: String,
    ) -> Effects {
        let Some(doc) = self.file_or_peek_mut(id) else {
            return Vec::new();
        };
        if doc.epoch != epoch {
            return Vec::new();
        }
        let (is_conflict, save_as_target) = doc.finish_save_err(code.as_deref());
        let conflict_req = (is_conflict && save_as_target.is_none()).then(|| {
            doc.refreshing = true;
            FileReadRequest {
                id,
                epoch: doc.epoch,
                base_edit_gen: doc.edit_gen,
                workspace: doc.workspace.clone(),
                path: doc.path.clone(),
                fallback: None,
                fallback_line: None,
                if_revision: None,
            }
        });
        if matches!(
            self.pending_file_action,
            Some(PendingFileAction::Close(fid) | PendingFileAction::Quit(fid)) if fid == id
        ) {
            self.pending_file_action = None;
        }
        if is_conflict && let Some(target) = save_as_target {
            self.file_prompt = Some(FilePrompt::SaveAs {
                doc_id: id,
                buf: target,
            });
            self.hint = Some("另存目标已存在，请换一个路径".into());
            Vec::new()
        } else if let Some(req) = conflict_req {
            self.hint = Some(format!(
                "保存冲突：{message} · 正在拉取磁盘版本（c 对比 / R 重载 / O 覆盖 / A 另存）"
            ));
            vec![(id, Effect::ReadFile(req))]
        } else {
            self.hint = Some(format!("保存失败：{message}"));
            Vec::new()
        }
    }

    fn save_file(
        &mut self,
        id: u64,
        override_revision: Option<String>,
        save_as_path: Option<String>,
    ) -> Effects {
        let Some(doc) = self.file_or_peek_mut(id) else {
            return Vec::new();
        };
        if doc.table_editing()
            && let Err(err) = doc.commit_table_edit()
        {
            self.pending_file_action = None;
            self.hint = Some(err);
            return Vec::new();
        }
        match doc.begin_save(override_revision, save_as_path) {
            Ok(req) => {
                self.hint = Some("正在保存…".into());
                vec![(id, Effect::WriteFile(req))]
            }
            Err(msg) => {
                self.pending_file_action = None;
                self.hint = Some(msg.into());
                Vec::new()
            }
        }
    }

    fn request_quit(&mut self, id: u64) -> Effects {
        let dirty_ids: Vec<u64> = self
            .files
            .iter()
            .filter(|d| d.is_dirty())
            .map(|d| d.id)
            .collect();
        if let Some(&first_dirty) = dirty_ids.first() {
            self.file_peek = None;
            self.switch_file(first_dirty);
            self.pending_file_action = Some(PendingFileAction::Quit(first_dirty));
            self.hint = Some(if dirty_ids.len() > 1 {
                format!(
                    "有 {} 个未保存文件 · s 保存 · d 放弃 · Esc 取消",
                    dirty_ids.len()
                )
            } else {
                "有未保存文件 · s 保存 · d 放弃 · Esc 取消".into()
            });
            return Vec::new();
        }
        vec![(id, Effect::Quit)]
    }

    pub fn finish_artifact_read(
        &mut self,
        id: u64,
        epoch: u64,
        result: Result<files::ArtifactReadPayload, String>,
    ) {
        let Some(doc) = self.file_or_peek_mut(id) else {
            return;
        };
        if doc.epoch != epoch {
            return;
        }
        match result {
            Ok((name, sha256, bytes, truncated)) => {
                doc.apply_artifact_read(name, sha256, &bytes, truncated);
            }
            Err(message) => doc.apply_error(message),
        }
    }

    fn step(&mut self, forward: bool) {
        let count = self.entries.len();
        if count == 0 {
            return;
        }
        let current = self.active_entry();
        self.switch_entry(if forward {
            (current + 1) % count
        } else {
            (current + count - 1) % count
        });
    }

    fn close_active_file(&mut self) -> Effects {
        let Some(fid) = self.active_file else {
            return Vec::new();
        };
        if self.file(fid).is_some_and(FileDoc::is_dirty) {
            self.pending_file_action = Some(PendingFileAction::Close(fid));
            self.hint = Some("文件有未保存更改 · s 保存 · d 放弃 · Esc 取消".into());
            return Vec::new();
        }
        self.force_close_file(fid)
    }

    fn force_close_file(&mut self, fid: u64) -> Effects {
        if self.active_file == Some(fid) {
            self.active_file = None;
        }
        self.active_terminal = None;
        let origin = self.file(fid).and_then(|doc| doc.origin_session);
        self.files.retain(|doc| doc.id != fid);
        self.entries.retain(|entry| *entry != TabEntry::File(fid));
        if self.split_doc == Some(fid) {
            self.split_doc = None;
        }
        if self.standalone && self.files.is_empty() {
            self.quit = true;
            return Vec::new();
        }
        if let Some(next_file) = self
            .standalone
            .then(|| self.files.last().map(|d| d.id))
            .flatten()
        {
            self.active_file = Some(next_file);
            return Vec::new();
        }
        if let Some(origin_id) = origin
            && let Some(pos) = self.tabs.iter().position(|tab| tab.id == origin_id)
        {
            self.active = pos;
        }
        self.shown();
        Vec::new()
    }

    /// The shown tab goes away; its session carries on in the daemon.
    pub fn close(&mut self) -> Effects {
        self.file_peek = None;
        if self.active_file.is_some() {
            return self.close_active_file();
        }
        if let Some(tid) = self.active_terminal {
            return self.close_terminal(tid);
        }
        self.restore_palette_draft();
        self.tabs[self.active].cancel_queue_edit();
        let closed_id = self.tabs[self.active].id;
        let cancel_btw = self.tabs[self.active].btw.pending.is_some();
        self.leave();
        // What was being typed for the session is kept for when it is
        // opened again from this terminal, with its images and cursor.
        let tab = &self.tabs[self.active];
        if let Some(session) = tab.session.clone()
            && !tab.editor.is_blank()
        {
            self.drafts
                .insert((self.cfg.remote.clone(), session), tab.editor.snapshot());
        }
        self.tabs.remove(self.active);
        let removed_entry = self
            .entries
            .iter()
            .position(|entry| *entry == TabEntry::Session(closed_id));
        if let Some(pos) = removed_entry {
            self.entries.remove(pos);
        }
        if self.tabs.is_empty() {
            let tab = self.make(None, Default::default(), None);
            let new_id = tab.id;
            self.tabs.push(tab);
            let at = removed_entry.unwrap_or(0).min(self.entries.len());
            self.entries.insert(at, TabEntry::Session(new_id));
        }
        self.active = self.active.min(self.tabs.len() - 1);
        self.shown();
        if cancel_btw {
            vec![(closed_id, Effect::CancelBtw)]
        } else {
            Vec::new()
        }
    }

    /// A tab to look at a session of the board with.
    pub fn peek(&mut self, session: String, selection: Selection, events: Vec<Event>) -> Effects {
        let mut tab = self.make(Some(session), selection, None);
        let effects = tab.load(events);
        let id = tab.id;
        self.peeks.push(tab);
        tag(id, effects)
    }

    /// Record a failed board peek so the preview stops showing "读取中…".
    pub fn peek_failed(&mut self, session: String, error: String) {
        tracing::warn!(session_id = %session, error = %error, "tui session peek failed");
        let mut tab = self.make(Some(session), (None, None), None);
        tab.error(format!("预览加载失败 · {error}"));
        self.peeks.push(tab);
    }

    // ---- keys -------------------------------------------------------------

    pub fn key(&mut self, key: KeyEvent) -> Effects {
        if key.kind == KeyEventKind::Release {
            return Vec::new();
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let id = self.tabs[self.active].id;
        if ctrl && key.code == KeyCode::Char('q') {
            return self.request_quit(id);
        }
        if let Some(action) = self.pending_file_action {
            match key.code {
                KeyCode::Char('s' | 'S')
                    if key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT =>
                {
                    let target = match action {
                        PendingFileAction::Close(fid) | PendingFileAction::Quit(fid) => fid,
                    };
                    return self.save_file(target, None, None);
                }
                KeyCode::Char('d' | 'D')
                    if key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT =>
                {
                    match action {
                        PendingFileAction::Close(fid) => {
                            self.pending_file_action = None;
                            return self.force_close_file(fid);
                        }
                        PendingFileAction::Quit(fid) => {
                            if let Some(doc) = self.file_mut(fid) {
                                doc.discard_edits();
                            }
                            let dirty_ids: Vec<u64> = self
                                .files
                                .iter()
                                .filter(|d| d.is_dirty())
                                .map(|d| d.id)
                                .collect();
                            if let Some(&next_dirty) = dirty_ids.first() {
                                self.switch_file(next_dirty);
                                self.pending_file_action =
                                    Some(PendingFileAction::Quit(next_dirty));
                                self.hint = Some(format!(
                                    "还有 {} 个未保存文件 · s 保存 · d 放弃 · Esc 取消",
                                    dirty_ids.len()
                                ));
                                return Vec::new();
                            }
                            self.pending_file_action = None;
                            return vec![(id, Effect::Quit)];
                        }
                    }
                }
                KeyCode::Esc | KeyCode::Char('c' | 'C') => {
                    self.pending_file_action = None;
                    self.hint = Some("已取消".into());
                }
                _ => {}
            }
            return Vec::new();
        }
        if let Some(prompt) = self.file_prompt.take() {
            match key.code {
                KeyCode::Esc => {
                    self.hint = Some("已取消".into());
                }
                KeyCode::Enter if key.modifiers.is_empty() => match prompt {
                    FilePrompt::SaveAs { doc_id, buf } => {
                        let trimmed = buf.trim();
                        if trimmed.is_empty() {
                            self.file_prompt = Some(FilePrompt::SaveAs { doc_id, buf });
                            self.hint = Some("另存路径不能为空".into());
                            return Vec::new();
                        }
                        let norm = files::normalize_rel(
                            trimmed,
                            &self.active_workspace().to_string_lossy(),
                        );
                        return self.save_file(doc_id, None, Some(norm));
                    }
                    FilePrompt::Search { doc_id, buf } => {
                        let count = self
                            .file_or_peek_mut(doc_id)
                            .map_or(0, |doc| doc.run_search(&buf));
                        self.hint = Some(if buf.is_empty() {
                            "已清除搜索".into()
                        } else if count == 0 {
                            format!("未找到：{buf}")
                        } else {
                            format!("找到 {count} 处 · n/N 跳转")
                        });
                    }
                    FilePrompt::ReplaceFind { doc_id, find } => {
                        if find.is_empty() {
                            self.hint = Some("查找文本不能为空".into());
                        } else {
                            self.file_prompt = Some(FilePrompt::ReplaceWith {
                                doc_id,
                                find,
                                with: String::new(),
                            });
                        }
                    }
                    FilePrompt::ReplaceWith { doc_id, find, with } => {
                        let count = self
                            .file_mut(doc_id)
                            .map_or(0, |doc| doc.replace_all(&find, &with));
                        self.hint = Some(if count == 0 {
                            format!("未找到：{find}")
                        } else {
                            format!("已替换 {count} 处（Ctrl+Z/u 可一次撤销）")
                        });
                    }
                    FilePrompt::TableFilter { doc_id, buf } => {
                        let trimmed = buf.trim().to_owned();
                        if let Some(shown) = self
                            .file_mut(doc_id)
                            .and_then(|d| d.table_set_filter(trimmed.clone()))
                        {
                            self.hint = Some(if trimmed.is_empty() {
                                "已清除筛选".into()
                            } else {
                                format!("筛选已应用 · 可见 {shown} 行（不改文件）")
                            });
                        }
                    }
                    FilePrompt::TableExport { doc_id, buf } => {
                        let trimmed = buf.trim();
                        if trimmed.is_empty() {
                            self.file_prompt = Some(FilePrompt::TableExport { doc_id, buf });
                            self.hint = Some("导出路径不能为空".into());
                            return Vec::new();
                        }
                        let norm = files::normalize_rel(
                            trimmed,
                            &self.active_workspace().to_string_lossy(),
                        );
                        if let Some(doc) = self.file(doc_id) {
                            match doc.export_table_subset(norm) {
                                Ok(req) => {
                                    self.hint = Some("正在导出…".into());
                                    return vec![(doc_id, Effect::ExportFile(req))];
                                }
                                Err(err) => self.hint = Some(err),
                            }
                        }
                    }
                    FilePrompt::LogFilter { doc_id, buf } => {
                        let trimmed = buf.trim().to_owned();
                        if let Some(shown) = self
                            .file_mut(doc_id)
                            .map(|d| d.set_log_filter(trimmed.clone()))
                        {
                            self.hint = Some(if trimmed.is_empty() {
                                "已清除日志过滤".into()
                            } else {
                                format!("日志过滤已应用 · 匹配 {shown} 行（不改文件）")
                            });
                        }
                    }
                },
                KeyCode::Backspace => {
                    let next = match prompt {
                        FilePrompt::SaveAs { doc_id, mut buf } => {
                            buf.pop();
                            FilePrompt::SaveAs { doc_id, buf }
                        }
                        FilePrompt::Search { doc_id, mut buf } => {
                            buf.pop();
                            FilePrompt::Search { doc_id, buf }
                        }
                        FilePrompt::ReplaceFind { doc_id, mut find } => {
                            find.pop();
                            FilePrompt::ReplaceFind { doc_id, find }
                        }
                        FilePrompt::ReplaceWith {
                            doc_id,
                            find,
                            mut with,
                        } => {
                            with.pop();
                            FilePrompt::ReplaceWith { doc_id, find, with }
                        }
                        FilePrompt::TableFilter { doc_id, mut buf } => {
                            buf.pop();
                            FilePrompt::TableFilter { doc_id, buf }
                        }
                        FilePrompt::TableExport { doc_id, mut buf } => {
                            buf.pop();
                            FilePrompt::TableExport { doc_id, buf }
                        }
                        FilePrompt::LogFilter { doc_id, mut buf } => {
                            buf.pop();
                            FilePrompt::LogFilter { doc_id, buf }
                        }
                    };
                    self.file_prompt = Some(next);
                }
                KeyCode::Char(ch) if !ctrl && !key.modifiers.contains(KeyModifiers::ALT) => {
                    let next = match prompt {
                        FilePrompt::SaveAs { doc_id, mut buf } => {
                            buf.push(ch);
                            FilePrompt::SaveAs { doc_id, buf }
                        }
                        FilePrompt::Search { doc_id, mut buf } => {
                            buf.push(ch);
                            FilePrompt::Search { doc_id, buf }
                        }
                        FilePrompt::ReplaceFind { doc_id, mut find } => {
                            find.push(ch);
                            FilePrompt::ReplaceFind { doc_id, find }
                        }
                        FilePrompt::ReplaceWith {
                            doc_id,
                            find,
                            mut with,
                        } => {
                            with.push(ch);
                            FilePrompt::ReplaceWith { doc_id, find, with }
                        }
                        FilePrompt::TableFilter { doc_id, mut buf } => {
                            buf.push(ch);
                            FilePrompt::TableFilter { doc_id, buf }
                        }
                        FilePrompt::TableExport { doc_id, mut buf } => {
                            buf.push(ch);
                            FilePrompt::TableExport { doc_id, buf }
                        }
                        FilePrompt::LogFilter { doc_id, mut buf } => {
                            buf.push(ch);
                            FilePrompt::LogFilter { doc_id, buf }
                        }
                    };
                    self.file_prompt = Some(next);
                }
                _ => {
                    self.file_prompt = Some(prompt);
                }
            }
            return Vec::new();
        }
        if key.kind == KeyEventKind::Press
            && let Some(Popup::Picker(p)) = self.popups.last()
            && p.kind == PickerKind::Sources
        {
            let picked = p.current().map(|r| r.id.clone());
            if key.code == KeyCode::Enter && key.modifiers.is_empty() {
                self.popups.pop();
                if let Some(url) = picked {
                    self.open_sources_workbench(Some(&url));
                }
                return Vec::new();
            }
            if key.code == KeyCode::Char('y') && key.modifiers == KeyModifiers::CONTROL {
                if let Some(url) = picked {
                    self.hint = Some("已复制来源 URL".into());
                    return vec![(id, Effect::Copy(url))];
                }
                return Vec::new();
            }
            if key.code == KeyCode::Char('e') && key.modifiers == KeyModifiers::CONTROL {
                self.popups.pop();
                if let Some(url) = picked {
                    let tab = &mut self.tabs[self.active];
                    let title = tab
                        .web_search_sources(None)
                        .into_iter()
                        .find(|e| e.url == url)
                        .map(|e| e.title.replace(['[', ']'], ""))
                        .unwrap_or_else(|| url.clone());
                    let cite = format!("[{title}]({url})");
                    tab.editor.insert(&cite);
                    self.hint = Some("已插入引用".into());
                }
                return Vec::new();
            }
        }
        if key.code == KeyCode::Enter
            && let Some(Popup::Picker(p)) = self.popups.last()
            && matches!(
                p.kind,
                PickerKind::FileOutline
                    | PickerKind::FileLinks
                    | PickerKind::FileCheckboxes
                    | PickerKind::TableActions
                    | PickerKind::FileHandoff
            )
            && key.modifiers.is_empty()
            && key.kind == KeyEventKind::Press
        {
            let kind = p.kind.clone();
            let picked = p.current().map(|r| r.id.clone());
            self.popups.pop();
            if let Some(id) = picked {
                match kind {
                    PickerKind::FileOutline => self.handle_file_outline_pick(&id),
                    PickerKind::FileLinks => return self.handle_file_link_pick(&id),
                    PickerKind::FileCheckboxes => self.handle_file_checkbox_pick(&id),
                    PickerKind::TableActions => self.handle_table_action_pick(&id),
                    PickerKind::FileHandoff => return self.handle_file_handoff_pick(&id),
                    _ => {}
                }
            }
            return Vec::new();
        }
        if self.file_peek.is_some()
            && self.popups.is_empty()
            && self.tabs[self.active].popups.is_empty()
        {
            match key.code {
                KeyCode::Esc | KeyCode::Char('q') if key.modifiers.is_empty() => {
                    self.close_file_peek();
                }
                KeyCode::Enter if key.modifiers.is_empty() => {
                    self.promote_file_peek();
                }
                KeyCode::Char('p') | KeyCode::Tab if key.modifiers.is_empty() => {
                    self.toggle_active_file_mode();
                }
                KeyCode::Char('o') if key.modifiers.is_empty() => {
                    self.open_file_outline();
                }
                KeyCode::Char('l') if key.modifiers.is_empty() => {
                    self.open_file_links();
                }
                KeyCode::Char('x') if key.modifiers.is_empty() => {
                    self.open_file_checkboxes();
                }
                KeyCode::Char('/') if key.modifiers.is_empty() => {
                    if let Some(doc) = self.peek_doc() {
                        self.file_prompt = Some(FilePrompt::Search {
                            doc_id: doc.id,
                            buf: doc.search_query.clone(),
                        });
                    }
                }
                KeyCode::Char('n') if key.modifiers.is_empty() => {
                    if let Some(doc) = self.peek_doc_mut() {
                        doc.step_search(true);
                    }
                }
                KeyCode::Char('N') => {
                    if let Some(doc) = self.peek_doc_mut() {
                        doc.step_search(false);
                    }
                }
                KeyCode::Backspace | KeyCode::Char('b') if key.modifiers.is_empty() => {
                    if let Some(doc) = self.peek_doc_mut() {
                        doc.pop_jump();
                    }
                }
                KeyCode::Char('e') if key.modifiers.is_empty() => {
                    self.promote_file_peek();
                    if let Some(fid) = self.active_file
                        && let Some(doc) = self.file_mut(fid)
                        && let Err(msg) = doc.enter_edit()
                    {
                        self.hint = Some(msg.into());
                    }
                }
                KeyCode::Char('r') if key.modifiers.is_empty() => {
                    if let Some(id) = self.peek_doc().map(|d| d.id) {
                        return self.request_file_refresh(id, true);
                    }
                }
                KeyCode::Char('@') if key.modifiers.is_empty() && !self.standalone => {
                    if let Some(doc) = self.peek_doc() {
                        let cite = files::cite_text(doc);
                        let editor = &mut self.tabs[self.active].editor;
                        let current = editor.text();
                        let next = if current.is_empty() || current.ends_with(char::is_whitespace) {
                            format!("{current}{cite} ")
                        } else {
                            format!("{current} {cite} ")
                        };
                        editor.set(&next);
                        self.hint = Some(format!("已插入引用 {cite}"));
                    }
                    self.file_peek = None;
                }
                _ => {
                    if let Some(doc) = self.peek_doc_mut() {
                        doc.key(key);
                    }
                }
            }
            return Vec::new();
        }
        if key.modifiers.is_empty()
            && matches!(key.code, KeyCode::Char('o' | 'p'))
            && let Some(Popup::Pager(pager)) = self.popups.last()
            && let PagerSource::Diff(browser) = &pager.source
            && let Some(path) = browser.selected_file().map(str::to_owned)
        {
            return self.open_file_peek(&path);
        }
        if self.pictures.preview.is_some() {
            let pics = &mut self.pictures;
            pics.feedback = None;
            match key.code {
                KeyCode::Char(ch @ ('c' | 's')) if key.modifiers.is_empty() => {
                    pics.feedback = Some(
                        pics.export(ch == 'c', std::path::Path::new("."))
                            .unwrap_or_else(|err| err.to_string()),
                    );
                }
                KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => pics.preview = None,
                KeyCode::Char('+' | '=') => pics.zoom = (pics.zoom + 1).min(8),
                KeyCode::Char('-') => pics.zoom = pics.zoom.saturating_sub(1).max(1),
                KeyCode::Left => pics.offset.0 = pics.offset.0.saturating_sub(8),
                KeyCode::Right => pics.offset.0 = pics.offset.0.saturating_add(8),
                KeyCode::Up => pics.offset.1 = pics.offset.1.saturating_sub(4),
                KeyCode::Down => pics.offset.1 = pics.offset.1.saturating_add(4),
                _ => {}
            }
            return Vec::new();
        }
        if key.modifiers.is_empty()
            && let Some(Popup::Pager(pager)) = self.popups.last_mut()
            && let PagerSource::Diagrams {
                items,
                index,
                source,
            } = &mut pager.source
        {
            match key.code {
                KeyCode::Tab => *source = !*source,
                KeyCode::Char('[') => *index = index.saturating_sub(1),
                KeyCode::Char(']') => *index = (*index + 1).min(items.len() - 1),
                KeyCode::Char('c') => {
                    let text = items[*index].source.clone();
                    self.hint = Some("已复制源码".into());
                    return vec![(id, Effect::Copy(text))];
                }
                KeyCode::Char('s') => {
                    self.hint = Some(
                        items[*index]
                            .save(std::path::Path::new("."))
                            .unwrap_or_else(|e| e.to_string()),
                    );
                    return Vec::new();
                }
                KeyCode::Char(ch @ ('p' | 'v')) => {
                    let kind = items[*index].kind.clone();
                    let source = items[*index].source.clone();
                    let action = if ch == 'p' {
                        DiagramAction::SavePng
                    } else {
                        DiagramAction::SaveSvg
                    };
                    self.hint = Some(if ch == 'p' {
                        "正在生成 PNG…".into()
                    } else {
                        "正在生成 SVG…".into()
                    });
                    return vec![(
                        id,
                        Effect::DiagramRender(DiagramJob {
                            tab: id,
                            kind,
                            source,
                            dark: !theme::is_light(),
                            fg: (0, 0, 0),
                            dpi: 0,
                            action,
                            dir: std::path::PathBuf::from("."),
                        }),
                    )];
                }
                KeyCode::Char('i') | KeyCode::Enter => {
                    let kind = items[*index].kind.clone();
                    let source = items[*index].source.clone();
                    if self.pictures.is_off() {
                        self.hint =
                            Some("当前已关闭图片显示，可用 p 保存 PNG 或 v 保存 SVG".into());
                        return Vec::new();
                    }
                    let dark = !theme::is_light();
                    let key = vector_diagram::render_key(&kind, &source, dark);
                    if self.pictures.open_cached(&key) {
                        self.hint = None;
                        return Vec::new();
                    }
                    self.hint = Some("正在渲染高清图表…".into());
                    return vec![(
                        id,
                        Effect::DiagramRender(DiagramJob {
                            tab: id,
                            kind,
                            source,
                            dark,
                            fg: (0, 0, 0),
                            dpi: 0,
                            action: DiagramAction::Preview,
                            dir: std::path::PathBuf::from("."),
                        }),
                    )];
                }
                _ => {
                    let effects = self.tabs[self.active].key(key, &mut self.link);
                    return self.absorb(id, effects);
                }
            }
            pager.left = 0;
            pager.scroll = 0;
            self.hint = None;
            return Vec::new();
        }
        if key.code == KeyCode::Enter
            && key.modifiers.is_empty()
            && !self.leader
            && self.active_file.is_none()
            && self.active_terminal.is_none()
            && self.tabs[self.active].popups.is_empty()
            && self.popups.is_empty()
            && self.board.is_none()
            && self.cfg.fullscreen
            && self.editor.text().is_empty()
            && self.editor.attached().is_empty()
            && let Some((_, image)) = self.pictures.regions.last().cloned()
        {
            self.pictures.open(image);
            return Vec::new();
        }
        if ctrl
            && key.code == KeyCode::Char('d')
            && self.board.is_none()
            && self.active_file.is_none()
            && self.active_terminal.is_none()
            && self.popups.is_empty()
            && self.tabs[self.active].popups.is_empty()
            && self.tabs[self.active].editor.text().is_empty()
        {
            return self.request_quit(id);
        }
        if key.code == KeyCode::Enter
            && let Some(Popup::Picker(p)) = self.popups.last()
            && p.kind == PickerKind::Files
            && key.modifiers.is_empty()
            && key.kind == KeyEventKind::Press
        {
            if let Some(path) = p.current().map(|r| r.id.clone()) {
                self.popups.pop();
                return self.open_file_peek(&path);
            }
            return Vec::new();
        }
        if key.code == KeyCode::Enter
            && let Some(Popup::Picker(p)) = self.popups.last()
            && p.kind == PickerKind::Palette
        {
            if !key.modifiers.is_empty() || key.kind != KeyEventKind::Press {
                return Vec::new();
            }
            let Some(name) = p.current().map(|r| r.id.clone()) else {
                return Vec::new();
            };
            let Ok(action) = self.palette_action(&name) else {
                return Vec::new();
            };
            self.popups.pop();
            self.hint = None;
            match action {
                PaletteAction::Leader(ch) => {
                    return self.leader_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
                }
                PaletteAction::Ctrl(ch) => {
                    if matches!(ch, 't' | 'o')
                        && (self.active_file.is_some() || self.active_terminal.is_some())
                    {
                        self.active_file = None;
                        self.active_terminal = None;
                        self.shown();
                    }
                    return self.key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL));
                }
                _ => {}
            }
            if matches!(action, PaletteAction::Draft | PaletteAction::Run)
                && name != "/close"
                && (self.active_file.is_some() || self.active_terminal.is_some())
            {
                self.active_file = None;
                self.active_terminal = None;
                self.shown();
            }
            let effects = self.tabs[self.active].palette_command(&name, action, &mut self.link);
            return self.absorb(id, effects);
        }
        // The key after Ctrl+X. A popup that came up meanwhile gets the key.
        if std::mem::take(&mut self.leader) && self.popups.is_empty() {
            return self.leader_key(key);
        }
        if ctrl
            && key.code == KeyCode::Char('o')
            && !(self.active_terminal.is_some() && self.popups.is_empty())
            && !matches!(
                self.tabs[self.active].popups.last(),
                Some(Popup::Picker(p)) if matches!(p.kind, PickerKind::Search(_))
            )
        {
            self.detail = self.detail.next();
            let compact = self.compact_inline();
            self.hint = Some(if compact {
                format!("详情：{}（仅影响后续输出）", self.detail.name())
            } else {
                format!("详情：{}", self.detail.name())
            });
            // A new global level replaces the open records of this tab; the
            // revision change re-anchors the view.
            let tab = &mut self.tabs[self.active];
            if !tab.exec_open.is_empty() || !tab.cell_open.is_empty() {
                tab.exec_open.clear();
                tab.cell_open.clear();
                tab.exec_open_rev += 1;
            }
            if !compact {
                self.reflow = true;
            }
            return Vec::new();
        }
        if self.body.is_some() && self.popups.is_empty() && self.tabs[self.active].popups.is_empty()
        {
            if key.modifiers.is_empty() {
                match key.code {
                    KeyCode::Esc => {
                        self.body = None;
                        return Vec::new();
                    }
                    KeyCode::Up | KeyCode::Down => {
                        self.step_body(key.code == KeyCode::Down);
                        return Vec::new();
                    }
                    KeyCode::Enter => {
                        self.toggle_body();
                        return Vec::new();
                    }
                    _ => {}
                }
            }
            // Any other action (typing, Ctrl+V, shortcuts) leaves body selection automatically.
            self.body = None;
        }
        if self.board.is_some() {
            return self.board_key(key);
        }
        if ctrl && key.code == KeyCode::Char('x') && self.popups.is_empty() {
            self.leader = true;
            return Vec::new();
        }
        if ctrl && matches!(key.code, KeyCode::Tab | KeyCode::BackTab) {
            self.step(key.code == KeyCode::Tab);
            return Vec::new();
        }
        // `?` in an empty input is the help key that survives SSH: F1 is an
        // escape sequence a slow link can split, and some terminals take it.
        let question = key.code == KeyCode::Char('?')
            && !ctrl
            && !key.modifiers.contains(KeyModifiers::ALT)
            && self.active_file.is_none()
            && self.active_terminal.is_none()
            && self.popups.is_empty()
            && self.editor.text().is_empty();
        if (key.code == KeyCode::F(1)
            && !(self.active_terminal.is_some() && self.popups.is_empty()))
            || question
        {
            self.help();
            return Vec::new();
        }
        if self.cfg.fullscreen
            && self.popups.is_empty()
            && self.active_file.is_none()
            && self.active_terminal.is_none()
        {
            let page = usize::from(self.layout.timeline.height.saturating_sub(1).max(1));
            match key.code {
                KeyCode::PageUp | KeyCode::PageDown
                    if key.modifiers.contains(KeyModifiers::ALT) =>
                {
                    let top = self.timeline.scroll.min(self.timeline.max);
                    let forward = key.code == KeyCode::PageDown;
                    let mut replies =
                        self.rendered
                            .starts
                            .iter()
                            .zip(&self.cells)
                            .filter_map(|(&row, cell)| {
                                matches!(cell, super::cell::Cell::Assistant { head: true, .. })
                                    .then_some(row)
                            });
                    let row = if forward {
                        replies.find(|&r| r > top)
                    } else {
                        replies.rfind(|&r| r < top)
                    };
                    if let Some(row) = row {
                        self.timeline.scroll = row;
                    }
                    return Vec::new();
                }
                KeyCode::PageUp => return self.scroll(-1, |timeline| timeline.up(page)),
                KeyCode::PageDown => return self.scroll(1, |timeline| timeline.down(page)),
                KeyCode::Home if ctrl => return self.scroll(-1, |timeline| timeline.scroll = 0),
                KeyCode::End if ctrl => {
                    return self.scroll(1, |timeline| timeline.scroll = usize::MAX);
                }
                _ => {}
            }
        }
        // Tab-switching Alt shortcuts stay global; other Alt keys (e.g.
        // Alt+Enter/b/f/d/e/Up/Down) pass through to the active tab.
        if key.modifiers.contains(KeyModifiers::ALT) {
            match key.code {
                KeyCode::Char(digit @ '1'..='9') => {
                    self.switch_entry(digit as usize - '1' as usize);
                    return Vec::new();
                }
                KeyCode::Left => {
                    self.step(false);
                    return Vec::new();
                }
                KeyCode::Right => {
                    self.step(true);
                    return Vec::new();
                }
                KeyCode::Char('w' | 'W') => return self.close(),
                _ => {}
            }
        }
        if let Some(tid) = self.active_terminal
            && self.popups.is_empty()
            && self.tabs[self.active].popups.is_empty()
        {
            return self.terminal_key(tid, key);
        }
        if let Some(fid) = self.active_file
            && self.popups.is_empty()
            && self.tabs[self.active].popups.is_empty()
        {
            let (conflict_diff_open, editing, has_conflict) = self
                .file(fid)
                .map(|doc| (doc.conflict_diff_open, doc.editing, doc.conflict.is_some()))
                .unwrap_or((false, false, false));
            if conflict_diff_open {
                match key.code {
                    KeyCode::Esc => {
                        if let Some(doc) = self.file_mut(fid) {
                            doc.conflict_diff_open = false;
                            doc.scroll = 0;
                        }
                    }
                    KeyCode::Char('R') => {
                        if let Some(doc) = self.file_mut(fid)
                            && doc.reload_conflict()
                        {
                            self.hint = Some("已重载磁盘版本".into());
                        }
                    }
                    KeyCode::Char('O') => {
                        let rev = self.file(fid).and_then(|d| d.conflict_viewed_rev.clone());
                        if rev.is_some() {
                            return self.save_file(fid, rev, None);
                        }
                        self.hint = Some("请先按 c 查看冲突对比后再覆盖".into());
                    }
                    KeyCode::Char('A') => {
                        self.file_prompt = Some(FilePrompt::SaveAs {
                            doc_id: fid,
                            buf: String::new(),
                        });
                        self.hint = None;
                    }
                    _ => {
                        if let Some(doc) = self.file_mut(fid) {
                            doc.key(key);
                        }
                    }
                }
                return Vec::new();
            }
            if editing {
                if ctrl && key.code == KeyCode::Char('s') {
                    return self.save_file(fid, None, None);
                }
                if key.modifiers.contains(KeyModifiers::ALT) && key.code == KeyCode::Char('r') {
                    let find = self
                        .file(fid)
                        .map(|d| d.search_query.clone())
                        .unwrap_or_default();
                    self.file_prompt = Some(FilePrompt::ReplaceFind { doc_id: fid, find });
                    return Vec::new();
                }
                if key.code == KeyCode::Esc && key.modifiers.is_empty() {
                    if let Some(doc) = self.file_mut(fid) {
                        doc.exit_edit();
                    }
                    return Vec::new();
                }
                if let Some(doc) = self.file_mut(fid)
                    && doc.edit_key(key)
                {
                    self.hint = None;
                }
                return Vec::new();
            }
            if self
                .file(fid)
                .is_some_and(|d| d.mode == files::ViewMode::Table)
            {
                let cell_editing = self.file(fid).is_some_and(files::FileDoc::table_editing);
                if cell_editing {
                    if ctrl && key.code == KeyCode::Char('s') {
                        return self.save_file(fid, None, None);
                    }
                    if let Some(doc) = self.file_mut(fid) {
                        match doc.table_key(key) {
                            Ok(true) => {
                                self.hint =
                                    Some("已更新单元格（保存时按 CSV 规则规范化引号）".into());
                            }
                            Ok(false) => {}
                            Err(err) => self.hint = Some(err),
                        }
                    }
                    return Vec::new();
                }
                if ctrl && key.code == KeyCode::Char('s') {
                    return self.save_file(fid, None, None);
                }
                if ctrl && matches!(key.code, KeyCode::Char('z' | '_' | '7')) {
                    if let Some(doc) = self.file_mut(fid)
                        && doc.undo_edit()
                    {
                        self.hint = Some("已撤销".into());
                    }
                    return Vec::new();
                }
                if ctrl && key.code == KeyCode::Char('y') {
                    if let Some(doc) = self.file_mut(fid)
                        && doc.redo_edit()
                    {
                        self.hint = Some("已重做".into());
                    }
                    return Vec::new();
                }
                if key.modifiers.is_empty() && key.code == KeyCode::Char('p') {
                    self.toggle_active_file_mode();
                    return Vec::new();
                }
                if key.modifiers.is_empty() && key.code == KeyCode::Char('m') {
                    self.open_table_actions();
                    return Vec::new();
                }
                if key.modifiers.is_empty() && key.code == KeyCode::Char('@') {
                    self.open_file_handoff();
                    return Vec::new();
                }
                if key.modifiers.is_empty() && key.code == KeyCode::Char('f') {
                    let buf = self
                        .file(fid)
                        .and_then(|d| d.table.as_ref())
                        .map(|t| t.filter_query.clone())
                        .unwrap_or_default();
                    self.file_prompt = Some(FilePrompt::TableFilter { doc_id: fid, buf });
                    return Vec::new();
                }
                if key.modifiers.is_empty() && key.code == KeyCode::Char('o') {
                    if let Some(doc) = self.file_mut(fid)
                        && let Some(spec) = doc.table_cycle_sort()
                    {
                        self.hint = Some(match spec {
                            Some((col, true)) => {
                                format!(
                                    "已按 {} 列升序排列（临时视图，不改文件）",
                                    super::table::col_label(col)
                                )
                            }
                            Some((col, false)) => {
                                format!(
                                    "已按 {} 列降序排列（临时视图，不改文件）",
                                    super::table::col_label(col)
                                )
                            }
                            None => "已恢复原文件行顺序".into(),
                        });
                    }
                    return Vec::new();
                }
                if key.modifiers.is_empty() && key.code == KeyCode::Char('t') {
                    self.hint = self.file(fid).and_then(files::FileDoc::table_stats_summary);
                    return Vec::new();
                }
                if key.code == KeyCode::Char('E')
                    && (key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT)
                {
                    self.file_prompt = Some(FilePrompt::TableExport {
                        doc_id: fid,
                        buf: String::new(),
                    });
                    self.hint = None;
                    return Vec::new();
                }
                if key.code == KeyCode::Char('P')
                    && (key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT)
                {
                    let kind = self.file(fid).and_then(|d| d.table.as_ref()).map_or(
                        super::table::ChartKind::Line,
                        |t| {
                            if t.max_cols < 2 {
                                super::table::ChartKind::Histogram
                            } else {
                                super::table::ChartKind::Line
                            }
                        },
                    );
                    self.open_table_chart(fid, kind);
                    return Vec::new();
                }
                if key.modifiers.is_empty() && key.code == KeyCode::Char('/') {
                    let buf = self
                        .file(fid)
                        .map(|d| d.search_query.clone())
                        .unwrap_or_default();
                    self.file_prompt = Some(FilePrompt::Search { doc_id: fid, buf });
                    return Vec::new();
                }
                if key.modifiers.is_empty() && key.code == KeyCode::Char('n') {
                    if let Some(doc) = self.file_mut(fid) {
                        let _ = doc.step_search(true);
                    }
                    return Vec::new();
                }
                if key.code == KeyCode::Char('N')
                    && (key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT)
                {
                    if let Some(doc) = self.file_mut(fid) {
                        let _ = doc.step_search(false);
                    }
                    return Vec::new();
                }
                if key.code == KeyCode::Char('S')
                    && (key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT)
                {
                    if self.file(fid).is_some_and(|d| d.artifact_id.is_some()) {
                        self.hint = Some("归档产物为只读，不能编辑".into());
                        return Vec::new();
                    }
                    let find = self
                        .file(fid)
                        .map(|d| d.search_query.clone())
                        .unwrap_or_default();
                    self.file_prompt = Some(FilePrompt::ReplaceFind { doc_id: fid, find });
                    return Vec::new();
                }
                if key.modifiers.is_empty() && key.code == KeyCode::Char('c') && !has_conflict {
                    if let Some(doc) = self.file(fid) {
                        match doc.table_copy_tsv() {
                            Ok(tsv) => {
                                self.hint = Some("已复制选区为 TSV".into());
                                return vec![(fid, Effect::Copy(tsv))];
                            }
                            Err(err) => self.hint = Some(err),
                        }
                    }
                    return Vec::new();
                }
                if key.code == KeyCode::Esc && key.modifiers.is_empty() {
                    self.return_from_file();
                    return Vec::new();
                }
                if key.modifiers.is_empty() && key.code == KeyCode::Char('u') {
                    if let Some(doc) = self.file_mut(fid)
                        && doc.undo_edit()
                    {
                        self.hint = Some("已撤销".into());
                    }
                    return Vec::new();
                }
                if key.modifiers.is_empty() && key.code == KeyCode::Char('r') {
                    return self.request_file_refresh(fid, true);
                }
                if key.code == KeyCode::Char('A')
                    && (key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT)
                {
                    if self.file(fid).is_some_and(|d| d.artifact_id.is_some()) {
                        self.hint = Some("归档产物为只读，不能写回".into());
                        return Vec::new();
                    }
                    self.file_prompt = Some(FilePrompt::SaveAs {
                        doc_id: fid,
                        buf: String::new(),
                    });
                    self.hint = None;
                    return Vec::new();
                }
                if has_conflict {
                    match key.code {
                        KeyCode::Char('c') if key.modifiers.is_empty() => {
                            if let Some(doc) = self.file_mut(fid) {
                                doc.open_conflict_diff();
                            }
                            return Vec::new();
                        }
                        KeyCode::Char('R') => {
                            if let Some(doc) = self.file_mut(fid)
                                && doc.reload_conflict()
                            {
                                self.hint = Some("已重载磁盘版本".into());
                            }
                            return Vec::new();
                        }
                        KeyCode::Char('O') => {
                            let rev = self.file(fid).and_then(|d| d.conflict_viewed_rev.clone());
                            if rev.is_some() {
                                return self.save_file(fid, rev, None);
                            }
                            self.hint = Some("请先按 c 查看冲突对比后再覆盖".into());
                            return Vec::new();
                        }
                        _ => {}
                    }
                }
                if let Some(doc) = self.file_mut(fid) {
                    match doc.table_key(key) {
                        Ok(true) => {
                            self.hint = Some("已更新单元格（保存时按 CSV 规则规范化引号）".into());
                        }
                        Ok(false) => {}
                        Err(err) => self.hint = Some(err),
                    }
                }
                return Vec::new();
            }
            if ctrl && key.code == KeyCode::Char('s') {
                return self.save_file(fid, None, None);
            }
            if key.code == KeyCode::Esc && key.modifiers.is_empty() {
                self.return_from_file();
                return Vec::new();
            }
            if key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT {
                match key.code {
                    KeyCode::Char('e') if key.modifiers.is_empty() => {
                        if let Some(doc) = self.file_mut(fid)
                            && let Err(msg) = doc.enter_edit()
                        {
                            self.hint = Some(msg.into());
                        }
                        return Vec::new();
                    }
                    KeyCode::Char('A') => {
                        if self.file(fid).is_some_and(|d| d.artifact_id.is_none()) {
                            self.file_prompt = Some(FilePrompt::SaveAs {
                                doc_id: fid,
                                buf: String::new(),
                            });
                            self.hint = None;
                        } else {
                            self.hint = Some("归档产物为只读，不能另存".into());
                        }
                        return Vec::new();
                    }
                    KeyCode::Char('/') if key.modifiers.is_empty() => {
                        let buf = self
                            .file(fid)
                            .map(|d| d.search_query.clone())
                            .unwrap_or_default();
                        self.file_prompt = Some(FilePrompt::Search { doc_id: fid, buf });
                        return Vec::new();
                    }
                    KeyCode::Char('n') if key.modifiers.is_empty() => {
                        if let Some(doc) = self.file_mut(fid)
                            && doc.step_search(true)
                        {
                            self.hint = Some(format!(
                                "匹配 {}/{}",
                                doc.search_current + 1,
                                doc.search_matches.len()
                            ));
                        }
                        return Vec::new();
                    }
                    KeyCode::Char('N') => {
                        if let Some(doc) = self.file_mut(fid)
                            && doc.step_search(false)
                        {
                            self.hint = Some(format!(
                                "匹配 {}/{}",
                                doc.search_current + 1,
                                doc.search_matches.len()
                            ));
                        }
                        return Vec::new();
                    }
                    KeyCode::Char('S') => {
                        if self.file(fid).is_some_and(|d| d.artifact_id.is_none()) {
                            let find = self
                                .file(fid)
                                .map(|d| d.search_query.clone())
                                .unwrap_or_default();
                            self.file_prompt = Some(FilePrompt::ReplaceFind { doc_id: fid, find });
                        } else {
                            self.hint = Some("归档产物为只读，不能替换".into());
                        }
                        return Vec::new();
                    }
                    KeyCode::Char('x') if key.modifiers.is_empty() => {
                        self.open_file_checkboxes();
                        return Vec::new();
                    }
                    KeyCode::Char('u') if key.modifiers.is_empty() => {
                        if let Some(doc) = self.file_mut(fid)
                            && doc.undo_edit()
                        {
                            self.hint = Some("已撤销".into());
                        }
                        return Vec::new();
                    }
                    KeyCode::Char('c') if has_conflict && key.modifiers.is_empty() => {
                        if let Some(doc) = self.file_mut(fid) {
                            doc.open_conflict_diff();
                        }
                        return Vec::new();
                    }
                    KeyCode::Char('c')
                        if key.modifiers.is_empty()
                            && self.file(fid).is_some_and(|d| files::is_image(&d.path)) =>
                    {
                        if let Some(doc) = self.file(fid) {
                            let cite = files::cite_text(doc);
                            self.hint = Some(format!("已复制图片引用：{cite}"));
                            return vec![(fid, Effect::Copy(cite))];
                        }
                        return Vec::new();
                    }
                    KeyCode::Char('+' | '=')
                        if self.file(fid).is_some_and(|d| files::is_image(&d.path)) =>
                    {
                        if let Some(doc) = self.file_mut(fid) {
                            let z = doc.zoom_image(Some(1.25));
                            self.hint = Some(format!("缩放 {:.0}%", z * 100.0));
                        }
                        return Vec::new();
                    }
                    KeyCode::Char('-')
                        if self.file(fid).is_some_and(|d| files::is_image(&d.path)) =>
                    {
                        if let Some(doc) = self.file_mut(fid) {
                            let z = doc.zoom_image(Some(0.8));
                            self.hint = Some(format!("缩放 {:.0}%", z * 100.0));
                        }
                        return Vec::new();
                    }
                    KeyCode::Char('0')
                        if key.modifiers.is_empty()
                            && self.file(fid).is_some_and(|d| files::is_image(&d.path)) =>
                    {
                        if let Some(doc) = self.file_mut(fid) {
                            let z = doc.zoom_image(None);
                            self.hint = Some(format!("缩放 {:.0}%", z * 100.0));
                        }
                        return Vec::new();
                    }
                    KeyCode::Char('F')
                        if self.file(fid).is_some_and(|d| files::is_log(&d.path)) =>
                    {
                        let buf = self
                            .file(fid)
                            .map(|d| d.log_filter.clone())
                            .unwrap_or_default();
                        self.file_prompt = Some(FilePrompt::LogFilter { doc_id: fid, buf });
                        return Vec::new();
                    }
                    KeyCode::Char('R') if has_conflict => {
                        if let Some(doc) = self.file_mut(fid)
                            && doc.reload_conflict()
                        {
                            self.hint = Some("已重载磁盘版本".into());
                        }
                        return Vec::new();
                    }
                    KeyCode::Char('O') if has_conflict => {
                        let rev = self.file(fid).and_then(|d| d.conflict_viewed_rev.clone());
                        if rev.is_some() {
                            return self.save_file(fid, rev, None);
                        }
                        self.hint = Some("请先按 c 查看冲突对比后再覆盖".into());
                        return Vec::new();
                    }
                    KeyCode::Char('p') | KeyCode::Tab if key.modifiers.is_empty() => {
                        self.toggle_active_file_mode();
                        return Vec::new();
                    }
                    KeyCode::Char('o') if key.modifiers.is_empty() => {
                        self.open_file_outline();
                        return Vec::new();
                    }
                    KeyCode::Char('@') if key.modifiers.is_empty() => {
                        self.open_file_handoff();
                        return Vec::new();
                    }
                    KeyCode::Char('l') if key.modifiers.is_empty() => {
                        self.open_file_links();
                        return Vec::new();
                    }
                    KeyCode::Char('b') | KeyCode::Backspace if key.modifiers.is_empty() => {
                        if let Some(doc) = self.file_mut(fid) {
                            doc.pop_jump();
                        }
                        return Vec::new();
                    }
                    KeyCode::Char('r') if key.modifiers.is_empty() => {
                        return self.request_file_refresh(fid, true);
                    }
                    KeyCode::Char('v') if key.modifiers.is_empty() => {
                        if self.standalone {
                            self.hint = Some("独立文件视图不支持并排".into());
                        } else if self.layout.screen_width < super::view::SPLIT_MIN_WIDTH {
                            self.split_doc = None;
                            self.hint = Some(format!(
                                "终端不足 {} 列，无法双栏并排（每侧需 60 列）",
                                super::view::SPLIT_MIN_WIDTH
                            ));
                        } else if self.split_doc == Some(fid) {
                            self.split_doc = None;
                            self.hint = Some("已关闭并排".into());
                        } else {
                            self.split_doc = Some(fid);
                            self.hint = Some("已开启并排（点击左侧聊天继续输入）".into());
                        }
                        return Vec::new();
                    }
                    _ => {}
                }
            }
            if let Some(doc) = self.file_mut(fid) {
                doc.key(key);
            }
            return Vec::new();
        }
        self.fill_search_project();
        let effects = self.tabs[self.active].key(key, &mut self.link);
        self.fill_search_project();
        if !self.cfg.fullscreen && self.jump_cell.is_some() {
            self.popups.push(Popup::Pager(Pager::new(
                "完整记录",
                PagerSource::Transcript,
            )));
        }
        self.absorb(id, effects)
    }

    pub fn palette_action(&self, name: &str) -> Result<PaletteAction, &'static str> {
        if let Some(&(_, _, action)) = commands::NAV_KEYS.iter().find(|(id, ..)| *id == name) {
            if matches!(action, PaletteAction::Leader(_)) && self.entries.len() < 2 {
                return Err("没有其他标签页");
            }
            return Ok(action);
        }
        self.tabs[self.active].palette_action(name, &self.link)
    }

    /// The key after Ctrl+X. Any key that is not one of these only cancels.
    fn leader_key(&mut self, key: KeyEvent) -> Effects {
        let id = self.tabs[self.active].id;
        match key.code {
            KeyCode::Char('n') => {
                let ws = self.inherited_workspace();
                self.new_tab_in(None, ws);
            }
            KeyCode::Char('t') => return self.open_terminal(None),
            KeyCode::Char('k') => self.open_palette(),
            KeyCode::Char('w') => return self.close(),
            KeyCode::Char('!') | KeyCode::Char('u') => {
                self.jump_attention();
            }
            KeyCode::Char(digit @ '1'..='9') => self.switch_entry(digit as usize - '1' as usize),
            KeyCode::Char('h') | KeyCode::Left => self.step(false),
            KeyCode::Char('l') | KeyCode::Right => self.step(true),
            KeyCode::Char('x') if self.active_terminal.is_some() => {
                if let Some(tid) = self.active_terminal
                    && let Some(term) = self.terminal_mut(tid)
                    && term.alive
                    && let Some(terminal_id) = term.terminal_id.clone()
                {
                    term.reset_scroll();
                    return vec![(
                        tid,
                        Effect::TerminalWrite {
                            terminal_id,
                            data: vec![0x18],
                        },
                    )];
                }
            }
            KeyCode::Char('m') if self.active_file.is_some() => {
                self.hint = None;
                let items = self
                    .focused_file()
                    .map(|doc| markdown::diagrams(&doc.text))
                    .unwrap_or_default();
                if items.is_empty() {
                    self.hint = Some("当前文档没有图表".into());
                } else {
                    let index = items.len() - 1;
                    let mut pager = Pager::new(
                        "图表",
                        PagerSource::Diagrams {
                            items,
                            index,
                            source: false,
                        },
                    );
                    pager.scroll = 0;
                    self.popups.push(Popup::Pager(pager));
                }
            }
            _ if self.active_file.is_some() || self.active_terminal.is_some() => {}
            KeyCode::Char('e') => {
                return vec![(
                    id,
                    Effect::Edit(self.tabs[self.active].editor.expanded_pastes()),
                )];
            }
            KeyCode::Char('z') => self.tabs[self.active].editor.cycle_height(),
            KeyCode::Char('m') => {
                self.hint = None;
                let items: Vec<_> = if let Some(doc) = self.focused_file() {
                    markdown::diagrams(&doc.text)
                } else {
                    self.cells
                        .iter()
                        .filter_map(|cell| match cell {
                            super::cell::Cell::Assistant { text, .. } => Some(text.as_str()),
                            _ => None,
                        })
                        .chain([self.tail()])
                        .flat_map(markdown::diagrams)
                        .collect()
                };
                if items.is_empty() {
                    self.hint = Some("当前没有图表".into());
                } else {
                    let index = items.len() - 1;
                    let mut pager = Pager::new(
                        "图表",
                        PagerSource::Diagrams {
                            items,
                            index,
                            source: false,
                        },
                    );
                    pager.scroll = 0;
                    self.popups.push(Popup::Pager(pager));
                }
            }
            KeyCode::Char('p') => {
                self.tabs[self.active].sessions_include_archived = false;
                return vec![(id, Effect::Sessions)];
            }
            KeyCode::Char('a') => return vec![(id, Effect::AgentProfiles)],
            KeyCode::Char('b') => self.tabs[self.active].toggle_btw(),
            KeyCode::Char('s') => {
                let effects = self.tabs[self.active].trigger_schedule_shortcut(&mut self.link);
                return self.absorb(id, effects);
            }
            KeyCode::Char('o') => self.tabs[self.active].open_outline(),
            KeyCode::Char('q') => self.tabs[self.active].open_inbox(),
            KeyCode::Char('v') if self.cfg.fullscreen => self.enter_body(),
            KeyCode::Char('g') if self.cfg.fullscreen => self.tabs[self.active].timeline.scroll = 0,
            KeyCode::Char('G') if self.cfg.fullscreen => {
                self.tabs[self.active].timeline.scroll = usize::MAX;
            }
            KeyCode::Char('r') if self.cfg.fullscreen => self.tabs[self.active].jump_reply = true,
            _ => {}
        }
        Vec::new()
    }

    fn help(&mut self) {
        let mut lines = commands::help(self.cfg.fullscreen);
        lines.push(ratatui::text::Line::raw(
            "当前能力 · /status · await praxis.capabilities()",
        ));
        lines.extend(super::view::capability_lines(&self.capabilities));
        let mut pager = Pager::new("帮助", PagerSource::Lines(lines));
        pager.scroll = 0;
        self.popups.push(Popup::Pager(pager));
    }

    /// Ctrl+X v: select the latest execution the viewport shows, or the last
    /// one when none is on screen. Without any, the input keeps the keys.
    fn enter_body(&mut self) {
        let tab = &self.tabs[self.active];
        let candidates = tab.expandable(self.detail);
        let Some(&last) = candidates.last() else {
            self.hint = Some("没有可展开的记录".into());
            return;
        };
        let top = tab.timeline.scroll.min(tab.timeline.max);
        let bottom = top + usize::from(self.layout.timeline.height);
        // A call with rows of its own is found by them; a folded one by the
        // line of its group. Either way it is on screen when that row is.
        let visible = candidates
            .into_iter()
            .filter(|&i| {
                tab.rendered
                    .spans
                    .get(i)
                    .is_some_and(|&(start, len)| start + len.max(1) > top && start < bottom)
            })
            .last()
            .unwrap_or(last);
        self.body = Some(visible);
        self.hint = None;
    }

    /// Move the selection to the next execution in reading order, staying
    /// within the records; the viewport follows when it leaves the screen.
    fn step_body(&mut self, forward: bool) {
        let Some(current) = self.body else { return };
        let tab = &self.tabs[self.active];
        let candidates = tab.expandable(self.detail);
        let next = if forward {
            candidates.iter().find(|&&i| i > current).copied()
        } else {
            candidates.iter().rev().find(|&&i| i < current).copied()
        };
        if let Some(next) = next {
            self.body = Some(next);
            self.jump_cell = Some(next);
        }
    }

    /// Enter: open or close the selected record and keep it in view.
    fn toggle_body(&mut self) {
        let Some(index) = self.body else { return };
        let tab = &mut self.tabs[self.active];
        let open = match tab.cells.get(index) {
            Some(Cell::Exec(exec)) => {
                let key = Tab::exec_key(exec);
                tab.toggle_exec_key(&key)
            }
            Some(Cell::Reasoning(_) | Cell::Changes(_)) => tab.toggle_cell_open(index),
            _ => return,
        };
        self.hint = Some(
            if open {
                "已展开，Enter 收起"
            } else {
                "已收起"
            }
            .into(),
        );
        self.jump_cell = Some(index);
    }

    /// A click on the timeline: the record under the cell, when it is an
    /// execution and nothing was dragged, opens or closes and becomes the
    /// keyboard selection. A click on a folded group opens its last call.
    fn click_body(&mut self, at: Position) -> Effects {
        let area = self.layout.timeline;
        if !area.contains(at) {
            return Vec::new();
        }
        let local_y = usize::from(at.y - area.y);
        let local_x = usize::from(at.x - area.x);
        if let Some(row) = local_y.checked_add(
            self.tabs[self.active]
                .timeline
                .scroll
                .min(self.tabs[self.active].timeline.max),
        ) && let Some(index) = self.tabs[self.active]
            .rendered
            .cell_at(row, &self.tabs[self.active].cells)
            && let Some((path, mode, line)) = self.tabs[self.active]
                .open_file_notices
                .get(&index)
                .cloned()
        {
            return self.open_file_with_mode(&path, &mode, line);
        }
        if local_y < usize::from(self.layout.body_buf.area.height) {
            let row = super::view::row_symbols(&self.layout.body_buf, local_y);
            if let Some(hit) =
                files::path_at_column(&row, local_x, &self.tabs[self.active].workspace_files)
            {
                return self.open_file_peek(&hit);
            }
        }
        let tab = &mut self.tabs[self.active];
        let Some(row) = local_y.checked_add(tab.timeline.scroll.min(tab.timeline.max)) else {
            return Vec::new();
        };
        let Some(index) = tab.rendered.cell_at(row, &tab.cells) else {
            self.body = None;
            return Vec::new();
        };
        enum ClickAction {
            Exec((i64, Option<String>)),
            Cell(usize),
            Sources(String),
        }
        let action = tab.cells.get(index).and_then(|cell| match cell {
            Cell::Exec(exec) => Some(ClickAction::Exec(Tab::exec_key(exec))),
            Cell::Reasoning(_) | Cell::Changes(_) => Some(ClickAction::Cell(index)),
            Cell::WebSearch(event) if !event.results.is_empty() || !event.citations.is_empty() => {
                Some(ClickAction::Sources(event.call_id.clone()))
            }
            _ => None,
        });
        match action {
            Some(ClickAction::Exec(key)) => {
                tab.toggle_exec_key(&key);
                self.body = Some(index);
            }
            Some(ClickAction::Cell(idx)) => {
                tab.toggle_cell_open(idx);
                self.body = Some(index);
            }
            Some(ClickAction::Sources(call_id)) => {
                self.body = None;
                tab.open_sources(Some(&call_id));
            }
            None => {
                self.body = None;
            }
        }
        Vec::new()
    }

    fn scroll(&mut self, dir: isize, by: impl FnOnce(&mut Pager)) -> Effects {
        let tab = &mut self.tabs[self.active];
        by(&mut tab.timeline);
        tab.maybe_load_window_edge(dir)
            .map(|effect| vec![(tab.id, effect)])
            .unwrap_or_default()
    }

    /// The wheel scrolls the timeline or the popup. In the full-screen
    /// layout a click picks a tab or the help, and a drag over the timeline
    /// selects text, which is copied when the button is let go.
    pub fn mouse(&mut self, mouse: MouseEvent) -> Effects {
        self.leader = false;
        if self.file_peek.is_some() {
            match mouse.kind {
                MouseEventKind::ScrollUp => {
                    if let Some(doc) = self.peek_doc_mut() {
                        doc.scroll_by(-3);
                    }
                }
                MouseEventKind::ScrollDown => {
                    if let Some(doc) = self.peek_doc_mut() {
                        doc.scroll_by(3);
                    }
                }
                _ => {}
            }
            return Vec::new();
        }
        if self.pictures.preview.is_some() {
            if matches!(mouse.kind, MouseEventKind::Down(_)) {
                self.pictures.preview = None;
            }
            return Vec::new();
        }
        if self.cfg.fullscreen
            && mouse.kind == MouseEventKind::Down(MouseButton::Left)
            && let Some(&(_, option)) = self.layout.options.iter().find(|(y, _)| *y == mouse.row)
        {
            let id = self.tabs[self.active].id;
            if matches!(self.popups.last(), Some(Popup::Inbox(_))) {
                let key = match (mouse.column as usize).checked_sub(option) {
                    Some(0..=5) => 'p',
                    Some(7..=12) => 'K',
                    Some(14..=19) => 'J',
                    _ => return Vec::new(),
                };
                return self.key(KeyEvent::new(KeyCode::Char(key), KeyModifiers::NONE));
            }
            let effects = self.tabs[self.active].click(option);
            return self.absorb(id, effects);
        }
        if (!self.cfg.fullscreen && self.active_terminal.is_none() && self.active_file.is_none())
            || !self.popups.is_empty()
        {
            self.tabs[self.active].mouse(mouse);
            return Vec::new();
        }
        let at = Position::new(mouse.column, mouse.row);
        let area = self.layout.timeline;
        if let Some((_, image)) = self
            .pictures
            .regions
            .iter()
            .find(|(rect, _)| rect.contains(at))
            .cloned()
        {
            if mouse.kind == MouseEventKind::Down(MouseButton::Right) {
                self.pictures.cycle(&image);
                return Vec::new();
            }
            if mouse.kind == MouseEventKind::Up(MouseButton::Left) && self.drag == Some((at, at)) {
                self.drag = None;
                self.pictures.open(image);
                return Vec::new();
            }
        }
        if self.layout.file_pane.width > 0
            && self
                .layout
                .file_pane
                .contains(Position::new(mouse.column, mouse.row))
            && let Some(sid) = self.split_doc
        {
            match mouse.kind {
                MouseEventKind::ScrollUp => {
                    if let Some(doc) = self.file_mut(sid) {
                        doc.follow = false;
                        doc.scroll_by(-3);
                    }
                    return Vec::new();
                }
                MouseEventKind::ScrollDown => {
                    if let Some(doc) = self.file_mut(sid) {
                        doc.scroll_by(3);
                        if doc.scroll < doc.max_scroll() {
                            doc.follow = false;
                        }
                    }
                    return Vec::new();
                }
                MouseEventKind::Down(MouseButton::Left) => {
                    self.active_file = Some(sid);
                    return Vec::new();
                }
                _ => {}
            }
        }
        if let Some(tid) = self.active_terminal {
            match mouse.kind {
                MouseEventKind::ScrollUp => {
                    if let Some(term) = self.terminal_mut(tid) {
                        term.scroll_up(3);
                    }
                }
                MouseEventKind::ScrollDown => {
                    if let Some(term) = self.terminal_mut(tid) {
                        term.scroll_down(3);
                    }
                }
                MouseEventKind::Down(MouseButton::Left) => {
                    if let Some(&(_, index)) =
                        self.layout.tabs.iter().find(|(rect, _)| rect.contains(at))
                    {
                        self.switch_entry(index);
                    }
                }
                _ => {}
            }
            return Vec::new();
        }
        if let Some(fid) = self.active_file {
            let is_table = self.file(fid).is_some_and(|d| {
                d.mode == files::ViewMode::Table && !d.editing && !d.conflict_diff_open
            });
            match mouse.kind {
                MouseEventKind::ScrollUp => {
                    if let Some(doc) = self.file_mut(fid) {
                        if is_table {
                            if doc.table_editing()
                                && let Err(err) = doc.commit_table_edit()
                            {
                                self.hint = Some(err);
                                return Vec::new();
                            }
                            if let Some(t) = doc.table.as_mut() {
                                let cur_vis = t.vis_pos_of_raw(t.cursor.0).unwrap_or(0);
                                if let Some(raw) = t.raw_row_at_vis(cur_vis.saturating_sub(3)) {
                                    t.cursor.0 = raw;
                                }
                                t.ensure_cursor_visible();
                            }
                        } else {
                            doc.follow = false;
                            doc.scroll_by(-3);
                        }
                    }
                    return Vec::new();
                }
                MouseEventKind::ScrollDown => {
                    if let Some(doc) = self.file_mut(fid) {
                        if is_table {
                            if doc.table_editing()
                                && let Err(err) = doc.commit_table_edit()
                            {
                                self.hint = Some(err);
                                return Vec::new();
                            }
                            if let Some(t) = doc.table.as_mut() {
                                let cur_vis = t.vis_pos_of_raw(t.cursor.0).unwrap_or(0);
                                let max_vis = t.visible_len().saturating_sub(1);
                                if let Some(raw) =
                                    t.raw_row_at_vis(cur_vis.saturating_add(3).min(max_vis))
                                {
                                    t.cursor.0 = raw;
                                }
                                t.ensure_cursor_visible();
                            }
                        } else {
                            doc.scroll_by(3);
                            if doc.scroll < doc.max_scroll() {
                                doc.follow = false;
                            }
                        }
                    }
                    return Vec::new();
                }
                MouseEventKind::Drag(MouseButton::Left) if is_table => {
                    if let Some(doc) = self.file_mut(fid) {
                        if doc.table_editing()
                            && let Err(err) = doc.commit_table_edit()
                        {
                            self.hint = Some(err);
                            return Vec::new();
                        }
                        if let Some(t) = doc.table.as_mut() {
                            t.mouse_drag(at.x, at.y);
                        }
                    }
                    return Vec::new();
                }
                MouseEventKind::Down(MouseButton::Left) => {
                    if let Some(&(_, index)) =
                        self.layout.tabs.iter().find(|(rect, _)| rect.contains(at))
                    {
                        self.switch_entry(index);
                    } else if self.layout.file_pane.width > 0 && self.layout.timeline.contains(at) {
                        self.active_file = None;
                        self.active_terminal = None;
                        self.tabs[self.active].unseen = None;
                    } else if is_table && let Some(doc) = self.file_mut(fid) {
                        let same_cell = doc.table.as_ref().is_some_and(|t| {
                            t.hit_test(at.x, at.y) == Some((Some(t.cursor.0), Some(t.cursor.1)))
                        });
                        if !same_cell
                            && doc.table_editing()
                            && let Err(err) = doc.commit_table_edit()
                        {
                            self.hint = Some(err);
                            return Vec::new();
                        }
                        if let Some(t) = doc.table.as_mut() {
                            t.mouse_down(at.x, at.y);
                        }
                    }
                    return Vec::new();
                }
                _ => return Vec::new(),
            }
        }
        match mouse.kind {
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                let up = mouse.kind == MouseEventKind::ScrollUp;
                let fast = self
                    .wheel
                    .replace((Instant::now(), up))
                    .is_some_and(|(t, d)| d == up && t.elapsed() <= Duration::from_millis(30));
                let step = if fast { 6 } else { 3 };
                return self.scroll(if up { -1 } else { 1 }, |timeline| {
                    if up {
                        timeline.up(step)
                    } else {
                        timeline.down(step)
                    }
                });
            }
            MouseEventKind::Down(MouseButton::Right) if area.contains(at) => {
                let tab = &mut self.tabs[self.active];
                let row = tab.timeline.scroll.min(tab.timeline.max) + usize::from(at.y - area.y);
                if let Some(index) = tab.rendered.cell_at(row, &tab.cells) {
                    tab.message_actions(index);
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                self.drag = None;
                let tab = self.layout.tabs.iter().find(|(rect, _)| rect.contains(at));
                if let Some(&(_, index)) = tab {
                    self.switch_entry(index);
                } else if let Some((_, name)) = self
                    .layout
                    .todo_heads
                    .iter()
                    .find(|(rect, _)| rect.contains(at))
                {
                    let name = name.clone();
                    if name == super::view::TODO_POPUP_HEAD {
                        let tab = &mut self.tabs[self.active];
                        tab.popups
                            .push(Popup::Todo(popup::TodoEdit::new(&tab.todo)));
                    } else {
                        self.tabs[self.active].toggle_phase(&name);
                    }
                } else if self.layout.help.contains(at) {
                    self.body = None;
                    self.help();
                } else if area.contains(at) {
                    self.drag = Some((at, at));
                } else {
                    self.body = None;
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                if let Some((_, to)) = &mut self.drag {
                    *to = Position::new(
                        at.x.clamp(area.left(), area.right().saturating_sub(1)),
                        at.y.clamp(area.top(), area.bottom().saturating_sub(1)),
                    );
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                let text = self.selected();
                if text.trim().is_empty() {
                    // Released where it went down and nothing was selected:
                    // a click, which opens an execution under it.
                    if self.drag == Some((at, at)) {
                        let effects = self.click_body(at);
                        self.drag = None;
                        return effects;
                    }
                    self.drag = None;
                } else {
                    self.body = None;
                    self.hint = Some(format!("已复制 {} 个字符", text.chars().count()));
                    return vec![(self.tabs[self.active].id, Effect::Copy(text))];
                }
            }
            _ => {}
        }
        Vec::new()
    }

    /// The selection's first and last cell, in reading order.
    pub fn selection(&self) -> Option<(Position, Position)> {
        let (from, to) = self.drag.filter(|(from, to)| from != to)?;
        Some(if (from.y, from.x) <= (to.y, to.x) {
            (from, to)
        } else {
            (to, from)
        })
    }

    /// The text of the selected cells, a line per row.
    fn selected(&self) -> String {
        let Some((from, to)) = self.selection() else {
            return String::new();
        };
        let area = self.layout.timeline;
        let mut lines = Vec::new();
        for y in from.y..=to.y {
            let local_y = usize::from(y - area.y);
            if local_y >= usize::from(self.layout.body_buf.area.height) {
                break;
            }
            let row = super::view::row_symbols(&self.layout.body_buf, local_y);
            let start = if y == from.y { from.x - area.x } else { 0 };
            let end = if y == to.y {
                to.x - area.x + 1
            } else {
                area.width
            };
            let end = usize::from(end).min(row.len());
            let text: String = row[usize::from(start).min(end)..end].concat();
            lines.push(text.trim_end().to_owned());
        }
        let selected = lines.join("\n");
        let top = self.timeline.scroll.min(self.timeline.max);
        let row = top + usize::from(from.y - area.y);
        let to_row = top + usize::from(to.y - area.y);
        if selected.trim().is_empty()
            && let Some(sha) = self.rendered.rich_sha_in(row, to_row)
            && let Some(source) = self.pictures.rich_source(sha)
        {
            return source;
        }
        if let Some((i, _)) = self.rendered.anchor(row)
            && let Some(super::cell::Cell::Assistant { text, .. }) = self.cells.get(i)
            && let Some(source) = super::markdown::formula_source(text, &selected)
        {
            return source;
        }
        selected
    }

    fn fill_search_project(&mut self) {
        let project = self.active_workspace().to_string_lossy().into_owned();
        if let Some(Popup::Picker(picker)) = self.tabs[self.active].popups.last_mut()
            && let PickerKind::Search(search) = &mut picker.kind
            && search.current_project.is_none()
        {
            search.current_project = Some(project);
        }
    }

    fn jump_in_active(&mut self, hit: crate::rpc::types::SearchHit) -> Effects {
        let tab = &mut self.tabs[self.active];
        if let Some(idx) = tab.cell_index_for_seq(hit.seq) {
            tab.jump_cell = Some(idx);
            tab.pending_jump = None;
            if !self.cfg.fullscreen
                && !matches!(
                    tab.popups.last(),
                    Some(Popup::Pager(p)) if matches!(p.source, PagerSource::Transcript)
                )
            {
                tab.popups.push(Popup::Pager(Pager::new(
                    "完整记录",
                    PagerSource::Transcript,
                )));
            }
            return Vec::new();
        }
        let session = hit.session_id.clone();
        let seq = hit.seq;
        tab.pending_jump = Some(super::state::PendingJump {
            session_id: session.clone(),
            seq,
            cursor: hit.cursor,
        });
        if tab.state_loaded || tab.snapshot_pending {
            vec![(
                tab.id,
                Effect::LoadHistoryAround {
                    session,
                    seq,
                    before: super::state::JUMP_WINDOW_HALF,
                    after: super::state::JUMP_WINDOW_HALF,
                    mode: super::state::HistoryWindowMode::Replace,
                },
            )]
        } else {
            Vec::new()
        }
    }

    /// What the tab asks for and the app can do by itself is done here.
    fn absorb(&mut self, id: u64, effects: Vec<Effect>) -> Effects {
        let mut out = Vec::new();
        for effect in effects {
            match effect {
                Effect::Open(None) => {
                    let ws = self.inherited_workspace_for(id);
                    self.new_tab_in(None, ws);
                }
                Effect::Open(Some(session)) => match self.tab_of(&session) {
                    Some(index) => self.switch(index),
                    None => out.push((id, Effect::Open(Some(session)))),
                },
                Effect::JumpHit { hit, new_tab } => {
                    if !new_tab
                        && self.tabs[self.active].session.as_deref()
                            == Some(hit.session_id.as_str())
                    {
                        out.extend(self.jump_in_active(hit));
                    } else if let Some(index) = self.tab_of(&hit.session_id) {
                        self.switch(index);
                        out.extend(self.jump_in_active(hit));
                    } else {
                        let session = hit.session_id.clone();
                        let seq = hit.seq;
                        let pending = super::state::PendingJump {
                            session_id: session.clone(),
                            seq,
                            cursor: hit.cursor,
                        };
                        let tab = self.make(Some(session.clone()), (None, None), None);
                        let tab_id = self.add(tab);
                        let tab = &mut self.tabs[self.active];
                        tab.pending_jump = Some(pending);
                        tab.snapshot_pending = true;
                        out.push((
                            tab_id,
                            Effect::Attach {
                                session: session.clone(),
                                after: 0,
                                snapshot_only: true,
                            },
                        ));
                        out.push((
                            tab_id,
                            Effect::LoadHistoryAround {
                                session,
                                seq,
                                before: super::state::JUMP_WINDOW_HALF,
                                after: super::state::JUMP_WINDOW_HALF,
                                mode: super::state::HistoryWindowMode::Replace,
                            },
                        ));
                    }
                }
                Effect::Close => out.extend(self.close()),
                Effect::Quit => out.extend(self.request_quit(id)),
                Effect::Board => out.extend(self.open_board()),
                Effect::OpenFile(target) => out.extend(self.open_file(&target)),
                Effect::EditFile(target) => out.extend(self.open_file_edit(&target)),
                Effect::PreviewFile(target) => out.extend(self.open_file_peek(&target)),
                Effect::OpenArtifact(reference) => out.extend(self.open_artifact_peek(&reference)),
                Effect::Files => out.extend(self.open_files_picker()),
                Effect::NewTerminal => out.extend(self.open_terminal(None)),
                Effect::Attention => {
                    self.jump_attention();
                }
                Effect::FavoriteAnswer {
                    mut workspace,
                    session_id,
                    seq,
                    question,
                    answer,
                } => {
                    if workspace.is_empty() {
                        workspace = self.active_workspace().to_string_lossy().into_owned();
                    }
                    out.push((
                        id,
                        Effect::FavoriteAnswer {
                            workspace,
                            session_id,
                            seq,
                            question,
                            answer,
                        },
                    ));
                }
                effect => out.push((id, effect)),
            }
        }
        out
    }

    // ---- the board --------------------------------------------------------

    /// The user stops looking at the shown session: what it has done so far
    /// is seen.
    fn leave(&mut self) {
        if self.board.is_some() {
            return;
        }
        let tab = &self.tabs[self.active];
        if let Some(session) = &tab.session {
            self.viewed.insert(session.clone(), tab.last_cursor);
        }
    }

    /// The history cursor of the daemon when the TUI caught up with it.
    pub fn caught_up(&mut self, cursor: i64) {
        if self.baseline == 0 {
            self.baseline = cursor;
        }
    }

    fn since(&self, session: &str) -> i64 {
        self.viewed
            .get(session)
            .copied()
            .unwrap_or_default()
            .max(self.baseline)
    }

    /// A turn ended or a decision opened in the session after the user last
    /// looked at it.
    pub fn news(&self, session: &str) -> bool {
        self.heard_at
            .get(session)
            .is_some_and(|cursor| *cursor > self.since(session))
    }

    /// What happened in the session since the user last looked at it.
    pub fn catch_up(&self, session: &str) -> Option<CatchUp> {
        self.showing(session)?.catch_up(self.since(session))
    }

    fn close_board(&mut self) {
        if let Some(board) = self.board.take() {
            self.board_prefs = board.prefs;
        }
    }

    fn open_board(&mut self) -> Effects {
        self.leave();
        self.board = Some(Board {
            prefs: std::mem::take(&mut self.board_prefs),
            ..Default::default()
        });
        vec![(self.tabs[self.active].id, Effect::Refresh)]
    }

    /// The board was read: its rows, and the sessions with a turn running.
    pub fn board_data(
        &mut self,
        sessions: Vec<BoardSession>,
        busy: Vec<(String, Option<String>)>,
    ) -> Effects {
        self.live
            .retain(|id, _| busy.iter().any(|(session, _)| session == id));
        for (session, turn) in busy {
            let live = self.live.entry(session).or_insert(Live {
                turn: None,
                since: Instant::now(),
            });
            live.turn = turn.or(live.turn.take());
        }
        let Some(board) = &mut self.board else {
            return Vec::new();
        };
        self.agents = sessions.clone();
        board.set_rows(sessions);
        self.peek_wanted()
    }

    /// The sessions the board shows that nothing follows yet.
    fn peek_wanted(&self) -> Effects {
        let Some(board) = &self.board else {
            return Vec::new();
        };
        board
            .shown()
            .into_iter()
            .filter(|session| self.showing(session).is_none())
            .map(|session| (self.tabs[self.active].id, Effect::Peek(session)))
            .collect()
    }

    /// What the board shows of its sessions is seen now.
    fn see_shown(&mut self) {
        let Some(board) = &self.board else {
            return;
        };
        for session in board.shown() {
            if let Some(tab) = self.showing(&session) {
                let cursor = tab.last_cursor;
                let seen = self.viewed.entry(session).or_default();
                *seen = (*seen).max(cursor);
            }
        }
    }

    /// Claim a pending decision on the tab or peek showing `session`.
    fn claim_decision(&mut self, session: &str, decision: &str) -> bool {
        self.tabs
            .iter_mut()
            .chain(self.peeks.iter_mut())
            .find(|tab| tab.session.as_deref() == Some(session))
            .is_some_and(|tab| tab.claim_decision(decision))
    }

    fn board_key(&mut self, key: KeyEvent) -> Effects {
        if matches!(
            key.code,
            KeyCode::Esc
                | KeyCode::Up
                | KeyCode::Down
                | KeyCode::Tab
                | KeyCode::Char(' ' | 'j' | 'k')
        ) {
            self.see_shown();
        }
        let id = self.tabs[self.active].id;
        let Some(board) = &mut self.board else {
            return Vec::new();
        };
        board.hint = None;
        if let Some((session, tell, editor)) = &mut board.input {
            match key.code {
                KeyCode::Esc => board.input = None,
                KeyCode::Enter if key.modifiers.is_empty() => {
                    let (session, tell, text) = (session.clone(), tell.clone(), editor.expanded());
                    if text.trim().is_empty() {
                        return Vec::new();
                    }
                    board.input = None;
                    return self.tell(id, tell, session, text);
                }
                _ => {
                    editor.key(key);
                }
            }
            return Vec::new();
        }
        if let Some((session, decision_id)) = board.answering.clone() {
            let accepted = match key.code {
                KeyCode::Char('y' | 'Y') => Some(true),
                KeyCode::Char('n' | 'N') => Some(false),
                KeyCode::Esc => {
                    board.answering = None;
                    return Vec::new();
                }
                _ => return Vec::new(),
            };
            board.answering = None;
            // The board can decline a question; answering it needs its tab.
            let decision = self
                .showing(&session)
                .and_then(|tab| tab.questions.last())
                .filter(|question| {
                    question.id == decision_id
                        && (accepted == Some(false) || question.kind != ConfirmKind::Question)
                })
                .map(|question| question.id.clone());
            return match (decision, accepted) {
                (Some(decision), Some(accepted)) => {
                    if !self.claim_decision(&session, &decision) {
                        if let Some(board) = self.board.as_mut() {
                            board.hint = Some("已提交，等待主机确认".into());
                        }
                        return Vec::new();
                    }
                    vec![(
                        id,
                        Effect::Answer {
                            session,
                            decision,
                            accepted,
                            remember: false,
                            answers: None,
                        },
                    )]
                }
                _ => Vec::new(),
            };
        }
        if board.edit_key(key.code) {
            // Filter text is applied on Enter. Typing must not spawn more peeks.
            return if matches!(key.code, KeyCode::Enter | KeyCode::Esc) {
                self.peek_wanted()
            } else {
                Vec::new()
            };
        }
        match key.code {
            KeyCode::Esc => {
                self.close_board();
                self.peeks.clear();
                if !self.compact_inline() {
                    self.reflow = true;
                    self.tabs[self.active].printed = 0;
                }
            }
            KeyCode::Up | KeyCode::Char('k') => {
                board.step(false);
                return self.peek_wanted();
            }
            KeyCode::Down | KeyCode::Char('j') => {
                board.step(true);
                return self.peek_wanted();
            }
            KeyCode::Tab => {
                board.grid = !board.grid;
                return self.peek_wanted();
            }
            KeyCode::Char(' ') => {
                if !board.mark() {
                    board.hint = Some("分格最多 4 个会话".into());
                }
                return self.peek_wanted();
            }
            KeyCode::Enter => {
                if let Some(session) = board.current().map(str::to_owned) {
                    return match self.tab_of(&session) {
                        Some(index) => {
                            self.switch(index);
                            Vec::new()
                        }
                        None => vec![(id, Effect::Open(Some(session)))],
                    };
                }
            }
            KeyCode::Char('m' | 's') => {
                let Some(session) = board.current().map(str::to_owned) else {
                    return Vec::new();
                };
                let tell = if key.code == KeyCode::Char('s') {
                    let Some(turn) = self.live.get(&session).and_then(|l| l.turn.clone()) else {
                        board.hint = Some("没有活动回合".into());
                        return Vec::new();
                    };
                    if board.acp_sessions.contains(&session) {
                        Tell::Message
                    } else {
                        Tell::Steer(turn)
                    }
                } else {
                    Tell::Message
                };
                board.input = Some((session, tell, super::editor::Editor::new()));
            }
            KeyCode::Char('x') if key.modifiers.is_empty() => {
                let Some(session) = board.current().map(str::to_owned) else {
                    return Vec::new();
                };
                match self.live.get(&session).and_then(|live| live.turn.clone()) {
                    Some(turn) => return vec![(id, Effect::Cancel { session, turn })],
                    None => board.hint = Some("没有活动回合".into()),
                }
            }
            KeyCode::Char('a') => {
                let session = board.current().unwrap_or_default().to_owned();
                let asked = self
                    .showing(&session)
                    .and_then(|tab| tab.questions.last())
                    .map(|q| q.id.clone());
                if let Some(board) = &mut self.board {
                    if let Some(decision) = asked {
                        board.answering = Some((session, decision));
                    } else {
                        board.hint = Some("没有待决定事项".into());
                    }
                }
            }
            _ => {}
        }
        Vec::new()
    }

    /// `m` and `s` of the board: a message for a session.
    fn tell(&mut self, id: u64, tell: Tell, session: String, text: String) -> Effects {
        let action = match tell {
            Tell::Message => InboxAction::Queue {
                session,
                text,
                images: Vec::new(),
                replaces: None,
                preserve_paused: false,
                replace_images: false,
            },
            Tell::Steer(turn) => {
                if self.live.get(&session).and_then(|live| live.turn.as_ref()) != Some(&turn) {
                    if let Some(board) = &mut self.board {
                        board.hint = Some("没有活动回合".into());
                    }
                    return Vec::new();
                };
                InboxAction::Steer {
                    session,
                    text,
                    images: Vec::new(),
                    turn,
                    replaces: None,
                    replace_images: false,
                }
            }
        };
        vec![(id, Effect::Send(action, Reply::Told))]
    }

    // ---- daemon -----------------------------------------------------------

    pub fn ready(&mut self, result: Result<(), String>) -> Effects {
        match result {
            Ok(()) => {
                if matches!(self.link, Link::Offline(_)) {
                    tracing::info!("tui daemon link ready");
                }
                self.link = Link::Ready;
                self.tabs[self.active].hint = None;
                match self
                    .tabs
                    .iter()
                    .position(|tab| tab.initial.is_some() && tab.state_loaded)
                {
                    Some(index) => {
                        let id = self.tabs[index].id;
                        tag(id, self.tabs[index].send_initial(&mut self.link))
                    }
                    None => Vec::new(),
                }
            }
            Err(error) => {
                let changed = !matches!(&self.link, Link::Offline(prev) if prev == &error);
                if changed {
                    tracing::warn!(error = %error, "tui daemon link offline");
                }
                self.link = Link::Offline(error);
                Vec::new()
            }
        }
    }

    /// Mark an existing-session tab as loaded from `session/subscribe` and
    /// dispatch its queued CLI initial prompt once the link is ready.
    pub fn finish_sub_state(&mut self, id: u64) -> Effects {
        let ready = matches!(self.link, Link::Ready);
        let Some(tab) = self
            .tabs
            .iter_mut()
            .chain(self.peeks.iter_mut())
            .find(|tab| tab.id == id)
        else {
            return Vec::new();
        };
        if !tab.state_loaded && tab.snapshot_pending {
            return Vec::new();
        }
        tab.state_loaded = true;
        if tab.resolve_pending_jump(true)
            && !self.cfg.fullscreen
            && !matches!(
                tab.popups.last(),
                Some(Popup::Pager(p)) if matches!(p.source, PagerSource::Transcript)
            )
        {
            tab.popups.push(Popup::Pager(Pager::new(
                "完整记录",
                PagerSource::Transcript,
            )));
        }
        if ready {
            let effects = tab.send_initial(&mut self.link);
            self.absorb(id, effects)
        } else {
            Vec::new()
        }
    }

    pub fn has_tab(&self, id: u64) -> bool {
        self.tabs
            .iter()
            .chain(self.peeks.iter())
            .any(|tab| tab.id == id)
    }

    /// The worker that followed a tab is done.
    pub fn ended(
        &mut self,
        id: u64,
        generation: u64,
        error: Option<String>,
        restore: Option<(String, Vec<super::editor::EditorImage>)>,
    ) {
        let active = self.tabs[self.active].id;
        if let Some(tab) = self.find(id).filter(|tab| tab.generation == generation) {
            if let Some(err) = error.as_deref() {
                tracing::warn!(
                    tab_id = id,
                    session_id = ?tab.session,
                    error = %err,
                    "tui session turn ended with error"
                );
            }
            tab.ended(error);
            if let Some((text, images)) = restore {
                tab.editor.prepend(&text, images);
            }
            if id == active {
                tab.unseen = None;
            }
        }
    }

    pub fn reply(&mut self, id: u64, reply: Reply, result: Result<Value, String>) -> Effects {
        if let Reply::Told = reply {
            if let Some(board) = &mut self.board {
                board.hint = Some(match result {
                    Ok(_) => "已发送".to_owned(),
                    Err(error) => error,
                });
            }
            return Vec::new();
        }
        match self.find(id) {
            Some(tab) => {
                let effects = tab.reply(reply, result);
                tag(id, effects)
            }
            None => Vec::new(),
        }
    }

    /// A session was created for a tab by a control operation.
    pub fn created(&mut self, id: u64, session: String, name: Option<String>) {
        if let Some(tab) = self.find(id) {
            tab.session = Some(session.clone());
        }
        self.note_name(&session, name);
        self.tabs_changed = true;
    }

    /// Remember a session nickname and put it on any tab that shows it.
    pub fn note_name(&mut self, session: &str, name: Option<String>) {
        let Some(name) = name.filter(|name| !name.is_empty()) else {
            return;
        };
        self.names.insert(session.to_owned(), name.clone());
        if let Some(child) = self.children.get_mut(session) {
            child.name = Some(name.clone());
        }
        for tab in self.tabs.iter_mut().chain(self.peeks.iter_mut()) {
            if tab.session.as_deref() == Some(session) {
                tab.name = Some(name.clone());
            }
        }
    }

    /// Synchronize session names, running state, and child relationships from `sessions/list`.
    pub fn sync_sessions(&mut self, sessions: &[SessionSummary], update_live: bool) {
        self.agents = sessions.iter().map(BoardSession::from).collect();
        self.set_mention_sessions(sessions);
        if update_live {
            self.live.retain(|id, _| {
                sessions
                    .iter()
                    .any(|s| s.session_id == *id && s.state == SessionRunState::Running)
            });
        }
        for s in sessions {
            match &s.blocked {
                Some(info) => {
                    self.blocked_sessions
                        .insert(s.session_id.clone(), info.clone());
                }
                None => {
                    self.blocked_sessions.remove(&s.session_id);
                }
            }
            self.note_name(&s.session_id, s.name.clone());
            if update_live && s.state == SessionRunState::Running {
                let live = self.live.entry(s.session_id.clone()).or_insert(Live {
                    turn: None,
                    since: Instant::now(),
                });
                live.turn = s.turn_id.clone().or(live.turn.take());
            }
            if let Some(parent) = &s.parent {
                let entry = self
                    .children
                    .entry(s.session_id.clone())
                    .or_insert_with(|| ChildSession {
                        id: s.session_id.clone(),
                        parent: parent.clone(),
                        name: s.name.clone(),
                        title: s.title.clone(),
                        failed: s.failed,
                        cancelled: false,
                        started_at: None,
                        ended_at: None,
                    });
                entry.parent = parent.clone();
                if s.name.as_ref().is_some_and(|n| !n.is_empty()) {
                    entry.name = s.name.clone();
                }
                if !s.title.is_empty() {
                    entry.title = s.title.clone();
                }
                entry.failed = s.failed;
                if s.state == SessionRunState::Running {
                    entry.cancelled = false;
                    entry.ended_at = None;
                }
            }
        }
    }

    /// Remember a child session announced by an `agent_spawned` event.
    pub fn note_spawned(&mut self, parent: &str, payload: &Value) {
        let Some(child_id) = payload["childSessionId"]
            .as_str()
            .filter(|id| !id.is_empty())
        else {
            return;
        };
        let name = payload["name"]
            .as_str()
            .filter(|n| !n.is_empty())
            .map(str::to_owned);
        if let Some(name) = &name {
            self.names.insert(child_id.to_owned(), name.clone());
        }
        let now = crate::schedule::now_millis();
        let entry = self
            .children
            .entry(child_id.to_owned())
            .or_insert_with(|| ChildSession {
                id: child_id.to_owned(),
                parent: parent.to_owned(),
                name: name.clone(),
                title: String::new(),
                failed: false,
                cancelled: false,
                started_at: Some(now),
                ended_at: None,
            });
        entry.parent = parent.to_owned();
        if let Some(task) = payload["task"].as_str() {
            entry.title = task.to_owned();
        }
        if name.is_some() {
            entry.name = name;
        }
        entry.started_at.get_or_insert(now);
    }

    /// Running background processes and child sessions of the active tab.
    pub fn active_jobs_count(&self) -> usize {
        let tab = &self.tabs[self.active];
        let processes = tab.jobs.iter().filter(|job| !job.exited).count();
        let children = tab.session.as_deref().map_or(0, |session| {
            self.children
                .values()
                .filter(|child| child.parent == session && self.live.contains_key(&child.id))
                .count()
        });
        processes + children
    }

    pub fn has_child_sessions(&self) -> bool {
        !self.children.is_empty()
    }

    /// Background processes and child sessions of the active tab, for `/jobs`.
    pub fn job_rows(&self) -> Vec<JobRow> {
        self.job_rows_for(&self.tabs[self.active])
    }

    pub fn job_rows_for(&self, tab: &Tab) -> Vec<JobRow> {
        let now = crate::schedule::now_millis();
        let mut rows: Vec<JobRow> = tab
            .jobs
            .iter()
            .map(|job| {
                let status = if !job.exited {
                    JobStatus::Running
                } else {
                    JobStatus::Exited((!job.unknown).then_some(job.exit_code).flatten())
                };
                let end = job.ended_at.unwrap_or(now);
                let elapsed = Some(Duration::from_millis(
                    end.saturating_sub(job.started_at).max(0) as u64,
                ));
                JobRow {
                    kind: "进程",
                    label: job.command.clone(),
                    status,
                    elapsed,
                }
            })
            .collect();
        if let Some(session) = tab.session.as_deref() {
            let mut children: Vec<&ChildSession> = self
                .children
                .values()
                .filter(|child| child.parent == session)
                .collect();
            children.sort_by(|a, b| a.started_at.cmp(&b.started_at).then(a.id.cmp(&b.id)));
            for child in children {
                let mut label = child
                    .name
                    .as_deref()
                    .filter(|name| !name.is_empty())
                    .or((!child.title.is_empty()).then_some(child.title.as_str()))
                    .unwrap_or(&child.id[..child.id.len().min(8)])
                    .to_owned();
                if !child.title.is_empty() && child.title != label {
                    label.push_str(" · ");
                    label.push_str(&child.title);
                }
                let (status, elapsed) = if let Some(live) = self.live.get(&child.id) {
                    (JobStatus::Running, Some(live.since.elapsed()))
                } else {
                    let status = if child.failed {
                        JobStatus::Failed
                    } else if child.cancelled {
                        JobStatus::Cancelled
                    } else {
                        JobStatus::Done
                    };
                    let elapsed = child.started_at.zip(child.ended_at).map(|(start, end)| {
                        Duration::from_millis(end.saturating_sub(start).max(0) as u64)
                    });
                    (status, elapsed)
                };
                rows.push(JobRow {
                    kind: "子会话",
                    label,
                    status,
                    elapsed,
                });
            }
        }
        rows
    }

    pub fn tick(&mut self) {
        self.frame = self.frame.wrapping_add(1);
    }

    /// Something is worth redrawing every tick: a turn runs in the shown tab,
    /// or the board shows elapsed times.
    pub fn animated(&self) -> bool {
        self.tabs[self.active].busy
            || self.tabs[self.active].btw.pending.is_some()
            || (self.board.is_some() && !self.live.is_empty())
    }

    /// Whether a popup shows a 1-second timer or elapsed job duration.
    pub fn counting_down(&self) -> bool {
        self.tabs[self.active].counting_down()
            || (matches!(self.tabs[self.active].popups.last(), Some(Popup::Jobs(_)))
                && self.active_jobs_count() > 0)
    }

    // ---- the other sessions of the workspace ------------------------------

    /// A lifecycle event of the workspace as it happens. The tab or peek that
    /// shows the session applies it; for the others it is only remembered.
    pub fn watch(&mut self, session: &str, title: Option<String>, event: Event) -> Effects {
        self.heard(session, title, &event);
        if matches!(
            event.kind.as_str(),
            "turn_finished" | "turn_failed" | "decision_opened"
        ) {
            self.heard_at.insert(session.to_owned(), event.cursor);
        }
        self.note_board(session, &event);
        match event.kind.as_str() {
            "user_message" => {
                if event.payload["from"].as_str().is_none_or(str::is_empty) {
                    self.blocked_sessions.remove(session);
                }
                if let Some(child) = self.children.get_mut(session)
                    && let Some(text) = event.payload["content"].as_str()
                {
                    child.title = text
                        .trim()
                        .lines()
                        .next()
                        .unwrap_or_default()
                        .chars()
                        .take(80)
                        .collect();
                }
            }
            "agent_spawned" => {
                self.note_spawned(session, &event.payload);
            }
            "turn_started" => {
                self.live.insert(
                    session.to_owned(),
                    Live {
                        turn: Some(event.turn.clone()),
                        since: Instant::now(),
                    },
                );
                if let Some(child) = self.children.get_mut(session) {
                    child.failed = false;
                    child.cancelled = false;
                    child.ended_at = None;
                    child.started_at = Some(crate::schedule::now_millis());
                }
            }
            "turn_finished" | "turn_failed" | "turn_cancelled" => {
                self.live.remove(session);
                if let Some(child) = self.children.get_mut(session) {
                    child.failed = event.kind == "turn_failed";
                    child.cancelled = event.kind == "turn_cancelled";
                    child.ended_at = Some(crate::schedule::now_millis());
                }
            }
            "goal_blocked" => {
                let reason = event.payload["reason"]
                    .as_str()
                    .unwrap_or("blocked")
                    .to_owned();
                let category = event.payload["category"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                self.blocked_sessions
                    .insert(session.to_owned(), GoalBlockInfo { reason, category });
            }
            "goal_set" | "goal_done" | "goal_cleared" => {
                self.blocked_sessions.remove(session);
            }
            _ => {}
        }
        let active = (self.active_file.is_none() && self.active_terminal.is_none())
            .then(|| self.tabs[self.active].id);
        let Some(tab) = self
            .tabs
            .iter_mut()
            .chain(self.peeks.iter_mut())
            .find(|tab| tab.session.as_deref() == Some(session))
        else {
            return Vec::new();
        };
        let id = tab.id;
        let effects = tab.watch(event);
        if Some(id) == active {
            tab.unseen = None;
        }
        tag(id, effects)
    }

    /// The lifecycle of the workspace from before the subscription caught up.
    /// It is only remembered: a tab has its own history.
    pub fn backlog(&mut self, session: &str, event: Event) {
        self.heard(session, None, &event);
    }

    /// Keep the open board in step with lifecycle events.
    fn note_board(&mut self, session: &str, event: &Event) {
        let Some(board) = &mut self.board else {
            return;
        };
        let Some(item) = board
            .rows
            .iter_mut()
            .find_map(|row| row.session.as_mut().filter(|item| item.id == session))
        else {
            return;
        };
        match event.kind.as_str() {
            "turn_started" => {
                if let Some(depth) = event.payload["depth"].as_u64() {
                    item.depth = depth as u32;
                }
                if let Some(count) = event.payload["unattended"].as_u64() {
                    item.unattended = count as u32;
                }
                item.limited = false;
                item.failed = false;
            }
            "unattended_limit" => item.limited = true,
            "turn_failed" => item.failed = true,
            "turn_finished" | "turn_cancelled" => item.failed = false,
            _ => {}
        }
    }

    fn heard(&mut self, session: &str, title: Option<String>, event: &Event) {
        match event.kind.as_str() {
            "decision_opened" => match self.waiting.iter_mut().find(|(id, _)| id == session) {
                Some((_, known)) => *known = title.or(known.take()),
                None => self.waiting.push((session.to_owned(), title)),
            },
            "decision_resolved" => self.waiting.retain(|(id, _)| id != session),
            _ => {}
        }
    }

    /// The sessions that wait for a decision.
    pub fn waiting_sessions(&self) -> Vec<String> {
        self.waiting.iter().map(|(id, _)| id.clone()).collect()
    }

    /// The sessions that wait for a decision and whose title is not known yet.
    pub fn unnamed(&self) -> Vec<String> {
        self.waiting
            .iter()
            .filter(|(_, title)| title.is_none())
            .map(|(id, _)| id.clone())
            .collect()
    }

    pub fn name(&mut self, session: &str, title: String) {
        if let Some((_, known)) = self.waiting.iter_mut().find(|(id, _)| id == session) {
            *known = Some(title);
        }
    }

    /// The first session other than the shown one that waits for a decision:
    /// its id and what to call it.
    pub fn waiting(&self) -> Option<(&str, String)> {
        self.waiting
            .iter()
            .filter(|(id, _)| Some(id.as_str()) != self.tabs[self.active].session.as_deref())
            .map(|(id, title)| {
                let title = self
                    .names
                    .get(id)
                    .map(String::as_str)
                    .or(title.as_deref())
                    .filter(|title| !title.is_empty())
                    .unwrap_or(id);
                (id.as_str(), title.chars().take(24).collect())
            })
            .next()
    }

    /// The daemon no longer knows the question, so nothing will resolve it.
    pub fn moot(&mut self, decision: &str) {
        for tab in self.tabs.iter_mut().chain(self.peeks.iter_mut()) {
            if tab.questions.iter().any(|question| question.id == decision) {
                tab.moot(decision);
                if let Some(session) = &tab.session {
                    self.waiting.retain(|(id, _)| id.as_str() != session);
                }
            }
        }
    }

    /// A committed decision record fetched with `decision/get` after an
    /// unconfirmed answer; settle the tab without resending `decision/answer`.
    pub fn reconciled(&mut self, session: &str, payload: &Value) {
        let id = payload["decision_id"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let hint = match payload["accepted"] == true {
            true => "主机记录为已接受".to_owned(),
            false => "主机记录为未接受".to_owned(),
        };
        let mut found = false;
        for tab in self.tabs.iter_mut().chain(self.peeks.iter_mut()) {
            if tab.decision_pending(&id) {
                tab.resolved(payload);
                tab.hint = Some(hint.clone());
                found = true;
            }
        }
        self.waiting.retain(|(id, _)| id != session);
        if !found
            && let Some(tab) = self
                .tabs
                .iter_mut()
                .find(|tab| tab.session.as_deref() == Some(session))
        {
            tab.hint = Some(hint);
        }
    }

    /// Re-open a pending decision popup after `decision/answer` fails.
    pub fn reask(&mut self, decision: &str, error: &str) {
        let hint = format!("回答失败: {error}");
        let mut found = false;
        for tab in self.tabs.iter_mut().chain(self.peeks.iter_mut()) {
            if let Some(question) = tab
                .questions
                .iter()
                .find(|question| question.id == decision)
                .cloned()
            {
                tab.hint = Some(hint.clone());
                tab.release_decision(decision);
                tab.ask(question);
                found = true;
            }
        }
        if !found {
            self.hint = Some(hint);
        }
    }

    /// Whether the session waits for a decision.
    pub fn is_waiting(&self, session: &str) -> bool {
        self.waiting.iter().any(|(id, _)| id == session)
            || self
                .showing(session)
                .is_some_and(|tab| !tab.questions.is_empty())
    }

    pub fn live(&self, session: &str) -> Option<&Live> {
        self.live.get(session)
    }

    pub fn set_blocked(&mut self, blocked: Vec<(String, GoalBlockInfo)>) {
        self.blocked_sessions = blocked.into_iter().collect();
    }

    pub fn blocked_info(&self, session: &str) -> Option<&GoalBlockInfo> {
        self.blocked_sessions
            .get(session)
            .or_else(|| self.showing(session).and_then(|tab| tab.blocked.as_ref()))
    }

    pub fn visible_read(&mut self) -> Option<crate::rpc::types::MarkReadParams> {
        if self.pending_read == 0
            || self.active_file.is_some()
            || self.active_terminal.is_some()
            || self.file_peek.is_some()
            || self.pictures.preview.is_some()
            || self.board.is_some()
            || !self.popups.is_empty()
            || (self.cfg.fullscreen && self.timeline.scroll < self.timeline.max)
        {
            return None;
        }
        Some(crate::rpc::types::MarkReadParams {
            session_id: self.session.clone()?,
            through_seq: std::mem::take(&mut self.pending_read),
            origin: None,
        })
    }

    /// The mark of a tab on the tab bar.
    pub fn mark(tab: &Tab) -> Option<&'static str> {
        if !tab.questions.is_empty() {
            Some("?")
        } else if tab.unseen == Some(Unseen::Failed) {
            Some("!")
        } else if tab.unseen == Some(Unseen::Done) {
            Some("✓")
        } else if tab.busy {
            Some("●")
        } else {
            None
        }
    }

    fn tab_attention_priority(&self, idx: usize, tab: &Tab) -> Option<u8> {
        let is_bg =
            self.active_file.is_some() || self.active_terminal.is_some() || idx != self.active;
        if !is_bg {
            return None;
        }
        let has_decision = !tab.questions.is_empty()
            || tab
                .session
                .as_deref()
                .is_some_and(|s| self.waiting.iter().any(|(w, _)| w == s));
        if has_decision {
            Some(0)
        } else if tab.unseen == Some(Unseen::Failed) {
            Some(1)
        } else if tab.unseen == Some(Unseen::Done) {
            Some(2)
        } else {
            None
        }
    }

    /// Number of background session tabs waiting on a decision/question or with an unread finished turn.
    pub fn attention_count(&self) -> usize {
        self.tabs
            .iter()
            .enumerate()
            .filter(|(idx, tab)| self.tab_attention_priority(*idx, tab).is_some())
            .count()
    }

    /// Whether any background tab needing attention has a pending decision or failed turn.
    pub fn attention_urgent(&self) -> bool {
        self.tabs
            .iter()
            .enumerate()
            .any(|(idx, tab)| matches!(self.tab_attention_priority(idx, tab), Some(0 | 1)))
    }

    /// Highest-priority background tab index needing attention (pending decision first, then failed, then unread done).
    pub fn attention_target(&self) -> Option<usize> {
        self.tabs
            .iter()
            .enumerate()
            .filter_map(|(idx, tab)| {
                self.tab_attention_priority(idx, tab)
                    .map(|prio| (prio, idx))
            })
            .min_by_key(|&(prio, idx)| (prio, idx))
            .map(|(_, idx)| idx)
    }

    /// Jump immediately to the highest-priority background tab needing user input.
    pub fn jump_attention(&mut self) -> bool {
        if let Some(idx) = self.attention_target() {
            self.switch(idx);
            true
        } else {
            self.hint = Some("没有待处理的后台标签页".into());
            false
        }
    }

    pub fn sync_session_preview(&mut self) -> Option<(String, std::sync::Arc<()>)> {
        let Some(Popup::Picker(p)) = self.popups.last() else {
            return None;
        };
        if p.kind != PickerKind::Sessions {
            return None;
        }
        let target = p.current().map(|r| r.id.clone());
        if target == p.preview.target {
            return None;
        }
        let loaded = target
            .as_deref()
            .and_then(|id| self.showing(id))
            .is_some_and(|tab| tab.state_loaded || !tab.cells.is_empty());
        let Some(Popup::Picker(p)) = self.popups.last_mut() else {
            unreachable!()
        };
        let focused = p.preview.focused && target.is_some();
        *p.preview = popup::SessionPreview {
            focused,
            target: target.clone(),
            ..Default::default()
        };
        if loaded {
            return None;
        }
        Some((target?, p.preview.request.clone()))
    }

    pub fn finish_preview(
        &mut self,
        request: &std::sync::Arc<()>,
        result: Result<crate::rpc::types::SessionHistoryPageResult, String>,
    ) {
        let Some(Popup::Picker(p)) = self.popups.last_mut() else {
            return;
        };
        if !std::sync::Arc::ptr_eq(request, &p.preview.request) {
            return;
        }
        p.preview.history = Some(result.map(|page| {
            // Replay into a detached tab. Unlike board peeks, never dispatch Attach.
            let mut tab = Box::new(Tab::new(0, p.preview.target.clone(), None, None, None));
            tab.load(
                page.events
                    .into_iter()
                    .map(|e| Event {
                        seq: e.seq,
                        cursor: e.cursor,
                        at: e.at,
                        turn: e.turn_id,
                        kind: e.kind,
                        payload: e.payload,
                    })
                    .collect(),
            );
            tab
        }));
    }

    pub fn diagram_done(&mut self, result: DiagramResult) {
        if result.action == DiagramAction::Inline {
            match result.outcome {
                Ok(DiagramOutput::Preview(img_ref, image)) => {
                    self.pictures
                        .insert_rich(result.key, Some((img_ref, image)));
                }
                Ok(DiagramOutput::Dropped) => {
                    self.pictures.cancel_rich_asked(&result.key);
                }
                Ok(DiagramOutput::Saved(_)) | Err(_) => {
                    self.pictures.insert_rich(result.key, None);
                }
            }
            return;
        }
        let active_id = self.tabs[self.active].id;
        let Some(target) = self.find(result.tab) else {
            return;
        };
        let dark = !theme::is_light();
        let in_diagrams = matches!(
            target.popups.last(),
            Some(Popup::Pager(pager)) if matches!(&pager.source, PagerSource::Diagrams { .. })
        );
        match result.outcome {
            Ok(DiagramOutput::Saved(msg)) => {
                target.hint = Some(msg);
            }
            Ok(DiagramOutput::Preview(img_ref, image)) => {
                if active_id != result.tab {
                    return;
                }
                let matches_current = matches!(
                    target.popups.last(),
                    Some(Popup::Pager(pager))
                        if matches!(
                            &pager.source,
                            PagerSource::Diagrams { items, index, .. }
                                if items.get(*index).is_some_and(|item| {
                                    vector_diagram::render_key(&item.kind, &item.source, dark)
                                        == result.key
                                })
                        )
                );
                if matches_current {
                    target.hint = None;
                    self.pictures.insert(img_ref.sha256.clone(), Some(image));
                    self.pictures.open(img_ref);
                }
            }
            Ok(DiagramOutput::Dropped) => {}
            Err(err) => {
                if result.action != DiagramAction::Preview || in_diagrams {
                    target.hint = Some(err);
                }
            }
        }
    }

    /// The session picker is open and its rows were read again. The filter
    /// and the selected session stay.
    pub fn sessions_changed(&mut self, rows: Vec<PickerRow>) {
        let Some(Popup::Picker(picker)) = self.tabs[self.active].popups.last_mut() else {
            return;
        };
        if picker.kind != PickerKind::Sessions {
            return;
        }
        let current = picker.current().map(|row| row.id.clone());
        picker.rows = rows;
        let count = picker.visible().len();
        let selected = current.and_then(|id| picker.visible().iter().position(|row| row.id == id));
        picker.selected = selected
            .unwrap_or(picker.selected)
            .min(count.saturating_sub(1));
    }
}
