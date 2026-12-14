use crate::{
    Provider, Result,
    cancel::Cancellation,
    checkpoint,
    checkpoint::PromptItem,
    config::{
        Config, Mcp as McpConfig, ModelCatalog, REASONING_EFFORTS, SessionConfig, reasoning_effort,
    },
    context, context_budget,
    context_budget::ContextStats,
    history::{History, InboxEntry, Sink, UNKNOWN, output_text, unfinished_executions},
    mcp::Mcp,
    provider::{ProviderResponse, chat::Chat},
    refine::{self, Approver, Outcome},
    runtime,
    skills::Skills,
    undo,
};
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::Instant,
};

#[derive(Clone, Debug)]
pub(crate) struct InboxMessage {
    pub seq: i64,
    pub text: String,
}

pub(crate) trait Inbox: Send {
    fn drain_steers(&mut self) -> Vec<InboxMessage>;
    fn close_or_drain(&mut self) -> Vec<InboxMessage>;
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
pub(crate) struct Execute {
    #[serde(alias = "code")]
    pub command: String,
    #[serde(default)]
    pub reset: bool,
    #[serde(skip)]
    pub python: bool,
    pub timeout_ms: Option<u64>,
    #[serde(skip)]
    pub context: Value,
    #[serde(skip)]
    pub operations: Vec<Value>,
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
    Copy,
    Fork,
    Fold(Option<i64>),
    Pin(i64),
    Unpin(i64),
    Distill(String),
    Reload,
    Context,
    Compact,
    Refine { global: bool },
}

impl Command {
    /// Read one line of input. Only a known command name makes it a command;
    /// its arguments must be valid. Everything else is a message, kept as typed.
    pub fn parse(input: &str) -> Result<Self> {
        let text = input.trim();
        if text.is_empty() {
            return Err("empty message".into());
        }
        let (name, arg) = text
            .split_once(char::is_whitespace)
            .map_or((text, ""), |(name, arg)| (name, arg.trim()));
        let bare = |command| {
            if arg.is_empty() {
                Ok(command)
            } else {
                Err(format!("usage: {name}").into())
            }
        };
        let seq = |usage: &str| {
            arg.parse::<i64>()
                .ok()
                .filter(|seq| *seq >= 0)
                .ok_or_else(|| format!("usage: {usage}"))
        };
        let optional = || (!arg.is_empty()).then(|| arg.to_owned());
        match name {
            "/models" => bare(Self::Models),
            "/usage" => bare(Self::Usage),
            "/reload" => bare(Self::Reload),
            "/context" => bare(Self::Context),
            "/compact" => bare(Self::Compact),
            "/unfold" => bare(Self::Fold(Some(0))),
            "/model" => Ok(Self::Model(optional())),
            "/effort" => Ok(Self::Effort(optional())),
            "/fold" if arg.is_empty() => Ok(Self::Fold(None)),
            "/fold" => Ok(Self::Fold(Some(seq("/fold [seq]")?))),
            "/pin" => Ok(Self::Pin(seq("/pin <seq>")?)),
            "/unpin" => Ok(Self::Unpin(seq("/unpin <seq>")?)),
            "/distill" => Ok(Self::Distill(optional().ok_or("usage: /distill <goal>")?)),
            "/refine" => match arg {
                "" => Ok(Self::Refine { global: false }),
                "global" => Ok(Self::Refine { global: true }),
                _ => Err("usage: /refine [global]".into()),
            },
            _ => Ok(Self::Message(input.to_owned())),
        }
    }

    pub fn reads_session(&self) -> bool {
        matches!(self, Self::Usage | Self::Context | Self::Copy | Self::Fork)
    }

    pub fn requires_session(&self) -> bool {
        matches!(
            self,
            Self::Usage
                | Self::Copy
                | Self::Fork
                | Self::Distill(_)
                | Self::Fold(_)
                | Self::Pin(_)
                | Self::Unpin(_)
                | Self::Reload
                | Self::Context
                | Self::Compact
                | Self::Refine { .. }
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
    pub(crate) kernels: std::sync::Arc<std::sync::Mutex<runtime::Kernels>>,
    history: History,
    fixed: SessionConfig,
    catalog: ModelCatalog,
    cancellation: Cancellation,
    project_trusted: bool,
    undo: undo::Workspace,
    mcp: Mcp,
    skills: Skills,
    inbox: Option<Box<dyn Inbox>>,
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
        let env_references = fixed.env_references();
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
            kernels: Default::default(),
            inbox: None,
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
        Self::open(config, id, true)
    }

    pub fn query(config: &Config, id: &str, command: &Command) -> Result<String> {
        let view = Self::open(config, id, false)?;
        match command {
            Command::Context => view.context_report(),
            Command::Usage => view.usage_report(),
            Command::Copy => view.last_reply(),
            Command::Fork => view.fork(),
            _ => Err("expected a session query".into()),
        }
    }

    pub fn pending_messages(config: &Config, id: &str) -> Result<Vec<InboxEntry>> {
        crate::history::require_workspace(&config.workspace, &config.state_dir, id)?;
        crate::history::pending_inbox(&config.state_dir, id)
    }

    pub fn dismiss_pending(config: &Config, id: &str, seq: i64) -> Result<()> {
        let mut session = Self::resume(config, id)?;
        let pending = crate::history::pending_inbox(&config.state_dir, id)?;
        if !pending.iter().any(|entry| entry.seq == seq) {
            return Err(format!("session {id} has no pending message seq {seq}").into());
        }
        session
            .history
            .event_in("inbox", "inbox_dismissed", &json!({"source_seq": seq}))
    }

    fn open(config: &Config, id: &str, writer: bool) -> Result<Self> {
        let history = History::open(&config.workspace, &config.state_dir, id, writer)?;
        let snapshot = history.snapshot()?;
        if !config.project_trusted && snapshot.project_trusted {
            return Err(format!(
                "session {id} was created while this project was trusted, but that trust is now \
                 revoked or unset. Reopen the project after deciding trust before resuming this session"
            )
            .into());
        }
        let mut fixed: SessionConfig = serde_json::from_str(&history.stored_config()?)?;
        if writer && fixed.model.name.is_none() && config.model.is_some() {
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
            Command::Copy => self.last_reply(),
            Command::Fork => self.fork(),
            Command::Distill(goal) => self.distill(&mut make_model(self)?, &goal, approver),
            Command::Fold(seq) => self.fold(seq),
            Command::Pin(seq) => self.pin(seq, true),
            Command::Unpin(seq) => self.pin(seq, false),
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

    pub(crate) fn run_child(&mut self, prompt: &str) -> Result<String> {
        let mut model = self.model()?;
        model.set_cancellation(self.cancellation.clone());
        self.run_turn(&mut model, prompt, None, false)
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

    pub(crate) fn set_event_lock(&mut self, lock: Arc<Mutex<()>>) {
        self.history.set_event_lock(lock);
    }

    pub(crate) fn set_inbox(&mut self, inbox: Option<Box<dyn Inbox>>) {
        self.inbox = inbox;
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

    /// Restore the latest recorded workspace changes.
    pub fn undo(&mut self, approver: &mut impl undo::Approver) -> Result<String> {
        undo::undo(&mut self.history, approver)
    }

    fn folded_through(&self) -> Result<i64> {
        Ok(self.history.db.query_row(
            "SELECT COALESCE((SELECT json_extract(payload,'$.through') FROM events
             WHERE session_id=?1 AND kind IN ('context_fold','context_compact') ORDER BY seq DESC LIMIT 1),0)",
            [self.id()],
            |row| row.get(0),
        )?)
    }

    fn set_fold(&mut self, through: i64) -> Result<()> {
        let through = through.clamp(0, self.history.last_seq());
        self.history
            .event_in("context-fold", "context_fold", &json!({"through":through}))
    }

    pub fn fold(&mut self, through: Option<i64>) -> Result<String> {
        self.set_fold(through.unwrap_or(self.history.last_seq()))?;
        self.context_report()
    }

    /// Pin or unpin one user message. The event is session-level: it opens no turn.
    pub fn pin(&mut self, seq: i64, pinned: bool) -> Result<String> {
        let is_user_message: bool = self.history.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM events WHERE session_id=?1 AND seq=?2 AND kind='user_message')",
            rusqlite::params![self.id(), seq],
            |row| row.get(0),
        )?;
        if !is_user_message {
            return Err(format!("seq {seq} is not a user message of this session").into());
        }
        let kind = if pinned {
            "message_pinned"
        } else {
            "message_unpinned"
        };
        self.history
            .event_in("context-pin", kind, &json!({"source_seq":seq}))?;
        self.context_report()
    }

    /// The pinned user messages in seq order, with their text.
    fn pinned(&self) -> Result<Vec<(i64, String)>> {
        let mut statement = self.history.db.prepare(
            "SELECT kind, json_extract(payload,'$.source_seq') FROM events
             WHERE session_id=?1 AND kind IN ('message_pinned','message_unpinned') ORDER BY seq",
        )?;
        let mut seqs = std::collections::BTreeSet::new();
        for row in statement.query_map([self.id()], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })? {
            let (kind, seq) = row?;
            if kind == "message_pinned" {
                seqs.insert(seq);
            } else {
                seqs.remove(&seq);
            }
        }
        seqs.into_iter()
            .map(|seq| {
                let text = self.history.db.query_row(
                    "SELECT json_extract(payload,'$.content') FROM events WHERE session_id=?1 AND seq=?2",
                    rusqlite::params![self.id(), seq],
                    |row| row.get(0),
                )?;
                Ok((seq, text))
            })
            .collect()
    }

    fn view<'a>(&self, items: &'a [PromptItem]) -> Result<std::borrow::Cow<'a, [PromptItem]>> {
        Ok(context_budget::project(items, self.folded_through()?))
    }

    fn meter(&self, estimate: usize) -> Result<String> {
        let (cost, input, cached): (Option<f64>, Option<u64>, Option<u64>) = self.history.db.query_row(
            "SELECT CASE WHEN count(*)=count(json_extract(payload,'$.cost_usd')) THEN sum(json_extract(payload,'$.cost_usd')) END,
            sum(json_extract(payload,'$.input_tokens')),
            CASE WHEN count(*)=count(json_extract(payload,'$.cached_input_tokens')) THEN sum(json_extract(payload,'$.cached_input_tokens')) END
            FROM events WHERE (session_id=?1 OR session_id IN (SELECT id FROM sessions WHERE parent_session=?1)) AND kind='model_usage'",
            [self.id()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        let mut line = format!(
            "[Praxis meter · context ~{estimate}/{} tokens · seq {}",
            self.context_budget(),
            self.history.last_seq()
        );
        if let Some(cost) = cost {
            line.push_str(&format!(" · {}", format_cost(cost)));
        }
        if let (Some(n), Some(c)) = (input, cached) {
            line.push_str(&format!(" · cache {}", hit_rate(c, n)));
        }
        if let Some(ms) = self.fixed.execution.timeout_ms {
            line.push_str(&format!(" · execute {ms} ms"));
        }
        let folded = self.folded_through()?;
        if folded > 0 {
            line.push_str(&format!(" · folded through {folded}"));
        }
        line.push_str(&format!(
            " · live interpreters: {}]",
            self.kernels.lock().unwrap().active()
        ));
        Ok(line)
    }

    pub fn context_report(&self) -> Result<String> {
        let mut report = self.context_stats()?.report(false);
        let seq = self.folded_through()?;
        if seq > 0 {
            report.push_str(&format!(" · folded through seq {seq}"));
        }
        for (seq, text) in self.pinned()? {
            let first_line = text.lines().next().unwrap_or_default();
            report.push_str(&format!(
                "\npinned seq {seq}: {}",
                first_line.chars().take(60).collect::<String>()
            ));
        }
        Ok(report)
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
                "\nproject files disabled: project instructions, memory and skills require trust",
            );
        }
        let stats = self.report()?;
        if !stats.is_empty() {
            report.push('\n');
            report.push_str(&stats);
        }
        Ok(report)
    }

    /// Line and estimated token counts of the memory entries in the snapshot
    /// this session currently uses.
    pub fn report(&self) -> Result<String> {
        let snapshot = self.history.snapshot()?;
        Ok(context::report(&snapshot))
    }

    pub fn context_stats(&self) -> Result<ContextStats> {
        let snapshot = self.history.snapshot()?;
        let history = self.restore()?;
        let items = self.view(&history)?;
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
        let history = self.restore()?;
        let items = self.view(&history)?;
        let units = checkpoint::turn_units(&items);
        if units.len() <= 1 {
            return self.context_stats();
        }
        let instructions = snapshot.instructions();
        let turn = &units[units.len() - 1].turn;
        let input = context_budget::compaction_input(&items);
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
        if response.output_limit {
            return Err("compact response hit the output limit".into());
        }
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
        self.run_turn(model, prompt, None, true)
    }

    pub(crate) fn turn_from(
        &mut self,
        model: &mut impl Provider,
        prompt: &str,
        source_seq: Option<i64>,
    ) -> Result<String> {
        self.run_turn(model, prompt, source_seq, true)
    }

    fn run_turn(
        &mut self,
        model: &mut impl Provider,
        prompt: &str,
        source_seq: Option<i64>,
        allow_delegation: bool,
    ) -> Result<String> {
        self.prepare_turn();
        self.history.begin_turn()?;
        let result = self.turn_inner(model, prompt, source_seq, allow_delegation);
        self.finish_turn(result)
    }

    fn turn_inner(
        &mut self,
        model: &mut impl Provider,
        prompt: &str,
        source_seq: Option<i64>,
        allow_delegation: bool,
    ) -> Result<String> {
        self.mark_unknown()?;
        self.cancellation.check()?;
        let mut input = self.restore()?;
        self.cancellation.check()?;
        let mut user = json!({"role": "user", "content": prompt});
        if let Some(seq) = source_seq {
            user["source_seq"] = json!(seq);
        }
        self.history.event("user_message", &user)?;
        input.push(PromptItem::event(
            user,
            self.history.written_seq(),
            self.history.turn_id().to_owned(),
        ));
        let snapshot = self.history.snapshot()?;
        let out = self.converse(model, &mut input, &snapshot, allow_delegation)?;
        self.cancellation.check()?;
        self.save_changes()?;
        self.history.finish_turn(&json!({"text": out}))?;
        Ok(out)
    }

    fn append_steers(
        &mut self,
        input: &mut Vec<PromptItem>,
        steers: Vec<InboxMessage>,
    ) -> Result<()> {
        for message in steers {
            let user = json!({
                "role": "user",
                "content": message.text,
                "source_seq": message.seq,
            });
            self.history.event("user_message", &user)?;
            input.push(PromptItem::event(
                user,
                self.history.written_seq(),
                self.history.turn_id().to_owned(),
            ));
        }
        Ok(())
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
        loop {
            self.cancellation.check()?;
            let instructions = snapshot.instructions();
            let tools = snapshot.tools();
            let view = self.view(input)?;
            let meter = self.meter(context_budget::estimate(&instructions, &tools, &view))?;
            let request_input = context_budget::values(&view);
            let response = model.respond(json!({
                "input": request_input,
                "meter":meter,
                "instructions": instructions,
                "tools": tools,
                "tool_choice": "auto",
                "store": false,
                "stream": true
            }))?;
            self.record_response_usage(&response, "turn", None)?;
            self.cancellation.check()?;
            let items = response.output;
            if response.output_limit {
                let text: Vec<&Value> = items
                    .iter()
                    .filter(|i| i["type"] != "function_call")
                    .collect();
                if !text.is_empty() {
                    self.history.event("model_output", &json!(text))?;
                }
                return Err("output_limit".into());
            }
            let mut calls = Vec::new();
            for call in items.iter().filter(|i| i["type"] == "function_call") {
                if call["name"] != "shell" && call["name"] != "python" {
                    return Err("unknown function".into());
                }
                let call_id = call["call_id"]
                    .as_str()
                    .filter(|id| !id.is_empty())
                    .ok_or("missing call_id")?;
                let mut args: Execute =
                    serde_json::from_str(call["arguments"].as_str().ok_or("missing arguments")?)?;
                args.python = call["name"] == "python";
                calls.push((call_id, args));
            }
            self.history.event("model_output", &json!(items))?;
            let model_seq = self.history.written_seq();
            input.extend(items.iter().cloned().map(|value| {
                PromptItem::event(value, model_seq, self.history.turn_id().to_owned())
            }));
            for (call_id, program) in &mut calls {
                self.cancellation.check()?;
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
                program.context = json!({"meter":meter,"seq":self.history.last_seq()});
                program.operations.push(json!({"method":if program.python {"python"}else{"shell"},"target":program.command.lines().next().unwrap_or_default()}));
                self.history.event("execution_started", &event)?;
                let started = Instant::now();
                let result = self.kernels.lock().unwrap().execute(
                    &mut self.history,
                    program,
                    &self.fixed,
                    &mut self.mcp,
                    &self.skills,
                    delegation.as_ref(),
                );
                event["operations"] = Value::Array(std::mem::take(&mut program.operations));
                event["duration_ms"] =
                    json!(u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX));
                match &result {
                    Ok(value) => {
                        if let Some(error) = value.get("error") {
                            event["error"] = error.clone();
                        }
                        event["output"] = Value::String(value.to_string());
                    }
                    Err(error) => event["error"] = Value::String(error.to_string()),
                }
                self.history.event("execution_finished", &event)?;
                result?;
                let output = json!({
                    "type": "function_call_output",
                    "call_id": call_id,
                    "output": event["output"]
                });
                input.push(PromptItem::event(
                    output,
                    self.history.written_seq(),
                    self.history.turn_id().to_owned(),
                ));
            }
            if !calls.is_empty() {
                self.cancellation.check()?;
                if let Some(inbox) = &mut self.inbox {
                    let steers = inbox.drain_steers();
                    self.append_steers(input, steers)?;
                }
                continue;
            }
            let text = final_text(&items);
            if text.is_empty() {
                return Err("response has no final text or tool calls".into());
            }
            if let Some(inbox) = &mut self.inbox {
                let steers = inbox.close_or_drain();
                if !steers.is_empty() {
                    self.append_steers(input, steers)?;
                    continue;
                }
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
        let before = self.history.last_seq();
        let result = self.refine_inner(config, model, global, approver);
        if self.history.last_seq() == before && !self.cancellation.is_cancelled() {
            return result;
        }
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
        let request = refine::instruction(&root, scope, &dir)?;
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
        let request_input = context_budget::values(&self.view(&input)?);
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

    fn distill(
        &mut self,
        model: &mut impl Provider,
        goal: &str,
        approver: &mut impl Approver,
    ) -> Result<String> {
        self.prepare_turn();
        self.history.begin_turn()?;
        let result = (|| {
            let snapshot = self.history.snapshot()?;
            let request = json!({"role":"user","content":refine::distill_instruction(goal)});
            self.history.event("user_message", &request)?;
            let mut input = context_budget::values(&self.view(&self.restore()?)?);
            input.push(request);
            let response=model.respond(json!({"input":input,"instructions":snapshot.instructions(),"tools":snapshot.tools(),"tool_choice":"none","store":false,"stream":true}))?;
            self.record_response_usage(&response, "distill", None)?;
            self.history
                .event("model_output", &json!(response.output))?;
            let report = refine::apply_distill(
                &self.history.workspace,
                &final_text(&response.output),
                approver,
                &self.cancellation,
            )?;
            self.history.finish_turn(&json!({"text":report}))?;
            Ok(report)
        })();
        self.finish_turn(result)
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
                u.cached_input_tokens,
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

    fn save_changes(&mut self) -> Result<()> {
        if let Err(error) = self.undo.finish(&mut self.history) {
            self.history.event(
                "workspace_snapshot_unavailable",
                &json!({"error":error.to_string()}),
            )?;
        }
        Ok(())
    }

    fn finish_turn(&mut self, result: Result<String>) -> Result<String> {
        let cancelled = self.cancellation.is_cancelled();
        if cancelled || result.is_err() {
            self.cancellation.close();
            let cleanup = self.history.processes().cleanup();
            self.save_changes()?;
            if cancelled {
                self.history
                    .event("turn_cancelled", &json!({"reason":"cancelled"}))?;
            } else if let Err(error) = &result {
                self.history
                    .event("turn_failed", &json!({"reason":error.to_string()}))?;
            }
            cleanup?;
            if cancelled {
                return Err("turn cancelled".into());
            }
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

    /// Recover settled turns, pairing interrupted calls without replaying them.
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
            for (seq, text) in self
                .pinned()?
                .into_iter()
                .filter(|(seq, _)| *seq < replay_from)
            {
                input.push(PromptItem::event(
                    json!({
                        "role": "user",
                        "content": format!(
                            "Pinned user message (seq {seq}), summarized above but still in force:\n{text}"
                        ),
                    }),
                    seq,
                    "context-pin".into(),
                ));
            }
        }
        let events = self.history.restore_events(replay_from)?;
        let mut pending = Vec::<(Value, i64, String)>::new();
        for event in events {
            if pending
                .first()
                .is_some_and(|(_, _, turn)| turn != &event.turn)
            {
                Self::interrupt(&mut input, &mut pending);
            }
            match event.kind.as_str() {
                "user_message" => {
                    input.push(PromptItem::event(event.payload, event.seq, event.turn))
                }
                "model_output" => {
                    for item in event
                        .payload
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|v| v["type"] == "function_call")
                    {
                        pending.push((item["call_id"].clone(), event.seq, event.turn.clone()));
                    }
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
                "execution_finished" => {
                    pending.retain(|(id, _, _)| *id != event.payload["call_id"]);
                    input.push(PromptItem::event(
                        json!({
                            "type": "function_call_output",
                            "call_id": event.payload["call_id"],
                            "output": output_text(&event.payload)
                        }),
                        event.seq,
                        event.turn,
                    ));
                }
                _ => {}
            }
        }
        Self::interrupt(&mut input, &mut pending);
        Ok(input)
    }

    fn interrupt(input: &mut Vec<PromptItem>, pending: &mut Vec<(Value, i64, String)>) {
        for (id, seq, turn) in pending.drain(..) {
            input.push(PromptItem::event(json!({"type":"function_call_output","call_id":id,"output":"interrupted: result unknown"}),seq,turn));
        }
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

    pub(crate) fn child(
        &self,
        model: Option<String>,
        effort: Option<String>,
        cancellation: &Cancellation,
    ) -> Result<Session> {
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
        if let Some(name) = model {
            let (_, spec) = self.catalog.resolve(&name)?;
            session.select(Selection::Model {
                name,
                spec: Box::new(spec),
            })?;
        }
        if let Some(level) = effort {
            session.select(Selection::Effort(
                reasoning_effort(&level).ok_or("unknown reasoning effort")?,
            ))?;
        }
        Ok(session)
    }
}

pub fn run_configured(model: &mut impl Provider, config: &Config, prompt: &str) -> Result<String> {
    Session::create(config)?.turn(model, prompt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Options;
    use std::collections::VecDeque;

    struct Script {
        replies: VecDeque<Vec<Value>>,
        requests: Vec<Value>,
    }

    impl Provider for Script {
        fn respond(&mut self, request: Value) -> Result<ProviderResponse> {
            self.requests.push(request);
            Ok(self
                .replies
                .pop_front()
                .ok_or("unexpected model request")?
                .into())
        }
    }

    fn script(replies: impl IntoIterator<Item = Vec<Value>>) -> Script {
        Script {
            replies: replies.into_iter().collect(),
            requests: Vec::new(),
        }
    }

    fn call(id: &str, command: &str) -> Value {
        json!({"type": "function_call", "name": "shell", "call_id": id,
            "arguments": json!({"command": command}).to_string()})
    }

    fn text(text: &str) -> Value {
        json!({"type": "message", "role": "assistant",
            "content": [{"type": "output_text", "text": text}]})
    }

    fn session(root: &Path) -> Session {
        let workspace = root.join("work");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(
            root.join("config.toml"),
            "[model]\nname='local'\nbase_url='http://127.0.0.1:1/v1'\napi_key_env=''\n",
        )
        .unwrap();
        let config = Config::load(Options {
            workspace: Some(workspace),
            config: Some(root.join("config.toml")),
            state_dir: Some(root.join("state")),
            ..Default::default()
        })
        .unwrap();
        Session::create(&config).unwrap()
    }

    fn shape(request: &Value) -> Vec<String> {
        request["input"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| match item["type"].as_str() {
                Some("function_call_output") => {
                    format!("output {}", item["call_id"].as_str().unwrap())
                }
                Some("function_call") => format!("call {}", item["call_id"].as_str().unwrap()),
                Some("message") => "assistant".to_owned(),
                _ => format!("user {}", item["content"].as_str().unwrap_or_default()),
            })
            .collect()
    }

    struct Steers {
        after_calls: VecDeque<Vec<InboxMessage>>,
        before_close: VecDeque<Vec<InboxMessage>>,
    }

    impl Inbox for Steers {
        fn drain_steers(&mut self) -> Vec<InboxMessage> {
            self.after_calls.pop_front().unwrap_or_default()
        }

        fn close_or_drain(&mut self) -> Vec<InboxMessage> {
            self.before_close.pop_front().unwrap_or_default()
        }
    }

    fn steer(seq: i64, text: &str) -> InboxMessage {
        InboxMessage {
            seq,
            text: text.into(),
        }
    }

    #[test]
    fn steers_join_after_all_results_and_after_the_final_text() {
        let root = tempfile::tempdir().unwrap();
        let mut session = session(root.path());
        session.set_inbox(Some(Box::new(Steers {
            after_calls: VecDeque::from([vec![steer(7, "keep symbols")]]),
            before_close: VecDeque::from([vec![steer(9, "also exports")]]),
        })));
        let mut model = script([
            vec![call("c1", "echo a"), call("c2", "echo b")],
            vec![text("intermediate")],
            vec![text("final")],
        ]);
        assert_eq!(session.turn(&mut model, "build").unwrap(), "final");
        assert_eq!(
            shape(&model.requests[1]),
            [
                "user build",
                "call c1",
                "call c2",
                "output c1",
                "output c2",
                "user keep symbols"
            ]
        );
        assert_eq!(
            shape(&model.requests[2]),
            [
                "user build",
                "call c1",
                "call c2",
                "output c1",
                "output c2",
                "user keep symbols",
                "assistant",
                "user also exports"
            ]
        );
        let sources: Vec<i64> = session
            .history
            .events(0, 100)
            .unwrap()
            .iter()
            .filter(|event| event.kind == "user_message")
            .filter_map(|event| event.payload["source_seq"].as_i64())
            .collect();
        assert_eq!(sources, [7, 9]);
    }

    #[test]
    fn cancelling_a_call_pairs_the_calls_that_never_started() {
        let root = tempfile::tempdir().unwrap();
        let mut session = session(root.path());
        let workspace = root.path().join("work");
        let cancellation = session.cancellation().clone();
        let started = workspace.join("started");
        let watcher = std::thread::spawn({
            let started = started.clone();
            move || {
                while !started.exists() {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                cancellation.cancel();
            }
        });
        let mut model = script([vec![
            call("c1", "touch started; sleep 30"),
            call("c2", "touch second"),
        ]]);
        let error = session.turn(&mut model, "go").unwrap_err().to_string();
        watcher.join().unwrap();
        assert!(error.contains("cancelled"), "{error}");
        assert!(!workspace.join("second").exists());

        let mut model = script([vec![text("ok")]]);
        session.turn(&mut model, "next").unwrap();
        assert_eq!(
            shape(&model.requests[0]),
            [
                "user go",
                "call c1",
                "call c2",
                "output c1",
                "output c2",
                "user next"
            ]
        );
        let input = model.requests[0]["input"].as_array().unwrap();
        assert!(input[3]["output"].as_str().unwrap().contains("cancelled"));
        assert!(input[4]["output"].as_str().unwrap().contains("interrupted"));
        let started: i64 = session
            .history
            .db
            .query_row(
                "SELECT COUNT(*) FROM events WHERE kind='execution_started'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(started, 1);
    }

    #[test]
    fn context_commands_parse_as_documented() {
        use Command::*;
        let parse = |input| Command::parse(input).unwrap();
        assert!(matches!(parse("/fold"), Fold(None)));
        assert!(matches!(parse("/fold 20"), Fold(Some(20))));
        assert!(matches!(parse("/unfold"), Fold(Some(0))));
        assert!(matches!(parse("/pin 12"), Pin(12)));
        assert!(matches!(parse("/unpin 12"), Unpin(12)));
        assert!(matches!(parse("/compact"), Compact));
        assert!(matches!(parse("/reload"), Reload));
        assert!(matches!(parse("/refine"), Refine { global: false }));
        assert!(matches!(parse("/refine global"), Refine { global: true }));
        assert!(matches!(parse("/model"), Model(None)));
        assert!(matches!(parse("/model fast"), Model(Some(name)) if name == "fast"));
        assert!(matches!(parse("/effort high"), Effort(Some(level)) if level == "high"));
        assert!(matches!(parse(" /distill speed up \n"), Distill(goal) if goal == "speed up"));
    }

    #[test]
    fn messages_keep_their_text_and_bad_arguments_are_usage_errors() {
        use Command::*;
        for text in [
            "  indented\nsecond line\n",
            "/unknown word",
            "fold the laundry ",
        ] {
            assert!(matches!(Command::parse(text).unwrap(), Message(sent) if sent == text));
        }
        for text in ["", " \n\t"] {
            assert!(Command::parse(text).is_err(), "{text:?}");
        }
        for text in [
            "/fold abc",
            "/fold -1",
            "/distill",
            "/distill  ",
            "/pin x",
            "/pin",
            "/unpin 1 2",
            "/models now",
            "/refine local",
        ] {
            let error = Command::parse(text)
                .err()
                .unwrap_or_else(|| panic!("{text}"));
            assert!(error.to_string().starts_with("usage: /"), "{text}: {error}");
        }
    }
}
