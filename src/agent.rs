use crate::{
    Provider, Result,
    config::{Config, SessionConfig},
    context,
    history::{History, output_text, unfinished_executions},
    runtime,
};
use serde_json::{Value, json};
use std::path::Path;

const UNKNOWN: &str = "result unknown: the execution did not finish before the session ended";

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Execute {
    code: String,
}

/// Input accepted by the run entry point.
pub enum Command {
    Message(String),
    Reload,
    Refine { global: bool },
}

impl Command {
    pub fn parse(input: &str) -> Self {
        match input {
            "/reload" => Self::Reload,
            "/refine" => Self::Refine { global: false },
            "/refine global" => Self::Refine { global: true },
            other => Self::Message(other.to_owned()),
        }
    }
}

/// One conversation in one workspace, opened by a single writer at a time.
pub struct Session {
    history: History,
    fixed: SessionConfig,
}

impl Session {
    /// Start a session with a snapshot of the entry files as they are now.
    pub fn create(config: &Config) -> Result<Self> {
        let fixed = config.session();
        let body = context::assemble(config)?.to_value();
        let history = History::create(&config.workspace, &config.state_dir, &fixed, &body)?;
        Ok(Self { history, fixed })
    }

    /// Reopen a session of this workspace with its last snapshot and its
    /// fixed model, credential variable and execution options.
    pub fn resume(config: &Config, id: &str) -> Result<Self> {
        let history = History::resume(&config.workspace, &config.state_dir, id)?;
        let fixed: SessionConfig = serde_json::from_str(&history.stored_config()?)?;
        Ok(Self { history, fixed })
    }

    pub fn list(config: &Config) -> Result<Vec<String>> {
        History::list(&config.workspace, &config.state_dir)
    }

    pub fn id(&self) -> &str {
        &self.history.session
    }

    pub fn fixed(&self) -> &SessionConfig {
        &self.fixed
    }

    /// Re-read the entry files between turns. A new snapshot is recorded only
    /// when a path or the content changed.
    pub fn reload(&mut self, config: &Config) -> Result<String> {
        let next = context::assemble(config)?;
        let changed = context::parse(&self.history.snapshot()?) != next;
        if changed {
            self.history.switch_snapshot(&next.to_value())?;
        }
        let id = self.history.snapshot_id()?;
        let mut report = format!(
            "snapshot {id} {}",
            if changed { "created" } else { "unchanged" }
        );
        let stats = self.report(config)?;
        if !stats.is_empty() {
            report.push('\n');
            report.push_str(&stats);
        }
        Ok(report)
    }

    /// Line and estimated token counts of the memory entries in the snapshot
    /// this session currently uses.
    pub fn report(&self, config: &Config) -> Result<String> {
        let snapshot = context::parse(&self.history.snapshot()?);
        Ok(context::report(
            &snapshot,
            config.warn_lines,
            config.warn_tokens,
        ))
    }

    pub fn turn(&mut self, model: &mut impl Provider, prompt: &str) -> Result<String> {
        self.mark_unknown()?;
        let mut input = self.restore()?;
        self.history.begin_turn()?;
        let user = json!({"role": "user", "content": prompt});
        self.history.event("user_message", &user)?;
        input.push(user);
        let snapshot = context::parse(&self.history.snapshot()?);
        loop {
            let items = model.respond(json!({
                "input": input,
                "instructions": snapshot.instructions(),
                "tools": snapshot.tools(),
                "tool_choice": "auto",
                "store": false,
                "stream": true
            }))?;
            self.history.event("model_output", &json!(items))?;
            input.extend_from_slice(&items);
            let mut calls = Vec::new();
            for call in items.iter().filter(|i| i["type"] == "function_call") {
                if call["name"] != "execute" {
                    return Err("unknown function".into());
                }
                let call_id = call["call_id"]
                    .as_str()
                    .filter(|id| !id.is_empty())
                    .ok_or("missing call_id")?;
                let args: Execute =
                    serde_json::from_str(call["arguments"].as_str().ok_or("missing arguments")?)?;
                calls.push((call_id, args.code));
            }
            for (call_id, code) in &calls {
                let mut event = json!({
                    "execution_id": self.history.next_execution(),
                    "call_id": call_id
                });
                self.history.event("execution_started", &event)?;
                let result = runtime::execute(
                    &self.history,
                    code,
                    &self.fixed.execution,
                    &self.fixed.model.api_key_env,
                );
                match &result {
                    Ok(value) => event["output"] = Value::String(value.to_string()),
                    Err(error) => event["error"] = Value::String(error.to_string()),
                }
                self.history.event("execution_finished", &event)?;
                result?;
                input.push(json!({
                    "type": "function_call_output",
                    "call_id": call_id,
                    "output": event["output"]
                }));
            }
            if !calls.is_empty() {
                continue;
            }
            let text: String = items
                .iter()
                .filter(|i| i["type"] == "message" && i["role"] == "assistant")
                .filter_map(|i| i["content"].as_array())
                .flatten()
                .filter(|c| c["type"] == "output_text")
                .filter_map(|c| c["text"].as_str())
                .collect();
            if text.is_empty() {
                return Err("response has no final text or tool calls".into());
            }
            self.history
                .event("turn_finished", &json!({"text": text}))?;
            return Ok(text);
        }
    }

    /// Close the records of executions that started and never finished. Such
    /// an execution is never run again.
    fn mark_unknown(&mut self) -> Result<()> {
        let events = self.history.events(0, i64::MAX)?;
        for (execution_id, call_id, turn) in unfinished_executions(&events) {
            self.history.event_in(
                &turn,
                "execution_finished",
                &json!({
                    "execution_id": execution_id,
                    "call_id": call_id,
                    "unknown": true,
                    "output": UNKNOWN
                }),
            )?;
        }
        Ok(())
    }

    /// Rebuild the request input from the finished turns of this session. An
    /// unfinished turn stays in the history and is not sent again.
    fn restore(&self) -> Result<Vec<Value>> {
        let events = self.history.events(0, i64::MAX)?;
        let finished: Vec<String> = events
            .iter()
            .filter(|event| event.kind == "turn_finished")
            .map(|event| event.turn.clone())
            .collect();
        let mut input = Vec::new();
        for event in events {
            if !finished.contains(&event.turn) {
                continue;
            }
            match event.kind.as_str() {
                "user_message" => input.push(event.payload),
                "model_output" => {
                    input.extend(event.payload.as_array().into_iter().flatten().cloned());
                }
                "execution_finished" => input.push(json!({
                    "type": "function_call_output",
                    "call_id": event.payload["call_id"],
                    "output": output_text(&event.payload)
                })),
                _ => {}
            }
        }
        Ok(input)
    }
}

pub fn run_turn(
    model: &mut impl Provider,
    workspace: &Path,
    state: &Path,
    prompt: &str,
) -> Result<String> {
    let fixed = SessionConfig::default();
    let history = History::create(workspace, state, &fixed, &context::bare().to_value())?;
    Session { history, fixed }.turn(model, prompt)
}

pub fn run_configured(model: &mut impl Provider, config: &Config, prompt: &str) -> Result<String> {
    Session::create(config)?.turn(model, prompt)
}
