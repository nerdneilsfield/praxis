mod model;
pub(crate) use model::prepare_runtime;
pub use crate::ops::{ControlOp, TurnOp};
use crate::{
    Provider, Result,
    cancel::Cancellation,
    config::{
        Approval, CatalogUse, Config, HookEvent, Mcp as McpConfig, ModelCatalog, Options,
        Permissions, REASONING_EFFORTS, Sandbox, SandboxMode, SessionConfig, reasoning_effort,
    },
    context,
    history::{
        self, History, InboxEntry, Sink, output_text, unfinished_executions, unfinished_processes,
    },
    hooks::{self, Hooks, Plan, Verdict},
    images::{self, ImageRef},
    mcp::Mcp,
    mode::{self, Mode},
    provider::ProviderResponse,
    refine::{self, Approver, Outcome},
    runtime,
    skills::Skills,
    todo::{self, TodoItem},
    undo,
};
use model::is_context_overflow;
use praxis_context::{
    budget::{self, MeasuredInput},
    checkpoint::{self, PromptItem, pinned_item, recent_instruction},
    context_budget::{self, ContextStats},
};
pub(crate) use praxis_core::turn::Execute;
use praxis_core::turn::{Next, PlannedCall, Recovery, Turn, call_serializable, final_text};
use serde_json::{Value, json};
use std::{
    collections::{HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Debug)]
pub(crate) struct InboxMessage {
    pub seq: i64,
    pub text: String,
    /// Images stored with the message.
    pub images: Vec<ImageRef>,
    /// The channel user the message came from, when it did not come from a terminal.
    pub origin: Option<Value>,
    /// The session that sent the message, when it was not the user.
    pub from: Option<String>,
    /// Name of that session, when it has one. The daemon fills this.
    pub from_name: Option<String>,
    /// Depth recorded on the message. A turn this message starts uses it.
    pub depth: u32,
    /// `queue`, `steer`, `redirect` or `inject`.
    pub how: String,
    /// A todo edit carried in the steer queue.
    pub todo: Option<Vec<TodoItem>>,
    /// A mode switch carried in the steer queue.
    pub mode: Option<Mode>,
    /// A sandbox override carried in the steer queue.
    pub sandbox: Option<Permissions>,
}

/// Who an agent message is from, filled by the daemon from the caller token.
pub(crate) struct AgentSource<'a> {
    pub id: &'a str,
    pub name: Option<&'a str>,
    pub depth: u32,
    /// Set when this message is a question the sender is waiting on.
    pub question_id: Option<&'a str>,
}

pub(crate) trait Inbox: Send {
    fn has_running_children(&self) -> bool {
        false
    }
    fn drain_steers(&mut self) -> Vec<InboxMessage>;
    fn close_or_drain(&mut self) -> Vec<InboxMessage>;
}

/// What precedes a side question. The tools stay declared so that the request
/// keeps the cached prefix of the turns.
const SIDE_QUESTION: &str = "Side conversation from the user (`/btw`). Answer briefly from the conversation above without calling tools: no tool call is run here. This ephemeral exchange and any follow-ups are not added to the main conversation, and the main work, which may still be running, goes on without them.";

/// The approver of a turn nobody can be asked in: it refuses everything.
struct Refuse;

impl Approver for Refuse {
    fn confirm(&mut self, _path: &str, _diff: &str) -> Result<bool> {
        Ok(false)
    }
}
/// What the model is told when the user changes the permissions.
fn permissions_note(sandbox: &Sandbox) -> String {
    let mut note = format!(
        "The session sandbox mode is now {} and approval is {}.",
        sandbox.mode.as_str(),
        sandbox.approval.as_str()
    );
    note.push_str(&context::sandbox_note(sandbox));
    note
}

pub(crate) fn effective_permissions(
    plan: Mode,
    session: Option<Permissions>,
    configured: Permissions,
) -> Permissions {
    Permissions::resolve(plan == Mode::Plan, session.as_ref(), &configured)
}

/// Select a model in a session config, the same way `/model` does.
pub(crate) fn select_model_config(
    fixed: &mut SessionConfig,
    catalog: &ModelCatalog,
    name: &str,
) -> Result<String> {
    let (_, spec) = catalog.resolve(name)?;
    select_model_spec(fixed, catalog, name, spec)
}

fn select_model_spec(
    fixed: &mut SessionConfig,
    catalog: &ModelCatalog,
    name: &str,
    spec: crate::config::ModelSpec,
) -> Result<String> {
    if fixed.model.key != spec.key
        || fixed.model.id != spec.id
        || fixed.model.base_url != spec.base_url
    {
        fixed.model.fast = None;
    }
    fixed.model.name = Some(name.to_owned());
    fixed.model.key = spec.key;
    fixed.model.id = spec.id;
    fixed.model.provider = spec.provider;
    fixed.model.api = spec.api;
    fixed.model.base_url = spec.base_url;
    fixed.model.api_key_env = spec.api_key_env;
    fixed.model.api_key_env_explicit = spec.api_key_env_explicit;
    fixed.model.env_references = spec.env_references;
    catalog.add_env_references(&mut fixed.model.env_references);
    fixed.model.context_window = spec.context_window;
    fixed.model.reserve_output_tokens = spec.reserve_output_tokens;
    fixed.model.pricing = spec.pricing;
    drop_unsupported_persistent_effort(fixed);
    Ok(format!("model {name}"))
}

fn drop_unsupported_persistent_effort(fixed: &mut SessionConfig) {
    if fixed.model.effort.as_deref() == Some("persistent")
        && fixed.model.api != crate::config::ModelApi::OpenaiCodexResponses
    {
        fixed.model.effort = None;
    }
}

/// Set the reasoning effort in a session config, the same way `/effort` does.
pub(crate) fn select_effort_config(fixed: &mut SessionConfig, level: &str) -> Result<String> {
    let effort = reasoning_effort(level).ok_or_else(|| {
        format!(
            "unknown effort {level:?}; expected one of {}",
            REASONING_EFFORTS.join(", ")
        )
    })?;
    if effort == "persistent" && fixed.model.api != crate::config::ModelApi::OpenaiCodexResponses {
        return Err("effort persistent is only available for the openai-codex provider".into());
    }
    fixed.model.effort = Some(effort.to_owned());
    Ok(format!("effort {effort}"))
}

/// Re-read the entry files into the session history and stored config.
pub(crate) fn reload_history(
    history: &mut History,
    fixed: &mut SessionConfig,
    config: &Config,
) -> Result<String> {
    let next = context::assemble(config)?;
    let changed = history.snapshot()? != next;
    if changed {
        history.switch_snapshot(&next.to_value())?;
    }
    fixed.sandbox = config.sandbox.clone();
    history.update_config(fixed)?;
    let id = history.snapshot_id()?;
    let mut report = format!(
        "snapshot {id} {}",
        if changed { "created" } else { "unchanged" }
    );
    if !config.project_trusted {
        report.push_str(
            "\nproject files disabled: project instructions, memory and skills require trust",
        );
    }
    let stats = context::report(&next);
    if !stats.is_empty() {
        report.push('\n');
        report.push_str(&stats);
    }
    Ok(report)
}

/// Reload a session's stored snapshot and config in-place without rejecting
/// trust downgrades, since reloading is what updates the snapshot to the new
/// trust state.
pub(crate) fn reload_session_snapshot(config: &Config, id: &str) -> Result<String> {
    let mut history = History::open(&config.workspace, &config.state_dir, id, true)?;
    let mut fixed: SessionConfig = serde_json::from_str(&history.stored_config()?)?;
    fixed.mcp_env_references = config.mcp_env_references.clone();
    fixed.context = config.context.clone();
    reload_history(&mut history, &mut fixed, config)
}

/// Load the configuration a live session reloads from its stored path.
pub(crate) fn load_reload_config(history: &History, stored: &SessionConfig) -> Result<Config> {
    Config::load_for(
        Options {
            workspace: Some(history.workspace.clone()),
            state_dir: Some(history.state.clone()),
            config: stored.config_path.clone(),
            ..Default::default()
        },
        Some(CatalogUse::Turn),
    )
}

/// Resolve a proposed goal without changing the session until the budget is valid.
pub(crate) fn auto_goal(
    current: Option<crate::history::GoalState>,
    text: Option<String>,
) -> (Option<crate::history::GoalState>, bool) {
    if let Some(text) = text.as_deref().map(str::trim).filter(|s| !s.is_empty())
        && current.as_ref().is_none_or(|g| g.done || g.text != text)
    {
        return (
            Some(crate::history::GoalState {
                seq: 0,
                text: text.to_owned(),
                check: None,
                done: false,
                summary: None,
            }),
            true,
        );
    }
    (current, false)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn prepare_start_auto(
    goal: Option<crate::history::GoalState>,
    auto: Option<crate::history::AutoState>,
    fixed: &SessionConfig,
    turns: Option<u32>,
    time_ms: Option<u64>,
    cost_usd: Option<f64>,
    unlimited: bool,
    overnight: bool,
    interval_ms: Option<u64>,
) -> Result<(Value, String, i64, Option<u64>)> {
    let goal = goal.ok_or("auto mode requires an active goal")?;
    if goal.done {
        return Err("auto mode requires an unfinished goal".into());
    }
    let check = goal_check(&goal, fixed);
    if let Some(limit) = cost_usd
        && (!limit.is_finite() || limit < 0.0)
    {
        return Err("auto cost budget must be non-negative".into());
    }
    let overnight = overnight || auto.as_ref().is_some_and(|a| a.budget.overnight);
    let (started_at, base_turns, base_spent) = auto.as_ref().map_or_else(
        || (crate::schedule::now_millis(), 0, 0.0),
        |a| (a.started_at, a.turns_used, a.spent_usd),
    );
    let last_wake_at = auto.as_ref().and_then(|a| a.last_wake_at);
    let interval_ms = interval_ms
        .or_else(|| auto.as_ref()?.budget.interval_ms)
        .filter(|&ms| ms > 0);
    let previous = auto.filter(|_| !unlimited).map(|a| a.budget);
    let turns = turns
        .or_else(|| previous.as_ref()?.turns)
        .filter(|&n| n > 0);
    let time_ms = time_ms
        .or_else(|| previous.as_ref()?.time_ms)
        .filter(|&ms| ms > 0);
    let cost_usd = cost_usd.or_else(|| previous?.cost_usd).filter(|&c| c > 0.0);
    let budget = crate::history::AutoBudget {
        overnight,
        interval_ms,
        time_ms,
        turns,
        cost_usd,
    };
    let mut payload = json!({
        "budget": budget,
        "started_at": started_at,
    });
    if let Some(last) = last_wake_at {
        payload["last_wake_at"] = json!(last);
    }
    if base_turns > 0 {
        payload["base_turns"] = json!(base_turns);
    }
    if base_spent > 0.0 {
        payload["base_spent_usd"] = json!(base_spent);
    }
    let turns_label = turns.map_or_else(|| "∞".to_owned(), |n| n.to_string());
    let mut report = format!("auto {base_turns}/{turns_label}");
    if let Some(ms) = time_ms {
        report.push_str(&format!(
            " · {}",
            humantime::format_duration(Duration::from_millis(ms))
        ));
    }
    if let Some(cost) = cost_usd {
        report.push_str(&format!(" · ${cost:.2}"));
    }
    if let Some(ms) = interval_ms {
        report.push_str(&format!(
            " · 最小唤醒间隔 {}",
            humantime::format_duration(Duration::from_millis(ms))
        ));
    }
    if overnight {
        report.push_str(" · 夜间持续迭代");
    } else if check.is_none() {
        report.push_str(" · until all todos are done");
    }
    Ok((payload, report, started_at, time_ms))
}

/// The check command `goal.done` runs for this goal. Without one an auto run
/// ends when every todo is done.
pub(crate) fn goal_check(
    goal: &crate::history::GoalState,
    fixed: &SessionConfig,
) -> Option<String> {
    goal.check
        .clone()
        .or_else(|| fixed.goal.check.clone())
        .filter(|command| !command.trim().is_empty())
}

#[derive(serde::Serialize)]
pub struct RequestUsage {
    pub session_id: String,
    pub turn: String,
    pub seq: i64,
    pub purpose: String,
    pub model: Option<String>,
    pub input_tokens: Option<u64>,
    pub cached_input_tokens: Option<u64>,
    pub cache_creation_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cost_usd: Option<f64>,
    pub first_token_ms: Option<u64>,
}

#[derive(serde::Serialize)]
pub struct Usage {
    pub turns: usize,
    pub requests: Vec<RequestUsage>,
    pub compactions: usize,
    pub input_tokens: Option<u64>,
    pub cached_input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cost_usd: Option<f64>,
    pub unpriced_requests: usize,
    /// The mean over the requests that reported it.
    pub first_token_ms: Option<u64>,
    pub tool_calls: u64,
    pub tool_ms: u64,
    #[serde(serialize_with = "serialize_context")]
    pub context: ContextStats,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CompactReason {
    Threshold,
    ModelRequest,
    PlanExecution,
    ContextOverflow,
    Manual,
}

impl CompactReason {
    fn as_str(self) -> &'static str {
        match self {
            Self::Threshold => "threshold",
            Self::ModelRequest => "model_request",
            Self::PlanExecution => "plan_execution",
            Self::ContextOverflow => "context_overflow",
            Self::Manual => "manual",
        }
    }
}

fn serialize_context<S: serde::Serializer>(
    stats: &ContextStats,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    let mut obj = serde_json::Map::new();
    obj.insert("estimated_tokens".into(), json!(stats.estimated_tokens));
    if let Some(measured) = stats.measured_input_tokens {
        obj.insert("measured_input_tokens".into(), json!(measured));
    }
    obj.insert("input_budget".into(), json!(stats.input_budget));
    obj.insert("context_window".into(), json!(stats.context_window));
    if let Some(at) = stats.auto_compact_at {
        obj.insert("auto_compact_at".into(), json!(at));
    }
    obj.insert(
        "reserve_output_tokens".into(),
        json!(stats.reserve_output_tokens),
    );
    obj.insert(
        "max_output_tokens".into(),
        json!(stats.reserve_output_tokens),
    );
    obj.insert(
        "current_output_budget".into(),
        json!(stats.current_output_budget),
    );
    if let Some(reason) = &stats.last_compaction_reason {
        obj.insert("last_compaction_reason".into(), json!(reason));
    }
    obj.insert(
        "compacted_through_seq".into(),
        json!(stats.compacted_through_seq),
    );
    serde::Serialize::serialize(&Value::Object(obj), serializer)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ClientSurface {
    pub kind: String,
    pub url: Option<String>,
}

struct CachedSnapshot {
    id: String,
    bot: Option<(String, String)>,
    snapshot: context::Snapshot,
    instructions: String,
    tools: Value,
}

const IMAGE_CACHE_CAP: usize = 32;

/// One conversation in one workspace, opened by a single writer at a time.
pub struct Session {
    pub(crate) kernels: std::sync::Arc<std::sync::Mutex<runtime::Kernels>>,
    /// Persistent Python interpreter for `before_execution` / `after_execution` hooks,
    /// initialized lazily on the first Python hook invocation.
    hook_kernels: Option<runtime::Kernels>,
    pub(crate) history: History,
    fixed: SessionConfig,
    catalog: Arc<ModelCatalog>,
    cancellation: Cancellation,
    project_trusted: bool,
    undo: undo::Workspace,
    mcp: Mcp,
    skills: Skills,
    hooks: Hooks,
    /// What the hooks said and the model has not read yet.
    notes: Vec<(HookEvent, String)>,
    inbox: Option<Box<dyn Inbox>>,
    /// Child agents started in this process. A daemon-hosted session leaves
    /// this empty and forwards `agent.*` to the daemon instead.
    local: std::sync::Arc<LocalAgents>,
    hosted: bool,
    /// How `user.ask` reaches the user. Only the daemon can ask.
    ask: Option<runtime::Ask>,
    /// How `auto.start` and `revert` reach the user as decisions.
    confirm: Option<runtime::Confirm>,
    /// The seq of the newest user todo edit already shown to the model.
    todo_noted: i64,
    /// The seq of the newest user mode switch already shown to the model.
    mode_noted: i64,
    /// The seq of the newest user sandbox change already shown to the model.
    sandbox_noted: i64,
    /// The seq of the newest compaction request of the model already acted on.
    compact_noted: i64,
    // Consumed by the first turn only, never inherited by queued work.
    pub(crate) reuse_compact: crate::ops::ReuseCompact,
    pub(crate) compact_instructions: Option<String>,
    /// Watermark up to which execution/process records are known closed.
    checked_seq: i64,
    /// Cached snapshot and its derived `instructions` / `tools` keyed by `snapshot_id`.
    snapshot_cache: Mutex<Option<Arc<CachedSnapshot>>>,
    /// Raw JSON string last parsed by `sync_session_config`.
    stored_config_cache: Option<String>,
    /// Bounded LRU cache of history image Base64 payloads keyed by `sha256`.
    image_cache: Mutex<VecDeque<(String, String)>>,
    /// Last reliable provider-reported input token count for the active model and epoch.
    measured: Option<MeasuredInput>,
    /// Transient client surface metadata (for example Web UI URL) for the current turn.
    client_surface: Option<ClientSurface>,
    /// Pending `how = "inject"` messages to deliver before the next main user message.
    pending_injects: Vec<InboxMessage>,
    /// Number of model requests issued in the currently open turn.
    turn_steps: u32,
}

fn note_item(text: impl Into<String>, seq: i64, turn_id: &str) -> PromptItem {
    PromptItem::event(
        json!({"role": "user", "content": text.into()}),
        seq,
        turn_id.to_owned(),
    )
}

fn attach_expanded_skills(skills: &Skills, prompt: &str, allow_manual: bool, user: &mut Value) {
    let expanded = skills.expand_mentions(prompt, allow_manual);
    if !expanded.is_empty() {
        user["skills"] = Value::Array(
            expanded
                .into_iter()
                .map(|skill| {
                    json!({
                        "name": skill.name,
                        "path": skill.path,
                        "text": skill.text,
                    })
                })
                .collect(),
        );
    }
}

fn push_user_message(input: &mut Vec<PromptItem>, mut user: Value, seq: i64, turn_id: String) {
    let skills = user.as_object_mut().and_then(|obj| obj.remove("skills"));
    input.push(PromptItem::event(user, seq, turn_id.clone()));
    let Some(items) = skills.as_ref().and_then(Value::as_array) else {
        return;
    };
    let blocks: Vec<String> = items
        .iter()
        .filter_map(|skill| {
            let name = skill["name"].as_str()?;
            let path = skill["path"].as_str().unwrap_or_default();
            let text = skill["text"].as_str()?;
            Some(format!(
                "<skill name=\"{name}\" path=\"{path}\">\n{text}\n</skill>"
            ))
        })
        .collect();
    if !blocks.is_empty() {
        input.push(note_item(blocks.join("\n\n"), seq, &turn_id));
    }
}

fn usage_payload(
    response: &ProviderResponse,
    purpose: &str,
    model: &crate::config::SessionModel,
) -> Value {
    let usage = response.usage;
    let pricing = response.pricing.unwrap_or(model.pricing);
    let model_name = response.model.as_deref().or(model.name.as_deref());
    let cost = usage.and_then(|u| {
        pricing.cost(
            u.input_tokens,
            u.cached_input_tokens,
            u.cache_creation_tokens.unwrap_or(0),
            u.output_tokens,
        )
    });
    json!({
        "at":crate::schedule::now_millis(),
        "model":model_name,
        "purpose":purpose,
        "input_tokens":usage.map(|u|u.input_tokens),
        "cached_input_tokens":usage.and_then(|u|u.cached_input_tokens),
        "cache_creation_tokens":usage.and_then(|u|u.cache_creation_tokens),
        "output_tokens":usage.map(|u|u.output_tokens),
        "cost_usd":cost,
        "first_token_ms":response.first_token_ms,
    })
}

pub(crate) fn subtitle(raw: &str) -> Option<String> {
    let line = raw
        .trim()
        .lines()
        .next()?
        .trim_matches(['"', '“', '”', '`'])
        .trim();
    (!line.is_empty()).then(|| line.chars().take(60).collect())
}

type SummaryWithPinned = (context_budget::CompactedSummary, Vec<PromptItem>);

impl Session {
    #[allow(clippy::too_many_arguments)]
    fn from_history(
        history: History,
        mut fixed: SessionConfig,
        catalog: Arc<ModelCatalog>,
        project_trusted: bool,
        mcp_config: McpConfig,
        skills: Skills,
        hooks: Hooks,
        max_running: Option<u32>,
    ) -> Result<Self> {
        catalog.add_env_references(&mut fixed.model.env_references);
        let cancellation = history.cancellation().clone();
        let env_references = fixed.env_references();
        let mcp = Mcp::new(
            mcp_config.clone(),
            &history.workspace,
            &fixed.execution,
            &env_references,
        )?;
        let latest_user_todo = history.latest_user_todo()?.map(|(seq, _)| seq).unwrap_or(0);
        let latest_output = history.latest_model_output_seq()?;
        let todo_noted = latest_user_todo.min(latest_output);
        let latest_user_mode = history.latest_user_mode()?.map(|(seq, _)| seq).unwrap_or(0);
        let mode_noted = latest_user_mode.min(latest_output);
        let latest_user_sandbox = history
            .latest_user_sandbox()?
            .map(|(seq, _)| seq)
            .unwrap_or(0);
        let sandbox_noted = latest_user_sandbox.min(latest_output);
        Ok(Self {
            history,
            fixed,
            catalog,
            cancellation,
            project_trusted,
            undo: undo::Workspace::default(),
            mcp,
            skills,
            hooks,
            notes: Vec::new(),
            kernels: Default::default(),
            hook_kernels: None,
            inbox: None,
            local: std::sync::Arc::new(LocalAgents::new(max_running)),
            hosted: false,
            ask: None,
            confirm: None,
            todo_noted,
            mode_noted,
            sandbox_noted,
            compact_noted: 0,
            reuse_compact: Default::default(),
            compact_instructions: None,
            checked_seq: 0,
            snapshot_cache: Mutex::new(None),
            stored_config_cache: None,
            image_cache: Mutex::new(VecDeque::new()),
            measured: None,
            client_surface: None,
            pending_injects: Vec::new(),
            turn_steps: 0,
        })
    }

    pub(crate) fn set_hosted(&mut self) {
        self.hosted = true;
        *self.snapshot_cache.get_mut().unwrap() = None;
    }

    pub(crate) fn set_client_surface(&mut self, surface: Option<ClientSurface>) {
        if self.client_surface != surface {
            self.client_surface = surface;
            *self.snapshot_cache.get_mut().unwrap() = None;
        }
    }

    pub(crate) fn set_pending_injects(&mut self, injects: Vec<InboxMessage>) {
        self.pending_injects = injects;
    }

    pub(crate) fn take_pending_injects(&mut self) -> Vec<InboxMessage> {
        std::mem::take(&mut self.pending_injects)
    }

    fn web_url(&self) -> Option<&str> {
        self.client_surface
            .as_ref()
            .filter(|s| s.kind == "web")
            .and_then(|s| s.url.as_deref())
            .map(str::trim)
            .filter(|u| !u.is_empty())
    }

    /// Start a session with a snapshot of the entry files as they are now.
    pub fn create(config: &Config) -> Result<Self> {
        Self::create_with_bot(config, None)
    }

    pub(crate) fn create_with_bot(
        config: &Config,
        bot: Option<(&str, &str, bool)>,
    ) -> Result<Self> {
        let fixed = config.session();
        let body = context::assemble(config)?.to_value();
        let history = History::create_with_bot(
            &config.workspace,
            &config.state_dir,
            &fixed,
            &body,
            None,
            bot,
        )?;
        let skills = Skills::from_config(config);
        Self::from_history(
            history,
            fixed,
            config.model_catalog(),
            config.project_trusted,
            config.mcp.clone(),
            skills,
            Hooks::from_config(config),
            config.agents.max_running,
        )
    }

    /// Reopen a session of this workspace with its last snapshot and its
    /// fixed model, credential variable and execution options.
    pub fn resume(config: &Config, id: &str) -> Result<Self> {
        Self::open(config, id, true)
    }

    /// Open a session for reading only. It takes no write lock, so it works
    /// while another process runs a turn.
    pub fn read_only(config: &Config, id: &str) -> Result<Self> {
        Self::open(config, id, false)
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
        if writer && !config.project_trusted && snapshot.project_trusted {
            return Err(format!(
                "session {id} was created while this project was trusted, but that trust is now \
                 revoked or unset. Reopen the project after deciding trust before resuming this session"
            )
            .into());
        }
        if writer {
            undo::recover(&history)?;
        }
        let mut fixed: SessionConfig = serde_json::from_str(&history.stored_config()?)?;
        if fixed.model.key.is_empty()
            && let Some(name) = fixed.model.name.as_deref().filter(|s| !s.is_empty())
        {
            fixed.model.key = name.to_owned();
            if fixed.model.id.is_empty() {
                fixed.model.id = name.to_owned();
            }
        }
        if writer && fixed.model.name.is_none() && config.model.is_some() {
            let effort = fixed.model.effort.take();
            fixed.model = config.session().model;
            if effort.is_some() {
                fixed.model.effort = effort;
            }
            history.update_config(&fixed)?;
        }
        fixed.mcp_env_references = config.mcp_env_references.clone();
        fixed.context = config.context.clone();
        let skills = Skills::from_config(config);
        let mut session = Self::from_history(
            history,
            fixed,
            config.model_catalog(),
            config.project_trusted,
            config.mcp.clone(),
            skills,
            Hooks::from_config(config),
            config.agents.max_running,
        )?;
        session.measured = session.latest_model_usage_payload(false)?.and_then(|p| {
            Some(MeasuredInput {
                model_key: p["model_key"].as_str()?.to_owned(),
                epoch: p["context_epoch"].as_i64()?,
                estimated_at_send: p["estimated_at_send"].as_u64()? as usize,
                input_tokens: p["input_tokens"].as_u64()? as usize,
            })
        });
        Ok(session)
    }

    pub fn list(config: &Config) -> Result<Vec<String>> {
        History::list(&config.workspace, &config.state_dir)
    }

    pub fn id(&self) -> &str {
        &self.history.session
    }

    pub fn workspace(&self) -> &std::path::Path {
        &self.history.workspace
    }

    pub(crate) fn set_worktree(
        &mut self,
        workspace: &Path,
        branch: &str,
        base: &str,
    ) -> Result<()> {
        self.history.set_worktree(workspace, branch, base)
    }

    pub fn name(&self) -> Result<Option<String>> {
        self.history.name()
    }

    pub fn fixed(&self) -> &SessionConfig {
        &self.fixed
    }

    pub fn run_turn_op<P: Provider>(
        &mut self,
        config: &Config,
        op: TurnOp,
        approver: &mut impl Approver,
        make_model: impl FnOnce(&Session) -> Result<P>,
    ) -> Result<String> {
        op.check()?;
        match op {
            TurnOp::Message(text) => {
                self.run_turn(&text, &[], None, None, None, approver, |session| {
                    make_model(session)
                })
            }
            TurnOp::Continue { failed_seq } => {
                let text = self.continuation(failed_seq)?;
                self.run_turn(&text, &[], None, None, None, approver, |session| {
                    make_model(session)
                })
            }
            TurnOp::Compact { instructions } => {
                self.compact_instructions = instructions;
                self.compact_report(&mut make_model(self)?)
            }
            TurnOp::Refine { global } => {
                self.refine(config, &mut make_model(self)?, global, approver)
            }
            TurnOp::Distill { goal, global } => {
                self.distill(config, &mut make_model(self)?, &goal, global, approver)
            }
            TurnOp::Execute { python, command } => self.execute_turn(python, command),
        }
    }

    fn save_model_settings(&mut self) -> Result<()> {
        self.history.update_config(&self.fixed)?;
        self.history.event_in("mode", "model_settings_changed", &json!({
            "model": self.fixed.model.name, "effort": self.fixed.model.effort,
            "fast": self.catalog.effective_fast(&self.fixed.model), "fast_override": self.fixed.model.fast,
        }))
    }

    pub fn run_control(&mut self, config: &Config, op: ControlOp) -> Result<String> {
        match op {
            ControlOp::SetModel(name) => {
                let report = select_model_config(&mut self.fixed, &self.catalog, &name)?;
                self.save_model_settings()?;
                Ok(report)
            }
            ControlOp::SetFast(value) => {
                if self.fixed.model.fast != value {
                    self.fixed.model.fast = value;
                    self.save_model_settings()?;
                }
                let state = if self.catalog.effective_fast(&self.fixed.model) {
                    "开启"
                } else {
                    "关闭"
                };
                let source = if value.is_none() { "（默认）" } else { "" };
                Ok(format!(
                    "Fast 请求已{state}{source}，实际档位和费用由上游决定"
                ))
            }
            ControlOp::SetEffort(level) => {
                // `default` drops the session override: the configured effort applies again.
                let report = if level.trim().eq_ignore_ascii_case("default") {
                    self.fixed.model.effort = config.session().model.effort;
                    drop_unsupported_persistent_effort(&mut self.fixed);
                    "effort default".to_owned()
                } else {
                    select_effort_config(&mut self.fixed, &level)?
                };
                self.save_model_settings()?;
                Ok(report)
            }
            ControlOp::SetGoal { text, check } => self.set_goal(text, check),
            ControlOp::ClearGoal {} => self.clear_goal(),
            ControlOp::StartAuto {
                turns,
                time_ms,
                cost_usd,
                goal,
                unlimited,
                overnight,
                interval_ms,
            } => self.start_auto(
                turns,
                time_ms,
                cost_usd,
                goal,
                unlimited,
                overnight,
                interval_ms,
            ),
            ControlOp::StopAuto {} => self.stop_auto(),
            ControlOp::Fold { through } => self.fold(through),
            ControlOp::Unfold {} => self.fold(Some(0)),
            ControlOp::Pin(seq) => self.pin(seq, true),
            ControlOp::Unpin(seq) => self.pin(seq, false),
            ControlOp::Reload {} => self.reload(config),
            ControlOp::SetTodo(inputs) => {
                let items = self.history.set_todo("todo", inputs)?;
                Ok(todo::report(&items))
            }
            ControlOp::SetMode(mode) => self.set_mode(mode),
            ControlOp::SetAcpConfig { .. } => {
                Err("set_acp_config is only supported on ACP sessions".into())
            }
            ControlOp::SetPermissions {
                sandbox,
                approval,
                network,
                gpu,
                writable_roots,
            } => self.set_permissions(Permissions {
                sandbox,
                approval,
                network,
                gpu,
                writable_roots,
            }),
        }
    }

    fn set_mode(&mut self, mode: Mode) -> Result<String> {
        self.history.set_mode("mode", mode)?;
        Ok(format!("mode {}", mode.as_str()))
    }

    fn set_permissions(&mut self, mut permissions: Permissions) -> Result<String> {
        permissions.normalize()?;
        let report = permissions.report();
        self.history.set_permissions("sandbox", permissions)?;
        Ok(report)
    }

    /// The session config for one execution: plan mode forces the sandbox to
    /// read-only and disables escalation with `approval = never`; otherwise a
    /// session override of the mode, approval, and optional network/gpu/writable_roots
    /// wins over the configured ones.
    fn effective_config(&self) -> Result<SessionConfig> {
        let mut config = self.fixed.clone();
        let plan = self.history.mode()?;
        let permissions = effective_permissions(
            plan,
            self.history.permissions()?,
            config.sandbox.permissions(),
        );
        config.sandbox.mode = permissions.sandbox;
        config.sandbox.approval = permissions.approval;
        if let Some(network) = permissions.network {
            config.sandbox.network = network;
        }
        if let Some(gpu) = permissions.gpu {
            config.sandbox.gpu = gpu;
        }
        if let Some(roots) = permissions.writable_roots {
            config.sandbox.writable_roots = roots;
        }
        Ok(config)
    }

    fn set_goal(&mut self, text: String, check: Option<String>) -> Result<String> {
        if text.trim().is_empty() {
            return Err("goal text cannot be empty".into());
        }
        let check = check.filter(|command| !command.trim().is_empty());
        let mut payload = json!({"text": text});
        if let Some(check) = &check {
            payload["check"] = json!(check);
        }
        let _ = crate::history::delete_quota_park_schedules(&self.history.state, self.id());
        self.history.event_in("goal", "goal_set", &payload)?;
        Ok(format!("goal {text}"))
    }

    fn clear_goal(&mut self) -> Result<String> {
        if self.history.auto_state()?.is_some() {
            let _ = crate::history::delete_quota_park_schedules(&self.history.state, self.id());
            self.history
                .event_in("auto", "auto_stopped", &json!({"reason": "goal cleared"}))?;
        }
        self.history.event_in("goal", "goal_cleared", &json!({}))?;
        Ok("goal cleared".into())
    }

    #[allow(clippy::too_many_arguments)]
    fn start_auto(
        &mut self,
        turns: Option<u32>,
        time_ms: Option<u64>,
        cost_usd: Option<f64>,
        goal_text: Option<String>,
        unlimited: bool,
        overnight: bool,
        interval_ms: Option<u64>,
    ) -> Result<String> {
        let (goal, changed) = auto_goal(self.history.goal_state()?, goal_text);
        let (payload, report, _, _) = prepare_start_auto(
            goal.clone(),
            self.history.auto_state()?,
            &self.fixed,
            turns,
            time_ms,
            cost_usd,
            unlimited,
            overnight,
            interval_ms,
        )?;
        if changed {
            self.set_goal(goal.unwrap().text, None)?;
        }
        self.history.event_in("auto", "auto_started", &payload)?;
        Ok(report)
    }

    fn stop_auto(&mut self) -> Result<String> {
        if self.history.auto_state()?.is_none() {
            return Err("auto mode is not active".into());
        }
        let _ = crate::history::delete_quota_park_schedules(&self.history.state, self.id());
        self.history.event_in(
            "auto",
            "auto_stopped",
            &json!({"reason": "stopped by user"}),
        )?;
        Ok("auto stopped".into())
    }

    fn select_model(&mut self, name: String, spec: crate::config::ModelSpec) -> Result<String> {
        let report = select_model_spec(&mut self.fixed, &self.catalog, &name, spec)?;
        self.history.update_config(&self.fixed)?;
        Ok(report)
    }

    fn select_effort(&mut self, effort: &'static str) -> Result<String> {
        let report = select_effort_config(&mut self.fixed, effort)?;
        self.history.update_config(&self.fixed)?;
        Ok(report)
    }

    pub(crate) fn run_child(&mut self, prompt: &str, from: Option<&str>) -> Result<String> {
        self.prepare_turn();
        self.history.begin_turn()?;
        let turn = self.history.turn_id().to_owned();
        let span = tracing::info_span!(
            "turn",
            session_id = %self.history.session,
            turn_id = %turn,
        );
        let _enter = span.enter();
        let source = from.map(|id| AgentSource {
            id,
            name: None,
            depth: 0,
            question_id: None,
        });
        let result = self
            .turn_started(
                &turn,
                crate::schedule::now_millis(),
                "message",
                None,
                0,
                from.map(|id| (id, None)),
                0,
            )
            .and_then(|()| {
                self.turn_inner(
                    prompt,
                    &[],
                    None,
                    None,
                    source.as_ref(),
                    &mut Refuse,
                    |session| {
                        let mut model = session.model()?;
                        model.set_cancellation(session.cancellation.clone());
                        Ok(model)
                    },
                )
            });
        self.finish_turn(result)
    }

    pub(crate) fn set_name(&mut self, name: &str) -> Result<()> {
        self.history.set_name(name)
    }

    /// Delete a session that was created and then not started.
    /// A worktree this spawn just added is removed with the branch it created.
    /// A worktree the user removes later keeps its branch.
    pub(crate) fn abandon(self, parent: &Path, worktree: bool) {
        if worktree {
            let branch = self.history.worktree_branch();
            let _ = crate::worktree::remove(parent, &self.history.workspace, true);
            if let Some(branch) = branch {
                let _ = crate::worktree::delete_branch(parent, &branch);
            }
        }
        let _ = self.discard();
    }

    /// Delete a session that was created and then not started.
    pub(crate) fn discard(self) -> Result<()> {
        self.history.discard()
    }

    /// Close a turn that left no end of its own: a compaction or a refinement
    /// that stopped before it wrote a final event. A turn the session already
    /// closed is left alone.
    pub(crate) fn fail_turn(&mut self, turn: &str, reason: &str) -> Result<()> {
        let ended: bool = self.history.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM events WHERE session_id=?1 AND turn_id=?2
             AND kind IN ('turn_finished','turn_failed','turn_cancelled'))",
            [self.history.session.as_str(), turn],
            |row| row.get(0),
        )?;
        if !ended {
            self.cancellation.close();
            let (kind, payload) = if self.cancellation.is_cancelled() {
                (
                    "turn_cancelled",
                    json!({"reason": self.cancellation.reason()}),
                )
            } else {
                ("turn_failed", json!({"reason": reason}))
            };
            self.history.event_in(turn, kind, &payload)?;
        }
        Ok(())
    }

    pub(crate) fn finish_compact(&mut self, turn: &str, report: &str) -> Result<()> {
        let cancellation = self.cancellation.clone();
        cancellation.commit(|| {
            self.history
                .event_in(turn, "turn_finished", &json!({"text": report}))
        })
    }

    pub(crate) fn record_event_in(
        &mut self,
        turn: &str,
        kind: &str,
        payload: &Value,
    ) -> Result<()> {
        self.history.event_in(turn, kind, payload)
    }

    pub(crate) fn record_acp_model_output(
        &mut self,
        turn: &str,
        text: &str,
        reasoning: &str,
    ) -> Result<()> {
        if text.is_empty() && reasoning.is_empty() {
            return Ok(());
        }
        let mut item = json!({
            "type": "message",
            "role": "assistant",
            "content": if text.is_empty() {
                json!([])
            } else {
                json!([{"type": "output_text", "text": text}])
            },
        });
        if !reasoning.is_empty() {
            item["reasoning_content"] = json!([reasoning]);
        }
        self.history.event_in(turn, "model_output", &json!([item]))
    }

    pub(crate) fn finish_acp_turn(&mut self, turn: &str, text: &str) -> Result<()> {
        let cancellation = self.cancellation.clone();
        cancellation.commit(|| {
            self.history
                .event_in(turn, "turn_finished", &json!({"text": text, "acp": true}))
        })
    }

    pub(crate) fn load_acp_images(
        &self,
        images: &[ImageRef],
    ) -> Result<Vec<crate::acp_client::AcpImage>> {
        let mut out = Vec::with_capacity(images.len());
        for image in images {
            let data = images::load(&self.history.state, image)?;
            out.push(crate::acp_client::AcpImage {
                data,
                mime: image.mime.clone(),
            });
        }
        Ok(out)
    }

    /// Record that a turn was registered, before it writes anything else. A
    /// watcher learns from this that a session has work.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn turn_started(
        &mut self,
        turn: &str,
        started_at: i64,
        kind: &str,
        origin: Option<&Value>,
        depth: u32,
        from: Option<(&str, Option<&str>)>,
        unattended: u32,
    ) -> Result<()> {
        let mut payload = json!({"kind": kind, "depth": depth, "unattended": unattended, "started_at": started_at});
        if let Some(origin) = origin {
            payload["origin"] = origin.clone();
        }
        if let Some((id, name)) = from {
            payload["from"] = json!(id);
            if let Some(name) = name {
                payload["from_name"] = json!(name);
            }
        }
        self.history.event_in(turn, "turn_started", &payload)
    }

    fn cached_snapshot(&self) -> Result<Arc<CachedSnapshot>> {
        let (id, bot) = self.history.prompt_key()?;
        if let Some(cached) = self.snapshot_cache.lock().unwrap().as_ref()
            && cached.id == id
            && cached.bot == bot
        {
            return Ok(Arc::clone(cached));
        }
        let snapshot = self.history.snapshot()?;
        let role = if let Some((name, role)) = &bot {
            let scoped =
                history::bot_workspace(&self.history.state, &self.history.session)?.is_some();
            Some((name.as_str(), role.as_str(), scoped))
        } else {
            None
        };
        let web = self
            .client_surface
            .as_ref()
            .is_some_and(|s| s.kind == "web");
        let mut instructions = snapshot.instructions(self.hosted, role, web);
        if web {
            instructions.push_str(if self.web_url().is_some() {
                "\n\nFor UI changes, verify against the running server in `PRAXIS_WEB_URL` unless the user requests another target."
            } else {
                "\n\nThe remote Praxis Web UI runs on the user's machine. Its localhost is unreachable from this host."
            });
        }
        let tools = snapshot.tools();
        let cached = Arc::new(CachedSnapshot {
            id,
            bot,
            snapshot,
            instructions,
            tools,
        });
        *self.snapshot_cache.lock().unwrap() = Some(Arc::clone(&cached));
        Ok(cached)
    }

    /// Pick up a model or effort change made through the model's own session
    /// handle before the next model request.
    fn sync_session_config(&mut self, model: &mut impl Provider) -> Result<()> {
        let raw = self.history.stored_config()?;
        if self.stored_config_cache.as_deref() == Some(raw.as_str()) {
            return Ok(());
        }
        let stored: SessionConfig = serde_json::from_str(&raw)?;
        let mut stored_model = stored.model;
        self.catalog
            .add_env_references(&mut stored_model.env_references);
        let model_changed =
            serde_json::to_value(&stored_model)? != serde_json::to_value(&self.fixed.model)?;
        if model_changed {
            self.fixed.model = stored_model;
            self.reconfigure_model(model)?;
        }
        self.fixed.sandbox = stored.sandbox;
        self.stored_config_cache = Some(raw);
        Ok(())
    }

    /// Requests, tool and usage totals include descendants. Turns, completed compactions
    /// and context belong to this session alone. A token count that some
    /// request did not report is `None`, never 0.
    pub fn usage(&self) -> Result<Usage> {
        let events = self.history.usage_events()?;
        let (turns, compactions) = self.history.db.query_row(
            "SELECT count(*) FILTER (WHERE kind='turn_started' AND json_extract(payload,'$.kind')='message'),
                    count(*) FILTER (WHERE kind='context_compact')
             FROM events WHERE session_id=?1 AND kind IN ('turn_started','context_compact')",
            [self.id()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let mut usage = Usage {
            turns,
            requests: Vec::new(),
            compactions,
            input_tokens: Some(0),
            cached_input_tokens: Some(0),
            output_tokens: Some(0),
            cost_usd: None,
            unpriced_requests: 0,
            first_token_ms: None,
            tool_calls: 0,
            tool_ms: 0,
            context: self.context_stats()?,
        };
        let mut cost = 0.0;
        let mut priced = 0;
        let (mut first_token_total, mut first_token_count) = (0u64, 0u64);
        for event in events.iter().filter(|event| event.kind == "model_usage") {
            let payload = &event.payload;
            let request = RequestUsage {
                session_id: payload["session_id"].as_str().unwrap().to_owned(),
                turn: event.turn.clone(),
                seq: event.seq,
                purpose: payload["purpose"].as_str().unwrap().to_owned(),
                model: payload["model"].as_str().map(str::to_owned),
                input_tokens: payload["input_tokens"].as_u64(),
                cached_input_tokens: payload["cached_input_tokens"].as_u64(),
                cache_creation_tokens: payload["cache_creation_tokens"].as_u64(),
                output_tokens: payload["output_tokens"].as_u64(),
                cost_usd: payload["cost_usd"].as_f64(),
                first_token_ms: payload["first_token_ms"].as_u64(),
            };
            let add = |total: &mut Option<u64>, value: Option<u64>| {
                *total = total.zip(value).map(|(sum, n)| sum + n);
            };
            add(&mut usage.input_tokens, request.input_tokens);
            add(&mut usage.cached_input_tokens, request.cached_input_tokens);
            add(&mut usage.output_tokens, request.output_tokens);
            if let Some(request_cost) = request.cost_usd {
                cost += request_cost;
                priced += 1;
            } else {
                usage.unpriced_requests += 1;
            }
            if let Some(first_token) = request.first_token_ms {
                first_token_total = first_token_total.saturating_add(first_token);
                first_token_count += 1;
            }
            usage.requests.push(request);
        }
        usage.cost_usd = (priced > 0).then_some(cost);
        usage.first_token_ms = first_token_total.checked_div(first_token_count);
        for event in events
            .iter()
            .filter(|event| event.kind == "execution_finished")
        {
            if let Some(duration) = event.payload["duration_ms"].as_u64() {
                usage.tool_ms = usage.tool_ms.saturating_add(duration);
                usage.tool_calls += 1;
            }
        }
        Ok(usage)
    }

    pub fn usage_report(&self) -> Result<String> {
        Ok(crate::rpc::format::usage_report(&self.usage_json()?))
    }

    pub fn usage_json(&self) -> Result<Value> {
        Ok(serde_json::to_value(self.usage()?)?)
    }

    /// The session as `praxis session <ID> show` reports it.
    pub fn show_json(&self) -> Result<Value> {
        self.show_for(if self.hosted {
            crate::host::Access::Daemon
        } else {
            crate::host::Access::Foreground
        })
    }

    pub(crate) fn show_for(&self, access: crate::host::Access) -> Result<Value> {
        let last_turn = self.history.db.query_row(
            "SELECT turn_id, kind FROM events WHERE session_id=?1
             AND kind IN ('turn_finished','turn_cancelled','turn_failed') ORDER BY seq DESC LIMIT 1",
            [self.id()],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        );
        let last_turn = match last_turn {
            Ok((turn_id, kind)) => Some(json!({
                "turn_id": turn_id,
                "state": kind.trim_start_matches("turn_"),
            })),
            Err(rusqlite::Error::QueryReturnedNoRows) => None,
            Err(error) => return Err(error.into()),
        };
        let mut goal = self.history.goal_state()?;
        if let Some(goal) = &mut goal
            && goal.check.is_none()
        {
            goal.check = self.fixed.goal.check.clone();
        }
        let auto = self.history.auto_state()?;
        let todos = self.history.todo_items()?;
        let name = self.name()?;
        let effective = self.effective_config()?;
        let web_caps = crate::host::web_capabilities(&effective.web, &self.mcp, None);
        let (backend, backend_profile, _) =
            crate::history::session_backend(&self.history.state, self.id())?;
        let local = backend != "acp" && !matches!(access, crate::host::Access::Bridge { .. });
        let mut capabilities =
            crate::host::capabilities(access, &effective.sandbox, &self.mcp.servers(), &web_caps);
        runtime::image_capabilities(
            &mut capabilities,
            &self.catalog,
            &effective,
            self.project_trusted && local,
        );
        let latest_usage = self.latest_model_usage_payload(backend == "acp")?;
        let context_window = self.effective_context_window(latest_usage.as_ref());
        let mut out = json!({
            "session_id": self.id(),
            "name": name,
            "workspace": self.history.workspace,
            "backend": backend,
            "model": self.fixed.model.name,
            "effort": self.fixed.model.effort,
            "context_window": context_window,
            "mode": self.history.mode()?.as_str(),
            "sandbox": effective.sandbox.mode.as_str(),
            "permissions": effective.sandbox.permissions(),
            "capabilities": capabilities,
            "last_seq": self.history.last_seq(),
            "last_turn": last_turn,
            "pending": crate::history::pending_inbox(&self.history.state, self.id())?.iter().filter(|entry| !entry.retained).count(),
            "goal": goal,
            "auto": auto,
            "todos": todos,
        });
        if backend != "acp" {
            out["fast"] = json!(self.catalog.effective_fast(&self.fixed.model));
            out["fast_override"] = json!(self.fixed.model.fast);
        }
        if let Some(profile) = backend_profile {
            out["backend_profile"] = json!(profile);
        }
        Ok(out)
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

    /// Hand every lifecycle event of this session to `publish` while it is
    /// being written, before the sink of `observe` sees it.
    pub(crate) fn set_publisher(&mut self, publish: Sink) {
        self.history.set_publisher(publish);
    }

    pub(crate) fn set_event_lock(&mut self, lock: Arc<Mutex<()>>) {
        self.history.set_event_lock(lock);
    }

    pub(crate) fn set_ask(&mut self, ask: runtime::Ask) {
        self.ask = Some(ask);
    }

    pub(crate) fn set_confirm(&mut self, confirm: runtime::Confirm) {
        self.confirm = Some(confirm);
    }

    pub(crate) fn set_inbox(&mut self, inbox: Option<Box<dyn Inbox>>) {
        self.inbox = inbox;
    }

    pub fn fork(&self) -> Result<String> {
        self.history.fork()
    }

    pub fn fork_from(&self, parent: Option<&str>) -> Result<String> {
        self.history.fork_from(parent)
    }

    pub(crate) fn fork_at(
        &self,
        parent: Option<&str>,
        btw_turns: &[crate::rpc::types::BtwTurn],
        turn: Option<String>,
        boundary: Option<crate::rpc::types::ForkBoundary>,
        name: Option<&str>,
    ) -> Result<crate::rpc::types::SessionForkResult> {
        self.history
            .fork_at(parent, btw_turns, turn, boundary, name)
    }

    pub fn fork_with_btw(
        &self,
        parent: Option<&str>,
        btw_turns: &[crate::rpc::types::BtwTurn],
    ) -> Result<String> {
        self.history.fork_with_btw(parent, btw_turns)
    }

    pub(crate) fn continuation(&self, failed_seq: Option<i64>) -> Result<String> {
        use rusqlite::OptionalExtension;
        let turn = self.history.db.query_row(
            "SELECT turn_id FROM (SELECT seq,turn_id,kind,payload FROM events WHERE session_id=?1
             AND kind IN ('turn_started','user_message','turn_failed','turn_finished','turn_cancelled') ORDER BY seq DESC LIMIT 1)
             WHERE kind='turn_failed' AND payload->>'reason'='interrupted by daemon restart'
             AND payload->>'can_continue'=1 AND (?2 IS NULL OR ?2=seq)",
            rusqlite::params![self.id(),failed_seq],|row|row.get::<_,String>(0)).optional()?
            .ok_or("没有待继续的中断请求，或会话已有新进展")?;
        Ok(format!(
            "请继续处理因服务重启而中断的上一条用户请求（回合 {turn}）。先检查当前文件、命令和外部操作的实际结果，避免重复执行已经完成的步骤。"
        ))
    }

    pub fn last_reply(&self) -> Result<String> {
        self.history.db.query_row(
            "SELECT json_extract(payload,'$.text') FROM events WHERE session_id=?1 AND kind='turn_finished' AND turn_id NOT LIKE 'compact-%' ORDER BY seq DESC LIMIT 1",
            [self.id()], |row| row.get(0)
        ).map_err(|err| match err {
            rusqlite::Error::QueryReturnedNoRows => "no assistant reply to copy".into(),
            _ => err.into(),
        })
    }

    pub(crate) fn revert_fork(
        &self,
        turn: &str,
        approver: &mut dyn undo::Approver,
    ) -> Result<crate::rpc::types::SessionForkResult> {
        undo::revert_fork(&self.history, turn, approver)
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

    fn set_fold(&mut self, through: i64, auto: bool) -> Result<()> {
        let through = through.clamp(0, self.history.last_seq());
        let mut payload = json!({"through": through});
        if auto {
            payload["auto"] = json!(true);
        }
        self.history
            .event_in("context-fold", "context_fold", &payload)
    }

    fn compact_or_fold_on_overflow(
        &mut self,
        model: &mut impl Provider,
        input: &mut Vec<PromptItem>,
        request: Option<&str>,
        auto_compact: &mut bool,
        auto: bool,
        reason: CompactReason,
    ) -> Result<()> {
        match self.compact_in_turn(Some(model), input, request, auto, reason) {
            Ok(false) => {
                *auto_compact = false;
                tracing::warn!(
                    reason = reason.as_str(),
                    "disabling auto_compact for turn: compaction did not reduce context"
                );
                Ok(())
            }
            Ok(true) => Ok(()),
            Err(err) if is_context_overflow(err.as_ref()) => {
                if self.fold_unfolded_outputs(input)? {
                    match self.compact_in_turn(
                        Some(model),
                        input,
                        request,
                        auto,
                        CompactReason::ContextOverflow,
                    ) {
                        Ok(false) => {
                            *auto_compact = false;
                            tracing::warn!(
                                reason = "context_overflow",
                                "disabling auto_compact for turn: post-fold compaction did not reduce context"
                            );
                            Ok(())
                        }
                        Ok(true) => Ok(()),
                        Err(retry_err) if auto && is_context_overflow(retry_err.as_ref()) => {
                            *auto_compact = false;
                            tracing::warn!(
                                reason = "context_overflow",
                                "disabling auto_compact for turn: post-fold compaction overflowed"
                            );
                            Ok(())
                        }
                        Err(other) => Err(other),
                    }
                } else if auto {
                    *auto_compact = false;
                    tracing::warn!(
                        reason = "context_overflow",
                        "disabling auto_compact for turn: compaction overflowed with no outputs to fold"
                    );
                    Ok(())
                } else {
                    Err(err)
                }
            }
            Err(err) => Err(err),
        }
    }

    fn fold_unfolded_outputs(&mut self, input: &[PromptItem]) -> Result<bool> {
        let folded = self.folded_through()?;
        let Some(max_seq) = input
            .iter()
            .filter(|item| item.seq > folded && item.value["type"] == "function_call_output")
            .map(|item| item.seq)
            .max()
        else {
            return Ok(false);
        };
        self.set_fold(max_seq, true)?;
        Ok(true)
    }

    /// Fold unfolded `function_call_output` items from earlier turns, or from
    /// earlier steps within the current turn strictly before its latest model
    /// output, so the model still sees the tool outputs it has not read yet.
    fn fold_older_unfolded_outputs(&mut self, input: &[PromptItem]) -> Result<bool> {
        let Some(max_seq) = checkpoint::older_output_boundary(
            input,
            self.history.turn_id(),
            self.folded_through()?,
        ) else {
            return Ok(false);
        };
        self.set_fold(max_seq, true)?;
        Ok(true)
    }

    pub fn fold(&mut self, through: Option<i64>) -> Result<String> {
        self.set_fold(through.unwrap_or(self.history.last_seq()), false)?;
        self.context_report()
    }

    /// Pin or unpin one user message. The event is session-level: it opens no turn.
    pub fn pin(&mut self, seq: i64, pinned: bool) -> Result<String> {
        self.history.pin_user_message(seq, pinned)?;
        self.context_report()
    }

    /// Keep sender metadata for projection after compaction.
    fn pinned(&self) -> Result<Vec<(i64, Value)>> {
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
                let raw: String = self.history.db.query_row(
                    "SELECT payload FROM events WHERE session_id=?1 AND seq=?2",
                    rusqlite::params![self.id(), seq],
                    |row| row.get(0),
                )?;
                Ok((seq, serde_json::from_str(&raw)?))
            })
            .collect()
    }

    fn load_image_cached(&self, image: &ImageRef) -> Result<String> {
        {
            let mut cache = self.image_cache.lock().unwrap();
            if let Some(pos) = cache.iter().position(|(key, _)| key == &image.sha256) {
                let entry = cache.remove(pos).unwrap();
                let data = entry.1.clone();
                cache.push_back(entry);
                return Ok(data);
            }
        }
        let data = images::load(&self.history.state, image)?;
        let mut cache = self.image_cache.lock().unwrap();
        if !cache.iter().any(|(key, _)| key == &image.sha256) {
            if cache.len() >= IMAGE_CACHE_CAP {
                cache.pop_front();
            }
            cache.push_back((image.sha256.clone(), data.clone()));
        }
        Ok(data)
    }

    fn inline_images(&self, item: &mut Value) {
        let Some(Value::Array(images)) = item.get_mut("images").map(Value::take) else {
            return;
        };
        let mut inlined = Vec::new();
        for (index, image) in images.into_iter().enumerate() {
            let Ok(image) = serde_json::from_value::<ImageRef>(image) else {
                continue;
            };
            match self.load_image_cached(&image) {
                Ok(data) => inlined.push(json!({
                    "mime": image.mime,
                    "data": data,
                    "name": image.name,
                })),
                Err(_) => {
                    let text = item["content"].as_str().unwrap_or_default();
                    item["content"] =
                        format!("{text}\n{} (file is gone)", image.label(index + 1)).into();
                }
            }
        }
        if !inlined.is_empty() {
            item["images"] = inlined.into();
        }
    }

    /// The items as the model gets them: the images with their bytes.
    fn request_values(&self, items: &[PromptItem]) -> Vec<Value> {
        let mut values = context_budget::values(items);
        for value in &mut values {
            self.inline_images(value);
        }
        values
    }

    fn view<'a>(&self, items: &'a [PromptItem]) -> Result<std::borrow::Cow<'a, [PromptItem]>> {
        Ok(checkpoint::project(items, self.folded_through()?))
    }

    fn meter(&self, estimate: usize) -> Result<(String, bool)> {
        let (cost, input, cached): (Option<f64>, Option<u64>, Option<u64>) = self.history.db.query_row(
            "SELECT CASE WHEN count(*)=count(json_extract(payload,'$.cost_usd')) THEN sum(json_extract(payload,'$.cost_usd')) END,
            sum(json_extract(payload,'$.input_tokens')),
            CASE WHEN count(*)=count(json_extract(payload,'$.cached_input_tokens')) THEN sum(json_extract(payload,'$.cached_input_tokens')) END
            FROM events WHERE session_id IN (WITH RECURSIVE tree(id) AS (
                SELECT ?1 UNION ALL SELECT s.id FROM sessions s JOIN tree ON s.parent_session=tree.id
             ) SELECT id FROM tree) AND kind='model_usage'",
            [self.id()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        let mut line = format!(
            "[Praxis meter · context ~{}/{} tokens · seq {}",
            crate::rpc::format::compact(estimate as u64),
            crate::rpc::format::compact(self.context_budget() as u64),
            self.history.last_seq()
        );
        if let Some(cost) = cost {
            line.push_str(&format!(
                " · cumulative incl. subagents {}",
                crate::rpc::format::format_cost(cost)
            ));
        }
        if let (Some(n), Some(c)) = (input, cached) {
            line.push_str(&format!(" · cache {}", crate::rpc::format::hit_rate(c, n)));
        }
        let todos = self.history.todo_items()?;
        if !todos.is_empty() {
            line.push_str(&format!(" · {}", todo::report(&todos)));
            if let Some(item) = todos
                .iter()
                .find(|item| item.status == "in_progress")
                .or_else(|| todos.iter().find(|item| item.status == "pending"))
            {
                line.push_str(&format!(
                    " · #{} {} · praxis.todo.get()",
                    item.id,
                    item.text
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                        .chars()
                        .take(100)
                        .collect::<String>()
                ));
            }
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
        Ok((line, todos.iter().any(|item| item.status != "done")))
    }

    pub fn diff(&self, range: &crate::rpc::types::TurnRange) -> Result<Value> {
        let mut diff = undo::diff(&self.history, range)?;
        if range.to_turn.is_none() && range.path.is_none() {
            crate::history::review::attach(&self.history, &range.from_turn, &mut diff)?;
        }
        Ok(diff)
    }

    pub(crate) fn archive(&self, view: &str) -> Result<Value> {
        Ok(json!(crate::history::recap::read(
            &self.history.db,
            self.id(),
            view,
            None,
            20
        )?))
    }

    pub fn context_json(&self) -> Result<Value> {
        let stats = self.context_stats()?;
        let cached = self.cached_snapshot()?;
        let pinned: Vec<Value> = self
            .pinned()?
            .into_iter()
            .map(|(seq, message)| json!({"seq": seq, "text": message["content"]}))
            .collect();
        let mut obj = serde_json::Map::new();
        obj.insert("session_id".into(), json!(self.id()));
        obj.insert("estimated_tokens".into(), json!(stats.estimated_tokens));
        if let Some(measured) = stats.measured_input_tokens {
            obj.insert("measured_input_tokens".into(), json!(measured));
        }
        obj.insert("input_budget".into(), json!(stats.input_budget));
        obj.insert("context_window".into(), json!(stats.context_window));
        if let Some(at) = stats.auto_compact_at {
            obj.insert("auto_compact_at".into(), json!(at));
        }
        obj.insert(
            "reserve_output_tokens".into(),
            json!(stats.reserve_output_tokens),
        );
        obj.insert(
            "max_output_tokens".into(),
            json!(stats.reserve_output_tokens),
        );
        obj.insert(
            "current_output_budget".into(),
            json!(stats.current_output_budget),
        );
        if let Some(reason) = &stats.last_compaction_reason {
            obj.insert("last_compaction_reason".into(), json!(reason));
        }
        obj.insert(
            "compacted_through_seq".into(),
            json!(stats.compacted_through_seq),
        );
        obj.insert("folded_through_seq".into(), json!(self.folded_through()?));
        obj.insert(
            "documents".into(),
            context::documents_json(&cached.snapshot),
        );
        obj.insert("pinned".into(), json!(pinned));
        Ok(Value::Object(obj))
    }

    pub fn context_report(&self) -> Result<String> {
        Ok(crate::rpc::format::context_report(&self.context_json()?))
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

    pub(crate) fn snapshot_project_trusted(&self) -> bool {
        self.cached_snapshot()
            .map(|cached| cached.snapshot.project_trusted)
            .unwrap_or(self.project_trusted)
    }

    /// Re-read the entry files between turns. A new snapshot is recorded only
    /// when a path or the content changed.
    pub fn reload(&mut self, config: &Config) -> Result<String> {
        let has_base_url_override = config
            .show_json()
            .get("model.base_url")
            .and_then(|entry| entry.get("source"))
            .and_then(Value::as_str)
            .is_some_and(|source| source == "CLI" || source == "PRAXIS_BASE_URL");
        if has_base_url_override {
            let catalog = config.model_catalog();
            catalog.add_env_references(&mut self.fixed.model.env_references);
            self.catalog = catalog;
        } else {
            let models_path = config.config_path.with_file_name("models.json");
            match ModelCatalog::load(&models_path, &config.state_dir) {
                Ok((catalog, _)) => {
                    catalog.add_env_references(&mut self.fixed.model.env_references);
                    self.catalog = catalog;
                }
                Err(error) => {
                    tracing::warn!(
                        path = %models_path.display(),
                        error = %error,
                        "failed to reload model catalog; keeping previous catalog"
                    );
                }
            }
        }
        self.fixed.mcp_env_references = config.mcp_env_references.clone();
        let report = reload_history(&mut self.history, &mut self.fixed, config)?;
        self.apply_reloaded_config(config)?;
        Ok(report)
    }

    fn apply_reloaded_config(&mut self, config: &Config) -> Result<()> {
        let mut env_references = self.fixed.model.env_references.clone();
        env_references.extend(config.mcp_env_references.iter().cloned());
        let mcp = Mcp::new(
            config.mcp.clone(),
            &self.history.workspace,
            &self.fixed.execution,
            &env_references,
        )?;
        self.project_trusted = config.project_trusted;
        self.fixed.mcp_env_references = config.mcp_env_references.clone();
        self.fixed.sandbox = config.sandbox.clone();
        self.skills = Skills::from_config(config);
        self.hooks = Hooks::from_config(config);
        self.hook_kernels = None;
        self.mcp = mcp;
        self.stored_config_cache = None;
        Ok(())
    }

    /// Line and estimated token counts of the memory entries in the snapshot
    /// this session currently uses.
    pub fn report(&self) -> Result<String> {
        let cached = self.cached_snapshot()?;
        Ok(context::report(&cached.snapshot))
    }

    fn latest_model_usage_payload(&self, is_acp: bool) -> Result<Option<Value>> {
        let after_seq = if is_acp { 0 } else { self.context_epoch()? };
        let row = self.history.db.query_row(
            "SELECT payload FROM events WHERE session_id=?1 AND kind='model_usage'
             AND seq>?2 AND COALESCE(json_extract(payload,'$.purpose'),'turn')='turn'
             ORDER BY seq DESC LIMIT 1",
            rusqlite::params![self.id(), after_seq],
            |row| row.get::<_, String>(0),
        );
        match row {
            Ok(raw) => Ok(serde_json::from_str::<Value>(&raw).ok()),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn effective_context_window(&self, latest_usage: Option<&Value>) -> usize {
        latest_usage
            .and_then(|payload| payload["context_window"].as_u64())
            .and_then(|n| usize::try_from(n).ok())
            .filter(|&n| n > 0)
            .unwrap_or(self.fixed.model.context_window)
    }

    pub fn context_stats(&self) -> Result<ContextStats> {
        let cached = self.cached_snapshot()?;
        let history = self.replay(true)?;
        let items = self.view(&history)?;
        let estimated_tokens =
            context_budget::estimate(&cached.instructions, &cached.tools, &items);
        let (backend, _, _) = crate::history::session_backend(&self.history.state, self.id())?;
        let is_acp = backend == "acp";
        let latest_usage = self.latest_model_usage_payload(is_acp)?;
        let reported_window = latest_usage
            .as_ref()
            .and_then(|payload| payload["context_window"].as_u64())
            .and_then(|n| usize::try_from(n).ok())
            .filter(|&n| n > 0);
        let context_window = reported_window.unwrap_or(self.fixed.model.context_window);
        let budget = if let Some(window) = reported_window {
            window.saturating_sub(self.fixed.model.reserve_output_tokens)
        } else {
            self.context_budget()
        };
        let (mut measured_input_tokens, mut budget_input, mut budget_estimated) =
            self.input_for_budget(estimated_tokens)?;
        if is_acp && let Some(payload) = latest_usage.as_ref() {
            let persisted_measured = payload["context_used"]
                .as_u64()
                .and_then(|n| usize::try_from(n).ok());
            if let Some(measured) = persisted_measured {
                measured_input_tokens = Some(measured);
                budget_input = measured;
                budget_estimated = false;
            }
        }
        // ACP controls its own context and does not run the native compaction loop.
        let auto_compact_at = if is_acp {
            None
        } else {
            budget::auto_compact_threshold(context_window, self.fixed.context.auto_compact)
        };
        let current_output_budget = budget::dynamic_output_budget(
            context_window,
            self.fixed.model.reserve_output_tokens,
            budget_input,
            budget_estimated,
        );
        let latest = self.history.latest_context_compact()?;
        Ok(ContextStats {
            context_window,
            reserve_output_tokens: self.fixed.model.reserve_output_tokens,
            input_budget: budget,
            estimated_tokens: budget_input,
            measured_input_tokens,
            auto_compact_at,
            current_output_budget,
            last_compaction_reason: latest
                .as_ref()
                .and_then(|event| event.payload["reason"].as_str())
                .map(str::to_owned),
            compacted_through_seq: latest.and_then(|event| event.payload["to_seq"].as_i64()),
        })
    }

    pub fn compact(&mut self, model: &mut impl Provider) -> Result<ContextStats> {
        self.prepare_turn();
        let instructions = self.compact_instructions.take();
        let history = self.restore()?;
        let mut units = checkpoint::turn_units(&history);
        let Some(tail) = units.pop().filter(|_| !units.is_empty()) else {
            self.cancellation.check()?;
            return self.context_stats();
        };
        self.summarize(
            Some(model),
            &history,
            &units,
            &tail,
            instructions.as_deref(),
            None,
            CompactReason::Manual,
        )?;
        self.context_stats()
    }

    /// Ask the model for a handoff summary of `history` and build the
    /// checkpoint that stands for `before` and keeps `tail` as it is. `None`
    /// when the checkpoint would not make the context smaller.
    #[allow(clippy::too_many_arguments)]
    fn summarize(
        &mut self,
        model: Option<&mut dyn Provider>,
        history: &[PromptItem],
        before: &[checkpoint::PromptUnit],
        tail: &checkpoint::PromptUnit,
        request: Option<&str>,
        in_turn: Option<(bool, &[PromptItem])>,
        reason: CompactReason,
    ) -> Result<Option<SummaryWithPinned>> {
        let started = Instant::now();
        let (auto, settled) = in_turn.unwrap_or((false, history));
        let mut payload = json!({
            "reason": reason.as_str(),
            "auto": auto,
            "emergency": model.is_none(),
        });
        self.history
            .event_in(&tail.turn, "compact_started", &payload)?;
        payload["start_seq"] = self.history.written_seq().into();
        let result = (|| -> Result<_> {
            let (mut compacted, pinned) =
                self.build_summary(model, history, before, tail, request, settled)?;
            payload["retained_user_seqs"] = json!(
                pinned
                    .iter()
                    .filter(|item| item.turn == "context-recent")
                    .map(|item| item.seq)
                    .collect::<Vec<_>>()
            );
            payload["estimated_before"] = compacted.estimated_before.into();
            payload["estimated_after"] = compacted.estimated_after.into();
            if compacted.estimated_after >= compacted.estimated_before {
                return Ok(None);
            };
            if in_turn.is_some() {
                compacted.tail_start_seq = tail.items[0].seq;
            } else {
                let budget = self.context_budget();
                if compacted.estimated_after > budget {
                    return Err(format!(
                        "context still needs about {} tokens after compaction, exceeding the \
                 {}-token input budget",
                        crate::rpc::format::compact(compacted.estimated_after as u64),
                        crate::rpc::format::compact(budget as u64)
                    )
                    .into());
                }
            }
            let cancellation = self.cancellation.clone();
            payload["duration_ms"] = json!(started.elapsed().as_millis());
            let preserve_fold = in_turn.is_some();
            cancellation.while_running(|| {
                self.record_compact(&tail.turn, &compacted, payload.clone(), preserve_fold)
            })?;
            Ok(Some((compacted, pinned)))
        })();
        if !matches!(result, Ok(Some(_))) {
            payload["duration_ms"] = json!(started.elapsed().as_millis());
            let kind = if let Err(error) = &result {
                payload["error"] = error.to_string().into();
                "compact_failed"
            } else {
                "compact_skipped"
            };
            self.history.event_in(&tail.turn, kind, &payload)?;
        }
        result
    }

    fn build_summary(
        &mut self,
        model: Option<&mut dyn Provider>,
        history: &[PromptItem],
        before: &[checkpoint::PromptUnit],
        tail: &checkpoint::PromptUnit,
        request: Option<&str>,
        settled: &[PromptItem],
    ) -> Result<SummaryWithPinned> {
        let cached = self.cached_snapshot()?;
        let tools = &cached.tools;
        let instructions = &cached.instructions;
        let items = self.view(history)?;
        let turn = &tail.turn;
        let summary = if let Some(model) = model {
            // The summarizer reads the settled part only.
            let settled_view = self.view(settled)?;
            let summary_estimate = context_budget::estimate(instructions, tools, &settled_view);
            let summary_max_output = budget::summary_output_budget(
                self.fixed.model.context_window,
                self.fixed.model.reserve_output_tokens,
                summary_estimate,
                true,
            );
            let mut input = context_budget::compaction_input(&settled_view, request);
            // A reply that is not a usable summary goes back to the model with
            // what was wrong, as in a turn.
            let mut attempts = 0usize;
            loop {
                let response = model.respond(json!({
                    "input": input,
                    "instructions": instructions,
                    "tools": tools,
                    "tool_choice": "none",
                    "max_output_tokens": summary_max_output,
                    "turn_id": turn,
                    "store": false,
                    "stream": false
                }))?;
                self.record_response_usage(&response, "compact", Some(turn))?;
                self.cancellation.check()?;
                let (reason, note) = if response.output_limit {
                    (
                        "output_limit",
                        "Your summary reached the output limit and was cut off. Write a shorter handoff summary.",
                    )
                } else if response
                    .output
                    .iter()
                    .any(|item| item["type"] == "function_call")
                {
                    (
                        "unexpected_tool_call",
                        "Tools cannot run during compaction. Reply with the handoff summary as text.",
                    )
                } else {
                    let summary = final_text(&response.output).trim().to_owned();
                    if !summary.is_empty() {
                        break summary;
                    }
                    (
                        "empty_text",
                        "Your reply had no text. Reply with the handoff summary as text.",
                    )
                };
                attempts += 1;
                tracing::warn!(
                    attempt = attempts,
                    reason,
                    "compaction summary attempt unusable; retrying"
                );
                if attempts >= 3 {
                    return Err("compaction model failed to produce a text summary".into());
                }
                input.push(json!({"role": "user", "content": note}));
            }
        } else {
            let files = self.history.changed_paths_before(tail.first_seq())?;
            checkpoint::emergency_summary(settled, &files)
        };

        let tail_start_seq = tail.first_seq();
        let pinned = self.pinned()?;
        let mut pinned_items: Vec<PromptItem> = pinned
            .iter()
            .filter(|(seq, _)| *seq < tail_start_seq)
            .map(|(seq, message)| pinned_item(*seq, message))
            .collect();
        let mut compacted = context_budget::compacted_summary(
            &items,
            summary,
            &pinned_items,
            tail,
            checkpoint::source_range(history, before),
            instructions,
            tools,
        );
        let mut stmt = self.history.db.prepare(
            "SELECT seq, payload->>'content' FROM events WHERE session_id=?1 AND seq<?2
             AND kind='user_message' AND payload->>'from' IS NULL AND length(payload->>'content')>0
             AND seq > COALESCE((SELECT seq FROM events WHERE session_id=?1
                AND kind='context_compact' AND payload->>'reason'='plan_fresh' ORDER BY seq DESC LIMIT 1), 0)
             ORDER BY seq DESC LIMIT 3",
        )?;
        let recent = stmt
            .query_map(rusqlite::params![self.id(), tail_start_seq], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?
            .collect::<rusqlite::Result<Vec<(i64, String)>>>()?;
        let added = checkpoint::retain_recent(
            &mut pinned_items,
            recent,
            self.context_budget(),
            compacted.estimated_before,
            compacted.estimated_after,
            context_budget::item_tokens,
        );
        compacted.estimated_after += added;
        Ok((compacted, pinned_items))
    }

    fn record_compact(
        &mut self,
        turn: &str,
        compacted: &context_budget::CompactedSummary,
        mut payload: Value,
        preserve_fold: bool,
    ) -> Result<()> {
        if preserve_fold {
            let folded = self.folded_through()?;
            if folded >= compacted.tail_start_seq {
                payload["through"] = folded.into();
            }
        }
        payload["from_seq"] = compacted.source_from_seq.into();
        payload["to_seq"] = compacted.source_to_seq.into();
        payload["summary"] = compacted.summary.clone().into();
        payload["tail_start_seq"] = compacted.tail_start_seq.into();
        self.history.event_in(turn, "context_compact", &payload)
    }

    /// All calls in the planning response are paired. Keep the approved text
    /// outside the summary, before any user messages queued during approval.
    fn execute_plan(
        &mut self,
        model: &mut impl Provider,
        input: &mut Vec<PromptItem>,
        execution: mode::plan::Execution,
    ) -> Result<()> {
        use mode::PlanContext;
        self.cancellation.check()?;
        let turn = self.history.turn_id().to_owned();
        let note = format!(
            "The user approved this plan. Execute it in build mode.\n{}\n\n{}",
            permissions_note(&self.effective_config()?.sandbox),
            execution.plan,
        );
        self.history
            .event("plan_approved", &json!({"content": note}))?;
        let approved = note_item(note, self.history.written_seq(), &turn);
        let tail = checkpoint::PromptUnit {
            turn,
            items: vec![approved],
        };
        let (compacted, pinned) = match execution.context {
            PlanContext::Keep => {
                input.extend(tail.items);
                return Ok(());
            }
            PlanContext::Compact => {
                let before = checkpoint::turn_units(input);
                let result = self.summarize(
                    Some(model), input, &before, &tail,
                    Some("Keep implementation constraints, relevant files and findings. The approved plan follows verbatim. Do not repeat it or ask for approval again."),
                    Some((false, input)), CompactReason::PlanExecution,
                )?;
                let Some(result) = result else {
                    input.extend(tail.items);
                    return Ok(());
                };
                result
            }
            PlanContext::Fresh => {
                let before = checkpoint::turn_units(input);
                let pinned: Vec<_> = self
                    .pinned()?
                    .into_iter()
                    .map(|(seq, msg)| pinned_item(seq, &msg))
                    .collect();
                let cached = self.cached_snapshot()?;
                let compacted = context_budget::compacted_summary(
                    &self.view(input)?,
                    "Earlier conversation omitted at the user's request.".into(),
                    &pinned,
                    &tail,
                    checkpoint::source_range(input, &before),
                    &cached.instructions,
                    &cached.tools,
                );
                let payload = json!({"reason": "plan_fresh", "auto": false, "emergency": false,
                    "estimated_before": compacted.estimated_before, "estimated_after": compacted.estimated_after});
                self.cancellation.clone().while_running(|| {
                    self.record_compact(&tail.turn, &compacted, payload, false)
                })?;
                (compacted, pinned)
            }
        };
        *input = self.compacted_input(compacted, pinned, tail);
        Ok(())
    }

    /// Compact before the next request of the open turn: the settled turns
    /// in `input` become a summary, the open turn stays as it is. Returns
    /// whether the context was rewritten.
    fn compact_in_turn(
        &mut self,
        model: Option<&mut dyn Provider>,
        input: &mut Vec<PromptItem>,
        request: Option<&str>,
        auto: bool,
        reason: CompactReason,
    ) -> Result<bool> {
        let Some((settled, before, tail)) = checkpoint::open_turn(input, self.history.turn_id())
        else {
            return Ok(false);
        };
        let Some((compacted, pinned)) = self.summarize(
            model,
            input,
            &before,
            &tail,
            request,
            Some((auto, settled)),
            reason,
        )?
        else {
            return Ok(false);
        };
        *input = self.compacted_input(compacted, pinned, tail);
        Ok(true)
    }

    fn compacted_input(
        &self,
        compacted: context_budget::CompactedSummary,
        pinned: Vec<PromptItem>,
        tail: checkpoint::PromptUnit,
    ) -> Vec<PromptItem> {
        let summary = checkpoint::summary_item(
            compacted.summary,
            self.history.written_seq(),
            compacted.source_from_seq,
            compacted.source_to_seq,
        );
        checkpoint::compacted_input(summary, pinned, tail)
    }

    /// The instructions of the newest `praxis.context.compact()` of the open
    /// turn not acted on yet, as `Some("")` when it gave none.
    fn compact_request(&mut self) -> Result<Option<String>> {
        use rusqlite::OptionalExtension;
        let request: Option<(i64, String)> = self
            .history
            .db
            .query_row(
                "SELECT seq, COALESCE(json_extract(payload,'$.instructions'),'') FROM events
                 WHERE session_id=?1 AND turn_id=?2 AND kind='context_compact_requested' AND seq>?3
                 ORDER BY seq DESC LIMIT 1",
                rusqlite::params![self.id(), self.history.turn_id(), self.compact_noted],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        Ok(request.map(|(seq, text)| {
            self.compact_noted = seq;
            text
        }))
    }

    /// The view sent with a model request: the working view plus the plan
    /// rules in plan mode and recalled
    /// persistent memories.
    fn request_view<'a>(
        &self,
        input: &'a [PromptItem],
    ) -> Result<std::borrow::Cow<'a, [PromptItem]>> {
        let mut view = self.view(input)?;
        if self.history.mode()? == Mode::Plan {
            view.to_mut().push(note_item(
                mode::PLAN_RULES,
                self.history.last_seq(),
                self.history.turn_id(),
            ));
        }
        if let Some(note) = self.memory_note(&view) {
            view.to_mut().push(note_item(
                note,
                self.history.last_seq(),
                self.history.turn_id(),
            ));
        }
        Ok(view)
    }

    fn latest_user_query(&self, items: &[PromptItem]) -> Result<Option<String>> {
        use rusqlite::OptionalExtension;
        let from_db: Option<Option<String>> = self
            .history
            .db
            .query_row(
                "SELECT json_extract(payload, '$.content') FROM events
                 WHERE session_id=?1 AND kind='user_message'
                 ORDER BY seq DESC LIMIT 1",
                [self.id()],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(Some(text)) = from_db {
            return Ok(Some(text));
        }
        Ok(items.iter().rev().find_map(|item| {
            if item.value["role"] != "user"
                || item.turn.starts_with("context-")
                || matches!(item.turn.as_str(), "todo" | "mode" | "sandbox")
            {
                return None;
            }
            let text = item.value["content"].as_str()?;
            if text.starts_with("<skill ") || text.starts_with("<praxis-memory>") {
                return None;
            }
            Some(text.to_owned())
        }))
    }

    fn memory_note(&self, items: &[PromptItem]) -> Option<String> {
        match self.try_memory_note(items) {
            Ok(note) => note,
            Err(err) => {
                tracing::warn!(
                    session_id = %self.id(),
                    error = %err,
                    "failed to recall memories for turn"
                );
                None
            }
        }
    }

    fn try_memory_note(&self, items: &[PromptItem]) -> Result<Option<String>> {
        let config_dir = self.fixed.config_path.as_deref().and_then(Path::parent);
        let project_memory_dir = if self.project_trusted {
            self.cached_snapshot()
                .ok()
                .and_then(|cached| context::memory_dir(&cached.snapshot, "project").ok())
        } else {
            None
        };
        let memory_dir = project_memory_dir
            .as_deref()
            .map(|dir| dir.strip_prefix(&self.history.workspace).unwrap_or(dir))
            .and_then(|path| path.to_str());
        let ctx = crate::memory::MemoryContext::from_paths(
            &self.history.state,
            config_dir,
            Some(&self.history.workspace),
            memory_dir,
            self.project_trusted,
        );
        let settings = crate::memory::get_settings(&ctx)?;
        if settings.mode == crate::memory::MemoryMode::Off {
            return Ok(None);
        }
        let query = self.latest_user_query(items)?.unwrap_or_default();
        let mode = settings.mode;
        let recalled = crate::memory::recall_with_settings(&ctx, &query, settings)?;
        if recalled.is_empty() {
            return Ok(None);
        }
        let note = crate::memory::format_recall_note(mode, &recalled);
        Ok((!note.is_empty()).then_some(note))
    }

    fn context_epoch(&self) -> Result<i64> {
        Ok(self.history.db.query_row(
            "SELECT COALESCE((SELECT seq FROM events WHERE session_id=?1 AND kind IN ('context_fold','context_compact') ORDER BY seq DESC LIMIT 1), 0)",
            [self.id()],
            |row| row.get(0),
        )?)
    }

    fn input_for_budget(&self, estimated: usize) -> Result<(Option<usize>, usize, bool)> {
        Ok(budget::input_for_budget(
            self.measured.as_ref(),
            &self.fixed.model.key,
            self.context_epoch()?,
            estimated,
        ))
    }

    pub(crate) fn context_status_json(&self, estimated_input: usize) -> Result<Value> {
        let window = self.fixed.model.context_window;
        let max_output = self.fixed.model.reserve_output_tokens;
        let (measured_input, budget_input, budget_estimated) =
            self.input_for_budget(estimated_input)?;
        let auto_compact_at =
            budget::auto_compact_threshold(window, self.fixed.context.auto_compact);
        let current_output_budget =
            budget::dynamic_output_budget(window, max_output, budget_input, budget_estimated);
        let remaining_before_compact =
            budget::remaining_before_compact(auto_compact_at, budget_input);
        let last_compaction = self.history.latest_context_compact()?.map(|event| {
            json!({
                "seq": event.seq,
                "reason": event.payload.get("reason").cloned().unwrap_or(Value::Null),
                "auto": event.payload.get("auto").cloned().unwrap_or(json!(false)),
                "emergency": event.payload.get("emergency").cloned().unwrap_or(json!(false)),
                "from_seq": event.payload.get("from_seq").cloned().unwrap_or(Value::Null),
                "to_seq": event.payload.get("to_seq").cloned().unwrap_or(Value::Null),
                "estimated_before": event.payload.get("estimated_before").cloned().unwrap_or(Value::Null),
                "estimated_after": event.payload.get("estimated_after").cloned().unwrap_or(Value::Null),
            })
        });
        Ok(json!({
            "window": window,
            "estimated_input": budget_input,
            "measured_input": measured_input,
            "auto_compact_at": auto_compact_at,
            "remaining_before_compact": remaining_before_compact,
            "max_output": max_output,
            "current_output_budget": current_output_budget,
            "last_compaction": last_compaction,
            "folded_through_seq": self.folded_through()?,
        }))
    }

    fn context_budget(&self) -> usize {
        self.fixed.model.context_window
    }

    /// Answer one message. Nobody is asked, so no program leaves the sandbox.
    pub fn turn(&mut self, model: &mut impl Provider, prompt: &str) -> Result<String> {
        self.run_turn(prompt, &[], None, None, None, &mut Refuse, |_| Ok(model))
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn turn_from(
        &mut self,
        model: &mut impl Provider,
        prompt: &str,
        images: &[ImageRef],
        source_seq: Option<i64>,
        origin: Option<&Value>,
        source: Option<&AgentSource>,
        approver: &mut dyn Approver,
    ) -> Result<String> {
        self.run_turn(prompt, images, source_seq, origin, source, approver, |_| {
            Ok(model)
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn turn_from_with<P: Provider>(
        &mut self,
        make_model: impl FnOnce(&mut Self) -> Result<P>,
        prompt: &str,
        images: &[ImageRef],
        source_seq: Option<i64>,
        origin: Option<&Value>,
        source: Option<&AgentSource>,
        approver: &mut dyn Approver,
    ) -> Result<String> {
        self.run_turn(
            prompt, images, source_seq, origin, source, approver, make_model,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn run_turn<P: Provider>(
        &mut self,
        prompt: &str,
        images: &[ImageRef],
        source_seq: Option<i64>,
        origin: Option<&Value>,
        source: Option<&AgentSource>,
        approver: &mut dyn Approver,
        make_model: impl FnOnce(&mut Self) -> Result<P>,
    ) -> Result<String> {
        self.prepare_turn();
        self.history.begin_turn()?;
        let span = tracing::info_span!(
            "turn",
            session_id = %self.history.session,
            turn_id = %self.history.turn_id(),
        );
        let _enter = span.enter();
        let result = self.turn_inner(
            prompt, images, source_seq, origin, source, approver, make_model,
        );
        self.finish_turn(result)
    }

    #[allow(clippy::too_many_arguments)]
    fn turn_inner<P: Provider>(
        &mut self,
        prompt: &str,
        images: &[ImageRef],
        source_seq: Option<i64>,
        origin: Option<&Value>,
        source: Option<&AgentSource>,
        approver: &mut dyn Approver,
        make_model: impl FnOnce(&mut Self) -> Result<P>,
    ) -> Result<String> {
        self.mark_unknown()?;
        self.cancellation.check()?;
        let mut input = self.restore()?;
        self.cancellation.check()?;
        let pending_injects = std::mem::take(&mut self.pending_injects);
        if !pending_injects.is_empty() {
            self.append_steers(&mut input, pending_injects)?;
        }
        let mut user = json!({"role": "user", "content": prompt});
        if !images.is_empty() {
            user["images"] = json!(images);
        }
        if let Some(seq) = source_seq {
            user["source_seq"] = json!(seq);
        }
        if let Some(origin) = origin {
            user["origin"] = origin.clone();
        }
        if let Some(source) = source {
            user["from"] = json!(source.id);
            if let Some(name) = source.name {
                user["from_name"] = json!(name);
            }
            user["depth"] = json!(source.depth);
            if let Some(id) = source.question_id {
                user["kind"] = json!("question");
                user["question_id"] = json!(id);
            }
        }
        attach_expanded_skills(&self.skills, prompt, source.is_none(), &mut user);
        self.history.event("user_message", &user)?;
        if source.is_none() {
            self.update_subtitle(prompt, self.history.written_seq());
        }
        push_user_message(
            &mut input,
            user,
            self.history.written_seq(),
            self.history.turn_id().to_owned(),
        );
        if let Some(text) = self.goal_note()? {
            input.push(note_item(
                text,
                self.history.written_seq(),
                self.history.turn_id(),
            ));
        }
        if let Some(note) = crate::forum::related_threads(&self.history.db, prompt)? {
            input.push(note_item(
                note,
                self.history.written_seq(),
                self.history.turn_id(),
            ));
        }
        let mut model = make_model(self)?;
        let (out, suggested) = self.converse(&mut model, &mut input, approver)?;
        self.cancellation.check()?;
        let cleanup = self.history.processes().cleanup();
        self.save_changes()?;
        cleanup?;
        let mut finished = json!({"text": out});
        if suggested && self.history.mode()? != Mode::Plan {
            let k = &self.history.knowledge;
            finished["suggestions"] = json!({
                "memory": self.hosted && self.project_trusted && !k.memory_saved && crate::memory::automatic_enabled(&self.history.db)?,
                "forum": !k.forum_shared,
            });
        }
        self.history.finish_turn(&finished)?;
        Ok(out)
    }

    /// Tell the model about todo edits the user made since its last request,
    /// as a note at the end of the input instead of changing the prefix.
    fn append_todo_note(&mut self, input: &mut Vec<PromptItem>) -> Result<()> {
        let Some((seq, items)) = self.history.latest_user_todo()? else {
            return Ok(());
        };
        if seq <= self.todo_noted {
            return Ok(());
        }
        input.push(note_item(todo::note(&items), seq, "todo"));
        self.todo_noted = seq;
        Ok(())
    }

    /// Tell the model about a user mode switch at the end of the request,
    /// without changing the stable prompt prefix.
    fn append_mode_note(&mut self, input: &mut Vec<PromptItem>) -> Result<()> {
        if let Some((seq, mode)) = self.history.latest_user_mode()?
            && seq > self.mode_noted
        {
            input.push(note_item(
                format!("The session switched to {} mode.", mode.as_str()),
                seq,
                "mode",
            ));
            self.mode_noted = seq;
        }
        Ok(())
    }

    fn append_sandbox_note(&mut self, input: &mut Vec<PromptItem>) -> Result<()> {
        let Some((seq, _)) = self.history.latest_user_sandbox()? else {
            return Ok(());
        };
        if seq <= self.sandbox_noted {
            return Ok(());
        }
        let sandbox = self.effective_config()?.sandbox;
        input.push(note_item(permissions_note(&sandbox), seq, "sandbox"));
        self.sandbox_noted = seq;
        Ok(())
    }

    fn append_steers(
        &mut self,
        input: &mut Vec<PromptItem>,
        steers: Vec<InboxMessage>,
    ) -> Result<()> {
        let mut latest_user = None;
        for message in steers {
            if let Some(sender) = message.from.as_deref().filter(|s| s.starts_with("remote:"))
                && !crate::history::delivery::claim_steer(
                    &self.history.db,
                    &self.history.session,
                    self.history.turn_id(),
                    message.seq,
                    sender,
                )?
            {
                continue;
            }
            if let Some(items) = message.todo {
                let turn = self.history.turn_id().to_owned();
                self.history.write_todo(&turn, &items)?;
                input.push(note_item(
                    todo::note(&items),
                    self.history.written_seq(),
                    &turn,
                ));
                continue;
            }
            if let Some(mode) = message.mode {
                let turn = self.history.turn_id().to_owned();
                self.history.set_mode(&turn, mode)?;
                input.push(note_item(
                    format!("The session switched to {} mode.", mode.as_str()),
                    self.history.written_seq(),
                    &turn,
                ));
                continue;
            }
            if let Some(permissions) = message.sandbox {
                let turn = self.history.turn_id().to_owned();
                self.history.set_permissions(&turn, permissions)?;
                let effective = self.effective_config()?.sandbox;
                input.push(note_item(
                    permissions_note(&effective),
                    self.history.written_seq(),
                    &turn,
                ));
                continue;
            }
            let mut user = json!({
                "role": "user",
                "content": message.text,
                "source_seq": message.seq,
            });
            if !message.images.is_empty() {
                user["images"] = json!(message.images);
            }
            if let Some(origin) = message.origin {
                user["origin"] = origin;
            }
            let from_user = message.from.is_none();
            if let Some(from) = message.from {
                user["from"] = json!(from);
                if let Some(name) = message.from_name {
                    user["from_name"] = json!(name);
                }
                user["depth"] = json!(message.depth);
            }
            attach_expanded_skills(&self.skills, &message.text, from_user, &mut user);
            self.history.event("user_message", &user)?;
            if from_user {
                latest_user = Some((message.text, self.history.written_seq()));
            }
            push_user_message(
                input,
                user,
                self.history.written_seq(),
                self.history.turn_id().to_owned(),
            );
        }
        if let Some((text, seq)) = latest_user {
            self.update_subtitle(&text, seq);
        }
        Ok(())
    }

    // Only a tool's own todo edit can arm a check. A later user edit, steer or
    // mode switch supersedes it, even if the replacement list is unfinished.
    fn unfinished_turn_todos(&self, after: i64) -> Result<Option<String>> {
        use rusqlite::OptionalExtension;
        let payload: Option<String> = self
            .history
            .db
            .query_row(
                "SELECT payload FROM events AS t WHERE session_id=?1 AND turn_id=?2
             AND kind='todo_updated' AND seq=(
                SELECT MAX(seq) FROM events WHERE session_id=?1 AND seq>?3
                AND kind IN ('todo_updated','user_message','mode_changed','goal_set','goal_done'))
             AND (SELECT kind FROM events WHERE session_id=?1 AND turn_id=?2 AND seq<t.seq
                  AND kind IN ('execution_started','execution_finished')
                  ORDER BY seq DESC LIMIT 1)='execution_started'",
                rusqlite::params![self.id(), self.history.turn_id(), after],
                |row| row.get(0),
            )
            .optional()?;
        let Some(payload) = payload else {
            return Ok(None);
        };
        let mut items = todo::parse_items(&serde_json::from_str(&payload)?)?;
        items.retain(|item| item.status != "done");
        if items.is_empty()
            || self.history.mode()? == Mode::Plan
            || self.history.goal_state()?.is_some_and(|goal| !goal.done)
            || self.history.auto_state()?.is_some()
        {
            return Ok(None);
        }
        Ok(Some(todo::list(&items)))
    }

    /// One round of the conversation: ask the model, run the programs it
    /// returns and hand the results back, until it answers with text. Every
    /// record stays in the turn that is open.
    fn converse(
        &mut self,
        model: &mut impl Provider,
        input: &mut Vec<PromptItem>,
        approver: &mut dyn Approver,
    ) -> Result<(String, bool)> {
        let mut suggested = false;
        let delegation = Delegation::new(self);
        // Automatic compaction stops for the turn once it no longer helps.
        let policy = std::mem::take(&mut self.reuse_compact);
        let mut auto_compact =
            policy != crate::ops::ReuseCompact::Never && self.fixed.context.auto_compact > 0.0;
        let mut requested = (policy == crate::ops::ReuseCompact::Always)
            .then(|| self.compact_instructions.take().unwrap_or_default());
        let mut turn = Turn::default();
        let todo_after = self.history.written_seq();
        'requests: loop {
            self.cancellation.check()?;
            self.sync_session_config(model)?;
            self.append_todo_note(input)?;
            self.append_mode_note(input)?;
            self.append_sandbox_note(input)?;
            let cached = self.cached_snapshot()?;
            let instructions = &cached.instructions;
            let tools = &cached.tools;
            let request = requested.take().or(self.compact_request()?);
            let threshold = budget::auto_compact_threshold(
                self.fixed.model.context_window,
                self.fixed.context.auto_compact,
            );
            let (view, last_estimate) = if request.is_some() {
                self.compact_or_fold_on_overflow(
                    model,
                    input,
                    request.as_deref().filter(|text| !text.is_empty()),
                    &mut auto_compact,
                    false,
                    CompactReason::ModelRequest,
                )?;
                let view = self.request_view(input)?;
                let last_estimate = context_budget::estimate(instructions, tools, &view);
                (view, last_estimate)
            } else {
                let mut view = self.request_view(input)?;
                let mut last_estimate = context_budget::estimate(instructions, tools, &view);
                let (_, mut effective_estimate, _) = self.input_for_budget(last_estimate)?;
                if let Some(at) =
                    budget::compaction_due(auto_compact, threshold, effective_estimate)
                {
                    let before_tokens = effective_estimate;
                    let prev_folded = self.folded_through()?;
                    drop(view);
                    let mut folded_view = None;
                    if self.fold_older_unfolded_outputs(input)? {
                        let new_folded = self.folded_through()?;
                        let folded_count = input
                            .iter()
                            .filter(|item| {
                                item.seq > prev_folded
                                    && item.seq <= new_folded
                                    && item.value["type"] == "function_call_output"
                            })
                            .count();
                        let next_view = self.request_view(input)?;
                        last_estimate = context_budget::estimate(instructions, tools, &next_view);
                        effective_estimate = self.input_for_budget(last_estimate)?.1;
                        let tokens_saved = before_tokens.saturating_sub(effective_estimate);
                        if budget::compaction_due(auto_compact, threshold, effective_estimate)
                            .is_none()
                        {
                            tracing::info!(
                                threshold = at,
                                folded_count,
                                before_tokens,
                                after_tokens = effective_estimate,
                                tokens_saved,
                                "auto-compact threshold hit: pre-fold avoided compaction"
                            );
                            folded_view = Some(next_view);
                        } else {
                            tracing::info!(
                                threshold = at,
                                folded_count,
                                before_tokens,
                                after_tokens = effective_estimate,
                                tokens_saved,
                                "auto-compact threshold hit: pre-fold insufficient, triggering compaction"
                            );
                        }
                    } else {
                        tracing::info!(
                            threshold = at,
                            before_tokens,
                            "auto-compact threshold hit: no older outputs to fold, triggering compaction"
                        );
                    }
                    if let Some(next_view) = folded_view {
                        view = next_view;
                    } else {
                        self.compact_or_fold_on_overflow(
                            model,
                            input,
                            None,
                            &mut auto_compact,
                            true,
                            CompactReason::Threshold,
                        )?;
                        view = self.request_view(input)?;
                        last_estimate = context_budget::estimate(instructions, tools, &view);
                    }
                }
                (view, last_estimate)
            };
            let send_epoch = self.context_epoch()?;
            let (measured_input, budget_input, budget_estimated) =
                self.input_for_budget(last_estimate)?;
            let max_output_tokens = budget::dynamic_output_budget(
                self.fixed.model.context_window,
                self.fixed.model.reserve_output_tokens,
                budget_input,
                budget_estimated,
            );
            let context_status = context_budget::status_json(
                self.fixed.model.context_window,
                budget_input,
                measured_input,
                threshold,
                self.fixed.model.reserve_output_tokens,
                max_output_tokens,
            );
            let (mut meter, unfinished) = self.meter(budget_input)?;
            let k = &self.history.knowledge;
            // A plan is a better end signal than elapsed steps. Use call count only for
            // substantial work without an open checklist or an active goal.
            let suggest_now = !suggested
                && (k.completed || k.calls >= 8)
                && !unfinished
                && self.history.mode()? != Mode::Plan
                && self.history.goal_state()?.is_none_or(|goal| goal.done);
            if suggest_now {
                let remember = self.hosted
                    && self.project_trusted
                    && !k.memory_saved
                    && crate::memory::automatic_enabled(&self.history.db)?;
                if remember || !k.forum_shared {
                    meter.push_str("\n[Before finishing this task, consider reuse. Skip routine, private or duplicate material. Respect sharing preferences.");
                    if remember {
                        meter.push_str(" For a durable rule or decision, check praxis.memory.search and update or create a memory with its source.");
                    }
                    if !k.forum_shared {
                        meter.push_str(" For a verified lesson, reply to an existing forum thread or post the finding, scope and evidence.");
                    }
                    meter.push(']');
                }
            }
            let request_input = self.request_values(&view);
            self.history.mark_seen();
            let hosted_web_search = matches!(
                self.fixed.web.mode,
                crate::config::WebMode::Auto | crate::config::WebMode::Hosted
            )
            .then(|| {
                crate::web_search::route_supports_hosted_probe(
                    self.fixed.model.api,
                    self.fixed.model.provider.as_deref(),
                    self.fixed.model.base_url.as_deref(),
                )
                .then(|| {
                    json!({
                        "tool_name": crate::web_search::hosted_tool_name(
                            self.fixed.model.provider.as_deref(),
                            self.fixed.model.base_url.as_deref(),
                        )
                    })
                })
            })
            .flatten();
            let mut body = json!({
                "input": request_input,
                "meter":meter,
                "context_status": context_status,
                "instructions": instructions,
                "tools": tools,
                "tool_choice": "auto",
                "max_output_tokens": max_output_tokens,
                "turn_id": self.history.turn_id(),
                "store": false,
                "stream": true
            });
            if let Some(hosted) = hosted_web_search {
                body["hosted_web_search"] = hosted;
            }
            self.turn_steps += 1;
            let response = match model.respond(body) {
                Ok(response) => response,
                Err(error) if is_context_overflow(error.as_ref()) => {
                    let before_tokens = last_estimate;
                    while let Some(stage) = turn.recover() {
                        let recovered = match stage {
                            Recovery::Emergency => {
                                auto_compact = false;
                                self.compact_in_turn(
                                    None,
                                    input,
                                    None,
                                    true,
                                    CompactReason::ContextOverflow,
                                )?
                            }
                            Recovery::Summary | Recovery::FoldAndSummarize => {
                                let fold = stage == Recovery::FoldAndSummarize;
                                if fold && !self.fold_unfolded_outputs(input)? {
                                    continue;
                                }
                                // Folding alone can buy enough room even if the summary overflows.
                                match self.compact_in_turn(
                                    Some(model),
                                    input,
                                    None,
                                    true,
                                    CompactReason::ContextOverflow,
                                ) {
                                    Ok(shrank) => fold || shrank,
                                    Err(err) if is_context_overflow(err.as_ref()) => fold,
                                    Err(other) => return Err(other),
                                }
                            }
                        };
                        if recovered {
                            let after_tokens = context_budget::estimate(
                                instructions,
                                tools,
                                &self.request_view(input)?,
                            );
                            tracing::warn!(
                                ?stage,
                                before_tokens,
                                after_tokens,
                                "context overflow recovered"
                            );
                            continue 'requests;
                        }
                        tracing::warn!(
                            ?stage,
                            before_tokens,
                            "context overflow recovery did not shrink input"
                        );
                    }
                    tracing::error!(
                        stage = 3,
                        before_tokens,
                        "context overflow recovery exhausted"
                    );
                    return Err(error);
                }
                Err(error) => return Err(error),
            };
            let same_model = response.model.as_deref().is_none_or(|m| {
                m == self.fixed.model.key || Some(m) == self.fixed.model.name.as_deref()
            });
            if same_model && let Some(usage) = response.usage.filter(|u| u.input_tokens > 0) {
                self.measured = Some(MeasuredInput {
                    model_key: self.fixed.model.key.clone(),
                    epoch: send_epoch,
                    estimated_at_send: last_estimate,
                    input_tokens: usize::try_from(usage.input_tokens).unwrap_or(usize::MAX),
                });
            } else {
                self.measured = None;
            }
            self.record_response_usage(&response, "turn", None)?;
            self.persist_web_searches(&response)?;
            self.cancellation.check()?;
            // A rejected overflow request never reached the model. Only latch delivery on success.
            suggested |= suggest_now;
            let mut items = turn.receive(response.output, response.output_limit)?;
            for item in &mut items {
                crate::media::archive(&mut self.history, item)?;
            }
            let output_limit = response.output_limit;
            turn.plan(&items);
            self.history.event("model_output", &json!(items))?;
            let model_seq = self.history.written_seq();
            input.extend(
                items
                    .iter()
                    .filter(|item| item["type"] != "function_call" || call_serializable(item))
                    .cloned()
                    .map(|value| {
                        PromptItem::event(value, model_seq, self.history.turn_id().to_owned())
                    }),
            );
            let mut deferred_notes = Vec::new();
            let mut deferred_steers = Vec::new();
            let mut mode_notes = Vec::new();
            while let Some(mut call) = turn.next_call(self.cancellation.is_cancelled())? {
                // Calls queued by the planning model must not run with the newly granted permissions.
                if self.history.knowledge.approved_plan.is_some()
                    && let PlannedCall::Execute { call_id, program } = &call
                {
                    call = PlannedCall::Reject {
                        call_id: call_id.clone(),
                        name: if program.python { "python" } else { "shell" }.into(),
                        error: "Plan approved. Resubmit this call in build mode.".into(),
                        serializable: true,
                    };
                }
                match &mut call {
                    PlannedCall::Execute { call_id, program } => {
                        if let Some(inbox) = &mut self.inbox {
                            let (modes, others): (Vec<_>, Vec<_>) =
                                inbox.drain_steers().into_iter().partition(|message| {
                                    message.mode.is_some() || message.sandbox.is_some()
                                });
                            deferred_steers.extend(others);
                            self.append_steers(&mut mode_notes, modes)?;
                        }
                        program.context_status = self.context_status_json(last_estimate)?;
                        let event = json!({"call_id": call_id});
                        let (output, timed_out) =
                            self.run_program(event, program, &meter, Some(&delegation), approver)?;
                        turn.tool_finished(timed_out);
                        let output = json!({
                            "type": "function_call_output",
                            "call_id": call_id,
                            "output": output
                        });
                        input.push(PromptItem::event(
                            output,
                            self.history.written_seq(),
                            self.history.turn_id().to_owned(),
                        ));
                    }
                    PlannedCall::Reject {
                        call_id,
                        name,
                        error,
                        serializable,
                    } => {
                        let output_str = json!({"error": error.as_str()}).to_string();
                        let event = json!({
                            "call_id": call_id,
                            "error": error,
                            "output": output_str,
                        });
                        self.history.event("execution_finished", &event)?;
                        let seq = self.history.written_seq();
                        if *serializable {
                            input.push(PromptItem::event(
                                json!({
                                    "type": "function_call_output",
                                    "call_id": call_id,
                                    "output": event["output"]
                                }),
                                seq,
                                self.history.turn_id().to_owned(),
                            ));
                        } else if call_id.is_empty() {
                            deferred_notes.push(format!(
                                "Tool call `{name}` failed before execution: {error}."
                            ));
                        } else {
                            deferred_notes.push(format!(
                                "Tool call `{name}` (call_id `{call_id}`) failed before execution: {error}. Retry with valid JSON arguments."
                            ));
                        }
                    }
                }
            }
            // Notes follow every output of the response: a message between
            // two tool results breaks the pairing of Chat requests.
            if let Some(execution) = self.history.knowledge.approved_plan.take() {
                self.execute_plan(model, input, execution)?;
            }
            self.flush_notes(input);
            for note in deferred_notes {
                input.push(note_item(
                    note,
                    self.history.written_seq(),
                    self.history.turn_id(),
                ));
            }
            let decision = turn.advance(&items, output_limit);
            if let Some(attempt) = turn.empty_attempt() {
                let reason = if output_limit {
                    "output_limit_without_text_or_calls"
                } else {
                    "no_text_or_tool_calls"
                };
                tracing::warn!(attempt, reason, "model returned empty response; retrying");
            }
            let (text, check_work) = match decision? {
                Next::Continue => {
                    self.cancellation.check()?;
                    if let Some(inbox) = &mut self.inbox {
                        input.extend(mode_notes);
                        deferred_steers.extend(inbox.drain_steers());
                        self.append_steers(input, deferred_steers)?;
                    }
                    if output_limit {
                        input.push(note_item(
                            "Your previous output reached the token limit and was truncated. Continue from where you left off.",
                            self.history.written_seq(),
                            self.history.turn_id(),
                        ));
                    }
                    continue;
                }
                Next::Retry(note) => {
                    // The next request runs the same measured threshold check as any other step.
                    if let Some(inbox) = &mut self.inbox {
                        let steers = inbox.drain_steers();
                        self.append_steers(input, steers)?;
                    }
                    input.push(note_item(
                        note,
                        self.history.written_seq(),
                        self.history.turn_id(),
                    ));
                    continue;
                }
                Next::Finish { text, check_work } => (text, check_work),
            };
            let mut check = None;
            if check_work {
                if turn.check_children(|| {
                    self.inbox
                        .as_ref()
                        .is_some_and(|i| i.has_running_children())
                }) {
                    check = Some("Ending this turn cancels its running child agents. Wait for any results needed for the current request and continue the work. If the remaining work is unnecessary or blocked, give the final answer now.".to_owned());
                } else if let Some(todos) =
                    turn.check_todos(|| self.unfinished_turn_todos(todo_after))?
                {
                    check = Some(format!(
                        "Check the unfinished todos from this turn against the current request. Continue authorized work if needed. If done, blocked, or waiting for the user, give the final answer now.\n{todos}"
                    ));
                }
            }
            if let Some(check) = check {
                input.push(note_item(
                    check,
                    self.history.written_seq(),
                    self.history.turn_id(),
                ));
                if let Some(inbox) = &mut self.inbox {
                    let steers = inbox.drain_steers();
                    self.append_steers(input, steers)?;
                }
                continue;
            }
            // The hooks of the turn's end may send the model on with their
            // reason. Anything else they say is shown to the user.
            let plan = self.hooks.plan(HookEvent::TurnEnd);
            if !plan.is_empty() {
                let payload = self.hook_event(HookEvent::TurnEnd);
                let config = self.effective_config()?;
                let mut reasons = Vec::new();
                for verdict in
                    self.hook_verdicts(HookEvent::TurnEnd, &plan, &payload, None, &config)
                {
                    match verdict {
                        Verdict::Block(reason) => {
                            self.show_hook_note(HookEvent::TurnEnd, &reason)?;
                            reasons.push(reason);
                        }
                        Verdict::Note(text) => self.show_hook_note(HookEvent::TurnEnd, &text)?,
                    }
                }
                self.cancellation.check()?;
                if !reasons.is_empty() {
                    input.push(note_item(
                        reasons.join("\n"),
                        self.history.written_seq(),
                        self.history.turn_id(),
                    ));
                    continue;
                }
            }
            if let Some(inbox) = &mut self.inbox {
                let steers = inbox.close_or_drain();
                if !steers.is_empty() {
                    self.append_steers(input, steers)?;
                    continue;
                }
            }
            return Ok((text, suggested));
        }
    }

    /// Run one program in the session's interpreters between an
    /// `execution_started` and an `execution_finished` record, and return
    /// its output. `event` names the program for a reader: the model's
    /// `call_id`, or the command the user ran.
    fn run_program(
        &mut self,
        mut event: Value,
        program: &mut Execute,
        meter: &str,
        delegation: Option<&Delegation>,
        approver: &mut dyn Approver,
    ) -> Result<(Value, bool)> {
        let config = self.effective_config()?;
        if let Some(output) = self.history.replay_tool_call(&mut event, program)? {
            return Ok((output, false));
        }
        // Without a sandbox there is nothing to leave.
        program.escalate &= config.sandbox.mode != SandboxMode::Off;
        if let Err(error) = self.undo.begin(&mut self.history) {
            self.history.event(
                "workspace_snapshot_unavailable",
                &json!({"error": error.to_string()}),
            )?;
        }
        // A hook may stop the program. The model gets its reason where the
        // output would be.
        let plan = self.hooks.plan(HookEvent::BeforeExecution);
        if !plan.is_empty() {
            let payload = self.execution_event(HookEvent::BeforeExecution, &event, program);
            let verdicts = self.hook_verdicts(
                HookEvent::BeforeExecution,
                &plan,
                &payload,
                delegation,
                &config,
            );
            let mut blocked = None;
            for verdict in verdicts {
                match verdict {
                    Verdict::Block(reason) => {
                        blocked.get_or_insert(reason);
                    }
                    Verdict::Note(text) => self.notes.push((HookEvent::BeforeExecution, text)),
                }
            }
            if let Some(reason) = blocked {
                let output = json!({"error": reason}).to_string();
                event["error"] = json!(reason);
                event["output"] = json!(output);
                self.history.event("execution_finished", &event)?;
                return Ok((json!(output), false));
            }
        }
        // A program a hook stopped is not put to the user.
        let refusal = match (program.escalate, config.sandbox.approval) {
            (false, _) | (true, Approval::Auto) => None,
            (true, Approval::Never) => Some("escalation disabled by approval = never"),
            (true, Approval::OnRequest) => {
                (!approver.escalate(program.python, &program.command, &program.justification)?)
                    .then_some("user denied escalation")
            }
        };
        event["tool"] = json!(if program.python { "python" } else { "shell" });
        event["python"] = json!(program.python);
        event["command"] = json!(program.command);
        event["execution_id"] = json!(self.history.next_execution());
        program.context = json!({"meter":meter,"seq":self.history.last_seq()});
        program.operations.push(json!({"method":if program.python {"python"}else{"shell"},"target":program.command.lines().next().unwrap_or_default()}));
        self.history.event("execution_started", &event)?;
        let started = Instant::now();
        let hosted = self.hosted;
        let agents = Arc::clone(&self.local);
        let web_url = self.web_url().map(str::to_owned);
        let result = match refusal {
            Some(error) => Ok(json!({ "error": error })),
            None => self.kernels.lock().unwrap().execute(
                &mut self.history,
                program,
                &config,
                &mut self.mcp,
                &mut self.skills,
                delegation,
                hosted,
                &agents,
                self.ask.as_ref(),
                &self.catalog,
                self.confirm.as_ref(),
                web_url.as_deref(),
                self.project_trusted,
            ),
        };
        let reverted = self.history.take_reverted();
        self.undo.rebase(reverted);
        event["operations"] = Value::Array(std::mem::take(&mut program.operations));
        event["duration_ms"] =
            json!(u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX));
        match &result {
            Ok(value) => {
                if let Some(error) = value.get("error") {
                    event["error"] = error.clone();
                }
                if let Some(code) = value.get("exitCode") {
                    event["exit_code"] = code.clone();
                }
                if value["timedOut"] == true {
                    event["timed_out"] = json!(true);
                }
                event["output"] = Value::String(value.to_string());
            }
            Err(error) => event["error"] = Value::String(error.to_string()),
        }
        self.history.event("execution_finished", &event)?;
        let plan = self.hooks.plan(HookEvent::AfterExecution);
        if !plan.is_empty() {
            let mut payload = self.execution_event(HookEvent::AfterExecution, &event, program);
            let ended = result.as_ref().ok();
            let field = |name: &str| ended.map_or(Value::Null, |value| value[name].clone());
            payload["exitCode"] = field("exitCode");
            payload["output"] = field("output");
            payload["error"] = event.get("error").cloned().unwrap_or(Value::Null);
            self.hook_notes(
                HookEvent::AfterExecution,
                &plan,
                &payload,
                delegation,
                &config,
            );
        }
        result?;
        Ok((event["output"].take(), event["timed_out"] == true))
    }

    // ---- hooks ------------------------------------------------------------

    /// The JSON every hook of one point gets: what happened, and where.
    fn hook_event(&self, event: HookEvent) -> Value {
        json!({
            "event": event.as_str(),
            "session_id": self.history.session,
            "turn_id": self.history.turn_id(),
            "workspace": self.history.workspace,
        })
    }

    /// The event of a hook on one execution: the program, and the call of
    /// the model when it was one.
    fn execution_event(&self, event: HookEvent, record: &Value, program: &Execute) -> Value {
        let mut payload = self.hook_event(event);
        if let Some(call_id) = record["call_id"].as_str() {
            payload["call_id"] = json!(call_id);
        }
        payload["python"] = json!(program.python);
        payload["code"] = json!(program.command);
        payload
    }

    /// Run the hooks of one event and keep what they have to say.
    fn hook_notes(
        &mut self,
        event: HookEvent,
        plan: &Plan,
        payload: &Value,
        delegation: Option<&Delegation>,
        config: &SessionConfig,
    ) {
        for verdict in self.hook_verdicts(event, plan, payload, delegation, config) {
            if let Verdict::Note(text) = verdict {
                self.notes.push((event, text));
            }
        }
    }

    /// Show what a hook said. Nothing reads it as a model's input.
    fn show_hook_note(&mut self, event: HookEvent, text: &str) -> Result<()> {
        self.history.event(
            "hook_output",
            &json!({"event": event.as_str(), "text": text}),
        )
    }

    /// Run the command hooks, then the Python hooks that define the event.
    fn hook_verdicts(
        &mut self,
        event: HookEvent,
        plan: &Plan,
        payload: &Value,
        delegation: Option<&Delegation>,
        config: &SessionConfig,
    ) -> Vec<Verdict> {
        let mut verdicts = Vec::new();
        let artifacts = self.history.state.join("artifacts");
        for hook in &plan.commands {
            // A cancelled turn starts no hook.
            if self.cancellation.is_cancelled() {
                break;
            }
            let process = hooks::command(hook, &self.history.workspace, &artifacts, config);
            verdicts.extend(hooks::run_command(
                process,
                event,
                hook,
                payload,
                self.history.cancellation(),
                config.execution.result_bytes,
                config
                    .execution
                    .hook_timeout_ms()
                    .map(Duration::from_millis),
            ));
        }
        if !plan.files.is_empty() {
            verdicts.extend(self.python_hooks(event, payload, &plan.files, delegation, config));
        }
        // Nothing a hook said while the turn was being cancelled is reported.
        if self.cancellation.is_cancelled() {
            return Vec::new();
        }
        verdicts
    }

    /// Run the Python hooks of one event in a `python3` of their own, and
    /// return how it ended: whether it was stopped, and what it printed.
    fn run_python_hooks(
        &mut self,
        event: HookEvent,
        program: &str,
        delegation: Option<&Delegation>,
        config: &SessionConfig,
    ) -> (bool, String) {
        match event {
            // Persistent hook interpreter, with the host connection of a program
            // of the model, so a hook can use `praxis`. Each event runs in a
            // fresh namespace dict and closes its event loop afterwards.
            HookEvent::BeforeExecution | HookEvent::AfterExecution => {
                let wrapped = format!(
                    "def _praxis_run_hook(_source):\n    import os\n    _cwd = os.getcwd()\n    _ns = {{\"__name__\": \"__main__\", \"praxis\": globals().get(\"praxis\")}}\n    try:\n        exec(compile(_source, \"<praxis-hook>\", \"exec\"), _ns)\n    finally:\n        _loop = _ns.get(\"loop\")\n        if _loop is not None and not _loop.is_closed():\n            _loop.close()\n        if os.path.isdir(_cwd) and os.getcwd() != _cwd:\n            os.chdir(_cwd)\n_praxis_run_hook({})\ndel _praxis_run_hook\n",
                    json!(program)
                );
                let mut execute = Execute {
                    command: wrapped,
                    reset: false,
                    python: true,
                    timeout_ms: config.execution.hook_timeout_ms(),
                    escalate: false,
                    justification: String::new(),
                    context: json!({}),
                    context_status: json!({}),
                    operations: Vec::new(),
                };
                let was_running = self.hook_kernels.is_some();
                let web_url = self.web_url().map(str::to_owned);
                let kernels = self
                    .hook_kernels
                    .get_or_insert_with(runtime::Kernels::default);
                match kernels.execute(
                    &mut self.history,
                    &mut execute,
                    config,
                    &mut self.mcp,
                    &mut self.skills,
                    delegation,
                    self.hosted,
                    &self.local,
                    self.ask.as_ref(),
                    &self.catalog,
                    self.confirm.as_ref(),
                    web_url.as_deref(),
                    false,
                ) {
                    Ok(output) => {
                        let timed_out = output["timedOut"] == true;
                        let exit_code = output["exitCode"].as_i64();
                        let error_field = output.get("error").and_then(Value::as_str);
                        let state_reset = output["stateReset"] == true;
                        let failed = timed_out
                            || exit_code.is_some_and(|code| code != 0)
                            || output.get("error").is_some();
                        if output.get("error").is_some() {
                            tracing::warn!(
                                event = %event.as_str(),
                                error = %error_field.unwrap_or("unknown"),
                                "Python hook kernel reported error"
                            );
                        }
                        if was_running && state_reset {
                            tracing::warn!(
                                event = %event.as_str(),
                                "Python hook kernel state reset during execution"
                            );
                        }
                        if failed {
                            tracing::warn!(
                                event = %event.as_str(),
                                timed_out,
                                exit_code = ?exit_code,
                                "resetting Python hook kernel after hook failure"
                            );
                            self.hook_kernels = None;
                        }
                        (
                            timed_out,
                            output["output"].as_str().unwrap_or_default().to_owned(),
                        )
                    }
                    Err(error) => {
                        tracing::warn!(
                            event = %event.as_str(),
                            error = %error,
                            "Python hook kernel execute failed; resetting hook kernel"
                        );
                        self.hook_kernels = None;
                        (false, error.to_string())
                    }
                }
            }
            // There is no host connection at the end of a turn: a plain
            // process, the program on its standard input.
            HookEvent::TurnEnd => {
                let artifacts = self.history.state.join("artifacts");
                let run = hooks::python(&self.history.workspace, &artifacts, config).and_then(
                    |process| {
                        hooks::run(
                            process,
                            program,
                            self.history.cancellation(),
                            config.execution.result_bytes,
                            config
                                .execution
                                .hook_timeout_ms()
                                .map(Duration::from_millis),
                        )
                    },
                );
                match run {
                    Ok(output) => {
                        if output.code.is_none() || output.code.is_some_and(|c| c != 0) {
                            tracing::warn!(
                                event = %event.as_str(),
                                exit_code = ?output.code,
                                "TurnEnd Python hook exited abnormally"
                            );
                        }
                        (
                            output.code.is_none(),
                            format!("{}\n{}", output.stdout, output.stderr),
                        )
                    }
                    Err(error) => {
                        tracing::warn!(
                            event = %event.as_str(),
                            error = %error,
                            "TurnEnd Python hook execution failed"
                        );
                        (false, error.to_string())
                    }
                }
            }
        }
    }

    /// Run the Python hooks of one event and return what the session makes
    /// of how they ended.
    fn python_hooks(
        &mut self,
        event: HookEvent,
        payload: &Value,
        files: &[PathBuf],
        delegation: Option<&Delegation>,
        config: &SessionConfig,
    ) -> Vec<Verdict> {
        let run = tempfile::NamedTempFile::new().map(|result| {
            let program = hooks::python_program(payload, files, result.path());
            let (stopped, log) = self.run_python_hooks(event, &program, delegation, config);
            hooks::python_verdicts(event, &self.history.workspace, stopped, &log, result.path())
        });
        run.unwrap_or_else(|error| {
            vec![Verdict::Note(format!(
                "The Python hooks ({}) could not run: {error}",
                event.as_str()
            ))]
        })
    }

    /// Give the model what the hooks said.
    fn flush_notes(&mut self, input: &mut Vec<PromptItem>) {
        for (_, text) in self.notes.drain(..) {
            input.push(note_item(
                text,
                self.history.written_seq(),
                self.history.turn_id(),
            ));
        }
    }

    /// A turn that runs a program the user typed in the interpreters the
    /// model's calls use. No model is asked; the next turn shows the model
    /// what ran as a user note.
    fn execute_turn(&mut self, python: bool, command: String) -> Result<String> {
        self.prepare_turn();
        self.history.begin_turn()?;
        let span = tracing::info_span!(
            "turn",
            session_id = %self.history.session,
            turn_id = %self.history.turn_id(),
        );
        let _enter = span.enter();
        let result = (|| {
            self.mark_unknown()?;
            self.cancellation.check()?;
            let cached = self.cached_snapshot()?;
            let input = self.restore()?;
            let estimate =
                context_budget::estimate(&cached.instructions, &cached.tools, &self.view(&input)?);
            let (meter, _) = self.meter(self.input_for_budget(estimate)?.1)?;
            let event = json!({"python": python, "command": command});
            let mut program = Execute {
                command,
                reset: false,
                python,
                timeout_ms: None,
                escalate: false,
                justification: String::new(),
                context: Value::Null,
                context_status: self.context_status_json(estimate)?,
                operations: Vec::new(),
            };
            self.run_program(event, &mut program, &meter, None, &mut Refuse)?;
            self.cancellation.check()?;
            let notes = std::mem::take(&mut self.notes);
            for (event, text) in notes {
                self.show_hook_note(event, &text)?;
            }
            let cleanup = self.history.processes().cleanup();
            self.save_changes()?;
            cleanup?;
            self.history.finish_turn(&json!({"text": ""}))?;
            Ok(String::new())
        })();
        self.finish_turn(result)
    }

    /// Continue the conversation with a built-in request to tidy the project
    /// memory, or the global one. The model may only answer with a text
    /// patch: tools stay declared and tool_choice=none forbids calling them,
    /// and a call that arrives anyway is recorded and refused, never run.
    /// Every proposed file is shown as a diff and written only after the user
    /// accepts it against the text that is on disk at that moment. When at
    /// least one file is written, the session reloads its snapshot and skills
    /// so the updated memory takes effect immediately.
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
        let span = tracing::info_span!(
            "turn",
            session_id = %self.history.session,
            turn_id = %self.history.turn_id(),
        );
        let _enter = span.enter();
        let before = self.history.last_seq();
        let result = self.refine_inner(config, model, global, approver);
        if self.history.last_seq() == before && !self.cancellation.is_cancelled() {
            if let Err(error) = &result {
                tracing::warn!(
                    steps = self.turn_steps,
                    stop_reason = "failed",
                    error = %error,
                    "turn failed"
                );
            }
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
        let cached = self.cached_snapshot()?;
        let scope = if global { "global" } else { "project" };
        let dir = context::memory_dir(&cached.snapshot, scope)?;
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
        let instructions = &cached.instructions;
        let tools = &cached.tools;
        let request_input = self.request_values(&self.view(&input)?);
        let response = model.respond(json!({
            "input": request_input,
            "instructions": instructions,
            "tools": tools,
            "tool_choice": "none",
            "turn_id": self.history.turn_id(),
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
        if !applied.is_empty()
            && let Err(error) = self.reload(config)
        {
            tracing::warn!(
                session_id = %self.id(),
                error = %error,
                "failed to reload session after refine"
            );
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
        config: &Config,
        model: &mut impl Provider,
        goal: &str,
        global: bool,
        approver: &mut impl Approver,
    ) -> Result<String> {
        if !global && !config.project_trusted {
            return Err(
                "project skill distillation requires project trust; grant trust and reopen or reload the project"
                    .into(),
            );
        }
        let (root, dir) = if global {
            let root = config
                .config_path
                .parent()
                .map(Path::to_path_buf)
                .ok_or("config_path has no parent directory for global skills")?;
            let dir = root.join("skills");
            (root, dir)
        } else {
            (
                self.history.workspace.clone(),
                self.history.workspace.clone(),
            )
        };
        self.prepare_turn();
        self.history.begin_turn()?;
        let span = tracing::info_span!(
            "turn",
            session_id = %self.history.session,
            turn_id = %self.history.turn_id(),
        );
        let _enter = span.enter();
        let result = (|| {
            self.mark_unknown()?;
            self.cancellation.check()?;
            let cached = self.cached_snapshot()?;
            let instruction =
                refine::distill_instruction(goal, global, global.then_some(dir.as_path()));
            let request = json!({"role":"user","content":instruction});
            self.history.event("user_message", &request)?;
            let mut input = self.request_values(&self.view(&self.restore()?)?);
            input.push(request);
            let response=model.respond(json!({"input":input,"instructions":&cached.instructions,"tools":&cached.tools,"tool_choice":"none","turn_id":self.history.turn_id(),"store":false,"stream":true}))?;
            self.record_response_usage(&response, "distill", None)?;
            self.cancellation.check()?;
            self.history
                .event("model_output", &json!(response.output))?;
            let report = refine::apply_distill_in(
                &root,
                &dir,
                &final_text(&response.output),
                approver,
                &self.cancellation,
            )?;
            if report
                .lines()
                .skip(1)
                .any(|line| line.starts_with("applied "))
                && let Err(error) = self.reload(config)
            {
                tracing::warn!(
                    session_id = %self.id(),
                    error = %error,
                    "failed to reload session after distill"
                );
            }
            self.history.finish_turn(&json!({"text":report}))?;
            Ok(report)
        })();
        self.finish_turn(result)
    }

    fn prepare_turn(&mut self) {
        self.turn_steps = 0;
        if self.cancellation.is_closed() {
            self.set_cancellation(Cancellation::new());
        }
    }

    fn persist_web_searches(&mut self, response: &ProviderResponse) -> Result<()> {
        if response.web_searches.is_empty() && response.citations.is_empty() {
            return Ok(());
        }
        let session_id = Some(self.history.session.clone());
        let turn_id = Some(self.history.turn_id().to_owned());
        let mut events = response.web_searches.clone();
        if events.is_empty() {
            events.push(crate::web_search::WebSearchEvent {
                session_id: session_id.clone(),
                turn_id: turn_id.clone(),
                call_id: format!("citations-{}", self.history.turn_id()),
                backend: "hosted:citations".into(),
                query: String::new(),
                provider_executed: true,
                results: Vec::new(),
                citations: response.citations.clone(),
                error: None,
            });
        } else {
            let mut missing = Vec::new();
            for cite in &response.citations {
                let seen = events
                    .iter()
                    .any(|ev| ev.citations.iter().any(|c| c.url == cite.url));
                if !seen
                    && !missing
                        .iter()
                        .any(|c: &crate::web_search::WebCitation| c.url == cite.url)
                {
                    missing.push(cite.clone());
                }
            }
            if !missing.is_empty()
                && let Some(last) = events.last_mut()
            {
                last.citations.extend(missing);
            }
        }
        for mut event in events {
            if event.session_id.is_none() {
                event.session_id = session_id.clone();
            }
            if event.turn_id.is_none() {
                event.turn_id = turn_id.clone();
            }
            self.history.event("web_search_call", &json!(event))?;
            if event.error.is_some() {
                self.history.event("web_search_failed", &json!(event))?;
            } else {
                self.history.event("web_search_result", &json!(event))?;
                self.history.event("web_search_finished", &json!(event))?;
            }
        }
        Ok(())
    }

    pub(crate) fn record_response_usage(
        &mut self,
        response: &ProviderResponse,
        purpose: &str,
        turn: Option<&str>,
    ) -> Result<()> {
        let mut payload = usage_payload(response, purpose, &self.fixed.model);
        if purpose == "turn"
            && let Some(m) = &self.measured
        {
            payload["model_key"] = json!(m.model_key);
            payload["context_epoch"] = json!(m.epoch);
            payload["estimated_at_send"] = json!(m.estimated_at_send);
        }
        match turn {
            Some(id) => self.history.event_in(id, "model_usage", &payload)?,
            None => self.history.event("model_usage", &payload)?,
        }
        if let Some((spent, limit)) = self.history.auto_cost_exceeded()? {
            self.cancellation.cancel_because(&format!(
                "budget exhausted: cost ${spent:.4} >= ${limit:.4}"
            ));
        }
        Ok(())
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
        let steps = self.turn_steps;
        self.local.reap();
        // What no model read dies with the failed turn.
        if result.is_err() {
            self.notes.clear();
        }
        self.cancellation.close();
        let cancelled = self.cancellation.is_cancelled();
        let reason = self.cancellation.reason();
        if cancelled || result.is_err() {
            let cleanup = self.history.processes().cleanup();
            self.save_changes()?;
            if cancelled {
                tracing::warn!(
                    steps,
                    stop_reason = "cancelled",
                    reason = %reason,
                    "turn cancelled"
                );
                self.history
                    .event("turn_cancelled", &json!({"reason": reason}))?;
            } else if let Err(error) = &result {
                tracing::warn!(
                    steps,
                    stop_reason = "failed",
                    error = %error,
                    "turn failed"
                );
                self.history
                    .event("turn_failed", &json!({"reason":error.to_string()}))?;
            }
            cleanup?;
            if cancelled {
                return Err("turn cancelled".into());
            }
        } else {
            tracing::info!(steps, stop_reason = "completed", "turn completed");
        }
        result
    }

    fn events_since(
        &self,
        after: i64,
        upto: i64,
        kind_a: &str,
        kind_b: &str,
    ) -> Result<Vec<history::Event>> {
        let mut stmt = self.history.db.prepare(
            "SELECT rowid,seq,turn_id,kind,payload,at FROM events \
             WHERE session_id=?1 AND seq>?2 AND seq<=?3 AND kind IN (?4,?5) ORDER BY seq",
        )?;
        let rows = stmt
            .query_map(
                rusqlite::params![self.id(), after, upto, kind_a, kind_b],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                    ))
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter()
            .map(|(cursor, seq, turn, kind, payload, at)| {
                Ok(history::Event {
                    cursor,
                    seq,
                    turn,
                    kind,
                    payload: serde_json::from_str(&payload)?,
                    at,
                })
            })
            .collect()
    }

    /// Close the records of executions and background processes that started
    /// and never finished. Such an execution is never run again.
    fn mark_unknown(&mut self) -> Result<()> {
        let upto = self.history.last_seq();
        if upto <= self.checked_seq {
            return Ok(());
        }
        let events = self.events_since(
            self.checked_seq,
            upto,
            "execution_started",
            "execution_finished",
        )?;
        for (turn, payload) in unfinished_executions(&events) {
            self.history
                .event_in(&turn, "execution_finished", &payload)?;
        }
        let process_events =
            self.events_since(self.checked_seq, upto, "process_started", "process_exited")?;
        for (turn, payload) in unfinished_processes(&process_events) {
            self.history.event_in(&turn, "process_exited", &payload)?;
        }
        self.checked_seq = upto;
        Ok(())
    }

    /// Recover settled turns, pairing interrupted calls without replaying them.
    fn restore(&self) -> Result<Vec<PromptItem>> {
        self.replay(false)
    }

    /// The conversation as the history has it. `open` also takes the turn
    /// that is still running, whose calls without a result are still running.
    fn replay(&self, open: bool) -> Result<Vec<PromptItem>> {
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
            input.push(checkpoint::summary_item(
                summary.to_owned(),
                event.seq,
                event.payload["from_seq"]
                    .as_i64()
                    .ok_or("context_compact has no from_seq")?,
                event.payload["to_seq"]
                    .as_i64()
                    .ok_or("context_compact has no to_seq")?,
            ));
            for (seq, message) in self
                .pinned()?
                .into_iter()
                .filter(|(seq, _)| *seq < replay_from)
            {
                input.push(pinned_item(seq, &message));
            }
            if let Some(seqs) = event.payload["retained_user_seqs"].as_array() {
                use rusqlite::OptionalExtension;
                for seq in seqs.iter().filter_map(Value::as_i64) {
                    if seq >= replay_from || input.iter().any(|item| item.seq == seq) {
                        continue;
                    }
                    let text = self.history.db.query_row(
                        "SELECT payload->>'content' FROM events WHERE session_id=?1 AND seq=?2 AND kind='user_message'",
                        rusqlite::params![self.id(),seq], |row|row.get::<_,String>(0)).optional()?;
                    if let Some(text) = text {
                        input.push(recent_instruction(seq, text));
                    }
                }
                input[1..].sort_by_key(|item| item.seq);
            }
        }
        let events = self.history.restore_events(replay_from, open)?;
        let mut pending = Vec::<(Value, i64, String)>::new();
        let mut skipped_calls: HashSet<String> = HashSet::new();
        let mut skipped_empty = 0usize;
        let mut deferred_notes: Vec<PromptItem> = Vec::new();
        let flush = |input: &mut Vec<PromptItem>,
                     pending: &mut Vec<(Value, i64, String)>,
                     deferred: &mut Vec<PromptItem>| {
            Self::interrupt(input, pending);
            input.append(deferred);
        };
        for event in events {
            if pending
                .first()
                .is_some_and(|(_, _, turn)| turn != &event.turn)
                || deferred_notes
                    .first()
                    .is_some_and(|item| item.turn != event.turn)
            {
                flush(&mut input, &mut pending, &mut deferred_notes);
            }
            match event.kind.as_str() {
                "plan_approved" => {
                    flush(&mut input, &mut pending, &mut deferred_notes);
                    input.push(note_item(
                        event.payload["content"]
                            .as_str()
                            .ok_or("plan_approved has no content")?,
                        event.seq,
                        &event.turn,
                    ));
                }
                "user_message" => {
                    flush(&mut input, &mut pending, &mut deferred_notes);
                    push_user_message(&mut input, event.payload, event.seq, event.turn);
                }
                "model_output" => {
                    flush(&mut input, &mut pending, &mut deferred_notes);
                    for item in event.payload.as_array().into_iter().flatten() {
                        if item["type"] == "function_call" {
                            if call_serializable(item) {
                                pending.push((
                                    item["call_id"].clone(),
                                    event.seq,
                                    event.turn.clone(),
                                ));
                                input.push(PromptItem::event(
                                    item.clone(),
                                    event.seq,
                                    event.turn.clone(),
                                ));
                            } else if let Some(call_id) =
                                item["call_id"].as_str().filter(|id| !id.is_empty())
                            {
                                skipped_calls.insert(call_id.to_owned());
                            } else {
                                skipped_empty += 1;
                            }
                        } else {
                            input.push(PromptItem::event(
                                item.clone(),
                                event.seq,
                                event.turn.clone(),
                            ));
                        }
                    }
                }
                "execution_finished"
                    if event.payload["command"].is_string()
                        && event.payload.get("call_id").is_none() =>
                {
                    let prefix = if event.payload["python"] == true {
                        "!py"
                    } else {
                        "!sh"
                    };
                    input.push(note_item(
                        format!(
                            "The user ran `{prefix}`:\n```\n{}\n```\nResult:\n{}",
                            event.payload["command"].as_str().unwrap_or_default(),
                            output_text(&event.payload)
                        ),
                        event.seq,
                        &event.turn,
                    ));
                }
                "execution_finished" => {
                    let call_id = event.payload["call_id"].as_str().unwrap_or_default();
                    if (!call_id.is_empty() && skipped_calls.remove(call_id))
                        || (call_id.is_empty() && skipped_empty > 0)
                    {
                        if call_id.is_empty() {
                            skipped_empty -= 1;
                        }
                        let label = if call_id.is_empty() {
                            "Previous tool call".to_owned()
                        } else {
                            format!("Previous tool call `{call_id}`")
                        };
                        deferred_notes.push(note_item(
                            format!(
                                "{label} failed before execution: {}",
                                output_text(&event.payload)
                            ),
                            event.seq,
                            &event.turn,
                        ));
                    } else {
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
                    if pending.is_empty() {
                        input.append(&mut deferred_notes);
                    }
                }
                "turn_cancelled" => {
                    flush(&mut input, &mut pending, &mut deferred_notes);
                    let reason = event.payload["reason"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .unwrap_or("cancelled");
                    input.push(note_item(
                        format!("Turn cancelled (reason: {reason})."),
                        event.seq,
                        &event.turn,
                    ));
                }
                "turn_failed" => {
                    flush(&mut input, &mut pending, &mut deferred_notes);
                    let reason = event.payload["reason"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .unwrap_or("unknown");
                    input.push(note_item(
                        format!("Turn failed in runtime (reason: {reason})."),
                        event.seq,
                        &event.turn,
                    ));
                }
                _ => {}
            }
        }
        if open {
            for (id, seq, turn) in pending.drain(..) {
                input.push(PromptItem::event(
                    json!({"type":"function_call_output","call_id":id,"output":"still running: no result yet"}),
                    seq,
                    turn,
                ));
            }
        }
        flush(&mut input, &mut pending, &mut deferred_notes);
        Ok(input)
    }

    fn interrupt(input: &mut Vec<PromptItem>, pending: &mut Vec<(Value, i64, String)>) {
        for (id, seq, turn) in pending.drain(..) {
            input.push(PromptItem::event(json!({"type":"function_call_output","call_id":id,"output":"interrupted before execution started"}),seq,turn));
        }
    }

    pub(crate) fn goal_note(&self) -> Result<Option<String>> {
        let Some(goal) = self.history.goal_state()?.filter(|goal| !goal.done) else {
            return Ok(None);
        };
        let mut text = format!("Active goal:\n{}", goal.text);
        let items = self.history.todo_items()?;
        if !items.is_empty() {
            text.push_str("\n\nTodo:\n");
            text.push_str(&todo::list(&items));
        }
        Ok(Some(text))
    }

    /// Answer a side question about the conversation as the history has it,
    /// a running turn included, in one model response. The request keeps the
    /// instructions, tools and tool choice of a turn so the provider's cache
    /// serves its prefix. Only the usage is written: neither the question nor
    /// the answer joins the conversation.
    pub(crate) fn side_question(
        &mut self,
        model: &mut impl Provider,
        question: &str,
        history: &[crate::rpc::types::BtwTurn],
    ) -> Result<String> {
        let input = self.replay(true)?;
        let mut view = self.view(&input)?.into_owned();
        let seq = self.history.last_seq();
        if let Some(text) = self.goal_note()? {
            view.push(note_item(text, seq, "btw"));
        }
        if self.history.mode()? == Mode::Plan {
            view.push(note_item(mode::PLAN_RULES, seq, "btw"));
        }
        if let Some((first, rest)) = history.split_first() {
            view.push(note_item(
                format!("{SIDE_QUESTION}\n\n{}", first.question),
                seq,
                "btw",
            ));
            view.push(PromptItem::event(
                json!({
                    "type": "message",
                    "role": "assistant",
                    "content": [{"type": "output_text", "text": first.answer}],
                }),
                seq,
                "btw".into(),
            ));
            for turn in rest {
                view.push(note_item(turn.question.clone(), seq, "btw"));
                view.push(PromptItem::event(
                    json!({
                        "type": "message",
                        "role": "assistant",
                        "content": [{"type": "output_text", "text": turn.answer}],
                    }),
                    seq,
                    "btw".into(),
                ));
            }
            view.push(note_item(question.to_owned(), seq, "btw"));
        } else {
            view.push(note_item(
                format!("{SIDE_QUESTION}\n\n{question}"),
                seq,
                "btw",
            ));
        }
        let cached = self.cached_snapshot()?;
        let response = model.respond(json!({
            "input": context_budget::values(&view),
            "instructions": &cached.instructions,
            "tools": &cached.tools,
            "tool_choice": "none",
            "turn_id": "btw",
            "store": false,
            "stream": true
        }))?;
        self.cancellation.check()?;
        self.record_response_usage(&response, "btw", Some("btw"))?;
        Ok(final_text(&response.output))
    }
}

/// Child agents running in this process. The daemon does not use it.
pub(crate) struct LocalAgents {
    max_running: Option<u32>,
    runs: Mutex<Vec<LocalRun>>,
}

struct LocalRun {
    id: String,
    name: Option<String>,
    cancellation: Arc<Mutex<Cancellation>>,
    inbox: Arc<Mutex<LocalInbox>>,
    running: Arc<AtomicBool>,
}

#[derive(Default)]
struct LocalInbox {
    steers: VecDeque<InboxMessage>,
    queue: VecDeque<InboxMessage>,
    redirect: Option<InboxMessage>,
    open: bool,
}

struct SharedInbox {
    inner: Arc<Mutex<LocalInbox>>,
}

impl Inbox for SharedInbox {
    fn drain_steers(&mut self) -> Vec<InboxMessage> {
        let mut inbox = self.inner.lock().unwrap();
        if !inbox.open {
            return Vec::new();
        }
        inbox.steers.drain(..).collect()
    }

    fn close_or_drain(&mut self) -> Vec<InboxMessage> {
        let mut inbox = self.inner.lock().unwrap();
        if inbox.steers.is_empty() {
            inbox.open = false;
            Vec::new()
        } else {
            inbox.steers.drain(..).collect()
        }
    }
}

const OWNER_ENDED: &str = "所有者回合已结束";

impl LocalAgents {
    fn new(max_running: Option<u32>) -> Self {
        Self {
            max_running,
            runs: Mutex::new(Vec::new()),
        }
    }

    /// Cancel every child this process started. The owner's turn is over.
    fn reap(&self) {
        for run in self.runs.lock().unwrap().iter() {
            if run.running.load(Ordering::Acquire) {
                run.cancellation.lock().unwrap().cancel_because(OWNER_ENDED);
            }
        }
    }

    fn run(&self, id: &str) -> Result<LocalRun> {
        self.runs
            .lock()
            .unwrap()
            .iter()
            .find(|run| run.id == id)
            .map(|run| LocalRun {
                id: run.id.clone(),
                name: run.name.clone(),
                cancellation: Arc::clone(&run.cancellation),
                inbox: Arc::clone(&run.inbox),
                running: Arc::clone(&run.running),
            })
            .ok_or_else(|| format!("{id} is not a child of this session").into())
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn spawn(
        &self,
        parent: &mut History,
        delegation: &Delegation,
        parent_cancel: &Cancellation,
        prompt: &str,
        name: Option<String>,
        model: Option<String>,
        effort: Option<String>,
        detach: bool,
        worktree: bool,
        group: Option<String>,
    ) -> Result<Value> {
        if history::slot_meta(&parent.state, &parent.session)?
            .is_some_and(|s| s.parent.is_some() || s.model_fork)
        {
            return Err(crate::host::failure(
                "denied",
                "nested delegation is not allowed",
            ));
        }
        if detach {
            return Err(crate::host::failure(
                "invalid",
                "detach is not available without a daemon",
            ));
        }
        if worktree {
            return Err(crate::host::failure(
                "invalid",
                "worktree is not available without a daemon",
            ));
        }
        if group.as_deref().is_some_and(|name| !name.is_empty()) {
            return Err(crate::host::failure(
                "invalid",
                "group is not available without a daemon",
            ));
        }
        if prompt.trim().is_empty() {
            return Err(crate::host::failure(
                "invalid",
                "agent.spawn needs a prompt",
            ));
        }
        let running = self
            .runs
            .lock()
            .unwrap()
            .iter()
            .filter(|run| run.running.load(Ordering::Acquire))
            .count() as u32;
        if let Some(limit) = self.max_running
            && running >= limit
        {
            return Err(crate::host::failure(
                "limit",
                format!("max_running {limit} reached"),
            ));
        }
        // An empty name means no name, as for the daemon.
        let name = name.filter(|name| !name.is_empty());
        if let Some(name) = &name
            && history::name_taken(&delegation.state, name)?
        {
            return Err(crate::host::failure(
                "invalid",
                format!("name {name} is already in use"),
            ));
        }
        let mut session = delegation.child(model, effort, parent_cancel)?;
        if let Some(name) = &name
            && let Err(error) = session.set_name(name)
        {
            session.history.discard()?;
            return Err(error);
        }
        let id = session.id().to_owned();
        let stored = session.name()?;
        let cancel = Cancellation::new();
        session.set_cancellation(cancel.clone());
        let inbox = Arc::new(Mutex::new(LocalInbox {
            open: true,
            ..LocalInbox::default()
        }));
        let running = Arc::new(AtomicBool::new(true));
        let slot = Arc::new(Mutex::new(cancel.clone()));
        parent.event(
            "agent_spawned",
            &json!({
                "childSessionId": id,
                "name": &stored,
                "detached": false,
            }),
        )?;
        self.runs.lock().unwrap().push(LocalRun {
            id: id.clone(),
            name: stored,
            cancellation: Arc::clone(&slot),
            inbox: Arc::clone(&inbox),
            running: Arc::clone(&running),
        });
        let parent_span = tracing::Span::current();
        let prompt = prompt.to_owned();
        let sender = delegation.parent_session.clone();
        thread::spawn(move || {
            let _enter = parent_span.enter();
            drive_local(session, prompt, Some(sender), inbox, slot);
            running.store(false, Ordering::Release);
        });
        Ok(json!({"session_id": id}))
    }

    pub(crate) fn list(&self, state: &Path, parent: &str) -> Result<Value> {
        let runs = history::children_of(state, parent)?;
        let mut rows = Vec::new();
        for (id, name) in runs {
            let running = self
                .runs
                .lock()
                .unwrap()
                .iter()
                .find(|run| run.id == id)
                .is_some_and(|run| run.running.load(Ordering::Acquire));
            rows.push(history::describe_agent(
                state,
                &id,
                name.as_deref(),
                running,
                None,
            )?);
        }
        Ok(Value::Array(rows))
    }

    pub(crate) fn status(&self, state: &Path, id: &str) -> Result<Value> {
        let run = self.run(id)?;
        history::describe_agent(
            state,
            id,
            run.name.as_deref(),
            run.running.load(Ordering::Acquire),
            None,
        )
    }

    pub(crate) fn cancel(&self, id: &str) -> Result<Value> {
        let run = self.run(id)?;
        run.cancellation.lock().unwrap().cancel();
        Ok(json!({}))
    }

    pub(crate) fn send(
        &self,
        state: &Path,
        id: &str,
        text: &str,
        how: &str,
        from: &str,
    ) -> Result<Value> {
        if text.trim().is_empty() {
            return Err(crate::host::failure("invalid", "agent.send needs text"));
        }
        let run = self.run(id)?;
        let running = run.running.load(Ordering::Acquire);
        let turn = history::latest_turn(state, id)?.unwrap_or_else(|| "inbox".into());
        let (kind, turn_id, deliver) = match how {
            "queue" => ("inbox_queued", "inbox", false),
            "inject" if running => ("inbox_queued", turn.as_str(), true),
            "inject" => ("inbox_queued", "inbox", false),
            "steer" if running => ("inbox_steered", turn.as_str(), true),
            "steer" => ("inbox_steered", "inbox", false),
            "redirect" if running => ("inbox_redirected", turn.as_str(), true),
            "redirect" => return Err("session has no active turn".into()),
            _ => {
                return Err(crate::host::failure(
                    "invalid",
                    "how must be queue, steer, redirect or inject",
                ));
            }
        };
        let mut payload = json!({"text": text, "from": from});
        if how == "inject" {
            payload["how"] = json!("inject");
        }
        if how != "queue" && how != "inject" {
            payload["target_turn"] = json!(turn_id);
        }
        let event = history::publish(state, id, turn_id, kind, &payload, |_| {})?;
        let message = InboxMessage {
            seq: event.seq,
            images: Vec::new(),
            text: text.to_owned(),
            origin: None,
            from: Some(from.to_owned()),
            from_name: None,
            depth: 0,
            how: how.to_owned(),
            todo: None,
            mode: None,
            sandbox: None,
        };
        let mut inbox = run.inbox.lock().unwrap();
        match how {
            "queue" => inbox.queue.push_back(message),
            "steer" | "inject" if deliver && inbox.open => inbox.steers.push_back(message),
            "redirect" if deliver => {
                inbox.redirect = Some(message);
                inbox.open = false;
                run.cancellation.lock().unwrap().cancel();
            }
            _ => {}
        }
        Ok(json!({"seq": event.seq}))
    }
}

fn drive_local(
    mut session: Session,
    mut text: String,
    mut from: Option<String>,
    inbox: Arc<Mutex<LocalInbox>>,
    slot: Arc<Mutex<Cancellation>>,
) {
    let mut cancel = slot.lock().unwrap().clone();
    loop {
        session.set_cancellation(cancel.clone());
        session.set_inbox(Some(Box::new(SharedInbox {
            inner: Arc::clone(&inbox),
        })));
        let outcome = session.run_child(&text, from.as_deref());
        let ended = cancel.is_cancelled();
        let next = {
            let mut guard = inbox.lock().unwrap();
            if let Some(message) = guard.redirect.take() {
                Some(message)
            } else if outcome.is_ok() && !ended {
                guard.queue.pop_front()
            } else {
                guard.queue.clear();
                None
            }
        };
        let Some(message) = next else {
            break;
        };
        text = message.text;
        from = message.from;
        cancel = Cancellation::new();
        *slot.lock().unwrap() = cancel.clone();
        inbox.lock().unwrap().open = true;
    }
}

pub(crate) struct Delegation {
    workspace: std::path::PathBuf,
    state: std::path::PathBuf,
    pub(crate) parent_session: String,
    fixed: SessionConfig,
    catalog: Arc<ModelCatalog>,
    project_trusted: bool,
    mcp_config: McpConfig,
    skills: Skills,
    hooks: Hooks,
    max_running: Option<u32>,
}

impl Delegation {
    fn new(session: &Session) -> Self {
        Self {
            workspace: session.history.workspace.clone(),
            state: session.history.state.clone(),
            parent_session: session.id().to_owned(),
            fixed: session.fixed.clone(),
            catalog: session.catalog.clone(),
            project_trusted: session.project_trusted,
            mcp_config: session.mcp.config().clone(),
            skills: session.skills.clone(),
            hooks: session.hooks.clone(),
            max_running: session.local.max_running,
        }
    }

    pub(crate) fn child(
        &self,
        model: Option<String>,
        effort: Option<String>,
        cancellation: &Cancellation,
    ) -> Result<Session> {
        cancellation.check()?;
        let mut fixed = history::stored_config(&self.state, &self.parent_session)?;
        fixed.mcp_env_references = self.fixed.mcp_env_references.clone();
        let snapshot = history::snapshot_body(&self.state, &self.parent_session)?;
        let history = History::create(
            &self.workspace,
            &self.state,
            &fixed,
            &snapshot,
            Some(&self.parent_session),
        )?;
        let mut session = Session::from_history(
            history,
            fixed,
            self.catalog.clone(),
            self.project_trusted,
            self.mcp_config.clone(),
            self.skills.clone(),
            self.hooks.clone(),
            self.max_running,
        )?;
        if history::session_mode(&self.state, &self.parent_session)? == Mode::Plan {
            session.history.set_mode("mode", Mode::Plan)?;
        }
        if let Some(permissions) = history::session_permissions(&self.state, &self.parent_session)?
        {
            session.history.set_permissions("sandbox", permissions)?;
        }
        if let Some(name) = model {
            let (_, spec) = self.catalog.resolve(&name)?;
            session.select_model(name, spec)?;
        }
        if let Some(level) = effort {
            session.select_effort(reasoning_effort(&level).ok_or("unknown reasoning effort")?)?;
        }
        Ok(session)
    }
}

/// Open a child session of `parent` without starting its turn. The caller holds
/// the new session's lock and starts the turn itself.
#[allow(clippy::too_many_arguments)]
pub(crate) fn open_spawned(
    config: &Config,
    parent: &str,
    name: Option<&str>,
    model: Option<String>,
    effort: Option<String>,
    mode: Option<Mode>,
    validate_model: bool,
    worktree: bool,
) -> Result<Session> {
    let workspace = history::workspace(&config.state_dir, parent)?
        .ok_or_else(|| format!("unknown session {parent}"))?;
    let parent_workspace = PathBuf::from(&workspace);
    let base = if worktree {
        Some(crate::worktree::require_head(&parent_workspace)?)
    } else {
        None
    };
    let mut fixed = history::stored_config(&config.state_dir, parent)?;
    fixed.mcp_env_references = config.mcp_env_references.clone();
    let body = history::snapshot_body(&config.state_dir, parent)?;
    if !config.project_trusted
        && body
            .get("project_trusted")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    {
        return Err(format!(
            "session {parent} was created while this project was trusted, but that trust is now \
             revoked or unset. Reopen the project after deciding trust before spawning from it"
        )
        .into());
    }
    let mut history = History::create(
        &parent_workspace,
        &config.state_dir,
        &fixed,
        &body,
        Some(parent),
    )?;
    if let Some(base) = base {
        let id = history.session.clone();
        let nick = history.name()?;
        let label = name
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .or(nick)
            .unwrap_or_else(|| id[..8].to_owned());
        let branch = format!("praxis/{label}");
        let dest = config.state_dir.join("worktrees").join(&id);
        if let Err(error) = crate::worktree::add(&parent_workspace, &dest, &branch) {
            let _ = history.discard();
            return Err(error);
        }
        if let Err(error) = history.set_worktree(&dest, &branch, &base) {
            let _ = crate::worktree::remove(&parent_workspace, &dest, true);
            let _ = history.discard();
            return Err(error);
        }
    }
    let mut session = Session::from_history(
        history,
        fixed,
        config.model_catalog(),
        config.project_trusted,
        config.mcp.clone(),
        Skills::from_config(config),
        Hooks::from_config(config),
        None,
    )?;
    let initial_mode = match mode {
        Some(mode) => Some(mode),
        None if history::session_mode(&config.state_dir, parent)? == Mode::Plan => Some(Mode::Plan),
        None => None,
    };
    if let Some(mode) = initial_mode
        && let Err(error) = session.history.set_mode("mode", mode)
    {
        session.abandon(&parent_workspace, worktree);
        return Err(error);
    }
    if let Some(permissions) = history::session_permissions(&config.state_dir, parent)?
        && let Err(error) = session.history.set_permissions("sandbox", permissions)
    {
        session.abandon(&parent_workspace, worktree);
        return Err(error);
    }
    if let Some(name) = name
        && let Err(error) = session.set_name(name)
    {
        session.abandon(&parent_workspace, worktree);
        return Err(error);
    }
    if validate_model {
        if let Some(model) = model {
            let spec = match config.model_catalog().resolve(&model) {
                Ok((_, spec)) => spec,
                Err(error) => {
                    session.abandon(&parent_workspace, worktree);
                    return Err(error);
                }
            };
            if let Err(error) = session.select_model(model, spec) {
                session.abandon(&parent_workspace, worktree);
                return Err(error);
            }
        }
        if let Some(level) = effort {
            let Some(effort) = reasoning_effort(&level) else {
                session.abandon(&parent_workspace, worktree);
                return Err("unknown reasoning effort".into());
            };
            if let Err(error) = session.select_effort(effort) {
                session.abandon(&parent_workspace, worktree);
                return Err(error);
            }
        }
    }
    Ok(session)
}

pub fn run_configured(model: &mut impl Provider, config: &Config, prompt: &str) -> Result<String> {
    Session::create(config)?.turn(model, prompt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Options;
    use std::collections::VecDeque;

    #[test]
    fn session_fast_override_survives_resume_and_stops_at_model_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("models.json"), r#"{"providers":{"fake":{"api":"openai-responses","apiKey":"sample","baseUrl":"http://127.0.0.1:1/v1","fast":true,"models":[{"id":"a"},{"id":"b","fast":false}]}}}"#).unwrap();
        std::fs::write(
            root.join("config.toml"),
            "[model]\nname='fake/a'\nfallback=['fake/b']\n",
        )
        .unwrap();
        let config = Config::load(Options {
            workspace: Some(root.to_owned()),
            state_dir: Some(root.join("state")),
            config: Some(root.join("config.toml")),
            ..Default::default()
        })
        .unwrap();
        let mut s = Session::create(&config).unwrap();
        let id = s.id().to_string();
        assert_eq!(s.show_json().unwrap()["fast"], true);
        s.run_control(&config, ControlOp::SetFast(Some(false)))
            .unwrap();
        let seq = s.history.last_seq();
        s.run_control(&config, ControlOp::SetFast(Some(false)))
            .unwrap();
        assert_eq!(s.history.last_seq(), seq);
        s.reload(&config).unwrap();
        assert_eq!(s.show_json().unwrap()["fast"], false);
        drop(s);
        let mut s = Session::resume(&config, &id).unwrap();
        assert!(!s.catalog.runtime(&s.fixed.model).unwrap().fast);
        s.run_control(&config, ControlOp::SetFast(None)).unwrap();
        assert!(s.catalog.runtime(&s.fixed.model).unwrap().fast);
        s.run_control(&config, ControlOp::SetFast(Some(true)))
            .unwrap();
        assert!(!s.catalog.failover_models(&s.fixed.model)[0].fast);
        s.run_control(&config, ControlOp::SetModel("fake/b".into()))
            .unwrap();
        assert_eq!(s.fixed.model.fast, None);
        assert_eq!(s.show_json().unwrap()["fast"], false);
        s.fixed.model.fallback = vec!["fake/a".into()];
        assert!(s.catalog.failover_models(&s.fixed.model)[0].fast);
        s.run_control(&config, ControlOp::SetFast(Some(false)))
            .unwrap();
        assert!(!s.catalog.failover_models(&s.fixed.model)[0].fast);
    }

    #[test]
    fn leaving_codex_drops_the_persistent_effort() {
        let root = tempfile::tempdir().unwrap();
        let (catalog, _) =
            ModelCatalog::load(&root.path().join("models.json"), root.path()).unwrap();
        let mut fixed = SessionConfig::default();
        select_model_config(&mut fixed, &catalog, "openai-codex/gpt-6.2-sol").unwrap();
        select_effort_config(&mut fixed, "persistent").unwrap();
        select_model_config(&mut fixed, &catalog, "google/gemini-4-neon").unwrap();
        assert_eq!(fixed.model.effort, None);
    }

    #[test]
    fn permissions_override_applies_and_plan_mode_still_wins() {
        let mut auto = Permissions::parse("auto").unwrap();
        auto.network = Some(true);
        auto.gpu = Some(true);
        auto.writable_roots = Some(vec![PathBuf::from("/tmp/data")]);
        let configured = Permissions {
            sandbox: SandboxMode::WorkspaceWrite,
            approval: Approval::OnRequest,
            network: Some(false),
            gpu: Some(false),
            writable_roots: Some(vec![PathBuf::from("/tmp/cfg")]),
        };
        assert_eq!(
            effective_permissions(Mode::Build, Some(auto.clone()), configured.clone()),
            Permissions {
                sandbox: SandboxMode::WorkspaceWrite,
                approval: Approval::Auto,
                network: Some(true),
                gpu: Some(true),
                writable_roots: Some(vec![PathBuf::from("/tmp/data")]),
            }
        );
        assert_eq!(
            effective_permissions(Mode::Plan, Some(auto), configured),
            Permissions {
                sandbox: SandboxMode::ReadOnly,
                approval: Approval::Never,
                network: Some(true),
                gpu: Some(true),
                writable_roots: Some(Vec::new()),
            }
        );
    }

    #[test]
    fn auto_budget_supports_unlimited_and_inplace_updates() {
        let goal = crate::history::GoalState {
            seq: 0,
            text: "ship it".into(),
            check: Some("cargo test".into()),
            done: false,
            summary: None,
        };
        let fixed = SessionConfig::default();

        let (night, _, _, time) = prepare_start_auto(
            Some(goal.clone()),
            None,
            &fixed,
            None,
            None,
            None,
            false,
            true,
            None,
        )
        .unwrap();
        assert!(night["budget"]["turns"].is_null());
        assert_eq!(time, None);
        let (payload, report, _, _) = prepare_start_auto(
            Some(goal.clone()),
            None,
            &fixed,
            None,
            None,
            None,
            false,
            false,
            None,
        )
        .unwrap();
        assert_eq!(report, "auto 0/∞");
        assert!(payload["budget"]["turns"].is_null());
        assert!(payload["budget"]["time_ms"].is_null());

        // Live in-place budget update preserves started_at, turns_used, and spent_usd.
        let existing = crate::history::AutoState {
            budget: crate::history::AutoBudget {
                overnight: false,
                interval_ms: Some(60_000),
                turns: Some(20),
                time_ms: Some(3_600_000),
                cost_usd: Some(5.0),
            },
            started_at: 123_456,
            last_wake_at: Some(150_000),
            turns_used: 4,
            spent_usd: 1.25,
        };
        let (cleared, _, _, time) = prepare_start_auto(
            Some(goal.clone()),
            Some(existing.clone()),
            &fixed,
            None,
            None,
            None,
            true,
            true,
            None,
        )
        .unwrap();
        assert_eq!(time, None);
        assert!(cleared["budget"]["turns"].is_null());
        assert!(cleared["budget"]["cost_usd"].is_null());
        let (updated, report, started_at, time_ms) = prepare_start_auto(
            Some(goal),
            Some(existing),
            &fixed,
            Some(50),
            None,
            None,
            false,
            false,
            None,
        )
        .unwrap();
        assert_eq!(started_at, 123_456);
        assert_eq!(time_ms, Some(3_600_000));
        assert_eq!(updated["budget"]["turns"], 50);
        assert_eq!(updated["budget"]["interval_ms"], 60_000);
        assert_eq!(updated["last_wake_at"], 150_000);
        assert_eq!(updated["base_turns"], 4);
        assert_eq!(updated["base_spent_usd"], 1.25);
        assert!(report.starts_with("auto 4/50"), "{report}");
    }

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
        hooked_session(root, "")
    }

    /// A session whose configuration ends with `hooks`.
    fn hooked_session(root: &Path, hooks: &str) -> Session {
        let workspace = root.join("work");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(
            root.join("config.toml"),
            format!(
                "[model]\nname='local'\nbase_url='http://127.0.0.1:1/v1'\napi_key_env=''\n{hooks}"
            ),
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

    #[test]
    fn continuation_requires_current_interrupted_user_message() -> crate::Result<()> {
        let root = tempfile::tempdir()?;
        let mut s = session(root.path());
        let state = root.path().join("state");
        let id = s.id().to_owned();
        s.history
            .event_in("t1", "turn_started", &json!({"kind":"message"}))?;
        s.history.event_in(
            "t1",
            "user_message",
            &json!({"role":"user","content":"finish this"}),
        )?;
        drop(s);
        crate::history::recover(&state)?;
        let config = Config::load(Options {
            workspace: Some(root.path().join("work")),
            config: Some(root.path().join("config.toml")),
            state_dir: Some(state),
            ..Default::default()
        })?;
        let mut s = Session::resume(&config, &id)?;
        let seq = s.history.last_seq();
        assert!(s.continuation(Some(seq))?.contains("t1"));
        assert!(s.continuation(Some(seq - 1)).is_err());
        s.history
            .event_in("t2", "turn_started", &json!({"kind":"message"}))?;
        assert!(s.continuation(None).is_err());
        Ok(())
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
            images: Vec::new(),
            text: text.into(),
            origin: None,
            from: None,
            from_name: None,
            depth: 0,
            how: "steer".into(),
            todo: None,
            mode: None,
            sandbox: None,
        }
    }

    #[test]
    fn plan_switch_between_calls_blocks_writes_and_keeps_outputs_paired() {
        // The sandbox permits writes under TMPDIR even in Plan mode.
        let root =
            tempfile::tempdir_in(std::env::current_exe().unwrap().parent().unwrap()).unwrap();
        let mut session = session(root.path());
        let mut plan = steer(0, "");
        plan.mode = Some(Mode::Plan);
        session.set_inbox(Some(Box::new(Steers {
            after_calls: VecDeque::from([vec![], vec![plan, steer(7, "continue")]]),
            before_close: VecDeque::new(),
        })));
        let mut model = script([
            vec![call("c1", "touch first"), call("c2", "touch second")],
            vec![text("done")],
        ]);
        session.turn(&mut model, "go").unwrap();
        assert!(root.path().join("work/first").exists());
        assert!(!root.path().join("work/second").exists());
        assert_eq!(
            shape(&model.requests[1]),
            [
                "user go",
                "call c1",
                "call c2",
                "output c1",
                "output c2",
                "user The session switched to plan mode.",
                "user continue",
                &format!("user {}", crate::mode::PLAN_RULES)
            ]
        );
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
    fn hook_notes_follow_all_outputs_of_one_response() {
        let root = tempfile::tempdir().unwrap();
        let mut session = hooked_session(
            root.path(),
            "[[hooks]]\nevent = \"after_execution\"\ncommand = \"echo noted\"\n",
        );
        let mut model = script([
            vec![call("c1", "echo a"), call("c2", "echo b")],
            vec![text("done")],
        ]);
        session.turn(&mut model, "build").unwrap();
        let note = "user Hook `echo noted` (after_execution) says:\nnoted";
        assert_eq!(
            shape(&model.requests[1]),
            [
                "user build",
                "call c1",
                "call c2",
                "output c1",
                "output c2",
                note,
                note
            ]
        );
    }

    #[test]
    fn what_a_before_execution_hook_says_reaches_the_model_or_the_user() {
        let root = tempfile::tempdir().unwrap();
        let mut session = hooked_session(
            root.path(),
            "[[hooks]]\nevent = \"before_execution\"\ncommand = \"echo checked\"\n",
        );
        let note = "Hook `echo checked` (before_execution) says:\nchecked";
        let mut model = script([vec![call("c1", "echo a")], vec![text("done")]]);
        session.turn(&mut model, "go").unwrap();
        assert_eq!(
            shape(&model.requests[1]),
            ["user go", "call c1", "output c1", &format!("user {note}")]
        );
        // A program the user ran has no model to read the note.
        session.execute_turn(false, "echo hi".into()).unwrap();
        let shown: Vec<Value> = session
            .history
            .events(0, 100)
            .unwrap()
            .into_iter()
            .filter(|event| event.kind == "hook_output")
            .map(|event| event.payload)
            .collect();
        assert_eq!(shown, [json!({"event": "before_execution", "text": note})]);
    }

    /// Counts the escalations it is asked about, and approves them.
    struct Escalations(usize);

    impl Approver for Escalations {
        fn confirm(&mut self, _path: &str, _diff: &str) -> Result<bool> {
            Ok(false)
        }

        fn escalate(&mut self, _python: bool, _code: &str, _justification: &str) -> Result<bool> {
            self.0 += 1;
            Ok(true)
        }
    }

    #[test]
    fn a_program_a_hook_blocks_is_not_put_to_the_user_for_escalation() {
        let root = tempfile::tempdir().unwrap();
        let mut session = hooked_session(
            root.path(),
            "[[hooks]]\nevent = \"before_execution\"\ncommand = \"echo blocked >&2; exit 2\"\n",
        );
        let escalate = json!({"type": "function_call", "name": "shell", "call_id": "c1",
            "arguments": json!({"command": "echo out", "escalate": true,
                "justification": "needs more"}).to_string()});
        let mut model = script([vec![escalate], vec![text("done")]]);
        let mut asked = Escalations(0);
        session
            .turn_from(&mut model, "go", &[], None, None, None, &mut asked)
            .unwrap();
        assert_eq!(asked.0, 0);
        let output = model.requests[1]["input"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()["output"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(output, json!({"error": "blocked"}).to_string());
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
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
                while !started.exists() && std::time::Instant::now() < deadline {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                let observed = started.exists();
                cancellation.cancel();
                observed
            }
        });
        let mut model = script([vec![
            call("c1", "touch started; sleep 30"),
            call("c2", "touch second"),
        ]]);
        let error = session.turn(&mut model, "go").unwrap_err().to_string();
        assert!(
            watcher.join().unwrap(),
            "first call never created started: {error}"
        );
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
                "user Turn cancelled (reason: cancelled).",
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
    fn next_turn_sees_cancelled_and_failed_turn_reasons() {
        struct FailOnce(bool);
        impl Provider for FailOnce {
            fn respond(&mut self, request: Value) -> Result<ProviderResponse> {
                if !self.0 {
                    self.0 = true;
                    return Err("network timeout".into());
                }
                let items = request["input"].as_array().unwrap();
                let summary = items
                    .iter()
                    .filter_map(|item| item["content"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                assert!(summary.contains("cancelled"), "{summary}");
                assert!(summary.contains("failed"), "{summary}");
                assert!(summary.contains("network timeout"), "{summary}");
                Ok(vec![text("seen both")].into())
            }
        }

        let root = tempfile::tempdir().unwrap();
        let mut session = session(root.path());

        session.cancellation().cancel();
        let mut unused = script([]);
        assert!(session.turn(&mut unused, "first").is_err());

        let mut model = FailOnce(false);
        assert!(session.turn(&mut model, "second").is_err());

        assert_eq!(session.turn(&mut model, "third").unwrap(), "seen both");
    }

    #[test]
    fn restore_defers_skipped_call_notes_after_pending_outputs() {
        let root = tempfile::tempdir().unwrap();
        let mut session = session(root.path());
        let mut model = script([
            vec![
                json!({
                    "type": "function_call",
                    "name": "shell",
                    "call_id": "c1",
                    "arguments": "{bad"
                }),
                call("c2", "echo ok"),
            ],
            vec![text("done")],
        ]);
        assert_eq!(session.turn(&mut model, "go").unwrap(), "done");

        let mut next = script([vec![text("after")]]);
        assert_eq!(session.turn(&mut next, "next").unwrap(), "after");
        let got = shape(&next.requests[0]);
        assert_eq!(got.len(), 6, "{got:?}");
        assert_eq!(&got[..3], ["user go", "call c2", "output c2"]);
        assert!(
            got[3].starts_with("user Previous tool call `c1`"),
            "{got:?}"
        );
        assert_eq!(&got[4..], ["assistant", "user next"]);
    }

    #[test]
    fn repeated_calls_are_paired_once_per_id() {
        let root = tempfile::tempdir().unwrap();
        let mut session = session(root.path());
        let first = call("c1", "echo ok");
        let mut model = script([
            vec![first.clone(), call("c2", "echo ok"), first.clone(), first],
            vec![text("done")],
        ]);
        assert_eq!(session.turn(&mut model, "go").unwrap(), "done");
        assert_eq!(
            shape(&model.requests[1]),
            ["user go", "call c1", "call c2", "output c1", "output c2"]
        );
    }

    #[test]
    fn conflicting_call_id_prevents_the_entire_batch_from_running() {
        let first = call("c1", "touch started");
        let mut renamed = first.clone();
        renamed["name"] = json!("python");
        for conflict in [renamed, call("c1", "echo other")] {
            let root = tempfile::tempdir().unwrap();
            let mut session = session(root.path());
            let mut model = script([vec![first.clone(), conflict]]);
            let error = session.turn(&mut model, "go").unwrap_err().to_string();
            assert!(
                error.contains("conflicting function calls for call_id `c1`"),
                "{error}"
            );
            assert!(!root.path().join("work/started").exists());
        }
    }

    #[test]
    fn missing_call_id_is_fed_back_without_failing_turn() {
        let root = tempfile::tempdir().unwrap();
        let mut session = session(root.path());
        let mut model = script([
            vec![json!({
                "type": "function_call",
                "name": "shell",
                "arguments": "{\"command\":\"echo hi\"}"
            })],
            vec![text("recovered")],
        ]);
        assert_eq!(session.turn(&mut model, "go").unwrap(), "recovered");
        let second = model.requests[1]["input"].as_array().unwrap();
        assert!(second.iter().any(|item| {
            item["role"] == "user"
                && item["content"]
                    .as_str()
                    .is_some_and(|s| s.contains("missing or empty call_id"))
        }));
    }

    #[test]
    fn side_question_forwards_multi_turn_history_without_polluting_session() {
        let root = tempfile::tempdir().unwrap();
        let mut session = session(root.path());
        let mut main_model = script([vec![text("main-reply")]]);
        assert_eq!(
            session.turn(&mut main_model, "hello").unwrap(),
            "main-reply"
        );

        let mut btw_model = script([vec![text("btw-2")]]);
        let history = vec![crate::rpc::types::BtwTurn {
            question: "q1".into(),
            answer: "a1".into(),
        }];
        let ans = session
            .side_question(&mut btw_model, "q2", &history)
            .unwrap();
        assert_eq!(ans, "btw-2");
        assert_eq!(btw_model.requests[0]["tool_choice"], "none");
        let sent = btw_model.requests[0]["input"].as_array().unwrap();
        let summary = shape(&btw_model.requests[0]);
        assert_eq!(summary[..2], ["user hello", "assistant"]);
        assert!(
            sent.iter().any(|item| item["role"] == "user"
                && item["content"].as_str().is_some_and(|s| s.contains("q1"))),
            "{summary:?}"
        );
        assert!(
            sent.iter().any(|item| {
                item["role"] == "assistant" && item["content"][0]["text"].as_str() == Some("a1")
            }),
            "{summary:?}"
        );
        assert_eq!(sent.last().unwrap()["content"].as_str(), Some("q2"));
        assert_eq!(
            session
                .history
                .events(0, 100)
                .unwrap()
                .iter()
                .filter(|e| e.kind == "user_message")
                .count(),
            1
        );
    }

    #[test]
    fn fork_with_btw_promotes_side_turns_into_new_session() {
        let root = tempfile::tempdir().unwrap();
        let mut session = session(root.path());
        let mut main_model = script([vec![text("main-reply")]]);
        assert_eq!(
            session.turn(&mut main_model, "hello").unwrap(),
            "main-reply"
        );

        let btw_turns = vec![crate::rpc::types::BtwTurn {
            question: "side-q1".into(),
            answer: "side-a1".into(),
        }];
        let forked_id = session.fork_with_btw(None, &btw_turns).unwrap();
        let cfg = Config::load(Options {
            workspace: Some(root.path().join("work")),
            config: Some(root.path().join("config.toml")),
            state_dir: Some(root.path().join("state")),
            ..Default::default()
        })
        .unwrap();
        let mut forked = Session::open(&cfg, &forked_id, true).unwrap();
        let mut fork_model = script([vec![text("fork-next-reply")]]);
        assert_eq!(
            forked.turn(&mut fork_model, "continue").unwrap(),
            "fork-next-reply"
        );
        assert_eq!(
            shape(&fork_model.requests[0]),
            [
                "user hello",
                "assistant",
                "user side-q1",
                "assistant",
                "user continue",
            ]
        );
        assert_eq!(
            session
                .history
                .events(0, 100)
                .unwrap()
                .iter()
                .filter(|e| e.kind == "user_message")
                .count(),
            1
        );
    }

    #[test]
    fn show_json_returns_effective_permissions_and_quota_park_schedule_rules() {
        let root = tempfile::tempdir().unwrap();
        let mut session = session(root.path());
        let cfg = Config::load(Options {
            workspace: Some(root.path().join("work")),
            config: Some(root.path().join("config.toml")),
            state_dir: Some(root.path().join("state")),
            ..Default::default()
        })
        .unwrap();
        let extra = root.path().join("extra");
        std::fs::create_dir_all(&extra).unwrap();

        session
            .run_control(
                &cfg,
                ControlOp::SetPermissions {
                    sandbox: SandboxMode::WorkspaceWrite,
                    approval: Approval::Never,
                    network: Some(true),
                    gpu: Some(true),
                    writable_roots: Some(vec![extra.clone()]),
                },
            )
            .unwrap();
        let shown = session.show_json().unwrap();
        assert_eq!(shown["permissions"]["network"], true);
        assert_eq!(shown["permissions"]["gpu"], true);
        assert_eq!(
            shown["permissions"]["writable_roots"],
            serde_json::json!([extra])
        );

        let now = crate::schedule::now_millis();
        crate::history::insert_schedule(
            &session.history.state,
            session.id(),
            "resume",
            crate::schedule::ScheduleKind::At,
            "10s",
            now + 10_000,
            None,
            now,
            crate::schedule::SchedulePurpose::QuotaPark,
        )
        .unwrap();
        assert!(session.run_control(&cfg, ControlOp::StopAuto {}).is_err());
        session.run_control(&cfg, ControlOp::ClearGoal {}).unwrap();
        assert_eq!(
            crate::history::list_schedules(&session.history.state, Some(session.id()), None, true,)
                .unwrap()
                .len(),
            1
        );
        session
            .run_control(
                &cfg,
                ControlOp::SetGoal {
                    text: "new goal".into(),
                    check: None,
                },
            )
            .unwrap();
        assert!(
            crate::history::list_schedules(&session.history.state, Some(session.id()), None, true,)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn compacted_pin_keeps_the_sending_agent() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut session = session(root.path());
        let message = json!({"role":"user", "content":"status", "from":"peer", "from_name":"Builder", "depth":2});
        session.history.event_in("t1", "user_message", &message)?;
        let seq = session.history.last_seq();
        session.history.pin_user_message(seq, true)?;
        session.record_compact(
            "t2",
            &context_budget::CompactedSummary {
                summary: "summary".into(),
                source_from_seq: seq,
                source_to_seq: seq,
                tail_start_seq: seq + 1,
                estimated_before: 100,
                estimated_after: 40,
            },
            json!({}),
            false,
        )?;
        let input = session.restore()?;
        let pin = input
            .iter()
            .find(|item| item.turn == "context-pin")
            .unwrap();
        let text = crate::provider::prompt_text(&pin.value);
        assert!(
            text.starts_with(r#"<praxis-message source="agent" from="peer Builder" depth="2">"#),
            "{text}"
        );
        assert!(text.ends_with("status</praxis-message>"));
        Ok(())
    }

    #[test]
    fn record_compact_preserves_fold_through_in_current_turn() {
        let root = tempfile::tempdir().unwrap();
        let mut session = session(root.path());
        session
            .history
            .event_in("t1", "user_message", &json!({"content": "old"}))
            .unwrap();
        session
            .history
            .event_in("t2", "user_message", &json!({"content": "cur"}))
            .unwrap();
        let tail_seq = session.history.last_seq();
        session.set_fold(tail_seq, true).unwrap();
        assert_eq!(session.folded_through().unwrap(), tail_seq);

        let mut compacted = context_budget::CompactedSummary {
            summary: "summary".into(),
            source_from_seq: 1,
            source_to_seq: tail_seq - 1,
            tail_start_seq: tail_seq,
            estimated_before: 100,
            estimated_after: 40,
        };
        session
            .record_compact("t2", &compacted, json!({}), true)
            .unwrap();
        assert_eq!(session.folded_through().unwrap(), tail_seq);

        session
            .record_compact("t2", &compacted, json!({}), false)
            .unwrap();
        assert_eq!(session.folded_through().unwrap(), 0);

        session.set_fold(tail_seq, true).unwrap();
        compacted.tail_start_seq = tail_seq + 10;
        session
            .record_compact("t3", &compacted, json!({}), true)
            .unwrap();
        assert_eq!(session.folded_through().unwrap(), 0);
    }

    #[test]
    fn progress_alone_keeps_a_normal_turn_running() {
        let root = tempfile::tempdir().unwrap();
        let mut session = session(root.path());
        let mut progress = text("checking");
        progress["phase"] = "commentary".into();
        let mut model = script([vec![progress], vec![text("done")]]);
        assert_eq!(session.turn(&mut model, "check").unwrap(), "done");
        assert_eq!(session.last_reply().unwrap(), "done");
    }

    #[test]
    fn output_limit_continuation_keeps_earlier_text() {
        struct Responses(VecDeque<ProviderResponse>);
        impl Provider for Responses {
            fn respond(&mut self, _request: Value) -> Result<ProviderResponse> {
                self.0
                    .pop_front()
                    .ok_or_else(|| "unexpected model request".into())
            }
        }
        let limited = |s: &str| {
            let mut r: ProviderResponse = vec![text(s)].into();
            r.output_limit = true;
            r
        };
        let done = |s: &str| -> ProviderResponse { vec![text(s)].into() };

        let root = tempfile::tempdir().unwrap();
        let mut session = session(root.path());
        let mut model = Responses(VecDeque::from([limited("part 1 "), done("part 2")]));
        assert_eq!(session.turn(&mut model, "go").unwrap(), "part 1 part 2");
        assert_eq!(session.last_reply().unwrap(), "part 1 part 2");

        let append = call("append", "echo x >> marker");
        let mut first: ProviderResponse = vec![append.clone()].into();
        first.output_limit = true;
        let mut replay = Responses(VecDeque::from([first, vec![append, text("done")].into()]));
        assert_eq!(session.turn(&mut replay, "append once").unwrap(), "done");
        assert_eq!(
            std::fs::read_to_string(root.path().join("work/marker")).unwrap(),
            "x\n"
        );

        let unknown_call =
            json!({"type": "function_call", "name": "unknown", "call_id": "c1", "arguments": "{}"});
        let mut model = Responses(VecDeque::from([
            limited("dropped prefix"),
            vec![unknown_call].into(),
            done("after tool"),
        ]));
        assert_eq!(session.turn(&mut model, "go2").unwrap(), "after tool");
    }

    #[test]
    fn context_uses_this_sessions_measured_prompt_and_new_text_after_reopen() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut s = hooked_session(
            root.path(),
            "context_window=8000\nreserve_output_tokens=1000\n[context]\nauto_compact=0.1",
        );
        let id = s.id().to_owned();
        let mut signed = call("c1", "echo ok");
        signed["thought_signatures"] = json!(["s".repeat(40_000)]);
        let mut model = script([vec![signed], vec![text("done")]]);
        s.turn(&mut model, "go")?;
        assert!(
            model.requests[1]["input"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["thought_signatures"][0]
                    .as_str()
                    .is_some_and(|s| s.len() == 40_000))
        );
        assert!(s.context_stats()?.estimated_tokens < 6_000);
        assert_eq!(s.folded_through()?, 0);

        // A large local estimate alone must not force a summary on the next request.
        struct Measured;
        impl Provider for Measured {
            fn respond(&mut self, _: Value) -> Result<ProviderResponse> {
                Ok(ProviderResponse {
                    output: vec![text("ok")],
                    usage: Some(crate::provider::Usage {
                        input_tokens: 2_000,
                        ..Default::default()
                    }),
                    ..Default::default()
                })
            }
        }
        s.fixed.context.auto_compact = 0.0;
        s.turn(&mut Measured, &"z".repeat(30_000))?;
        drop(s);
        let config = Config::load(Options {
            workspace: Some(root.path().join("work")),
            config: Some(root.path().join("config.toml")),
            state_dir: Some(root.path().join("state")),
            ..Default::default()
        })?;
        let mut s = Session::resume(&config, &id)?;
        let stats = s.context_stats()?;
        let read = Session::read_only(&config, &id)?.usage()?;
        assert_eq!(read.context.estimated_tokens, stats.estimated_tokens);
        assert_eq!(stats.measured_input_tokens, Some(2_000));
        assert!((2_000..2_200).contains(&stats.estimated_tokens));
        let mut next = script([vec![text("done")]]);
        s.turn(&mut next, &"y".repeat(4_000))?;
        let status = &next.requests[0]["context_status"];
        let used = status["estimated_input"].as_u64().unwrap();
        assert!((3_000..3_300).contains(&used));
        assert_eq!(status["remaining_before_compact"], 6_000 - used);
        assert_eq!(s.folded_through()?, 0);
        Ok(())
    }

    #[test]
    fn auto_compact_folds_older_tool_outputs_before_calling_summary_model() {
        let root = tempfile::tempdir().unwrap();
        let mut session = session(root.path());
        session.fixed.model.context_window = 6_000;
        session.fixed.model.reserve_output_tokens = 1_000;
        session.fixed.context.auto_compact = 0.25;
        session.history.update_config(&session.fixed).unwrap();

        // Turn 1 produces a large older tool output (~3000 tokens) from a short command.
        let cmd = "python3 -c 'print(\"x\" * 12000)'";
        let mut turn1 = script([vec![call("c1", cmd)], vec![text("turn1 done")]]);
        assert_eq!(session.turn(&mut turn1, "step1").unwrap(), "turn1 done");
        assert_eq!(turn1.requests.len(), 2);

        // Turn 2 exceeds threshold (4500) unless turn1's tool output is folded first.
        // With folding, it drops well below 4500 so no summary model call is made.
        let mut turn2 = script([vec![text("turn2 done")]]);
        assert_eq!(
            session.turn(&mut turn2, &"y".repeat(4_000)).unwrap(),
            "turn2 done"
        );
        assert_eq!(turn2.requests.len(), 1);
        let events = session.history.events(0, 100).unwrap();
        assert!(events.iter().any(|e| e.kind == "context_fold"));
        assert!(!events.iter().any(|e| e.kind == "context_compact"));
    }

    #[test]
    fn auto_compact_calls_summary_model_when_older_fold_is_insufficient() {
        let root = tempfile::tempdir().unwrap();
        let mut session = session(root.path());
        session.fixed.model.context_window = 6_000;
        session.fixed.model.reserve_output_tokens = 1_000;
        session.fixed.context.auto_compact = 0.25;
        session.history.update_config(&session.fixed).unwrap();

        let mut turn1 = script([
            vec![call("c1", "echo small")],
            vec![text(&"a".repeat(16_000))],
        ]);
        assert!(session.turn(&mut turn1, "step1").is_ok());

        // Folding turn1's small output is not enough because turn1's assistant text
        // already exceeds threshold; summary model must be called first, then turn2.
        let mut turn2 = script([vec![text("handoff summary")], vec![text("turn2 done")]]);
        assert_eq!(session.turn(&mut turn2, "step2").unwrap(), "turn2 done");
        assert_eq!(turn2.requests.len(), 2);
        let events = session.history.events(0, 100).unwrap();
        assert!(events.iter().any(|e| e.kind == "context_fold"));
        assert!(events.iter().any(|e| e.kind == "context_compact"));
    }

    #[test]
    fn fold_older_unfolded_outputs_keeps_latest_current_turn_output() {
        let root = tempfile::tempdir().unwrap();
        let mut session = session(root.path());
        session.history.begin_turn().unwrap();
        let turn = session.history.turn_id().to_owned();
        // Advance history.last_seq() so set_fold's clamp(0, last_seq) does not zero out seq 3.
        for _ in 0..5 {
            session.history.event("turn_started", &json!({})).unwrap();
        }

        let input_single_step = vec![
            PromptItem::event(json!({"role": "user", "content": "go"}), 1, turn.clone()),
            PromptItem::event(
                json!({"type": "function_call", "call_id": "c1", "name": "shell", "arguments": "{}"}),
                2,
                turn.clone(),
            ),
            PromptItem::event(
                json!({"type": "function_call_output", "call_id": "c1", "output": "fresh"}),
                3,
                turn.clone(),
            ),
        ];
        assert!(
            !session
                .fold_older_unfolded_outputs(&input_single_step)
                .unwrap()
        );
        assert_eq!(session.folded_through().unwrap(), 0);

        let mut input_two_steps = input_single_step;
        input_two_steps.push(PromptItem::event(
            json!({"type": "function_call", "call_id": "c2", "name": "shell", "arguments": "{}"}),
            4,
            turn.clone(),
        ));
        input_two_steps.push(PromptItem::event(
            json!({"type": "function_call_output", "call_id": "c2", "output": "newest"}),
            5,
            turn,
        ));
        assert!(
            session
                .fold_older_unfolded_outputs(&input_two_steps)
                .unwrap()
        );
        assert_eq!(session.folded_through().unwrap(), 3);
    }

    #[test]
    fn client_surface_note_distinguishes_local_web_remote_web_and_tui() {
        let root = tempfile::tempdir().unwrap();
        let mut session = session(root.path());

        session.set_client_surface(Some(ClientSurface {
            kind: "web".into(),
            url: Some("http://127.0.0.1:4123".into()),
        }));
        let mut m1 = script([vec![text("ok1")]]);
        session.turn(&mut m1, "hello1").unwrap();
        let web = m1.requests[0]["instructions"].as_str().unwrap();
        assert!(web.contains("praxis-charts"));
        assert!(web.find("prefer inline").unwrap() < web.find("Skill praxis-charts").unwrap());
        assert!(web.contains("praxis.images.generate"));
        assert!(web.contains("PRAXIS_WEB_URL"));
        assert!(!web.contains("127.0.0.1"));
        assert_eq!(
            m1.requests[0]["input"].as_array().unwrap().last().unwrap()["content"],
            "hello1"
        );

        session.set_client_surface(Some(ClientSurface {
            kind: "web".into(),
            url: None,
        }));
        let mut m2 = script([vec![text("ok2")]]);
        session.turn(&mut m2, "hello2").unwrap();
        let remote = m2.requests[0]["instructions"].as_str().unwrap();
        assert!(remote.contains("praxis-charts"));
        assert!(remote.contains("remote Praxis Web UI"));
        assert!(!remote.contains("PRAXIS_WEB_URL"));
        assert_eq!(
            m2.requests[0]["input"].as_array().unwrap().last().unwrap()["content"],
            "hello2"
        );

        // Clearing client_surface removes the transient note on TUI turns without polluting history.
        session.set_client_surface(None);
        let mut m3 = script([vec![text("ok3")]]);
        session.turn(&mut m3, "hello3").unwrap();
        let req3 = m3.requests[0].to_string();
        assert!(!req3.contains("inline `praxis` JSON fences"));
        assert!(!req3.contains("PRAXIS_WEB_URL"));
        assert!(!req3.contains("remote Praxis Web UI"));
    }

    #[test]
    fn pending_injects_are_delivered_before_main_user_message() {
        let root = tempfile::tempdir().unwrap();
        let mut session = session(root.path());
        session.set_pending_injects(vec![InboxMessage {
            seq: 42,
            text: "remember constraint X".into(),
            images: Vec::new(),
            origin: None,
            from: Some("watcher-1".into()),
            from_name: Some("watcher".into()),
            depth: 1,
            how: "inject".into(),
            todo: None,
            mode: None,
            sandbox: None,
        }]);
        let mut model = script([vec![text("ack")]]);
        assert_eq!(session.turn(&mut model, "do work").unwrap(), "ack");
        assert_eq!(
            shape(&model.requests[0]),
            ["user remember constraint X", "user do work"]
        );
        let events = session.history.events(0, 100).unwrap();
        let injected_ev = events
            .iter()
            .find(|e| e.kind == "user_message" && e.payload["source_seq"] == 42)
            .unwrap();
        assert_eq!(injected_ev.payload["from"], "watcher-1");
        assert_eq!(injected_ev.payload["from_name"], "watcher");
        assert_eq!(injected_ev.payload["depth"], 1);
    }

    #[test]
    fn session_injects_and_clears_praxis_web_url_across_turns() {
        let root = tempfile::tempdir().unwrap();
        let mut session = session(root.path());
        let py_call = |id: &str, code: &str| {
            json!({"type": "function_call", "name": "python", "call_id": id,
                "arguments": json!({"code": code}).to_string()})
        };

        session.set_client_surface(Some(ClientSurface {
            kind: "web".into(),
            url: Some("http://127.0.0.1:4321".into()),
        }));
        let mut m1 = script([
            vec![
                call("b1", "printf '%s' \"${PRAXIS_WEB_URL:-NONE}\" > bash1"),
                py_call(
                    "p1",
                    "import os\nopen('py1', 'w').write(os.environ.get('PRAXIS_WEB_URL', 'NONE'))",
                ),
            ],
            vec![text("done1")],
        ]);
        assert_eq!(session.turn(&mut m1, "t1").unwrap(), "done1");
        assert_eq!(
            m1.requests[0]["instructions"],
            m1.requests[1]["instructions"]
        );
        let input = m1.requests[1]["input"].as_array().unwrap();
        assert_eq!(input.last().unwrap()["type"], "function_call_output");
        assert_eq!(
            input.iter().filter(|item| item["role"] == "user").count(),
            1
        );

        session.set_client_surface(None);
        let mut m2 = script([
            vec![
                call("b2", "printf '%s' \"${PRAXIS_WEB_URL:-NONE}\" > bash2"),
                py_call(
                    "p2",
                    "import os\nopen('py2', 'w').write(os.environ.get('PRAXIS_WEB_URL', 'NONE'))",
                ),
            ],
            vec![text("done2")],
        ]);
        assert_eq!(session.turn(&mut m2, "t2").unwrap(), "done2");

        let work = root.path().join("work");
        assert_eq!(
            std::fs::read_to_string(work.join("bash1")).unwrap(),
            "http://127.0.0.1:4321"
        );
        assert_eq!(
            std::fs::read_to_string(work.join("py1")).unwrap(),
            "http://127.0.0.1:4321"
        );
        assert_eq!(std::fs::read_to_string(work.join("bash2")).unwrap(), "NONE");
        assert_eq!(std::fs::read_to_string(work.join("py2")).unwrap(), "NONE");
    }

    #[test]
    fn read_only_allows_untrusted_session_while_resume_rejects() {
        let root = tempfile::tempdir().unwrap();
        let work = root.path().join("work");
        let state = root.path().join("state");
        let cfg_path = root.path().join("config.toml");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(
            &cfg_path,
            "[model]\nname='local'\nbase_url='http://127.0.0.1:1/v1'\napi_key_env=''\n",
        )
        .unwrap();
        let opts = Options {
            workspace: Some(work.clone()),
            config: Some(cfg_path),
            state_dir: Some(state.clone()),
            ..Default::default()
        };
        let trust = crate::config::ProjectTrust::from_options(&opts).unwrap();
        trust.record(true).unwrap();
        let trusted_cfg = Config::load(opts.clone()).unwrap();
        assert!(trusted_cfg.project_trusted);
        let session = Session::create(&trusted_cfg).unwrap();
        let id = session.id().to_owned();
        drop(session);

        trust.record(false).unwrap();
        let untrusted_cfg = Config::load(opts).unwrap();
        assert!(!untrusted_cfg.project_trusted);
        assert!(Session::resume(&untrusted_cfg, &id).is_err());
        let ro = Session::read_only(&untrusted_cfg, &id).unwrap();
        assert_eq!(ro.id(), id);
    }

    #[test]
    fn reload_refreshes_catalog_and_keeps_previous_on_invalid_json() {
        let root = tempfile::tempdir().unwrap();
        let work = root.path().join("work");
        let state = root.path().join("state");
        let cfg_path = root.path().join("config.toml");
        let models_path = root.path().join("models.json");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(
            &cfg_path,
            "[model]\nname='local'\nbase_url='http://127.0.0.1:1/v1'\napi_key_env=''\n",
        )
        .unwrap();
        let config = Config::load(Options {
            workspace: Some(work),
            config: Some(cfg_path),
            state_dir: Some(state),
            ..Default::default()
        })
        .unwrap();
        let mut session = Session::create(&config).unwrap();
        assert!(session.catalog.resolve("reload-gw/m1").is_err());

        std::fs::write(
            &models_path,
            r#"{"providers": {"reload-gw": {"baseUrl": "https://reload.invalid/v1", "api": "openai-responses", "models": [{"id": "m1"}]}}}"#,
        )
        .unwrap();
        session.reload(&config).unwrap();
        assert!(session.catalog.resolve("reload-gw/m1").is_ok());

        std::fs::write(&models_path, "{invalid json").unwrap();
        session.reload(&config).unwrap();
        assert!(session.catalog.resolve("reload-gw/m1").is_ok());
    }

    #[test]
    fn distill_reloads_snapshot_and_skills_when_files_are_written() {
        struct AcceptAll;
        impl Approver for AcceptAll {
            fn confirm(&mut self, _path: &str, _diff: &str) -> Result<bool> {
                Ok(true)
            }
        }
        let root = tempfile::tempdir().unwrap();
        let work = root.path().join("work");
        let state = root.path().join("state");
        let cfg_path = root.path().join("config.toml");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(
            &cfg_path,
            "[model]\nname='local'\nbase_url='http://127.0.0.1:1/v1'\napi_key_env=''\n",
        )
        .unwrap();
        let opts = Options {
            workspace: Some(work.clone()),
            config: Some(cfg_path),
            state_dir: Some(state),
            ..Default::default()
        };
        crate::config::ProjectTrust::from_options(&opts)
            .unwrap()
            .record(true)
            .unwrap();
        let config = Config::load(opts).unwrap();
        let mut session = Session::create(&config).unwrap();
        let before_snap = session.history.snapshot_id().unwrap();
        let payload = json!({
            "files": [{
                "path": ".agents/skills/auto-reloaded/SKILL.md",
                "content": "---\nname: auto-reloaded\ndescription: freshly distilled skill\n---\n\nFollow this distilled workflow.\n"
            }]
        })
        .to_string();
        let mut model = script([vec![text(&payload)]]);
        let report = session
            .distill(
                &config,
                &mut model,
                "capture workflow",
                false,
                &mut AcceptAll,
            )
            .unwrap();
        assert!(
            report.contains("applied .agents/skills/auto-reloaded/SKILL.md"),
            "{report}"
        );
        assert_ne!(session.history.snapshot_id().unwrap(), before_snap);
        assert!(session.skills.read("auto-reloaded").is_ok());
    }

    #[test]
    fn output_limit_clears_continued_text_on_turn_end_block_and_late_steer() {
        struct ResponseScript {
            replies: VecDeque<ProviderResponse>,
        }
        impl Provider for ResponseScript {
            fn respond(&mut self, _request: Value) -> Result<ProviderResponse> {
                self.replies
                    .pop_front()
                    .ok_or_else(|| "unexpected model request".into())
            }
        }

        // Case 1: TurnEnd hook returns Verdict::Block after an output_limit continuation.
        let root1 = tempfile::tempdir().unwrap();
        let flag = root1.path().join("blocked_once");
        let hook = format!(
            "[[hooks]]\nevent = \"turn_end\"\ncommand = \"if [ ! -f '{}' ]; then touch '{}'; echo fix >&2; exit 2; fi\"\n",
            flag.display(),
            flag.display()
        );
        let mut s1 = hooked_session(root1.path(), &hook);
        let mut m1 = ResponseScript {
            replies: VecDeque::from([
                ProviderResponse {
                    output: vec![text("stale-part-1 ")],
                    output_limit: true,
                    ..Default::default()
                },
                ProviderResponse::from(vec![text("completed-before-block")]),
                ProviderResponse::from(vec![text("after-block-reply")]),
            ]),
        };
        assert_eq!(s1.turn(&mut m1, "go").unwrap(), "after-block-reply");

        // Case 2: Late steer arrives via close_or_drain after an output_limit continuation.
        let root2 = tempfile::tempdir().unwrap();
        let mut s2 = session(root2.path());
        s2.set_inbox(Some(Box::new(Steers {
            after_calls: VecDeque::new(),
            before_close: VecDeque::from([vec![steer(7, "follow up")]]),
        })));
        let mut m2 = ResponseScript {
            replies: VecDeque::from([
                ProviderResponse {
                    output: vec![text("stale-part-1 ")],
                    output_limit: true,
                    ..Default::default()
                },
                ProviderResponse::from(vec![text("completed-before-steer")]),
                ProviderResponse::from(vec![text("after-steer-reply")]),
            ]),
        };
        assert_eq!(s2.turn(&mut m2, "go").unwrap(), "after-steer-reply");
    }

    #[test]
    fn effort_default_drops_global_persistent_for_non_codex_model() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("work");
        let state = root.path().join("state");
        let cfg_path = root.path().join("config.toml");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(
            &cfg_path,
            "[model]\nname = \"openai-codex/gpt-6.2-sol\"\neffort = \"persistent\"\n",
        )
        .unwrap();
        let config = Config::load(Options {
            workspace: Some(workspace),
            config: Some(cfg_path),
            state_dir: Some(state),
            ..Default::default()
        })
        .unwrap();
        let mut session = Session::create(&config).unwrap();
        assert_eq!(session.fixed.model.effort.as_deref(), Some("persistent"));

        // On Codex, `/effort default` restores global `"persistent"`.
        session
            .run_control(&config, ControlOp::SetEffort("high".into()))
            .unwrap();
        assert_eq!(session.fixed.model.effort.as_deref(), Some("high"));
        session
            .run_control(&config, ControlOp::SetEffort("default".into()))
            .unwrap();
        assert_eq!(session.fixed.model.effort.as_deref(), Some("persistent"));

        // On non-Codex, `/effort default` clears global `"persistent"` to `None`.
        session
            .run_control(&config, ControlOp::SetModel("google/gemini-4-neon".into()))
            .unwrap();
        session
            .run_control(&config, ControlOp::SetEffort("high".into()))
            .unwrap();
        session
            .run_control(&config, ControlOp::SetEffort("default".into()))
            .unwrap();
        assert_eq!(session.fixed.model.effort, None);
    }
}
