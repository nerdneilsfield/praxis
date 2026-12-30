//! Popups. They are kept as a stack: only the top one gets keys and Esc
//! removes it. The confirmation and the two small pickers are drawn inside the
//! bottom area; the session picker and the pagers fill the screen.

use super::{editor::Editor, list, theme};
use crate::todo::TodoItem;
use crate::{
    config::{Permissions, SandboxMode},
    rpc::types::{JobInfo, JobsReadParams, JobsReadResult, QuestionAnswer},
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::text::{Line, Span};
use serde_json::Value;
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, hash_map::DefaultHasher},
    hash::{Hash, Hasher},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConfirmKind {
    Write,
    Revert,
    /// Start autonomous mode; `path` holds the summary.
    Auto,
    /// `praxis.ask_user`: answered in an `Ask`.
    Question,
    /// Run one program outside the sandbox; `path` holds the reason.
    Escalate,
    /// External ACP agent permission request; `path` holds the action title.
    AcpPermission,
}

/// Field type of a `type: "form"` question inside `praxis.ui.form`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FormFieldKind {
    Text,
    Number,
    /// `(value, label)` pairs.
    Select(Vec<(String, String)>),
}

/// One field of a `type: "form"` question.
#[derive(Clone, Debug)]
pub struct FormField {
    pub name: String,
    pub label: String,
    pub kind: FormFieldKind,
    pub required: bool,
    pub default: String,
}

/// One question of `praxis.ask_user` / `praxis.ui.select` / `praxis.ui.form`.
#[derive(Clone)]
pub struct Item {
    pub plan_permissions: bool,
    pub question: String,
    pub header: Option<String>,
    /// Label and description of each option. "Other" comes after them.
    pub options: Vec<(String, String)>,
    pub multi: bool,
    /// Structured fields when `type == "form"`.
    pub fields: Vec<FormField>,
}

impl Item {
    pub fn last_option(&self) -> usize {
        self.options
            .len()
            .saturating_sub(usize::from(self.plan_permissions))
    }

    /// A question without options and without form fields is a text box: it opens typing.
    pub fn text_only(&self) -> bool {
        self.fields.is_empty() && self.options.is_empty()
    }

    pub fn is_form(&self) -> bool {
        !self.fields.is_empty()
    }
}

/// A question the daemon waits for an answer to. Any terminal that shows the
/// session may answer it with `decide`, and the first answer counts.
#[derive(Clone)]
pub struct Question {
    pub id: String,
    pub kind: ConfirmKind,
    pub path: String,
    pub diff: String,
    /// The questions of a `Question`.
    pub items: Vec<Item>,
    /// When the daemon stops waiting. `None` when it waits for an answer.
    pub deadline: Option<Instant>,
    /// What the daemon answers at the deadline.
    pub accept_at_deadline: bool,
}

impl Question {
    /// The question of a `decision_opened` payload.
    pub fn opened(payload: &Value) -> Self {
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        let items: Vec<Item> = payload["questions"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|item| {
                let fields = if item["type"].as_str() == Some("form") {
                    item["fields"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|field| {
                            let name = text(&field["name"]);
                            let label = field["label"]
                                .as_str()
                                .filter(|s| !s.is_empty())
                                .unwrap_or(&name)
                                .to_owned();
                            let kind = match field["type"].as_str().unwrap_or("text") {
                                "number" => FormFieldKind::Number,
                                "select" => {
                                    let opts = field["options"]
                                        .as_array()
                                        .into_iter()
                                        .flatten()
                                        .map(|opt| {
                                            if let Some(s) = opt.as_str() {
                                                (s.to_owned(), s.to_owned())
                                            } else {
                                                let val = opt["value"]
                                                    .as_str()
                                                    .or(opt["label"].as_str())
                                                    .unwrap_or_default()
                                                    .to_owned();
                                                let lbl = opt["label"]
                                                    .as_str()
                                                    .or(opt["value"].as_str())
                                                    .unwrap_or_default()
                                                    .to_owned();
                                                (val, lbl)
                                            }
                                        })
                                        .collect();
                                    FormFieldKind::Select(opts)
                                }
                                _ => FormFieldKind::Text,
                            };
                            let raw_default = field.get("default").or_else(|| field.get("initial"));
                            let default = match raw_default {
                                Some(Value::String(s)) => s.clone(),
                                Some(Value::Number(n)) => n.to_string(),
                                Some(Value::Bool(b)) => b.to_string(),
                                _ => String::new(),
                            };
                            FormField {
                                name,
                                label,
                                kind,
                                required: field["required"] == true,
                                default,
                            }
                        })
                        .collect()
                } else {
                    Vec::new()
                };
                Item {
                    plan_permissions: item["id"] == "plan_permissions",
                    question: text(&item["question"]),
                    header: item["header"].as_str().map(str::to_owned),
                    options: item["options"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|option| (text(&option["label"]), text(&option["description"])))
                        .collect(),
                    multi: item["multi"] == true,
                    fields,
                }
            })
            .collect();
        let (kind, path) = if payload["kind"] == "undo" {
            (ConfirmKind::Revert, String::new())
        } else if payload["kind"] == "auto" {
            (ConfirmKind::Auto, text(&payload["summary"]))
        } else if payload["kind"] == "question" {
            (ConfirmKind::Question, text(&payload["summary"]))
        } else if payload["kind"] == "escalate" {
            let reason = payload["summary"].as_str().unwrap_or_default();
            (ConfirmKind::Escalate, reason.to_owned())
        } else if payload["kind"] == "acp_permission" {
            let title = payload["summary"]
                .as_str()
                .or(payload["paths"][0].as_str())
                .unwrap_or("ACP 操作");
            (ConfirmKind::AcpPermission, title.to_owned())
        } else {
            let path = payload["paths"][0]
                .as_str()
                .or(payload["summary"].as_str())
                .unwrap_or_default();
            (ConfirmKind::Write, path.to_owned())
        };
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        Self {
            id: payload["decision_id"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            kind,
            path,
            // The board shows the questions where a confirmation has its diff.
            diff: if items.is_empty() {
                text(&payload["diff"])
            } else {
                items
                    .iter()
                    .map(|item| item.question.as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            },
            items,
            deadline: payload["expires_at"]
                .as_u64()
                .map(|at| Instant::now() + Duration::from_millis(at.saturating_sub(now))),
            accept_at_deadline: payload["on_timeout"] == "accept",
        }
    }

    pub fn title(&self) -> String {
        match self.kind {
            ConfirmKind::Write => format!("确认写入 · {}", self.path),
            ConfirmKind::Revert => "确认撤销".into(),
            ConfirmKind::Auto => format!("确认启动自主模式 · {}", self.path),
            ConfirmKind::Question => format!("提问 · {}", self.path),
            ConfirmKind::Escalate => format!("在沙箱外运行 · {}", self.path),
            ConfirmKind::AcpPermission => format!("ACP 权限确认 · {}", self.path),
        }
    }

    /// The time the daemon has left, while it has any.
    pub fn remaining(&self) -> Option<Duration> {
        self.deadline
            .map(|at| at.saturating_duration_since(Instant::now()))
    }
}

pub struct Confirm {
    pub question: Question,
    pub scroll: usize,
}

/// Where the user is in answering one question.
#[derive(Clone, Default)]
pub struct Pick {
    /// The option under the cursor; `options.len()` is "other".
    pub cursor: usize,
    pub picked: Vec<bool>,
    pub other: bool,
    pub text: String,
    pub done: bool,
    /// Active field index for `type: "form"` (`fields.len()` is submit).
    pub focus: usize,
    /// Current raw values for each field in a `type: "form"` question.
    pub form_values: Vec<String>,
    /// Inline validation error shown without closing the form or clearing values.
    pub form_error: Option<String>,
}

/// The questions of `praxis.ask_user`, one page each. All of them are
/// answered before the answer goes out.
pub struct Ask {
    pub question: Question,
    pub page: usize,
    pub picks: Vec<Pick>,
    /// The line of "other", or the whole question when it has no options.
    pub typing: bool,
    /// What is being typed. Newline and submit match the main input.
    pub editor: Editor,
    /// The text of "other" before typing; Esc puts it back.
    saved: String,
    /// The first row drawn. Drawing keeps it in range.
    pub top: Cell<usize>,
    /// Drawing scrolls to the cursor; PgUp and PgDn scroll on their own.
    pub follow: bool,
}

/// What a key does to an `Ask`: nothing yet, or its answer. `None` declines.
pub type Answered = Option<Option<Vec<QuestionAnswer>>>;

impl Ask {
    pub fn new(question: Question) -> Self {
        let picks = question
            .items
            .iter()
            .map(|item| {
                let form_values = item
                    .fields
                    .iter()
                    .map(|field| match &field.kind {
                        FormFieldKind::Select(opts)
                            if field.default.is_empty() && field.required =>
                        {
                            opts.first().map(|(v, _)| v.clone()).unwrap_or_default()
                        }
                        _ => field.default.clone(),
                    })
                    .collect();
                Pick {
                    picked: vec![false; item.options.len()],
                    form_values,
                    ..Pick::default()
                }
            })
            .collect();
        let mut ask = Self {
            question,
            page: 0,
            picks,
            typing: false,
            editor: Editor::new(),
            saved: String::new(),
            top: Cell::new(0),
            follow: false,
        };
        ask.show(0);
        ask
    }

    pub fn item(&self) -> &Item {
        &self.question.items[self.page]
    }

    pub fn pick(&self) -> &Pick {
        &self.picks[self.page]
    }

    pub fn key(&mut self, key: KeyEvent) -> Answered {
        let page = self.page;
        if self.item().is_form() {
            return self.form_key(key);
        }
        let multi = self.item().multi;
        if self.typing {
            let text_only = self.question.items[page].text_only();
            // Page keys scroll the question. The arrows move inside the box.
            match key.code {
                KeyCode::PageUp => {
                    self.scroll(-5);
                    return None;
                }
                KeyCode::PageDown => {
                    self.scroll(5);
                    return None;
                }
                _ => {}
            }
            if self.editor.key(key) {
                self.picks[page].text = self.editor.text();
                return None;
            }
            match key.code {
                KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    return Some(None);
                }
                // A text box has no list to go back to.
                KeyCode::Esc if text_only => return Some(None),
                KeyCode::Esc => {
                    self.typing = false;
                    let saved = std::mem::take(&mut self.saved);
                    self.picks[page].text = saved.clone();
                    self.editor.set(&saved);
                }
                KeyCode::Enter if key.modifiers.is_empty() && self.editor.is_blank() => {}
                KeyCode::Enter if key.modifiers.is_empty() => {
                    let text = self.editor.expanded();
                    let pick = &mut self.picks[page];
                    pick.text = text;
                    self.typing = false;
                    pick.other = !pick.text.trim().is_empty();
                    if pick.other && !multi {
                        pick.picked.fill(false);
                        return self.next();
                    }
                }
                _ => {}
            }
            return None;
        }
        let last = self.item().last_option();
        let pages = self.picks.len();
        match key.code {
            KeyCode::Esc => return Some(None),
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                return Some(None);
            }
            KeyCode::Left | KeyCode::BackTab => self.show(page.saturating_sub(1)),
            KeyCode::Right | KeyCode::Tab => self.show((page + 1).min(pages - 1)),
            KeyCode::Up => {
                let pick = &mut self.picks[page];
                pick.cursor = pick.cursor.saturating_sub(1);
                self.follow = true;
            }
            KeyCode::Down => {
                let pick = &mut self.picks[page];
                pick.cursor = (pick.cursor + 1).min(last);
                self.follow = true;
            }
            KeyCode::PageUp => self.scroll(-5),
            KeyCode::PageDown => self.scroll(5),
            KeyCode::Char(' ') if multi => self.toggle(),
            KeyCode::Enter if multi && self.pick().cursor == last && !self.pick().other => {
                self.type_other();
            }
            KeyCode::Enter if multi => return self.next(),
            KeyCode::Enter | KeyCode::Char(' ') => return self.choose(),
            _ => {}
        }
        None
    }

    /// A click on option `index` (or form field / submit row) of the shown question.
    pub fn click(&mut self, index: usize) -> Answered {
        if self.item().is_form() {
            let count = self.item().fields.len();
            self.sync_form_editor();
            if index >= count {
                return self.submit_form();
            }
            let same = self.picks[self.page].focus == index;
            self.picks[self.page].focus = index;
            self.load_form_editor();
            if same && matches!(self.item().fields[index].kind, FormFieldKind::Select(_)) {
                self.cycle_form_select(1);
            }
            self.follow = true;
            return None;
        }
        if self.typing {
            return None;
        }
        self.picks[self.page].cursor = index;
        if self.item().multi {
            self.toggle();
            None
        } else {
            self.choose()
        }
    }

    pub fn paste(&mut self, text: &str) {
        if self.item().is_form() {
            let focus = self.picks[self.page].focus;
            if self.typing && focus < self.item().fields.len() {
                self.editor.paste(text);
                self.picks[self.page].form_values[focus] = self.editor.text();
                self.picks[self.page].form_error = None;
            }
            return;
        }
        if self.typing {
            self.editor.paste(text);
            self.picks[self.page].text = self.editor.text();
        }
    }

    /// Move the rows by `rows`, away from the cursor if need be.
    pub fn scroll(&mut self, rows: isize) {
        self.follow = false;
        self.top.set(self.top.get().saturating_add_signed(rows));
    }

    fn show(&mut self, page: usize) {
        if self.item().is_form() {
            self.sync_form_editor();
        } else if self.typing {
            self.picks[self.page].text = self.editor.expanded();
        }
        self.page = page;
        self.typing = false;
        if self.item().is_form() {
            self.load_form_editor();
            self.follow = true;
        } else {
            self.top.set(0);
            self.follow = false;
            if self.item().text_only() {
                self.type_other();
            }
        }
    }

    fn sync_form_editor(&mut self) {
        if !self.typing {
            return;
        }
        let focus = self.picks[self.page].focus;
        if focus < self.item().fields.len() {
            self.picks[self.page].form_values[focus] = self.editor.expanded();
        }
    }

    fn load_form_editor(&mut self) {
        let focus = self.picks[self.page].focus;
        if let Some(field) = self.question.items[self.page].fields.get(focus)
            && !matches!(field.kind, FormFieldKind::Select(_))
        {
            let value = self.picks[self.page]
                .form_values
                .get(focus)
                .cloned()
                .unwrap_or_default();
            self.editor.set(&value);
            self.typing = true;
        } else {
            self.typing = false;
        }
    }

    fn cycle_form_select(&mut self, step: isize) {
        let focus = self.picks[self.page].focus;
        let Some(FormField {
            kind: FormFieldKind::Select(options),
            ..
        }) = self.question.items[self.page].fields.get(focus)
        else {
            return;
        };
        if options.is_empty() {
            return;
        }
        let current = &self.picks[self.page].form_values[focus];
        let pos = options
            .iter()
            .position(|(val, lbl)| val == current || lbl == current)
            .unwrap_or(0) as isize;
        let next = (pos + step).rem_euclid(options.len() as isize) as usize;
        self.picks[self.page].form_values[focus] = options[next].0.clone();
        self.picks[self.page].form_error = None;
    }

    fn form_key(&mut self, key: KeyEvent) -> Answered {
        let page = self.page;
        let count = self.question.items[page].fields.len();
        let focus = self.picks[page].focus.min(count);
        match key.code {
            KeyCode::Esc => return Some(None),
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                return Some(None);
            }
            KeyCode::Char('s') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                return self.submit_form();
            }
            KeyCode::PageUp => {
                self.scroll(-5);
                return None;
            }
            KeyCode::PageDown => {
                self.scroll(5);
                return None;
            }
            KeyCode::Up | KeyCode::BackTab => {
                self.sync_form_editor();
                self.picks[page].focus = focus.saturating_sub(1);
                self.load_form_editor();
                self.follow = true;
                return None;
            }
            KeyCode::Down | KeyCode::Tab => {
                self.sync_form_editor();
                self.picks[page].focus = (focus + 1).min(count);
                self.load_form_editor();
                self.follow = true;
                return None;
            }
            _ => {}
        }
        if focus == count {
            if matches!(key.code, KeyCode::Enter | KeyCode::Char(' ')) {
                return self.submit_form();
            }
            return None;
        }
        if matches!(
            self.question.items[page].fields[focus].kind,
            FormFieldKind::Select(_)
        ) {
            match key.code {
                KeyCode::Left => self.cycle_form_select(-1),
                KeyCode::Right | KeyCode::Char(' ') => self.cycle_form_select(1),
                KeyCode::Enter if key.modifiers.is_empty() => {
                    self.picks[page].focus = (focus + 1).min(count);
                    self.load_form_editor();
                    self.follow = true;
                }
                _ => {}
            }
            return None;
        }
        if key.code == KeyCode::Enter && key.modifiers.is_empty() {
            self.sync_form_editor();
            if focus + 1 >= count {
                return self.submit_form();
            }
            self.picks[page].focus = focus + 1;
            self.load_form_editor();
            self.follow = true;
            return None;
        }
        if self.typing && self.editor.key(key) {
            self.picks[page].form_values[focus] = self.editor.text();
            self.picks[page].form_error = None;
        }
        None
    }

    fn submit_form(&mut self) -> Answered {
        let page = self.page;
        self.sync_form_editor();
        for (idx, field) in self.question.items[page].fields.iter().enumerate() {
            let raw = self.picks[page]
                .form_values
                .get(idx)
                .map(|s| s.trim())
                .unwrap_or_default();
            if raw.is_empty() {
                if field.required {
                    self.picks[page].focus = idx;
                    self.picks[page].form_error = Some(format!("{} 不能为空", field.label));
                    self.load_form_editor();
                    self.follow = true;
                    return None;
                }
                continue;
            }
            match &field.kind {
                FormFieldKind::Number => {
                    let valid =
                        raw.parse::<i64>().is_ok() || raw.parse::<f64>().is_ok_and(f64::is_finite);
                    if !valid {
                        self.picks[page].focus = idx;
                        self.picks[page].form_error = Some(format!("{} 必须是数字", field.label));
                        self.load_form_editor();
                        self.follow = true;
                        return None;
                    }
                }
                FormFieldKind::Select(options) => {
                    let valid = options.iter().any(|(val, lbl)| val == raw || lbl == raw);
                    if !valid {
                        self.picks[page].focus = idx;
                        self.picks[page].form_error = Some(format!("{} 选项无效", field.label));
                        self.load_form_editor();
                        self.follow = true;
                        return None;
                    }
                }
                FormFieldKind::Text => {}
            }
        }
        self.picks[page].form_error = None;
        self.next()
    }

    fn type_other(&mut self) {
        self.saved = self.picks[self.page].text.clone();
        self.editor.set(&self.saved);
        self.typing = true;
        self.follow = true;
    }

    /// Multiple choice: check or uncheck the option under the cursor. "Other"
    /// is checked by typing it.
    fn toggle(&mut self) {
        let pick = &mut self.picks[self.page];
        match pick.picked.get_mut(pick.cursor) {
            Some(picked) => *picked = !*picked,
            None if pick.other => pick.other = false,
            None => self.type_other(),
        }
    }

    /// Single choice: the option under the cursor is the answer.
    fn choose(&mut self) -> Answered {
        let pick = &mut self.picks[self.page];
        if pick.cursor == pick.picked.len() {
            self.type_other();
            return None;
        }
        pick.picked.fill(false);
        pick.picked[pick.cursor] = true;
        pick.other = false;
        self.next()
    }

    /// This question is answered: show the next one that is not, or answer
    /// them all.
    fn next(&mut self) -> Answered {
        if self.page == 0
            && self
                .question
                .items
                .get(1)
                .is_some_and(|q| q.plan_permissions)
            && !self
                .item()
                .options
                .iter()
                .zip(&self.pick().picked)
                .any(|((label, _), picked)| *picked && crate::mode::plan_context(label).is_some())
        {
            self.picks[1].picked.fill(false);
            self.picks[1].done = true;
        }
        self.picks[self.page].done = true;
        let pages = self.picks.len();
        let open = (1..pages)
            .map(|step| (self.page + step) % pages)
            .find(|&page| !self.picks[page].done);
        match open {
            Some(page) => {
                self.show(page);
                None
            }
            None => Some(Some(
                self.question
                    .items
                    .iter()
                    .zip(&self.picks)
                    .map(|(item, pick)| {
                        if item.is_form() {
                            let mut values = serde_json::Map::new();
                            for (idx, field) in item.fields.iter().enumerate() {
                                let raw = pick
                                    .form_values
                                    .get(idx)
                                    .map(|s| s.trim())
                                    .unwrap_or_default();
                                if raw.is_empty() {
                                    continue;
                                }
                                let value = match &field.kind {
                                    FormFieldKind::Number => {
                                        if let Ok(int) = raw.parse::<i64>() {
                                            Value::Number(int.into())
                                        } else if let Ok(float) = raw.parse::<f64>()
                                            && let Some(num) = serde_json::Number::from_f64(float)
                                        {
                                            Value::Number(num)
                                        } else {
                                            Value::String(raw.to_owned())
                                        }
                                    }
                                    _ => Value::String(raw.to_owned()),
                                };
                                values.insert(field.name.clone(), value);
                            }
                            QuestionAnswer {
                                choices: Vec::new(),
                                text: None,
                                values: Some(values),
                            }
                        } else {
                            QuestionAnswer {
                                choices: item
                                    .options
                                    .iter()
                                    .zip(&pick.picked)
                                    .filter(|(_, picked)| **picked)
                                    .map(|((label, _), _)| label.clone())
                                    .collect(),
                                text: pick.other.then(|| pick.text.trim().to_owned()),
                                values: None,
                            }
                        }
                    })
                    .collect(),
            )),
        }
    }
}

#[derive(Clone, PartialEq)]
pub enum PickerKind {
    Palette,
    Search(Box<super::search::Search>),
    ForumSearch(Box<super::search::ForumSearch>),
    Outline,
    Rewind,
    Messages,
    MessageActions(usize),
    Fork(String, crate::rpc::types::ForkBoundary, bool),
    Sessions,
    AgentProfiles,
    Remote,
    Models,
    #[cfg_attr(not(feature = "local"), allow(dead_code))]
    Auth,
    Schedules,
    ScheduleSend,
    Fast,
    Permissions,
    Trust,
    Files,
    FileOutline,
    FileLinks,
    FileCheckboxes,
    TableActions,
    FileHandoff,
    Sources,
}

#[derive(Clone)]
pub struct PickerRow {
    /// What a pick returns: a session id, a model key or a provider id.
    pub id: String,
    /// What the filter matches.
    pub search: String,
    pub line: Line<'static>,
    /// Rows with the same group are listed together under a heading; the
    /// groups come in the order of their first row.
    pub group: Option<String>,
}

/// One line of a picker: a group heading with the rows it has, or a row with
/// its number among the rows that can be selected.
pub enum Entry<'a> {
    Heading(&'a str, usize),
    Row(usize, &'a PickerRow),
}

#[derive(Default)]
pub struct SessionPreview {
    pub focused: bool,
    pub scroll: Cell<usize>,
    pub max: Cell<usize>,
    pub target: Option<String>,
    pub request: std::sync::Arc<()>,
    pub history: Option<Result<Box<super::state::Tab>, String>>,
}

impl SessionPreview {
    pub fn scroll_by(&self, delta: isize) {
        self.scroll.set(
            self.scroll
                .get()
                .saturating_add_signed(delta)
                .min(self.max.get()),
        );
    }
}

#[derive(Default)]
pub(super) struct PickerCache {
    filter: String,
    rows_len: usize,
    rows_hash: u64,
    visible: Vec<usize>,
    /// `(index in visible, row count)` for each group heading.
    headings: Vec<(usize, usize)>,
}

fn hash_rows(rows: &[PickerRow]) -> u64 {
    let mut hasher = DefaultHasher::new();
    for row in rows {
        row.id.hash(&mut hasher);
        row.search.hash(&mut hasher);
        row.group.hash(&mut hasher);
    }
    hasher.finish()
}

pub struct Picker {
    pub preview: Box<SessionPreview>,
    pub instance: std::sync::Arc<()>,
    pub kind: PickerKind,
    pub title: String,
    pub rows: Vec<PickerRow>,
    pub filter: String,
    pub selected: usize,
    /// Rows per page, as the last drawing had room for.
    pub page: Cell<usize>,
    pub(super) cache: RefCell<PickerCache>,
}

pub enum PagerSource {
    Diff(Box<super::diff::Browser>),
    Message(String),
    Transcript,
    Lines(Vec<Line<'static>>),
    External(ExternalPager),
    Diagrams {
        items: Vec<super::markdown::Diagram>,
        index: usize,
        source: bool,
    },
}

pub struct ExternalPager {
    pub source: String,
    pub id: String,
    pub lines: Vec<Line<'static>>,
    pub before: usize,
    pub total: usize,
    pub pending: Option<std::sync::Arc<()>>,
    pub error: Option<String>,
}

pub struct Pager {
    pub title: String,
    pub source: PagerSource,
    /// First visible row. `usize::MAX` follows the end; drawing keeps it so
    /// while the end is shown.
    pub scroll: usize,
    pub left: u16,
    pub page: usize,
    /// The last first row there was when it was drawn.
    pub max: usize,
    pub(super) transcript_cache: super::view::TranscriptCache,
}

/// What a submitted form does with its values.
#[cfg_attr(not(feature = "local"), allow(dead_code))]
pub enum FormKind {
    Timeouts,
    /// Save an API key: the key.
    ApiKey {
        label: String,
        provider: String,
        account: Option<String>,
    },
    /// Connect a custom provider: id, base URL, API format and key.
    Custom {
        account: Option<String>,
    },
    /// Log in to a named account: provider and account name.
    Account,
}

pub struct Field {
    pub label: &'static str,
    pub value: String,
    /// The value is shown as dots.
    pub secret: bool,
}

/// A few lines of text the user types in, one field at a time.
pub struct Form {
    pub kind: FormKind,
    pub title: String,
    pub fields: Vec<Field>,
    pub focus: usize,
}

impl Form {
    /// The first empty field has the focus.
    #[cfg_attr(not(feature = "local"), allow(dead_code))]
    pub fn new(kind: FormKind, title: String, fields: Vec<Field>) -> Self {
        let focus = fields.iter().position(|f| f.value.is_empty()).unwrap_or(0);
        Self {
            kind,
            title,
            fields,
            focus,
        }
    }

    /// Returns the values when Enter on the last field submits the form.
    pub fn key(&mut self, key: KeyEvent) -> Option<Vec<String>> {
        let last = self.fields.len() - 1;
        match key.code {
            KeyCode::Enter if self.focus == last => {
                return Some(self.fields.iter().map(|f| f.value.clone()).collect());
            }
            KeyCode::Enter | KeyCode::Tab | KeyCode::Down => {
                self.focus = (self.focus + 1).min(last);
            }
            KeyCode::BackTab | KeyCode::Up => self.focus = self.focus.saturating_sub(1),
            KeyCode::Backspace => {
                self.fields[self.focus].value.pop();
            }
            KeyCode::Char(ch)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                self.fields[self.focus].value.push(ch);
            }
            _ => {}
        }
        None
    }

    /// A paste goes into the field as one line.
    pub fn paste(&mut self, text: &str) {
        self.fields[self.focus].value.push_str(text.trim());
    }
}

#[derive(Clone, Copy, Default)]
pub enum TodoField {
    #[default]
    Text,
    Phase,
    Notes,
}

/// Editing the session's todo list with `/todo`.
pub struct TodoEdit {
    pub items: Vec<TodoItem>,
    pub selected: usize,
    /// The text being typed: `None` index adds a new item.
    pub editing: Option<(Option<usize>, String)>,
    pub field: TodoField,
}

impl TodoEdit {
    pub fn new(items: &[TodoItem]) -> Self {
        Self {
            items: items.to_vec(),
            selected: 0,
            editing: None,
            field: TodoField::Text,
        }
    }

    pub fn cycle_status(&mut self) {
        let Some(item) = self.items.get_mut(self.selected) else {
            return;
        };
        item.status = match item.status.as_str() {
            "pending" => "in_progress",
            "in_progress" => "done",
            _ => "pending",
        }
        .to_owned();
    }

    pub fn move_item(&mut self, up: bool) {
        let last = self.items.len().saturating_sub(1);
        let to = if up {
            self.selected.saturating_sub(1)
        } else {
            (self.selected + 1).min(last)
        };
        if to != self.selected {
            self.items.swap(self.selected, to);
            self.selected = to;
        }
    }

    pub fn remove_selected(&mut self) {
        if self.selected < self.items.len() {
            self.items.remove(self.selected);
            self.selected = self.selected.min(self.items.len().saturating_sub(1));
        }
    }

    /// Commit the single-line text field. Returns whether the list changed.
    pub fn commit_text(&mut self) -> bool {
        let Some((index, text)) = self.editing.take() else {
            return false;
        };
        let field = std::mem::take(&mut self.field);
        if let Some(index) = index {
            let item = &mut self.items[index];
            let value = Some(text.trim().to_owned()).filter(|value| !value.is_empty());
            match field {
                TodoField::Phase => item.phase = value,
                TodoField::Notes => item.notes = value,
                TodoField::Text if value.is_none() => return false,
                TodoField::Text => item.text = text,
            }
            return true;
        }
        if text.trim().is_empty() {
            return false;
        }
        self.items.push(TodoItem {
            id: 0,
            text,
            status: "pending".to_owned(),
            phase: None,
            notes: None,
        });
        self.selected = self.items.len() - 1;
        true
    }
}

/// Editing extra capability grants when choosing `auto` permissions.
#[derive(Clone, Debug, Default)]
pub struct PermissionsEdit {
    pub network: bool,
    pub gpu: bool,
    pub writable: String,
    pub focus: usize,
}

impl PermissionsEdit {
    pub fn new(current: &Permissions) -> Self {
        let writable = current
            .writable_roots
            .as_ref()
            .map(|roots| {
                roots
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default();
        Self {
            network: current.network.unwrap_or(true),
            gpu: current.gpu.unwrap_or(true),
            writable,
            focus: 0,
        }
    }

    pub fn to_permissions(&self) -> Permissions {
        let mut permissions = Permissions::parse("auto").expect("auto preset");
        permissions.network = Some(self.network);
        permissions.gpu = Some(self.gpu);
        let roots = self
            .writable
            .split([',', ';', '，'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(std::path::PathBuf::from)
            .collect();
        permissions.writable_roots = Some(roots);
        permissions
    }

    pub fn paste(&mut self, text: &str) {
        if self.focus == 2 {
            self.writable.push_str(text.trim());
        }
    }
}

/// Viewing and managing the session's pending inbox queue with `/queue` or `Ctrl+X q`.
#[derive(Default)]
pub struct InboxView {
    pub selected: usize,
    pub selected_seq: Option<i64>,
}

pub enum JobRequest {
    List,
    Get(String),
    Read(JobsReadParams),
    Stop(String),
}

pub enum JobUpdate {
    List(Vec<JobInfo>),
    Info(Box<JobInfo>),
    Log(JobsReadResult),
}

pub struct JobLog {
    pub pager: Pager,
    pub page: usize,
    pub text: String,
    offset: Option<u64>,
    done: bool,
}

/// Persistent jobs precede the tab's transient processes and child sessions.
pub struct JobsView {
    pub jobs: Vec<JobInfo>,
    pub selected: usize,
    pub count: Cell<usize>,
    pub log: Option<JobLog>,
    pub error: Option<String>,
    next: Option<(Instant, JobRequest)>,
    pending: Option<u64>,
}

impl JobsView {
    const CHUNK: u64 = 16 * 1024;
    const MAX_LOG: usize = 64 * 1024;

    pub fn new() -> Self {
        Self {
            jobs: Vec::new(),
            selected: 0,
            count: Cell::new(0),
            log: None,
            error: None,
            next: Some((Instant::now(), JobRequest::List)),
            pending: None,
        }
    }

    fn schedule(&mut self, request: JobRequest, delay: Duration) {
        self.pending = None;
        self.next = Some((Instant::now() + delay, request));
        self.error = None;
    }

    pub fn deadline(&self) -> Option<Instant> {
        let (at, request) = self.next.as_ref()?;
        if matches!(request, JobRequest::Read(_)) && self.log.as_ref()?.pager.scroll != usize::MAX {
            return None;
        }
        Some(*at)
    }

    pub fn begin(&mut self, seq: u64) -> JobRequest {
        self.pending = Some(seq);
        self.next.take().unwrap().1
    }

    pub fn finish(&mut self, seq: u64, result: Result<JobUpdate, String>) {
        // A reply from a previous selection or a closed popup has no owner.
        if self.pending != Some(seq) {
            return;
        }
        self.pending = None;
        let mut delay = Duration::ZERO;
        match result {
            Ok(JobUpdate::List(rows)) => {
                if let Some(selected) = self.jobs.get(self.selected) {
                    self.selected = rows
                        .iter()
                        .position(|row| row.id == selected.id)
                        .unwrap_or(0);
                } else if !self.jobs.is_empty() || self.selected > 0 {
                    // Keep the same process/child row after the persistent group changes.
                    self.selected = rows.len() + (self.selected - self.jobs.len());
                }
                self.jobs = rows;
                self.schedule(JobRequest::List, Duration::from_secs(1));
                return;
            }
            Ok(JobUpdate::Info(info)) => self.jobs[self.selected] = *info,
            Ok(JobUpdate::Log(chunk)) => {
                let job = &self.jobs[self.selected];
                let log = self.log.as_mut().unwrap();
                log.offset = Some(chunk.next_offset);
                log.text.push_str(&chunk.text);
                // Keep a bounded live tail. Paused readers retain their viewport.
                if log.pager.scroll == usize::MAX && log.text.len() > Self::MAX_LOG {
                    let start = log.text.ceil_char_boundary(log.text.len() - Self::MAX_LOG);
                    log.text.drain(..start);
                }
                log.done = chunk.eof && !chunk.running;
                if job.running && !chunk.running {
                    let id = job.id.clone();
                    self.schedule(JobRequest::Get(id), Duration::ZERO);
                    return;
                }
                if chunk.eof {
                    delay = Duration::from_secs(1);
                }
            }
            Err(error) => {
                self.error = Some(error);
                return;
            }
        }
        let log = self.log.as_ref().unwrap();
        if !log.done {
            let request = JobsReadParams {
                job_id: self.jobs[self.selected].id.clone(),
                offset: log.offset.unwrap_or_default(),
                tail_bytes: log.offset.is_none().then_some(Self::CHUNK),
                limit: Some(Self::CHUNK),
                caller: None,
                origin: None,
            };
            self.schedule(JobRequest::Read(request), delay);
        }
    }

    pub fn scroll(&mut self, rows: isize) {
        if let Some(log) = &mut self.log {
            if rows < 0 {
                log.pager.up(rows.unsigned_abs());
            } else {
                log.pager.down(rows as usize);
            }
        } else {
            self.selected = self
                .selected
                .saturating_add_signed(rows.signum())
                .min(self.count.get().saturating_sub(1));
        }
    }

    pub fn key(&mut self, key: KeyEvent) -> bool {
        if let Some(log) = &mut self.log {
            let job = &self.jobs[self.selected];
            if key.code == KeyCode::Char('s') && key.modifiers.is_empty() && job.running {
                self.schedule(JobRequest::Stop(job.id.clone()), Duration::ZERO);
            } else if log.pager.key(key, log.page) {
                self.log = None;
                self.schedule(JobRequest::List, Duration::ZERO);
            }
        } else {
            match key.code {
                KeyCode::Esc | KeyCode::Char('q')
                    if !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                {
                    return true;
                }
                KeyCode::Up | KeyCode::Char('k') => self.scroll(-1),
                KeyCode::Down | KeyCode::Char('j') => self.scroll(1),
                KeyCode::Enter if self.selected < self.jobs.len() => {
                    self.log = Some(JobLog {
                        pager: Pager::new("", PagerSource::Lines(Vec::new())),
                        page: 1,
                        text: String::new(),
                        offset: None,
                        done: false,
                    });
                    self.schedule(
                        JobRequest::Get(self.jobs[self.selected].id.clone()),
                        Duration::ZERO,
                    );
                }
                _ => {}
            }
        }
        false
    }
}

pub struct BtwView {
    pub editor: Editor,
    pub scroll: usize,
    pub stick_bottom: bool,
    pub leader: bool,
    pub page: Cell<usize>,
    pub total: Cell<usize>,
    pub(super) render_cache: super::view::BtwCache,
}

impl BtwView {
    pub fn new() -> Self {
        Self {
            editor: Editor::new(),
            scroll: 0,
            stick_bottom: true,
            leader: false,
            page: Cell::new(10),
            total: Cell::new(0),
            render_cache: Default::default(),
        }
    }

    pub fn scroll_by(&mut self, rows: isize) {
        let max_scroll = self.total.get().saturating_sub(self.page.get());
        let base = if self.stick_bottom {
            max_scroll
        } else {
            self.scroll.min(max_scroll)
        };
        let next = base.saturating_add_signed(rows).min(max_scroll);
        self.scroll = next;
        self.stick_bottom = next >= max_scroll;
    }
}

impl Default for BtwView {
    fn default() -> Self {
        Self::new()
    }
}

// Ask and BtwView own the text area, which is larger than the other popups.
#[allow(clippy::large_enum_variant)]
pub enum Popup {
    Confirm(Confirm),
    Ask(Ask),
    Picker(Picker),
    Pager(Pager),
    #[cfg_attr(not(feature = "local"), allow(dead_code))]
    Form(Form),
    Todo(TodoEdit),
    Permissions(PermissionsEdit),
    Inbox(InboxView),
    Jobs(JobsView),
    Btw(BtwView),
}

impl Popup {
    /// Whether the popup takes the whole screen.
    pub fn fullscreen(&self) -> bool {
        match self {
            Self::Pager(_) | Self::Btw(_) => true,
            Self::Jobs(jobs) => jobs.log.is_some(),
            Self::Picker(picker) => {
                matches!(
                    picker.kind,
                    PickerKind::Sessions
                        | PickerKind::Palette
                        | PickerKind::Remote
                        | PickerKind::FileOutline
                        | PickerKind::FileLinks
                        | PickerKind::FileCheckboxes
                        | PickerKind::TableActions
                        | PickerKind::FileHandoff
                        | PickerKind::Sources
                )
            }
            Self::Confirm(_)
            | Self::Ask(_)
            | Self::Form(_)
            | Self::Todo(_)
            | Self::Permissions(_)
            | Self::Inbox(_) => false,
        }
    }
}

impl Picker {
    fn ensure_cache(&self) {
        let rows_len = self.rows.len();
        let rows_hash = hash_rows(&self.rows);
        {
            let cache = self.cache.borrow();
            if cache.rows_len == rows_len
                && cache.rows_hash == rows_hash
                && cache.filter == self.filter
            {
                return;
            }
        }
        let mut indices = list::rank(&self.rows, &self.filter, |row| row.search.as_str());
        let mut headings = Vec::new();
        if self.kind == PickerKind::Palette {
            let query = self.filter.trim().trim_start_matches('/');
            indices.sort_by_key(|&idx| {
                let row = &self.rows[idx];
                (
                    !row.id.trim_start_matches('/').eq_ignore_ascii_case(query),
                    !row.search
                        .split_whitespace()
                        .any(|word| word.eq_ignore_ascii_case(query)),
                )
            });
        } else {
            let mut group_order: HashMap<&str, usize> = HashMap::new();
            for group in self.rows.iter().filter_map(|row| row.group.as_deref()) {
                let next = group_order.len();
                group_order.entry(group).or_insert(next);
            }
            indices.sort_by_key(|&idx| {
                self.rows[idx]
                    .group
                    .as_deref()
                    .and_then(|group| group_order.get(group).copied())
            });
            let mut counts: HashMap<&str, usize> = HashMap::new();
            for &idx in &indices {
                if let Some(group) = self.rows[idx].group.as_deref() {
                    *counts.entry(group).or_insert(0) += 1;
                }
            }
            let mut last: Option<&str> = None;
            for (pos, &idx) in indices.iter().enumerate() {
                if let Some(group) = self.rows[idx].group.as_deref()
                    && last != Some(group)
                {
                    headings.push((pos, counts.get(group).copied().unwrap_or(0)));
                    last = Some(group);
                }
            }
        }
        let mut cache = self.cache.borrow_mut();
        cache.filter.clone_from(&self.filter);
        cache.rows_len = rows_len;
        cache.rows_hash = rows_hash;
        cache.visible = indices;
        cache.headings = headings;
    }

    /// The rows the search matches, best first; the rows of a group stay
    /// together, and the groups keep the order they have in `rows`.
    pub fn visible(&self) -> Vec<&PickerRow> {
        self.ensure_cache();
        let cache = self.cache.borrow();
        cache.visible.iter().map(|&idx| &self.rows[idx]).collect()
    }

    /// The lines to draw, and the line of the selected row.
    pub fn entries(&self) -> (Vec<Entry<'_>>, usize) {
        self.ensure_cache();
        let cache = self.cache.borrow();
        let selected = self.selected.min(cache.visible.len().saturating_sub(1));
        let mut entries = Vec::with_capacity(cache.visible.len() + cache.headings.len());
        let mut at = 0;
        let mut heading_idx = 0;
        for (index, &row_idx) in cache.visible.iter().enumerate() {
            let row = &self.rows[row_idx];
            if let Some(&(pos, count)) = cache.headings.get(heading_idx)
                && pos == index
            {
                if let Some(group) = row.group.as_deref() {
                    entries.push(Entry::Heading(group, count));
                }
                heading_idx += 1;
            }
            if index == selected {
                at = entries.len();
            }
            entries.push(Entry::Row(index, row));
        }
        (entries, at)
    }

    pub fn current(&self) -> Option<&PickerRow> {
        self.ensure_cache();
        let idx = self.cache.borrow().visible.get(self.selected).copied()?;
        self.rows.get(idx)
    }

    pub fn step(&mut self, down: bool) {
        self.ensure_cache();
        let count = self.cache.borrow().visible.len();
        self.selected = if down {
            (self.selected + 1).min(count.saturating_sub(1))
        } else {
            self.selected.saturating_sub(1)
        };
    }

    /// PgUp and PgDn: a page of lines, headings included, then the next row.
    pub fn turn(&mut self, down: bool) {
        let (entries, at) = self.entries();
        if entries.is_empty() {
            return;
        }
        let to = list::turn(at, entries.len(), self.page.get(), down);
        // The nearest row on the page `to` falls on, in the direction of
        // travel first; a page of headings only goes on to the next row.
        let page = list::page(to, entries.len(), self.page.get());
        let row = |entry: &&Entry| matches!(entry, Entry::Row(..));
        let nearest = |range: std::ops::Range<usize>| {
            let ahead = entries[to..range.end].iter().find(row);
            let behind = entries[range.start..=to].iter().rev().find(row);
            if down {
                ahead.or(behind)
            } else {
                behind.or(ahead)
            }
        };
        let found = nearest(page).or_else(|| nearest(0..entries.len()));
        if let Some(Entry::Row(index, _)) = found {
            self.selected = *index;
        }
    }

    /// Returns whether the key was an edit of the filter.
    pub fn filter_key(&mut self, key: KeyEvent) -> bool {
        match key.code {
            KeyCode::Backspace => {
                self.filter.pop();
            }
            KeyCode::Char(ch)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                self.filter.push(ch);
            }
            _ => return false,
        }
        self.selected = 0;
        true
    }
}

impl Pager {
    pub fn new(title: &str, source: PagerSource) -> Self {
        Self {
            title: title.to_owned(),
            source,
            scroll: usize::MAX,
            left: 0,
            page: 1,
            max: usize::MAX,
            transcript_cache: Default::default(),
        }
    }

    /// Returns whether the pager closes.
    pub fn key(&mut self, key: KeyEvent, page: usize) -> bool {
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => return true,
            KeyCode::Up | KeyCode::Char('k') => self.up(1),
            KeyCode::Down | KeyCode::Char('j') => self.down(1),
            KeyCode::PageUp => self.up(page),
            KeyCode::PageDown | KeyCode::Char(' ') => self.down(page),
            KeyCode::Home | KeyCode::Char('g') => self.scroll = 0,
            KeyCode::End | KeyCode::Char('G') => self.scroll = usize::MAX,
            KeyCode::Left | KeyCode::Char('h') => self.left = self.left.saturating_sub(8),
            KeyCode::Right | KeyCode::Char('l') => self.left = self.left.saturating_add(8),
            _ => {}
        }
        false
    }

    pub fn up(&mut self, rows: usize) {
        self.scroll = self.scroll.min(self.max).saturating_sub(rows);
    }

    pub fn down(&mut self, rows: usize) {
        self.scroll = self.scroll.saturating_add(rows);
    }

    pub fn at_end(&self) -> bool {
        self.scroll == usize::MAX || self.scroll >= self.max
    }
}

pub fn model_row(key: &str, search: &str, logged_in: bool, current: bool) -> PickerRow {
    let mut line = Line::from(vec![
        if logged_in {
            Span::styled("● ", theme::fg(theme::palette().ok))
        } else {
            Span::styled("○ ", theme::muted())
        },
        Span::raw(key.to_owned()),
    ]);
    if current {
        line.push_span(Span::styled("  当前", theme::fg(theme::palette().violet)));
    }
    PickerRow {
        id: key.to_owned(),
        search: search.to_owned(),
        line,
        group: None,
    }
}

pub fn trust_row(id: &str, label: &str) -> PickerRow {
    PickerRow {
        id: id.to_owned(),
        search: label.to_owned(),
        line: Line::from(label.to_owned()),
        group: None,
    }
}

pub use crate::mode::PERMISSION_PRESETS as PRESETS;

/// The Chinese name of a preset, or `sandbox <mode> · <approval>` for a pair
/// that is none of them, plus any active capability grants.
pub fn permissions_label(permissions: &Permissions) -> String {
    let mut base = match permissions.preset() {
        Some(name) => PRESETS
            .iter()
            .find(|(preset, ..)| *preset == name)
            .map_or(name, |(_, label, _)| label)
            .to_owned(),
        None => format!(
            "sandbox {} · {}",
            permissions.sandbox.as_str(),
            permissions.approval.as_str()
        ),
    };
    if permissions.sandbox != SandboxMode::Off {
        if permissions.network == Some(true) {
            base.push_str(" · 网络");
        }
        if permissions.gpu == Some(true) {
            base.push_str(" · GPU");
        }
        if let Some(roots) = &permissions.writable_roots
            && !roots.is_empty()
        {
            base.push_str(&format!(" · +{}目录", roots.len()));
        }
    }
    base
}

pub fn permissions_row(name: &str, current: bool) -> PickerRow {
    let (_, label, text) = PRESETS
        .iter()
        .find(|(preset, ..)| *preset == name)
        .expect("a preset name");
    let mark = if current { "● " } else { "○ " };
    let style = if current {
        theme::fg(theme::palette().ok)
    } else {
        theme::muted()
    };
    let mut line = Line::from(vec![
        Span::styled(mark, style),
        Span::raw(format!("{label:<6}")),
        Span::styled((*text).to_owned(), theme::muted()),
    ]);
    if current {
        line.push_span(Span::styled("  当前", theme::fg(theme::palette().violet)));
    }
    PickerRow {
        id: name.to_owned(),
        search: format!("{label} {name}"),
        line,
        group: None,
    }
}

#[cfg(feature = "local")]
pub fn provider_row(
    id: &str,
    label: &str,
    method: &str,
    logged_in: bool,
    search: &str,
) -> PickerRow {
    PickerRow {
        id: id.to_owned(),
        search: search.to_owned(),
        line: Line::from(vec![
            if logged_in {
                Span::styled("● ", theme::fg(theme::palette().ok))
            } else {
                Span::styled("○ ", theme::muted())
            },
            Span::styled(format!("{method:<7}"), theme::accent()),
            Span::raw(label.to_owned()),
        ]),
        group: None,
    }
}

/// What the session picker shows of one session.
pub struct SessionInfo {
    pub unread_count: usize,
    pub id: String,
    pub title: String,
    pub name: Option<String>,
    /// The full path; the picker groups by it.
    pub workspace: String,
    pub busy: bool,
    /// The session waits for somebody to answer a question.
    pub waiting: bool,
    pub failed: bool,
    pub pending: usize,
    pub children: usize,
    pub backend: Option<String>,
    pub backend_profile: Option<String>,
    pub archived: bool,
}

pub fn agent_profile_row(info: &crate::rpc::types::AgentProfileInfo) -> PickerRow {
    let title = info
        .name
        .as_deref()
        .filter(|s| !s.is_empty() && *s != info.id)
        .map(|name| format!("{name} ({})", info.id))
        .unwrap_or_else(|| info.id.clone());
    PickerRow {
        id: info.id.clone(),
        search: format!("{} {} {}", info.id, title, info.command),
        line: Line::from(vec![
            Span::styled(title, theme::bold()),
            Span::raw("  "),
            Span::styled(format!("acp · {}", info.command), theme::muted()),
        ]),
        group: None,
    }
}

/// A workspace as the info bar shows it: its directory name.
pub fn workspace_label(workspace: &str) -> String {
    std::path::Path::new(workspace).file_name().map_or_else(
        || workspace.to_owned(),
        |name| name.to_string_lossy().into_owned(),
    )
}

pub fn workspace_row(path: &str, sessions: usize) -> PickerRow {
    let label = workspace_label(path);
    let mut spans = vec![
        Span::styled(label.clone(), theme::bold()),
        Span::raw("  "),
        Span::styled(path.to_owned(), theme::muted()),
    ];
    if sessions > 0 {
        spans.push(Span::styled(format!("  {sessions} 会话"), theme::accent()));
    }
    PickerRow {
        id: format!("workspace:{path}"),
        search: format!("{label} {path}"),
        line: Line::from(spans),
        group: Some("工作区".to_owned()),
    }
}

pub fn remote_path_row(path: &str) -> PickerRow {
    PickerRow {
        id: format!("workspace:{path}"),
        search: path.to_owned(),
        line: Line::from(vec![
            Span::styled(path.to_owned(), theme::bold()),
            Span::styled("  直接打开此远端路径", theme::muted()),
        ]),
        group: Some("打开路径".to_owned()),
    }
}

pub fn session_row(info: &SessionInfo) -> PickerRow {
    let shown = info
        .name
        .as_deref()
        .filter(|name| !name.is_empty())
        .unwrap_or(info.title.as_str());
    let mut spans = vec![
        Span::styled(info.id.chars().take(8).collect::<String>(), theme::muted()),
        Span::raw("  "),
        Span::raw(shown.to_owned()),
    ];
    if info.backend.as_deref() == Some("acp") {
        let badge = info
            .backend_profile
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|p| format!("  [acp:{p}]"))
            .unwrap_or_else(|| "  [acp]".to_owned());
        spans.push(Span::styled(badge, theme::accent()));
    }
    if info.unread_count > 0 {
        spans.push(Span::styled(
            format!("  {} 未读", info.unread_count),
            theme::fg(theme::palette().violet),
        ));
    }
    if info.busy {
        spans.push(Span::styled("  运行中", theme::fg(theme::palette().warn)));
    }
    if info.waiting {
        spans.push(Span::styled("  等待决定", theme::fg(theme::palette().warn)));
    }
    if info.failed {
        spans.push(Span::styled("  失败", theme::fg(theme::palette().error)));
    }
    if info.pending > 0 {
        spans.push(Span::styled(
            format!("  {} 待交付", info.pending),
            theme::fg(theme::palette().violet),
        ));
    }
    if info.children > 0 {
        spans.push(Span::styled(
            format!("  ▸ {} 个子会话", info.children),
            theme::muted(),
        ));
    }
    if info.archived {
        spans.push(Span::styled("  [archived]", theme::muted()));
    }
    if !info.title.is_empty() && info.title != shown {
        spans.push(Span::styled(format!("  · {}", info.title), theme::muted()));
    }
    PickerRow {
        id: info.id.clone(),
        search: format!(
            "{} {} {}{}",
            info.name.as_deref().unwrap_or(""),
            info.title,
            workspace_label(&info.workspace),
            if info.archived { " archived" } else { "" }
        ),
        line: Line::from(spans),
        group: Some(info.workspace.clone()),
    }
}

pub fn run_row(run: &crate::rpc::types::ScheduleRun) -> PickerRow {
    let line = format!(
        "#{} {} {} · seq {} · {} · {}",
        run.id,
        run.status,
        crate::schedule::format_local(run.scheduled_at),
        run.seq,
        run.turn_id.as_deref().unwrap_or("—"),
        run.result
            .as_deref()
            .unwrap_or(&run.prompt)
            .replace('\n', " ")
    );
    PickerRow {
        id: format!("#{}", run.id),
        search: line.clone(),
        line: Line::raw(line),
        group: Some("最近运行".into()),
    }
}

pub fn schedule_row(id: &str, kind: &str, spec: &str, next_at: &str, prompt: &str) -> PickerRow {
    let short_id: String = id.chars().take(8).collect();
    let preview: String = prompt.replace('\n', " ");
    let spec_label = match kind {
        "at" => spec.to_owned(),
        _ => format!("{kind}:{spec}"),
    };
    let line = Line::from(vec![
        Span::styled(short_id, theme::muted()),
        Span::raw("  "),
        Span::styled(spec_label.clone(), theme::accent()),
        Span::styled(format!("  {next_at}  "), theme::muted()),
        Span::raw(preview.clone()),
    ]);
    PickerRow {
        id: id.to_owned(),
        search: format!("{spec_label} {preview}"),
        line,
        group: None,
    }
}

pub type ScheduleSendPreset = (
    &'static str,
    &'static str,
    Option<(crate::schedule::ScheduleKind, &'static str)>,
);

pub const SCHEDULE_SEND_PRESETS: &[ScheduleSendPreset] = &[
    (
        "at:10m",
        "10 分钟后发送 (at 10m)",
        Some((crate::schedule::ScheduleKind::At, "10m")),
    ),
    (
        "at:30m",
        "30 分钟后发送 (at 30m)",
        Some((crate::schedule::ScheduleKind::At, "30m")),
    ),
    (
        "at:1h",
        "1 小时后发送 (at 1h)",
        Some((crate::schedule::ScheduleKind::At, "1h")),
    ),
    (
        "every:30m",
        "每 30 分钟周期发送 (every 30m)",
        Some((crate::schedule::ScheduleKind::Every, "30m")),
    ),
    (
        "every:1h",
        "每 1 小时周期发送 (every 1h)",
        Some((crate::schedule::ScheduleKind::Every, "1h")),
    ),
    (
        "cron:0 9 * * 1-5",
        "工作日 09:00 周期发送 (cron 0 9 * * 1-5)",
        Some((crate::schedule::ScheduleKind::Cron, "0 9 * * 1-5")),
    ),
    ("custom", "自定义时间/周期…", None),
];

pub fn schedule_send_rows() -> Vec<PickerRow> {
    SCHEDULE_SEND_PRESETS
        .iter()
        .map(|&(id, label, _)| PickerRow {
            id: id.to_owned(),
            search: label.to_owned(),
            line: Line::raw(label),
            group: None,
        })
        .collect()
}
