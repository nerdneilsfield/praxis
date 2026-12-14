//! `praxis exec` and the other commands that follow one turn: the frames of a
//! daemon turn, or the events of a turn run in this process, become the
//! command's output and its outcome.

use crate::{
    Result, Session, TurnOp,
    cancel::Cancellation,
    client::{self, Connection},
    config::Config,
    daemon,
    history::Event,
    refine::{Approver, accept_answer},
    undo::Approver as UndoApprover,
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::{self, IsTerminal, Write},
    path::Path,
    sync::{Arc, Mutex, mpsc},
    thread,
};

/// How a turn ended.
pub enum Outcome {
    Completed,
    Failed(String),
    Cancelled(String),
}

/// Answers the questions of `refine`, `distill` and `revert`. On a terminal it
/// asks. Without one, nothing is accepted unless `--yes` was given, and every
/// refusal is listed on standard error.
#[derive(Default)]
pub struct Confirmer {
    yes: bool,
    refused: Vec<String>,
}

impl Confirmer {
    pub fn new(yes: bool) -> Self {
        Self {
            yes,
            refused: Vec::new(),
        }
    }

    fn answer(&mut self, what: &str, detail: &str, question: &str) -> Result<bool> {
        if self.yes {
            return Ok(true);
        }
        if io::stdin().is_terminal() {
            eprintln!("{detail}");
            eprint!("{question} [y/N] ");
            io::stderr().flush()?;
            let mut answer = String::new();
            return Ok(io::stdin().read_line(&mut answer)? != 0 && accept_answer(&answer));
        }
        eprintln!("{detail}");
        eprintln!("refused {what}: standard input is not a terminal; pass --yes to accept");
        self.refused.push(what.to_owned());
        Ok(false)
    }

    fn path(&mut self, path: &str, diff: &str) -> Result<bool> {
        self.answer(path, &format!("{path}\n{diff}"), &format!("write {path}?"))
    }

    pub(crate) fn undo(&mut self, preview: &str) -> Result<bool> {
        self.answer("revert", preview.trim_end(), "undo these changes?")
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

impl Approver for Confirmer {
    fn confirm(&mut self, path: &str, diff: &str) -> Result<bool> {
        self.path(path, diff)
    }
}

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
    pub fn install() -> Result<Self> {
        let interrupt = Self::default();
        let mut signals = signal_hook::iterator::Signals::new([signal_hook::consts::SIGINT])?;
        let shared = interrupt.clone();
        thread::spawn(move || {
            for _ in signals.forever() {
                let mut state = shared.0.lock().unwrap();
                if state.0 {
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
}

/// Turns frames into output. With `json` every event goes to standard output
/// as one JSON line; otherwise only the answer does, after the turn.
pub struct Printer {
    json: bool,
    progress: bool,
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

    /// Take one frame of the turn. An `error` frame is returned as an error.
    pub fn frame(&mut self, frame: &Value) -> Result<()> {
        match frame["type"].as_str() {
            Some("error") => return Err(client::refusal(frame)),
            Some("accepted") => {
                self.session_id = frame["session_id"].as_str().unwrap_or_default().to_owned();
                self.turn_id = frame["turn_id"].as_str().map(str::to_owned);
                if self.progress {
                    eprintln!("session {}", self.session_id);
                    if let Some(turn) = &self.turn_id {
                        eprintln!("turn {turn}");
                    }
                }
                self.emit(
                    "session.started",
                    false,
                    None,
                    json!({
                        "model": frame["model"],
                        "effort": frame["effort"],
                        "created": frame["created"],
                    }),
                )?;
                self.emit("turn.started", true, None, json!({}))?;
            }
            Some("response.output_text.delta") => {
                self.emit("message.delta", true, None, json!({"text": frame["delta"]}))?;
            }
            Some("event") if frame["turn_id"].as_str() == self.turn_id.as_deref() => {
                let seq = frame["seq"].as_i64().unwrap_or_default();
                if seq > self.last_seq {
                    self.last_seq = seq;
                    self.event(
                        seq,
                        frame["kind"].as_str().unwrap_or_default(),
                        &frame["payload"],
                    )?;
                }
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
        match kind {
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
                let (language, code) = self
                    .calls
                    .get(id)
                    .cloned()
                    .unwrap_or(("bash", String::new()));
                if self.progress {
                    eprintln!("{language} $ {}", code.lines().next().unwrap_or_default());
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
                self.emit(
                    "item.completed",
                    true,
                    Some(seq),
                    json!({
                        "call_id": id,
                        "language": language,
                        "code": code,
                        "exit_code": result["exitCode"],
                        "output_id": result["outputId"],
                        "timed_out": result["timedOut"].as_bool().unwrap_or(false),
                    }),
                )?;
            }
            "model_usage" => {
                let keys = ["input_tokens", "cached_input_tokens", "output_tokens"];
                for (total, key) in self.usage.iter_mut().zip(keys) {
                    *total = total.zip(payload[key].as_u64()).map(|(sum, n)| sum + n);
                }
                self.cost = self
                    .cost
                    .zip(payload["cost_usd"].as_f64())
                    .map(|(sum, n)| sum + n);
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

/// Answer a question the turn waits for the way this terminal would: `--yes`
/// accepts, a terminal is asked, anything else refuses at once. A question
/// somebody answered first is left alone.
fn decide(state: &Path, session: &str, frame: &Value, confirm: &mut Confirmer) -> Result<()> {
    let payload = &frame["payload"];
    let accepted = confirm.path(
        payload["paths"][0].as_str().unwrap_or_default(),
        payload["diff"].as_str().unwrap_or_default(),
    )?;
    client::decide(
        state,
        session,
        payload["decision_id"].as_str().unwrap_or_default(),
        accepted,
    )?;
    Ok(())
}

/// Follow a request that is already sent until its turn ends. When the
/// connection drops first, the rest is read back with `attach`.
pub fn follow(
    mut connection: Connection,
    state: &Path,
    printer: &mut Printer,
    confirm: &mut Confirmer,
    interrupt: Option<&Interrupt>,
) -> Result<()> {
    loop {
        let mut busy = true;
        while let Some(frame) = connection.next_frame()? {
            match frame["type"].as_str() {
                Some("subscribed") => busy = frame["busy"] == true,
                Some("caught_up") if !busy => return Ok(()),
                Some("idle") => return Ok(()),
                _ => {}
            }
            printer.frame(&frame)?;
            if frame["type"] == "event" && frame["kind"] == "decision_opened" {
                decide(state, printer.session_id(), &frame, confirm)?;
            }
            if frame["type"] == "accepted"
                && let Some(interrupt) = interrupt
            {
                let state = state.to_owned();
                let session = printer.session_id().to_owned();
                let turn = printer.turn_id().map(str::to_owned);
                interrupt.arm(move || {
                    let _ = client::cancel_turn(&state, &session, turn.as_deref());
                });
            }
        }
        if printer.ended() {
            return Ok(());
        }
        if printer.session_id().is_empty() {
            return Err("the daemon closed the connection before accepting the turn".into());
        }
        connection = client::attach_connection(state, printer.session_id(), printer.last_seq)?;
    }
}

/// Run one message in this process: this process holds the session writer, so
/// other terminals can only read the committed records.
pub fn foreground(
    config: &Config,
    session: Option<&str>,
    op: TurnOp,
    printer: &mut Printer,
    confirm: &mut Confirmer,
    interrupt: Option<&Interrupt>,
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
    let cancellation: Cancellation = session.cancellation().clone();
    if let Some(interrupt) = interrupt {
        interrupt.arm(move || {
            cancellation.cancel();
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
                    let _ =
                        deltas.send(json!({"type": "response.output_text.delta", "delta": delta}));
                }));
                Ok(model)
            });
            let _ = tx.send(match outcome {
                Ok(text) => json!({"type": "result", "text": text}),
                Err(error) => json!({"type": "failed", "message": error.to_string()}),
            });
        });
        for frame in rx {
            printer.frame(&frame)?;
        }
        Ok(())
    })
}
