//! `praxis exec` and the other commands that follow one turn: the frames of a
//! daemon turn, or the events of a turn run in this process, become the
//! command's output and its outcome.

pub mod artifacts;

use crate::{
    Result, TurnOp,
    refine::{Approver, BatchAnswer, accept_answer, parse_batch_answer, visible},
    rpc::{
        client::{RpcClient, RpcClientError, RpcTarget, rpc_error},
        types::{
            DecisionAnswerParams, DecisionAnswerResult, ProgressItem, SessionIdParams,
            SessionNotification, SessionRevertResult, TurnCancelParams, TurnCancelResult,
            TurnProgress, TurnStartParams, TurnStartResult,
        },
    },
};
#[cfg(feature = "local")]
use crate::{
    Session,
    cancel::Cancellation,
    config::{Config, Permissions},
    daemon,
    history::Event,
    undo::Approver as UndoApprover,
};
use serde_json::{Value, json};
#[cfg(feature = "local")]
use std::sync::mpsc;
use std::{
    collections::HashMap,
    io::{self, IsTerminal, Write},
    path::Path,
    sync::{Arc, Mutex},
    thread,
};

/// How a turn ended.
pub enum Outcome {
    Completed,
    Failed(String),
    Cancelled(String),
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum BatchDecision {
    #[default]
    Prompt,
    AcceptAll,
    QuitAll,
}

/// Answers the questions of `refine`, `distill` and `revert`. On a terminal it
/// asks. Without one, nothing is accepted unless `--yes` was given, and every
/// refusal is listed on standard error. Escalations are asked on a terminal
/// only: `--yes` never lets a program out of the sandbox.
#[derive(Default)]
pub struct Confirmer {
    yes: bool,
    batch: BatchDecision,
    refused: Vec<String>,
    #[cfg(feature = "local")]
    approved_programs: std::collections::HashSet<(bool, String)>,
}

impl Confirmer {
    pub fn new(yes: bool) -> Self {
        Self {
            yes,
            ..Self::default()
        }
    }

    fn apply_batch_answer(&mut self, answer: BatchAnswer) -> bool {
        match answer {
            BatchAnswer::Yes => true,
            BatchAnswer::No => false,
            BatchAnswer::All => {
                self.batch = BatchDecision::AcceptAll;
                true
            }
            BatchAnswer::Quit => {
                self.batch = BatchDecision::QuitAll;
                false
            }
        }
    }

    fn decide_non_interactive(&mut self, what: &str, detail: &str) -> bool {
        if self.yes {
            return true;
        }
        show(detail);
        let s = crate::cli_style::Style::stderr();
        eprintln!(
            "{} {what}: standard input is not a terminal; pass --yes to accept",
            s.error("refused")
        );
        self.refused.push(what.to_owned());
        false
    }

    #[cfg(feature = "local")]
    fn answer(&mut self, what: &str, detail: &str, question: &str) -> Result<bool> {
        if !self.yes && io::stdin().is_terminal() {
            return ask(detail, question);
        }
        Ok(self.decide_non_interactive(what, detail))
    }

    async fn answer_async(&mut self, what: &str, detail: &str, question: &str) -> Result<bool> {
        if !self.yes && io::stdin().is_terminal() {
            return ask_async(detail.to_owned(), question.to_owned()).await;
        }
        Ok(self.decide_non_interactive(what, detail))
    }

    fn path(&mut self, path: &str, diff: &str) -> Result<bool> {
        match self.batch {
            BatchDecision::AcceptAll => return Ok(true),
            BatchDecision::QuitAll => return Ok(false),
            BatchDecision::Prompt => {}
        }
        let detail = format!("{path}\n{diff}");
        if !self.yes && io::stdin().is_terminal() {
            let answer = ask_batch(&detail, &format!("write {path}?"))?;
            return Ok(self.apply_batch_answer(answer));
        }
        Ok(self.decide_non_interactive(path, &detail))
    }

    async fn path_async(&mut self, path: &str, diff: &str) -> Result<bool> {
        match self.batch {
            BatchDecision::AcceptAll => return Ok(true),
            BatchDecision::QuitAll => return Ok(false),
            BatchDecision::Prompt => {}
        }
        let detail = format!("{path}\n{diff}");
        if !self.yes && io::stdin().is_terminal() {
            let answer = ask_batch_async(detail, format!("write {path}?")).await?;
            return Ok(self.apply_batch_answer(answer));
        }
        Ok(self.decide_non_interactive(path, &detail))
    }

    #[cfg(feature = "local")]
    pub(crate) fn undo(&mut self, preview: &str) -> Result<bool> {
        self.answer("revert", preview.trim_end(), "undo these changes?")
    }

    pub(crate) async fn undo_async(&mut self, preview: &str) -> Result<bool> {
        self.answer_async("revert", preview.trim_end(), "undo these changes?")
            .await
    }

    async fn auto_async(&mut self, summary: &str, detail: &str) -> Result<bool> {
        self.answer_async(
            "auto start",
            &format!("{summary}\n{detail}"),
            "start autonomous mode?",
        )
        .await
    }

    fn ask_outside(detail: &str) -> io::Result<(bool, bool)> {
        if !io::stdin().is_terminal() {
            eprintln!("refused escalation: standard input is not a terminal");
            return Ok((false, false));
        }
        show(detail);
        eprint!("Run outside the sandbox? [y once / s this command for this session / N] ");
        io::stderr().flush()?;
        let mut answer = String::new();
        io::stdin().read_line(&mut answer)?;
        let remember = answer.trim().eq_ignore_ascii_case("s");
        Ok((remember || accept_answer(&answer), remember))
    }

    async fn outside_async(&mut self, justification: &str, code: &str) -> Result<(bool, bool)> {
        let detail = format!("{justification}\n{code}");
        Ok(tokio::task::spawn_blocking(move || Self::ask_outside(&detail)).await??)
    }

    /// Fail when a confirmation was refused for lack of a terminal.
    pub fn finish(self) -> Result<()> {
        if self.refused.is_empty() {
            Ok(())
        } else {
            Err(format!("not confirmed: {}", self.refused.join(", ")).into())
        }
    }
}

/// Print a question's detail with control characters escaped, as the TUI does.
fn show(detail: &str) {
    for line in detail.lines() {
        eprintln!("{}", visible(line));
    }
}

/// Ask on the terminal and read a yes or a no.
fn ask_io(detail: &str, question: &str) -> io::Result<bool> {
    show(detail);
    let s = crate::cli_style::Style::stderr();
    eprint!("{} {} ", s.warn(question), s.dim("[y/N]"));
    io::stderr().flush()?;
    let mut answer = String::new();
    Ok(io::stdin().read_line(&mut answer)? != 0 && accept_answer(&answer))
}

/// Ask on the terminal for a batch file confirmation (`[y/N/a(all)/q(quit)]`).
fn ask_batch_io(detail: &str, question: &str) -> io::Result<BatchAnswer> {
    show(detail);
    let s = crate::cli_style::Style::stderr();
    eprint!("{} {} ", s.warn(question), s.dim("[y/N/a(all)/q(quit)]"));
    io::stderr().flush()?;
    let mut answer = String::new();
    if io::stdin().read_line(&mut answer)? == 0 {
        return Ok(BatchAnswer::No);
    }
    Ok(parse_batch_answer(&answer))
}

fn ask(detail: &str, question: &str) -> Result<bool> {
    Ok(ask_io(detail, question)?)
}

fn ask_batch(detail: &str, question: &str) -> Result<BatchAnswer> {
    Ok(ask_batch_io(detail, question)?)
}

async fn ask_async(detail: String, question: String) -> Result<bool> {
    Ok(tokio::task::spawn_blocking(move || ask_io(&detail, &question)).await??)
}

async fn ask_batch_async(detail: String, question: String) -> Result<BatchAnswer> {
    Ok(tokio::task::spawn_blocking(move || ask_batch_io(&detail, &question)).await??)
}

impl Approver for Confirmer {
    fn confirm(&mut self, path: &str, diff: &str) -> Result<bool> {
        self.path(path, diff)
    }

    fn escalate(&mut self, python: bool, code: &str, justification: &str) -> Result<bool> {
        let key = (python, code.to_owned());
        if self.approved_programs.contains(&key) {
            return Ok(true);
        }
        let (accepted, remember) = Self::ask_outside(&format!("{justification}\n{code}"))?;
        if remember {
            self.approved_programs.insert(key);
        }
        Ok(accepted)
    }
}

#[cfg(feature = "local")]
impl UndoApprover for Confirmer {
    fn confirm(&mut self, _paths: &[String], preview: &str) -> Result<bool> {
        self.undo(preview)
    }
}

type Cancel = Box<dyn Fn() + Send>;

/// Ctrl+C during `exec`: the first one cancels the turn, the second one gives
/// up waiting for it.
#[derive(Clone, Default)]
pub struct Interrupt(Arc<Mutex<(bool, Option<Cancel>)>>);

impl Interrupt {
    #[cfg(unix)]
    pub fn install() -> Result<Self> {
        let interrupt = Self::default();
        let mut signals = signal_hook::iterator::Signals::new([signal_hook::consts::SIGINT])?;
        let shared = interrupt.clone();
        thread::spawn(move || {
            for _ in signals.forever() {
                let mut state = shared.0.lock().unwrap();
                if state.0 {
                    crate::logging::shutdown();
                    std::process::exit(130);
                }
                state.0 = true;
                if let Some(cancel) = &state.1 {
                    cancel();
                }
            }
        });
        Ok(interrupt)
    }

    #[cfg(not(unix))]
    pub fn install() -> Result<Self> {
        let interrupt = Self::default();
        let shared = interrupt.clone();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        thread::spawn(move || {
            while rt.block_on(tokio::signal::ctrl_c()).is_ok() {
                let mut state = shared.0.lock().unwrap();
                if state.0 {
                    crate::logging::shutdown();
                    std::process::exit(130);
                }
                state.0 = true;
                if let Some(cancel) = &state.1 {
                    cancel();
                }
            }
        });
        Ok(interrupt)
    }

    /// Cancel the turn when Ctrl+C comes, or at once if it already came.
    fn arm(&self, cancel: impl Fn() + Send + 'static) {
        let mut state = self.0.lock().unwrap();
        if state.0 {
            cancel();
        }
        state.1 = Some(Box::new(cancel));
    }

    pub fn fired(&self) -> bool {
        self.0.lock().unwrap().0
    }

    fn disarm(&self) {
        self.0.lock().unwrap().1 = None;
    }
}

#[derive(Default)]
pub(crate) struct Activity {
    execution: Option<String>,
    label: Option<String>,
    retry: Option<(i64, String)>,
}

impl Activity {
    fn progress(&mut self, item: ProgressItem) {
        if item.execution_id.is_some() && item.execution_id != self.execution {
            return;
        }
        let label = visible(&item.label);
        self.label = Some(match (item.current, item.total) {
            (Some(n), Some(total)) => format!("{label} {n}/{total}"),
            _ => label,
        });
    }

    fn retry(&mut self, at: Option<i64>, attempt: u64, max: u64) {
        self.retry = at.map(|at| {
            let count = if max > 0 {
                format!("{attempt}/{max}")
            } else {
                attempt.to_string()
            };
            (at, count)
        });
    }

    pub(crate) fn restore(&mut self, snapshot: Option<Box<TurnProgress>>, turn: Option<&str>) {
        *self = Self::default();
        if let Some(view) = snapshot.filter(|v| Some(v.turn_id.as_str()) == turn) {
            self.execution = view.execution_id;
            if let Some(item) = view.progress {
                self.progress(item);
            }
            if let Some(r) = view.retry {
                self.retry(r.retry_at, r.attempt, r.max_attempts);
            }
        }
    }

    pub(crate) fn model_resumed(&mut self) {
        self.retry = None;
    }

    pub(crate) fn update(&mut self, kind: &str, payload: &Value) {
        match kind {
            "execution_started" => {
                *self = Self::default();
                self.execution = payload["execution_id"].as_str().map(str::to_owned);
            }
            "progress_updated" => {
                if let Ok(item) = serde_json::from_value(payload.clone()) {
                    self.progress(item);
                }
            }
            "model_retry" => {
                *self = Self::default();
                self.retry(
                    payload["retry_at"].as_i64(),
                    payload["attempt"].as_u64().unwrap_or_default(),
                    payload["max_attempts"].as_u64().unwrap_or_default(),
                );
            }
            "execution_finished" | "turn_started" | "turn_finished" | "turn_failed"
            | "turn_cancelled" | "model_output" | "quota_parked" => *self = Self::default(),
            _ => {}
        }
    }

    pub(crate) fn line(&self, now: i64) -> Option<String> {
        if let Some((at, count)) = &self.retry {
            let ms = at.saturating_sub(now);
            return (ms > 0).then(|| format!("重试 {count} · {}s", (ms as u64).div_ceil(1000)));
        }
        self.label.clone()
    }
}

pub(crate) fn notice_text(payload: &Value) -> String {
    format!(
        "[{}] {}",
        payload["level"].as_str().unwrap_or("info"),
        visible(payload["text"].as_str().unwrap_or_default())
    )
}

/// Turns frames into output. With `json` every event goes to standard output
/// as one JSON line; otherwise only the answer does, after the turn.
pub struct Printer {
    json: bool,
    progress: bool,
    activity: Activity,
    displayed: Option<String>,
    session_id: String,
    turn_id: Option<String>,
    last_seq: i64,
    calls: HashMap<String, (&'static str, String)>,
    usage: [Option<u64>; 3],
    cost: Option<f64>,
    text: Option<String>,
    outcome: Option<Outcome>,
}

impl Printer {
    /// `progress` writes the session, the turn and each program to standard
    /// error.
    pub fn new(json: bool, progress: bool) -> Self {
        Self {
            json,
            progress,
            activity: Activity::default(),
            displayed: None,
            session_id: String::new(),
            turn_id: None,
            last_seq: 0,
            calls: HashMap::new(),
            usage: [Some(0); 3],
            cost: Some(0.0),
            text: None,
            outcome: None,
        }
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn turn_id(&self) -> Option<&str> {
        self.turn_id.as_deref()
    }

    /// A line of progress on standard error.
    fn note(&self, text: &str) {
        if self.progress && !text.is_empty() {
            eprintln!("{text}");
        }
    }

    fn clear_display(&mut self) {
        if self.displayed.is_some() && io::stderr().is_terminal() {
            eprint!("\r\x1b[2K");
            self.displayed = None;
        }
    }

    fn refresh(&mut self) {
        if !self.progress {
            return;
        }
        let line = self.activity.line(crate::schedule::now_millis());
        if line == self.displayed {
            return;
        }
        if io::stderr().is_terminal() {
            eprint!("\r\x1b[2K{}", line.as_deref().unwrap_or_default());
        } else if let Some(text) = &line {
            self.note(text);
        }
        self.displayed = line;
    }

    fn ticking(&self) -> bool {
        self.activity.retry.is_some() && self.displayed.is_some() && io::stderr().is_terminal()
    }

    pub fn ended(&self) -> bool {
        self.outcome.is_some()
    }

    fn emit(&self, kind: &str, turn: bool, seq: Option<i64>, fields: Value) -> Result<()> {
        if !self.json {
            return Ok(());
        }
        let mut event = json!({"type": kind, "session_id": self.session_id});
        if turn {
            event["turn_id"] = json!(self.turn_id);
        }
        if let Some(seq) = seq {
            event["seq"] = json!(seq);
        }
        for (key, value) in fields.as_object().into_iter().flatten() {
            event[key] = value.clone();
        }
        writeln!(io::stdout(), "{event}")?;
        Ok(())
    }

    pub fn accepted(
        &mut self,
        session_id: &str,
        turn_id: &str,
        model: Option<&str>,
        effort: Option<&str>,
        created: bool,
    ) -> Result<()> {
        self.session_id = session_id.to_owned();
        self.turn_id = Some(turn_id.to_owned());
        if self.progress {
            let s = crate::cli_style::Style::stderr();
            eprintln!("{} {}", s.dim("session"), s.accent(&self.session_id));
            eprintln!("{} {}", s.dim("turn"), s.accent(turn_id));
        }
        self.emit(
            "session.started",
            false,
            None,
            json!({
                "model": model,
                "effort": effort,
                "created": created,
            }),
        )?;
        self.emit("turn.started", true, None, json!({}))
    }

    pub fn delta(&mut self, turn_id: Option<&str>, delta: &str) -> Result<()> {
        if turn_id.is_some_and(|id| Some(id) != self.turn_id.as_deref()) {
            return Ok(());
        }
        self.activity.model_resumed();
        self.refresh();
        self.emit("message.delta", true, None, json!({"text": delta}))
    }

    pub fn apply_event(
        &mut self,
        seq: i64,
        turn_id: &str,
        kind: &str,
        payload: &Value,
    ) -> Result<()> {
        if Some(turn_id) == self.turn_id.as_deref() && seq > self.last_seq {
            self.last_seq = seq;
            self.event(seq, kind, payload)?;
        }
        Ok(())
    }

    /// Take one frame of an in-process turn. An `error` frame is returned as an error.
    pub fn frame(&mut self, frame: &Value) -> Result<()> {
        match frame["type"].as_str() {
            Some("error") => {
                let message = frame["message"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("request failed");
                return Err(message.to_owned().into());
            }
            Some("accepted") => {
                let session_id = frame["session_id"].as_str().unwrap_or_default();
                let turn_id = frame["turn_id"].as_str().unwrap_or_default();
                self.accepted(
                    session_id,
                    turn_id,
                    frame["model"].as_str(),
                    frame["effort"].as_str(),
                    frame["created"].as_bool().unwrap_or(false),
                )?;
            }
            Some("response.reasoning_text.delta" | "response.tool_call.started") => {
                self.activity.model_resumed();
                self.refresh();
            }
            Some("response.output_text.delta") => {
                self.delta(
                    frame["turn_id"].as_str(),
                    frame["delta"].as_str().unwrap_or_default(),
                )?;
            }
            Some("event") => {
                let seq = frame["seq"].as_i64().unwrap_or_default();
                let turn_id = frame["turn_id"].as_str().unwrap_or_default();
                let kind = frame["kind"].as_str().unwrap_or_default();
                self.apply_event(seq, turn_id, kind, &frame["payload"])?;
            }
            Some("result") if self.outcome.is_none() => {
                self.text = frame["text"].as_str().map(str::to_owned);
                self.complete(None)?;
            }
            Some("failed") if self.outcome.is_none() => {
                let reason = frame["message"].as_str().unwrap_or("turn failed");
                if reason == "turn cancelled" {
                    self.outcome = Some(Outcome::Cancelled(reason.to_owned()));
                    self.emit("turn.cancelled", true, None, json!({"reason": reason}))?;
                } else {
                    self.outcome = Some(Outcome::Failed(reason.to_owned()));
                    self.emit("turn.failed", true, None, json!({"reason": reason}))?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn complete(&mut self, seq: Option<i64>) -> Result<()> {
        self.outcome = Some(Outcome::Completed);
        let usage = json!({
            "input_tokens": self.usage[0],
            "cached_input_tokens": self.usage[1],
            "output_tokens": self.usage[2],
            "cost_usd": self.cost,
        });
        self.emit(
            "turn.completed",
            true,
            seq,
            json!({"text": self.text, "usage": usage}),
        )
    }

    fn event(&mut self, seq: i64, kind: &str, payload: &Value) -> Result<()> {
        self.activity.update(kind, payload);
        if kind == "model_retry" {
            self.clear_display();
            let s = crate::cli_style::Style::stderr();
            let err_text = visible(payload["error"].as_str().unwrap_or_default());
            if !err_text.is_empty() {
                self.note(&s.warn(&err_text));
            }
            let failover = visible(payload["failover"].as_str().unwrap_or_default());
            if !failover.is_empty() {
                self.note(&s.warn(&failover));
            }
        }
        self.refresh();
        match kind {
            "session_notice" | "result_published" => {
                self.clear_display();
                let text = if kind == "result_published" {
                    let s = crate::cli_style::Style::stderr();
                    let raw = artifacts::published(payload);
                    match raw.split_once('\n') {
                        Some((head, rest)) => format!("{}\n{rest}", s.ok(&s.bold(head))),
                        None => s.ok(&s.bold(&raw)),
                    }
                } else {
                    notice_text(payload)
                };
                self.note(&text);
                self.refresh();
                self.emit(kind, true, Some(seq), payload.clone())?;
            }
            "model_retry" | "progress_updated" => {
                self.emit(kind, true, Some(seq), payload.clone())?;
            }
            "model_output" => {
                for item in payload.as_array().into_iter().flatten() {
                    if item["type"] == "function_call" {
                        let language = if item["name"] == "python" {
                            "python"
                        } else {
                            "bash"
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
                        let text: String = item["content"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter(|part| part["type"] == "output_text")
                            .filter_map(|part| part["text"].as_str())
                            .collect();
                        if !text.is_empty() {
                            self.emit("message.completed", true, Some(seq), json!({"text": text}))?;
                        }
                    }
                }
            }
            "execution_started" => {
                let id = payload["call_id"].as_str().unwrap_or_default();
                if let Some(command) = payload["command"].as_str() {
                    let language = if payload["python"] == true {
                        "python"
                    } else {
                        "bash"
                    };
                    self.calls
                        .insert(id.to_owned(), (language, command.to_owned()));
                }
                let (language, code) = self
                    .calls
                    .get(id)
                    .cloned()
                    .unwrap_or(("bash", String::new()));
                if self.progress {
                    let s = crate::cli_style::Style::stderr();
                    eprintln!(
                        "{} {}",
                        s.accent_bold(&format!("{language} $")),
                        code.lines().next().unwrap_or_default()
                    );
                }
                self.emit(
                    "item.started",
                    true,
                    Some(seq),
                    json!({"call_id": id, "language": language, "code": code}),
                )?;
            }
            "execution_finished" => {
                let id = payload["call_id"].as_str().unwrap_or_default();
                let (language, code) = self
                    .calls
                    .get(id)
                    .cloned()
                    .unwrap_or(("bash", String::new()));
                let result: Value = payload["output"]
                    .as_str()
                    .and_then(|output| serde_json::from_str(output).ok())
                    .unwrap_or(Value::Null);
                let mut item = json!({
                    "call_id": id,
                    "language": language,
                    "code": code,
                    "exit_code": result["exitCode"],
                    "output_id": result["outputId"],
                    "timed_out": result["timedOut"].as_bool().unwrap_or(false),
                });
                if let Some(error) = payload.get("error").filter(|value| !value.is_null()) {
                    item["error"] = error.clone();
                }
                if let Some(unknown) = payload.get("unknown").and_then(Value::as_bool) {
                    item["unknown"] = json!(unknown);
                }
                if let Some(duration_ms) = payload.get("duration_ms").and_then(Value::as_u64) {
                    item["duration_ms"] = json!(duration_ms);
                }
                if let Some(operations) = payload.get("operations").filter(|value| value.is_array())
                {
                    item["operations"] = operations.clone();
                }
                self.emit("item.completed", true, Some(seq), item)?;
            }
            "model_usage" => {
                let keys = ["input_tokens", "cached_input_tokens", "output_tokens"];
                for (total, key) in self.usage.iter_mut().zip(keys) {
                    if let Some(n) = payload[key].as_u64() {
                        *total = Some(total.unwrap_or(0) + n);
                    }
                }
                if let Some(n) = payload["cost_usd"].as_f64() {
                    self.cost = Some(self.cost.unwrap_or(0.0) + n);
                }
            }
            "turn_finished" => {
                self.text = payload["text"].as_str().map(str::to_owned);
                self.complete(Some(seq))?;
            }
            "turn_failed" | "turn_cancelled" => {
                let reason = payload["reason"].as_str().unwrap_or(kind).to_owned();
                if kind == "turn_failed" {
                    self.emit("turn.failed", true, Some(seq), json!({"reason": reason}))?;
                    self.outcome = Some(Outcome::Failed(reason));
                } else {
                    self.emit("turn.cancelled", true, Some(seq), json!({"reason": reason}))?;
                    self.outcome = Some(Outcome::Cancelled(reason));
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Print the answer unless events were printed, and report how the turn ended.
    pub fn finish(self) -> Result<Outcome> {
        let outcome = self.outcome.ok_or("the turn ended without a result")?;
        if let (false, Outcome::Completed, Some(text)) = (self.json, &outcome, &self.text) {
            writeln!(io::stdout(), "{text}")?;
        }
        Ok(outcome)
    }
}

async fn answer_decision(
    client: &RpcClient,
    session_id: &str,
    payload: &Value,
    confirm: &mut Confirmer,
) -> Result<()> {
    let diff = payload["diff"].as_str().unwrap_or_default();
    // Structured questions need the TUI; `exec` declines them.
    let mut remember = false;
    let accepted = match payload["kind"].as_str() {
        Some("question") => false,
        Some("escalate") => {
            let (allowed, session) = confirm
                .outside_async(payload["summary"].as_str().unwrap_or_default(), diff)
                .await?;
            remember = session;
            allowed
        }
        Some("undo") => confirm.undo_async(diff).await?,
        Some("auto") => {
            confirm
                .auto_async(payload["summary"].as_str().unwrap_or_default(), diff)
                .await?
        }
        _ => {
            confirm
                .path_async(payload["paths"][0].as_str().unwrap_or_default(), diff)
                .await?
        }
    };
    send_decision_answer(
        client,
        session_id,
        payload["decision_id"].as_str().unwrap_or_default(),
        accepted,
        remember,
    )
    .await
}

async fn send_decision_answer(
    client: &RpcClient,
    session_id: &str,
    decision_id: &str,
    accepted: bool,
    remember: bool,
) -> Result<()> {
    match client
        .request::<_, DecisionAnswerResult>(
            "decision/answer",
            DecisionAnswerParams {
                session_id: session_id.to_owned(),
                decision_id: decision_id.to_owned(),
                accepted,
                remember,
                answers: None,
                origin: None,
            },
        )
        .await
    {
        Ok(_) => Ok(()),
        Err(RpcClientError::Call(obj))
            if obj
                .data()
                .is_some_and(|d| d.get().contains("already_resolved")) =>
        {
            Ok(())
        }
        Err(err) => Err(rpc_error(err).into()),
    }
}

/// Start one turn over JSON-RPC 2.0 and follow its subscription until the turn
/// terminates, reconnecting on drop if needed.
#[allow(clippy::too_many_arguments)]
pub async fn run_turn_rpc(
    target: &RpcTarget,
    mut client: Arc<RpcClient>,
    workspace: &Path,
    session: Option<&str>,
    op: TurnOp,
    model: Option<String>,
    effort: Option<String>,
    base_url: Option<String>,
    config: Option<&Path>,
    printer: &mut Printer,
    confirm: &mut Confirmer,
    interrupt: Option<&Interrupt>,
) -> Result<()> {
    let mut sub = match session {
        Some(id) => Some(client.subscribe_session(id, 0).await.map_err(rpc_error)?),
        None => None,
    };

    let started: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                workspace: workspace.to_string_lossy().into_owned(),
                turn: op,
                session_id: session.map(str::to_owned),
                model,
                effort,
                base_url,
                config: config.map(|p| p.to_string_lossy().into_owned()),
                origin: None,
                client_msg_id: None,
                images: Vec::new(),
            },
        )
        .await
        .map_err(rpc_error)?;

    printer.accepted(
        &started.session_id,
        &started.turn_id,
        started.model.as_deref(),
        started.effort.as_deref(),
        started.created,
    )?;

    let current_client = Arc::new(Mutex::new(Arc::clone(&client)));
    if let Some(interrupt) = interrupt {
        let cancel_client = Arc::clone(&current_client);
        let sid = started.session_id.clone();
        let tid = started.turn_id.clone();
        let rt = tokio::runtime::Handle::current();
        interrupt.arm(move || {
            let rpc = Arc::clone(&cancel_client.lock().unwrap());
            let sid = sid.clone();
            let tid = tid.clone();
            rt.spawn(async move {
                let _ = rpc
                    .request::<_, TurnCancelResult>(
                        "turn/cancel",
                        TurnCancelParams {
                            session_id: sid,
                            turn_id: Some(tid),
                            origin: None,
                        },
                    )
                    .await;
            });
        });
    }

    if sub.is_none() {
        sub = Some(
            client
                .subscribe_session(&started.session_id, 0)
                .await
                .map_err(rpc_error)?,
        );
    }

    let mut reconnected = false;
    loop {
        let stream = sub.as_mut().expect("subscription initialized");
        loop {
            let item = tokio::select! {
                item = stream.next() => item,
                _ = tokio::time::sleep(std::time::Duration::from_secs(1)), if printer.ticking() => {
                    printer.refresh();
                    continue;
                }
            };
            let Some(item) = item else { break };
            let notif = item?;
            match notif {
                SessionNotification::Delta { turn_id, delta } => {
                    printer.delta(turn_id.as_deref(), &delta)?;
                }
                SessionNotification::ReasoningDelta { turn_id, .. }
                | SessionNotification::ToolCallStarted { turn_id } => {
                    if turn_id.is_none() || turn_id == printer.turn_id {
                        printer.activity.model_resumed();
                        printer.refresh();
                    }
                }
                SessionNotification::Event {
                    seq,
                    turn_id,
                    kind,
                    payload,
                    ..
                } => {
                    let is_target = turn_id == started.turn_id;
                    let is_new = seq > printer.last_seq;
                    printer.apply_event(seq, &turn_id, &kind, &payload)?;
                    if is_target && is_new && kind == "decision_opened" {
                        answer_decision(&client, &started.session_id, &payload, confirm).await?;
                    }
                    if printer.ended() {
                        if let Some(interrupt) = interrupt {
                            interrupt.disarm();
                        }
                        return Ok(());
                    }
                }
                SessionNotification::State {
                    caught_up: true,
                    busy: false,
                    ..
                } if reconnected => {
                    if let Some(interrupt) = interrupt {
                        interrupt.disarm();
                    }
                    return Ok(());
                }
                SessionNotification::State {
                    caught_up: true,
                    progress,
                    turn_id,
                    ..
                } if turn_id == printer.turn_id => {
                    printer.activity.restore(progress, turn_id.as_deref());
                    printer.refresh();
                }
                SessionNotification::State { .. } => {}
            }
        }
        if printer.ended() {
            if let Some(interrupt) = interrupt {
                interrupt.disarm();
            }
            return Ok(());
        }
        printer.clear_display();
        printer.activity = Activity::default();
        reconnected = true;
        client = Arc::new(target.connect_required(true, "praxis-exec").await?);
        *current_client.lock().unwrap() = Arc::clone(&client);
        if interrupt.is_some_and(Interrupt::fired) {
            let _ = client
                .request::<_, TurnCancelResult>(
                    "turn/cancel",
                    TurnCancelParams {
                        session_id: started.session_id.clone(),
                        turn_id: Some(started.turn_id.clone()),
                        origin: None,
                    },
                )
                .await;
        }
        sub = Some(
            client
                .subscribe_session(&started.session_id, printer.last_seq)
                .await
                .map_err(rpc_error)?,
        );
    }
}

/// Attach to one session and stream committed events & live deltas as JSON lines.
pub async fn attach_rpc(
    target: &RpcTarget,
    mut client: Arc<RpcClient>,
    session_id: &str,
    after: i64,
) -> Result<()> {
    let mut last_seq = after;
    loop {
        let mut sub = client
            .subscribe_session(session_id, last_seq)
            .await
            .map_err(rpc_error)?;
        while let Some(item) = sub.next().await {
            let notif = item?;
            match notif {
                SessionNotification::State {
                    caught_up: true,
                    busy: false,
                    ..
                } => return Ok(()),
                SessionNotification::State { .. } => {}
                SessionNotification::Delta { turn_id, delta } => {
                    let mut line = json!({
                        "type": "response.output_text.delta",
                        "delta": delta,
                    });
                    if let Some(turn_id) = turn_id {
                        line["turn_id"] = json!(turn_id);
                    }
                    writeln!(io::stdout(), "{line}")?;
                }
                SessionNotification::ToolCallStarted { turn_id } => {
                    let mut line = json!({"type": "response.tool_call.started"});
                    if let Some(turn_id) = turn_id {
                        line["turn_id"] = json!(turn_id);
                    }
                    writeln!(io::stdout(), "{line}")?;
                }
                SessionNotification::ReasoningDelta { turn_id, delta } => {
                    let mut line = json!({
                        "type": "response.reasoning_text.delta",
                        "delta": delta,
                    });
                    if let Some(turn_id) = turn_id {
                        line["turn_id"] = json!(turn_id);
                    }
                    writeln!(io::stdout(), "{line}")?;
                }
                SessionNotification::Event {
                    seq,
                    cursor,
                    turn_id,
                    kind,
                    payload,
                    ..
                } => {
                    if seq <= last_seq {
                        continue;
                    }
                    last_seq = seq;
                    let line = json!({
                        "type": "event",
                        "seq": seq,
                        "cursor": cursor,
                        "turn_id": turn_id,
                        "kind": kind,
                        "payload": payload,
                    });
                    writeln!(io::stdout(), "{line}")?;
                    io::stdout().flush()?;
                }
            }
        }
        client = Arc::new(target.connect_required(true, "praxis-attach").await?);
    }
}

/// Revert the last turn of a session over JSON-RPC, answering the undo decision.
pub async fn revert_rpc(
    client: &RpcClient,
    session_id: &str,
    workspace: Option<&Path>,
    config: Option<&Path>,
    confirm: &mut Confirmer,
) -> Result<String> {
    let show: Value = client
        .request(
            "session/show",
            SessionIdParams {
                session_id: session_id.to_owned(),
                workspace: workspace.map(|p| p.to_string_lossy().into_owned()),
                config: config.map(|p| p.to_string_lossy().into_owned()),
                origin: None,
            },
        )
        .await
        .map_err(rpc_error)?;
    let last_seq = show["last_seq"].as_i64().unwrap_or_default();
    let mut sub = client
        .subscribe_session(session_id, last_seq)
        .await
        .map_err(rpc_error)?;
    let revert_fut = client.request::<_, SessionRevertResult>(
        "session/revert",
        SessionIdParams {
            session_id: session_id.to_owned(),
            workspace: workspace.map(|p| p.to_string_lossy().into_owned()),
            config: config.map(|p| p.to_string_lossy().into_owned()),
            origin: None,
        },
    );
    tokio::pin!(revert_fut);
    let mut last_seq = last_seq;
    loop {
        tokio::select! {
            result = &mut revert_fut => {
                return Ok(result.map_err(rpc_error)?.text);
            }
            notif = sub.next() => match notif {
                Some(Ok(SessionNotification::Event {
                    seq, kind, payload, ..
                })) if seq > last_seq => {
                    last_seq = seq;
                    if kind == "decision_opened" {
                        let accepted = confirm
                            .undo_async(payload["diff"].as_str().unwrap_or_default())
                            .await?;
                        send_decision_answer(
                            client,
                            session_id,
                            payload["decision_id"].as_str().unwrap_or_default(),
                            accepted,
                            false,
                        )
                        .await?;
                    }
                }
                Some(Ok(_)) => {}
                Some(Err(err)) => return Err(err.into()),
                None => {
                    return match tokio::time::timeout(
                        std::time::Duration::from_secs(2),
                        &mut revert_fut,
                    )
                    .await
                    {
                        Ok(result) => Ok(result.map_err(rpc_error)?.text),
                        Err(_) => {
                            Err("session subscription closed before revert finished".into())
                        }
                    };
                }
            }
        }
    }
}

#[cfg(feature = "local")]
/// Run one message in this process: this process holds the session writer, so
/// other terminals can only read the committed records.
pub fn foreground(
    config: &Config,
    session: Option<&str>,
    op: TurnOp,
    printer: &mut Printer,
    confirm: &mut Confirmer,
    interrupt: Option<&Interrupt>,
    permissions: Option<Permissions>,
) -> Result<()> {
    op.check()?;
    let created = session.is_none();
    let mut session = match session {
        Some(id) => Session::resume(config, id)?,
        None => Session::create(config)?,
    };
    let (tx, rx) = mpsc::channel::<Value>();
    let events = tx.clone();
    session.observe(Box::new(move |event: &Event| {
        let _ = events.send(daemon::event_frame(event));
    }));
    if created && let Some(permissions) = permissions {
        session.run_control(config, permissions.into())?;
    }
    let cancellation: Cancellation = session.cancellation().clone();
    if let Some(interrupt) = interrupt {
        let cancel = cancellation.clone();
        interrupt.arm(move || {
            cancel.cancel();
        });
    }
    printer.frame(&json!({
        "type": "accepted",
        "session_id": session.id(),
        "turn_id": session.next_turn()?,
        "model": session.fixed().model.name,
        "effort": session.fixed().model.effort,
        "created": created,
    }))?;
    if created {
        printer.note(&session.report()?);
    }
    thread::scope(|scope| -> Result<()> {
        let deltas = tx.clone();
        scope.spawn(move || {
            let outcome = session.run_turn_op(config, op, confirm, |session| {
                let mut model = session.model()?;
                model.set_cancellation(session.cancellation().clone());
                model.set_delta_sink(Box::new(move |delta| {
                    let (kind, delta) = delta.frame();
                    let _ = deltas.send(json!({"type": kind, "delta": delta}));
                }));
                Ok(model)
            });
            let _ = tx.send(match outcome {
                Ok(text) => json!({"type": "result", "text": text}),
                Err(error) => json!({"type": "failed", "message": error.to_string()}),
            });
        });
        loop {
            let frame = if printer.ticking() {
                match rx.recv_timeout(std::time::Duration::from_secs(1)) {
                    Ok(frame) => frame,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        printer.refresh();
                        continue;
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            } else if let Ok(frame) = rx.recv() {
                frame
            } else {
                break;
            };

            if let Err(err) = printer.frame(&frame) {
                cancellation.cancel();
                return Err(err);
            }
        }
        Ok(())
    })
}

#[test]
fn progress_replay_printer() -> Result<()> {
    let mut printer = Printer::new(false, true);
    printer.accepted("s", "t", None, None, false)?;
    for _ in 0..2 {
        printer.apply_event(1, "t", "model_usage", &json!({"input_tokens":8}))?;
        printer.apply_event(2, "t", "session_notice", &json!({"text":"ready"}))?;
        printer.apply_event(
            3,
            "t",
            "progress_updated",
            &json!({"label":"scan","current":1,"total":4,"updated_at":1}),
        )?;
    }
    assert_eq!(printer.usage[0], Some(8));
    assert_eq!(printer.displayed.as_deref(), Some("scan 1/4"));
    printer.apply_event(4, "t", "model_retry", &json!({"attempt":2,"max_attempts":3,"retry_at":crate::schedule::now_millis()+5000,"error":"429"}))?;
    assert!(
        printer
            .displayed
            .as_deref()
            .unwrap()
            .starts_with("重试 2/3")
    );
    printer.apply_event(5, "t", "turn_cancelled", &json!({}))?;
    assert_eq!(printer.displayed, None);
    Ok(())
}

#[test]
fn model_usage_preserves_prior_totals_when_later_event_omits_fields() -> Result<()> {
    let mut printer = Printer::new(false, true);
    printer.accepted("s", "t", None, None, false)?;
    printer.apply_event(
        1,
        "t",
        "model_usage",
        &json!({"input_tokens": 10, "cached_input_tokens": 4, "output_tokens": 6, "cost_usd": 0.25}),
    )?;
    printer.apply_event(2, "t", "model_usage", &json!({"input_tokens": 5}))?;
    assert_eq!(printer.usage, [Some(15), Some(4), Some(6)]);
    assert_eq!(printer.cost, Some(0.25));
    Ok(())
}

#[test]
fn confirmer_batch_accept_all_and_quit_apply_to_remaining_paths() -> Result<()> {
    let mut all = Confirmer::new(false);
    assert!(!all.apply_batch_answer(BatchAnswer::No));
    assert_eq!(all.batch, BatchDecision::Prompt);
    assert!(all.apply_batch_answer(BatchAnswer::Yes));
    assert_eq!(all.batch, BatchDecision::Prompt);
    assert!(all.apply_batch_answer(BatchAnswer::All));
    assert_eq!(all.batch, BatchDecision::AcceptAll);
    assert!(all.path("second.md", "+ b")?);
    assert!(all.path("third.md", "+ c")?);

    let mut quit = Confirmer::new(false);
    assert!(!quit.apply_batch_answer(BatchAnswer::Quit));
    assert_eq!(quit.batch, BatchDecision::QuitAll);
    assert!(!quit.path("second.md", "+ b")?);
    assert!(!quit.path("third.md", "+ c")?);
    Ok(())
}
