//! The event loop. It owns the terminal and the daemon connections, turns
//! terminal events and daemon frames into state changes, and runs the effects
//! the state asks for.

use super::{
    commands::Query,
    popup::{self, PickerKind, Popup, SessionInfo},
    state::{App, Effect, Reply, WorkerConfig},
    term::Term,
    theme, view,
};
use crate::{
    ControlOp, Result, Session,
    auth::{AuthCommand, AuthStore, Status as AuthStatus},
    client,
    config::{Config, Options},
    history,
};
use crossterm::{
    cursor::{Hide, Show},
    event::{
        DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
        Event, EventStream, KeyboardEnhancementFlags, PopKeyboardEnhancementFlags,
        PushKeyboardEnhancementFlags,
    },
    execute,
    terminal::{
        EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
        supports_keyboard_enhancement,
    },
};
use futures_util::StreamExt;
use ratatui::{backend::CrosstermBackend, layout::Size, text::Line};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    io::{self, BufWriter, Stdout, Write},
    path::Path,
    thread,
    time::{Duration, Instant},
};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

const FRAME: Duration = Duration::from_millis(16);
const TICK: Duration = Duration::from_millis(100);
const RESIZE: Duration = Duration::from_millis(75);
const SECOND: Duration = Duration::from_secs(1);
/// How long the watch of the workspace waits before it tries the daemon again.
const RETRY: Duration = Duration::from_millis(500);

enum Msg {
    Frame(u64, Value),
    /// A lifecycle event of a session of the workspace. `backlog` is history
    /// from before the terminal started; the rest happened while it runs.
    Watched {
        session: String,
        title: Option<String>,
        backlog: bool,
        event: history::Event,
    },
    /// The subscription caught up: what follows happens now.
    CaughtUp,
    /// The daemon no longer knows this question.
    Moot(String),
    Ended(u64, Option<String>),
    Reply(Reply, std::result::Result<Value, String>),
    Ready(std::result::Result<(), String>),
    Control(std::result::Result<(ControlOp, String, Option<String>), String>),
    Hint(String),
}

struct Driver {
    app: App,
    term: Term<BufWriter<Stdout>>,
    alt: Option<ratatui::Terminal<CrosstermBackend<Stdout>>>,
    tx: UnboundedSender<Msg>,
    rx: UnboundedReceiver<Msg>,
    /// Frames of workers from before the last one are dropped.
    generation: u64,
    login: Option<AuthCommand>,
    dirty: bool,
    last_draw: Instant,
    resize: Option<Instant>,
    deferred_reflow: bool,
    kitty: bool,
}

/// Run the interactive terminal front end.
pub fn run(config: Config, session: Option<String>, first_message: Option<String>) -> Result<()> {
    if let Some(id) = session.as_deref() {
        history::require_workspace(&config.workspace, &config.state_dir, id)?;
    }
    crate::config::refresh_models_background(config.state_dir.clone());
    let cfg = WorkerConfig {
        workspace: config.workspace.clone(),
        state_dir: config.state_dir.clone(),
        config_path: config.config_path.clone(),
        config_explicit: config.config_explicit,
        model: config
            .model_explicit
            .then(|| config.model.clone())
            .flatten(),
        base_url: config.base_url_override.clone(),
        effort: config.effort.clone(),
        context_window: config.context_window,
    };
    let app = App::new(
        cfg,
        None,
        config.model.clone(),
        config.effort.clone(),
        first_message,
    );
    let (width, height, top, kitty) = setup()?;
    let _guard = Guard { kitty };
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore(kitty);
        hook(info);
    }));
    let (tx, rx) = unbounded_channel();
    let (watching, watched) = (tx.clone(), app.cfg.clone());
    thread::spawn(move || watch(watching, watched));
    let mut driver = Driver {
        app,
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
        kitty,
    };
    driver.open(session);
    driver.app.reflow = false;
    driver.effects(vec![Effect::Connect]);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let outcome = runtime.block_on(driver.run());
    let _ = driver.term.finish();
    let resume = driver
        .app
        .session
        .as_ref()
        .filter(|_| driver.app.busy)
        .map(|id| format!("turn continues in background · praxis --session {id}"));
    drop(driver);
    drop(_guard);
    if let Some(resume) = resume {
        eprintln!("{resume}");
    }
    outcome
}

/// Raw mode, bracketed paste and, where the terminal has it, the keyboard
/// protocol that tells Shift+Enter from Enter. Returns the size, the row the
/// cursor is on and whether the protocol was enabled.
fn setup() -> Result<(u16, u16, u16, bool)> {
    enable_raw_mode()?;
    let (width, height) = crossterm::terminal::size()?;
    let (column, mut row) = crossterm::cursor::position().unwrap_or((0, 0));
    let mut out = io::stdout();
    if column > 0 {
        write!(out, "\r\n")?;
        row = (row + 1).min(height - 1);
    }
    let kitty = supports_keyboard_enhancement().unwrap_or(false);
    execute!(out, EnableBracketedPaste, Hide)?;
    if kitty {
        execute!(
            out,
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        )?;
    }
    Ok((width, height, row, kitty))
}

fn restore(kitty: bool) {
    let mut out = io::stdout();
    if kitty {
        let _ = execute!(out, PopKeyboardEnhancementFlags);
    }
    let _ = execute!(out, DisableBracketedPaste, DisableMouseCapture, Show);
    let _ = disable_raw_mode();
}

struct Guard {
    kitty: bool,
}

impl Drop for Guard {
    fn drop(&mut self) {
        restore(self.kitty);
    }
}

impl Driver {
    async fn run(&mut self) -> Result<()> {
        let mut events = EventStream::new();
        loop {
            let now = Instant::now();
            let mut wake = Duration::from_secs(3600);
            if self.dirty {
                wake = wake.min((self.last_draw + FRAME).saturating_duration_since(now));
            }
            if self.app.busy {
                wake = wake.min(TICK);
            }
            if self.app.counting_down() {
                wake = wake.min(SECOND);
            }
            if let Some(at) = self.resize {
                wake = wake.min(at.saturating_duration_since(now));
            }
            tokio::select! {
                event = events.next() => match event {
                    Some(Ok(event)) => self.terminal_event(event),
                    Some(Err(error)) => return Err(error.into()),
                    None => break,
                },
                Some(msg) = self.rx.recv() => self.message(msg),
                () = tokio::time::sleep(wake) => {}
            }
            while let Ok(msg) = self.rx.try_recv() {
                self.message(msg);
            }
            if self.app.busy && self.last_draw.elapsed() >= TICK {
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
            if let Some(command) = self.login.take() {
                drop(events);
                self.run_login(command)?;
                events = EventStream::new();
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

    fn terminal_event(&mut self, event: Event) {
        self.dirty = true;
        let effects = match event {
            Event::Key(key) => self.app.key(key),
            Event::Paste(text) => {
                self.app.paste(&text);
                Vec::new()
            }
            Event::Mouse(mouse) => {
                self.app.mouse(mouse);
                Vec::new()
            }
            Event::Resize(..) => {
                self.resize = Some(Instant::now() + RESIZE);
                Vec::new()
            }
            _ => Vec::new(),
        };
        self.effects(effects);
    }

    /// The terminal has stopped changing size. A new width needs the history
    /// written again; a new height only moves the bottom area.
    fn resized(&mut self) -> Result<()> {
        let (width, height) = crossterm::terminal::size()?;
        let size = Size::new(width, height);
        if width != self.term.size().width {
            self.term.set_size(size)?;
            if self.app.streaming() {
                self.deferred_reflow = true;
            } else {
                self.app.reflow = true;
            }
        } else if height != self.term.size().height {
            self.term.set_size(size)?;
        }
        self.dirty = true;
        Ok(())
    }

    fn message(&mut self, msg: Msg) {
        self.dirty = true;
        let effects = match msg {
            Msg::Frame(generation, frame) if generation == self.generation => {
                self.app.frame(&frame);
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
                    let effects = self.app.watch(&session, title, event);
                    self.refresh_sessions();
                    effects
                }
            }
            Msg::CaughtUp => {
                // A session that waited for a decision before the terminal
                // started has no title from the events alone.
                for id in self.app.unnamed() {
                    let title = history::brief(&self.app.cfg.state_dir, &id)
                        .map(|brief| brief.title)
                        .unwrap_or_default();
                    self.app.name(&id, title);
                }
                Vec::new()
            }
            Msg::Moot(decision) => {
                self.app.moot(&decision);
                Vec::new()
            }
            Msg::Ended(generation, error) if generation == self.generation => {
                self.app.ended(error);
                Vec::new()
            }
            Msg::Reply(reply, result) => self.app.reply(reply, result),
            Msg::Ready(result) => self.app.ready(result),
            Msg::Control(Ok((op, report, created))) => {
                if let Some(id) = created {
                    self.app.session = Some(id);
                }
                match op {
                    ControlOp::SetModel(model) => self.app.model = Some(model),
                    ControlOp::SetEffort(effort) => self.app.effort = Some(effort),
                    _ => {}
                }
                self.app.notice(report);
                Vec::new()
            }
            Msg::Control(Err(error)) | Msg::Hint(error) => {
                self.app.hint = Some(error);
                Vec::new()
            }
            _ => Vec::new(),
        };
        self.effects(effects);
    }

    // ---- drawing ----------------------------------------------------------

    fn render(&mut self) -> Result<()> {
        self.dirty = false;
        self.last_draw = Instant::now();
        self.sync_alt()?;
        if let Some(alt) = &mut self.alt {
            alt.draw(|frame| view::fullscreen(&mut self.app, frame))?;
            return Ok(());
        }
        if self.deferred_reflow && !self.app.streaming() {
            self.deferred_reflow = false;
            self.app.reflow = true;
        }
        if self.app.reflow {
            self.app.reflow = false;
            let (width, height) = crossterm::terminal::size()?;
            self.term.clear_all(Size::new(width, height))?;
            self.app.printed = 0;
        }
        view::paint(&mut self.app, &mut self.term)?;
        Ok(())
    }

    /// Full-screen views use the alternate screen and the mouse wheel; they
    /// give both back when they close.
    fn sync_alt(&mut self) -> Result<()> {
        let want = self.app.popups.last().is_some_and(Popup::fullscreen);
        if want && self.alt.is_none() {
            self.term.writer().flush()?;
            execute!(io::stdout(), EnterAlternateScreen, EnableMouseCapture)?;
            self.alt = Some(ratatui::Terminal::new(CrosstermBackend::new(io::stdout()))?);
        } else if !want && self.alt.is_some() {
            self.alt = None;
            execute!(io::stdout(), DisableMouseCapture, LeaveAlternateScreen)?;
            self.term.invalidate()?;
        }
        Ok(())
    }

    // ---- effects ----------------------------------------------------------

    fn effects(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            self.effect(effect);
        }
    }

    fn effect(&mut self, effect: Effect) {
        let cfg = self.app.cfg.clone();
        let tx = self.tx.clone();
        match effect {
            Effect::Connect => {
                std::thread::spawn(move || {
                    let ready = crate::daemon::for_work(&cfg.state_dir, true, daemon_config(&cfg))
                        .map(|_| ())
                        .map_err(|error| error.to_string());
                    let _ = tx.send(Msg::Ready(ready));
                });
            }
            Effect::Turn { op, session, model } => {
                let mut request = base_request(&cfg, "turn");
                request["turn"] = json!(op);
                request["session_id"] = json!(session);
                request["model"] = json!(model.or(cfg.model.clone()));
                request["effort"] = json!(cfg.effort);
                self.work(request, session);
            }
            Effect::Undo(session) => {
                let mut request = base_request(&cfg, "undo");
                request["session_id"] = json!(session);
                self.work(request, None);
            }
            Effect::Send(request, reply) => {
                std::thread::spawn(move || {
                    let result = daemon_request(&cfg.state_dir, &request, reply.expect())
                        .map_err(|error| error.to_string());
                    let _ = tx.send(Msg::Reply(reply, result));
                });
            }
            Effect::Control { op, session } => {
                std::thread::spawn(move || {
                    let result = control(&cfg, session, op).map_err(|error| error.to_string());
                    let _ = tx.send(Msg::Control(result));
                });
            }
            Effect::Cancel { session, turn } => {
                std::thread::spawn(move || {
                    if let Err(error) = client::cancel_turn(&cfg.state_dir, &session, Some(&turn)) {
                        let _ = tx.send(Msg::Hint(format!("取消失败: {error}")));
                    }
                });
            }
            Effect::Answer { decision, accepted } => {
                let Some(session) = self.app.session.clone() else {
                    return;
                };
                std::thread::spawn(move || {
                    match client::decide(&cfg.state_dir, &session, &decision, accepted) {
                        Ok(true) => {}
                        // Nothing will end the question, such as after the
                        // daemon stopped while it waited.
                        Ok(false) => {
                            let _ = tx.send(Msg::Moot(decision));
                        }
                        Err(error) => {
                            let _ = tx.send(Msg::Hint(format!("回答失败: {error}")));
                        }
                    }
                });
            }
            Effect::Attach { session, after } => {
                self.generation += 1;
                let generation = self.generation;
                std::thread::spawn(move || {
                    let result = attach(&cfg, &session, after, generation, &tx);
                    let _ = tx.send(Msg::Ended(generation, result.err().map(|e| e.to_string())));
                });
            }
            Effect::Query(query) => match self.query(query) {
                Ok(text) => self.app.notice(text),
                Err(error) => self.app.hint = Some(error.to_string()),
            },
            Effect::Sessions => {
                // A session that waits for a decision is offered first.
                let waiting = self.app.waiting().map(|(id, _)| id.to_owned());
                let open = matches!(
                    self.app.popups.last(),
                    Some(Popup::Picker(picker)) if picker.kind == PickerKind::Sessions
                );
                match sessions(
                    &cfg,
                    self.app.session.as_deref(),
                    waiting.as_deref(),
                    &self.app.waiting_sessions(),
                ) {
                    Ok((rows, selected)) => {
                        if open {
                            self.app.sessions_changed(rows);
                        } else if rows.is_empty() {
                            let _ = selected;
                            self.app.hint = Some("此工作区没有会话".into());
                        } else {
                            self.app
                                .show_picker(PickerKind::Sessions, "会话", rows, selected);
                        }
                    }
                    Err(error) => self.app.hint = Some(format!("会话不可用 · {error}")),
                }
            }
            Effect::Models => match self.models() {
                Ok(()) => {}
                Err(error) => self.app.hint = Some(error.to_string()),
            },
            Effect::Providers => match self.providers() {
                Ok(()) => {}
                Err(error) => self.app.hint = Some(format!("登录方式不可用 · {error}")),
            },
            Effect::Login(command) => self.login = Some(command),
            Effect::Copy(text) => {
                let _ = self.term.writer().flush();
                if let Err(error) = super::copy_text(&text) {
                    self.app.hint = Some(error.to_string());
                }
            }
            Effect::Fork(id) => {
                let forked = self
                    .load_config()
                    .and_then(|config| Session::read_only(&config, &id)?.fork());
                match forked {
                    Ok(fork) => {
                        self.open(Some(fork.clone()));
                        self.app.notice(format!(
                            "已分叉 · {}",
                            fork.chars().take(8).collect::<String>()
                        ));
                    }
                    Err(error) => self.app.hint = Some(error.to_string()),
                }
            }
            Effect::Open(session) => self.open(session),
            Effect::Diff => match self
                .load_config()
                .and_then(|config| crate::inspect::report(&config, "diff"))
            {
                Ok(text) => {
                    let lines = text
                        .lines()
                        .map(|line| Line::styled(line.to_owned(), theme::diff_color(line)))
                        .collect();
                    self.app.show_diff(lines);
                }
                Err(error) => self.app.hint = Some(error.to_string()),
            },
            Effect::Quit => self.app.quit = true,
        }
    }

    /// Start a worker that carries one request to the end of its turn.
    fn work(&mut self, request: Value, session: Option<String>) {
        self.generation += 1;
        let generation = self.generation;
        let (cfg, tx) = (self.app.cfg.clone(), self.tx.clone());
        std::thread::spawn(move || {
            let result = work(&cfg, request, session, generation, &tx);
            let _ = tx.send(Msg::Ended(generation, result.err().map(|e| e.to_string())));
        });
    }

    /// The session picker shows the workspace as it is now, so it is read
    /// again whenever something happens in the workspace.
    fn refresh_sessions(&mut self) {
        if matches!(
            self.app.popups.last(),
            Some(Popup::Picker(picker)) if picker.kind == PickerKind::Sessions
        ) {
            self.effect(Effect::Sessions);
        }
    }

    /// Show a session, or an empty one.
    fn open(&mut self, session: Option<String>) {
        self.generation += 1;
        let (selection, events) = match &session {
            Some(id) => {
                let state = &self.app.cfg.state_dir;
                let selection = history::stored_config(state, id)
                    .map(|stored| {
                        let model = stored
                            .model
                            .name
                            .or_else(|| self.load_config().ok().and_then(|config| config.model));
                        (model, stored.model.effort)
                    })
                    .unwrap_or_default();
                match history::read(state, id, 0) {
                    Ok(events) => (selection, events),
                    Err(error) => {
                        self.app.error(format!("历史不可用 · {error}"));
                        (selection, Vec::new())
                    }
                }
            }
            None => (Default::default(), Vec::new()),
        };
        let effects = self.app.open(session, selection, events);
        self.effects(effects);
    }

    fn load_config(&self) -> Result<Config> {
        Config::load(options(&self.app.cfg))
    }

    fn query(&self, query: Query) -> Result<String> {
        let config = self.load_config()?;
        let session = self.app.session.as_deref();
        let read = || -> Result<Session> {
            Session::read_only(&config, session.ok_or("没有活动会话")?)
        };
        Ok(match query {
            Query::Doctor => crate::diagnostics::report(&config, session).text(),
            Query::Usage => read()?.usage_report()?,
            Query::Context => read()?.context_report()?,
            Query::Config => crate::inspect::report(&config, "config")?,
            Query::Trust => crate::inspect::report(&config, "trust")?,
            Query::Skills => crate::inspect::report(&config, "skills")?,
            Query::Mcp => crate::inspect::report(&config, "mcp")?,
        })
    }

    fn models(&mut self) -> Result<()> {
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
            .app
            .model
            .as_deref()
            .and_then(|name| config.model_spec(name).ok())
            .map(|spec| spec.key)
            .unwrap_or_else(|| config.model_key.clone());
        let mut keys: Vec<&str> = config.model_keys().collect();
        if keys.is_empty() {
            return Err("没有配置模型".into());
        }
        let provider_of = |key: &str| {
            key.split_once('/')
                .map_or(key.to_owned(), |(p, _)| p.to_owned())
        };
        keys.sort_by_key(|key| !logged_in.contains(&provider_of(key)));
        let selected = keys.iter().position(|key| *key == current).unwrap_or(0);
        let rows = keys
            .iter()
            .map(|key| {
                popup::model_row(key, logged_in.contains(&provider_of(key)), *key == current)
            })
            .collect();
        self.app
            .show_picker(PickerKind::Models, "模型", rows, selected);
        Ok(())
    }

    fn providers(&mut self) -> Result<()> {
        let config = self.load_config()?;
        let providers = config.auth_providers();
        let statuses = AuthStore::new(&config.config_path).statuses(&providers)?;
        let rows = providers
            .iter()
            .zip(&statuses)
            .map(|(provider, status)| {
                popup::provider_row(
                    &provider.id,
                    &provider.label,
                    provider.method.label(),
                    matches!(status, AuthStatus::LoggedIn { .. }),
                )
            })
            .collect();
        self.app.show_picker(PickerKind::Auth, "登录", rows, 0);
        Ok(())
    }

    /// Login prompts for a key or opens a browser, so the terminal goes back
    /// to normal for it and the conversation is written again afterwards.
    fn run_login(&mut self, command: AuthCommand) -> Result<()> {
        let config = self.load_config()?;
        let store = AuthStore::new(&config.config_path);
        let providers = config.auth_providers();
        let provider = match &command {
            AuthCommand::Login(id) => providers.iter().find(|p| &p.id == id),
            _ => None,
        };
        let interactive = provider.is_some();
        if interactive {
            self.term.finish()?;
            restore(self.kitty);
        }
        let outcome = std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .map_err(|error| error.to_string())?
                        .block_on(command.clone().execute(&store, &providers))
                        .map_err(|error| error.to_string())
                })
                .join()
                .unwrap_or_else(|_| Err("login panicked".into()))
        });
        if interactive {
            enable_raw_mode()?;
            execute!(io::stdout(), EnableBracketedPaste, Hide)?;
            if self.kitty {
                execute!(
                    io::stdout(),
                    PushKeyboardEnhancementFlags(
                        KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
                    )
                )?;
            }
            self.app.reflow = true;
        }
        self.dirty = true;
        match outcome {
            Ok(report) => match provider {
                Some(provider) => {
                    if self.app.model.is_none()
                        && let Some(model) = &provider.default_model
                    {
                        self.app.model = Some(format!("{}/{model}", provider.id));
                    }
                    self.app.notice(format!("{} connected", provider.label));
                }
                None => self.app.notice(report),
            },
            Err(error) => self.app.error(error),
        }
        Ok(())
    }
}

fn options(cfg: &WorkerConfig) -> Options {
    Options {
        workspace: Some(cfg.workspace.clone()),
        config: cfg.config_explicit.then(|| cfg.config_path.clone()),
        state_dir: Some(cfg.state_dir.clone()),
        model: cfg.model.clone(),
        effort: None,
        base_url: cfg.base_url.clone(),
    }
}

fn base_request(cfg: &WorkerConfig, op: &str) -> Value {
    let mut request = json!({
        "op": op,
        "workspace": cfg.workspace.display().to_string(),
        "base_url": cfg.base_url,
    });
    if cfg.config_explicit {
        request["config"] = json!(cfg.config_path.display().to_string());
    }
    request
}

/// Run one control operation, creating the session first when there is none.
/// Returns the operation, the report and the id of a session that was created.
fn control(
    cfg: &WorkerConfig,
    session: Option<String>,
    op: ControlOp,
) -> Result<(ControlOp, String, Option<String>)> {
    let config = Config::load(options(cfg))?;
    let (id, created) = match session {
        Some(id) => (id, None),
        None => {
            let id = Session::create(&config)?.id().to_owned();
            (id.clone(), Some(id))
        }
    };
    let report = client::control(&config, &id, &op)?;
    Ok((op, report, created))
}

/// The sessions of this workspace, newest first, and the one to select:
/// `prefer` when it is among them, else the shown session.
fn sessions(
    cfg: &WorkerConfig,
    current: Option<&str>,
    prefer: Option<&str>,
    waiting: &[String],
) -> Result<(Vec<popup::PickerRow>, usize)> {
    let busy: HashSet<String> = client::status(&cfg.state_dir)
        .ok()
        .flatten()
        .map(|status| {
            status
                .sessions
                .into_iter()
                .filter(|session| session.busy)
                .map(|session| session.session_id)
                .collect()
        })
        .unwrap_or_default();
    let mut summaries = history::summaries(Some(&cfg.workspace), &cfg.state_dir)?;
    summaries.reverse();
    let mut rows = Vec::new();
    for summary in &summaries {
        let brief = history::brief(&cfg.state_dir, &summary.id)?;
        rows.push(popup::session_row(&SessionInfo {
            id: summary.id.clone(),
            title: if brief.title.is_empty() {
                "（空会话）".into()
            } else {
                brief.title
            },
            workspace: Path::new(&summary.workspace)
                .file_name()
                .map_or(summary.workspace.clone(), |name| {
                    name.to_string_lossy().into_owned()
                }),
            busy: busy.contains(&summary.id),
            waiting: waiting.contains(&summary.id),
            failed: brief.failed,
            pending: summary.pending,
            children: brief.children,
        }));
    }
    let selected = |id: &str| summaries.iter().position(|summary| summary.id == id);
    let selected = prefer
        .and_then(selected)
        .or_else(|| current.and_then(selected))
        .unwrap_or(0);
    Ok((rows, selected))
}

/// Send one operation that the daemon answers at once, and wait for `expect`.
fn daemon_request(state: &Path, request: &Value, expect: &str) -> Result<Value> {
    let mut connection = client::connect(state)?.ok_or("daemon is not running")?;
    connection.send(request)?;
    while let Some(frame) = connection.next_frame()? {
        match frame["type"].as_str() {
            Some("error") => return Err(client::refusal(&frame)),
            Some(kind) if kind == expect => return Ok(frame),
            _ => {}
        }
    }
    Err("the daemon closed the connection".into())
}

fn daemon_config(cfg: &WorkerConfig) -> Option<&Path> {
    cfg.config_explicit.then_some(cfg.config_path.as_path())
}

/// Follow one request to the end of its turn, and the turns the daemon goes
/// on with after it.
fn work(
    cfg: &WorkerConfig,
    request: Value,
    session: Option<String>,
    generation: u64,
    tx: &UnboundedSender<Msg>,
) -> Result<()> {
    let mut connection =
        crate::daemon::for_work(&cfg.state_dir, true, daemon_config(cfg))?.ok_or("no daemon")?;
    let undoing = request["op"] == "undo";
    let mut session = session.or_else(|| request["session_id"].as_str().map(str::to_owned));
    connection.send(&request)?;
    let mut cursor = 0;
    while let Some(frame) = connection.next_frame()? {
        cursor = cursor.max(frame["seq"].as_i64().unwrap_or_default());
        match frame["type"].as_str() {
            Some("idle") => {
                return match session {
                    Some(session) if !undoing => attach(cfg, &session, cursor, generation, tx),
                    _ => Ok(()),
                };
            }
            Some("result") if undoing => {
                let _ = tx.send(Msg::Frame(generation, frame));
                return Ok(());
            }
            _ => {
                if let Some(id) = frame["session_id"]
                    .as_str()
                    .filter(|_| frame["type"] == "accepted")
                {
                    session = Some(id.to_owned());
                }
                if forward(frame, generation, tx)? {
                    return Ok(());
                }
            }
        }
    }
    Err("the daemon closed the connection before the turn ended".into())
}

/// Follow a session that already has a turn running, or none.
fn attach(
    cfg: &WorkerConfig,
    session: &str,
    after: i64,
    generation: u64,
    tx: &UnboundedSender<Msg>,
) -> Result<()> {
    let Some(mut connection) = client::connect(&cfg.state_dir)? else {
        return Ok(());
    };
    connection.send(&json!({"op": "attach", "session_id": session, "after": after}))?;
    let mut busy = false;
    while let Some(frame) = connection.next_frame()? {
        match frame["type"].as_str() {
            Some("subscribed") => busy = frame["busy"] == true,
            Some("caught_up") if !busy => return Ok(()),
            Some("idle") => return Ok(()),
            _ => {}
        }
        if forward(frame, generation, tx)? {
            return Ok(());
        }
    }
    if busy {
        Err("the daemon closed the attachment before the turn ended".into())
    } else {
        Ok(())
    }
}

/// Pass a frame on. Returns whether the request is over. A question to the
/// user arrives as the `decision_opened` event it is; the state shows it and
/// the answer goes back with `decide` when the user gives it.
fn forward(frame: Value, generation: u64, tx: &UnboundedSender<Msg>) -> Result<bool> {
    match frame["type"].as_str() {
        Some("error") => Err(client::refusal(&frame)),
        Some("idle") => Ok(true),
        _ => {
            let _ = tx.send(Msg::Frame(generation, frame));
            Ok(false)
        }
    }
}

/// Follow the lifecycle of every session of the workspace for as long as the
/// terminal runs. A connection that ends is replaced from the last cursor.
fn watch(tx: UnboundedSender<Msg>, cfg: WorkerConfig) {
    let mut cursor = 0;
    loop {
        let _ = watched(&cfg, cursor, &tx, &mut cursor);
        thread::sleep(RETRY);
    }
}

/// Read one watch connection to its end. `cursor` moves with every event, so
/// the next connection resumes after the last one. Only the first connection
/// reads history; what a later one catches up on happened while the terminal
/// ran and is treated like anything else that happens now.
fn watched(
    cfg: &WorkerConfig,
    after: i64,
    tx: &UnboundedSender<Msg>,
    cursor: &mut i64,
) -> Result<()> {
    let mut connection = client::connect(&cfg.state_dir)?.ok_or("the daemon is not running")?;
    connection.send(&json!({
        "op": "watch",
        "workspace": cfg.workspace.display().to_string(),
        "after": after,
    }))?;
    let mut backlog = after == 0;
    while let Some(frame) = connection.next_frame()? {
        match frame["type"].as_str() {
            Some("watching") => {}
            Some("caught_up") => {
                backlog = false;
                let _ = tx.send(Msg::CaughtUp);
            }
            Some("event") => {
                let (Some(session), Some(event)) =
                    (frame["session_id"].as_str(), client::event(&frame))
                else {
                    continue;
                };
                *cursor = (*cursor).max(frame["cursor"].as_i64().unwrap_or_default());
                // Of the history only the questions matter: which sessions
                // still wait for an answer.
                if backlog && !event.kind.starts_with("decision_") {
                    continue;
                }
                // The title is needed for a session the terminal does not show.
                let title = (!backlog && event.kind == "decision_opened")
                    .then(|| {
                        history::brief(&cfg.state_dir, session)
                            .map(|brief| brief.title)
                            .ok()
                    })
                    .flatten();
                let _ = tx.send(Msg::Watched {
                    session: session.to_owned(),
                    title,
                    backlog,
                    event,
                });
            }
            Some("error") => return Err(client::refusal(&frame)),
            _ => {}
        }
    }
    Ok(())
}
