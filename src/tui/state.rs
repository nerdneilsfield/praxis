//! The state of the conversation. Keys, terminal events and daemon frames go
//! in; changed state and a list of effects for the driver come out. Nothing
//! here reads a file or a socket.

use super::{
    cell::{self, Cell, Exec, Running},
    commands::{self, Command, Query},
    editor::Editor,
    markdown,
    popup::{
        Answered, Ask, Confirm, ConfirmKind, FormKind, JobsView, Pager, PagerSource, Picker,
        PickerKind, PickerRow, Popup, Question, TodoEdit,
    },
};
use crate::{
    ControlOp, TurnOp,
    auth::AuthCommand,
    config::{Approval, Permissions, SandboxMode},
    history::Event,
    images::ImageRef,
    mode::Mode,
    rpc::types::{ImageInput, QuestionAnswer},
    schedule::ScheduleKind,
    todo::{TodoInput, TodoItem},
};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent, MouseEventKind};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    time::{Duration, Instant},
};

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
    pub theme: crate::config::TuiTheme,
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
    pub kind: InboxKind,
    pub text: String,
    pub images: Vec<ImageRef>,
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
    Queued {
        text: String,
        images: Vec<ImageInput>,
        replaces: Option<i64>,
    },
    Steered,
    Redirected,
    /// A message the board sent to a session; the board shows the outcome.
    Told,
}

/// Typed inbox mutation sent over JSON-RPC.
pub enum InboxAction {
    Queue {
        session: String,
        text: String,
        images: Vec<ImageInput>,
        replaces: Option<i64>,
    },
    Steer {
        session: String,
        text: String,
        images: Vec<ImageInput>,
        turn: String,
        replaces: Option<i64>,
    },
    Redirect {
        session: String,
        text: String,
        images: Vec<ImageInput>,
        turn: String,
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
    Connect,
    Turn {
        op: TurnOp,
        session: Option<String>,
        model: Option<String>,
        /// The images of a message.
        images: Vec<ImageInput>,
    },
    /// Ctrl+V: attach the image on the clipboard, if there is one.
    PasteImage,
    /// `/image <path>`: attach an image file.
    AttachImage(String),
    /// Ctrl+Z: take a queued message, with its images, back into the draft.
    Dismiss {
        session: String,
        seq: i64,
        text: String,
        images: Vec<ImageRef>,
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
        /// The answers to a question.
        answers: Option<Vec<QuestionAnswer>>,
    },
    Attach {
        session: String,
        after: i64,
    },
    Query(Query),
    /// `/trust`: `None` shows the picker, `Some` sets the decision.
    Trust(Option<bool>),
    /// `/name`
    Name {
        session: String,
        name: String,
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
    },
    /// `d` in `/schedule` picker
    ScheduleRemove(String),
    Sessions,
    /// Open the model picker; `refresh` fetches every catalog first.
    Models {
        refresh: bool,
    },
    Providers,
    Login(AuthCommand),
    /// A login form was filled in.
    Form(FormKind, Vec<String>),
    Copy(String),
    /// Edit the draft in `$VISUAL` or `$EDITOR`.
    Edit(String),
    Fork(String, Option<String>),
    /// `/btw`
    Btw {
        session: String,
        question: String,
    },
    /// Show a session in a tab of its own, or an empty new session.
    Open(Option<String>),
    /// Close the shown tab.
    Close,
    /// Open the board.
    Board,
    /// Follow a session the board shows, without a tab.
    Peek(String),
    /// Read the board's rows again.
    Refresh,
    Diff,
    Quit,
}

#[derive(Default)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    /// Input tokens the provider reported as cache hits. `None` until one
    /// request reports any, so a provider without caching shows no hit line.
    pub cached: Option<u64>,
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

/// Everything that belongs to one open session: what the user is typing, the
/// records, the messages the daemon holds, the popups and the connection that
/// follows it. The terminal keeps a list of them.
pub struct Tab {
    /// Names the tab in messages from the driver; never reused.
    pub id: u64,
    /// The worker that follows the session now. Frames of earlier ones are dropped.
    pub generation: u64,
    pub unseen: Option<Unseen>,
    pub session: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// The stored context window, once a turn ended; else the configured one.
    pub context_window: Option<usize>,
    pub title: Option<String>,
    /// The session nickname, when it has one.
    pub name: Option<String>,
    pub editor: Editor,
    pub popups: Vec<Popup>,
    /// The records of the conversation; the first `printed` are in the scrollback.
    pub cells: Vec<Cell>,
    pub printed: usize,
    stream: Stream,
    pub running: Option<Running>,
    pub inbox: Vec<InboxItem>,
    /// The questions of the session that nobody has answered yet, oldest first.
    pub questions: Vec<Question>,
    /// The session's todo list from `todo_updated` events.
    pub todo: Vec<TodoItem>,
    /// Phases the user opened or collapsed in the todo panel. A phase not
    /// listed is open when it is the current one.
    pub todo_open: HashMap<String, bool>,
    /// Background processes started in this session via `process_*` events.
    pub jobs: Vec<ProcessJob>,
    /// Active autonomous mode progress `(turns_used, max_turns)` from `auto_*` events.
    pub auto: Option<(u32, u32)>,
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
    pub busy: bool,
    pub turn_id: Option<String>,
    pub turn_started: Option<Instant>,
    /// Who started this turn, when it was another session.
    pub woke: Option<String>,
    pub usage: Usage,
    /// What the whole session has cost so far.
    pub spent: Option<f64>,
    pub context_tokens: u64,
    /// The full-screen layout's view of the records.
    pub timeline: Pager,
    /// Ctrl+X r: the next frame scrolls the latest reply to the top.
    pub jump_reply: bool,
    pub end: Option<End>,
    /// A short message for the status line, until the next key.
    pub hint: Option<String>,
    pub menu_index: usize,
    menu_off: bool,
    quit_armed: Option<Instant>,
    seen: HashSet<i64>,
    pub last_seq: i64,
    /// The cursor of the newest event applied.
    pub last_cursor: i64,
    /// What happened, for the board's catch-up of a session.
    log: Vec<(i64, Note)>,
    calls: HashMap<String, (&'static str, String)>,
    last_answer: Option<String>,
    last_assistant_turn: Option<String>,
    /// The time of the latest event, as RFC 3339. A streamed answer
    /// takes it too: it follows that event closely.
    clock: String,
    /// The result of the running operation is a report, not an answer.
    plain_result: bool,
    /// The running turn refines or distills: the model's output is a proposal
    /// and the turn ends with a report of its own.
    plain_turn: bool,
    pub initial: Option<String>,
    /// `initial` is a message to send as it is, not a line to parse.
    pub initial_literal: bool,
    pub state_loaded: bool,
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
            model,
            effort,
            context_window: None,
            title: None,
            name: None,
            editor: Editor::new(),
            popups: Vec::new(),
            cells: Vec::new(),
            printed: 0,
            stream: Stream::default(),
            running: None,
            inbox: Vec::new(),
            questions: Vec::new(),
            todo: Vec::new(),
            todo_open: HashMap::new(),
            jobs: Vec::new(),
            auto: None,
            mode: Mode::Build,
            permissions: None,
            permissions_default: Permissions::default(),
            replay: false,
            ended_turns: HashSet::new(),
            busy: false,
            turn_id: None,
            turn_started: None,
            woke: None,
            usage: Usage::default(),
            spent: None,
            context_tokens: 0,
            timeline: Pager::new("", PagerSource::Transcript),
            jump_reply: false,
            end: None,
            hint: None,
            menu_index: 0,
            menu_off: false,
            quit_armed: None,
            seen: HashSet::new(),
            last_seq: 0,
            calls: HashMap::new(),
            last_answer: None,
            last_cursor: 0,
            log: Vec::new(),
            last_assistant_turn: None,
            clock: String::new(),
            plain_result: false,
            plain_turn: false,
            state_loaded,
            initial,
            initial_literal: false,
            side: Vec::new(),
        }
    }

    pub fn effective_permissions(&self) -> Permissions {
        if self.mode == Mode::Plan {
            Permissions {
                sandbox: SandboxMode::ReadOnly,
                approval: Approval::Never,
            }
        } else {
            self.permissions.unwrap_or(self.permissions_default)
        }
    }

    // ---- the conversation -------------------------------------------------

    fn push(&mut self, cell: Cell) {
        self.cells.push(cell);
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

    /// Text of the answer that is still being written.
    pub fn tail(&self) -> &str {
        &self.stream.text[self.stream.committed..]
    }

    /// Reasoning of the reply that is still being written.
    pub fn thinking(&self) -> &str {
        &self.stream.reasoning
    }

    pub fn reasoning(&mut self, delta: &str) {
        // Text the reply wrote before this reasoning stays above it.
        if self.streaming() {
            let rest = self.stream.text[self.stream.committed..].to_owned();
            self.stream.committed = self.stream.text.len();
            self.answer(rest);
        }
        self.stream.reasoning.push_str(delta);
    }

    /// The reasoning of the reply becomes a record, before its answer.
    fn flush_reasoning(&mut self) {
        let text = std::mem::take(&mut self.stream.reasoning);
        if !text.trim().is_empty() {
            self.push(Cell::Reasoning(text));
            self.stream.reasoned = true;
        }
    }

    pub fn delta(&mut self, delta: &str) {
        self.flush_reasoning();
        self.stream.text.push_str(delta);
        let rest = &self.stream.text[self.stream.committed..];
        let closed = markdown::closed_prefix(rest);
        if closed > 0 {
            let chunk = rest[..closed].to_owned();
            self.stream.committed += closed;
            self.answer(chunk);
        }
    }

    fn flush_stream(&mut self) {
        self.flush_reasoning();
        let stream = std::mem::take(&mut self.stream);
        let rest = &stream.text[stream.committed..];
        if !rest.trim().is_empty() {
            self.answer(rest.to_owned());
        }
    }

    /// An assistant message that is complete. What the deltas already wrote
    /// is not written again.
    fn assistant_message(&mut self, text: &str) {
        self.flush_reasoning();
        let stream = std::mem::take(&mut self.stream);
        let from = if text.starts_with(&stream.text[..stream.committed]) {
            stream.committed
        } else {
            0
        };
        if !text[from..].trim().is_empty() {
            self.answer(text[from..].to_owned());
        }
        self.last_answer = Some(text.to_owned());
    }

    /// Apply one event of the shown session. Returns whether it was new.
    pub fn apply(&mut self, event: Event) -> bool {
        if !self.seen.insert(event.seq) {
            return false;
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
                let images: Vec<ImageRef> = payload
                    .get("images")
                    .and_then(|images| serde_json::from_value(images.clone()).ok())
                    .unwrap_or_default();
                self.push(Cell::User {
                    text: text.to_owned(),
                    seq: Some(event.seq),
                    at: event.at.clone(),
                    origin: origin(payload),
                    images,
                });
            }
            "model_output" => {
                let mut texts = Vec::new();
                // The reasoning the history keeps; a reply that streamed its
                // own is not shown twice, and one whose answer is already on
                // screen has no place left above it.
                if !self.stream.reasoned
                    && self.stream.reasoning.is_empty()
                    && self.stream.text.is_empty()
                {
                    let stored: Vec<&str> = payload
                        .as_array()
                        .into_iter()
                        .flatten()
                        .flat_map(|item| item["reasoning_content"].as_array().into_iter().flatten())
                        .filter_map(Value::as_str)
                        .collect();
                    self.stream.reasoning = stored.join("\n\n");
                }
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
                let exec = Exec::finished(language, code, payload);
                self.log.push((
                    event.cursor,
                    if exec.failed {
                        Note::ProgramFailed
                    } else {
                        Note::Program
                    },
                ));
                self.push(Cell::Exec(exec));
            }
            "workspace_changed" => {
                let files = cell::Change::parse(payload);
                if !files.is_empty() {
                    self.push(Cell::Changes(files));
                }
            }
            "model_usage" => {
                let input = payload["input_tokens"].as_u64().unwrap_or_default();
                self.usage.input += input;
                self.usage.output += payload["output_tokens"].as_u64().unwrap_or_default();
                if let Some(cached) = payload["cached_input_tokens"].as_u64() {
                    *self.usage.cached.get_or_insert(0) += cached;
                }
                if let Some(cost) = payload["cost_usd"].as_f64() {
                    *self.usage.cost.get_or_insert(0.0) += cost;
                    *self.spent.get_or_insert(0.0) += cost;
                }
                self.context_tokens = input;
            }
            "turn_started" => {
                self.plain_turn = payload["kind"] != "message";
                self.woke = payload["from"].as_str().map(|id| {
                    payload["from_name"]
                        .as_str()
                        .filter(|name| !name.is_empty())
                        .unwrap_or(id)
                        .to_owned()
                });
                if let Some((used, _)) = &mut self.auto
                    && !event.turn.starts_with("compact-")
                {
                    *used += 1;
                }
            }
            "turn_finished" => {
                self.woke = None;
                self.unseen = Some(Unseen::Done);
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
                        self.answer(text.to_owned());
                        self.last_answer = Some(text.to_owned());
                    }
                }
                self.plain_turn = false;
                self.end = None;
            }
            "turn_cancelled" => {
                self.woke = None;
                self.flush_stream();
                self.running = None;
                self.plain_turn = false;
                self.notice("回合已取消");
                self.end = Some(End::Cancelled);
            }
            "turn_failed" => {
                self.woke = None;
                self.unseen = Some(Unseen::Failed);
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
                self.end = Some(End::Failed);
            }
            "context_compact" if payload["auto"] == true => self.notice("上下文已自动压缩"),
            "context_compact" => self.notice("上下文已压缩"),
            "model_retry" => {
                let error = payload["error"].as_str().unwrap_or_default();
                let seconds = payload["delay_ms"].as_u64().unwrap_or_default() as f64 / 1000.0;
                let attempt = payload["attempt"].as_u64().unwrap_or_default();
                self.notice(format!(
                    "模型请求失败 · {error} · {seconds:.1} 秒后第 {attempt} 次重试"
                ));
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
                let max = payload["budget"]["turns"].as_u64().unwrap_or(20) as u32;
                self.auto = Some((0, max));
            }
            "auto_stopped" => {
                self.auto = None;
                if !self.replay {
                    let reason = payload["reason"].as_str().unwrap_or("stopped");
                    self.notice(format!("自主模式已停止 · {reason}"));
                }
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
            _ => {}
        }
        true
    }

    /// Put a question to the user.
    pub fn ask(&mut self, question: Question) {
        self.popups.push(if question.kind == ConfirmKind::Question {
            Popup::Ask(Ask::new(question))
        } else {
            Popup::Confirm(Confirm {
                question,
                scroll: 0,
            })
        });
    }

    /// The question has an answer, from this terminal or from another.
    fn resolved(&mut self, payload: &Value) {
        let id = payload["decision_id"].as_str().unwrap_or_default();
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
        self.questions.retain(|question| question.id != decision);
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
        let started = event.kind == "turn_started";
        let turn = event.turn.clone();
        let last_seq = self.last_seq;
        let fresh = self.apply(event);
        self.last_seq = last_seq;
        match &self.session {
            Some(session) if fresh && started && !self.busy => {
                let session = session.clone();
                self.begin(Some(turn));
                vec![Effect::Attach {
                    session,
                    after: self.last_seq,
                }]
            }
            _ => Vec::new(),
        }
    }

    /// A confirmation shows the time the daemon has left.
    pub fn counting_down(&self) -> bool {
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
                    images: serde_json::from_value(payload["images"].clone()).unwrap_or_default(),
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
            self.usage = Usage::default();
        }
        self.busy = true;
        self.end = None;
        self.turn_id = turn.or(self.turn_id.take());
    }

    pub fn select_model(&mut self, model: Option<String>, effort: Option<String>) {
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

    /// The worker that followed the daemon is done. A question the session
    /// still waits for stays on screen: it ends with its `decision_resolved`.
    pub fn ended(&mut self, error: Option<String>) {
        self.flush_stream();
        self.running = None;
        self.busy = false;
        self.turn_id = None;
        self.turn_started = None;
        self.woke = None;
        self.plain_result = false;
        self.hint = None;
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
                if let Reply::Queued { text, images, .. } = reply {
                    self.editor.prepend(&text, images);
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
                if let Some(turn_id) = frame["turn_id"].as_str() {
                    // The session was idle: the daemon started the turn at once.
                    self.begin(Some(turn_id.to_owned()));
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
            Reply::Told => {}
        }
        Vec::new()
    }

    /// The daemon answered a withdrawn queued message; put its text and images
    /// back in front of the draft.
    pub fn dismissed(&mut self, seq: i64, text: String, result: Result<Vec<ImageInput>, String>) {
        match result {
            Ok(images) => {
                self.inbox.retain(|item| item.seq != seq);
                self.editor.prepend(&text, images);
                self.hint = Some(format!("#{seq} 已取回草稿"));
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
            Some(Popup::Ask(ask)) => ask.paste(text),
            Some(Popup::Todo(todo)) => {
                if let Some((_, field)) = &mut todo.editing {
                    field.push_str(text.trim());
                }
            }
            Some(_) => {}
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
            Some(Popup::Ask(ask)) => ask.scroll(rows),
            Some(Popup::Jobs(jobs)) => {
                if rows < 0 {
                    jobs.selected = jobs.selected.saturating_sub(1);
                } else {
                    let max = jobs.count.get().saturating_sub(1);
                    jobs.selected = (jobs.selected + 1).min(max);
                }
            }
            Some(Popup::Form(_)) | Some(Popup::Todo(_)) | None => {}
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
        self.hint = Some(if answers.is_some() {
            "已回答".into()
        } else {
            "已拒绝回答".into()
        });
        vec![Effect::Answer {
            session: self.session.clone().unwrap_or_default(),
            decision: ask.question.id,
            accepted: answers.is_some(),
            answers,
        }]
    }

    fn menu(&self) -> Vec<(&'static str, &'static str)> {
        let Some(input) = self.editor.single_line() else {
            return Vec::new();
        };
        if !input.starts_with('/') || self.menu_off {
            return Vec::new();
        }
        let items = commands::matches(input);
        if items.is_empty() {
            // Arguments are being typed: keep the command's help on screen.
            commands::active(input).into_iter().collect()
        } else {
            items
        }
    }

    /// Whether the menu is completing a command name, so the keys act on it
    /// rather than only showing the help of a command that already has
    /// arguments.
    pub fn menu_completing(&self) -> bool {
        self.editor
            .single_line()
            .is_some_and(|input| !commands::matches(input).is_empty())
    }

    pub fn menu_items(&self) -> (Vec<(&'static str, &'static str)>, usize) {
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
        if ctrl && matches!(key.code, KeyCode::Char('q' | 'd')) {
            return vec![Effect::Quit];
        }
        if !self.popups.is_empty() {
            return self.popup_key(key);
        }
        if let Some(effects) = self.menu_key(key, link) {
            return effects;
        }
        match key.code {
            KeyCode::Char('c') if ctrl => return self.ctrl_c(),
            KeyCode::Char('t') if ctrl => {
                self.popups.push(Popup::Pager(Pager::new(
                    "完整记录",
                    PagerSource::Transcript,
                )));
            }
            KeyCode::Char('p') if ctrl => return vec![Effect::Sessions],
            KeyCode::Char('g') if ctrl => return vec![Effect::Board],
            KeyCode::Char('z') if ctrl => return self.take_back(),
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

    /// Esc leaves one layer: the expanded editor, and then the turn.
    fn escape(&mut self) -> Vec<Effect> {
        if self.editor.shrink() {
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

    fn menu_key(&mut self, key: KeyEvent, link: &mut Link) -> Option<Vec<Effect>> {
        // Only a command name being completed takes the keys; the help shown
        // while arguments are typed leaves Tab and Enter to the draft. Esc
        // closes that help instead of cancelling the turn.
        if key.code == KeyCode::Esc
            && key.modifiers.is_empty()
            && !self.menu().is_empty()
            && !self.menu_completing()
        {
            self.menu_off = true;
            return Some(Vec::new());
        }
        let items = match self.editor.single_line() {
            Some(input) if input.starts_with('/') && !self.menu_off => commands::matches(input),
            _ => Vec::new(),
        };
        if items.is_empty() || !key.modifiers.is_empty() {
            return None;
        }
        let index = self.menu_index.min(items.len() - 1);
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
                        return Some(self.submit(link));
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
        vec![Effect::Dismiss {
            session,
            seq: item.seq,
            text: item.text,
            images: item.images,
        }]
    }

    // ---- popups -----------------------------------------------------------

    fn popup_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let Some(popup) = self.popups.last_mut() else {
            return Vec::new();
        };
        match popup {
            Popup::Confirm(confirm) => {
                let write = confirm.question.kind != ConfirmKind::Revert;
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
                let session = self.session.clone().unwrap_or_default();
                let mut effects = vec![Effect::Answer {
                    session,
                    decision,
                    accepted,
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
                if pager.key(key, 20) {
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
                            todo.phase_edit = false;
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
                            todo.phase_edit = true;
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
                    let Some(id) = picker.current().map(|row| row.id.clone()) else {
                        return Vec::new();
                    };
                    picker.rows.retain(|row| row.id != id);
                    picker.selected = picker.selected.min(picker.rows.len().saturating_sub(1));
                    if picker.rows.is_empty() {
                        self.popups.pop();
                        self.hint = Some("已删除定时任务（当前无定时任务）".into());
                    } else {
                        self.hint = Some("已删除定时任务".into());
                    }
                    vec![Effect::ScheduleRemove(id)]
                }
                _ => Vec::new(),
            },
            Popup::Jobs(jobs) => match key.code {
                KeyCode::Esc | KeyCode::Char('q')
                    if !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                {
                    self.popups.pop();
                    Vec::new()
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    jobs.selected = jobs.selected.saturating_sub(1);
                    Vec::new()
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    let max = jobs.count.get().saturating_sub(1);
                    jobs.selected = (jobs.selected + 1).min(max);
                    Vec::new()
                }
                _ => Vec::new(),
            },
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
                KeyCode::PageUp | KeyCode::PageDown => {
                    picker.turn(key.code == KeyCode::PageDown);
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
            PickerKind::Schedules => Vec::new(),
            PickerKind::Trust => vec![Effect::Trust(Some(id == "on"))],
            PickerKind::Permissions => match Permissions::parse(&id) {
                Ok(permissions) => vec![Effect::Control {
                    op: permissions.into(),
                    session: self.session.clone(),
                }],
                Err(_) => Vec::new(),
            },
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
            page: std::cell::Cell::new(10),
        }));
    }

    pub fn show_btw(&mut self, question: &str, answer: &str) {
        let lines = answer
            .lines()
            .map(|l| ratatui::text::Line::from(l.to_owned()))
            .collect();
        self.popups.push(Popup::Pager(Pager::new(
            &format!("/btw {question}"),
            PagerSource::Lines(lines),
        )));
    }

    pub fn show_diff(&mut self, lines: Vec<ratatui::text::Line<'static>>) {
        self.popups
            .push(Popup::Pager(Pager::new("差异", PagerSource::Lines(lines))));
    }

    // ---- submitting -------------------------------------------------------

    pub fn submit(&mut self, link: &mut Link) -> Vec<Effect> {
        let text = self.editor.expanded();
        if text.trim().is_empty() {
            return Vec::new();
        }
        if let Some(path) = commands::image_path(&text) {
            self.editor.set("");
            return vec![Effect::AttachImage(path.to_owned())];
        }
        let mut effects = match self.run(&text, link) {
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

    fn run(&mut self, text: &str, link: &mut Link) -> Result<Vec<Effect>, String> {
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
                | Command::Todo
                | Command::Plan
                | Command::Permissions
                | Command::Trust(_)
        );
        if needs_daemon && !matches!(link, Link::Ready) {
            if matches!(link, Link::Offline(_)) {
                *link = Link::Connecting;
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
                self.queue(text, Some(seq), Vec::new())?
            }
            Command::Query(query) => vec![Effect::Query(query)],
            Command::Trust(set) => vec![Effect::Trust(set)],
            Command::Name(name) => {
                let session = self.session.clone().ok_or("没有活动会话")?;
                vec![Effect::Name { session, name }]
            }
            Command::Watches => {
                let session = self.session.clone().ok_or("没有活动会话")?;
                vec![Effect::Watches(session)]
            }
            Command::Todo => {
                self.popups.push(Popup::Todo(TodoEdit::new(&self.todo)));
                Vec::new()
            }
            Command::Plan => vec![Effect::Control {
                op: ControlOp::SetMode(self.mode.toggled()),
                session: self.session.clone(),
            }],
            Command::Permissions => {
                let current = self.effective_permissions();
                let rows = Permissions::PRESETS
                    .iter()
                    .map(|(name, _)| {
                        crate::tui::popup::permissions_row(name, current.preset() == Some(*name))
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
                }]
            }
            Command::Jobs => {
                self.popups.push(Popup::Jobs(JobsView::default()));
                Vec::new()
            }
            Command::Auth(command) => vec![Effect::Login(command)],
            Command::Login => vec![Effect::Providers],
            Command::Models { refresh } => vec![Effect::Models { refresh }],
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
                    .map(|(name, ..)| name.len())
                    .max()
                    .unwrap_or(0);
                let help = commands::COMMANDS
                    .iter()
                    .map(|(name, text, _)| format!("{name:<width$}  {text}"))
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
            Command::Close => vec![Effect::Close],
            Command::Board => vec![Effect::Board],
            Command::Sessions => vec![Effect::Sessions],
            Command::Fork(prompt) => vec![Effect::Fork(
                self.session.clone().ok_or("没有活动会话")?,
                prompt,
            )],
            Command::Btw(question) => vec![Effect::Btw {
                session: self.session.clone().ok_or("没有活动会话")?,
                question,
            }],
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
        self.start_with(op, Vec::new())
    }

    fn start_with(&mut self, op: TurnOp, images: Vec<ImageInput>) -> Vec<Effect> {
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
            images,
        }]
    }

    fn message(&mut self, text: String) -> Result<Vec<Effect>, String> {
        let images = self.editor.attached();
        if !self.busy {
            Ok(self.start_with(TurnOp::Message(text), images))
        } else {
            self.queue(text, None, images)
        }
    }

    fn queue(
        &mut self,
        text: String,
        replaces: Option<i64>,
        images: Vec<ImageInput>,
    ) -> Result<Vec<Effect>, String> {
        let session = self.session.clone().ok_or("等待会话编号")?;
        Ok(vec![Effect::Send(
            InboxAction::Queue {
                session,
                text: text.clone(),
                images: images.clone(),
                replaces,
            },
            Reply::Queued {
                text,
                images,
                replaces,
            },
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
        let images = self.editor.attached();
        let action = match op {
            "steer" => InboxAction::Steer {
                session,
                text,
                images,
                turn,
                replaces: None,
            },
            _ => InboxAction::Redirect {
                session,
                text,
                images,
                turn,
            },
        };
        Ok(vec![Effect::Send(action, reply)])
    }
}

fn todo_inputs(items: &[TodoItem]) -> Vec<TodoInput> {
    items
        .iter()
        .map(|item| TodoInput::Item {
            id: (item.id > 0).then_some(item.id),
            text: item.text.clone(),
            status: Some(item.status.clone()),
            phase: item.phase.clone(),
        })
        .collect()
}

/// The channel a message came from, when it did not come from a terminal.
fn origin(payload: &Value) -> Option<String> {
    payload["origin"]["channel"].as_str().map(str::to_owned)
}

fn is_refine_request(text: &str) -> bool {
    text.starts_with("Refine the project memory of this session.")
        || text.starts_with("Refine the global memory of this session.")
}
