//! What the terminal holds besides one conversation: the tabs, what is known
//! of the other sessions of the workspace, the connection to the daemon and
//! the board. The shown tab answers for the app wherever the app does not
//! define the name itself, so the drawing code reads `app.cells` and the like.

use super::{
    board::{Board, Tell},
    commands,
    popup::{ConfirmKind, Pager, PagerSource, PickerKind, PickerRow, Popup},
    state::{Effect, InboxAction, Link, Reply, Tab, Unseen, WorkerConfig},
};
use crate::history::{BoardSession, Event};
use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::{Position, Rect};
use serde_json::Value;
use std::{
    collections::HashMap,
    ops::{Deref, DerefMut},
    time::Instant,
};

/// The model and the effort a session was given.
pub type Selection = (Option<String>, Option<String>);

/// Work for the driver, and the tab it comes from.
pub type Effects = Vec<(u64, Effect)>;

/// Where the full-screen layout drew what the mouse can reach, as of the
/// last frame.
#[derive(Default)]
pub struct Layout {
    pub tabs: Vec<(Rect, usize)>,
    pub help: Rect,
    /// The row of each option of the question on screen.
    pub options: Vec<(u16, usize)>,
    pub timeline: Rect,
    /// The symbols of the timeline's cells, row by row. The cell behind a
    /// wide character is empty.
    pub cells: Vec<Vec<String>>,
}

/// Rows of the timeline that PageUp and PageDown move.
const PAGE: usize = 20;

/// A session with a turn running, as far as the watch and `status` say.
pub struct Live {
    pub turn: Option<String>,
    pub since: Instant,
}

pub struct App {
    pub cfg: WorkerConfig,
    pub link: Link,
    tabs: Vec<Tab>,
    active: usize,
    /// Sessions the board shows that have no tab. They live while it is open.
    peeks: Vec<Tab>,
    next_id: u64,
    /// The sessions of the workspace that wait for a decision, with their
    /// titles when known.
    waiting: Vec<(String, Option<String>)>,
    live: HashMap<String, Live>,
    pub board: Option<Board>,
    pub frame: usize,
    /// The screen and the scrollback have to be written again.
    pub reflow: bool,
    pub quit: bool,
    /// The list of tabs changed and has to be saved.
    pub tabs_changed: bool,
    /// The git branch of the workspace, read again when a turn ends.
    pub branch: Option<String>,
    pub layout: Layout,
    /// The cells a left-button drag over the timeline went from and to.
    pub drag: Option<(Position, Position)>,
    /// Nicknames learned from create, list, show and `/name`.
    names: HashMap<String, String>,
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
        first.sandbox_default = cfg.sandbox;
        Self {
            cfg,
            link: Link::Connecting,
            tabs: vec![first],
            active: 0,
            peeks: Vec::new(),
            next_id: 1,
            waiting: Vec::new(),
            live: HashMap::new(),
            board: None,
            frame: 0,
            reflow: false,
            quit: false,
            tabs_changed: false,
            branch: None,
            layout: Layout::default(),
            drag: None,
            names: HashMap::new(),
        }
    }

    // ---- tabs -------------------------------------------------------------

    pub fn tabs(&self) -> &[Tab] {
        &self.tabs
    }

    pub fn active(&self) -> usize {
        self.active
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
                self.cfg
                    .model
                    .clone()
                    .or(self.tabs[self.active].model.clone()),
                None,
            ),
        };
        let mut tab = Tab::new(id, session, model, effort, initial);
        tab.sandbox_default = self.cfg.sandbox;
        if let Some(id) = tab.session.clone() {
            tab.name = self.names.get(&id).cloned();
        }
        tab
    }

    /// An empty tab, shown. The first message goes out when the daemon is there.
    pub fn new_tab(&mut self, initial: Option<String>) -> u64 {
        let tab = self.make(None, Default::default(), initial);
        self.add(tab)
    }

    /// A tab for a session, filled from its history, shown.
    pub fn open_tab(
        &mut self,
        session: String,
        selection: Selection,
        events: Vec<Event>,
    ) -> Effects {
        let mut tab = self.make(Some(session), selection, None);
        let effects = tab.load(events);
        let id = self.add(tab);
        tag(id, effects)
    }

    /// An empty tab nobody has typed in is replaced instead of kept next to
    /// the one that is opened.
    fn add(&mut self, tab: Tab) -> u64 {
        let id = tab.id;
        self.board = None;
        self.peeks.clear();
        let blank = &self.tabs[self.active];
        if self.tabs.len() == 1
            && blank.session.is_none()
            && blank.cells.is_empty()
            && blank.editor.is_blank()
            && blank.initial.is_none()
            && tab.session.is_some()
        {
            self.tabs[0] = tab;
            self.active = 0;
        } else {
            self.tabs.push(tab);
            self.active = self.tabs.len() - 1;
        }
        self.shown();
        id
    }

    /// The shown tab changed: the screen and the scrollback get its records.
    fn shown(&mut self) {
        let tab = &mut self.tabs[self.active];
        tab.unseen = None;
        tab.printed = 0;
        self.reflow = true;
        self.tabs_changed = true;
    }

    pub fn switch(&mut self, index: usize) {
        self.board = None;
        self.peeks.clear();
        if index < self.tabs.len() && index != self.active {
            self.active = index;
            self.shown();
        }
    }

    fn step(&mut self, forward: bool) {
        let count = self.tabs.len();
        self.switch(if forward {
            (self.active + 1) % count
        } else {
            (self.active + count - 1) % count
        });
    }

    /// The shown tab goes away; its session carries on in the daemon.
    pub fn close(&mut self) {
        self.tabs.remove(self.active);
        if self.tabs.is_empty() {
            let tab = self.make(None, Default::default(), None);
            self.tabs.push(tab);
        }
        self.active = self.active.min(self.tabs.len() - 1);
        self.shown();
    }

    /// A tab to look at a session of the board with.
    pub fn peek(&mut self, session: String, selection: Selection, events: Vec<Event>) -> Effects {
        let mut tab = self.make(Some(session), selection, None);
        let effects = tab.load(events);
        let id = tab.id;
        self.peeks.push(tab);
        tag(id, effects)
    }

    // ---- keys -------------------------------------------------------------

    pub fn key(&mut self, key: KeyEvent) -> Effects {
        if key.kind == KeyEventKind::Release {
            return Vec::new();
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let id = self.tabs[self.active].id;
        if ctrl && matches!(key.code, KeyCode::Char('q' | 'd')) {
            return vec![(id, Effect::Quit)];
        }
        if self.board.is_some() {
            return self.board_key(key);
        }
        if key.code == KeyCode::F(1) {
            self.help();
            return Vec::new();
        }
        if self.cfg.fullscreen && self.popups.is_empty() {
            match key.code {
                KeyCode::PageUp => return self.scroll(|timeline| timeline.up(PAGE)),
                KeyCode::PageDown => return self.scroll(|timeline| timeline.down(PAGE)),
                _ => {}
            }
        }
        // Alt+Enter is a newline in the input, the same as Shift+Enter.
        if key.modifiers.contains(KeyModifiers::ALT) && key.code != KeyCode::Enter {
            match key.code {
                KeyCode::Char(digit @ '1'..='9') => self.switch(digit as usize - '1' as usize),
                KeyCode::Left => self.step(false),
                KeyCode::Right => self.step(true),
                KeyCode::Char('w' | 'W') => self.close(),
                _ => {}
            }
            return Vec::new();
        }
        let effects = self.tabs[self.active].key(key, &mut self.link);
        self.absorb(id, effects)
    }

    fn help(&mut self) {
        let mut pager = Pager::new(
            "帮助",
            PagerSource::Lines(commands::help(self.cfg.fullscreen)),
        );
        pager.scroll = 0;
        self.popups.push(Popup::Pager(pager));
    }

    fn scroll(&mut self, by: impl FnOnce(&mut Pager)) -> Effects {
        by(&mut self.tabs[self.active].timeline);
        Vec::new()
    }

    /// The wheel scrolls the timeline or the popup. In the full-screen
    /// layout a click picks a tab or the help, and a drag over the timeline
    /// selects text, which is copied when the button is let go.
    pub fn mouse(&mut self, mouse: MouseEvent) -> Effects {
        if self.cfg.fullscreen
            && mouse.kind == MouseEventKind::Down(MouseButton::Left)
            && let Some(&(_, option)) = self.layout.options.iter().find(|(y, _)| *y == mouse.row)
        {
            let id = self.tabs[self.active].id;
            let effects = self.tabs[self.active].click(option);
            return self.absorb(id, effects);
        }
        if !self.cfg.fullscreen || !self.popups.is_empty() {
            self.tabs[self.active].mouse(mouse);
            return Vec::new();
        }
        let at = Position::new(mouse.column, mouse.row);
        let area = self.layout.timeline;
        match mouse.kind {
            MouseEventKind::ScrollUp => return self.scroll(|timeline| timeline.up(3)),
            MouseEventKind::ScrollDown => return self.scroll(|timeline| timeline.down(3)),
            MouseEventKind::Down(MouseButton::Left) => {
                self.drag = None;
                let tab = self.layout.tabs.iter().find(|(rect, _)| rect.contains(at));
                if let Some(&(_, index)) = tab {
                    self.switch(index);
                } else if self.layout.help.contains(at) {
                    self.help();
                } else if area.contains(at) {
                    self.drag = Some((at, at));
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
                    self.drag = None;
                } else {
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
            let Some(row) = self.layout.cells.get(usize::from(y - area.y)) else {
                break;
            };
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
        lines.join("\n")
    }

    /// What the tab asks for and the app can do by itself is done here.
    fn absorb(&mut self, id: u64, effects: Vec<Effect>) -> Effects {
        let mut out = Vec::new();
        for effect in effects {
            match effect {
                Effect::Open(None) => {
                    self.new_tab(None);
                }
                Effect::Open(Some(session)) => match self.tab_of(&session) {
                    Some(index) => self.switch(index),
                    None => out.push((id, Effect::Open(Some(session)))),
                },
                Effect::Close => self.close(),
                Effect::Board => out.extend(self.open_board()),
                effect => out.push((id, effect)),
            }
        }
        out
    }

    // ---- the board --------------------------------------------------------

    fn open_board(&mut self) -> Effects {
        self.board = Some(Board::new());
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

    fn board_key(&mut self, key: KeyEvent) -> Effects {
        let id = self.tabs[self.active].id;
        let Some(board) = &mut self.board else {
            return Vec::new();
        };
        board.hint = None;
        if let Some((tell, editor)) = &mut board.input {
            match key.code {
                KeyCode::Esc => board.input = None,
                KeyCode::Enter if key.modifiers.is_empty() => {
                    let (tell, text) = (*tell, editor.text());
                    let Some(session) = board.current().map(str::to_owned) else {
                        return Vec::new();
                    };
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
        if board.answering {
            let accepted = match key.code {
                KeyCode::Char('y' | 'Y') => Some(true),
                KeyCode::Char('n' | 'N') => Some(false),
                KeyCode::Esc => {
                    board.answering = false;
                    return Vec::new();
                }
                _ => return Vec::new(),
            };
            board.answering = false;
            let session = board.current().map(str::to_owned).unwrap_or_default();
            // The board can decline a question; answering it needs its tab.
            let decision = self
                .showing(&session)
                .and_then(|tab| tab.questions.last())
                .filter(|question| {
                    accepted == Some(false) || question.kind != ConfirmKind::Question
                })
                .map(|question| question.id.clone());
            return match (decision, accepted) {
                (Some(decision), Some(accepted)) => vec![(
                    id,
                    Effect::Answer {
                        session,
                        decision,
                        accepted,
                        answers: None,
                    },
                )],
                _ => Vec::new(),
            };
        }
        match key.code {
            KeyCode::Esc => {
                self.board = None;
                self.peeks.clear();
                self.reflow = true;
                self.tabs[self.active].printed = 0;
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
            KeyCode::Char('m') => board.input = Some((Tell::Message, super::editor::Editor::new())),
            KeyCode::Char('s') => board.input = Some((Tell::Steer, super::editor::Editor::new())),
            KeyCode::Char('x') => {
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
                    .is_some_and(|tab| !tab.questions.is_empty());
                if let Some(board) = &mut self.board {
                    if asked {
                        board.answering = true;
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
                replaces: None,
            },
            Tell::Steer => {
                let Some(turn) = self.live.get(&session).and_then(|live| live.turn.clone()) else {
                    if let Some(board) = &mut self.board {
                        board.hint = Some("没有活动回合".into());
                    }
                    return Vec::new();
                };
                InboxAction::Steer {
                    session,
                    text,
                    turn,
                    replaces: None,
                }
            }
        };
        vec![(id, Effect::Send(action, Reply::Told))]
    }

    // ---- daemon -----------------------------------------------------------

    pub fn ready(&mut self, result: Result<(), String>) -> Effects {
        match result {
            Ok(()) => {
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
        tab.state_loaded = true;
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
    pub fn ended(&mut self, id: u64, generation: u64, error: Option<String>) {
        let active = self.tabs[self.active].id;
        if let Some(tab) = self.find(id).filter(|tab| tab.generation == generation) {
            tab.ended(error);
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
        for tab in self.tabs.iter_mut().chain(self.peeks.iter_mut()) {
            if tab.session.as_deref() == Some(session) {
                tab.name = Some(name.clone());
            }
        }
    }

    pub fn tick(&mut self) {
        self.frame = self.frame.wrapping_add(1);
    }

    /// Something is worth redrawing every tick: a turn runs in the shown tab,
    /// or the board shows elapsed times.
    pub fn animated(&self) -> bool {
        self.tabs[self.active].busy || (self.board.is_some() && !self.live.is_empty())
    }

    // ---- the other sessions of the workspace ------------------------------

    /// A lifecycle event of the workspace as it happens. The tab or peek that
    /// shows the session applies it; for the others it is only remembered.
    pub fn watch(&mut self, session: &str, title: Option<String>, event: Event) -> Effects {
        self.heard(session, title, &event);
        self.note_board(session, &event);
        match event.kind.as_str() {
            "turn_started" => {
                self.live.insert(
                    session.to_owned(),
                    Live {
                        turn: Some(event.turn.clone()),
                        since: Instant::now(),
                    },
                );
            }
            "turn_finished" | "turn_failed" | "turn_cancelled" => {
                self.live.remove(session);
            }
            _ => {}
        }
        let active = self.tabs[self.active].id;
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
        if id == active {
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
                    self.waiting.retain(|(id, _)| id != session);
                }
            }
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
