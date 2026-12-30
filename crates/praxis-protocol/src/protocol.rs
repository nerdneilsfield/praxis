//! JSON-RPC 2.0 request, response, notification, and error types.

use crate::values::{
    ControlOp, ImageRef, InboxEntry, ReuseCompact, TurnOp, WebCitation, WebSearchEvent,
    WebSearchResult,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use crate::schedule::*;

/// Origin of a request from an external bridge or timeout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Origin {
    pub channel: String,
    pub user: String,
}

/// An image sent with a message: `png`, `jpeg`, `gif` or `webp` bytes in
/// base64. The daemon stores it once by content hash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ImageInput {
    /// `image/png`, `image/jpeg`, `image/gif` or `image/webp`.
    pub mime: String,
    pub data: String,
    /// The file name the image came from, shown next to it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// Application error codes carried in JSON-RPC `-32000` error `data.code`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RpcErrorCode {
    NotFound,
    Busy,
    AlreadyResolved,
    Denied,
    Limit,
    Invalid,
    Conflict,
    Failed,
}

/// Structured error `data` payload for `-32000` business errors.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct RpcErrorData {
    pub code: RpcErrorCode,
}

/// Identifying information sent by the client in `initialize`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ClientInfo {
    pub name: String,
    pub version: String,
}

/// Transient metadata describing the client surface attached to a connection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ClientSurfaceInfo {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// Parameters for `initialize`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct InitializeParams {
    /// Originating local interpreter or ACP session, independent of the RPC target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_session: Option<String>,
    pub client: ClientInfo,
    #[serde(default)]
    pub build: Option<String>,
    #[serde(default)]
    pub surface: Option<ClientSurfaceInfo>,
}

/// Result for `initialize`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct InitializeResult {
    pub protocol: u32,
    pub version: String,
    pub build: String,
    pub build_match: bool,
    pub pid: u32,
}

/// An active or subscribed session entry reported by `daemon/status`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ActiveSessionInfo {
    pub session_id: String,
    pub busy: bool,
    pub turn_id: Option<String>,
    pub subscribers: usize,
    pub parent: Option<String>,
    pub name: Option<String>,
}

/// Parameters for `daemon/status`. With an `origin` (a remote bridge) the
/// request needs `read`, and sessions, counts and usage cover only the
/// projects the origin is admitted to.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct DaemonStatusParams {
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Memory and CPU time of a set of processes.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ProcessStats {
    pub count: usize,
    pub resident_bytes: u64,
    pub virtual_bytes: u64,
    pub cpu_time_ms: u64,
}

/// The daemon process, and the descendants it owns: interpreters, background
/// processes, bridges and MCP servers.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct DaemonProcess {
    pub resident_bytes: u64,
    pub virtual_bytes: u64,
    pub cpu_time_ms: u64,
    /// CPU time over uptime, in percent of one core, averaged since start.
    pub cpu_percent: f64,
    pub children: ProcessStats,
}

/// What the daemon holds right now. For a remote origin the counts cover
/// only the projects it is admitted to.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct DaemonCounts {
    /// Distinct workspaces of the sessions loaded in the daemon.
    pub workspaces: usize,
    /// Projects trusted on this machine.
    pub trusted_projects: usize,
    pub sessions_loaded: usize,
    pub sessions_running: usize,
    pub sessions_auto: usize,
    /// Sessions waiting on a user decision or question.
    pub sessions_waiting: usize,
    pub schedules_pending: usize,
    pub subscribers: usize,
}

/// Model usage over one time window. `window` is `1h`, `2h`, `5h`, `24h`,
/// `7d`, `31d` or `all`. Events written before `at` existed count only in
/// `all`. `cost_usd` is null when any counted request has no price.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct UsageWindow {
    pub window: String,
    pub requests: u64,
    pub input_tokens: u64,
    pub cached_input_tokens: u64,
    pub cache_creation_tokens: u64,
    pub output_tokens: u64,
    pub cost_usd: Option<f64>,
}

/// Execution state of a supervised bridge process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BridgeState {
    Running,
    Exited,
    Failed,
}

/// Runtime status of a configured bridge reported by `daemon/status`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct BridgeStatusInfo {
    pub name: String,
    pub command: String,
    pub state: BridgeState,
    pub pid: Option<u32>,
    pub started_at: Option<i64>,
    pub exited_at: Option<i64>,
    pub detail: Option<String>,
    pub log_path: String,
    pub log_bytes: u64,
}

/// Event counts per log level since daemon start.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct LogLevelCounts {
    pub error: u64,
    pub warn: u64,
    pub info: u64,
    pub debug: u64,
    pub trace: u64,
}

/// Log configuration, disk footprint, and event counts reported by `daemon/status`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct DaemonLogStats {
    pub file: String,
    pub file_level: String,
    pub stderr_level: String,
    pub stdout_level: String,
    pub rotation: String,
    pub max_files: usize,
    pub files: usize,
    pub total_bytes: u64,
    pub latest_file: Option<String>,
    pub latest_bytes: u64,
    pub daemon_stderr_bytes: u64,
    pub counts: LogLevelCounts,
}

/// Parameters for `daemon/logs`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct DaemonLogsParams {
    #[serde(default)]
    pub lines: Option<usize>,
    #[serde(default)]
    pub level: Option<String>,
    #[serde(default)]
    pub bridge: Option<String>,
    #[serde(default)]
    pub stderr: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub grep: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Result for `daemon/logs`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DaemonLogsResult {
    pub path: String,
    pub exists: bool,
    pub lines: Vec<String>,
}

/// Host system statistics reported by `daemon/status`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct DaemonSystemStats {
    pub hostname: Option<String>,
    pub os_name: Option<String>,
    pub os_version: Option<String>,
    pub kernel_version: Option<String>,
    pub arch: String,
    pub cpu_brand: Option<String>,
    pub physical_cores: Option<usize>,
    pub logical_cores: usize,
    pub load_avg_1m: f64,
    pub load_avg_5m: f64,
    pub load_avg_15m: f64,
    pub memory_total_bytes: u64,
    pub memory_used_bytes: u64,
    pub memory_available_bytes: u64,
    pub swap_total_bytes: u64,
    pub swap_used_bytes: u64,
    pub host_uptime_secs: u64,
    pub disk_state_total_bytes: Option<u64>,
    pub disk_state_available_bytes: Option<u64>,
}

/// Daemon runtime resource statistics reported by `daemon/status`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct DaemonRuntimeStats {
    pub state_dir: String,
    pub db_bytes: u64,
    pub open_fds: Option<usize>,
    pub terminals_active: usize,
    pub terminals_total: usize,
    pub ports_active: usize,
    pub acp_sessions_active: usize,
    pub watchers_active: usize,
    pub worktrees_count: usize,
    pub max_running_agents: Option<u32>,
    pub max_wake_depth: Option<u32>,
    pub max_unattended_wakes: Option<u32>,
}

/// Result for `daemon/status`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DaemonStatusResult {
    pub pid: u32,
    pub version: String,
    pub build: String,
    pub build_match: bool,
    /// Unix milliseconds.
    pub started_at: i64,
    pub uptime_ms: u64,
    /// Wall time summed over every turn since the daemon started.
    pub busy_ms: u64,
    /// Unix milliseconds of the latest turn start or end; null before any.
    pub last_activity_at: Option<i64>,
    pub process: DaemonProcess,
    pub counts: DaemonCounts,
    pub usage: Vec<UsageWindow>,
    pub sessions: Vec<ActiveSessionInfo>,
    #[serde(default)]
    pub bridges: Vec<BridgeStatusInfo>,
    #[serde(default)]
    pub logs: DaemonLogStats,
    #[serde(default)]
    pub system: DaemonSystemStats,
    #[serde(default)]
    pub runtime: DaemonRuntimeStats,
}

/// Empty result object for `daemon/stop`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct DaemonStopResult {}

/// Parameters for `sessions/list`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct SessionsListParams {
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub all: Option<bool>,
    #[serde(default)]
    pub config: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
    /// Include archived sessions in the returned list (defaults to false).
    #[serde(default)]
    pub include_archived: Option<bool>,
}

/// Execution state of a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SessionRunState {
    Running,
    Idle,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MarkReadParams {
    pub session_id: String,
    pub through_seq: i64,
    pub origin: Option<Origin>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct UnreadStatus {
    pub first_unread_seq: Option<i64>,
    pub unread_count: usize,
}

/// Active goal block reason reported for a session.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GoalBlockInfo {
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BotScope {
    Global,
    Workspace,
}

/// Summary row for a session in `sessions/list`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionSummary {
    /// Explicitly named, including names that also occur in the nickname pool.
    #[serde(default)]
    pub manual_name: bool,
    /// Short activity preview for running descendants. No response or reasoning text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_scope: Option<BotScope>,
    /// Present for both scopes, including bots with no custom instructions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_instructions: Option<String>,
    #[serde(default)]
    pub can_redo: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interrupted_seq: Option<i64>,
    /// This session alone, excluding descendants. Unknown if any request is unpriced.
    pub own_cost_usd: Option<f64>,
    pub first_unread_seq: Option<i64>,
    pub unread_count: usize,
    pub session_id: String,
    pub workspace: String,
    /// The project this session belongs to. A git worktree shares the main checkout.
    pub project: String,
    pub last_seq: i64,
    /// Unix seconds of the last nonempty reply, or latest user message before any reply.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_activity_at: Option<i64>,
    pub state: SessionRunState,
    pub turn_id: Option<String>,
    pub pending: usize,
    pub parent: Option<String>,
    pub name: Option<String>,
    pub group: Option<String>,
    pub title: String,
    pub failed: bool,
    pub children: usize,
    pub waiting: bool,
    /// Depth of the latest turn. A session that has not started one is 0.
    pub depth: u32,
    /// Wakes other sessions have started since the user's last message.
    pub unattended: u32,
    /// The unattended cap was hit and has not been cleared.
    pub limited: bool,
    /// Active goal block reason if the session's goal is currently blocked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked: Option<GoalBlockInfo>,
    /// Session execution backend (`acp` for external ACP agent sessions; omitted for native).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<String>,
    /// Configured ACP profile name when `backend == "acp"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend_profile: Option<String>,
    /// The external agent accepts concurrent session/prompt for steering.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub acp_steer: bool,
    /// Unix epoch seconds when this session was archived, if archived.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<i64>,
}

/// Result for `sessions/list`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionsListResult {
    pub sessions: Vec<SessionSummary>,
}

/// Parameters for `session/subscribe`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionSubscribeParams {
    /// Skip historical events and begin with a snapshot followed by live changes.
    #[serde(default)]
    pub snapshot_only: bool,
    pub session_id: String,
    pub after: i64,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Latest structured progress item reported by an active execution.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProgressItem {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_id: Option<String>,
    pub updated_at: i64,
}

/// Active model retry/failover details carried in `TurnProgress` for reconnect recovery.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RetryProgress {
    pub attempt: u64,
    pub max_attempts: u64,
    pub delay_ms: u64,
    /// Server-side Unix epoch milliseconds when the next retry attempt is scheduled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failover: Option<String>,
}

/// In-flight output as of the subscription boundary, including the uncommitted suffix.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct TurnProgress {
    pub task: Option<String>,
    pub turn_id: String,
    pub started_at: i64,
    /// Unix milliseconds at the last phase transition, independent of turn start.
    pub phase_started_at: i64,
    pub phase: String,
    pub text: String,
    pub reasoning: String,
    pub calls: u64,
    pub tool: Option<String>,
    pub command: Option<String>,
    pub execution_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<ProgressItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry: Option<RetryProgress>,
}

/// Notification payload sent under `session/notification`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SessionNotification {
    Event {
        seq: i64,
        cursor: i64,
        /// When the event was written, as RFC 3339 local time; empty when
        /// not recorded.
        #[serde(default)]
        at: String,
        turn_id: String,
        kind: String,
        payload: Value,
    },
    Delta {
        turn_id: Option<String>,
        delta: String,
    },
    /// A piece of the model's reasoning text, apart from the answer. Live
    /// only: it is not replayed.
    ReasoningDelta {
        turn_id: Option<String>,
        delta: String,
    },
    /// The model began a function call; the reply's reasoning is complete.
    /// Live only: it is not replayed.
    ToolCallStarted { turn_id: Option<String> },
    State {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        progress: Option<Box<TurnProgress>>,
        caught_up: bool,
        busy: bool,
        turn_id: Option<String>,
        model: Option<String>,
        effort: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        committed_text: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        committed_reasoning: Option<usize>,
    },
}

/// Parameters for `events/watch`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct EventsWatchParams {
    #[serde(default)]
    pub after: Option<i64>,
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Notification payload sent under `events/notification`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum WatchNotification {
    Event {
        session_id: String,
        workspace: String,
        project: String,
        seq: i64,
        cursor: i64,
        /// When the event was written, as RFC 3339 local time; empty when
        /// not recorded.
        #[serde(default)]
        at: String,
        turn_id: String,
        kind: String,
        payload: Value,
    },
    State {
        caught_up: bool,
    },
}

/// Parameters for `turn/start`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TurnStartParams {
    pub workspace: String,
    pub turn: TurnOp,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub config: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
    #[serde(default)]
    pub client_msg_id: Option<String>,
    /// Images of a `message` turn.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ImageInput>,
}

/// Result for `turn/start`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TurnStartResult {
    pub session_id: String,
    pub turn_id: String,
    pub created: bool,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// The nickname, or the name set later. Absent when the session has none.
    #[serde(default)]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duplicate: Option<bool>,
}

/// Parameters for `turn/cancel`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TurnCancelParams {
    pub session_id: String,
    #[serde(default)]
    pub turn_id: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Result for `turn/cancel`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TurnCancelResult {
    pub turn_id: String,
}

/// Parameters for `inbox/queue`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct InboxQueueParams {
    pub session_id: String,
    pub text: String,
    #[serde(default)]
    pub replaces: Option<i64>,
    #[serde(default)]
    pub preserve_paused: bool,
    #[serde(default)]
    pub replace_images: bool,
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub config: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
    #[serde(default)]
    pub client_msg_id: Option<String>,
    /// Images of the message.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ImageInput>,
}

/// Result for `inbox/queue`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct InboxQueueResult {
    pub seq: i64,
    pub turn_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replaces: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duplicate: Option<bool>,
}

/// Parameters for `inbox/steer`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct InboxSteerParams {
    pub session_id: String,
    pub text: String,
    #[serde(default)]
    pub turn_id: Option<String>,
    #[serde(default)]
    pub replaces: Option<i64>,
    #[serde(default)]
    pub replace_images: bool,
    #[serde(default)]
    pub origin: Option<Origin>,
    #[serde(default)]
    pub client_msg_id: Option<String>,
    /// Images of the message.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ImageInput>,
}

/// Result for `inbox/steer`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct InboxSteerResult {
    pub seq: i64,
    pub turn_id: String,
    pub retained: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replaces: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duplicate: Option<bool>,
}

/// Parameters for `inbox/redirect`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct InboxRedirectParams {
    pub session_id: String,
    pub text: String,
    #[serde(default)]
    pub turn_id: Option<String>,
    #[serde(default)]
    pub replaces: Option<i64>,
    #[serde(default)]
    pub replace_images: bool,
    #[serde(default)]
    pub origin: Option<Origin>,
    #[serde(default)]
    pub client_msg_id: Option<String>,
    /// Images of the message.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ImageInput>,
}

/// Result for `inbox/redirect`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct InboxRedirectResult {
    pub seq: i64,
    pub turn_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replaces: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duplicate: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InboxMoveParams {
    pub session_id: String,
    pub workspace: Option<String>,
    pub origin: Option<Origin>,
    pub seq: i64,
    pub before: Option<i64>,
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "lowercase")]
pub enum SenderAction {
    List,
    Edit { seq: i64, text: String },
    Move { seq: i64, before: Option<i64> },
    Remove { seq: i64 },
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SenderInboxParams {
    pub session_id: String,
    pub target: String,
    pub operation: SenderAction,
}

/// Parameters for `inbox/dismiss` and `inbox/delivery`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct InboxDismissParams {
    pub session_id: String,
    pub seq: i64,
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Result for `inbox/dismiss`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct InboxDismissResult {
    pub seq: i64,
}

/// Parameters for `control/apply`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ControlApplyParams {
    pub session_id: String,
    pub control: ControlOp,
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub config: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Result for `control/apply`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ControlApplyResult {
    pub report: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DecisionGetParams {
    pub session_id: String,
    pub decision_id: String,
    #[serde(default)]
    pub origin: Option<Origin>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DecisionGetResult {
    /// The committed decision_resolved payload, or null if unconfirmed.
    pub resolution: Option<Value>,
}

/// Parameters for `decision/answer`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DecisionAnswerParams {
    pub session_id: String,
    pub decision_id: String,
    pub accepted: bool,
    /// Remember an accepted escalation for this command and interpreter in this session.
    #[serde(default)]
    pub remember: bool,
    /// The answers to a `question` decision, one per question in order.
    #[serde(default)]
    pub answers: Option<Vec<QuestionAnswer>>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// The answer to one question of `praxis.ask_user` / `praxis.ui.select` / `praxis.ui.form`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct QuestionAnswer {
    #[serde(default)]
    pub choices: Vec<String>,
    #[serde(default)]
    pub text: Option<String>,
    /// Keyed field values when answering a `type: "form"` question.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub values: Option<serde_json::Map<String, Value>>,
}

/// Result for `decision/answer`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DecisionAnswerResult {
    pub resolved: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BotCreateParams {
    #[serde(default)]
    pub origin: Option<Origin>,
    pub client_msg_id: Option<String>,
    /// A registered workspace. Omit for the shared global Bot directory.
    #[serde(default)]
    pub workspace: Option<String>,
    pub name: String,
    #[serde(default)]
    pub instructions: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BotUpdateParams {
    #[serde(default)]
    pub origin: Option<Origin>,
    pub session_id: String,
    pub name: String,
    pub instructions: String,
}

/// Parameters for `session/create`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionCreateParams {
    pub workspace: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub config: Option<String>,
    /// Optional session backend (`"native"` or `"acp"`). Defaults to `"native"`.
    #[serde(default)]
    pub backend: Option<String>,
    /// Named ACP agent profile from `[agents.profiles.<name>]`. Setting `profile` selects `backend="acp"`.
    #[serde(default)]
    pub profile: Option<String>,
    /// Create an isolated git worktree under `state/worktrees/<id>` on `branch` (or `praxis/<name>`).
    #[serde(default)]
    pub worktree: Option<bool>,
    /// Optional branch name when `worktree == true`.
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Result for `session/create`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionCreateResult {
    pub session_id: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// The nickname assigned at creation. Absent when every candidate was taken.
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend_profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
}

/// Parameters for session-scoped queries and actions.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionIdParams {
    pub session_id: String,
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub config: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Parameters for `session/fork`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionForkParams {
    #[serde(default)]
    pub expected_seq: Option<i64>,
    pub turn_id: Option<String>,
    pub boundary: Option<ForkBoundary>,
    pub session_id: String,
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub config: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
    /// Send this as the first message of the fork.
    #[serde(default)]
    pub prompt: Option<String>,
    /// Name the fork.
    #[serde(default)]
    pub name: Option<String>,
    /// The model of `session_id` forks itself: the fork stays controllable by
    /// it and a prompt is delivered as an agent message.
    #[serde(default)]
    pub by_model: bool,
    /// Optional completed `/btw` turns to promote into the forked session's history.
    #[serde(default)]
    pub btw_turns: Vec<BtwTurn>,
}

/// Parameters for `session/enqueue`: queue a refine or distill turn behind
/// the active turn of a session.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SessionEnqueueParams {
    pub session_id: String,
    pub op: TurnOp,
}

/// One prior Q&A pair of an ephemeral `/btw` side conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BtwTurn {
    pub question: String,
    pub answer: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RewriteContext {
    #[default]
    Draft,
    Session,
    Workspace,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionRewriteResult {
    pub text: String,
    /// Context supplied to the rewriter and lookups made during this request.
    pub sources: Vec<String>,
}

/// Rewrite a draft with a separate model. Reads are limited to the selected scope.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionRewriteParams {
    #[serde(default)]
    pub context: RewriteContext,
    pub session_id: String,
    pub model: String,
    pub instructions: String,
    pub text: String,
    pub request_id: String,
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub config: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Parameters for `session/btw`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionBtwParams {
    pub session_id: String,
    pub question: String,
    #[serde(default)]
    pub history: Vec<BtwTurn>,
    #[serde(default)]
    pub request_id: Option<String>,
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub config: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Parameters for `session/btwCancel`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionBtwCancelParams {
    pub session_id: String,
    #[serde(default)]
    pub request_id: Option<String>,
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub config: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Result for `session/btw`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionBtwResult {
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SessionBtwNotification {
    Delta {
        #[serde(default)]
        request_id: Option<String>,
        text: String,
    },
    Reset {
        #[serde(default)]
        request_id: Option<String>,
    },
    Done {
        #[serde(default)]
        request_id: Option<String>,
        text: String,
    },
    Cancelled {
        #[serde(default)]
        request_id: Option<String>,
    },
    Error {
        #[serde(default)]
        request_id: Option<String>,
        message: String,
    },
}

/// Result for `session/revert`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionRevertResult {
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ForkBoundary {
    Before,
    After,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ForkDraft {
    pub content: String,
    #[serde(default)]
    pub images: Vec<ImageRef>,
}

/// Result for `session/fork`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionForkResult {
    pub turn_id: Option<String>,
    pub boundary: Option<ForkBoundary>,
    pub through_seq: i64,
    pub draft: Option<ForkDraft>,
    pub session_id: String,
    #[serde(default)]
    pub workspace: String,
    #[serde(default)]
    pub project: String,
}

/// Result for `session/reply`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionReplyResult {
    pub session_id: String,
    pub text: String,
}

/// Result for `session/pending`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionPendingResult {
    pub session_id: String,
    pub paused: bool,
    pub pending: Vec<InboxEntry>,
}

/// Parameters for `session/history`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionHistoryParams {
    pub session_id: String,
    pub after: i64,
    #[serde(default)]
    pub limit: Option<i64>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// One committed event returned by `session/history`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionEvent {
    pub seq: i64,
    pub cursor: i64,
    /// When the event was written, as RFC 3339 local time; empty when not
    /// recorded.
    #[serde(default)]
    pub at: String,
    pub turn_id: String,
    pub kind: String,
    pub payload: Value,
}

/// Result for `session/history`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionHistoryResult {
    pub events: Vec<SessionEvent>,
}

/// All constraints, when present, apply before pagination.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub struct SearchScope {
    /// Match this exact workspace, including within a larger project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// Omit Bot conversations when false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_bots: Option<bool>,
    /// Restrict to this set of session IDs before ranking and pagination. An empty set matches nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_ids: Option<Vec<String>>,
    pub session_id: Option<String>,
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SearchSort {
    #[default]
    Recent,
    Relevance,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub struct SessionSearchParams {
    #[serde(default)]
    pub query: String,
    #[serde(default)]
    pub scope: SearchScope,
    /// title, question, answer, report, tool, output or error.
    pub kinds: Option<Vec<String>>,
    /// Exclusive global event cursor, not a session sequence.
    pub before: Option<i64>,
    pub limit: Option<i64>,
    pub origin: Option<Origin>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sort: Option<SearchSort>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SearchHit {
    pub project: String,
    pub session_id: String,
    pub name: Option<String>,
    pub turn_id: String,
    pub seq: i64,
    pub cursor: i64,
    pub at: String,
    pub kind: String,
    pub snippet: String,
    /// Sorted, non-overlapping UTF-8 byte ranges relative to `snippet`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub match_ranges: Vec<(usize, usize)>,
    /// Relevance score (higher is better) when `sort=relevance` and positive terms exist.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct SessionSearchResult {
    pub items: Vec<SearchHit>,
    pub next_before: Option<i64>,
}

/// Parameters for `session/historyPage`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionHistoryPageParams {
    /// Include turn and tool starts and file changes for timeline navigation.
    #[serde(default)]
    pub timeline: bool,
    pub session_id: String,
    /// Exclusive sequence bound. Omit to start at the latest event.
    pub before: Option<i64>,
    pub limit: i64,
    /// Return only completed answers for the reply picker.
    #[serde(default)]
    pub outline: bool,
    /// Restrict the page to this turn's model output and terminal events.
    pub turn_id: Option<String>,
    pub origin: Option<Origin>,
}

/// Result for `session/historyPage`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionHistoryPageResult {
    /// Oldest first. Use the first sequence as the next page's before bound.
    pub events: Vec<SessionEvent>,
    pub has_more: bool,
}

/// Parameters for `session/historyAround`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionHistoryAroundParams {
    pub session_id: String,
    pub seq: i64,
    #[serde(default)]
    pub before: Option<i64>,
    #[serde(default)]
    pub after: Option<i64>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// A direct reference in the same session. Follow `seq` with `session/historyAround`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct HistoryLink {
    pub relation: String,
    pub seq: i64,
    pub kind: String,
}

/// Result for `session/historyAround`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionHistoryAroundResult {
    pub session_id: String,
    pub center_seq: i64,
    pub links: Vec<HistoryLink>,
    pub events: Vec<SessionEvent>,
    pub before_truncated: bool,
    pub after_truncated: bool,
}

/// Parameters for `session/blob`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionBlobParams {
    pub session_id: String,
    /// The `sha256` of an image an event of the session refers to; a queued
    /// message's images work before delivery too.
    pub sha256: String,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Result for `session/blob`: the image as it was stored.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionBlobResult {
    pub mime: String,
    pub data: String,
}

/// Parameters for `session/uploadWrite`: stream a chunk of an uploaded file into the
/// daemon host's temporary upload directory for a session.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionUploadWriteParams {
    pub session_id: String,
    /// Stable upload identifier (`[A-Za-z0-9_-]{1,64}`) grouping chunks into one temp folder.
    pub upload_id: String,
    /// Original file name (sanitized to a safe single filename component on the daemon).
    pub name: String,
    /// Byte offset for this chunk (`0` creates/truncates; `> 0` appends at exact offset).
    #[serde(default)]
    pub offset: u64,
    /// Base64-encoded chunk bytes (up to 1 MiB decoded per call).
    pub data: String,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Result for `session/uploadWrite`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionUploadWriteResult {
    pub path: String,
    pub name: String,
    pub size: u64,
}

/// Parameters for `session/uploadStatus`: query an in-progress upload file's current size.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionUploadStatusParams {
    pub session_id: String,
    pub upload_id: String,
    pub name: String,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Result for `session/uploadStatus`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionUploadStatusResult {
    pub exists: bool,
    pub path: String,
    pub name: String,
    pub size: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct DefaultsParams {
    pub origin: Option<Origin>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WorkbenchDefaults {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub fallback: Vec<String>,
    pub image: Option<String>,
    pub fast: std::collections::BTreeMap<String, bool>,
    pub timeouts: std::collections::BTreeMap<String, u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DefaultChange {
    Model(Option<String>),
    Effort(Option<String>),
    Fallback(Vec<String>),
    Image(Option<String>),
    Fast {
        model: String,
        enabled: Option<bool>,
    },
    Timeouts(std::collections::BTreeMap<String, u64>),
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SetDefaultParams {
    pub origin: Option<Origin>,
    pub change: DefaultChange,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct FingerprintParams {
    pub action: FingerprintAction,
    pub origin: Option<Origin>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FingerprintAction {
    Update,
    AcpModels {
        profile: String,
    },
    Detect {
        model: String,
        quick: bool,
    },
    Acp {
        profile: String,
        model: Option<String>,
        quick: bool,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct FingerprintMatch {
    pub model: String,
    pub name: String,
    pub family: String,
    pub score: f64,
    pub probability: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FingerprintEvent {
    AcpModels {
        current: Option<String>,
        models: std::collections::BTreeMap<String, String>,
    },
    Library {
        built_at: String,
    },
    Sample {
        model: Option<String>,
        expected: u64,
        received: usize,
        elapsed_ms: u64,
        tokens: Option<u64>,
        truncated: bool,
    },
    Result {
        used: usize,
        decision: String,
        matches: Vec<FingerprintMatch>,
    },
    Error {
        message: String,
    },
}

/// Parameters for `models/list`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ModelsListParams {
    #[serde(default)]
    pub refresh: Option<bool>,
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub config: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Project trust state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TrustStatusKind {
    Trusted,
    Untrusted,
    Unset,
    Changed,
}

/// Parameters for `workspace/list`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceListParams {
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Result for `workspace/list`: the trusted projects that still exist.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceListResult {
    pub workspaces: Vec<String>,
}

/// Owner-only default for projects without an explicit decision on this host.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceTrustDefaultParams {
    #[serde(default)]
    pub set: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceTrustDefaultResult {
    pub trust_all: bool,
}

/// Parameters for `workspace/trust`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceTrustParams {
    pub workspace: String,
    #[serde(default)]
    pub set: Option<bool>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Result for `workspace/trust`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceTrustResult {
    pub trust: TrustStatusKind,
    /// The project root the decision is recorded for.
    pub root: String,
}

/// Parameters for `workspace/create`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceCreateParams {
    pub path: String,
    #[serde(default)]
    pub git_init: Option<bool>,
    #[serde(default)]
    pub trust: Option<bool>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Result for `workspace/create`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceCreateResult {
    pub workspace: String,
    pub created: bool,
    pub git_initialized: bool,
    pub trusted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TurnRange {
    pub from_turn: String,
    pub to_turn: Option<String>,
    pub path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionDiffParams {
    #[serde(flatten)]
    pub scope: SessionIdParams,
    #[serde(flatten)]
    pub range: TurnRange,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionReviewParams {
    pub session_id: String,
    pub turn_id: String,
    pub version: i64,
    pub note: String,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Parameters for `workspace/diff`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceDiffParams {
    #[serde(default)]
    pub scope: DiffScope,
    pub revision: Option<String>,
    pub path: Option<String>,
    pub workspace: String,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Current HEAD and workspace line counts for `workspace/git`.
#[derive(Debug, Default, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceGitResult {
    pub branch: Option<String>,
    pub commit: Option<String>,
    pub subject: Option<String>,
    pub added: u64,
    pub removed: u64,
}

/// Parameters for `workspace/gitStatus`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceGitStatusParams {
    pub workspace: String,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// One changed file entry reported by `workspace/gitStatus`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct GitStatusEntry {
    pub path: String,
    pub status: String,
}

/// One recent commit summary reported by `workspace/gitStatus`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct GitLogCommit {
    pub hash: String,
    pub subject: String,
    pub author: String,
    pub relative_time: String,
}

/// Detailed repository status returned by `workspace/gitStatus`.
#[derive(Debug, Default, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceGitStatusResult {
    pub is_repo: bool,
    pub branch: Option<String>,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub head: Option<String>,
    pub subject: Option<String>,
    pub staged: Vec<GitStatusEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub staged_outside_workspace: Vec<String>,
    pub unstaged: Vec<GitStatusEntry>,
    pub untracked: Vec<String>,
    pub branches: Vec<String>,
    pub commits: Vec<GitLogCommit>,
    #[serde(default)]
    pub stashes: Vec<String>,
}

/// Mutating Git operation requested through `workspace/gitAction`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum GitAction {
    Stage {
        #[serde(default)]
        paths: Vec<String>,
        #[serde(default)]
        all: bool,
    },
    Unstage {
        #[serde(default)]
        paths: Vec<String>,
        #[serde(default)]
        all: bool,
    },
    Commit {
        message: String,
        #[serde(default)]
        amend: bool,
    },
    Pull {
        #[serde(default)]
        rebase: bool,
    },
    Push {
        #[serde(default)]
        set_upstream: bool,
    },
    Checkout {
        branch: String,
        #[serde(default)]
        create: bool,
    },
    Discard {
        path: String,
    },
    Stash {
        #[serde(default)]
        pop: bool,
        #[serde(default)]
        message: Option<String>,
    },
}

/// Parameters for `workspace/gitAction`.
///
/// Unknown fields are rejected by the flattened `GitAction` enum (`deny_unknown_fields`).
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceGitActionParams {
    pub workspace: String,
    #[serde(flatten)]
    pub action: GitAction,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Result for `workspace/gitAction`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceGitActionResult {
    pub ok: bool,
    pub stdout: String,
    pub stderr: String,
    pub summary: String,
}

/// Parameters for `workspace/prStatus`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkspacePrStatusParams {
    pub workspace: String,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// One CI check item returned inside `PrDetails`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PrCheckInfo {
    pub name: String,
    pub state: String,
    pub conclusion: Option<String>,
    pub url: Option<String>,
    pub workflow: Option<String>,
}

/// One PR review or issue comment returned inside `PrDetails`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PrReviewComment {
    pub author: String,
    pub body: String,
    pub state: Option<String>,
    pub created_at: Option<String>,
}

/// Pull request status and CI details returned by `workspace/prStatus`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PrDetails {
    pub number: u64,
    pub title: String,
    pub url: String,
    pub state: String,
    pub is_draft: bool,
    pub mergeable: Option<String>,
    pub review_decision: Option<String>,
    pub head_branch: String,
    pub base_branch: String,
    pub checks: Vec<PrCheckInfo>,
    pub review_comments: Vec<PrReviewComment>,
}

/// Result for `workspace/prStatus`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WorkspacePrStatusResult {
    pub gh_available: bool,
    pub pr: Option<PrDetails>,
    pub error: Option<String>,
}

/// Action kind requested through `workspace/prAction`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WorkspacePrActionKind {
    Create,
    FailedLogs,
    Merge,
}

/// Parameters for `workspace/prAction`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkspacePrActionParams {
    pub workspace: String,
    #[serde(default)]
    pub session_id: Option<String>,
    pub action: WorkspacePrActionKind,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub base: Option<String>,
    #[serde(default)]
    pub draft: Option<bool>,
    #[serde(default)]
    pub merge_method: Option<String>,
    #[serde(default)]
    pub delete_branch: Option<bool>,
    #[serde(default)]
    pub remove_worktree: Option<bool>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Result for `workspace/prAction`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WorkspacePrActionResult {
    pub ok: bool,
    pub message: String,
    pub url: Option<String>,
    pub logs: Option<String>,
    pub worktree_removed: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DiffScope {
    #[default]
    Head,
    Staged,
    Unstaged,
    Untracked,
    Commit,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DiffFile {
    pub path: String,
    pub kind: String,
    pub added: u64,
    pub removed: u64,
    pub binary: bool,
}

/// Status of `workspace/diff`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceDiffStatus {
    Changes,
    Clean,
    EmptyRepository,
    NotRepository,
}

/// Result for `workspace/diff`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceDiffResult {
    pub branch: String,
    pub base: String,
    pub target: String,
    pub files: Vec<DiffFile>,
    pub remaining_bytes: usize,
    pub diff: String,
    pub status: WorkspaceDiffStatus,
}

/// Parameters for `workspace/complete`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceCompleteParams {
    pub workspace: String,
    pub prefix: String,
    #[serde(default)]
    pub recursive: Option<bool>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Result for `workspace/complete`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceCompleteResult {
    pub entries: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DocumentPreviewParams {
    pub workspace: String,
    pub path: String,
    pub origin: Option<Origin>,
    pub page: usize,
    pub sheet: Option<String>,
    pub column: Option<u32>,
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DocumentPreviewResult {
    pub pages: usize,
    pub png: Option<String>,
    pub content: Option<Value>,
}

/// Maximum raw file bytes transferred by `workspace/fileRead`.
/// Base64 expands 6 MiB to 8 MiB, staying inside jsonrpsee's 10 MiB default frame cap.
pub const MAX_FILE_RPC_BYTES: usize = 6 * 1024 * 1024;

/// Parameters for `workspace/fileRead`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceFileReadParams {
    pub workspace: String,
    pub path: String,
    #[serde(default)]
    pub origin: Option<Origin>,
    #[serde(default)]
    pub if_revision: Option<String>,
}

/// Result for `workspace/fileRead`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceFileReadResult {
    pub path: String,
    pub revision: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes_base64: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unchanged: bool,
}

/// Maximum raw chunk size returned by `workspace/fileReadChunk` (512 KiB).
pub const MAX_FILE_READ_CHUNK_BYTES: usize = 512 * 1024;

/// Parameters for `workspace/fileReadChunk`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceFileReadChunkParams {
    pub workspace: String,
    pub path: String,
    #[serde(default)]
    pub offset: u64,
    #[serde(default)]
    pub limit: Option<u64>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Result for `workspace/fileReadChunk`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceFileReadChunkResult {
    pub path: String,
    pub data: String,
    pub size: u64,
    pub next_offset: u64,
    pub eof: bool,
}

/// Parameters for `workspace/fileWrite`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceFileWriteParams {
    pub workspace: String,
    pub path: String,
    /// Expected SHA-256 revision of the existing file, or `null` to create a new file.
    pub expected_revision: Option<String>,
    pub bytes_base64: String,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Result for `workspace/fileWrite`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceFileWriteResult {
    pub path: String,
    pub revision: String,
}

/// Client environment overrides forwarded for `config/show`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ConfigEnvParams {
    #[serde(default)]
    pub config: Option<String>,
    #[serde(default)]
    pub state_dir: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub log: Option<String>,
    #[serde(default)]
    pub rust_log: Option<String>,
    #[serde(default)]
    pub log_file: Option<String>,
    #[serde(default)]
    pub log_file_level: Option<String>,
    #[serde(default)]
    pub log_stderr: Option<String>,
    #[serde(default)]
    pub log_stdout: Option<String>,
}

/// Parameters for `config/show`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ConfigShowParams {
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub config: Option<String>,
    #[serde(default)]
    pub sources: Option<bool>,
    #[serde(default)]
    pub state_dir_cli: Option<bool>,
    #[serde(default)]
    pub env: Option<ConfigEnvParams>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct McpToolsParams {
    pub workspace: String,
    pub server: String,
    #[serde(default)]
    pub origin: Option<Origin>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct McpTool {
    pub name: String,
    pub description: Option<String>,
    pub input_schema: serde_json::Value,
}

/// Parameters for `skills/list` and `mcp/list`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceConfigParams {
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub config: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Parameters for `doctor/run`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct DoctorRunParams {
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub config: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Parameters for `auth/status`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct AuthStatusParams {
    #[serde(default)]
    pub config: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// One saved account under a provider in `auth/status`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AuthAccountStatus {
    pub name: Option<String>,
    pub active: bool,
    pub account_id: Option<String>,
}

/// One provider entry returned by `auth/status`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AuthProviderStatus {
    pub id: String,
    pub label: String,
    pub logged_in: bool,
    pub account_id: Option<String>,
    #[serde(default)]
    pub accounts: Vec<AuthAccountStatus>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, JsonSchema)]
pub struct QuotaWindow {
    /// Window label such as `"5h"`, `"7d"`, `"requests"`, `"tokens"`, or `"unified"`.
    pub label: String,
    /// Percentage of the window consumed, clamped to `0.0..=100.0`.
    pub used_percent: Option<f32>,
    pub remaining: Option<u64>,
    pub limit: Option<u64>,
    /// Window reset timestamp in Unix epoch milliseconds.
    pub resets_at: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, JsonSchema)]
pub struct QuotaSnapshot {
    pub provider: String,
    pub account: Option<String>,
    pub windows: Vec<QuotaWindow>,
    /// Last update timestamp in Unix epoch milliseconds.
    pub updated_at: i64,
    /// Active cooldown expiry in Unix epoch milliseconds.
    pub cooled_until: Option<i64>,
    pub reason: Option<String>,
}

/// Result for `auth/status`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AuthStatusResult {
    pub providers: Vec<AuthProviderStatus>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quotas: Vec<QuotaSnapshot>,
}

/// Parameters for `auth/use`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AuthUseParams {
    pub provider: String,
    #[serde(default)]
    pub account: Option<String>,
    #[serde(default)]
    pub config: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Parameters for `auth/logout`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AuthLogoutParams {
    pub provider: String,
    #[serde(default)]
    pub account: Option<String>,
    #[serde(default)]
    pub config: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Parameters for `session/resolve`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionResolveParams {
    pub reference: String,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Result for `session/resolve`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionResolveResult {
    pub session_id: String,
}

/// Parameters for `session/name`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionNameParams {
    pub session_id: String,
    pub name: String,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Result for `session/name`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionNameResult {
    pub name: String,
}

/// Parameters for `session/archive`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionArchiveParams {
    pub session_id: String,
    /// True to archive the session, false to unarchive it.
    pub archived: bool,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Result for `session/archive`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionArchiveResult {
    pub archived: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<i64>,
}

/// Result for `session/discard`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionDiscardResult {
    /// False when the session got a user message or is running, and stays.
    pub discarded: bool,
}

/// Parameters for `session/watches`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionWatchesParams {
    pub session_id: String,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// One watch entry returned by `session/watches`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionWatchInfo {
    pub id: String,
    pub target: String,
    pub on_kinds: String,
    pub wake: bool,
    pub once: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default)]
    pub scoped: bool,
    #[serde(default)]
    pub inject: bool,
}

/// Result for `session/watches`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionWatchesResult {
    pub watches: Vec<SessionWatchInfo>,
}

/// Parameters for `session/unwatch`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionUnwatchParams {
    pub session_id: String,
    #[serde(default)]
    pub watch: Option<String>,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Empty acknowledgment result.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct EmptyResult {}

/// Parameters for `agent/spawn`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentSpawnParams {
    pub session_id: String,
    pub turn_id: String,
    pub prompt: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub detach: Option<bool>,
    #[serde(default)]
    /// Omit for an automatic reminder only if the result is unread.
    pub notify: Option<bool>,
    /// Create `state/worktrees/<id>` on branch `praxis/<name>`, or the nickname.
    #[serde(default)]
    pub worktree: Option<bool>,
    /// Join this group. Omitted copies the caller's group, if it has one.
    #[serde(default)]
    pub group: Option<String>,
    /// Optional named ACP agent profile from user configuration (`[agents.profiles.<name>]`).
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub acp_connect_ms: Option<u64>,
    #[serde(default)]
    pub acp_idle_ms: Option<u64>,
    #[serde(default)]
    pub acp_commands_ms: Option<u64>,
    #[serde(default)]
    pub acp_compact_ms: Option<u64>,
    /// Optional initial operating mode (`"build"` or `"plan"`).
    #[serde(default)]
    pub mode: Option<String>,
}

/// Parameters for `group/list`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct GroupListParams {
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// One group in `group/list`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct GroupInfo {
    pub name: String,
    pub creator: String,
    pub members: usize,
}

/// Result for `group/list`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct GroupListResult {
    pub groups: Vec<GroupInfo>,
}

/// Parameters for `group/get`, `group/members` and `group/cancel`.
/// `session_id` is the caller. The CLI sends an empty caller.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct GroupNameParams {
    pub name: String,
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Result for `group/get`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct GroupGetResult {
    pub name: String,
    pub creator: String,
}

/// Parameters for `group/add`. `session` is the session being added.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct GroupAddParams {
    pub name: String,
    pub session: String,
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Result for `group/members`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct GroupMembersResult {
    pub members: Vec<Value>,
}

/// Parameters for `group/send`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct GroupSendParams {
    pub name: String,
    pub to: String,
    pub text: String,
    pub how: String,
    #[serde(default)]
    pub notify: Option<bool>,
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// One delivery from `group/send`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct GroupSent {
    pub session_id: String,
    pub seq: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duplicate: Option<bool>,
}

/// Result for `group/send`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct GroupSendResult {
    pub sent: Vec<GroupSent>,
}

/// Parameters for `group/wait`. `timeout` is milliseconds.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct GroupWaitParams {
    pub name: String,
    #[serde(default)]
    pub any: Option<bool>,
    #[serde(default)]
    pub timeout: Option<u64>,
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Notification payload sent under `group/wait/notification`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum GroupWaitNotification {
    Done {
        sessions: Vec<String>,
        timed_out: bool,
    },
}

/// Result for `group/cancel`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct GroupCancelResult {
    pub cancelled: Vec<String>,
}

/// Parameters for `session/worktreeRemove`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionWorktreeRemoveParams {
    pub session_id: String,
    #[serde(default)]
    pub force: Option<bool>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Start an idle child by reference. Omitting the prompt requests compaction only.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentReuseParams {
    pub session_id: String,
    pub target: String,
    pub prompt: Option<String>,
    #[serde(default)]
    pub compact: ReuseCompact,
    pub instructions: Option<String>,
    pub notify: Option<bool>,
}

/// Result for `agent/spawn`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AgentSpawnResult {
    pub session_id: String,
}

/// Caller-scoped parameters for `agent/list` and `session/peers`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentCallerParams {
    pub session_id: String,
}

/// Result for `agent/list`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AgentListResult {
    pub agents: Vec<Value>,
}

/// Caller-and-target parameters for agent/session host requests.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentTargetParams {
    pub session_id: String,
    pub target: String,
}

/// Result for `agent/status`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AgentStatusResult {
    pub agent: Value,
}

/// Parameters for `agent/cancel` and `session/peerCancel`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentCancelParams {
    pub session_id: String,
    pub target: String,
    pub turn_id: Option<String>,
}

/// Parameters for `session/cancelDelivery`. Only the sender can withdraw it.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CancelDeliveryParams {
    pub session_id: String,
    pub target: String,
    pub seq: i64,
}

/// Parameters for `agent/send` and `session/send`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentSendParams {
    pub session_id: String,
    pub target: String,
    pub text: String,
    pub how: String,
    pub notify: Option<bool>,
    pub turn_id: Option<String>,
}

/// The receiving turn is known only after its user_message has been recorded.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AgentSendResult {
    pub session_id: String,
    pub seq: i64,
    pub duplicate: bool,
    pub state: String,
    pub turn_id: Option<String>,
    pub replaced_by: Option<i64>,
}

/// Parameters for `agent/wait`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentWaitParams {
    pub session_id: String,
    pub session_ids: Vec<String>,
    #[serde(default)]
    pub any: Option<bool>,
    #[serde(default)]
    pub timeout: Option<u64>,
}

/// Notification payload sent under `agent/wait/notification`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentWaitNotification {
    Event {
        event: Value,
    },
    Done {
        finished: Vec<Value>,
        timed_out: bool,
    },
}

/// Parameters for `session/ask`. `timeout` is milliseconds.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SessionAskParams {
    pub session_id: String,
    pub target: String,
    pub text: String,
    #[serde(default)]
    pub timeout: Option<u64>,
}

/// Notification payload sent under `session/ask/notification`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SessionAskNotification {
    Done { text: String, timed_out: bool },
}

/// Parameters for `session/questionReply`. The caller must be the asked session.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SessionQuestionReplyParams {
    pub session_id: String,
    pub question_id: String,
    pub text: String,
}

/// Parameters for `agent/events` and `session/events`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PeerEventsParams {
    pub session_id: String,
    pub target: String,
    #[serde(default)]
    pub after: Option<i64>,
}

/// Result for `session/peers`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionPeersResult {
    pub sessions: Vec<Value>,
}

/// Parameters for `session/peerHistory`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PeerHistoryParams {
    pub diff: Option<TurnRange>,
    pub session_id: String,
    pub target: String,
    pub after: Option<i64>,
    pub before: Option<i64>,
    pub limit: i64,
    pub calls: bool,
    pub view: Option<String>,
    /// Only completed calls with this outcome, before pagination.
    pub failed: Option<bool>,
    pub turn_id: Option<String>,
    #[serde(default)]
    pub full: bool,
    /// Bridge requests may only read completed call previews.
    pub origin: Option<Origin>,
}

/// A page of archived output from one execution_finished event.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CallOutputParams {
    pub session_id: String,
    pub seq: i64,
    /// Byte position returned as nextOffset by the previous page.
    #[serde(default)]
    pub offset: u64,
    pub contains: Option<String>,
    /// Maximum number of lines (default 50).
    pub limit: Option<usize>,
    /// Start at the last limit lines instead of offset.
    #[serde(default)]
    pub tail: bool,
    pub origin: Option<Origin>,
}

/// Lines of archived output with a byte cursor for the next request.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OutputPage {
    pub lines: Vec<String>,
    pub next_offset: u64,
    pub eof: bool,
}

/// Result for `session/peerStatus`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionPeerStatusResult {
    pub session: Value,
}

/// Parameters for `session/peerControl`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SessionPeerControlParams {
    pub session_id: String,
    pub target: String,
    pub control: ControlOp,
}

/// Parameters for `session/watch`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SessionWatchParams {
    pub session_id: String,
    pub target: String,
    pub on: Vec<String>,
    #[serde(default)]
    pub wake: Option<bool>,
    #[serde(default)]
    pub once: Option<bool>,
    #[serde(default)]
    pub source_id: Option<String>,
    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default)]
    pub inject: bool,
}

/// Result for `session/watch`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionWatchResult {
    pub watch_id: String,
}

/// Persistent daemon-managed job record returned by `jobs/*`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct JobInfo {
    pub id: String,
    pub session_id: String,
    pub turn_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub command: String,
    pub cwd: String,
    /// `starting`, `running`, `succeeded`, `failed`, `stopped`, or `interrupted`.
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    pub output_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopped_by: Option<String>,
    pub wake: bool,
    /// `none`, `pending`, `delivered`, or `skipped`.
    pub wake_status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake_seq: Option<i64>,
    pub created_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<i64>,
    pub running: bool,
}

/// Parameters for `jobs/start`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct JobsStartParams {
    pub session_id: String,
    pub turn_id: String,
    pub command: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub wake: bool,
    #[serde(default)]
    pub caller: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Parameters for `jobs/list`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct JobsListParams {
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub caller: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Result for `jobs/list`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct JobsListResult {
    pub jobs: Vec<JobInfo>,
}

/// Parameters for `jobs/get`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct JobsGetParams {
    /// Exact job id or unique name within `session_id` scope.
    pub job_id: String,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub caller: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Parameters for `jobs/read`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct JobsReadParams {
    pub job_id: String,
    #[serde(default)]
    pub offset: u64,
    #[serde(default)]
    pub limit: Option<u64>,
    /// Read up to this many bytes from the end of the log. Mutually exclusive with a non-zero `offset`.
    #[serde(default)]
    pub tail_bytes: Option<u64>,
    #[serde(default)]
    pub caller: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Result for `jobs/read`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct JobsReadResult {
    pub text: String,
    #[serde(rename = "nextOffset")]
    pub next_offset: u64,
    pub eof: bool,
    pub state: String,
    #[serde(rename = "exitCode", default)]
    pub exit_code: Option<i64>,
    pub running: bool,
    pub capped: bool,
}

/// Parameters for `jobs/stop`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct JobsStopParams {
    pub job_id: String,
    #[serde(default)]
    pub stopped_by: Option<String>,
    #[serde(default)]
    pub caller: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Metadata for a registered session artifact (no file bytes included).
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ArtifactInfo {
    pub id: String,
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime: Option<String>,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<i64>,
}

/// Parameters for `session/webSearches`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionWebSearchesParams {
    pub session_id: String,
    #[serde(default)]
    pub before: Option<i64>,
    #[serde(default)]
    pub limit: Option<u32>,
    #[serde(default)]
    pub caller: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// One persisted search record returned by `session/webSearches`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WebSearchRecord {
    pub seq: i64,
    pub at: String,
    pub ok: bool,
    pub event: WebSearchEvent,
}

/// Paginated result for `session/webSearches`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionWebSearchesResult {
    pub items: Vec<WebSearchRecord>,
    pub has_more: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_before: Option<i64>,
}

/// Parameters for `artifacts/list`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ArtifactsListParams {
    pub session_id: String,
    #[serde(default)]
    pub turn_id: Option<String>,
    #[serde(default)]
    pub caller: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Result for `artifacts/list`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ArtifactsListResult {
    pub artifacts: Vec<ArtifactInfo>,
}

/// Parameters for `artifacts/get`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ArtifactsGetParams {
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(rename = "ref")]
    pub reference: String,
    #[serde(default)]
    pub caller: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Parameters for `artifacts/read`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ArtifactsReadParams {
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(rename = "ref")]
    pub reference: String,
    #[serde(default)]
    pub offset: u64,
    #[serde(default)]
    pub limit: Option<u64>,
    #[serde(default)]
    pub caller: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Chunk of raw artifact bytes (base64-encoded for byte-exact transfer).
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ArtifactReadResult {
    pub id: String,
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime: Option<String>,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    pub data: String,
    #[serde(rename = "nextOffset")]
    pub next_offset: u64,
    pub eof: bool,
    pub capped: bool,
}

/// Stable action button attached to a `ui_panel`. Labels are display text only.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct UiAction {
    pub name: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

/// Latest persisted state of a `praxis.ui.panel`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct UiPanelInfo {
    pub id: String,
    pub session_id: String,
    pub turn_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    pub title: String,
    pub body: String,
    #[serde(default)]
    pub actions: Vec<UiAction>,
    pub revision: u64,
    pub updated_at: i64,
}

/// Parameters for `ui/panels`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct UiPanelsParams {
    pub session_id: String,
    #[serde(default)]
    pub caller: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Result for `ui/panels`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct UiPanelsResult {
    pub panels: Vec<UiPanelInfo>,
}

/// Counts of live/non-portable items deliberately excluded from a portable export.
#[derive(Debug, Clone, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ExportExcludedCounts {
    #[serde(default)]
    pub pending_decisions: usize,
    #[serde(default)]
    pub active_jobs: usize,
    #[serde(default)]
    pub pending_inbox: usize,
    #[serde(default)]
    pub watches: usize,
    #[serde(default)]
    pub schedules: usize,
    #[serde(default)]
    pub permissions: usize,
}

/// Parameters for `session/export`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionExportParams {
    pub session_id: String,
    /// Destination bundle path on the daemon host.
    pub output: String,
    /// Whether to embed reachable image and artifact bytes in the bundle.
    #[serde(default)]
    pub include_artifacts: bool,
    /// Optional turn id limiting export scope through that turn inclusive.
    #[serde(default)]
    pub through_turn: Option<String>,
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Result for `session/export`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionExportResult {
    pub output: String,
    pub session_id: String,
    pub source_workspace: String,
    pub event_count: usize,
    pub message_count: usize,
    pub included_images: usize,
    pub missing_images: Vec<String>,
    pub included_artifacts: usize,
    pub missing_artifacts: Vec<String>,
    pub excluded: ExportExcludedCounts,
    pub sensitive_content_warning: String,
}

/// Parameters for `session/importPreview`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionImportPreviewParams {
    /// Source portable bundle path on the daemon host.
    pub source: String,
    /// Target workspace directory where the new session would be created.
    pub workspace: String,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Result for `session/importPreview`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionImportPreviewResult {
    pub format: String,
    pub version: u32,
    pub source_session_id: String,
    pub source_workspace: String,
    pub source_workspace_available: bool,
    pub target_workspace: String,
    pub session_count: usize,
    pub event_count: usize,
    pub message_count: usize,
    pub included_images: usize,
    pub missing_images: Vec<String>,
    pub included_artifacts: usize,
    pub missing_artifacts: Vec<String>,
    pub excluded: ExportExcludedCounts,
    pub sensitive_content_warning: String,
    #[serde(default)]
    pub unknown_fields_ignored: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ExternalSession {
    pub source: String,
    pub id: String,
    pub title: String,
    pub workspace: String,
    pub updated_at: i64,
    pub child: bool,
    pub available: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ExternalMessage {
    pub role: String,
    pub text: String,
    pub at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ExternalListParams {
    pub source: String,
    #[serde(default)]
    pub origin: Option<Origin>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ExternalListResult {
    pub sessions: Vec<ExternalSession>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ExternalReadParams {
    pub source: String,
    pub id: String,
    #[serde(default)]
    pub before: Option<usize>,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ExternalReadResult {
    pub session: ExternalSession,
    pub messages: Vec<ExternalMessage>,
    pub before: usize,
    pub total: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ExternalImportParams {
    #[serde(default)]
    pub config: Option<String>,
    pub source: String,
    pub id: String,
    #[serde(default)]
    pub workspace: Option<String>,
    pub resume: bool,
    #[serde(default)]
    pub origin: Option<Origin>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ExternalImportResult {
    pub session_id: String,
    pub workspace: String,
    pub reused: bool,
}

/// Parameters for `session/import`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionImportParams {
    /// Source portable bundle path on the daemon host.
    pub source: String,
    /// Target workspace directory where the new session is created.
    pub workspace: String,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Result for `session/import`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionImportResult {
    pub session_id: String,
    pub source_session_id: String,
    pub source_workspace: String,
    pub target_workspace: String,
    pub event_count: usize,
    pub imported_images: usize,
    pub missing_images: Vec<String>,
    pub imported_artifacts: usize,
    pub missing_artifacts: Vec<String>,
    pub excluded: ExportExcludedCounts,
    #[serde(default)]
    pub unknown_fields_ignored: Vec<String>,
}

fn default_true() -> bool {
    true
}

/// Parameters for `web/search`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WebSearchParams {
    pub workspace: String,
    pub query: String,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub backend: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Result for `web/search`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WebSearchRpcResult {
    pub ok: bool,
    pub backend: String,
    pub query: String,
    pub call_id: String,
    #[serde(default)]
    pub results: Vec<WebSearchResult>,
    #[serde(default)]
    pub citations: Vec<WebCitation>,
    #[serde(default)]
    pub provider_executed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

/// Parameters for `web/fetch`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WebFetchParams {
    pub workspace: String,
    pub url: String,
    #[serde(default)]
    pub raw: bool,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Result for `web/fetch`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WebFetchResult {
    pub ok: bool,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_id: Option<String>,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Parameters for `web/scrape`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WebScrapeParams {
    pub workspace: String,
    pub url: String,
    #[serde(default)]
    pub formats: Vec<String>,
    #[serde(default = "default_true")]
    pub only_main_content: bool,
    #[serde(default)]
    pub include_tags: Vec<String>,
    #[serde(default)]
    pub exclude_tags: Vec<String>,
    #[serde(default)]
    pub max_length: Option<usize>,
    #[serde(default)]
    pub backend: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Parameters for `web/map`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WebMapParams {
    pub workspace: String,
    pub url: String,
    #[serde(default)]
    pub search: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub include_paths: Vec<String>,
    #[serde(default)]
    pub exclude_paths: Vec<String>,
    #[serde(default)]
    pub backend: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Parameters for `web/crawl`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WebCrawlParams {
    pub workspace: String,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub job_id: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub max_depth: Option<usize>,
    #[serde(default)]
    pub include_paths: Vec<String>,
    #[serde(default)]
    pub exclude_paths: Vec<String>,
    #[serde(default)]
    pub backend: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Output format for `session/handoff`.
#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum HandoffFormat {
    #[default]
    Prompt,
    Bundle,
}

impl HandoffFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Prompt => "prompt",
            Self::Bundle => "bundle",
        }
    }
}

/// Parameters for `session/handoff`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SessionHandoffParams {
    pub session_id: String,
    #[serde(default)]
    pub through_seq: Option<i64>,
    #[serde(default)]
    pub before: Option<i64>,
    #[serde(default)]
    pub after: Option<i64>,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub format: Option<HandoffFormat>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Parameters for `session/handoffRead`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SessionHandoffReadParams {
    pub handoff_id: String,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Immutable agent handoff returned by `session/handoff` and `session/handoffRead`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct HandoffResult {
    pub handoff_id: String,
    pub session_id: String,
    pub workspace: String,
    pub workspace_label: String,
    pub through_seq: i64,
    pub before: i64,
    pub after: i64,
    pub format: HandoffFormat,
    pub history_command: String,
    pub prompt: String,
    #[serde(default)]
    pub artifacts: Vec<ArtifactInfo>,
    pub created_at: i64,
}

/// Parameters for `agents/profiles`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentsProfilesParams {
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub config: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Summary of one configured named ACP agent profile (never includes env/secrets).
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AgentProfileInfo {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub command: String,
}

/// Result for `agents/profiles`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct AgentsProfilesResult {
    pub profiles: Vec<AgentProfileInfo>,
}

/// Parameters for `terminal/create`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TerminalCreateParams {
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub cols: Option<u16>,
    #[serde(default)]
    pub rows: Option<u16>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Metadata and live state of a daemon-owned PTY terminal.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TerminalInfo {
    pub terminal_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub workspace: String,
    pub title: String,
    pub shell: String,
    pub cols: u16,
    pub rows: u16,
    pub alive: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
}

/// Parameters for `terminal/list`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TerminalListParams {
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Result for `terminal/list`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct TerminalListResult {
    pub terminals: Vec<TerminalInfo>,
}

/// Parameters for `terminal/write`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TerminalWriteParams {
    pub terminal_id: String,
    pub data_base64: String,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Parameters for `terminal/resize`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TerminalResizeParams {
    pub terminal_id: String,
    pub cols: u16,
    pub rows: u16,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Parameters for `terminal/close`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TerminalCloseParams {
    pub terminal_id: String,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Parameters for `terminal/subscribe`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TerminalSubscribeParams {
    pub terminal_id: String,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Notification payload sent under `terminal/output`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TerminalOutputNotification {
    pub terminal_id: String,
    pub data_base64: String,
    pub replay: bool,
    pub exited: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
}

/// Parameters for `session/askUser`: present structured user questions via Praxis UI.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SessionAskUserParams {
    pub session_id: String,
    pub questions: Value,
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Result for `session/askUser`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionAskUserResult {
    pub accepted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answers: Option<Value>,
}

/// Parameters for `skills/read`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SkillsReadParams {
    pub name: String,
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub config: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Result for `skills/read`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SkillsReadResult {
    pub name: String,
    pub description: String,
    pub source: String,
    pub content: String,
}

/// Summary row for a global forum post returned by `forum/list`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ForumPostSummary {
    pub id: String,
    pub title: String,
    /// Short plain/markdown excerpt of the body (bounded).
    pub excerpt: String,
    pub author_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_session_id: Option<String>,
    pub author_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    pub category: String,
    #[serde(default)]
    pub tags: Vec<String>,
    pub pinned: bool,
    pub status: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub reply_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_reply_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_reply_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_reply_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_reply_excerpt: Option<String>,
}

/// Full forum post returned by `forum/get`, `forum/post`, and `forum/update`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ForumPostDetail {
    pub id: String,
    pub title: String,
    pub body: String,
    pub author_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_session_id: Option<String>,
    pub author_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    pub category: String,
    #[serde(default)]
    pub tags: Vec<String>,
    pub pinned: bool,
    pub status: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub reply_count: usize,
}

/// A reply on a global forum post.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ForumReply {
    pub id: String,
    pub post_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_reply_id: Option<String>,
    pub body: String,
    pub author_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_session_id: Option<String>,
    pub author_name: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ForumListParams {
    #[serde(default)]
    pub category: Option<String>,
    /// Filter by status (`open`, `resolved`, `archived`, or `all`). Defaults to non-archived posts.
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub tag: Option<String>,
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub search: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub offset: Option<usize>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ForumListResult {
    pub posts: Vec<ForumPostSummary>,
    pub total: usize,
    pub categories: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ForumGetParams {
    pub post_id: String,
    #[serde(default)]
    pub origin: Option<Origin>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ForumGetResult {
    pub post: ForumPostDetail,
    pub replies: Vec<ForumReply>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ForumCreatePostParams {
    pub title: String,
    pub body: String,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub workspace: Option<String>,
    /// `user`, `agent`, or `system` (defaults to `user` for direct RPC unless `author_session_id` is set, then `agent`).
    #[serde(default)]
    pub author_kind: Option<String>,
    #[serde(default)]
    pub author_session_id: Option<String>,
    #[serde(default)]
    pub author_name: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ForumCreatePostResult {
    pub post: ForumPostDetail,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ForumCreateReplyParams {
    pub post_id: String,
    pub body: String,
    #[serde(default)]
    pub parent_reply_id: Option<String>,
    #[serde(default)]
    pub author_kind: Option<String>,
    #[serde(default)]
    pub author_session_id: Option<String>,
    #[serde(default)]
    pub author_name: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ForumCreateReplyResult {
    pub reply: ForumReply,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ForumUpdatePostParams {
    pub post_id: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    #[serde(default)]
    pub pinned: Option<bool>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ForumUpdatePostResult {
    pub post: ForumPostDetail,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ForumDeletePostParams {
    pub post_id: String,
    #[serde(default)]
    pub origin: Option<Origin>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ForumDeletePostResult {
    pub deleted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ForumFavoriteParams {
    pub workspace: String,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub seq: Option<i64>,
    #[serde(default)]
    pub question: Option<String>,
    pub answer: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ForumFavoriteResult {
    pub post_id: String,
    pub reply_id: String,
    pub created_post: bool,
}

/// Metadata for a daemon-forwarded local loopback port.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ForwardedPortInfo {
    pub id: String,
    pub port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub proxy_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    pub created_at: i64,
}

/// Parameters for `ports/forward`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PortsForwardParams {
    pub port: u16,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Parameters for `ports/list`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct PortsListParams {
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Result for `ports/list`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PortsListResult {
    pub ports: Vec<ForwardedPortInfo>,
}

/// Parameters for `ports/get` and `ports/close`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PortsIdParams {
    pub id: String,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Parameters for `ports/tunnel`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PortsTunnelParams {
    pub id: String,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Notification payload sent under `ports/tunnelData`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PortsTunnelNotification {
    pub conn_id: String,
    pub data_base64: String,
    pub closed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Parameters for `ports/tunnelWrite`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PortsTunnelWriteParams {
    pub conn_id: String,
    pub data_base64: String,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Parameters for `ports/tunnelClose`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PortsTunnelCloseParams {
    pub conn_id: String,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Persistent memory record returned by `memory/*` RPC methods.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MemoryInfo {
    pub id: String,
    pub scope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    pub kind: String,
    pub title: String,
    pub content: String,
    #[serde(default)]
    pub tags: Vec<String>,
    pub importance: i64,
    pub pinned: bool,
    pub auto_inject: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_session_id: Option<String>,
    pub file_path: String,
    pub is_overview: bool,
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_accessed_at: Option<i64>,
    pub access_count: i64,
}

/// Memory recall settings returned by `memory/settings`, `memory/setSettings`, and `memory/list`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MemorySettingsInfo {
    pub mode: String,
    pub max_items: usize,
    pub max_chars: usize,
}

/// Parameters for `memory/list`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemoryListParams {
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub tag: Option<String>,
    #[serde(default)]
    pub pinned: Option<bool>,
    #[serde(default)]
    pub auto_inject: Option<bool>,
    #[serde(default)]
    pub query: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub offset: Option<usize>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Result for `memory/list`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MemoryListResult {
    pub memories: Vec<MemoryInfo>,
    pub settings: MemorySettingsInfo,
}

/// Parameters for `memory/get` and `memory/delete`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MemoryIdParams {
    pub id: String,
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Result for `memory/delete`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MemoryDeleteResult {
    pub deleted: bool,
}

/// Parameters for `memory/create`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MemoryCreateParams {
    pub scope: String,
    #[serde(default)]
    pub workspace: Option<String>,
    pub kind: String,
    pub title: String,
    pub content: String,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    #[serde(default)]
    pub importance: Option<i64>,
    #[serde(default)]
    pub pinned: Option<bool>,
    #[serde(default)]
    pub auto_inject: Option<bool>,
    #[serde(default)]
    pub source_session_id: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Parameters for `memory/update`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MemoryUpdateParams {
    pub id: String,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    #[serde(default)]
    pub importance: Option<i64>,
    #[serde(default)]
    pub pinned: Option<bool>,
    #[serde(default)]
    pub auto_inject: Option<bool>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Parameters for `memory/search`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MemorySearchParams {
    pub query: String,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Ranked memory hit returned by `memory/search`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MemoryHitInfo {
    pub memory: MemoryInfo,
    pub reason: String,
    pub score: f64,
}

/// Result for `memory/search`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MemorySearchResult {
    pub hits: Vec<MemoryHitInfo>,
}

/// Parameters for `memory/settings`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemorySettingsParams {
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Parameters for `memory/setSettings`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MemorySetSettingsParams {
    pub mode: String,
    #[serde(default)]
    pub max_items: Option<usize>,
    #[serde(default)]
    pub max_chars: Option<usize>,
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Parameters for `memory/digest`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MemoryDigestParams {
    pub session_id: String,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub save: Option<bool>,
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Result for `memory/digest`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MemoryDigestResult {
    pub memories: Vec<MemoryInfo>,
    pub saved: bool,
}

/// Parameters for `notify/send`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct NotifySendParams {
    pub url: String,
    #[serde(default)]
    pub title: Option<String>,
    pub text: String,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub origin: Option<Origin>,
}

/// Result for `notify/send`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct NotifySendResult {
    pub ok: bool,
    pub status: u16,
    pub body: String,
}

/// Device management on the authenticated owner's current connection.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum RelayManageParams {
    List,
    Pair { site: String, app: Option<String> },
    Poll { invitation: String },
    Confirm { invitation: String, device: String },
    Cancel { invitation: String },
    Revoke { device: String },
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
pub struct RelaySite {
    pub site: String,
    pub name: String,
    pub relay: String,
    pub app: Option<String>,
    pub devices: Vec<String>,
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum RelayManageResult {
    Sites {
        sites: Vec<RelaySite>,
        errors: Vec<String>,
    },
    Invitation {
        invitation: String,
        url: String,
        qr: Option<String>,
        ttl_secs: u64,
    },
    Waiting,
    Confirm {
        device: String,
    },
    Paired {
        device: String,
    },
    Cancelled,
    Revoked,
}

/// Shared by the sessions of one daemon. `owner` denotes the human user.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SharedTask {
    pub id: i64,
    pub parent_id: Option<i64>,
    pub title: String,
    pub notes: String,
    pub creator: String,
    pub assignee: Option<String>,
    pub status: TaskStatus,
    pub start_date: Option<String>,
    pub due_date: Option<String>,
    pub version: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Pending,
    InProgress,
    Blocked,
    Done,
    Cancelled,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct TaskListParams {
    pub origin: Option<Origin>,
    pub assignee: Option<String>,
    pub status: Option<TaskStatus>,
    pub parent_id: Option<i64>,
    pub id: Option<i64>,
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TaskListResult {
    pub tasks: Vec<SharedTask>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TaskAction {
    Create,
    Update,
    Claim,
    Assign,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TaskChange {
    pub client_msg_id: Option<String>,
    pub origin: Option<Origin>,
    pub action: TaskAction,
    pub id: Option<i64>,
    pub version: Option<i64>,
    pub parent_id: Option<i64>,
    pub title: Option<String>,
    pub notes: Option<String>,
    /// An exact session, owner, self, or an empty string to unassign.
    pub assignee: Option<String>,
    pub status: Option<TaskStatus>,
    /// Calendar dates in YYYY-MM-DD, empty to clear.
    pub start_date: Option<String>,
    pub due_date: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct BotTemplateInfo {
    pub name: String,
    pub category: String,
    pub instructions: String,
    pub summary: String,
    #[serde(rename = "firstTask")]
    pub first_task: String,
    pub output: String,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct BotTemplatesParams {
    pub origin: Option<Origin>,
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct BotTemplates {
    pub templates: Vec<BotTemplateInfo>,
}
