//! Terminal front end for the daemon. It only translates terminal input into
//! daemon requests and daemon frames into visible transcript state.

use crate::{
    Result,
    auth::{AuthCommand, AuthProvider, AuthStore, Status as AuthStatus},
    client,
    config::{Config, Options},
    history::{self, Event},
};
mod editor;
use crossterm::{
    event::{
        self, DisableBracketedPaste, EnableBracketedPaste, Event as TerminalEvent, KeyCode,
        KeyEvent, KeyEventKind, KeyModifiers, MouseEventKind,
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
    collections::{HashSet, VecDeque},
    fs, io,
    os::unix::process::CommandExt,
    path::PathBuf,
    process::{Command, Stdio},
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
        stats: Option<String>,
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
    },
    Assistant {
        text: String,
        rendered: Option<(u16, Vec<Line<'static>>)>,
    },
    Tool {
        id: String,
        output: String,
        failed: bool,
        duration_ms: Option<u64>,
    },
}

struct Confirmation {
    path: String,
    diff: String,
    reply: Sender<bool>,
    scroll: usize,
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
    queue: VecDeque<String>,
    sessions: Vec<String>,
    session_picker: Option<usize>,
    auth_picker: Option<usize>,
    auth_providers: Vec<AuthProvider>,
    auth_statuses: Vec<AuthStatus>,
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
    pending_confirmation: Option<Confirmation>,
    pending_user: Option<String>,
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
                "ready · daemon starts on first prompt".into()
            },
            idle_status: "ready".into(),
            queue: VecDeque::new(),
            sessions: Vec::new(),
            session_picker: None,
            auth_picker: None,
            auth_providers: Vec::new(),
            auth_statuses: Vec::new(),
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
        match history::History::list(&app.config.workspace, &app.config.state_dir) {
            Ok(sessions) => app.sessions = sessions,
            Err(error) => app.system(format!("sessions unavailable: {error}")),
        }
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
                self.status = "offline · daemon starts on first prompt".into();
            }
            Err(error) => self.status = format!("offline · {error}"),
        }
    }

    fn load_history(&mut self, id: &str) -> i64 {
        self.transcript.clear();
        self.expanded_tools.clear();
        self.selected_tool = None;
        self.scroll_tool = None;
        self.live.clear();
        self.last_turn_text = None;
        if let Ok(config) = history::stored_config(&self.config.state_dir, id) {
            self.model = config.model.name;
            self.effort = config.model.effort;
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
                self.session_picker = Some(selected);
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
                self.auth_picker = Some(0);
                self.status = "select a provider to log in".into();
            }
            Err(error) => {
                self.error_pending = true;
                self.status = format!("auth providers unavailable · {error}");
            }
        }
    }

    fn switch_session(&mut self, id: String) {
        self.receiver = None;
        self.sender = None;
        self.pending_confirmation = None;
        self.session = Some(id.clone());
        self.queue.clear();
        self.active_turn = None;
        self.running = false;
        self.error_pending = false;
        self.cancelled_pending = false;
        self.pending_user = None;
        self.scroll_back = 0;
        self.session_picker = None;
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
                stats,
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
                if let Some(stats) = stats.filter(|stats| !stats.is_empty()) {
                    self.system(stats);
                }
            }
            WorkerMessage::Attached {
                turn,
                model,
                effort,
            } => {
                self.running = turn.is_some();
                self.active_turn = turn;
                self.model = model;
                self.effort = effort;
                self.idle_status = "ready · attached".into();
                self.status = if self.running {
                    "following an active turn · Esc cancels".into()
                } else {
                    "ready · attached".into()
                };
            }
            WorkerMessage::Selection { model, effort } => {
                self.model = model;
                self.effort = effort;
            }
            WorkerMessage::Event(event) => {
                self.show_event(event);
            }
            WorkerMessage::Delta(delta) => {
                self.live.push_str(&delta);
            }
            WorkerMessage::Confirmation { path, diff, reply } => {
                self.pending_confirmation = Some(Confirmation {
                    path,
                    diff,
                    reply,
                    scroll: 0,
                });
                self.status = "diff confirmation required".into();
            }
            WorkerMessage::Result(text) => {
                self.live.clear();
                let duplicate = self.last_turn_text.as_deref() == Some(text.as_str());
                if !text.is_empty() && !duplicate {
                    if self.plain_result {
                        self.message("praxis", &text, Color::Green);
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
                let restored = self.queue.len();
                self.queue.clear();
                self.error_pending = !cancelled;
                self.cancelled_pending = cancelled;
                self.status = if cancelled {
                    "turn cancelled".into()
                } else {
                    format!("error · {error}")
                };
                if restored > 0 {
                    self.status
                        .push_str(&format!(" · {restored} queued input kept in ↑ history"));
                    self.system("queued input kept in ↑ history");
                }
                if !cancelled {
                    self.system(error);
                }
                self.plain_result = false;
            }
            WorkerMessage::Notice(notice) => {
                self.status = notice.clone();
                self.system(notice);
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
                    self.status = self.idle_status.clone();
                }
                self.error_pending = false;
                self.cancelled_pending = false;
                if let Some(prompt) = self.queue.pop_front() {
                    self.start_prompt(prompt);
                }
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
                if self.pending_confirmation.is_none()
                    && self.session_picker.is_none()
                    && self.auth_picker.is_none()
                {
                    self.editor.textarea_mut().insert_str(normalize_paste(text));
                    self.history_index = None;
                    self.leave_tools();
                    true
                } else {
                    false
                }
            }
            TerminalEvent::Mouse(mouse) => match mouse.kind {
                MouseEventKind::ScrollUp => {
                    self.scroll_transcript(3, true);
                    true
                }
                MouseEventKind::ScrollDown => {
                    self.scroll_transcript(3, false);
                    true
                }
                _ => false,
            },
            TerminalEvent::Resize(_, _) => true,
            _ => false,
        };
        Ok(changed)
    }

    fn leave_tools(&mut self) {
        if self.selected_tool.take().is_some() {
            self.scroll_tool = None;
            self.status = self.idle_status.clone();
        }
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
        if self.auth_picker.is_some() {
            self.handle_auth_picker_key(key);
            return;
        }
        if self.session_picker.is_some() {
            self.handle_session_picker_key(key);
            return;
        }
        if key.code == KeyCode::Char('c') && ctrl {
            if self.running {
                self.cancel();
            } else if self.editor.textarea().is_empty() {
                self.system("input already empty");
            } else {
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
            self.undo_queued();
            return;
        }
        if self.editor.handle_key(key) {
            self.leave_tools();
            return;
        }
        if key.code == KeyCode::Esc {
            if self.selected_tool.is_some() {
                self.leave_tools();
            } else if self.running {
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
            self.answer_confirmation(false);
            self.cancel();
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
                format!("accepted {}", confirmation.path)
            } else {
                format!("rejected {}", confirmation.path)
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

    fn handle_session_picker_key(&mut self, key: KeyEvent) {
        let Some(selected) = self.session_picker else {
            return;
        };
        match key.code {
            KeyCode::Up => {
                self.session_picker = Some(selected.saturating_sub(1));
            }
            KeyCode::Down => {
                self.session_picker =
                    Some((selected + 1).min(self.sessions.len().saturating_sub(1)));
            }
            KeyCode::Enter => {
                if let Some(id) = self.sessions.get(selected).cloned() {
                    self.switch_session(id);
                }
            }
            KeyCode::Esc => {
                self.session_picker = None;
                self.status = self.idle_status.clone();
            }
            _ => {}
        }
    }

    fn handle_auth_picker_key(&mut self, key: KeyEvent) {
        let Some(selected) = self.auth_picker else {
            return;
        };
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                self.auth_picker = Some(selected.saturating_sub(1));
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.auth_picker =
                    Some((selected + 1).min(self.auth_providers.len().saturating_sub(1)));
            }
            KeyCode::Enter => {
                if let Some(provider) = self.auth_providers.get(selected) {
                    self.status = format!("login · {}", provider.label);
                    self.auth_request = Some(AuthCommand::Login(provider.id.clone()));
                    self.auth_picker = None;
                }
            }
            KeyCode::Esc => {
                self.auth_picker = None;
                self.status = self.idle_status.clone();
            }
            _ => {}
        }
    }

    fn submit(&mut self) {
        self.leave_tools();
        let prompt = self.editor.textarea().lines().join("\n");
        if prompt.trim().is_empty() {
            self.status = "input is empty".into();
            return;
        }
        self.editor.reset_size();
        let prompt = prompt.trim().to_owned();
        if prompt == "/login" {
            self.editor.textarea_mut().clear();
            self.history_index = None;
            if self.running {
                self.status = "wait for the active turn before changing auth".into();
                return;
            }
            self.open_auth_picker();
            return;
        }
        if let Some(command) = AuthCommand::from_slash(&prompt) {
            self.editor.textarea_mut().clear();
            self.history_index = None;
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
            self.status = format!("auth · {prompt}");
            return;
        }
        self.editor.textarea_mut().clear();
        self.history_index = None;
        self.record_input(&prompt);
        if self.running {
            self.queue.push_back(prompt);
            self.status = format!("queued · {} waiting", self.queue.len());
            return;
        }
        self.start_prompt(prompt);
    }

    fn start_prompt(&mut self, prompt: String) {
        self.message("you", &prompt, Color::Cyan);
        self.plain_result = !matches!(crate::Command::parse(&prompt), crate::Command::Message(_));
        self.pending_user = Some(prompt.clone());
        self.running = true;
        self.error_pending = false;
        self.active_turn = None;
        self.idle_status = "ready".into();
        self.status = "starting daemon".into();
        self.scroll_back = 0;

        let (tx, rx) = mpsc::channel();
        self.sender = Some(tx.clone());
        self.receiver = Some(rx);
        let config = self.config.clone();
        let session = self.session.clone();
        thread::spawn(move || {
            if let Err(error) = run_worker(config, session, prompt, tx.clone()) {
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
        let _ = execute!(io::stdout(), DisableBracketedPaste);
        let _ = ratatui::try_restore();
        let config = self.load_config()?;
        let store = AuthStore::new(&config.config_path);
        let outcome = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()?
            .block_on(command.execute(&store, &config.auth_providers()));
        *terminal = ratatui::try_init()?;
        execute!(io::stdout(), EnableBracketedPaste)?;
        match outcome {
            Ok(report) => {
                self.system(report);
                self.reload_model()?;
                self.status = self.idle_status.clone();
            }
            Err(error) => {
                self.error_pending = true;
                self.status = format!("auth error · {error}");
                self.system(error.to_string());
            }
        }
        self.dirty = true;
        Ok(())
    }

    fn reload_model(&mut self) -> Result<()> {
        if self.session.is_some() {
            return Ok(());
        }
        let config = self.load_config()?;
        self.model = config.model.clone();
        self.effort = config.effort.clone();
        Ok(())
    }

    fn load_config(&self) -> Result<Config> {
        Config::load(Options {
            workspace: Some(self.config.workspace.clone()),
            config: self
                .config
                .config_explicit
                .then(|| self.config.config_path.clone()),
            state_dir: Some(self.config.state_dir.clone()),
            model: self.config.model.clone(),
            base_url: self.config.base_url.clone(),
        })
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
            if let Err(error) = client::cancel_turn(&state, &session, &turn) {
                let _ = tx.send(WorkerMessage::Notice(format!("cancel failed: {error}")));
            }
        });
    }

    fn undo_queued(&mut self) {
        let Some(prompt) = self.queue.pop_back() else {
            return;
        };
        let draft = self.editor.textarea().lines().join("\n");
        let text = if draft.trim().is_empty() {
            prompt
        } else {
            format!("{prompt}\n\n{draft}")
        };
        self.set_input(text);
        self.history_index = None;
        self.status = "last queued prompt restored to draft".into();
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
        let prompt = prompt.trim();
        if !prompt.is_empty() && self.input_history.last().is_none_or(|last| last != prompt) {
            self.input_history.push(prompt.to_owned());
        }
    }

    fn show_event(&mut self, event: Event) {
        match event.kind.as_str() {
            "user_message" => {
                let text = event.payload["content"].as_str().unwrap_or_default();
                let matched = self.pending_user.as_deref() == Some(text);
                if matched {
                    self.pending_user = None;
                }
                if !matched && !text.is_empty() && !Self::is_refine_request(text) {
                    self.message("you", text, Color::Cyan);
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
            "execution_finished" => {
                let output = history::text_of("execution_finished", &event.payload);
                let id = event.payload["execution_id"].as_str().unwrap_or("tool");
                self.transcript.push(TranscriptEntry::Tool {
                    id: id.to_owned(),
                    output,
                    failed: event.payload.get("error").is_some(),
                    duration_ms: event.payload["duration_ms"].as_u64(),
                });
            }
            "turn_cancelled" => {
                self.system("turn cancelled");
            }
            "project_check" => {
                let code = event.payload["exit_code"].as_i64().unwrap_or(-1);
                let log = event.payload["log"].as_str().unwrap_or_default();
                self.system(format!("project check exited {code} · {log}"));
            }
            "context_compact" => self.system("context compacted"),
            "workspace_snapshot_unavailable" => {
                let error = event.payload["error"].as_str().unwrap_or_default();
                self.system(format!("workspace snapshot unavailable · {error}"));
            }
            _ => {}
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
        });
    }

    fn assistant(&mut self, text: String) {
        self.transcript.push(TranscriptEntry::Assistant {
            text,
            rendered: None,
        });
    }

    fn message_lines(label: &str, text: &str, color: Color) -> Vec<Line<'static>> {
        let style = Style::default().fg(color).add_modifier(Modifier::BOLD);
        let mut output = Vec::new();
        let mut lines = text.lines();
        let first = lines.next().unwrap_or_default();
        output.push(Line::from(vec![
            Span::styled(format!("{label} │ "), style),
            Span::raw(first.to_owned()),
        ]));
        for line in lines {
            output.push(Line::from(vec![
                Span::styled(" ".repeat(label.chars().count().saturating_add(3)), style),
                Span::raw(line.to_owned()),
            ]));
        }
        output.push(Line::default());
        output
    }

    fn system(&mut self, text: impl AsRef<str>) {
        self.message("system", text.as_ref(), Color::DarkGray);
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
        let area = frame.area();
        if self.editor.is_full() {
            configure_textarea(self.editor.textarea_mut(), area.width, true, true);
            frame.render_widget(self.editor.textarea(), area);
            self.draw_session_picker(frame, area);
            self.draw_auth_picker(frame, area);
            self.draw_confirmation(frame, area);
            return;
        }
        let queue_height = if self.queue.is_empty() {
            0
        } else {
            (self.queue.len() as u16 + 2).clamp(3, 6)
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
            let queued = self
                .queue
                .iter()
                .enumerate()
                .map(|(index, prompt)| {
                    let first = prompt.lines().next().unwrap_or_default();
                    format!("{}. {}", index + 1, first)
                })
                .collect::<Vec<_>>()
                .join("\n");
            frame.render_widget(
                Paragraph::new(queued).block(
                    Block::bordered()
                        .title("Queued")
                        .title_bottom("Ctrl+Z restores the last item"),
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
        self.draw_session_picker(frame, area);
        self.draw_auth_picker(frame, area);
        self.draw_confirmation(frame, area);
    }

    fn draw_header(&self, frame: &mut Frame, area: Rect) {
        let workspace = self
            .config
            .workspace
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        let state = if self.error_pending {
            Span::styled("● ERROR", Style::default().fg(Color::LightRed))
        } else if self.running {
            Span::styled(
                "● WORKING",
                Style::default()
                    .fg(Color::LightYellow)
                    .add_modifier(Modifier::BOLD),
            )
        } else {
            Span::styled("● READY", Style::default().fg(Color::LightGreen))
        };
        let brand = Span::styled(
            " Praxis ",
            Style::default()
                .fg(Color::Rgb(125, 207, 224))
                .add_modifier(Modifier::BOLD),
        );
        let separator = Span::styled("│ ", Style::default().fg(Color::DarkGray));
        let workspace = Span::styled(workspace.into_owned(), Style::default().fg(Color::Gray));
        let state_width = state.width();
        let workspace_fits = brand
            .width()
            .saturating_add(separator.width())
            .saturating_add(workspace.width())
            .saturating_add(2)
            .saturating_add(state_width)
            <= usize::from(area.width);
        let mut spans = vec![brand];
        if workspace_fits {
            spans.extend([separator, workspace, Span::raw("  ")]);
        } else {
            spans.push(Span::raw("  "));
        }
        spans.push(state);
        if let Some(model) = self.model.as_deref() {
            let effort = format!("/{}", self.effort.as_deref().unwrap_or("default"));
            let used = spans.iter().map(Span::width).sum::<usize>();
            let suffix = Span::raw("  │ ").width()
                + Span::raw(model).width()
                + Span::raw(effort.as_str()).width();
            if used.saturating_add(suffix) <= usize::from(area.width) {
                spans.extend([
                    Span::styled("  │ ", Style::default().fg(Color::DarkGray)),
                    Span::styled(model, Style::default().fg(Color::Gray)),
                    Span::styled(effort, Style::default().fg(Color::DarkGray)),
                ]);
            }
        }
        frame.render_widget(
            Paragraph::new(Line::from(spans)).style(Style::default().bg(Color::Rgb(18, 21, 28))),
            area,
        );
    }

    fn draw_status_bar(&self, frame: &mut Frame, area: Rect) {
        let status = self
            .status
            .strip_suffix(" · daemon starts on first prompt")
            .unwrap_or(&self.status);
        let width = usize::from(area.width);
        let mut spans = vec![Span::styled(
            status,
            Style::default().fg(if self.error_pending {
                Color::LightRed
            } else if self.running {
                Color::LightYellow
            } else {
                Color::Gray
            }),
        )];
        if width >= 96 {
            let metadata = format!(
                "  │ {} │ {}",
                self.session.as_deref().unwrap_or("new"),
                self.active_turn.as_deref().unwrap_or("idle")
            );
            spans.push(Span::styled(metadata, Style::default().fg(Color::DarkGray)));
        }
        let used = spans.iter().map(Span::width).sum::<usize>();
        let available = width.saturating_sub(used.saturating_add(2));
        let details = if self.running {
            [
                "Ctrl+O tools · Ctrl+P sessions · Esc cancel · Ctrl+Q quit",
                "Ctrl+O · Ctrl+P · Esc cancel · Ctrl+Q",
                "^O · ^P · Esc · ^Q",
            ]
        } else {
            [
                "Ctrl+E edit · Ctrl+O tools · Ctrl+P sessions · Ctrl+Z queue · Ctrl+Q quit",
                "Ctrl+E · Ctrl+O · Ctrl+P · Ctrl+Q",
                "^E · ^O · ^P · ^Q",
            ]
        };
        if let Some(detail) = details
            .into_iter()
            .find(|detail| Span::raw(*detail).width() <= available)
        {
            spans.push(Span::styled(
                format!("  {detail}"),
                Style::default().fg(Color::DarkGray),
            ));
        }
        frame.render_widget(
            Paragraph::new(Line::from(spans)).style(Style::default().bg(Color::Rgb(18, 21, 28))),
            area,
        );
    }

    fn draw_transcript(&mut self, frame: &mut Frame, area: Rect) {
        let content_width = area.width.saturating_sub(2).max(1);
        let (mut lines, selected_lines) = self.transcript_lines(content_width);
        if !self.live.is_empty() {
            lines.extend(Self::assistant_lines(&self.live, content_width));
        }
        let block = Block::bordered()
            .border_style(Style::default().fg(Color::Rgb(55, 62, 76)))
            .title(Span::styled(
                " Conversation ",
                Style::default()
                    .fg(Color::Rgb(125, 207, 224))
                    .add_modifier(Modifier::BOLD),
            ));
        if lines.is_empty() {
            let inner = block.inner(area);
            frame.render_widget(block, area);
            self.draw_empty_state(frame, inner);
            return;
        }
        let selected_rows = selected_lines.and_then(|(index, start, end)| {
            (self.scroll_tool == Some(index)).then(|| {
                let height = |range: &[Line<'_>]| {
                    Paragraph::new(range)
                        .wrap(Wrap { trim: false })
                        .line_count(content_width)
                };
                let selected_top = height(&lines[..start]);
                let selected_bottom = selected_top + height(&lines[start..end]);
                (selected_top, selected_bottom)
            })
        });
        let paragraph = Paragraph::new(lines).wrap(Wrap { trim: false });
        let total = paragraph.line_count(content_width);
        let visible = area.height.saturating_sub(2).max(1) as usize;
        let max_scroll = total.saturating_sub(visible);
        self.scroll_back = self.scroll_back.min(max_scroll);
        if let Some((selected_top, selected_bottom)) = selected_rows {
            let viewport_top = max_scroll.saturating_sub(self.scroll_back);
            if selected_top < viewport_top {
                self.scroll_back = max_scroll.saturating_sub(selected_top);
            } else if selected_bottom > viewport_top.saturating_add(visible) {
                let target_top = selected_bottom.saturating_sub(visible);
                self.scroll_back = max_scroll.saturating_sub(target_top);
            }
            self.scroll_tool = None;
        }
        let offset = max_scroll.saturating_sub(self.scroll_back);
        frame.render_widget(
            paragraph
                .block(block)
                .scroll((u16::try_from(offset).unwrap_or(u16::MAX), 0)),
            area,
        );
    }

    fn draw_empty_state(&self, frame: &mut Frame, area: Rect) {
        let workspace = self
            .config
            .workspace
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        let model = self.model.as_deref().unwrap_or("not selected");
        let effort = self.effort.as_deref().unwrap_or("default");
        let logo_style = Style::default()
            .fg(Color::Rgb(125, 207, 224))
            .add_modifier(Modifier::BOLD);
        let label_style = Style::default().fg(Color::Rgb(104, 114, 132));
        let value_style = Style::default().fg(Color::Rgb(210, 216, 226));
        let action_style = Style::default()
            .fg(Color::Rgb(125, 207, 224))
            .add_modifier(Modifier::BOLD);
        let compact = area.height < 8 || area.width < 34;
        let mut lines = if compact {
            vec![Line::styled(
                if area.width >= 16 {
                    "✦ PRAXIS"
                } else {
                    "PRAXIS"
                },
                logo_style,
            )]
        } else {
            vec![
                Line::styled("█▀▀▄ █▀▀▄ █▀▀█ █  █ █ █▀▀", logo_style),
                Line::styled("█▄▄▀ █▄▄▀ █▄▄█  ██  █ ▀▀▄", logo_style),
                Line::styled("█    █  █ █  █ █  █ █ ▄▄█", logo_style),
            ]
        };
        if area.height >= 6 {
            lines.push(Line::default());
            lines.push(Line::from(vec![
                Span::styled("workspace  ", label_style),
                Span::styled(workspace.to_string(), value_style),
            ]));
            if area.height >= 9 && area.width >= 56 {
                lines.push(Line::from(vec![
                    Span::styled("model      ", label_style),
                    Span::styled(model, value_style),
                    Span::styled(format!("  ·  {effort}"), label_style),
                ]));
            }
        }
        if area.height >= 5 && lines.len() < usize::from(area.height) {
            lines.push(Line::default());
        }
        let actions: Vec<&str> = if area.width >= 55 {
            vec!["/model  /models  /effort  /context  /compact  /login"]
        } else if area.width >= 28 {
            vec!["/model  /models  /effort", "/context  /compact  /login"]
        } else if area.width >= 18 {
            vec!["/model  /models", "/effort  /context", "/compact  /login"]
        } else {
            vec![
                "/model", "/models", "/effort", "/context", "/compact", "/login",
            ]
        };
        let remaining = usize::from(area.height).saturating_sub(lines.len());
        lines.extend(
            actions
                .into_iter()
                .take(remaining)
                .map(|actions| Line::styled(actions, action_style)),
        );
        let paragraph = Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .alignment(Alignment::Center);
        let height = u16::try_from(paragraph.line_count(area.width))
            .unwrap_or(u16::MAX)
            .min(area.height);
        let content = Rect {
            y: area.y + area.height.saturating_sub(height) / 2,
            height,
            ..area
        };
        frame.render_widget(paragraph, content);
    }

    fn transcript_lines(
        &mut self,
        width: u16,
    ) -> (Vec<Line<'static>>, Option<(usize, usize, usize)>) {
        let mut lines = Vec::new();
        let mut selected_lines = None;
        let selected_tool = self.selected_tool;
        let expanded_tools = &self.expanded_tools;
        for (index, entry) in self.transcript.iter_mut().enumerate() {
            match entry {
                TranscriptEntry::Message { label, text, color } => {
                    lines.extend(Self::message_lines(label, text, *color));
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
                    output,
                    failed,
                    duration_ms,
                } => {
                    let start = lines.len();
                    lines.extend(Self::tool_lines(
                        id,
                        output,
                        *failed,
                        *duration_ms,
                        expanded_tools.contains(&index),
                        selected_tool == Some(index),
                    ));
                    if selected_tool == Some(index) {
                        selected_lines = Some((index, start, lines.len()));
                    }
                }
            }
        }
        (lines, selected_lines)
    }

    fn assistant_lines(text: &str, width: u16) -> Vec<Line<'static>> {
        let label_style = Style::default()
            .fg(Color::Green)
            .add_modifier(Modifier::BOLD);
        let rendered = markdown_lines(text, width.saturating_sub(12).max(1));
        let mut output = Vec::new();
        let mut rendered = rendered.into_iter();
        if let Some(first) = rendered.next() {
            let mut line = vec![Span::styled("assistant │ ", label_style)];
            line.extend(first.spans);
            output.push(Line::from(line));
        } else {
            output.push(Line::from(Span::styled("assistant │ ", label_style)));
        }
        for line in rendered {
            let mut row = vec![Span::raw("            ")];
            row.extend(line.spans);
            output.push(Line::from(row));
        }
        output.push(Line::default());
        output
    }

    fn tool_lines(
        id: &str,
        output_text: &str,
        failed: bool,
        duration_ms: Option<u64>,
        expanded: bool,
        selected: bool,
    ) -> Vec<Line<'static>> {
        let color = if failed { Color::Red } else { Color::Yellow };
        let marker = if expanded { "▾" } else { "▸" };
        let output_lines = output_text.lines().collect::<Vec<_>>();
        let line_count = output_lines.len().max(1);
        let style = Style::default()
            .fg(color)
            .bg(if selected {
                Color::DarkGray
            } else {
                Color::Reset
            })
            .add_modifier(Modifier::BOLD);
        let mut lines = vec![Line::from(vec![
            Span::styled(format!("tool │ {marker} {id}"), style),
            Span::raw(format!(
                " · {line_count} lines · {}",
                duration_ms
                    .map(|duration| format!("{duration}ms"))
                    .unwrap_or_else(|| "duration unknown".into())
            )),
        ])];
        if expanded {
            if output_lines.is_empty() {
                lines.push(Line::from("       (no output)"));
            } else {
                lines.extend(
                    output_lines
                        .into_iter()
                        .map(|line| Line::from(format!("       {line}"))),
                );
            }
        } else {
            let preview = output_lines
                .iter()
                .find(|line| !line.trim().is_empty())
                .map_or("(no output)", |line| line.trim());
            lines.push(Line::from(format!("       {}", preview)));
        }
        lines.push(Line::default());
        lines
    }

    fn draw_session_picker(&self, frame: &mut Frame, area: Rect) {
        let Some(selected) = self.session_picker else {
            return;
        };
        frame.render_widget(Clear, area);
        let visible = area.height.saturating_sub(2).max(1) as usize;
        let scroll = selected.saturating_sub(visible.saturating_sub(1));
        let lines = self
            .sessions
            .iter()
            .enumerate()
            .map(|(index, id)| {
                let style = if index == selected {
                    Style::default()
                        .fg(Color::Black)
                        .bg(Color::Cyan)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                };
                Line::styled(
                    format!("{} {id}", if index == selected { ">" } else { " " }),
                    style,
                )
            })
            .collect::<Vec<_>>();
        frame.render_widget(
            Paragraph::new(lines)
                .block(
                    Block::bordered()
                        .title("Sessions · current workspace")
                        .title_bottom("Enter switch · Esc close"),
                )
                .scroll((u16::try_from(scroll).unwrap_or(u16::MAX), 0)),
            area,
        );
    }

    fn draw_auth_picker(&self, frame: &mut Frame, area: Rect) {
        let Some(selected) = self.auth_picker else {
            return;
        };
        let height = u16::try_from(self.auth_providers.len().saturating_add(2))
            .unwrap_or(u16::MAX)
            .min(area.height);
        let visible = usize::from(height.saturating_sub(2));
        let start = if self.auth_providers.len() > visible {
            selected
                .saturating_sub(visible / 2)
                .min(self.auth_providers.len() - visible)
        } else {
            0
        };
        let title = if self.auth_providers.len() > visible {
            format!(
                "Login · {}/{}",
                selected.saturating_add(1),
                self.auth_providers.len()
            )
        } else {
            "Login provider".to_owned()
        };
        let width = area.width.min(72);
        let popup = Rect::new(
            area.x + area.width.saturating_sub(width) / 2,
            area.y + area.height.saturating_sub(height) / 2,
            width,
            height,
        );
        let lines = self
            .auth_providers
            .iter()
            .enumerate()
            .skip(start)
            .take(visible)
            .map(|(index, provider)| {
                let status = match self.auth_statuses[index] {
                    AuthStatus::LoggedIn { .. } => "●",
                    AuthStatus::LoggedOut => "○",
                };
                let method = provider.method.label();
                let style = if index == selected {
                    Style::default()
                        .fg(Color::Black)
                        .bg(Color::Cyan)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                };
                Line::styled(
                    format!(
                        "{} {status} {method:<5}  {}",
                        if index == selected { ">" } else { " " },
                        provider.label
                    ),
                    style,
                )
            })
            .collect::<Vec<_>>();
        frame.render_widget(Clear, popup);
        frame.render_widget(
            Paragraph::new(lines).block(Block::bordered().title(title).title_bottom(
                if width < 48 {
                    "↑↓ · Enter · Esc"
                } else {
                    "↑↓/j/k select · Enter login · Esc close"
                },
            )),
            popup,
        );
    }

    fn draw_confirmation(&mut self, frame: &mut Frame, area: Rect) {
        let Some(confirmation) = &mut self.pending_confirmation else {
            return;
        };
        frame.render_widget(Clear, area);
        let paragraph = Paragraph::new(confirmation.diff.as_str())
            .wrap(Wrap { trim: false })
            .block(
                Block::bordered()
                    .title(format!("Confirm write · {}", confirmation.path))
                    .title_bottom("y accept · n/Esc reject · PgUp/PgDn scroll"),
            );
        let total = paragraph.line_count(area.width.saturating_sub(2).max(1));
        let visible = area.height.saturating_sub(2).max(1) as usize;
        confirmation.scroll = confirmation.scroll.min(total.saturating_sub(visible));
        frame.render_widget(
            paragraph.scroll((u16::try_from(confirmation.scroll).unwrap_or(u16::MAX), 0)),
            area,
        );
    }
}

struct TerminalGuard;

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), DisableBracketedPaste);
        let _ = ratatui::try_restore();
    }
}

/// Run the interactive terminal front end.
pub fn run(config: Config, session: Option<String>) -> Result<()> {
    crate::config::refresh_models_background(config.state_dir.clone());
    let mut app = App::new(config, session);
    let mut terminal = ratatui::try_init()?;
    let _guard = TerminalGuard;
    execute!(io::stdout(), EnableBracketedPaste)?;
    let outcome = app.run_loop(&mut terminal);
    let resume = app
        .session
        .as_ref()
        .filter(|_| app.running)
        .map(|id| format!("turn continues in background · praxis --session {id} tui"));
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
    let inner_width = width.saturating_sub(2);
    let placeholder = if inner_width >= 52 {
        "Ask Praxis to inspect, change, or explain this workspace"
    } else if inner_width >= 32 {
        "Ask Praxis to inspect or change"
    } else if inner_width >= 18 {
        "Inspect or change"
    } else {
        "Ask Praxis"
    };
    let hint = if expanded {
        if inner_width >= 24 {
            "Enter send · Esc compact"
        } else {
            "Enter · Esc"
        }
    } else if inner_width >= 68 {
        "Enter send · Shift/Alt+Enter newline · Ctrl+E size · Esc compact"
    } else if inner_width >= 48 {
        "Enter send · Shift/Alt+Enter newline · Ctrl+E edit"
    } else if inner_width >= 36 {
        "Enter send · Shift/Alt+Enter · ^E edit"
    } else if inner_width >= 24 {
        "Enter send · ^E edit"
    } else {
        "Enter send"
    };
    let title = if full {
        " Prompt · full "
    } else if expanded {
        " Prompt · half "
    } else {
        " Prompt "
    };
    textarea.set_block(
        Block::bordered()
            .border_style(Style::default().fg(if expanded {
                Color::Rgb(125, 207, 224)
            } else {
                Color::Rgb(55, 62, 76)
            }))
            .title(Span::styled(
                title,
                Style::default()
                    .fg(Color::Rgb(125, 207, 224))
                    .add_modifier(Modifier::BOLD),
            ))
            .title_bottom(Span::styled(hint, Style::default().fg(Color::DarkGray))),
    );
    textarea.set_placeholder_text(placeholder);
    textarea.set_placeholder_style(Style::default().fg(Color::DarkGray));
    textarea.set_wrap_mode(WrapMode::WordOrGlyph);
    textarea.set_cursor_line_style(Style::default());
    textarea.set_cursor_style(
        Style::default()
            .fg(Color::Black)
            .bg(Color::Rgb(125, 207, 224)),
    );
}

fn markdown_lines(text: &str, width: u16) -> Vec<Line<'static>> {
    let options = tui_markdown::Options::default().table_width(width.max(1));
    tui_markdown::from_str_with_options(text, &options)
        .lines
        .into_iter()
        .map(|line| {
            Line::from(
                line.spans
                    .into_iter()
                    .map(|span| Span::styled(span.content.into_owned(), span.style))
                    .collect::<Vec<_>>(),
            )
        })
        .collect()
}

fn normalize_paste(text: String) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

fn ensure_daemon(config: &WorkerConfig) -> Result<()> {
    if client::connect(&config.state_dir)?.is_some() {
        return Ok(());
    }
    let executable = std::env::current_exe()?;
    let mut command = Command::new(executable);
    command
        .arg("--workspace")
        .arg(&config.workspace)
        .arg("--state-dir")
        .arg(&config.state_dir);
    if config.config_explicit {
        command.arg("--config").arg(&config.config_path);
    }
    // Keep a turn alive when the terminal that started the daemon goes away.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
    fs::create_dir_all(&config.state_dir)?;
    let stderr_path = config.state_dir.join("daemon.stderr");
    let stderr = fs::File::create(&stderr_path)?;
    let mut child = command
        .arg("daemon")
        .arg("start")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(stderr))
        .spawn()?;
    for _ in 0..100 {
        if client::connect(&config.state_dir)?.is_some() {
            return Ok(());
        }
        if child.try_wait()?.is_some() {
            let status = child.wait()?;
            let stderr = fs::read_to_string(&stderr_path)?;
            let stderr = stderr.trim();
            let message = if stderr.is_empty() {
                format!("daemon exited before accepting connections ({status})")
            } else {
                format!("daemon exited before accepting connections ({status}): {stderr}")
            };
            return Err(message.into());
        }
        thread::sleep(Duration::from_millis(20));
    }
    let _ = child.kill();
    child.wait()?;
    let stderr = fs::read_to_string(&stderr_path)?;
    let stderr = stderr.trim();
    if stderr.is_empty() {
        Err("daemon did not accept connections".into())
    } else {
        Err(format!("daemon did not accept connections: {stderr}").into())
    }
}

fn run_worker(
    config: WorkerConfig,
    session: Option<String>,
    prompt: String,
    tx: Sender<WorkerMessage>,
) -> Result<()> {
    ensure_daemon(&config)?;
    let mut connection =
        client::connect(&config.state_dir)?.ok_or("daemon did not accept connections")?;
    let mut request = json!({
        "op": "run",
        "workspace": config.workspace.display().to_string(),
        "model": config.model,
        "base_url": config.base_url,
        "session": session,
        "prompt": prompt,
    });
    if config.config_explicit {
        request["config"] = json!(config.config_path.display().to_string());
    }
    connection.send(&request)?;
    let mut seen = HashSet::new();
    while let Some(frame) = connection.next_frame()? {
        match frame["type"].as_str() {
            Some("accepted") => {
                let _ = tx.send(WorkerMessage::Accepted {
                    session: frame["session_id"].as_str().unwrap_or_default().to_owned(),
                    turn: frame["turn_id"].as_str().map(str::to_owned),
                    stats: frame["stats"].as_str().map(str::to_owned),
                    model: frame["model"].as_str().map(str::to_owned),
                    effort: frame["effort"].as_str().map(str::to_owned),
                });
            }
            Some("idle") => return Ok(()),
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
        Some("confirm") => {
            let (reply, answer) = mpsc::channel();
            let accepted = tx
                .send(WorkerMessage::Confirmation {
                    path: frame["path"].as_str().unwrap_or_default().to_owned(),
                    diff: frame["diff"].as_str().unwrap_or_default().to_owned(),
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
        Some("selection") => {
            let _ = tx.send(WorkerMessage::Selection {
                model: frame["model"].as_str().map(str::to_owned),
                effort: frame["effort"].as_str().map(str::to_owned),
            });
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
    use super::{WorkerConfig, normalize_paste};
    use crate::{
        auth::AuthCommand,
        config::{Config, Options},
    };
    use std::fs;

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
