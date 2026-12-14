//! Terminal front end for the daemon. It only translates terminal input into
//! daemon requests and daemon frames into visible transcript state.

use crate::{
    Result,
    auth::{AuthCommand, AuthProvider, AuthStore, Status as AuthStatus},
    client,
    config::{Config, Options},
    history::{self, Event},
};
mod commands;
mod editor;
mod theme;
use crossterm::{
    event::{
        self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
        Event as TerminalEvent, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton,
        MouseEventKind,
    },
    execute,
};
use editor::PromptEditor;
use ratatui::{
    Frame,
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Clear, Paragraph, Wrap},
};
use ratatui_textarea::{TextArea, WrapMode};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    io,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, Sender},
    thread,
    time::Duration,
};

#[derive(Clone)]
struct WorkerConfig {
    workspace: PathBuf,
    state_dir: PathBuf,
    config_path: PathBuf,
    config_explicit: bool,
    model: Option<String>,
    base_url: Option<String>,
}

impl From<Config> for WorkerConfig {
    fn from(config: Config) -> Self {
        let model = config.model_explicit.then_some(config.model).flatten();
        Self {
            workspace: config.workspace,
            state_dir: config.state_dir,
            config_path: config.config_path,
            config_explicit: config.config_explicit,
            model,
            base_url: config.base_url_override,
        }
    }
}

enum WorkerMessage {
    Accepted {
        session: String,
        turn: Option<String>,
        model: Option<String>,
        effort: Option<String>,
    },
    Attached {
        turn: Option<String>,
        model: Option<String>,
        effort: Option<String>,
    },
    Selection {
        model: Option<String>,
        effort: Option<String>,
    },
    Event(Event),
    Delta(String),
    Confirmation {
        kind: ConfirmationKind,
        path: String,
        diff: String,
        reply: Sender<bool>,
    },
    Result(String),
    Failed(String),
    Notice(String),
    Idle,
}

enum TranscriptEntry {
    Message {
        label: String,
        text: String,
        color: Color,
        seq: Option<i64>,
    },
    Assistant {
        text: String,
        rendered: Option<(u16, Vec<Line<'static>>)>,
    },
    Tool {
        id: String,
        code: String,
        operations: Vec<String>,
        output: String,
        failed: bool,
        duration_ms: Option<u64>,
    },
}

#[derive(Clone, Copy)]
enum ConfirmationKind {
    Write,
    Revert,
}

struct Confirmation {
    kind: ConfirmationKind,
    path: String,
    diff: String,
    reply: Sender<bool>,
    scroll: usize,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum PickerKind {
    Sessions,
    Auth,
    Models,
}

struct PickerState {
    kind: PickerKind,
    selected: usize,
    query: String,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum InboxKind {
    Queue,
    Steer,
    Redirect,
}

/// One message the daemon holds for the session. Built only from inbox events.
#[derive(Clone)]
struct InboxItem {
    seq: i64,
    kind: InboxKind,
    text: String,
    /// The turn a steer or redirect was sent to.
    turn: Option<String>,
    /// A steer that entered its turn. It leaves when that turn ends.
    delivered: bool,
    /// A queued message the daemon will not start by itself any more.
    paused: bool,
}

enum InboxCommand {
    Steer(String),
    Redirect(String),
    Requeue(i64),
}

struct ModelOption {
    key: String,
    logged_in: bool,
    current: bool,
}

struct App {
    config: WorkerConfig,
    session: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    editor: PromptEditor,
    transcript: Vec<TranscriptEntry>,
    live: String,
    status: String,
    idle_status: String,
    inbox: Vec<InboxItem>,
    ended_turns: HashSet<String>,
    last_seq: i64,
    sessions: Vec<String>,
    command_index: usize,
    picker: Option<PickerState>,
    auth_providers: Vec<AuthProvider>,
    auth_statuses: Vec<AuthStatus>,
    models: Vec<ModelOption>,
    input_history: Vec<String>,
    history_index: Option<usize>,
    history_draft: String,
    active_turn: Option<String>,
    running: bool,
    error_pending: bool,
    cancelled_pending: bool,
    expanded_tools: HashSet<usize>,
    selected_tool: Option<usize>,
    scroll_tool: Option<usize>,
    tool_rows: Vec<(u16, usize)>,
    menu: Option<(Rect, usize)>,
    programs: std::collections::HashMap<String, String>,
    pending_confirmation: Option<Confirmation>,
    /// The text of the message echoed for a turn this terminal started, and its
    /// place in the transcript, until the daemon's `user_message` gives it a seq.
    pending_user: Option<(String, usize)>,
    last_turn_text: Option<String>,
    plain_result: bool,
    scroll_back: usize,
    receiver: Option<Receiver<WorkerMessage>>,
    sender: Option<Sender<WorkerMessage>>,
    auth_request: Option<AuthCommand>,
    dirty: bool,
    quit: bool,
}

impl App {
    fn new(config: Config, session: Option<String>) -> Self {
        let model = config.model.clone();
        let effort = config.effort.clone();
        let worker = WorkerConfig::from(config);
        let mut app = Self {
            config: worker,
            session: session.clone(),
            model,
            effort,
            editor: PromptEditor::new(text_area()),
            transcript: Vec::new(),
            live: String::new(),
            status: if session.is_some() {
                "loading session".into()
            } else {
                "ready".into()
            },
            idle_status: "ready".into(),
            inbox: Vec::new(),
            ended_turns: HashSet::new(),
            last_seq: 0,
            sessions: Vec::new(),
            command_index: 0,
            picker: None,
            auth_providers: Vec::new(),
            auth_statuses: Vec::new(),
            models: Vec::new(),
            input_history: Vec::new(),
            history_index: None,
            history_draft: String::new(),
            active_turn: None,
            running: false,
            error_pending: false,
            cancelled_pending: false,
            expanded_tools: HashSet::new(),
            selected_tool: None,
            scroll_tool: None,
            tool_rows: Vec::new(),
            menu: None,
            programs: Default::default(),
            pending_confirmation: None,
            pending_user: None,
            last_turn_text: None,
            plain_result: false,
            scroll_back: 0,
            receiver: None,
            sender: None,
            auth_request: None,
            dirty: true,
            quit: false,
        };
        let after = session
            .as_deref()
            .map(|id| app.load_history(id))
            .unwrap_or_default();
        app.attach(after);
        app
    }

    fn attach(&mut self, after: i64) {
        let Some(id) = self.session.clone() else {
            return;
        };
        match client::connect(&self.config.state_dir) {
            Ok(Some(_)) => self.start_attach(id, after),
            Ok(None) => {
                self.status = self.ready_status();
            }
            Err(error) => self.status = format!("offline · {error}"),
        }
    }

    fn load_history(&mut self, id: &str) -> i64 {
        self.transcript.clear();
        self.programs.clear();
        self.expanded_tools.clear();
        self.selected_tool = None;
        self.scroll_tool = None;
        self.live.clear();
        self.last_turn_text = None;
        self.inbox.clear();
        self.ended_turns.clear();
        self.last_seq = 0;
        match history::stored_config(&self.config.state_dir, id) {
            Ok(config) => {
                self.model = config.model.name.or_else(|| self.load_config().ok()?.model);
                self.effort = config.model.effort;
            }
            Err(error) => self.system(format!("session configuration: {error}")),
        }
        match history::read(&self.config.state_dir, id, 0) {
            Ok(events) => {
                let after = events.last().map_or(0, |event| event.seq);
                for event in events {
                    self.show_event(event);
                }
                after
            }
            Err(error) => {
                self.system(format!("history unavailable: {error}"));
                0
            }
        }
    }

    fn open_session_picker(&mut self) {
        match history::History::list(&self.config.workspace, &self.config.state_dir) {
            Ok(sessions) => {
                self.sessions = sessions;
                if self.sessions.is_empty() {
                    self.status = "no sessions in this workspace".into();
                    return;
                }
                let selected = self
                    .session
                    .as_ref()
                    .and_then(|id| self.sessions.iter().position(|candidate| candidate == id))
                    .unwrap_or(0);
                self.picker = Some(PickerState {
                    kind: PickerKind::Sessions,
                    selected,
                    query: String::new(),
                });
                self.status = format!("{} sessions in this workspace", self.sessions.len());
            }
            Err(error) => self.status = format!("sessions unavailable · {error}"),
        }
    }

    fn open_auth_picker(&mut self) {
        match self.load_config().and_then(|config| {
            let providers = config.auth_providers();
            let statuses = AuthStore::new(&config.config_path).statuses(&providers)?;
            Ok((providers, statuses))
        }) {
            Ok((providers, statuses)) => {
                self.auth_statuses = statuses;
                self.auth_providers = providers;
                self.picker = Some(PickerState {
                    kind: PickerKind::Auth,
                    selected: 0,
                    query: String::new(),
                });
                self.status = "select a provider to log in".into();
            }
            Err(error) => {
                self.error_pending = true;
                self.status = format!("auth providers unavailable · {error}");
            }
        }
    }

    fn open_model_picker(&mut self) -> Result<()> {
        if self.running {
            return Err("wait for the active turn to finish".into());
        }
        let config = self.load_config()?;
        let providers = config.auth_providers();
        let statuses = AuthStore::new(&config.config_path).statuses(&providers)?;
        let logged_in = providers
            .iter()
            .zip(&statuses)
            .filter(|(_, status)| matches!(status, AuthStatus::LoggedIn { .. }))
            .map(|(provider, _)| provider.id.clone())
            .collect::<HashSet<_>>();
        let current = self
            .model
            .as_deref()
            .and_then(|name| config.model_spec(name).ok())
            .map(|m| m.key)
            .unwrap_or_else(|| config.model_key.clone());
        let mut models = config
            .model_keys()
            .map(|key| {
                let provider = key.split_once('/').map_or(key, |(provider, _)| provider);
                ModelOption {
                    key: key.to_owned(),
                    logged_in: logged_in.contains(provider),
                    current: key == current,
                }
            })
            .collect::<Vec<_>>();
        if models.is_empty() {
            return Err("no models configured".into());
        }
        models.sort_by_key(|model| !model.logged_in);
        let selected = models.iter().position(|model| model.current).unwrap_or(0);
        self.models = models;
        self.picker = Some(PickerState {
            kind: PickerKind::Models,
            selected,
            query: String::new(),
        });
        self.status = "select a model · type to filter".into();
        Ok(())
    }

    fn switch_session(&mut self, id: String) {
        self.receiver = None;
        self.sender = None;
        self.pending_confirmation = None;
        self.session = Some(id.clone());
        self.active_turn = None;
        self.running = false;
        self.error_pending = false;
        self.cancelled_pending = false;
        self.pending_user = None;
        self.scroll_back = 0;
        self.picker = None;
        self.idle_status = "ready".into();
        self.status = format!("switching to {id}");
        let after = self.load_history(&id);
        self.attach(after);
    }

    fn start_attach(&mut self, session: String, after: i64) {
        let config = self.config.clone();
        let (tx, rx) = mpsc::channel();
        self.sender = Some(tx.clone());
        self.receiver = Some(rx);
        self.running = true;
        self.idle_status = "ready · attached".into();
        self.status = "attaching to daemon".into();
        thread::spawn(move || {
            if let Err(error) = attach_worker(config, session, after, tx.clone()) {
                let _ = tx.send(WorkerMessage::Failed(error.to_string()));
            }
            let _ = tx.send(WorkerMessage::Idle);
        });
    }

    fn run_loop(&mut self, terminal: &mut ratatui::DefaultTerminal) -> Result<()> {
        while !self.quit {
            if self.drain_worker() {
                self.dirty = true;
            }
            if self.dirty {
                terminal.draw(|frame| self.draw(frame))?;
                self.dirty = false;
            }
            if event::poll(Duration::from_millis(33))? {
                self.dirty |= self.drain_worker();
                self.dirty |= self.handle_terminal_event(event::read()?)?;
            }
            if let Some(command) = self.auth_request.take() {
                self.run_auth(terminal, command)?;
            }
        }
        Ok(())
    }

    fn drain_worker(&mut self) -> bool {
        let messages: Vec<_> = self
            .receiver
            .as_ref()
            .into_iter()
            .flat_map(|receiver| receiver.try_iter())
            .collect();
        let changed = !messages.is_empty();
        for message in messages {
            self.handle_worker(message);
        }
        changed
    }

    fn handle_worker(&mut self, message: WorkerMessage) {
        match message {
            WorkerMessage::Accepted {
                session,
                turn,
                model,
                effort,
            } => {
                if !session.is_empty() {
                    self.session = Some(session);
                }
                self.active_turn = turn.clone();
                self.model = model;
                self.effort = effort;
                self.status = match turn {
                    Some(turn) => format!("turn {turn} running"),
                    None => "turn running".into(),
                };
            }
            WorkerMessage::Attached {
                turn,
                model,
                effort,
            } => {
                self.running = turn.is_some();
                self.active_turn = turn;
                if model.is_some() {
                    self.model = model;
                }
                self.effort = effort;
                if self.running {
                    self.error_pending = false;
                    self.cancelled_pending = false;
                    self.status = "following an active turn · Esc cancels".into();
                } else if self.status == "attaching to daemon" || self.status == "loading session" {
                    self.status = self.ready_status();
                }
            }
            WorkerMessage::Selection { model, effort } => {
                self.model = model.or(self.model.take());
                self.effort = effort.or(self.effort.take());
            }
            WorkerMessage::Event(event) => {
                self.show_event(event);
            }
            WorkerMessage::Delta(delta) => {
                self.live.push_str(&delta);
            }
            WorkerMessage::Confirmation {
                kind,
                path,
                diff,
                reply,
            } => {
                self.pending_confirmation = Some(Confirmation {
                    kind,
                    path,
                    diff,
                    reply,
                    scroll: 0,
                });
                self.status = match kind {
                    ConfirmationKind::Write => "diff confirmation required",
                    ConfirmationKind::Revert => "revert confirmation required",
                }
                .into();
            }
            WorkerMessage::Result(text) => {
                self.live.clear();
                let duplicate = self.last_turn_text.as_deref() == Some(text.as_str());
                if !text.is_empty() && !duplicate {
                    if self.plain_result {
                        self.message("·", &text, theme::MUTED);
                    } else {
                        self.assistant(text.clone());
                    }
                }
                self.last_turn_text = None;
                self.plain_result = false;
            }
            WorkerMessage::Failed(error) => {
                self.live.clear();
                self.pending_confirmation = None;
                let cancelled = error == "turn cancelled";
                let pending = self.pending_count();
                self.error_pending = !cancelled;
                self.cancelled_pending = cancelled;
                let state = if cancelled {
                    "turn cancelled"
                } else {
                    "failed"
                };
                self.status = if pending > 0 {
                    format!("{state} · {pending} pending")
                } else {
                    state.into()
                };
                if !cancelled {
                    self.message("×", &error, theme::ERROR);
                }
                self.plain_result = false;
            }
            WorkerMessage::Notice(notice) => {
                self.status = "notice".into();
                self.message("!", &notice, theme::WARN);
            }
            WorkerMessage::Idle => {
                self.running = false;
                self.active_turn = None;
                self.pending_user = None;
                self.live.clear();
                self.pending_confirmation = None;
                self.last_turn_text = None;
                self.plain_result = false;
                if !self.error_pending && !self.cancelled_pending {
                    self.status = self.ready_status();
                }
                self.cancelled_pending = false;
            }
        }
    }

    fn handle_terminal_event(&mut self, event: TerminalEvent) -> Result<bool> {
        let changed = match event {
            TerminalEvent::Key(key) if key.kind != KeyEventKind::Release => {
                self.handle_key(key);
                true
            }
            TerminalEvent::Paste(text) => {
                if self.pending_confirmation.is_none() && self.picker.is_none() {
                    self.editor.textarea_mut().insert_str(normalize_paste(text));
                    self.history_index = None;
                    self.leave_tools();
                    true
                } else {
                    false
                }
            }
            TerminalEvent::Mouse(mouse) => self.mouse(mouse),
            TerminalEvent::Resize(_, _) => true,
            _ => false,
        };
        Ok(changed)
    }

    fn mouse(&mut self, mouse: event::MouseEvent) -> bool {
        let up = match mouse.kind {
            MouseEventKind::ScrollUp => Some(true),
            MouseEventKind::ScrollDown => Some(false),
            MouseEventKind::Down(MouseButton::Left) => None,
            _ => return false,
        };
        if self.pending_confirmation.is_some() {
            if let Some(up) = up {
                self.scroll_confirmation(3, up);
            }
            return up.is_some();
        }
        if let Some((rect, offset)) = self.menu {
            let inside = rect.contains((mouse.column, mouse.row).into());
            if inside || self.picker.is_some() {
                let key = if let Some(up) = up {
                    if up { KeyCode::Up } else { KeyCode::Down }
                } else if inside {
                    let index = offset + usize::from(mouse.row - rect.y);
                    if let Some(picker) = &mut self.picker {
                        picker.selected = index;
                    } else {
                        self.command_index = index;
                    }
                    KeyCode::Enter
                } else {
                    KeyCode::Esc
                };
                self.handle_key(KeyEvent::new(key, KeyModifiers::NONE));
                return true;
            }
        }
        if let Some(up) = up {
            self.scroll_transcript(3, up);
        } else if let Some(&(_, index)) = self.tool_rows.iter().find(|(row, _)| *row == mouse.row) {
            self.selected_tool = Some(index);
            self.toggle_selected_tool();
        } else {
            self.leave_tools();
        }
        true
    }

    fn leave_tools(&mut self) {
        if self.selected_tool.take().is_some() {
            self.scroll_tool = None;
            self.status = self.idle_status.clone();
        }
    }

    fn command_matches(&self) -> Vec<(&'static str, &'static str)> {
        match self.editor.textarea().lines() {
            [input] if !self.editor.is_full() && input.starts_with('/') => commands::matches(input),
            _ => Vec::new(),
        }
    }

    fn command_key(&mut self, key: KeyEvent) -> bool {
        let items = self.command_matches();
        if items.is_empty() || !key.modifiers.is_empty() {
            return false;
        }
        let index = self.command_index.min(items.len() - 1);
        match key.code {
            KeyCode::Up => self.command_index = index.checked_sub(1).unwrap_or(items.len() - 1),
            KeyCode::Down => self.command_index = (index + 1) % items.len(),
            KeyCode::Esc => {
                self.editor.textarea_mut().clear();
            }
            KeyCode::Tab | KeyCode::Enter => {
                let name = items[index].0;
                self.command_index = 0;
                if commands::takes_argument(name) {
                    self.set_input(format!("{name} "));
                } else {
                    self.set_input(name.to_owned());
                    if key.code == KeyCode::Enter {
                        self.submit();
                    }
                }
            }
            _ => {
                self.command_index = 0;
                return false;
            }
        }
        true
    }

    fn handle_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);

        if ctrl && key.code == KeyCode::Char('q') {
            self.quit = true;
            return;
        }
        if self.pending_confirmation.is_some() {
            self.handle_confirmation_key(key);
            return;
        }
        if self.picker.is_some() {
            self.handle_picker_key(key);
            return;
        }
        if self.command_key(key) {
            return;
        }
        if key.code == KeyCode::Char('c') && ctrl {
            if self.running {
                self.cancel();
            } else if !self.editor.textarea().is_empty() {
                self.editor.textarea_mut().clear();
                self.history_index = None;
            }
            return;
        }
        if key.code == KeyCode::Char('o') && ctrl {
            self.toggle_selected_tool();
            return;
        }
        if key.code == KeyCode::Char('p') && ctrl {
            self.open_session_picker();
            return;
        }
        if key.code == KeyCode::Char('z') && ctrl {
            self.take_back();
            return;
        }
        if key.code == KeyCode::Esc && self.selected_tool.is_some() {
            self.leave_tools();
            return;
        }
        if self.editor.handle_key(key) {
            self.leave_tools();
            return;
        }
        if key.code == KeyCode::Esc {
            if self.running {
                self.cancel();
            }
            return;
        }
        if self.selected_tool.is_some()
            && key.modifiers.is_empty()
            && self.editor.textarea().lines().len() == 1
        {
            match key.code {
                KeyCode::Up => {
                    self.move_tool_selection(true);
                    return;
                }
                KeyCode::Down => {
                    self.move_tool_selection(false);
                    return;
                }
                _ => {}
            }
        }
        if key.code == KeyCode::Enter && !alt && !shift && !ctrl {
            self.submit();
            return;
        }
        if (key.code == KeyCode::Enter && (alt || shift))
            || (key.code == KeyCode::Char('j') && ctrl)
        {
            self.leave_tools();
            self.editor.textarea_mut().insert_newline();
            self.history_index = None;
            return;
        }
        if key.code == KeyCode::PageUp {
            self.scroll_transcript(10, true);
            return;
        }
        if key.code == KeyCode::PageDown {
            self.scroll_transcript(10, false);
            return;
        }
        if key.code == KeyCode::End && ctrl {
            self.scroll_back = 0;
            return;
        }
        if key.code == KeyCode::Up && (alt || self.editor.textarea().cursor().0 == 0) {
            self.previous_history();
            return;
        }
        if key.code == KeyCode::Down
            && (alt
                || self.editor.textarea().cursor().0 + 1 == self.editor.textarea().lines().len())
        {
            self.next_history();
            return;
        }
        if self.editor.textarea_mut().input(key) {
            self.history_index = None;
            self.leave_tools();
        }
    }

    fn handle_confirmation_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if key.code == KeyCode::Char('c') && ctrl {
            let write = matches!(
                self.pending_confirmation.as_ref().map(|c| c.kind),
                Some(ConfirmationKind::Write)
            );
            self.answer_confirmation(false);
            if write {
                self.cancel();
            }
            return;
        }
        match key.code {
            KeyCode::Char('y' | 'Y') => self.answer_confirmation(true),
            KeyCode::Char('n' | 'N') | KeyCode::Esc => self.answer_confirmation(false),
            KeyCode::PageUp => self.scroll_confirmation(10, true),
            KeyCode::PageDown => self.scroll_confirmation(10, false),
            KeyCode::Up => self.scroll_confirmation(1, true),
            KeyCode::Down => self.scroll_confirmation(1, false),
            _ => {}
        }
    }

    fn answer_confirmation(&mut self, accepted: bool) {
        let Some(confirmation) = self.pending_confirmation.take() else {
            return;
        };
        let result = confirmation.reply.send(accepted);
        if result.is_ok() {
            self.status = if accepted {
                match confirmation.kind {
                    ConfirmationKind::Write => format!("accepted {}", confirmation.path),
                    ConfirmationKind::Revert => "accepted revert".into(),
                }
            } else {
                match confirmation.kind {
                    ConfirmationKind::Write => format!("rejected {}", confirmation.path),
                    ConfirmationKind::Revert => "rejected revert".into(),
                }
            };
        } else {
            self.status = "confirmation connection closed".into();
        }
    }

    fn scroll_confirmation(&mut self, amount: usize, up: bool) {
        let Some(confirmation) = &mut self.pending_confirmation else {
            return;
        };
        if up {
            confirmation.scroll = confirmation.scroll.saturating_sub(amount);
        } else {
            confirmation.scroll = confirmation.scroll.saturating_add(amount);
        }
    }

    fn handle_picker_key(&mut self, key: KeyEvent) {
        let Some(picker) = &mut self.picker else {
            return;
        };
        let models = || {
            self.models
                .iter()
                .filter(|model| model_filter_matches(&model.key, &picker.query))
        };
        let code = match (picker.kind, key.code) {
            (PickerKind::Auth | PickerKind::Sessions, KeyCode::Char('j')) => KeyCode::Down,
            (PickerKind::Auth | PickerKind::Sessions, KeyCode::Char('k')) => KeyCode::Up,
            (_, code) => code,
        };
        match code {
            KeyCode::Up => picker.selected = picker.selected.saturating_sub(1),
            KeyCode::Down => {
                let count = match picker.kind {
                    PickerKind::Sessions => self.sessions.len(),
                    PickerKind::Auth => self.auth_providers.len(),
                    PickerKind::Models => models().count(),
                };
                picker.selected = (picker.selected + 1).min(count.saturating_sub(1));
            }
            KeyCode::Enter => match picker.kind {
                PickerKind::Sessions => {
                    if let Some(session) = self.sessions.get(picker.selected) {
                        self.switch_session(session.clone());
                    }
                }
                PickerKind::Auth => {
                    let Some(provider) = self.auth_providers.get(picker.selected) else {
                        return;
                    };
                    self.auth_request = Some(AuthCommand::Login(provider.id.clone()));
                    self.picker = None;
                }
                PickerKind::Models => {
                    if let Some(model) = models().nth(picker.selected) {
                        let prompt = format!("/model {}", model.key);
                        self.picker = None;
                        // The selection belongs to a session: make one first.
                        if self.session.is_none() {
                            match self
                                .load_config()
                                .and_then(|config| crate::Session::create(&config))
                            {
                                Ok(session) => self.session = Some(session.id().to_owned()),
                                Err(error) => {
                                    self.status = error.to_string();
                                    return;
                                }
                            }
                        }
                        self.start_prompt(prompt);
                    }
                }
            },
            KeyCode::Esc => {
                self.picker = None;
                self.status = self.idle_status.clone();
            }
            KeyCode::Backspace if picker.kind == PickerKind::Models => {
                picker.query.pop();
                picker.selected = 0;
            }
            KeyCode::Char(ch)
                if picker.kind == PickerKind::Models
                    && !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                picker.query.push(ch.to_ascii_lowercase());
                picker.selected = 0;
            }
            _ => {}
        }
    }

    fn local_command(&mut self, prompt: &str) -> Result<bool> {
        match prompt {
            "/version" => self.system(concat!("praxis ", env!("CARGO_PKG_VERSION"))),
            "/doctor" | "/status" => self.system(
                crate::diagnostics::report(&self.load_config()?, self.session.as_deref()).text(),
            ),
            "/quit" | "/exit" => self.quit = true,
            "/model" | "/models" => self.open_model_picker()?,
            "/help" => self.set_input("/".into()),
            "/sessions" | "/resume" => self.open_session_picker(),
            "/cancel" => self.cancel(),
            "/auth" => self.open_auth_picker(),
            "/config" | "/trust" | "/mcp" | "/skills" | "/diff" => {
                self.system(crate::inspect::report(&self.load_config()?, &prompt[1..])?)
            }
            "/copy" => {
                let reply = self
                    .transcript
                    .iter()
                    .rev()
                    .find_map(|entry| match entry {
                        TranscriptEntry::Assistant { text, .. } => Some(text),
                        _ => None,
                    })
                    .ok_or("no assistant reply to copy")?;
                copy_text(reply)?;
                self.status = "copied last reply".into();
            }
            "/new" => *self = Self::new(self.load_config()?, None),
            "/usage" | "/context" => {
                let id = self.session.as_deref().ok_or("no active session")?;
                let view = crate::Session::read_only(&self.load_config()?, id)?;
                self.system(if prompt == "/usage" {
                    view.usage_report()?
                } else {
                    view.context_report()?
                });
            }
            "/effort" => {
                let effort = match self.session.as_deref() {
                    Some(id) => crate::Session::read_only(&self.load_config()?, id)?
                        .fixed()
                        .model
                        .effort
                        .clone(),
                    None => self.effort.clone(),
                };
                self.system(Config::effort_report(effort.as_deref()));
            }
            "/fork" | "/revert" => {
                if self.running && prompt == "/revert" {
                    return Err("wait for the active turn to finish".into());
                }
                let id = self.session.as_deref().ok_or("no active session")?;
                if prompt == "/fork" {
                    let fork = crate::Session::read_only(&self.load_config()?, id)?.fork()?;
                    self.switch_session(fork.clone());
                    self.status = format!("forked · {fork}");
                } else {
                    self.start_prompt(prompt.to_owned());
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn submit(&mut self) {
        self.leave_tools();
        let text = self.editor.textarea().lines().join("\n");
        let trimmed = text.trim();
        if trimmed.is_empty() {
            self.status = "input is empty".into();
            return;
        }
        self.editor.reset_size();
        if !trimmed.starts_with('/') && self.model.is_none() {
            self.open_auth_picker();
            return;
        }
        let inbox = match parse_inbox_command(&text) {
            Some(Ok(command)) => Some(command),
            Some(Err(error)) => {
                self.status = error.to_string();
                return;
            }
            None => {
                if let Err(error) = commands::parse(&text) {
                    self.status = error.to_string();
                    return;
                }
                None
            }
        };
        self.editor.textarea_mut().clear();
        self.history_index = None;
        self.command_index = 0;
        if let Some(command) = inbox {
            if let Err(error) = self.inbox_command(command) {
                self.status = error.to_string();
                self.set_input(text);
            }
            return;
        }
        match self.local_command(trimmed) {
            Ok(true) => return,
            Err(error) => {
                self.status = error.to_string();
                return;
            }
            Ok(false) => {}
        }
        if trimmed == "/login" {
            if self.running {
                self.status = "wait for the active turn before changing auth".into();
                return;
            }
            self.open_auth_picker();
            return;
        }
        if let Some(command) = AuthCommand::from_slash(trimmed) {
            if self.running {
                self.status = "wait for the active turn before changing auth".into();
                return;
            }
            let command = match command {
                Ok(command) => command,
                Err(error) => {
                    self.error_pending = true;
                    self.status = format!("auth error · {error}");
                    self.system(error.to_string());
                    return;
                }
            };
            self.auth_request = Some(command);
            self.status = format!("auth · {trimmed}");
            return;
        }
        self.record_input(&text);
        if !self.running {
            self.start_prompt(text);
            return;
        }
        let queued = if commands::parse(&text).is_ok_and(|input| input.is_message()) {
            self.queue_message(&text, None)
        } else {
            Err("wait for the active turn to finish".into())
        };
        if let Err(error) = queued {
            self.status = error.to_string();
            self.set_input(text);
        }
    }

    fn inbox_command(&mut self, command: InboxCommand) -> Result<()> {
        match command {
            InboxCommand::Requeue(seq) => {
                let text = self
                    .inbox
                    .iter()
                    .find(|item| item.seq == seq && !item.delivered)
                    .map(|item| item.text.clone())
                    .ok_or_else(|| format!("no pending message #{seq}"))?;
                self.queue_message(&text, Some(seq))
            }
            InboxCommand::Steer(text) => self.change_direction(true, text),
            InboxCommand::Redirect(text) => self.change_direction(false, text),
        }
    }

    /// `/steer` adds to the active turn, `/redirect` replaces it.
    fn change_direction(&mut self, steer: bool, text: String) -> Result<()> {
        let (session, turn) = self
            .session
            .clone()
            .zip(self.active_turn.clone())
            .ok_or("no active turn · send a message instead")?;
        let (op, expect) = if steer {
            ("steer", "steered")
        } else {
            ("redirect", "redirected")
        };
        let request = json!({"op": op, "session_id": session, "text": text, "turn_id": turn});
        let frame = daemon_request(&self.config.state_dir, &request, expect)?;
        let seq = frame["seq"].as_i64().unwrap_or_default();
        self.status = match (steer, frame["retained"] == true) {
            (true, true) => format!("steer #{seq} retained · the turn had closed its inbox"),
            (true, false) => format!("steer #{seq} sent"),
            (false, _) => format!("redirecting · #{seq}"),
        };
        Ok(())
    }

    /// Hand a message to the daemon. With `replaces` the daemon drops that
    /// pending message in the same write.
    fn queue_message(&mut self, text: &str, replaces: Option<i64>) -> Result<()> {
        let session = self.session.clone().ok_or("waiting for the session id")?;
        let mut request = json!({
            "op": "queue",
            "session_id": session,
            "text": text,
            "workspace": self.config.workspace.display().to_string(),
            "model": self.config.model,
            "base_url": self.config.base_url,
        });
        if self.config.config_explicit {
            request["config"] = json!(self.config.config_path.display().to_string());
        }
        if let Some(replaces) = replaces {
            request["replaces"] = json!(replaces);
        }
        let frame = daemon_request(&self.config.state_dir, &request, "queued")?;
        let seq = frame["seq"].as_i64().unwrap_or_default();
        if let Some(replaces) = replaces {
            self.inbox.retain(|item| item.seq != replaces);
        }
        if frame["turn_id"].is_string() {
            // The session was idle: the daemon started the turn at once.
            self.start_attach(session, self.last_seq);
            return Ok(());
        }
        self.add_inbox(InboxItem {
            seq,
            kind: InboxKind::Queue,
            text: text.to_owned(),
            turn: None,
            delivered: false,
            paused: false,
        });
        self.status = format!("queued · #{seq}");
        Ok(())
    }

    /// Give the newest queued message back to the draft.
    fn take_back(&mut self) {
        let Some(item) = self
            .inbox
            .iter()
            .rev()
            .find(|item| item.kind == InboxKind::Queue)
            .cloned()
        else {
            self.status = "no queued message to take back".into();
            return;
        };
        let Some(session) = self.session.clone() else {
            return;
        };
        let request = json!({
            "op": "dismiss",
            "session_id": session,
            "seq": item.seq,
            "workspace": self.config.workspace.display().to_string(),
        });
        match daemon_request(&self.config.state_dir, &request, "dismissed") {
            Ok(_) => {
                self.inbox.retain(|other| other.seq != item.seq);
                let draft = self.editor.textarea().lines().join("\n");
                let text = if draft.trim().is_empty() {
                    item.text
                } else {
                    format!("{}\n\n{draft}", item.text)
                };
                self.set_input(text);
                self.history_index = None;
                self.status = format!("#{} taken back into the draft", item.seq);
            }
            Err(error) if error.to_string().contains("already delivered") => {
                self.status = format!("#{} already delivered · the model has it", item.seq);
            }
            Err(error) => self.status = error.to_string(),
        }
    }

    fn add_inbox(&mut self, item: InboxItem) {
        if self.inbox.iter().all(|other| other.seq != item.seq) {
            self.inbox.push(item);
        }
    }

    fn pending_count(&self) -> usize {
        self.inbox.iter().filter(|item| !item.delivered).count()
    }

    fn ready_status(&self) -> String {
        match self.pending_count() {
            0 => self.idle_status.clone(),
            count => format!("{} · {count} pending", self.idle_status),
        }
    }

    fn start_prompt(&mut self, prompt: String) {
        self.plain_result =
            prompt == "/revert" || !commands::parse(&prompt).is_ok_and(|input| input.is_message());
        self.pending_user = None;
        if !self.plain_result {
            self.message("›", &prompt, theme::VIOLET);
            self.pending_user = Some((prompt.clone(), self.transcript.len() - 1));
        }
        self.running = true;
        self.error_pending = false;
        self.active_turn = None;
        self.idle_status = "ready".into();
        self.status = "working".into();
        self.scroll_back = 0;

        let (tx, rx) = mpsc::channel();
        self.sender = Some(tx.clone());
        self.receiver = Some(rx);
        let mut config = self.config.clone();
        if self.session.is_none() {
            config.model = self.model.clone();
        }
        let session = self.session.clone();
        let after = self.last_seq;
        thread::spawn(move || {
            if let Err(error) = run_worker(config, session, prompt, after, tx.clone()) {
                let _ = tx.send(WorkerMessage::Failed(error.to_string()));
            }
            let _ = tx.send(WorkerMessage::Idle);
        });
    }

    fn run_auth(
        &mut self,
        terminal: &mut ratatui::DefaultTerminal,
        command: AuthCommand,
    ) -> Result<()> {
        let config = self.load_config()?;
        let store = AuthStore::new(&config.config_path);
        let providers = config.auth_providers();
        let login = match &command {
            AuthCommand::Login(id) => providers.iter().find(|p| &p.id == id),
            _ => None,
        };
        let show_report = matches!(command, AuthCommand::Status);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        if login.is_some() {
            execute!(io::stdout(), DisableMouseCapture, DisableBracketedPaste)?;
            ratatui::try_restore()?;
        }
        let outcome = runtime.block_on(command.execute(&store, &providers));
        if login.is_some() {
            *terminal = ratatui::try_init()?;
            execute!(io::stdout(), EnableMouseCapture, EnableBracketedPaste)?;
        }
        self.dirty = true;
        self.error_pending = false;
        match outcome {
            Ok(report) if show_report => {
                self.system(report);
                self.status = self.idle_status.clone();
            }
            Ok(report) => {
                if let Some(provider) = login {
                    if self.model.is_none()
                        && let Some(model) = &provider.default_model
                    {
                        let key = format!("{}/{model}", provider.id);
                        if let Some(id) = self.session.as_deref() {
                            let selected = Config::load(Options {
                                model: Some(key.clone()),
                                ..self.options()
                            })?;
                            if let Err(error) = crate::Session::resume(&selected, id) {
                                self.error_pending = true;
                                self.status = format!("Signed in · {error}");
                                return Ok(());
                            }
                        }
                        self.model = Some(key);
                    }
                    self.status = format!("{} connected", provider.label);
                } else {
                    if self.session.is_none() {
                        self.model = self.load_config()?.model;
                    }
                    self.status = report;
                }
            }
            Err(error) => {
                self.error_pending = true;
                self.status = error.to_string();
            }
        }
        Ok(())
    }

    fn load_config(&self) -> Result<Config> {
        Config::load(self.options())
    }

    fn options(&self) -> Options {
        Options {
            workspace: Some(self.config.workspace.clone()),
            config: self
                .config
                .config_explicit
                .then(|| self.config.config_path.clone()),
            state_dir: Some(self.config.state_dir.clone()),
            model: self.config.model.clone(),
            effort: None,
            base_url: self.config.base_url.clone(),
        }
    }

    fn cancel(&mut self) {
        let (Some(session), Some(turn)) = (self.session.clone(), self.active_turn.clone()) else {
            self.status = "waiting for the active turn id".into();
            return;
        };
        let state = self.config.state_dir.clone();
        let Some(tx) = self.sender.clone() else {
            return;
        };
        self.status = format!("cancelling {turn}");
        thread::spawn(move || {
            if let Err(error) = client::cancel_turn(&state, &session, Some(&turn)) {
                let _ = tx.send(WorkerMessage::Notice(format!("cancel failed: {error}")));
            }
        });
    }

    fn previous_history(&mut self) {
        if self.input_history.is_empty() {
            return;
        }
        let index = match self.history_index {
            Some(index) => index.saturating_sub(1),
            None => {
                self.history_draft = self.editor.textarea().lines().join("\n");
                self.input_history.len() - 1
            }
        };
        self.history_index = Some(index);
        self.set_input(self.input_history[index].clone());
    }

    fn next_history(&mut self) {
        let Some(index) = self.history_index else {
            return;
        };
        if index + 1 < self.input_history.len() {
            self.history_index = Some(index + 1);
            self.set_input(self.input_history[index + 1].clone());
        } else {
            self.history_index = None;
            let draft = std::mem::take(&mut self.history_draft);
            self.set_input(draft);
        }
    }

    fn set_input(&mut self, text: String) {
        let expanded = self.editor.is_expanded();
        let full = self.editor.is_full();
        let textarea = self.editor.textarea_mut();
        *textarea = TextArea::from(text.split('\n'));
        configure_textarea(textarea, 80, expanded, full);
        textarea.move_cursor(ratatui_textarea::CursorMove::Bottom);
        textarea.move_cursor(ratatui_textarea::CursorMove::End);
    }

    fn record_input(&mut self, prompt: &str) {
        if !prompt.trim().is_empty() && self.input_history.last().is_none_or(|last| last != prompt)
        {
            self.input_history.push(prompt.to_owned());
        }
    }

    fn show_event(&mut self, event: Event) {
        self.last_seq = self.last_seq.max(event.seq);
        self.track_inbox(&event);
        // A subscriber that follows a chain of turns gets no `result` frame
        // between them, so the committed end of a turn also ends its stream.
        if matches!(
            event.kind.as_str(),
            "turn_finished" | "turn_cancelled" | "turn_failed"
        ) {
            self.live.clear();
        }
        match event.kind.as_str() {
            "user_message" => {
                let text = event.payload["content"].as_str().unwrap_or_default();
                let echoed = match &self.pending_user {
                    Some((pending, index)) if pending == text => Some(*index),
                    _ => None,
                };
                if let Some(index) = echoed {
                    self.pending_user = None;
                    if let Some(TranscriptEntry::Message { seq, .. }) =
                        self.transcript.get_mut(index)
                    {
                        *seq = Some(event.seq);
                    }
                } else if !text.is_empty() && !Self::is_refine_request(text) {
                    self.transcript.push(TranscriptEntry::Message {
                        label: "›".into(),
                        text: text.to_owned(),
                        color: theme::VIOLET,
                        seq: Some(event.seq),
                    });
                }
                if !Self::is_refine_request(text) {
                    self.record_input(text);
                }
            }
            "turn_finished" => {
                let text = event.payload["text"].as_str().unwrap_or_default();
                if !text.is_empty() {
                    self.assistant(text.to_owned());
                    self.last_turn_text = Some(text.to_owned());
                }
            }
            "model_output" => {
                for call in event.payload.as_array().into_iter().flatten() {
                    if let (Some(id), Some(args)) =
                        (call["call_id"].as_str(), call["arguments"].as_str())
                        && let Ok(program) = serde_json::from_str::<crate::agent::Execute>(args)
                    {
                        self.programs.insert(id.to_owned(), program.command);
                    }
                }
            }
            "execution_finished" => {
                let payload = &event.payload;
                let code = self
                    .programs
                    .remove(payload["call_id"].as_str().unwrap_or_default())
                    .unwrap_or_default();
                let operations = payload["operations"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|op| {
                        let label = if op["method"] == "python" {
                            "Python"
                        } else {
                            "Shell"
                        };
                        format!("{label}  {}", op["target"].as_str().unwrap_or_default())
                            .trim_end()
                            .to_owned()
                    })
                    .collect();
                let raw = history::output_text(payload);
                let value = serde_json::from_str::<Value>(&raw).unwrap_or(Value::String(raw));
                let failed = value["timedOut"] == true
                    || payload["unknown"] == true
                    || payload.get("error").is_some()
                    || value["exitCode"].as_i64().is_some_and(|code| code != 0);
                let output = match value["output"].as_str() {
                    Some(text) => match serde_json::from_str::<Value>(text) {
                        Ok(v) if v["taskId"].is_string() && v.as_object().unwrap().len() <= 2 => {
                            format!("Task ID  {}", v["taskId"].as_str().unwrap())
                        }
                        _ => text.to_owned(),
                    },
                    None => serde_json::to_string_pretty(&value).unwrap(),
                };
                self.transcript.push(TranscriptEntry::Tool {
                    id: payload["execution_id"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                    code,
                    operations,
                    output,
                    failed,
                    duration_ms: payload["duration_ms"].as_u64(),
                });
            }
            "turn_cancelled" => {
                self.system("turn cancelled");
            }
            "context_compact" => self.system("context compacted"),
            "workspace_snapshot_unavailable" => {
                let error = event.payload["error"].as_str().unwrap_or_default();
                self.system(format!("workspace snapshot unavailable · {error}"));
            }
            _ => {}
        }
    }

    /// Keep the pending messages in step with the daemon's inbox events.
    fn track_inbox(&mut self, event: &Event) {
        let payload = &event.payload;
        match event.kind.as_str() {
            "inbox_queued" | "inbox_steered" | "inbox_redirected" => {
                let kind = match event.kind.as_str() {
                    "inbox_queued" => InboxKind::Queue,
                    "inbox_steered" => InboxKind::Steer,
                    _ => InboxKind::Redirect,
                };
                if kind == InboxKind::Redirect {
                    self.pause_queue();
                }
                self.add_inbox(InboxItem {
                    seq: event.seq,
                    kind,
                    text: payload["text"].as_str().unwrap_or_default().to_owned(),
                    turn: payload["target_turn"].as_str().map(str::to_owned),
                    delivered: false,
                    paused: false,
                });
            }
            "inbox_dismissed" => {
                let seq = payload["source_seq"].as_i64();
                self.inbox.retain(|item| Some(item.seq) != seq);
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
            }
            "turn_finished" | "turn_cancelled" | "turn_failed" => {
                if event.kind != "turn_finished" {
                    self.pause_queue();
                }
                self.inbox
                    .retain(|item| !(item.delivered && item.turn.as_deref() == Some(&event.turn)));
                self.ended_turns.insert(event.turn.clone());
            }
            _ => {}
        }
    }

    /// Cancel, failure and redirect leave the queued messages with the daemon
    /// but it no longer starts them.
    fn pause_queue(&mut self) {
        for item in &mut self.inbox {
            item.paused |= item.kind == InboxKind::Queue;
        }
    }

    fn is_refine_request(text: &str) -> bool {
        text.starts_with("Refine the project memory of this session.")
            || text.starts_with("Refine the global memory of this session.")
    }

    fn message(&mut self, label: &str, text: &str, color: Color) {
        self.transcript.push(TranscriptEntry::Message {
            label: label.to_owned(),
            text: text.to_owned(),
            color,
            seq: None,
        });
    }

    fn assistant(&mut self, text: String) {
        self.transcript.push(TranscriptEntry::Assistant {
            text,
            rendered: None,
        });
    }

    fn message_lines(
        label: &str,
        text: &str,
        color: Color,
        seq: Option<i64>,
    ) -> Vec<Line<'static>> {
        let style = Style::default().fg(color).add_modifier(Modifier::BOLD);
        let mut lines = text.lines();
        let mut first = Line::from(vec![
            Span::styled(format!("{label} "), style),
            Span::raw(lines.next().unwrap_or_default().to_owned()),
        ]);
        if let Some(seq) = seq {
            first.push_span(Span::styled(format!("  #{seq}"), theme::MUTED));
        }
        let mut output = vec![first];
        output.extend(lines.map(|line| Line::raw(line.to_owned())));
        output.push(Line::default());
        output
    }

    fn system(&mut self, text: impl AsRef<str>) {
        self.message("·", text.as_ref(), theme::MUTED);
    }

    fn scroll_transcript(&mut self, amount: usize, up: bool) {
        if up {
            self.scroll_back = self.scroll_back.saturating_add(amount);
        } else {
            self.scroll_back = self.scroll_back.saturating_sub(amount);
        }
    }

    fn toggle_selected_tool(&mut self) {
        let tools = self.tool_entry_indices();
        let Some(last) = tools.last().copied() else {
            self.status = "no tool results in transcript".into();
            return;
        };
        let selected = self.selected_tool.unwrap_or(last);
        let expanded = if self.expanded_tools.remove(&selected) {
            false
        } else {
            self.expanded_tools.insert(selected);
            true
        };
        let position = tools
            .iter()
            .position(|candidate| *candidate == selected)
            .unwrap_or_default()
            .saturating_add(1);
        self.selected_tool = Some(selected);
        self.scroll_tool = Some(selected);
        self.status = format!(
            "tool {position}/{} {} · ↑/↓ choose · Ctrl+O toggle · Esc close",
            tools.len(),
            if expanded { "expanded" } else { "collapsed" }
        );
    }

    fn move_tool_selection(&mut self, up: bool) {
        let tools = self.tool_entry_indices();
        let current = self
            .selected_tool
            .and_then(|selected| tools.iter().position(|candidate| *candidate == selected))
            .unwrap_or_else(|| tools.len().saturating_sub(1));
        let next = if up {
            current.saturating_sub(1)
        } else {
            current.saturating_add(1).min(tools.len().saturating_sub(1))
        };
        let selected = tools[next];
        self.selected_tool = Some(selected);
        self.scroll_tool = Some(selected);
        self.status = format!(
            "tool {}/{} {} · ↑/↓ choose · Ctrl+O toggle · Esc close",
            next.saturating_add(1),
            tools.len(),
            if self.expanded_tools.contains(&selected) {
                "expanded"
            } else {
                "collapsed"
            }
        );
    }

    fn tool_entry_indices(&self) -> Vec<usize> {
        self.transcript
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| {
                matches!(entry, TranscriptEntry::Tool { .. }).then_some(index)
            })
            .collect()
    }

    fn draw(&mut self, frame: &mut Frame) {
        self.tool_rows.clear();
        self.menu = None;
        let area = frame.area();
        frame
            .buffer_mut()
            .set_style(area, Style::default().bg(theme::BG).fg(theme::TEXT));
        if self.editor.is_full() {
            configure_textarea(self.editor.textarea_mut(), area.width, true, true);
            frame.render_widget(self.editor.textarea(), area);
            self.draw_picker(frame, area);
            self.draw_confirmation(frame, area);
            return;
        }
        let queue_height = if self.inbox.is_empty() {
            0
        } else {
            (self.inbox.len() as u16 + 2).clamp(3, 6)
        };
        let editor_capacity = Rect {
            height: area.height.saturating_sub(2 + queue_height),
            ..area
        };
        let input_height = self.editor.height(editor_capacity);
        let mut constraints = vec![Constraint::Length(1), Constraint::Fill(1)];
        if queue_height > 0 {
            constraints.push(Constraint::Length(queue_height));
        }
        constraints.push(Constraint::Length(1));
        constraints.push(Constraint::Length(input_height));
        let areas = Layout::default()
            .direction(Direction::Vertical)
            .constraints(constraints)
            .split(area);

        self.draw_header(frame, areas[0]);
        let transcript_area = areas[1];
        self.draw_transcript(frame, transcript_area);
        let mut index = 2;
        if queue_height > 0 {
            let rows = self
                .inbox
                .iter()
                .map(|item| {
                    let first = item.text.lines().next().unwrap_or_default();
                    format!("#{:<5}{:<16}{first}", item.seq, self.inbox_state(item))
                })
                .collect::<Vec<_>>()
                .join("\n");
            frame.render_widget(
                Paragraph::new(rows).block(
                    Block::bordered()
                        .border_type(ratatui::widgets::BorderType::Rounded)
                        .border_style(Style::default().fg(theme::EDGE))
                        .title(format!(" Pending · {} ", self.inbox.len()))
                        .title_bottom(" Ctrl+Z takes back the last queued · /requeue <seq> "),
                ),
                areas[index],
            );
            index += 1;
        }
        self.draw_status_bar(frame, areas[index]);
        index += 1;
        let prompt_area = areas[index];
        let expanded = self.editor.is_expanded();
        configure_textarea(
            self.editor.textarea_mut(),
            prompt_area.width,
            expanded,
            false,
        );
        frame.render_widget(self.editor.textarea(), prompt_area);
        let items = self.command_matches();
        if !items.is_empty() {
            self.menu = Some(commands::draw(
                frame,
                Rect {
                    height: prompt_area.y - area.y,
                    ..area
                },
                &items,
                self.command_index.min(items.len() - 1),
            ));
        }
        self.draw_picker(frame, area);
        self.draw_confirmation(frame, area);
    }

    fn inbox_state(&self, item: &InboxItem) -> &'static str {
        match item.kind {
            InboxKind::Queue if item.paused => "paused",
            InboxKind::Queue => "queued",
            InboxKind::Redirect => "redirect pending",
            InboxKind::Steer if item.delivered => "steer delivered",
            InboxKind::Steer
                if item
                    .turn
                    .as_ref()
                    .is_some_and(|turn| self.ended_turns.contains(turn)) =>
            {
                "steer retained"
            }
            InboxKind::Steer => "steer pending",
        }
    }

    fn draw_header(&self, frame: &mut Frame, area: Rect) {
        let workspace = self
            .config
            .workspace
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        let mut left = Line::from(vec![
            Span::styled(
                " ◈ Praxis ",
                Style::default()
                    .fg(theme::INK)
                    .bg(theme::ACCENT)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("  /  ", theme::MUTED),
            Span::styled(workspace, theme::TEXT),
        ]);
        let mut right = Line::from(Span::styled(
            self.model.as_deref().unwrap_or("No model selected"),
            theme::VIOLET,
        ));
        if let Some(effort) = &self.effort {
            right.push_span(Span::styled(format!(" · {effort}"), theme::MUTED));
        }
        let width = usize::from(area.width);
        if left.width() + right.width() + 3 <= width {
            left.push_span(Span::raw(
                " ".repeat(width - left.width() - right.width() - 2),
            ));
            left.spans.extend(right.spans);
        }
        frame.render_widget(
            Paragraph::new(left).style(Style::default().bg(theme::PANEL)),
            area,
        );
    }

    fn draw_status_bar(&self, frame: &mut Frame, area: Rect) {
        let color = if self.error_pending {
            theme::ERROR
        } else if self.running {
            theme::WARN
        } else {
            theme::OK
        };
        let mut line = Line::from(vec![
            Span::styled(" ● ", color),
            Span::styled(self.status.as_str(), Style::default().fg(color)),
        ]);
        let mut hints = Line::default();
        for (key, action) in [
            if self.running {
                ("Esc", "cancel")
            } else {
                ("^E", "edit")
            },
            ("^P", "sessions"),
            ("^O", "tools"),
            ("^Q", "quit"),
        ] {
            let hint = format!(" {action}  ");
            if line.width() + hints.width() + key.len() + hint.len() + 2 > usize::from(area.width) {
                break;
            }
            hints.push_span(Span::styled(key, theme::ACCENT));
            hints.push_span(Span::styled(hint, theme::MUTED));
        }
        line.push_span(Span::raw(" ".repeat(
            usize::from(area.width).saturating_sub(line.width() + hints.width()),
        )));
        line.spans.extend(hints.spans);
        frame.render_widget(line, area);
    }

    fn draw_transcript(&mut self, frame: &mut Frame, area: Rect) {
        let content_width = area.width.saturating_sub(2).max(1);
        let (mut lines, tool_lines) = self.transcript_lines(content_width);
        if !self.live.is_empty() {
            lines.extend(Self::assistant_lines(&self.live, content_width));
        }
        let block = Block::default().padding(ratatui::widgets::Padding::horizontal(1));
        if lines.is_empty() {
            self.draw_empty_state(frame, block.inner(area));
            return;
        }
        let mut rows = Vec::new();
        let mut previous = 0;
        let mut top = 0;
        for (index, start, end) in tool_lines {
            let height = |range: &[Line<'_>]| {
                Paragraph::new(range)
                    .wrap(Wrap { trim: false })
                    .line_count(content_width)
            };
            if previous < start {
                top += height(&lines[previous..start]);
            }
            let bottom = top + height(&lines[start..end]);
            rows.push((index, top, bottom));
            previous = end;
            top = bottom;
        }
        let paragraph = Paragraph::new(lines).wrap(Wrap { trim: false });
        let total = paragraph.line_count(content_width);
        let visible = usize::from(area.height);
        let max_scroll = total.saturating_sub(visible);
        self.scroll_back = self.scroll_back.min(max_scroll);
        if let Some(&(_, selected_top, selected_bottom)) =
            rows.iter().find(|(i, _, _)| Some(*i) == self.scroll_tool)
        {
            let viewport_top = max_scroll.saturating_sub(self.scroll_back);
            if selected_top < viewport_top {
                self.scroll_back = max_scroll.saturating_sub(selected_top);
            } else if selected_bottom > viewport_top.saturating_add(visible) {
                let target_top = selected_bottom.saturating_sub(visible).min(selected_top);
                self.scroll_back = max_scroll.saturating_sub(target_top);
            }
            self.scroll_tool = None;
        }
        let offset = max_scroll.saturating_sub(self.scroll_back);
        self.tool_rows.extend(
            rows.into_iter()
                .filter(|(_, top, _)| (offset..offset + visible).contains(top))
                .map(|(index, top, _)| (area.y + (top - offset) as u16, index)),
        );
        frame.render_widget(
            paragraph
                .block(block)
                .scroll((u16::try_from(offset).unwrap_or(u16::MAX), 0)),
            area,
        );
    }

    fn draw_empty_state(&self, frame: &mut Frame, area: Rect) {
        let mut lines = Vec::new();
        if area.height >= 8 && area.width >= 31 {
            for (row, color) in [
                ("█▀▀▄ █▀▀▄ █▀▀█ █  █ █ █▀▀", theme::ACCENT),
                ("█▄▄▀ █▄▄▀ █▄▄█  ██  █ ▀▀▄", theme::SKY),
                ("█    █  █ █  █ █  █ █ ▄▄█", theme::VIOLET),
            ] {
                lines.push(Line::styled(row, color));
            }
            lines.push(Line::default());
        }
        let actions = [
            ("/login", "Connect an account"),
            ("/models", "Browse models"),
            ("^P", "Resume a session"),
        ];
        for (key, label) in actions {
            lines.push(Line::from(vec![
                Span::styled(format!("{key:<10}"), theme::ACCENT),
                Span::styled(format!("{label:<18}"), theme::TEXT),
            ]));
        }
        let height = area.height.min(lines.len() as u16);
        let content = Rect {
            y: area.y + (area.height - height) / 2,
            height,
            ..area
        };
        frame.render_widget(Paragraph::new(lines).alignment(Alignment::Center), content);
    }

    fn transcript_lines(&mut self, width: u16) -> (Vec<Line<'static>>, Vec<(usize, usize, usize)>) {
        let mut lines = Vec::new();
        let mut tool_lines = Vec::new();
        let selected_tool = self.selected_tool;
        let expanded_tools = &self.expanded_tools;
        for (index, entry) in self.transcript.iter_mut().enumerate() {
            match entry {
                TranscriptEntry::Message {
                    label,
                    text,
                    color,
                    seq,
                } => {
                    lines.extend(Self::message_lines(label, text, *color, *seq));
                }
                TranscriptEntry::Assistant { text, rendered } => {
                    if rendered
                        .as_ref()
                        .is_none_or(|(cached_width, _)| *cached_width != width)
                    {
                        *rendered = Some((width, Self::assistant_lines(text, width)));
                    }
                    if let Some((_, rendered)) = rendered {
                        lines.extend(rendered.iter().cloned());
                    }
                }
                TranscriptEntry::Tool {
                    id,
                    code,
                    operations,
                    output,
                    failed,
                    duration_ms,
                } => {
                    let start = lines.len();
                    let expanded = expanded_tools.contains(&index);
                    let title = operations.first().map(String::as_str).unwrap_or("Shell");
                    let more = if operations.len() > 1 {
                        format!("  +{}", operations.len() - 1)
                    } else {
                        String::new()
                    };
                    let duration = match duration_ms {
                        Some(ms) if *ms >= 1000 => format!("  {:.1} s", *ms as f64 / 1000.0),
                        Some(ms) => format!("  {ms} ms"),
                        None => String::new(),
                    };
                    let marker = if expanded { "▾" } else { "▸" };
                    let mut title = title.to_string();
                    let room = usize::from(width).saturating_sub(6 + duration.len() + more.len());
                    if Line::raw(&title).width() > room {
                        let mut used = 0;
                        title = title
                            .chars()
                            .take_while(|c| {
                                used += Line::raw(c.to_string()).width();
                                used < room
                            })
                            .collect();
                        title.push('…');
                    }
                    let mut header = Line::from(vec![
                        Span::styled(
                            if *failed { " ✕ " } else { " ✓ " },
                            if *failed { theme::ERROR } else { theme::OK },
                        ),
                        Span::styled(format!("{marker} {title}"), theme::TEXT),
                        Span::styled(more, theme::SKY),
                        Span::styled(duration, theme::MUTED),
                    ]);
                    if selected_tool == Some(index) {
                        header = header.style(
                            Style::default()
                                .bg(theme::SELECT)
                                .add_modifier(Modifier::BOLD),
                        );
                    }
                    lines.push(header);
                    if expanded {
                        if !operations.is_empty() {
                            lines.push(Line::styled(format!("   Actions · {id}"), theme::ACCENT));
                            lines.extend(
                                operations
                                    .iter()
                                    .map(|op| Line::styled(format!("   │ {op}"), theme::TEXT)),
                            );
                        }
                        if !code.is_empty() {
                            lines.push(Line::styled("   Command", theme::SKY));
                            lines
                                .extend(code.lines().map(|line| {
                                    Line::styled(format!("   │ {line}"), theme::MUTED)
                                }));
                        }
                        lines.push(Line::styled(
                            if *failed { "   Error" } else { "   Result" },
                            if *failed { theme::ERROR } else { theme::ACCENT },
                        ));
                        if output.is_empty() {
                            lines.push(Line::styled("   │ No output", theme::MUTED));
                        }
                        lines.extend(output.lines().map(|line| {
                            Line::styled(
                                format!("   │ {line}"),
                                Style::default()
                                    .fg(theme::output_color(line))
                                    .bg(theme::PANEL),
                            )
                        }));
                        lines.push(Line::default());
                    }
                    tool_lines.push((index, start, lines.len()));
                }
            }
        }
        (lines, tool_lines)
    }

    fn assistant_lines(text: &str, width: u16) -> Vec<Line<'static>> {
        let mut lines = vec![Line::styled(
            "◆ Praxis",
            Style::default()
                .fg(theme::ACCENT)
                .add_modifier(Modifier::BOLD),
        )];
        lines.extend(markdown_lines(text, width));
        lines.push(Line::default());
        lines
    }

    fn draw_picker(&mut self, frame: &mut Frame, area: Rect) {
        let Some(picker) = &self.picker else {
            return;
        };
        let (title, rows): (_, Vec<Line<'static>>) = match picker.kind {
            PickerKind::Auth => (
                "Login",
                self.auth_providers
                    .iter()
                    .zip(&self.auth_statuses)
                    .map(|(provider, status)| {
                        let dot = match status {
                            AuthStatus::LoggedIn { .. } => Span::styled("● ", theme::OK),
                            AuthStatus::LoggedOut => Span::styled("○ ", theme::MUTED),
                        };
                        Line::from(vec![
                            dot,
                            Span::styled(format!("{:<7}", provider.method.label()), theme::ACCENT),
                            Span::raw(provider.label.clone()),
                        ])
                    })
                    .collect(),
            ),
            PickerKind::Sessions => (
                "Sessions",
                self.sessions
                    .iter()
                    .map(|id| Line::raw(id.clone()))
                    .collect(),
            ),
            PickerKind::Models => (
                "Models",
                self.models
                    .iter()
                    .filter(|model| model_filter_matches(&model.key, &picker.query))
                    .map(|model| {
                        let mut row = Line::from(vec![
                            Span::styled(
                                if model.logged_in { "● " } else { "○ " },
                                if model.logged_in {
                                    theme::OK
                                } else {
                                    theme::MUTED
                                },
                            ),
                            Span::raw(model.key.clone()),
                        ]);
                        if model.current {
                            row.push_span(Span::styled("  current", theme::VIOLET));
                        }
                        row
                    })
                    .collect(),
            ),
        };
        let selected = picker.selected;
        let popup = area.centered(
            Constraint::Max(68),
            Constraint::Max((rows.len() + 2).min(16) as u16),
        );
        let title = if picker.kind == PickerKind::Models && !picker.query.is_empty() {
            format!(
                " {title} /{}  {}/{} ",
                picker.query,
                if rows.is_empty() { 0 } else { selected + 1 },
                rows.len()
            )
        } else {
            format!(
                " {title}  {}/{} ",
                if rows.is_empty() { 0 } else { selected + 1 },
                rows.len()
            )
        };
        let hint = if picker.kind == PickerKind::Models && popup.width >= 55 {
            " type filter · ↑↓ select · Enter confirm · Esc close "
        } else if popup.width < 42 {
            " ↑↓ · Enter · Esc "
        } else {
            " ↑↓ select · Enter confirm · Esc close "
        };
        let count = rows.len();
        let list = ratatui::widgets::List::new(rows)
            .block(
                Block::bordered()
                    .border_type(ratatui::widgets::BorderType::Rounded)
                    .border_style(Style::default().fg(theme::EDGE))
                    .title(Span::styled(title, theme::VIOLET))
                    .title_bottom(Span::styled(hint, theme::MUTED)),
            )
            .style(Style::default().fg(theme::TEXT).bg(theme::RAISED))
            .highlight_style(
                Style::default()
                    .fg(theme::TEXT)
                    .bg(theme::SELECT)
                    .add_modifier(Modifier::BOLD),
            )
            .highlight_symbol(" › ");
        frame.render_widget(Clear, popup);
        let mut state = ratatui::widgets::ListState::default().with_selected(Some(selected));
        frame.render_stateful_widget(list, popup, &mut state);
        let mut inner = popup.inner(ratatui::layout::Margin {
            horizontal: 1,
            vertical: 1,
        });
        inner.height = usize::from(inner.height).min(count.saturating_sub(state.offset())) as u16;
        self.menu = Some((inner, state.offset()));
    }

    fn draw_confirmation(&mut self, frame: &mut Frame, area: Rect) {
        let Some(confirmation) = &mut self.pending_confirmation else {
            return;
        };
        let height = area.height.min(18);
        let width = area.width.min(96);
        let popup = Rect::new(
            area.x + area.width.saturating_sub(width) / 2,
            area.y + area.height.saturating_sub(height) / 2,
            width,
            height,
        );
        let title = match confirmation.kind {
            ConfirmationKind::Write if popup.width >= 56 => {
                format!(" Confirm write · {} ", confirmation.path)
            }
            ConfirmationKind::Write => format!(
                " Confirm write · {} ",
                confirmation
                    .path
                    .rsplit('/')
                    .next()
                    .unwrap_or(confirmation.path.as_str())
            ),
            ConfirmationKind::Revert => " Revert ".into(),
        };
        let help = if popup.width < 40 {
            Line::from(vec![
                Span::styled(" y accept ", Style::default().fg(theme::OK)),
                Span::styled("n reject ", Style::default().fg(theme::ERROR)),
                Span::styled("Pg scroll ", Style::default().fg(theme::MUTED)),
            ])
        } else {
            Line::from(vec![
                Span::styled(
                    " y accept ",
                    Style::default().fg(theme::OK).add_modifier(Modifier::BOLD),
                ),
                Span::styled(" n/Esc reject ", Style::default().fg(theme::ERROR)),
                Span::styled(" PgUp/PgDn scroll ", Style::default().fg(theme::MUTED)),
            ])
        };
        let rows = confirmation
            .diff
            .lines()
            .map(|line| Line::styled(line, theme::output_color(line)))
            .collect::<Vec<_>>();
        let paragraph = Paragraph::new(rows)
            .style(Style::default().fg(theme::TEXT).bg(theme::RAISED))
            .wrap(Wrap { trim: false })
            .block(
                Block::bordered()
                    .border_type(ratatui::widgets::BorderType::Rounded)
                    .border_style(Style::default().fg(theme::WARN))
                    .style(Style::default().bg(theme::PANEL))
                    .title(Span::styled(
                        title,
                        Style::default()
                            .fg(theme::WARN)
                            .add_modifier(Modifier::BOLD),
                    ))
                    .title_bottom(help),
            );
        let total = paragraph.line_count(popup.width);
        let visible = usize::from(popup.height);
        confirmation.scroll = confirmation.scroll.min(total.saturating_sub(visible));
        frame.render_widget(Clear, popup);
        frame.render_widget(
            paragraph.scroll((u16::try_from(confirmation.scroll).unwrap_or(u16::MAX), 0)),
            popup,
        );
    }
}

struct TerminalGuard;

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), DisableMouseCapture, DisableBracketedPaste);
        let _ = ratatui::try_restore();
    }
}

/// Run the interactive terminal front end.
pub fn copy_text(text: &str) -> Result<()> {
    #[cfg(target_os = "macos")]
    if std::env::var_os("SSH_CONNECTION").is_none() {
        use std::{
            io::Write,
            process::{Command, Stdio},
        };
        let mut child = Command::new("pbcopy").stdin(Stdio::piped()).spawn()?;
        child.stdin.take().unwrap().write_all(text.as_bytes())?;
        if !child.wait()?.success() {
            return Err("pbcopy failed".into());
        }
        return Ok(());
    }
    execute!(
        io::stdout(),
        crossterm::clipboard::CopyToClipboard::to_clipboard_from(text)
    )?;
    Ok(())
}

pub fn run(config: Config, session: Option<String>, first_message: Option<String>) -> Result<()> {
    if let Some(id) = session.as_deref() {
        history::require_workspace(&config.workspace, &config.state_dir, id)?;
    }
    crate::config::refresh_models_background(config.state_dir.clone());
    let mut app = App::new(config, session);
    if let Some(message) = first_message {
        app.start_prompt(message);
    }
    let mut terminal = ratatui::try_init()?;
    let _guard = TerminalGuard;
    execute!(io::stdout(), EnableMouseCapture, EnableBracketedPaste)?;
    let outcome = app.run_loop(&mut terminal);
    let resume = app
        .session
        .as_ref()
        .filter(|_| app.running)
        .map(|id| format!("turn continues in background · praxis --session {id}"));
    drop(_guard);
    if let Some(resume) = resume {
        eprintln!("{resume}");
    }
    outcome
}

fn text_area() -> TextArea<'static> {
    let mut textarea = TextArea::default();
    configure_textarea(&mut textarea, 80, false, false);
    textarea
}

fn configure_textarea(textarea: &mut TextArea<'static>, width: u16, expanded: bool, full: bool) {
    let title = if full {
        " Prompt · full "
    } else if expanded {
        " Prompt · half "
    } else {
        " Prompt "
    };
    let hint = match (expanded, width) {
        (true, 30..) => " Esc shrink · Enter send ",
        (true, _) => " Esc shrink ",
        (false, 42..) => " Alt+Enter newline · Enter send ",
        _ => " Enter send ",
    };
    textarea.set_block(
        Block::bordered()
            .border_type(ratatui::widgets::BorderType::Rounded)
            .style(Style::default().bg(theme::PANEL).fg(theme::TEXT))
            .border_style(Style::default().fg(if expanded { theme::ACCENT } else { theme::EDGE }))
            .title(Span::styled(
                title,
                Style::default()
                    .fg(theme::ACCENT)
                    .add_modifier(Modifier::BOLD),
            ))
            .title_bottom(Line::styled(hint, theme::MUTED).right_aligned()),
    );
    textarea.set_placeholder_text(if width >= 42 {
        "Ask a question or describe a change…"
    } else {
        "What should we change?"
    });
    textarea.set_placeholder_style(Style::default().fg(theme::MUTED));
    textarea.set_wrap_mode(WrapMode::WordOrGlyph);
    textarea.set_cursor_line_style(Style::default());
    textarea.set_cursor_style(Style::default().fg(theme::INK).bg(theme::ACCENT));
}

fn markdown_lines(text: &str, width: u16) -> Vec<Line<'static>> {
    let options = tui_markdown::Options::default().table_width(width.max(1));
    tui_markdown::from_str_with_options(text, &options)
        .lines
        .into_iter()
        .map(|line| {
            let spans = line
                .spans
                .into_iter()
                .map(|span| {
                    let style = if span.style.bg.is_some() {
                        span.style.fg(theme::TEXT).bg(theme::RAISED)
                    } else if span.style.add_modifier.contains(Modifier::BOLD) {
                        span.style.fg(theme::ACCENT)
                    } else if span.style.fg.is_some() {
                        span.style.fg(theme::VIOLET)
                    } else {
                        span.style
                    };
                    Span::styled(span.content.into_owned(), style)
                })
                .collect::<Vec<_>>();
            Line::from(spans)
        })
        .collect()
}

fn normalize_paste(text: String) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

fn model_filter_matches(key: &str, query: &str) -> bool {
    query.is_empty() || key.to_ascii_lowercase().contains(query)
}

/// `/steer`, `/redirect` and `/requeue` are handled by the terminal itself.
/// `None` means the text is not one of them.
fn parse_inbox_command(text: &str) -> Option<Result<InboxCommand>> {
    let text = text.trim_start();
    let (name, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
    let rest = rest.trim_start();
    let message = |usage: &str, command: fn(String) -> InboxCommand| {
        if rest.trim().is_empty() {
            Err(format!("usage: {usage}").into())
        } else {
            Ok(command(rest.to_owned()))
        }
    };
    Some(match name {
        "/steer" => message("/steer <text>", InboxCommand::Steer),
        "/redirect" => message("/redirect <text>", InboxCommand::Redirect),
        "/requeue" => rest
            .trim()
            .parse::<i64>()
            .ok()
            .filter(|seq| *seq >= 0)
            .map(InboxCommand::Requeue)
            .ok_or_else(|| "usage: /requeue <seq>".into()),
        _ => return None,
    })
}

/// Send one operation that the daemon answers at once, and wait for `expect`.
fn daemon_request(state: &Path, request: &Value, expect: &str) -> Result<Value> {
    let mut connection = client::connect(state)?.ok_or("daemon is not running")?;
    connection.send(request)?;
    while let Some(frame) = connection.next_frame()? {
        match frame["type"].as_str() {
            Some("error") => {
                return Err(frame["message"]
                    .as_str()
                    .unwrap_or("the daemon refused the request")
                    .to_owned()
                    .into());
            }
            Some(kind) if kind == expect => return Ok(frame),
            _ => {}
        }
    }
    Err("the daemon closed the connection".into())
}

fn run_worker(
    config: WorkerConfig,
    session: Option<String>,
    prompt: String,
    after: i64,
    tx: Sender<WorkerMessage>,
) -> Result<()> {
    let mut connection = crate::daemon::for_work(&config.state_dir, true)?.unwrap();
    let reverting = prompt == "/revert";
    let mut control = None;
    let mut request = if reverting {
        json!({
            "op": "undo",
            "workspace": config.workspace.display().to_string(),
            "session_id": session.as_deref().ok_or("/revert requires a session")?,
        })
    } else {
        let base = json!({
            "workspace": config.workspace.display().to_string(),
            "model": config.model,
            "base_url": config.base_url,
            "session_id": session,
        });
        let mut request = match commands::parse(&prompt)? {
            commands::Input::Turn(op) => json!({"op": "turn", "turn": op}),
            commands::Input::Control(op) => {
                session.as_deref().ok_or("no active session")?;
                let request = json!({"op": "control", "control": op});
                control = Some(op);
                request
            }
            commands::Input::Query => return Err("not a daemon operation".into()),
        };
        for (key, value) in base.as_object().into_iter().flatten() {
            request[key] = value.clone();
        }
        request
    };
    if config.config_explicit {
        request["config"] = json!(config.config_path.display().to_string());
    }
    connection.send(&request)?;
    let mut seen = HashSet::new();
    let mut session = session;
    let mut cursor = after;
    while let Some(frame) = connection.next_frame()? {
        cursor = cursor.max(frame["seq"].as_i64().unwrap_or_default());
        match frame["type"].as_str() {
            Some("accepted") => {
                session = frame["session_id"]
                    .as_str()
                    .filter(|id| !id.is_empty())
                    .map(str::to_owned)
                    .or(session);
                let _ = tx.send(WorkerMessage::Accepted {
                    session: frame["session_id"].as_str().unwrap_or_default().to_owned(),
                    turn: frame["turn_id"].as_str().map(str::to_owned),
                    model: frame["model"].as_str().map(str::to_owned),
                    effort: frame["effort"].as_str().map(str::to_owned),
                });
            }
            Some("done") => {
                let _ = tx.send(WorkerMessage::Result(
                    frame["report"].as_str().unwrap_or_default().to_owned(),
                ));
                let _ = match control {
                    Some(crate::ControlOp::SetModel(model)) => tx.send(WorkerMessage::Selection {
                        model: Some(model),
                        effort: None,
                    }),
                    Some(crate::ControlOp::SetEffort(effort)) => {
                        tx.send(WorkerMessage::Selection {
                            model: None,
                            effort: Some(effort),
                        })
                    }
                    _ => Ok(()),
                };
                return Ok(());
            }
            // The daemon may go on with a queued or redirected turn.
            Some("idle") => {
                return match session {
                    Some(session) if !reverting => attach_worker(config, session, cursor, tx),
                    _ => Ok(()),
                };
            }
            Some("result") if reverting => {
                dispatch_frame(&mut connection, &frame, &tx, &mut seen, 0, false)?;
                return Ok(());
            }
            _ if dispatch_frame(&mut connection, &frame, &tx, &mut seen, 0, false)? => {
                return Ok(());
            }
            _ => {}
        }
    }
    Err("the daemon closed the connection before the turn ended".into())
}

fn attach_worker(
    config: WorkerConfig,
    session: String,
    after: i64,
    tx: Sender<WorkerMessage>,
) -> Result<()> {
    let mut connection = client::connect(&config.state_dir)?.ok_or("daemon is not running")?;
    connection.send(&json!({"op": "attach", "session_id": session, "after": after}))?;
    let mut seen = HashSet::new();
    let mut busy = false;
    while let Some(frame) = connection.next_frame()? {
        match frame["type"].as_str() {
            Some("subscribed") => {
                let turn = frame["turn_id"].as_str().map(str::to_owned);
                busy = frame["busy"] == true;
                let _ = tx.send(WorkerMessage::Attached {
                    turn,
                    model: frame["model"].as_str().map(str::to_owned),
                    effort: frame["effort"].as_str().map(str::to_owned),
                });
            }
            Some("caught_up") if !busy => return Ok(()),
            Some("idle") => return Ok(()),
            _ if dispatch_frame(&mut connection, &frame, &tx, &mut seen, after, true)? => {
                return Ok(());
            }
            _ => {}
        }
    }
    if busy {
        Err("the daemon closed the attachment before the turn ended".into())
    } else {
        Ok(())
    }
}

fn dispatch_frame(
    connection: &mut client::Connection,
    frame: &Value,
    tx: &Sender<WorkerMessage>,
    seen: &mut HashSet<i64>,
    after: i64,
    deduplicate_events: bool,
) -> Result<bool> {
    match frame["type"].as_str() {
        Some("event") => {
            let Some(event) = client::event(frame) else {
                return Ok(false);
            };
            if !deduplicate_events || (event.seq > after && seen.insert(event.seq)) {
                let _ = tx.send(WorkerMessage::Event(event));
            }
        }
        Some("response.output_text.delta") => {
            if let Some(delta) = frame["delta"].as_str() {
                let _ = tx.send(WorkerMessage::Delta(delta.to_owned()));
            }
        }
        Some("confirm" | "undo_confirm") => {
            let (kind, path, diff) = if frame["type"] == "confirm" {
                (
                    ConfirmationKind::Write,
                    frame["path"].as_str().unwrap_or_default().to_owned(),
                    frame["diff"].as_str().unwrap_or_default().to_owned(),
                )
            } else {
                (
                    ConfirmationKind::Revert,
                    String::new(),
                    frame["preview"].as_str().unwrap_or_default().to_owned(),
                )
            };
            let (reply, answer) = mpsc::channel();
            let accepted = tx
                .send(WorkerMessage::Confirmation {
                    kind,
                    path,
                    diff,
                    reply,
                })
                .ok()
                .and_then(|()| answer.recv().ok())
                .unwrap_or(false);
            connection.send(&json!({"type": "answer", "accepted": accepted}))?;
        }
        Some("result") => {
            let text = frame["text"].as_str().unwrap_or_default().to_owned();
            let _ = tx.send(WorkerMessage::Result(text));
        }
        Some("failed") => {
            let error = frame["message"]
                .as_str()
                .unwrap_or("the daemon reported a failed turn")
                .to_owned();
            let _ = tx.send(WorkerMessage::Failed(error));
        }
        Some("error") => {
            return Err(frame["message"]
                .as_str()
                .unwrap_or("the daemon refused the request")
                .to_owned()
                .into());
        }
        Some("idle") => return Ok(true),
        _ => {}
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::{
        App, Confirmation, ConfirmationKind, TranscriptEntry, WorkerConfig, WorkerMessage,
        normalize_paste,
    };
    use crate::{
        auth::AuthCommand,
        config::{Config, Options},
    };
    use crossterm::event::{Event as TerminalEvent, KeyCode, KeyEvent, KeyModifiers};
    use serde_json::json;
    use std::{fs, sync::mpsc};

    fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    fn ctrl(ch: char) -> KeyEvent {
        key(KeyCode::Char(ch), KeyModifiers::CONTROL)
    }

    fn press(app: &mut App, event: KeyEvent) {
        app.handle_key(event);
    }

    fn type_text(app: &mut App, text: &str) {
        for ch in text.chars() {
            press(app, key(KeyCode::Char(ch), KeyModifiers::NONE));
        }
    }

    fn draft(app: &App) -> String {
        app.editor.textarea().lines().join("\n")
    }

    /// An app with a model and no daemon, so key handling can be driven
    /// without a terminal. Workers fail to reach the daemon and stay silent.
    fn app(root: &tempfile::TempDir) -> App {
        let config_path = root.path().join("config.toml");
        fs::write(&config_path, "").unwrap();
        let config = Config::load(Options {
            workspace: Some(root.path().to_path_buf()),
            config: Some(config_path),
            state_dir: Some(root.path().join("state")),
            ..Default::default()
        })
        .unwrap();
        let mut app = App::new(config, None);
        app.model = Some("local/model".into());
        app
    }

    fn running_turn(app: &mut App) {
        let (tx, rx) = mpsc::channel();
        app.sender = Some(tx);
        app.receiver = Some(rx);
        app.session = Some("s1".into());
        app.active_turn = Some("t1".into());
        app.running = true;
    }

    fn confirm(app: &mut App, kind: ConfirmationKind) -> mpsc::Receiver<bool> {
        let (reply, answer) = mpsc::channel();
        app.pending_confirmation = Some(Confirmation {
            kind,
            path: "a.txt".into(),
            diff: "+x".into(),
            reply,
            scroll: 0,
        });
        answer
    }

    #[test]
    fn esc_leaves_expanded_editor_before_cancelling_the_turn() {
        let root = tempfile::tempdir().unwrap();
        let mut app = app(&root);
        running_turn(&mut app);
        type_text(&mut app, "draft");
        press(&mut app, ctrl('e'));
        assert!(app.editor.is_expanded());

        press(&mut app, key(KeyCode::Esc, KeyModifiers::NONE));
        assert!(!app.editor.is_expanded());
        assert_ne!(app.status, "cancelling t1");
        assert_eq!(draft(&app), "draft");

        press(&mut app, key(KeyCode::Esc, KeyModifiers::NONE));
        assert_eq!(app.status, "cancelling t1");
    }

    #[test]
    fn esc_closes_picker_without_cancelling_the_turn() {
        let root = tempfile::tempdir().unwrap();
        let mut app = app(&root);
        running_turn(&mut app);
        app.open_auth_picker();
        assert!(app.picker.is_some());

        press(&mut app, key(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.picker.is_none());
        assert_ne!(app.status, "cancelling t1");
    }

    #[test]
    fn ctrl_c_cancels_a_running_turn_and_clears_an_idle_draft() {
        let root = tempfile::tempdir().unwrap();
        let mut app = app(&root);
        type_text(&mut app, "draft");
        press(&mut app, ctrl('c'));
        assert_eq!(draft(&app), "");

        running_turn(&mut app);
        type_text(&mut app, "kept");
        press(&mut app, ctrl('c'));
        assert_eq!(app.status, "cancelling t1");
        assert_eq!(draft(&app), "kept");
    }

    #[test]
    fn rejecting_a_confirmation_does_not_cancel_the_turn() {
        for rejection in [
            key(KeyCode::Esc, KeyModifiers::NONE),
            key(KeyCode::Char('n'), KeyModifiers::NONE),
        ] {
            for kind in [ConfirmationKind::Write, ConfirmationKind::Revert] {
                let root = tempfile::tempdir().unwrap();
                let mut app = app(&root);
                running_turn(&mut app);
                let answer = confirm(&mut app, kind);
                press(&mut app, rejection);
                assert_eq!(answer.try_recv(), Ok(false));
                assert!(app.pending_confirmation.is_none());
                assert!(app.status.starts_with("rejected"), "{}", app.status);
            }
        }
    }

    #[test]
    fn ctrl_c_in_a_revert_confirmation_only_rejects_the_undo() {
        let root = tempfile::tempdir().unwrap();
        let mut app = app(&root);
        running_turn(&mut app);
        app.active_turn = None;
        let answer = confirm(&mut app, ConfirmationKind::Revert);
        press(&mut app, ctrl('c'));
        assert_eq!(answer.try_recv(), Ok(false));
        assert_eq!(app.status, "rejected revert");
    }

    #[test]
    fn ctrl_c_in_a_write_confirmation_rejects_and_cancels_the_turn() {
        let root = tempfile::tempdir().unwrap();
        let mut app = app(&root);
        running_turn(&mut app);
        let answer = confirm(&mut app, ConfirmationKind::Write);
        press(&mut app, ctrl('c'));
        assert_eq!(answer.try_recv(), Ok(false));
        assert_eq!(app.status, "cancelling t1");
    }

    fn event(
        seq: i64,
        turn: &str,
        kind: &str,
        payload: serde_json::Value,
    ) -> crate::history::Event {
        serde_json::from_value(
            json!({"seq": seq, "turn_id": turn, "kind": kind, "payload": payload}),
        )
        .unwrap()
    }

    fn states(app: &App) -> Vec<(i64, &'static str)> {
        app.inbox
            .iter()
            .map(|item| (item.seq, app.inbox_state(item)))
            .collect()
    }

    #[test]
    fn inbox_events_give_the_pending_messages_and_their_states() {
        let root = tempfile::tempdir().unwrap();
        let mut app = app(&root);
        let mut show = |seq, turn, kind, payload| app.show_event(event(seq, turn, kind, payload));
        show(5, "inbox", "inbox_queued", json!({"text": "later"}));
        show(6, "inbox", "inbox_queued", json!({"text": "dropped"}));
        show(
            7,
            "t1",
            "inbox_steered",
            json!({"text": "keep symbols", "target_turn": "t1"}),
        );
        show(
            8,
            "t1",
            "inbox_steered",
            json!({"text": "too late", "target_turn": "t1"}),
        );
        show(9, "inbox", "inbox_dismissed", json!({"source_seq": 6}));
        assert_eq!(
            states(&app),
            [(5, "queued"), (7, "steer pending"), (8, "steer pending")]
        );

        let mut show = |seq, turn, kind, payload| app.show_event(event(seq, turn, kind, payload));
        show(
            10,
            "t1",
            "user_message",
            json!({"role": "user", "content": "keep symbols", "source_seq": 7}),
        );
        assert_eq!(
            states(&app),
            [(5, "queued"), (7, "steer delivered"), (8, "steer pending")]
        );
        assert!(matches!(
            app.transcript.last(),
            Some(TranscriptEntry::Message { seq: Some(10), .. })
        ));

        // The turn ends with one steer delivered and one never taken.
        let mut show = |seq, turn, kind, payload| app.show_event(event(seq, turn, kind, payload));
        show(11, "t1", "turn_cancelled", json!({"reason": "cancelled"}));
        assert_eq!(states(&app), [(5, "paused"), (8, "steer retained")]);
    }

    #[test]
    fn a_delivered_queue_message_leaves_the_pending_area() {
        let root = tempfile::tempdir().unwrap();
        let mut app = app(&root);
        app.show_event(event(5, "inbox", "inbox_queued", json!({"text": "next"})));
        app.show_event(event(
            6,
            "t2",
            "user_message",
            json!({"role": "user", "content": "next", "source_seq": 5}),
        ));
        assert!(app.inbox.is_empty());
    }

    #[test]
    fn cancel_and_failure_say_how_many_messages_are_still_pending() {
        for (error, kind, prefix) in [
            ("turn cancelled", "turn_cancelled", "turn cancelled"),
            ("boom", "turn_failed", "failed"),
        ] {
            let root = tempfile::tempdir().unwrap();
            let mut app = app(&root);
            running_turn(&mut app);
            app.show_event(event(5, "inbox", "inbox_queued", json!({"text": "later"})));
            app.show_event(event(6, "t1", kind, json!({"reason": error})));
            app.handle_worker(WorkerMessage::Failed(error.into()));
            assert_eq!(app.status, format!("{prefix} · 1 pending"));
            assert_eq!(states(&app), [(5, "paused")]);
        }
    }

    #[test]
    fn a_redirect_pauses_the_queued_messages() {
        let root = tempfile::tempdir().unwrap();
        let mut app = app(&root);
        app.show_event(event(5, "inbox", "inbox_queued", json!({"text": "later"})));
        app.show_event(event(
            6,
            "t1",
            "inbox_redirected",
            json!({"text": "new way", "target_turn": "t1"}),
        ));
        assert_eq!(states(&app), [(5, "paused"), (6, "redirect pending")]);
    }

    #[test]
    fn a_replayed_event_does_not_duplicate_a_pending_message() {
        let root = tempfile::tempdir().unwrap();
        let mut app = app(&root);
        for _ in 0..2 {
            app.show_event(event(5, "inbox", "inbox_queued", json!({"text": "later"})));
        }
        assert_eq!(app.inbox.len(), 1);
    }

    #[test]
    fn ctrl_z_without_a_queued_message_only_says_so() {
        let root = tempfile::tempdir().unwrap();
        let mut app = app(&root);
        running_turn(&mut app);
        type_text(&mut app, "draft");
        press(&mut app, ctrl('z'));
        assert_eq!(app.status, "no queued message to take back");
        assert_eq!(draft(&app), "draft");
    }

    #[test]
    fn bad_command_arguments_show_the_usage_and_keep_the_draft() {
        for (text, usage) in [
            ("/pin x", "usage: /pin <seq>"),
            ("/unpin ", "usage: /unpin <seq>"),
            ("/fold abc", "usage: /fold [seq]"),
            ("/steer  ", "usage: /steer <text>"),
            ("/redirect ", "usage: /redirect <text>"),
            ("/requeue x", "usage: /requeue <seq>"),
        ] {
            let root = tempfile::tempdir().unwrap();
            let mut app = app(&root);
            running_turn(&mut app);
            type_text(&mut app, text);
            press(&mut app, key(KeyCode::Enter, KeyModifiers::NONE));
            assert_eq!(app.status, usage, "{text}");
            assert_eq!(draft(&app), text);
            assert!(app.transcript.is_empty());
        }
    }

    #[test]
    fn steer_without_an_active_turn_keeps_the_draft() {
        let root = tempfile::tempdir().unwrap();
        let mut app = app(&root);
        type_text(&mut app, "/steer more");
        press(&mut app, key(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.status, "no active turn · send a message instead");
        assert_eq!(draft(&app), "/steer more");
    }

    #[test]
    fn a_command_cannot_be_queued_behind_a_running_turn() {
        let root = tempfile::tempdir().unwrap();
        let mut app = app(&root);
        running_turn(&mut app);
        type_text(&mut app, "/pin 3");
        press(&mut app, key(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.status, "wait for the active turn to finish");
        assert_eq!(draft(&app), "/pin 3");
    }

    #[test]
    fn esc_leaves_one_layer_at_a_time() {
        let root = tempfile::tempdir().unwrap();
        let mut app = app(&root);
        running_turn(&mut app);
        app.transcript.push(TranscriptEntry::Tool {
            id: "e1".into(),
            code: String::new(),
            operations: Vec::new(),
            output: String::new(),
            failed: false,
            duration_ms: None,
        });
        press(&mut app, ctrl('e'));
        app.selected_tool = Some(0);
        let esc = key(KeyCode::Esc, KeyModifiers::NONE);

        press(&mut app, esc);
        assert!(app.selected_tool.is_none());
        assert!(app.editor.is_expanded());
        press(&mut app, esc);
        assert!(!app.editor.is_expanded());
        assert_ne!(app.status, "cancelling t1");
        press(&mut app, esc);
        assert_eq!(app.status, "cancelling t1");
    }

    #[test]
    fn ctrl_c_on_an_idle_empty_draft_does_nothing() {
        let root = tempfile::tempdir().unwrap();
        let mut app = app(&root);
        let status = app.status.clone();
        press(&mut app, ctrl('c'));
        assert!(app.transcript.is_empty());
        assert_eq!(app.status, status);
    }

    #[test]
    fn no_model_keeps_the_draft_and_offers_login() {
        let root = tempfile::tempdir().unwrap();
        let mut app = app(&root);
        app.model = None;
        type_text(&mut app, "hello");
        press(&mut app, key(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.picker.is_some());
        assert_eq!(draft(&app), "hello");
        press(&mut app, key(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.picker.is_none());
        assert_eq!(draft(&app), "hello");
        press(&mut app, ctrl('q'));
        assert!(app.quit);
    }

    #[test]
    fn closing_the_model_picker_keeps_the_header_model() {
        let root = tempfile::tempdir().unwrap();
        let mut app = app(&root);
        app.open_model_picker().unwrap();
        press(&mut app, key(KeyCode::Down, KeyModifiers::NONE));
        press(&mut app, key(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.picker.is_none());
        assert_eq!(app.model.as_deref(), Some("local/model"));
    }

    #[test]
    fn paste_keeps_multiline_text_as_typed() {
        let root = tempfile::tempdir().unwrap();
        let mut app = app(&root);
        app.handle_terminal_event(TerminalEvent::Paste("a\r\n\tb\r\n  c".into()))
            .unwrap();
        assert_eq!(draft(&app), "a\n\tb\n  c");
    }

    #[test]
    fn paste_normalizes_crlf_and_cr_to_lf() {
        assert_eq!(normalize_paste("a\r\nb\rc\n".into()), "a\nb\nc\n");
    }

    #[test]
    fn auth_commands_are_handled_locally() {
        assert_eq!(
            AuthCommand::from_slash("/login github-copilot")
                .unwrap()
                .unwrap(),
            AuthCommand::Login("github-copilot".into())
        );
        assert_eq!(
            AuthCommand::from_slash("/logout kimi-coding")
                .unwrap()
                .unwrap(),
            AuthCommand::Logout("kimi-coding".into())
        );
        assert_eq!(
            AuthCommand::from_slash("/auth status").unwrap().unwrap(),
            AuthCommand::Status
        );
        assert!(AuthCommand::from_slash("hello").is_none());
    }

    #[test]
    fn worker_config_ignores_auth_derived_model() {
        let root = tempfile::tempdir().unwrap();
        fs::write(
            root.path().join("auth.json"),
            r#"{"openai-codex":{"type":"oauth","access":"access-test","refresh":"refresh-test","expires":1,"accountId":"acct-test"}}"#,
        )
        .unwrap();
        let config_path = root.path().join("config.toml");
        fs::write(&config_path, "").unwrap();
        let config = Config::load(Options {
            workspace: Some(root.path().to_path_buf()),
            config: Some(config_path),
            state_dir: Some(root.path().join("state")),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(config.model.as_deref(), Some("openai-codex/gpt-6.2-sol"));
        assert_eq!(WorkerConfig::from(config).model, None);
    }
}
