use crate::{
    Provider, Result,
    cancel::Cancellation,
    check, checkpoint,
    checkpoint::PromptItem,
    config::{
        Config, Mcp as McpConfig, ModelCatalog, REASONING_EFFORTS, SessionConfig, reasoning_effort,
    },
    context, context_budget,
    context_budget::ContextStats,
    history::{History, Sink, UNKNOWN, output_text, unfinished_executions},
    mcp::Mcp,
    provider::{ProviderResponse, chat::Chat},
    refine::{self, Approver, Outcome},
    runtime,
    skills::Skills,
    undo,
};
use serde_json::{Value, json};
use std::{path::Path, time::Instant};

const MAX_MODEL_ROUNDS: usize = 64;
const MAX_EXECUTIONS: usize = 128;
const MAX_IDENTICAL_JAVASCRIPT_ERRORS: usize = 3;
fn javascript_error_signature(error: &Value) -> String {
    json!({
        "error": error.get("error"),
        "preview": error.get("preview")
    })
    .to_string()
}

/// The final text of a response, taken from its assistant messages.
fn final_text(items: &[Value]) -> String {
    items
        .iter()
        .filter(|i| i["type"] == "message" && i["role"] == "assistant")
        .filter_map(|i| i["content"].as_array())
        .flatten()
        .filter(|c| c["type"] == "output_text")
        .filter_map(|c| c["text"].as_str())
        .collect()
}

fn hit_rate(cached: u64, input: u64) -> String {
    cached
        .saturating_mul(100)
        .checked_div(input)
        .map_or_else(|| "-".into(), |percent| format!("{percent}%"))
}

fn format_cost(cost: f64) -> String {
    if cost < 0.01 {
        format!("${cost:.6}")
    } else {
        format!("${cost:.4}")
    }
}

fn format_latency(ms: u64) -> String {
    if ms < 1_000 {
        format!("{ms}ms")
    } else {
        format!("{:.2}s", ms as f64 / 1_000.0)
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Execute {
    code: String,
}

pub enum Selection {
    Model {
        name: String,
        spec: Box<crate::config::ModelSpec>,
    },
    Effort(&'static str),
}

/// Input accepted by the run entry point.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Command {
    Message(String),
    Models,
    Model(Option<String>),
    Effort(Option<String>),
    Usage,
    Reload,
    Context,
    Compact,
    Refine { global: bool },
}

impl Command {
    pub fn parse(input: &str) -> Self {
        let input = input.trim();
        match input {
            "/models" => Self::Models,
            "/model" => Self::Model(None),
            "/effort" => Self::Effort(None),
            "/usage" => Self::Usage,
            "/reload" => Self::Reload,
            "/context" => Self::Context,
            "/compact" => Self::Compact,
            "/refine" => Self::Refine { global: false },
            "/refine global" => Self::Refine { global: true },
            other if other.strip_prefix("/model ").is_some() => Self::Model(
                other
                    .strip_prefix("/model ")
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(str::to_owned),
            ),
            other if other.strip_prefix("/effort ").is_some() => Self::Effort(
                other
                    .strip_prefix("/effort ")
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(str::to_owned),
            ),
            other => Self::Message(other.to_owned()),
        }
    }

    pub fn requires_session(&self) -> bool {
        matches!(
            self,
            Self::Usage | Self::Reload | Self::Context | Self::Compact | Self::Refine { .. }
        )
    }

    pub fn selection(&self, config: &Config) -> Result<Option<Selection>> {
        match self {
            Self::Model(Some(name)) => Ok(Some(Selection::Model {
                name: name.clone(),
                spec: Box::new(config.model_spec(name)?),
            })),
            Self::Effort(Some(effort)) => {
                let effort = reasoning_effort(effort).ok_or_else(|| {
                    format!(
                        "unknown effort {effort:?}; expected one of {}",
                        REASONING_EFFORTS.join(", ")
                    )
                })?;
                Ok(Some(Selection::Effort(effort)))
            }
            _ => Ok(None),
        }
    }
}

pub fn command_report(
    command: &Command,
    config: &Config,
    session: Option<&Session>,
) -> Option<String> {
    let (model, effort) = match session {
        Some(session) => (
            session.fixed().model.name.as_deref(),
            session.fixed().model.effort.as_deref(),
        ),
        None => (config.model.as_deref(), config.effort.as_deref()),
    };
    match command {
        Command::Models => Some(config.models_report(model)),
        Command::Model(None) => Some(format!("model {}", model.unwrap_or("not configured"))),
        Command::Effort(None) => Some(Config::effort_report(effort)),
        _ => None,
    }
}

/// One conversation in one workspace, opened by a single writer at a time.
pub struct Session {
    history: History,
    fixed: SessionConfig,
    catalog: ModelCatalog,
    cancellation: Cancellation,
    project_trusted: bool,
    undo: undo::Workspace,
    mcp: Mcp,
    skills: Skills,
}

impl Session {
    fn from_history(
        history: History,
        fixed: SessionConfig,
        catalog: ModelCatalog,
        project_trusted: bool,
        mcp_config: McpConfig,
        skills: Skills,
    ) -> Result<Self> {
        let cancellation = history.cancellation().clone();
        let mut env_references = fixed.model.env_references.clone();
        env_references.extend(fixed.mcp_env_references.iter().cloned());
        let mcp = Mcp::new(
            mcp_config.clone(),
            &history.workspace,
            &fixed.execution,
            &env_references,
        )?;
        Ok(Self {
            history,
            fixed,
            catalog,
            cancellation,
            project_trusted,
            undo: undo::Workspace::default(),
            mcp,
            skills,
        })
    }

    /// Start a session with a snapshot of the entry files as they are now.
    pub fn create(config: &Config) -> Result<Self> {
        let fixed = config.session();
        let body = context::assemble(config)?.to_value();
        let history = History::create(&config.workspace, &config.state_dir, &fixed, &body, None)?;
        let skills = Skills::from_config(config);
        Self::from_history(
            history,
            fixed,
            config.model_catalog(),
            config.project_trusted,
            config.mcp.clone(),
            skills,
        )
    }

    /// Reopen a session of this workspace with its last snapshot and its
    /// fixed model, credential variable and execution options.
    pub fn resume(config: &Config, id: &str) -> Result<Self> {
        let history = History::resume(&config.workspace, &config.state_dir, id)?;
        let snapshot = history.snapshot()?;
        if !config.project_trusted && snapshot.project_trusted {
            return Err(format!(
                "session {id} was created while this project was trusted, but that trust is now \
                 revoked or unset. Reopen the project after deciding trust before resuming this session"
            )
            .into());
        }
        let mut fixed: SessionConfig = serde_json::from_str(&history.stored_config()?)?;
        if fixed.model.name.is_none() && config.model.is_some() {
            let effort = fixed.model.effort.take();
            fixed.model = config.session().model;
            if effort.is_some() {
                fixed.model.effort = effort;
            }
            history.update_config(&fixed)?;
        }
        fixed.mcp_env_references = config.mcp_env_references.clone();
        let skills = Skills::from_config(config);
        Self::from_history(
            history,
            fixed,
            config.model_catalog(),
            config.project_trusted,
            config.mcp.clone(),
            skills,
        )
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

    fn env_references(&self) -> Vec<String> {
        let mut references = self.fixed.model.env_references.clone();
        references.extend(self.fixed.mcp_env_references.iter().cloned());
        references
    }

    pub fn execute(
        &mut self,
        config: &Config,
        command: Command,
        selection: Option<Selection>,
        approver: &mut impl Approver,
        make_model: impl FnOnce(&Session) -> Result<Chat>,
    ) -> Result<String> {
        if let Some(selection) = selection {
            return self.select(selection);
        }
        if let Some(report) = command_report(&command, config, Some(self)) {
            return Ok(report);
        }
        match command {
            Command::Usage => self.usage_report(),
            Command::Reload => self.reload(config),
            Command::Context => self.context_report(),
            Command::Compact => self.compact_report(&mut make_model(self)?),
            Command::Message(text) => self.turn(&mut make_model(self)?, &text),
            Command::Refine { global } => {
                self.refine(config, &mut make_model(self)?, global, approver)
            }
            Command::Models | Command::Model(_) | Command::Effort(_) => unreachable!(),
        }
    }

    pub fn select(&mut self, selection: Selection) -> Result<String> {
        match selection {
            Selection::Model { name, spec } => {
                let spec = *spec;
                self.fixed.model.name = Some(name.clone());
                self.fixed.model.key = spec.key;
                self.fixed.model.id = spec.id;
                self.fixed.model.provider = spec.provider;
                self.fixed.model.api = spec.api;
                self.fixed.model.base_url = spec.base_url;
                self.fixed.model.api_key_env = spec.api_key_env;
                self.fixed.model.api_key_env_explicit = spec.api_key_env_explicit;
                self.fixed.model.env_references = spec.env_references;
                self.fixed.model.context_window = spec.context_window;
                self.fixed.model.reserve_output_tokens = spec.reserve_output_tokens;
                self.fixed.model.pricing = spec.pricing;
                self.history.update_config(&self.fixed)?;
                Ok(format!("model {name}"))
            }
            Selection::Effort(effort) => {
                self.fixed.model.effort = Some(effort.to_owned());
                self.history.update_config(&self.fixed)?;
                Ok(format!("effort {effort}"))
            }
        }
    }

    pub fn model(&self) -> Result<Chat> {
        let mut config = self.catalog.runtime(&self.fixed.model)?;
        let session_header = match self.fixed.model.provider.as_deref() {
            Some("opencode-go") => Some("x-opencode-session"),
            Some("minimax-code" | "minimax-code-global") => Some("x-mavis-session-id"),
            _ => None,
        };
        if let Some(header) = session_header
            && !config
                .headers
                .keys()
                .any(|key| key.eq_ignore_ascii_case(header))
        {
            config.headers.insert(header.into(), self.id().into());
        }
        Chat::new(config, self.fixed.model.effort.clone())
    }

    pub fn usage_report(&self) -> Result<String> {
        let events = self.history.usage_events()?;
        let mut requests = Vec::new();
        let mut input_tokens = Some(0u64);
        let mut cached_input_tokens = Some(0u64);
        let mut output_tokens = Some(0u64);
        let mut compactions = 0;
        let mut cost = 0.0;
        let mut unpriced = 0;
        let mut first_token_total = 0u64;
        let mut first_token_count = 0u64;
        let count = |n: Option<u64>| n.map_or_else(|| "unknown".into(), |n| n.to_string());
        let cache = |input: Option<u64>, cached: Option<u64>| match (input, cached) {
            (Some(input), Some(cached)) => format!(
                "cached {cached} ({}) · uncached {}",
                hit_rate(cached, input),
                input.saturating_sub(cached)
            ),
            _ => "cached unknown · uncached unknown".into(),
        };
        for event in events.iter().filter(|event| event.kind == "model_usage") {
            let add = |total: &mut Option<u64>, key: &str| {
                let value = event.payload[key].as_u64();
                *total = total.zip(value).map(|(sum, n)| sum + n);
                value
            };
            let input = add(&mut input_tokens, "input_tokens");
            let cached = add(&mut cached_input_tokens, "cached_input_tokens");
            let output = add(&mut output_tokens, "output_tokens");
            let purpose = event.payload["purpose"].as_str().unwrap();
            if purpose == "compact" {
                compactions += 1;
            }
            let write = event.payload["cache_creation_tokens"]
                .as_u64()
                .map(|n| format!(" · cache write {n}"))
                .unwrap_or_default();
            let request_cost = event.payload["cost_usd"].as_f64();
            if let Some(request_cost) = request_cost {
                cost += request_cost;
            } else {
                unpriced += 1;
            }
            let first_token = event.payload["first_token_ms"].as_u64();
            if let Some(first_token) = first_token {
                first_token_total = first_token_total.saturating_add(first_token);
                first_token_count += 1;
            }
            requests.push(format!(
                "request {}#{} · purpose {purpose} · model {} · input {} · {}{write} · output {} · cost {} · first token {}",
                event.turn,
                event.seq,
                event.payload["model"].as_str().unwrap_or("unknown"),
                count(input),cache(input,cached),count(output),
                request_cost.map_or_else(|| "unknown".into(), format_cost),
                first_token.map_or_else(|| "unknown".into(), format_latency),
            ));
        }

        let mut tool_total = 0u64;
        let mut tool_count = 0u64;
        for event in events
            .iter()
            .filter(|event| event.kind == "execution_finished")
        {
            if let Some(duration) = event.payload["duration_ms"].as_u64() {
                tool_total = tool_total.saturating_add(duration);
                tool_count += 1;
            }
        }

        let cost = if requests.is_empty() || (cost == 0.0 && unpriced == requests.len()) {
            "unknown".into()
        } else if unpriced == 0 {
            format_cost(cost)
        } else {
            format!("{} + {unpriced} unpriced", format_cost(cost))
        };
        let first_token = first_token_total
            .checked_div(first_token_count)
            .map_or_else(|| "unknown".into(), format_latency);
        let request_count = requests.len();
        let mut report = self.context_stats()?.report(false);
        report.push_str(&format!(
            "\nusage · {request_count} requests · {compactions} compact · input {} · {} · output {} · cost {cost} · first token {first_token} · tools {tool_count} calls / {}",
            count(input_tokens),cache(input_tokens,cached_input_tokens),count(output_tokens),
            format_latency(tool_total),
        ));
        for request in requests {
            report.push('\n');
            report.push_str(&request);
        }
        Ok(report)
    }

    pub(crate) fn cancellation(&self) -> &Cancellation {
        &self.cancellation
    }

    pub(crate) fn set_cancellation(&mut self, cancellation: Cancellation) {
        self.cancellation = cancellation.clone();
        self.history.set_cancellation(cancellation);
    }

    /// Hand every event of this session to `sink` as it is written.
    pub(crate) fn observe(&mut self, sink: Sink) {
        self.history.observe(sink);
    }

    pub fn fork(&self) -> Result<String> {
        self.history.fork()
    }

    pub fn last_reply(&self) -> Result<String> {
        self.history.db.query_row(
            "SELECT json_extract(payload,'$.text') FROM events WHERE session_id=?1 AND kind='turn_finished' ORDER BY seq DESC LIMIT 1",
            [self.id()], |row| row.get(0)
        ).map_err(|err| match err {
            rusqlite::Error::QueryReturnedNoRows => "no assistant reply to copy".into(),
            _ => err.into(),
        })
    }

    /// Show and apply the newest complete file-changing ordinary turn.
    pub fn undo(&mut self, approver: &mut impl undo::Approver) -> Result<String> {
        undo::undo(&mut self.history, approver)
    }

    /// A one-line estimate of the current input budget and compacted source.
    pub fn context_report(&self) -> Result<String> {
        self.context_stats().map(|stats| stats.report(false))
    }

    /// Compact old complete turns and report the resulting estimate.
    pub fn compact_report(&mut self, model: &mut impl Provider) -> Result<String> {
        let before = self.context_stats()?;
        let after = self.compact(model)?;
        Ok(after.report(after.estimated_tokens >= before.estimated_tokens))
    }

    /// The id the next turn of this session gets.
    pub(crate) fn next_turn(&self) -> Result<String> {
        self.history.peek_turn()
    }

    /// Re-read the entry files between turns. A new snapshot is recorded only
    /// when a path or the content changed.
    pub fn reload(&mut self, config: &Config) -> Result<String> {
        let mcp_config = config.mcp.clone();
        let mut env_references = self.fixed.model.env_references.clone();
        env_references.extend(config.mcp_env_references.iter().cloned());
        let mcp = Mcp::new(
            mcp_config.clone(),
            &self.history.workspace,
            &self.fixed.execution,
            &env_references,
        )?;
        let next = context::assemble(config)?;
        let changed = self.history.snapshot()? != next;
        if changed {
            self.history.switch_snapshot(&next.to_value())?;
        }
        self.project_trusted = config.project_trusted;
        self.fixed.mcp_env_references = config.mcp_env_references.clone();
        self.history.update_config(&self.fixed)?;
        self.skills = Skills::from_config(config);
        self.mcp = mcp;
        let id = self.history.snapshot_id()?;
        let mut report = format!(
            "snapshot {id} {}",
            if changed { "created" } else { "unchanged" }
        );
        if !config.project_trusted {
            report.push_str(
                "\nproject files disabled: project instructions, memory, skills and checks require trust",
            );
        }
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
        let snapshot = self.history.snapshot()?;
        Ok(context::report(
            &snapshot,
            config.warn_lines,
            config.warn_tokens,
        ))
    }

    pub fn context_stats(&self) -> Result<ContextStats> {
        let snapshot = self.history.snapshot()?;
        let items = self.restore()?;
        let budget = self.context_budget();
        Ok(ContextStats {
            context_window: self.fixed.model.context_window,
            reserve_output_tokens: self.fixed.model.reserve_output_tokens,
            input_budget: budget,
            estimated_tokens: context_budget::estimate(
                &snapshot.instructions(),
                &snapshot.tools(),
                &items,
            ),
            compacted_through_seq: self
                .history
                .latest_context_compact()?
                .and_then(|event| event.payload["to_seq"].as_i64()),
        })
    }

    pub fn compact(&mut self, model: &mut impl Provider) -> Result<ContextStats> {
        let snapshot = self.history.snapshot()?;
        let tools = snapshot.tools();
        let budget = self.context_budget();
        let items = self.restore()?;
        let units = checkpoint::turn_units(&items);
        if units.len() <= 1 {
            return self.context_stats();
        }
        let instructions = snapshot.instructions();
        let turn = &units[units.len() - 1].turn;
        let input = context_budget::compaction_input(&items, &instructions, &tools, budget)?;
        let response = model.respond(json!({
            "input": input,
            "instructions": instructions,
            "tools": tools,
            "tool_choice": "none",
            "store": false,
            "stream": true
        }))?;
        self.record_response_usage(&response, "compact", Some(turn))?;
        self.cancellation.check()?;
        let output = response.output;
        if output.iter().any(|item| item["type"] == "function_call") {
            return Err("compact does not run tools".into());
        }
        let summary = final_text(&output).trim().to_owned();
        if summary.is_empty() {
            return Err("compact response has no summary text".into());
        }

        let previous_from = checkpoint::previous_source_from(&items);
        let (first_from, _) = units[0].seq_range();
        let (_, source_to_seq) = units[units.len() - 2].seq_range();
        let source_from_seq = previous_from.map_or(first_from, |from| first_from.min(from));
        let Some(compacted) = context_budget::compacted_summary(
            &items,
            summary,
            &units[units.len() - 1],
            source_from_seq,
            source_to_seq,
            &instructions,
            &tools,
        ) else {
            return self.context_stats();
        };
        if compacted.estimated_after > budget {
            return Err(format!(
                "context still needs about {} tokens after compaction, exceeding the \
                 {budget}-token input budget",
                compacted.estimated_after
            )
            .into());
        }
        self.history.event_in(
            turn,
            "context_compact",
            &json!({
                "from_seq": compacted.source_from_seq,
                "to_seq": compacted.source_to_seq,
                "summary": compacted.summary,
                "tail_start_seq": compacted.tail_start_seq
            }),
        )?;
        self.context_stats()
    }

    fn context_budget(&self) -> usize {
        let model = &self.fixed.model;
        model.context_window - model.reserve_output_tokens
    }

    pub fn turn(&mut self, model: &mut impl Provider, prompt: &str) -> Result<String> {
        self.run_turn(model, prompt, true)
    }

    fn run_turn(
        &mut self,
        model: &mut impl Provider,
        prompt: &str,
        allow_delegation: bool,
    ) -> Result<String> {
        self.prepare_turn();
        self.history.begin_turn()?;
        let result = self.turn_inner(model, prompt, allow_delegation);
        self.finish_turn(result)
    }

    fn turn_inner(
        &mut self,
        model: &mut impl Provider,
        prompt: &str,
        allow_delegation: bool,
    ) -> Result<String> {
        self.mark_unknown()?;
        self.cancellation.check()?;
        let mut input = self.restore()?;
        self.cancellation.check()?;
        let user = json!({"role": "user", "content": prompt});
        self.history.event("user_message", &user)?;
        input.push(PromptItem::event(
            user,
            self.history.last_seq(),
            self.history.turn_id().to_owned(),
        ));
        let snapshot = self.history.snapshot()?;
        let env_references = self.env_references();
        // The closing check compares the workspace as it was before the model
        // was asked with the workspace as it is after the executions of this
        // turn. A project without a check is never scanned.
        let project = crate::config::project_check(&self.history.workspace, self.project_trusted)?;
        let before = project
            .as_ref()
            .map(|_| check::fingerprint(&self.history.workspace, &self.history.state));
        let text = self.converse(model, &mut input, &snapshot, allow_delegation)?;
        self.cancellation.check()?;
        let mut report = String::new();
        if let Some(settings) = &project {
            let after = check::fingerprint(&self.history.workspace, &self.history.state);
            if before.as_deref() != Some(after.as_str()) {
                let run = check::run(
                    &self.history,
                    settings,
                    &self.fixed.execution,
                    &env_references,
                )?;
                self.history.event("project_check", &run.event(1))?;
                report.push_str(&run.line());
                if !run.ok() && settings.repair_rounds == 1 {
                    // One repair round: the failure goes back to the model of
                    // this session, with its tools, in the turn that is open.
                    let feedback = json!({"role": "user", "content": run.feedback()});
                    self.history.event("user_message", &feedback)?;
                    input.push(PromptItem::event(
                        feedback,
                        self.history.last_seq(),
                        self.history.turn_id().to_owned(),
                    ));
                    self.cancellation.check()?;
                    let repair = self.converse(model, &mut input, &snapshot, allow_delegation)?;
                    self.cancellation.check()?;
                    report.push('\n');
                    report.push_str(&repair);
                    let run = check::run(
                        &self.history,
                        settings,
                        &self.fixed.execution,
                        &env_references,
                    )?;
                    self.history.event("project_check", &run.event(2))?;
                    report.push('\n');
                    report.push_str(&run.line());
                }
            }
        }
        // The record of the turn carries the text the caller is given, so a
        // reconnecting terminal shows what this turn returned.
        let mut out = text;
        if !report.is_empty() {
            out.push('\n');
            out.push_str(&report);
        }
        if let Err(error) = self.undo.finish(&mut self.history) {
            self.history.event(
                "workspace_snapshot_unavailable",
                &json!({"error": error.to_string()}),
            )?;
        }
        self.history.finish_turn(&json!({"text": out}))?;
        Ok(out)
    }

    /// One round of the conversation: ask the model, run the programs it
    /// returns and hand the results back, until it answers with text. Every
    /// record stays in the turn that is open.
    fn converse(
        &mut self,
        model: &mut impl Provider,
        input: &mut Vec<PromptItem>,
        snapshot: &context::Snapshot,
        allow_delegation: bool,
    ) -> Result<String> {
        let delegation = allow_delegation
            .then(|| Delegation::new(self))
            .transpose()?;
        let mut rounds = 0;
        let mut executions = 0;
        let mut last_failure = None;
        let mut identical_failures = 0;
        loop {
            self.cancellation.check()?;
            if rounds == MAX_MODEL_ROUNDS {
                return Err(
                    format!("model round limit reached ({MAX_MODEL_ROUNDS} per turn)").into(),
                );
            }
            rounds += 1;
            let instructions = snapshot.instructions();
            let tools = snapshot.tools();
            let request_input = context_budget::fit(
                input,
                &instructions,
                &tools,
                self.context_budget(),
                self.history.turn_id(),
            )?;
            let response = model.respond(json!({
                "input": request_input,
                "instructions": instructions,
                "tools": tools,
                "tool_choice": "auto",
                "store": false,
                "stream": true
            }))?;
            self.record_response_usage(&response, "turn", None)?;
            self.cancellation.check()?;
            let items = response.output;
            self.history.event("model_output", &json!(items))?;
            input.extend(items.iter().cloned().map(|value| {
                PromptItem::event(
                    value,
                    self.history.last_seq(),
                    self.history.turn_id().to_owned(),
                )
            }));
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
                self.cancellation.check()?;
                if executions == MAX_EXECUTIONS {
                    return Err(
                        format!("execute call limit reached ({MAX_EXECUTIONS} per turn)").into(),
                    );
                }
                executions += 1;
                if let Err(error) = self.undo.begin(&mut self.history) {
                    self.history.event(
                        "workspace_snapshot_unavailable",
                        &json!({"error": error.to_string()}),
                    )?;
                }
                let mut event = json!({
                    "execution_id": self.history.next_execution(),
                    "call_id": call_id
                });
                self.history.event("execution_started", &event)?;
                let started = Instant::now();
                let env_references = self.env_references();
                let result = runtime::execute(
                    &self.history,
                    code,
                    &self.fixed.execution,
                    &env_references,
                    &mut self.mcp,
                    &self.skills,
                    delegation.as_ref(),
                );
                event["duration_ms"] =
                    json!(u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX));
                match &result {
                    Ok(runtime::ExecutionResult::Returned(value)) => {
                        last_failure = None;
                        identical_failures = 0;
                        event["output"] = Value::String(value.to_string())
                    }
                    Ok(runtime::ExecutionResult::Threw(error)) => {
                        let failure = (code.clone(), javascript_error_signature(error));
                        if last_failure.as_ref() == Some(&failure) {
                            identical_failures += 1;
                        } else {
                            last_failure = Some(failure);
                            identical_failures = 1;
                        }
                        event["output"] = Value::String(error.to_string())
                    }
                    Err(error) => event["error"] = Value::String(error.to_string()),
                }
                self.history.event("execution_finished", &event)?;
                result?;
                if identical_failures == MAX_IDENTICAL_JAVASCRIPT_ERRORS {
                    return Err(format!(
                        "identical JavaScript error limit reached ({MAX_IDENTICAL_JAVASCRIPT_ERRORS} consecutive failures)"
                    )
                    .into());
                }
                let output = json!({
                    "type": "function_call_output",
                    "call_id": call_id,
                    "output": event["output"]
                });
                input.push(PromptItem::event(
                    output,
                    self.history.last_seq(),
                    self.history.turn_id().to_owned(),
                ));
            }
            if !calls.is_empty() {
                self.cancellation.check()?;
                continue;
            }
            let text = final_text(&items);
            if text.is_empty() {
                return Err("response has no final text or tool calls".into());
            }
            return Ok(text);
        }
    }

    /// Continue the conversation with a built-in request to tidy the project
    /// memory, or the global one. The model may only answer with a text
    /// patch: tools stay declared and tool_choice=none forbids calling them,
    /// and a call that arrives anyway is recorded and refused, never run.
    /// Every proposed file is shown as a diff and written only after the user
    /// accepts it against the text that is on disk at that moment. The
    /// snapshot is left alone, so the proposal becomes part of the prefix
    /// only after /reload or a new session.
    pub fn refine(
        &mut self,
        config: &Config,
        model: &mut impl Provider,
        global: bool,
        approver: &mut impl Approver,
    ) -> Result<String> {
        if !global && !config.project_trusted {
            return Err(
                "project memory refinement requires project trust; grant trust and reopen or reload the project"
                    .into(),
            );
        }
        self.prepare_turn();
        self.history.begin_turn()?;
        let result = self.refine_inner(config, model, global, approver);
        self.finish_turn(result)
    }

    fn refine_inner(
        &mut self,
        config: &Config,
        model: &mut impl Provider,
        global: bool,
        approver: &mut impl Approver,
    ) -> Result<String> {
        self.mark_unknown()?;
        self.cancellation.check()?;
        let snapshot = self.history.snapshot()?;
        let scope = if global { "global" } else { "project" };
        let dir = context::memory_dir(&snapshot, scope)?;
        // The workspace and the configuration directory are the trusted
        // roots; only the components below them are checked for links.
        let root = if global {
            config.config_path.parent().map(Path::to_path_buf)
        } else {
            Some(config.workspace.clone())
        }
        .unwrap_or_default();
        let hint = snapshot
            .documents
            .iter()
            .find(|doc| doc.scope == scope && doc.kind == "memory")
            .and_then(|doc| context::warning(doc, config.warn_lines, config.warn_tokens));
        let request = refine::instruction(&root, scope, &dir, hint)?;
        let mut input = self.restore()?;
        self.cancellation.check()?;
        let user = json!({"role": "user", "content": request});
        self.history.event("user_message", &user)?;
        input.push(PromptItem::event(
            user,
            self.history.last_seq(),
            self.history.turn_id().to_owned(),
        ));
        let instructions = snapshot.instructions();
        let tools = snapshot.tools();
        let request_input = context_budget::fit(
            &input,
            &instructions,
            &tools,
            self.context_budget(),
            self.history.turn_id(),
        )?;
        let response = model.respond(json!({
            "input": request_input,
            "instructions": instructions,
            "tools": tools,
            "tool_choice": "none",
            "store": false,
            "stream": true
        }))?;
        self.record_response_usage(&response, "refine", None)?;
        self.cancellation.check()?;
        let items = response.output;
        self.history.event("model_output", &json!(items))?;
        if items.iter().any(|item| item["type"] == "function_call") {
            return Err("refine does not run tools".into());
        }
        let text = final_text(&items);
        if text.is_empty() {
            return Err("refine response has no text".into());
        }
        let patches = refine::parse(&text)?;
        for patch in &patches {
            refine::target(&root, &dir, &patch.path)?;
        }
        let mut applied = Vec::new();
        let mut rejected = Vec::new();
        for patch in &patches {
            let outcome = refine::apply(&root, &dir, patch, approver, &self.cancellation)?;
            self.cancellation.check()?;
            match outcome {
                Outcome::Applied => applied.push(patch.path.clone()),
                Outcome::Rejected => rejected.push(patch.path.clone()),
                Outcome::Unchanged => {}
            }
        }
        let mut report = format!("refine {scope} memory in {}", dir.display());
        for name in &applied {
            report.push_str(&format!("\napplied {name}"));
        }
        for name in &rejected {
            report.push_str(&format!("\nrejected {name}"));
        }
        if report.lines().count() == 1 {
            report.push_str("\nnothing to write");
        }
        self.history
            .finish_turn(&json!({"text": report, "applied": applied, "rejected": rejected}))?;
        Ok(report)
    }

    fn prepare_turn(&mut self) {
        if self.cancellation.is_completed() {
            self.set_cancellation(Cancellation::new());
        }
    }

    fn record_response_usage(
        &mut self,
        response: &ProviderResponse,
        purpose: &str,
        turn: Option<&str>,
    ) -> Result<()> {
        let usage = response.usage;
        let cost = usage.and_then(|u| {
            self.fixed.model.pricing.cost(
                u.input_tokens,
                u.cached_input_tokens?,
                u.cache_creation_tokens.unwrap_or(0),
                u.output_tokens,
            )
        });
        let payload = json!({
            "model":self.fixed.model.name,
            "purpose":purpose,
            "input_tokens":usage.map(|u|u.input_tokens),
            "cached_input_tokens":usage.and_then(|u|u.cached_input_tokens),
            "cache_creation_tokens":usage.and_then(|u|u.cache_creation_tokens),
            "output_tokens":usage.map(|u|u.output_tokens),
            "cost_usd":cost,
            "first_token_ms":response.first_token_ms,
        });
        match turn {
            Some(id) => self.history.event_in(id, "model_usage", &payload),
            None => self.history.event("model_usage", &payload),
        }
    }

    fn finish_turn(&mut self, result: Result<String>) -> Result<String> {
        if self.cancellation.is_cancelled() {
            let _ = self.undo.abort(&mut self.history);
            let recorded = self
                .history
                .event("turn_cancelled", &json!({"reason": "cancelled"}));
            self.cancellation.close();
            let cleaned = self.history.processes().cleanup();
            return match (result, recorded, cleaned) {
                (_, _, Err(error)) => Err(error),
                (Err(error), _, _) => Err(error),
                (_, Err(error), _) => Err(error),
                (Ok(_), Ok(()), Ok(())) => Err("turn cancelled".into()),
            };
        }
        if result.is_err() {
            let _ = self.undo.abort(&mut self.history);
            self.cancellation.close();
            self.history.processes().cleanup()?;
        }
        result
    }

    /// Close the records of executions that started and never finished. Such
    /// an execution is never run again.
    fn mark_unknown(&mut self) -> Result<()> {
        let events = self.history.execution_events()?;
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
    fn restore(&self) -> Result<Vec<PromptItem>> {
        let boundary = self.history.latest_context_compact()?;
        let replay_from = boundary
            .as_ref()
            .map(|event| {
                event.payload["tail_start_seq"]
                    .as_i64()
                    .ok_or("context_compact has no tail_start_seq")
            })
            .transpose()?
            .unwrap_or(0);
        let mut input = Vec::new();
        if let Some(event) = &boundary {
            let summary = event.payload["summary"]
                .as_str()
                .ok_or("context_compact has no summary")?;
            input.push(crate::checkpoint::summary_item(
                summary.to_owned(),
                event.seq,
                event.payload["from_seq"]
                    .as_i64()
                    .ok_or("context_compact has no from_seq")?,
                event.payload["to_seq"]
                    .as_i64()
                    .ok_or("context_compact has no to_seq")?,
            ));
        }
        for event in self.history.restore_events(replay_from)? {
            match event.kind.as_str() {
                "user_message" => {
                    input.push(PromptItem::event(event.payload, event.seq, event.turn))
                }
                "model_output" => {
                    input.extend(
                        event
                            .payload
                            .as_array()
                            .into_iter()
                            .flatten()
                            .cloned()
                            .map(|value| PromptItem::event(value, event.seq, event.turn.clone())),
                    );
                }
                "execution_finished" => input.push(PromptItem::event(
                    json!({
                        "type": "function_call_output",
                        "call_id": event.payload["call_id"],
                        "output": output_text(&event.payload)
                    }),
                    event.seq,
                    event.turn,
                )),
                _ => {}
            }
        }
        Ok(input)
    }
}

pub(crate) struct Delegation {
    workspace: std::path::PathBuf,
    state: std::path::PathBuf,
    parent_session: String,
    fixed: SessionConfig,
    catalog: ModelCatalog,
    snapshot: Value,
    project_trusted: bool,
    mcp_config: McpConfig,
    skills: Skills,
}

impl Delegation {
    fn new(session: &Session) -> Result<Self> {
        Ok(Self {
            workspace: session.history.workspace.clone(),
            state: session.history.state.clone(),
            parent_session: session.id().to_owned(),
            fixed: session.fixed.clone(),
            catalog: session.catalog.clone(),
            snapshot: session.history.snapshot()?.to_value(),
            project_trusted: session.project_trusted,
            mcp_config: session.mcp.config().clone(),
            skills: session.skills.clone(),
        })
    }

    pub(crate) fn run(&self, prompt: &str, cancellation: &Cancellation) -> Result<String> {
        cancellation.check()?;
        let history = History::create(
            &self.workspace,
            &self.state,
            &self.fixed,
            &self.snapshot,
            Some(&self.parent_session),
        )?;
        let mut session = Session::from_history(
            history,
            self.fixed.clone(),
            self.catalog.clone(),
            self.project_trusted,
            self.mcp_config.clone(),
            self.skills.clone(),
        )?;
        let cancellation = cancellation.follow();
        session.set_cancellation(cancellation.clone());
        let mut model = session.model()?;
        model.set_cancellation(cancellation);
        session.run_turn(&mut model, prompt, false)
    }
}

pub fn run_configured(model: &mut impl Provider, config: &Config, prompt: &str) -> Result<String> {
    Session::create(config)?.turn(model, prompt)
}
