//! Values shared by RPC requests, notifications and responses.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::str::FromStr;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    serde::Serialize,
    serde::Deserialize,
    schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum ReuseCompact {
    #[default]
    Auto,
    Always,
    Never,
}

/// An operation that opens a turn. The writer gives it a turn id.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TurnOp {
    Message(String),
    /// Resume only the latest user request interrupted by daemon restart.
    Continue {
        #[serde(default)]
        failed_seq: Option<i64>,
    },
    Compact {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        instructions: Option<String>,
    },
    Refine {
        global: bool,
    },
    Distill {
        goal: String,
        #[serde(default)]
        global: bool,
    },
    /// A program the user typed (`!sh`, `!py`), run in the session's
    /// interpreters without asking the model.
    Execute {
        python: bool,
        command: String,
    },
}

impl TurnOp {
    /// The kind of turn this is, as `turn_started` records it.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Message(_) | Self::Continue { .. } => "message",
            Self::Compact { .. } => "compact",
            Self::Refine { .. } => "refine",
            Self::Distill { .. } => "distill",
            Self::Execute { .. } => "execute",
        }
    }

    /// Refuse a message or a program that is nothing but whitespace.
    pub fn check(&self) -> Result<()> {
        match self {
            Self::Message(text) if text.trim().is_empty() => Err("empty message".into()),
            Self::Execute { command, .. } if command.trim().is_empty() => {
                Err("empty command".into())
            }
            _ => Ok(()),
        }
    }
}

/// An operation the session writer runs without opening a turn.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ControlOp {
    SetModel(String),
    SetEffort(String),
    SetFast(Option<bool>),
    SetGoal {
        text: String,
        #[serde(default)]
        check: Option<String>,
    },
    ClearGoal {},
    StartAuto {
        #[serde(default)]
        turns: Option<u32>,
        #[serde(default)]
        time_ms: Option<u64>,
        #[serde(default)]
        cost_usd: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        goal: Option<String>,
        #[serde(default)]
        unlimited: bool,
        #[serde(default)]
        overnight: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        interval_ms: Option<u64>,
    },
    StopAuto {},
    Fold {
        through: Option<i64>,
    },
    Unfold {},
    Pin(i64),
    Unpin(i64),
    Reload {},
    SetTodo(Vec<TodoInput>),
    SetMode(Mode),
    SetAcpConfig {
        config_id: String,
        value: String,
    },
    SetPermissions {
        sandbox: SandboxMode,
        approval: Approval,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        network: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        gpu: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        writable_roots: Option<Vec<std::path::PathBuf>>,
    },
}

#[derive(
    Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Build,
    Plan,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Build => "build",
            Self::Plan => "plan",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw {
            "build" => Ok(Self::Build),
            "plan" => Ok(Self::Plan),
            _ => Err(format!("invalid mode {raw:?}; expected build or plan").into()),
        }
    }

    pub fn toggled(self) -> Self {
        match self {
            Self::Build => Self::Plan,
            Self::Plan => Self::Build,
        }
    }
}

#[derive(
    Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize, schemars::JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(feature = "clap", derive(clap::ValueEnum))]
pub enum SandboxMode {
    /// Write to the workspace, the temporary directories and `writable_roots`.
    #[default]
    WorkspaceWrite,
    /// Write only to the temporary directories.
    ReadOnly,
    Off,
}

impl SandboxMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::WorkspaceWrite => "workspace-write",
            Self::ReadOnly => "read-only",
            Self::Off => "off",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw {
            "workspace-write" => Ok(Self::WorkspaceWrite),
            "read-only" => Ok(Self::ReadOnly),
            "off" => Ok(Self::Off),
            _ => Err(format!(
                "invalid sandbox mode {raw:?}; expected workspace-write, read-only or off"
            )
            .into()),
        }
    }
}

/// How to handle a request to run outside the sandbox.
#[derive(
    Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize, schemars::JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
pub enum Approval {
    OnRequest,
    #[default]
    Auto,
    Never,
}

impl Approval {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OnRequest => "on-request",
            Self::Auto => "auto",
            Self::Never => "never",
        }
    }
}

/// One entry a caller supplies to `SetTodo` or `praxis.todo.set`: a plain
/// text, or an object with optional id and status.
#[derive(Clone, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum TodoInput {
    Text(String),
    Item {
        #[serde(default)]
        id: Option<u32>,
        #[serde(default)]
        text: String,
        #[serde(default)]
        status: Option<String>,
        #[serde(default)]
        phase: Option<String>,
        #[serde(default)]
        notes: Option<String>,
    },
}

/// How a scheduled prompt repeats.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleKind {
    At,
    Every,
    Cron,
}

impl ScheduleKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::At => "at",
            Self::Every => "every",
            Self::Cron => "cron",
        }
    }
}

impl FromStr for ScheduleKind {
    type Err = Box<dyn std::error::Error>;

    fn from_str(raw: &str) -> Result<Self> {
        match raw {
            "at" => Ok(Self::At),
            "every" => Ok(Self::Every),
            "cron" => Ok(Self::Cron),
            other => Err(format!("unknown schedule kind {other:?}").into()),
        }
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
pub struct InboxEntry {
    pub seq: i64,
    #[serde(default)]
    pub order_seq: i64,
    #[serde(default)]
    pub sender_managed: bool,
    #[serde(default)]
    pub retained: bool,
    pub kind: String,
    pub text: String,
    pub target_turn: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_name: Option<String>,
    /// The user may change delivery of this agent message without editing its content.
    #[serde(default)]
    pub can_route: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ImageRef>,
}

/// Local sessions have plain IDs. System producers and remote deliveries have reserved IDs.
pub fn can_route_agent_message(payload: &serde_json::Value) -> bool {
    payload["from"]
        .as_str()
        .is_some_and(|id| !id.is_empty() && id != "auto" && !id.contains(':'))
        && payload["question_id"].is_null()
}

/// Source citation attached to a search result or model answer.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WebCitation {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_index: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_index: Option<usize>,
}

/// Normalized search result shared across Hosted, MCP/Magpie, and Praxis backends.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WebSearchResult {
    pub backend: String,
    pub query: String,
    pub title: String,
    pub url: String,
    pub snippet: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published_at: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub citations: Vec<WebCitation>,
}

/// Persisted structured search event payload shared by TUI, Bridge, and praxis-feishu.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WebSearchEvent {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    pub call_id: String,
    pub backend: String,
    pub query: String,
    #[serde(default)]
    pub provider_executed: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub results: Vec<WebSearchResult>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub citations: Vec<WebCitation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// An image a `user_message` event refers to. The bytes are in
/// `<state_dir>/blobs/<sha256>.<ext>`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ImageRef {
    pub sha256: String,
    pub mime: String,
    pub width: u32,
    pub height: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl ImageRef {
    /// The line that stands for the image where it cannot be drawn.
    pub fn label(&self, number: usize) -> String {
        let mut label = format!("[image #{number} · {}×{}", self.width, self.height);
        if let Some(name) = &self.name {
            label.push_str(" · ");
            label.push_str(name);
        }
        label.push(']');
        label
    }
}

/// One extracted, absolutized, deduplicated hyperlink from a scraped HTML page.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WebLink {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// Unified result returned by `web.scrape`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WebScrapeResult {
    pub ok: bool,
    pub backend: String,
    pub url: String,
    pub final_url: String,
    pub status: u16,
    pub content_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub markdown: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<WebLink>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_id: Option<String>,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// One discovered, normalized, same-origin URL entry from `web.map`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WebMapEntry {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub source: String,
}

/// Unified result returned by `web.map`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WebMapResult {
    pub ok: bool,
    pub backend: String,
    pub url: String,
    pub final_url: String,
    pub status: u16,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<WebMapEntry>,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Unified result returned by `web.crawl`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WebCrawlResult {
    pub ok: bool,
    pub backend: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed: Option<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pages: Vec<WebScrapeResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_id: Option<String>,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}
