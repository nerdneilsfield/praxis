//! The state of the conversation. Keys, terminal events and daemon frames go
//! in; changed state and a list of effects for the driver come out. Nothing
//! here reads a file or a socket.

use super::{
    cell::{Cell, Exec, Running},
    commands::{self, Command, Query},
    editor::Editor,
    markdown,
    popup::{
        Confirm, ConfirmKind, Pager, PagerSource, Picker, PickerKind, PickerRow, Popup, Question,
    },
};
use crate::{ControlOp, TurnOp, auth::AuthCommand, client, history::Event};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent, MouseEventKind};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    time::{Duration, Instant},
};

#[derive(Clone)]
pub struct WorkerConfig {
    pub workspace: PathBuf,
    pub state_dir: PathBuf,
    pub config_path: PathBuf,
    pub config_explicit: bool,
    pub model: Option<String>,
    pub base_url: Option<String>,
    pub effort: Option<String>,
    pub context_window: usize,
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
    pub kind: InboxKind,
    pub text: String,
    pub origin: Option<String>,
    /// The turn a steer or redirect was sent to.
    pub turn: Option<String>,
    /// A steer that entered its turn. It leaves when that turn ends.
    pub delivered: bool,
    /// A queued message the daemon will not start by itself any more.
    pub paused: bool,
}

/// What a quick request to the daemon was for.
pub enum Reply {
    Queued { text: String, replaces: Option<i64> },
    Steered,
    Redirected,
    Dismissed { seq: i64, text: String },
}

impl Reply {
    pub fn expect(&self) -> &'static str {
        match self {
            Self::Queued { .. } => "queued",
            Self::Steered => "steered",
            Self::Redirected => "redirected",
            Self::Dismissed { .. } => "dismissed",
        }
    }
}

/// Work for the driver.
pub enum Effect {
    Connect,
    Turn {
        op: TurnOp,
        session: Option<String>,
        model: Option<String>,
    },
    Undo(String),
    Send(Value, Reply),
    Control {
        op: ControlOp,
        session: Option<String>,
    },
    Cancel {
        session: String,
        turn: String,
    },
    Answer {
        decision: String,
        accepted: bool,
    },
    Attach {
        session: String,
        after: i64,
    },
    Query(Query),
    Sessions,
    Models,
    Providers,
    Login(AuthCommand),
    Copy(String),
    Fork(String),
    /// Show another session, or an empty new one.
    Open(Option<String>),
    Diff,
    Quit,
}

#[derive(Default)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub cost: Option<f64>,
}

#[derive(Default)]
struct Stream {
    text: String,
    /// Bytes of `text` already written to the scrollback.
    committed: usize,
}

pub struct App {
    pub cfg: WorkerConfig,
    pub session: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub title: Option<String>,
    pub link: Link,
    pub editor: Editor,
    pub popups: Vec<Popup>,
    /// The records of the conversation; the first `printed` are in the scrollback.
    pub cells: Vec<Cell>,
    pub printed: usize,
    stream: Stream,
    pub running: Option<Running>,
    /// Ctrl+O: the code of the running execution is shown.
    pub detail: bool,
    pub inbox: Vec<InboxItem>,
    /// The questions of the session that nobody has answered yet, oldest first.
    pub questions: Vec<Question>,
    /// The sessions of the workspace that wait for a decision, with their
    /// titles when known.
    waiting: Vec<(String, Option<String>)>,
    /// While `true` the events are history: a question they open is not put
    /// to the user until the whole history is read.
    replay: bool,
    pub ended_turns: HashSet<String>,
    pub busy: bool,
    pub turn_id: Option<String>,
    pub turn_started: Option<Instant>,
    pub usage: Usage,
    pub context_tokens: u64,
    pub end: Option<End>,
    /// A short message for the status line, until the next key.
    pub hint: Option<String>,
    pub menu_index: usize,
    menu_off: bool,
    quit_armed: Option<Instant>,
    pub quit: bool,
    pub frame: usize,
    /// The screen and the scrollback have to be written again.
    pub reflow: bool,
    seen: HashSet<i64>,
    pub last_seq: i64,
    calls: HashMap<String, (&'static str, String)>,
    last_answer: Option<String>,
    last_assistant_turn: Option<String>,
    failed_event_seen: bool,
    /// The result of the running operation is a report, not an answer.
    plain_result: bool,
    /// The running turn refines or distills: the model's output is a proposal
    /// and the turn ends with a report of its own.
    plain_turn: bool,
    initial: Option<String>,
    /// Effects of a submit that failed, such as asking the daemon again.
    side: Vec<Effect>,
}

impl App {
    pub fn new(
        cfg: WorkerConfig,
        session: Option<String>,
        model: Option<String>,
        effort: Option<String>,
        initial: Option<String>,
    ) -> Self {
        Self {
            cfg,
            session,
            model,
            effort,
            title: None,
            link: Link::Connecting,
            editor: Editor::new(),
            popups: Vec::new(),
            cells: Vec::new(),
            printed: 0,
            stream: Stream::default(),
            running: None,
            detail: false,
            inbox: Vec::new(),
            questions: Vec::new(),
            waiting: Vec::new(),
            replay: false,
            ended_turns: HashSet::new(),
            busy: false,
            turn_id: None,
            turn_started: None,
            usage: Usage::default(),
            context_tokens: 0,
            end: None,
            hint: None,
            menu_index: 0,
            menu_off: false,
            quit_armed: None,
            quit: false,
            frame: 0,
            reflow: false,
            seen: HashSet::new(),
            last_seq: 0,
            calls: HashMap::new(),
            last_answer: None,
            last_assistant_turn: None,
            failed_event_seen: false,
            plain_result: false,
            plain_turn: false,
            initial,
            side: Vec::new(),
        }
    }

    // ---- the conversation -------------------------------------------------

    fn push(&mut self, cell: Cell) {
        self.cells.push(cell);
    }

    pub fn notice(&mut self, text: impl Into<String>) {
        self.push(Cell::Notice(text.into()));
    }

    pub fn error(&mut self, text: impl Into<String>) {
        self.push(Cell::Error(text.into()));
    }

    /// Show a session, or an empty one, from what the driver read for it.
    pub fn open(
        &mut self,
        session: Option<String>,
        selection: (Option<String>, Option<String>),
        events: Vec<Event>,
    ) -> Vec<Effect> {
        let draft = self.editor.text();
        let (cfg, initial) = (self.cfg.clone(), None);
        let link = std::mem::replace(&mut self.link, Link::Connecting);
        // What is known of the other sessions does not depend on the shown one.
        let waiting = std::mem::take(&mut self.waiting);
        let (model, effort) = match &session {
            Some(_) => selection,
            None => (self.cfg.model.clone().or(self.model.take()), None),
        };
        let sent = std::mem::replace(&mut self.editor, Editor::new());
        *self = Self::new(cfg, session.clone(), model, effort, initial);
        self.editor = sent;
        self.editor.set(&draft);
        self.link = link;
        self.waiting = waiting;
        self.reflow = true;
        self.replay = true;
        for event in events {
            self.apply(event);
        }
        self.replay = false;
        // A question that is still open is put to the user again.
        if let Some(question) = self.questions.last().cloned() {
            self.ask(question);
        }
        match session {
            Some(session) => vec![Effect::Attach {
                session,
                after: self.last_seq,
            }],
            None => Vec::new(),
        }
    }

    pub fn streaming(&self) -> bool {
        self.stream.committed < self.stream.text.len()
    }

    /// Text of the answer that is still being written.
    pub fn tail(&self) -> &str {
        &self.stream.text[self.stream.committed..]
    }

    fn delta(&mut self, delta: &str) {
        self.stream.text.push_str(delta);
        let rest = &self.stream.text[self.stream.committed..];
        let closed = markdown::closed_prefix(rest);
        if closed > 0 {
            let chunk = rest[..closed].to_owned();
            self.stream.committed += closed;
            self.push(Cell::Assistant(chunk));
        }
    }

    fn flush_stream(&mut self) {
        let stream = std::mem::take(&mut self.stream);
        let rest = &stream.text[stream.committed..];
        if !rest.trim().is_empty() {
            self.push(Cell::Assistant(rest.to_owned()));
        }
    }

    /// An assistant message that is complete. What the deltas already wrote
    /// is not written again.
    fn assistant_message(&mut self, text: &str) {
        let stream = std::mem::take(&mut self.stream);
        let from = if text.starts_with(&stream.text[..stream.committed]) {
            stream.committed
        } else {
            0
        };
        if !text[from..].trim().is_empty() {
            self.push(Cell::Assistant(text[from..].to_owned()));
        }
        self.last_answer = Some(text.to_owned());
    }

    /// Apply one event of the shown session. Returns whether it was new.
    pub fn apply(&mut self, event: Event) -> bool {
        if !self.seen.insert(event.seq) {
            return false;
        }
        self.last_seq = self.last_seq.max(event.seq);
        self.track_inbox(&event);
        let payload = &event.payload;
        match event.kind.as_str() {
            "user_message" => {
                let text = payload["content"].as_str().unwrap_or_default();
                if text.is_empty() || is_refine_request(text) {
                    return true;
                }
                if self.title.is_none() {
                    self.title = text
                        .lines()
                        .next()
                        .map(|line| line.chars().take(40).collect());
                }
                self.editor.remember(text);
                self.push(Cell::User {
                    text: text.to_owned(),
                    seq: Some(event.seq),
                    origin: origin(payload),
                });
            }
            "model_output" => {
                let mut texts = Vec::new();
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
                    self.flush_stream();
                } else {
                    self.assistant_message(&texts.join("\n\n"));
                    self.last_assistant_turn = Some(event.turn.clone());
                }
            }
            "execution_started" => {
                let id = payload["call_id"].as_str().unwrap_or_default();
                let (language, code) = self
                    .calls
                    .get(id)
                    .cloned()
                    .unwrap_or(("shell", String::new()));
                self.running = Some(Running {
                    language,
                    code,
                    started: Instant::now(),
                });
            }
            "execution_finished" => {
                let id = payload["call_id"].as_str().unwrap_or_default();
                let (language, code) = self.calls.remove(id).unwrap_or(("shell", String::new()));
                self.running = None;
                self.push(Cell::Exec(Exec::finished(language, code, payload)));
            }
            "model_usage" => {
                let input = payload["input_tokens"].as_u64().unwrap_or_default();
                self.usage.input += input;
                self.usage.output += payload["output_tokens"].as_u64().unwrap_or_default();
                if let Some(cost) = payload["cost_usd"].as_f64() {
                    *self.usage.cost.get_or_insert(0.0) += cost;
                }
                self.context_tokens = input;
            }
            "turn_started" => self.plain_turn = payload["kind"] != "message",
            "turn_finished" => {
                self.flush_stream();
                let text = payload["text"].as_str().unwrap_or_default();
                // What the model said in this turn is on screen already,
                // unless the turn ends with a report of its own.
                let shown = !self.plain_turn
                    && self.last_assistant_turn.as_deref() == Some(event.turn.as_str());
                if !text.is_empty() && !shown {
                    if self.plain_turn {
                        // The `result` frame of the terminal that ran the turn
                        // repeats the report, and a terminal that follows the
                        // turn gets it from here.
                        self.notice(text);
                        self.plain_result = false;
                    } else {
                        self.push(Cell::Assistant(text.to_owned()));
                        self.last_answer = Some(text.to_owned());
                    }
                }
                self.plain_turn = false;
                self.end = None;
            }
            "turn_cancelled" => {
                self.flush_stream();
                self.running = None;
                self.plain_turn = false;
                self.notice("回合已取消");
                self.end = Some(End::Cancelled);
            }
            "turn_failed" => {
                self.flush_stream();
                self.running = None;
                self.plain_turn = false;
                let reason = payload["reason"].as_str().unwrap_or("turn failed");
                let text = if reason == "output_limit" {
                    "模型输出达到上限".to_owned()
                } else {
                    reason.to_owned()
                };
                self.error(text);
                self.failed_event_seen = true;
                self.end = Some(End::Failed);
            }
            "context_compact" => self.notice("上下文已压缩"),
            "workspace_snapshot_unavailable" => {
                let error = payload["error"].as_str().unwrap_or_default();
                self.notice(format!("工作区快照不可用 · {error}"));
            }
            "decision_opened" => {
                let question = Question::opened(payload);
                self.questions.push(question.clone());
                if !self.replay {
                    self.ask(question);
                }
            }
            "decision_resolved" => self.resolved(payload),
            _ => {}
        }
        true
    }

    /// Put a question to the user.
    pub fn ask(&mut self, question: Question) {
        self.popups.push(Popup::Confirm(Confirm {
            question,
            scroll: 0,
        }));
    }

    /// The question has an answer, from this terminal or from another.
    fn resolved(&mut self, payload: &Value) {
        let id = payload["decision_id"].as_str().unwrap_or_default();
        self.questions.retain(|question| question.id != id);
        let before = self.popups.len();
        self.popups
            .retain(|popup| !matches!(popup, Popup::Confirm(confirm) if confirm.question.id == id));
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
    }

    /// The daemon no longer knows the question, so nothing will resolve it.
    pub fn moot(&mut self, decision: &str) {
        self.questions.retain(|question| question.id != decision);
        if let Some(session) = &self.session {
            self.waiting.retain(|(id, _)| id != session);
        }
    }

    // ---- the other sessions of the workspace ------------------------------

    /// A lifecycle event of the workspace as it happens. What happens to the
    /// shown session is applied like a frame; another session is only
    /// remembered while it waits for a decision.
    pub fn watch(&mut self, session: &str, title: Option<String>, event: Event) -> Vec<Effect> {
        self.heard(session, title, &event);
        if self.session.as_deref() != Some(session) {
            return Vec::new();
        }
        let started = event.kind == "turn_started";
        let turn = event.turn.clone();
        let fresh = self.apply(event);
        // A turn that started elsewhere is followed from here.
        if fresh && started && !self.busy {
            self.begin(Some(turn));
            return vec![Effect::Attach {
                session: session.to_owned(),
                after: self.last_seq,
            }];
        }
        Vec::new()
    }

    /// The lifecycle of the workspace from before the subscription caught up.
    /// It is only remembered: the shown session has its own history.
    pub fn backlog(&mut self, session: &str, event: Event) {
        self.heard(session, None, &event);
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
            .filter(|(id, _)| Some(id.as_str()) != self.session.as_deref())
            .map(|(id, title)| {
                let title = title
                    .as_deref()
                    .filter(|title| !title.is_empty())
                    .unwrap_or(id);
                (id.as_str(), title.chars().take(24).collect())
            })
            .next()
    }

    /// The session picker is open and its rows were read again. The filter
    /// and the selected session stay.
    pub fn sessions_changed(&mut self, rows: Vec<PickerRow>) {
        let Some(Popup::Picker(picker)) = self.popups.last_mut() else {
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

    /// A confirmation shows the time the daemon has left.
    pub fn counting_down(&self) -> bool {
        matches!(self.popups.last(), Some(Popup::Confirm(confirm)) if confirm.question.deadline.is_some())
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
                self.inbox.push(InboxItem {
                    seq: event.seq,
                    kind,
                    text: payload["text"].as_str().unwrap_or_default().to_owned(),
                    origin: origin(payload),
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

    pub fn inbox_state(&self, item: &InboxItem) -> &'static str {
        match item.kind {
            InboxKind::Queue if item.paused => "已暂停",
            InboxKind::Queue => "排队",
            InboxKind::Redirect => "改向待交付",
            InboxKind::Steer if item.delivered => "补充 已进入",
            InboxKind::Steer
                if item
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
        self.inbox.iter().filter(|item| !item.delivered).count()
    }

    // ---- daemon -----------------------------------------------------------

    pub fn ready(&mut self, result: Result<(), String>) -> Vec<Effect> {
        match result {
            Ok(()) => {
                self.link = Link::Ready;
                self.hint = None;
                match self.initial.take() {
                    Some(message) => {
                        self.editor.insert(&message);
                        self.submit()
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

    pub fn frame(&mut self, frame: &Value) {
        match frame["type"].as_str() {
            Some("accepted") => {
                if let Some(id) = frame["session_id"].as_str().filter(|id| !id.is_empty()) {
                    self.session = Some(id.to_owned());
                }
                self.begin(frame["turn_id"].as_str().map(str::to_owned));
                self.select(frame);
            }
            Some("subscribed") => {
                if frame["busy"] == true {
                    self.begin(frame["turn_id"].as_str().map(str::to_owned));
                }
                self.select(frame);
            }
            Some("event") => {
                if let Some(event) = client::event(frame) {
                    self.apply(event);
                }
            }
            Some("response.output_text.delta") => {
                if let Some(delta) = frame["delta"].as_str() {
                    self.delta(delta);
                }
            }
            Some("result") => {
                let text = frame["text"].as_str().unwrap_or_default();
                if self.plain_result && !text.is_empty() {
                    self.notice(text);
                }
                self.plain_result = false;
            }
            Some("failed") => {
                let message = frame["message"].as_str().unwrap_or("turn failed");
                if message != "turn cancelled" && !self.failed_event_seen {
                    self.error(message);
                    self.end = Some(End::Failed);
                }
            }
            _ => {}
        }
    }

    fn begin(&mut self, turn: Option<String>) {
        if !self.busy {
            self.turn_started = Some(Instant::now());
            self.usage = Usage::default();
        }
        self.busy = true;
        self.end = None;
        self.failed_event_seen = false;
        self.turn_id = turn.or(self.turn_id.take());
    }

    fn select(&mut self, frame: &Value) {
        if let Some(model) = frame["model"].as_str() {
            self.model = Some(model.to_owned());
        }
        if let Some(effort) = frame["effort"].as_str() {
            self.effort = Some(effort.to_owned());
        }
    }

    /// The worker that followed the daemon is done. A question the session
    /// still waits for stays on screen: it ends with its `decision_resolved`.
    pub fn ended(&mut self, error: Option<String>) {
        self.flush_stream();
        self.running = None;
        self.busy = false;
        self.turn_id = None;
        self.turn_started = None;
        self.plain_result = false;
        self.hint = None;
        if let Some(error) = error {
            self.error(error);
            self.end = Some(End::Failed);
        }
    }

    pub fn reply(&mut self, reply: Reply, result: Result<Value, String>) -> Vec<Effect> {
        let frame = match result {
            Ok(frame) => frame,
            Err(error) => {
                match reply {
                    Reply::Queued { text, .. } => self.editor.prepend(&text),
                    Reply::Dismissed { seq, .. } if error.contains("already delivered") => {
                        self.hint = Some(format!("#{seq} 已交付 · 模型已收到"));
                        return Vec::new();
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
                if frame["turn_id"].is_string() {
                    // The session was idle: the daemon started the turn at once.
                    self.busy = true;
                    if let Some(session) = self.session.clone() {
                        return vec![Effect::Attach {
                            session,
                            after: self.last_seq,
                        }];
                    }
                }
                self.hint = Some(format!("已排队 · #{seq}"));
            }
            Reply::Steered => {
                self.hint = Some(if frame["retained"] == true {
                    format!("补充 #{seq} 已保留 · 该回合已不再接收")
                } else {
                    format!("补充 #{seq} 已发送")
                });
            }
            Reply::Redirected => self.hint = Some(format!("正在改向 · #{seq}")),
            Reply::Dismissed { seq, text } => {
                self.inbox.retain(|item| item.seq != seq);
                self.editor.prepend(&text);
                self.hint = Some(format!("#{seq} 已取回草稿"));
            }
        }
        Vec::new()
    }

    // ---- input ------------------------------------------------------------

    pub fn paste(&mut self, text: &str) {
        if self.popups.is_empty() {
            self.editor.paste(text);
        }
    }

    pub fn mouse(&mut self, mouse: MouseEvent) {
        let rows = match mouse.kind {
            MouseEventKind::ScrollUp => -3,
            MouseEventKind::ScrollDown => 3,
            _ => return,
        };
        match self.popups.last_mut() {
            Some(Popup::Pager(pager)) if rows < 0 => pager.up(3),
            Some(Popup::Pager(pager)) => pager.down(3),
            Some(Popup::Picker(picker)) => picker.step(rows > 0),
            Some(Popup::Confirm(confirm)) => {
                confirm.scroll = confirm.scroll.saturating_add_signed(rows);
            }
            None => {}
        }
    }

    fn menu(&self) -> Vec<(&'static str, &'static str)> {
        match self.editor.single_line() {
            Some(input) if input.starts_with('/') && !self.menu_off => commands::matches(input),
            _ => Vec::new(),
        }
    }

    pub fn menu_items(&self) -> (Vec<(&'static str, &'static str)>, usize) {
        let items = self.menu();
        let index = self.menu_index.min(items.len().saturating_sub(1));
        (items, index)
    }

    pub fn key(&mut self, key: KeyEvent) -> Vec<Effect> {
        if key.kind == KeyEventKind::Release {
            return Vec::new();
        }
        self.hint = None;
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && matches!(key.code, KeyCode::Char('q' | 'd')) {
            return vec![Effect::Quit];
        }
        if !self.popups.is_empty() {
            return self.popup_key(key);
        }
        if let Some(effects) = self.menu_key(key) {
            return effects;
        }
        match key.code {
            KeyCode::Char('c') if ctrl => return self.ctrl_c(),
            KeyCode::Char('o') if ctrl => self.detail = !self.detail,
            KeyCode::Char('t') if ctrl => {
                self.popups.push(Popup::Pager(Pager::new(
                    "完整记录",
                    PagerSource::Transcript,
                )));
            }
            KeyCode::Char('p') if ctrl => return vec![Effect::Sessions],
            KeyCode::Char('z') if ctrl => return self.take_back(),
            KeyCode::Esc => return self.escape(),
            KeyCode::Enter if key.modifiers.is_empty() => return self.submit(),
            KeyCode::Tab => self.complete_path(),
            _ => {
                if self.editor.key(key) {
                    self.menu_off = false;
                }
            }
        }
        Vec::new()
    }

    /// Esc leaves one layer: the active execution's detail, the expanded
    /// editor, and then the turn.
    fn escape(&mut self) -> Vec<Effect> {
        if self.detail {
            self.detail = false;
        } else if self.editor.shrink() {
        } else if self.busy {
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

    fn menu_key(&mut self, key: KeyEvent) -> Option<Vec<Effect>> {
        let (items, index) = self.menu_items();
        if items.is_empty() || !key.modifiers.is_empty() {
            return None;
        }
        match key.code {
            KeyCode::Up => {
                self.menu_index = index.checked_sub(1).unwrap_or(items.len() - 1);
            }
            KeyCode::Down => self.menu_index = (index + 1) % items.len(),
            KeyCode::Esc => self.menu_off = true,
            KeyCode::Tab | KeyCode::Enter => {
                let name = items[index].0;
                self.menu_index = 0;
                if commands::takes_argument(name) {
                    self.editor.set(&format!("{name} "));
                } else {
                    self.editor.set(name);
                    if key.code == KeyCode::Enter {
                        return Some(self.submit());
                    }
                }
            }
            _ => {
                self.menu_index = 0;
                return None;
            }
        }
        Some(Vec::new())
    }

    /// Tab on a path: complete it as far as the entries of its directory agree.
    fn complete_path(&mut self) {
        let (row, column) = self.editor.cursor();
        let Some(line) = self.editor.lines().get(row) else {
            return;
        };
        let before: String = line.chars().take(column).collect();
        let word = before
            .rsplit(char::is_whitespace)
            .next()
            .unwrap_or_default();
        if word.is_empty() {
            return;
        }
        let (dir, prefix) = word
            .rsplit_once('/')
            .map_or(("", word), |(dir, rest)| (dir, rest));
        let base = if word.starts_with('/') && dir.is_empty() {
            PathBuf::from("/")
        } else {
            self.cfg
                .workspace
                .join(if dir.is_empty() { "." } else { dir })
        };
        let Ok(entries) = std::fs::read_dir(&base) else {
            return;
        };
        let mut names: Vec<String> = entries
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                let dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
                name.starts_with(prefix)
                    .then(|| if dir { format!("{name}/") } else { name })
            })
            .collect();
        names.sort();
        let Some(first) = names.first() else {
            return;
        };
        let mut common = first.clone();
        for name in &names {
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

    fn take_back(&mut self) -> Vec<Effect> {
        let Some(item) = self
            .inbox
            .iter()
            .rev()
            .find(|item| item.kind == InboxKind::Queue)
            .cloned()
        else {
            self.hint = Some("没有可取回的排队消息".into());
            return Vec::new();
        };
        let Some(session) = self.session.clone() else {
            return Vec::new();
        };
        let request = json!({
            "op": "dismiss",
            "session_id": session,
            "seq": item.seq,
            "workspace": self.cfg.workspace.display().to_string(),
        });
        vec![Effect::Send(
            request,
            Reply::Dismissed {
                seq: item.seq,
                text: item.text,
            },
        )]
    }

    // ---- popups -----------------------------------------------------------

    fn popup_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let Some(popup) = self.popups.last_mut() else {
            return Vec::new();
        };
        match popup {
            Popup::Confirm(confirm) => {
                let write = confirm.question.kind == ConfirmKind::Write;
                let answer = match key.code {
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
                self.popups.pop();
                self.hint = Some(match (accepted, write) {
                    (true, true) => format!("已接受 {path}"),
                    (false, true) => format!("已拒绝 {path}"),
                    (true, false) => "已接受撤销".into(),
                    (false, false) => "已拒绝撤销".into(),
                });
                let mut effects = vec![Effect::Answer { decision, accepted }];
                if ctrl && write {
                    effects.extend(self.cancel());
                }
                effects
            }
            Popup::Pager(pager) => {
                if pager.key(key, 20) {
                    self.popups.pop();
                }
                Vec::new()
            }
            Popup::Picker(picker) => match key.code {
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
                KeyCode::Enter => {
                    let Some(id) = picker.current().map(|row| row.id.clone()) else {
                        return Vec::new();
                    };
                    let kind = picker.kind;
                    self.popups.pop();
                    self.pick(kind, id)
                }
                _ => {
                    picker.filter_key(key);
                    Vec::new()
                }
            },
        }
    }

    fn pick(&mut self, kind: PickerKind, id: String) -> Vec<Effect> {
        match kind {
            PickerKind::Sessions => vec![Effect::Open(Some(id))],
            PickerKind::Models => vec![Effect::Control {
                op: ControlOp::SetModel(id),
                session: self.session.clone(),
            }],
            PickerKind::Auth => vec![Effect::Login(AuthCommand::Login(id))],
        }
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
        }));
    }

    pub fn show_diff(&mut self, lines: Vec<ratatui::text::Line<'static>>) {
        self.popups
            .push(Popup::Pager(Pager::new("差异", PagerSource::Lines(lines))));
    }

    // ---- submitting -------------------------------------------------------

    pub fn submit(&mut self) -> Vec<Effect> {
        let text = self.editor.text();
        if text.trim().is_empty() {
            return Vec::new();
        }
        let mut effects = match self.run(&text) {
            Ok(effects) => {
                self.editor.take();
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

    fn run(&mut self, text: &str) -> Result<Vec<Effect>, String> {
        let command = commands::parse(text).map_err(|error| error.to_string())?;
        if self.busy && !command.runs_during_turn() {
            return Err("等待当前回合结束".into());
        }
        let needs_daemon = matches!(
            command,
            Command::Message(_)
                | Command::Turn(_)
                | Command::Control(_)
                | Command::Steer(_)
                | Command::Redirect(_)
                | Command::Requeue(_)
                | Command::Revert
        );
        if needs_daemon && !matches!(self.link, Link::Ready) {
            if matches!(self.link, Link::Offline(_)) {
                self.link = Link::Connecting;
                self.side.push(Effect::Connect);
            }
            return Err("连接中 · 草稿已保留".into());
        }
        Ok(match command {
            Command::Message(message) => {
                if self.model.is_none() {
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
            Command::Steer(text) => self.direct("steer", text, Reply::Steered)?,
            Command::Redirect(text) => self.direct("redirect", text, Reply::Redirected)?,
            Command::Requeue(seq) => {
                let item = self
                    .inbox
                    .iter()
                    .find(|item| item.seq == seq && !item.delivered)
                    .ok_or_else(|| format!("没有待交付消息 #{seq}"))?;
                let text = item.text.clone();
                self.queue(text, Some(seq))?
            }
            Command::Query(query) => vec![Effect::Query(query)],
            Command::Auth(command) => vec![Effect::Login(command)],
            Command::Login => vec![Effect::Providers],
            Command::Models => vec![Effect::Models],
            Command::Effort => {
                self.notice(format!(
                    "effort {}",
                    self.effort.as_deref().unwrap_or("default")
                ));
                Vec::new()
            }
            Command::Help => {
                let width = commands::COMMANDS
                    .iter()
                    .map(|(name, _)| name.len())
                    .max()
                    .unwrap_or(0);
                let help = commands::COMMANDS
                    .iter()
                    .map(|(name, text)| format!("{name:<width$}  {text}"))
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
            Command::Sessions => vec![Effect::Sessions],
            Command::Fork => vec![Effect::Fork(self.session.clone().ok_or("没有活动会话")?)],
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
            Command::Diff => vec![Effect::Diff],
            Command::Revert => {
                self.plain_result = true;
                self.busy = true;
                self.turn_started = Some(Instant::now());
                vec![Effect::Undo(self.session.clone().ok_or("没有活动会话")?)]
            }
        })
    }

    /// The draft stays; the user chooses an account first.
    fn need_login(&mut self) -> Result<Vec<Effect>, String> {
        self.side.push(Effect::Providers);
        Err("尚未选择模型 · 请先登录".into())
    }

    fn start(&mut self, op: TurnOp) -> Vec<Effect> {
        self.busy = true;
        self.turn_started = Some(Instant::now());
        self.turn_id = None;
        self.end = None;
        self.usage = Usage::default();
        let model = self.session.is_none().then(|| self.model.clone()).flatten();
        vec![Effect::Turn {
            op,
            session: self.session.clone(),
            model,
        }]
    }

    fn message(&mut self, text: String) -> Result<Vec<Effect>, String> {
        if self.busy {
            self.queue(text, None)
        } else {
            Ok(self.start(TurnOp::Message(text)))
        }
    }

    fn queue(&mut self, text: String, replaces: Option<i64>) -> Result<Vec<Effect>, String> {
        let session = self.session.clone().ok_or("等待会话编号")?;
        let mut request = json!({
            "op": "queue",
            "session_id": session,
            "text": text,
            "workspace": self.cfg.workspace.display().to_string(),
            "model": self.cfg.model,
            "base_url": self.cfg.base_url,
        });
        if self.cfg.config_explicit {
            request["config"] = json!(self.cfg.config_path.display().to_string());
        }
        if let Some(replaces) = replaces {
            request["replaces"] = json!(replaces);
        }
        Ok(vec![Effect::Send(
            request,
            Reply::Queued { text, replaces },
        )])
    }

    /// `/steer` adds to the active turn, `/redirect` replaces it.
    fn direct(&mut self, op: &str, text: String, reply: Reply) -> Result<Vec<Effect>, String> {
        let (session, turn) = self
            .session
            .clone()
            .zip(self.turn_id.clone())
            .filter(|_| self.busy)
            .ok_or("没有活动回合 · 直接发送消息")?;
        let request = json!({"op": op, "session_id": session, "text": text, "turn_id": turn});
        Ok(vec![Effect::Send(request, reply)])
    }

    pub fn tick(&mut self) {
        self.frame = self.frame.wrapping_add(1);
    }
}

/// The channel a message came from, when it did not come from a terminal.
fn origin(payload: &Value) -> Option<String> {
    payload["origin"]["channel"].as_str().map(str::to_owned)
}

fn is_refine_request(text: &str) -> bool {
    text.starts_with("Refine the project memory of this session.")
        || text.starts_with("Refine the global memory of this session.")
}
