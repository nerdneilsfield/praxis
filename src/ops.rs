use crate::{
    Result,
    config::{Approval, Permissions, SandboxMode},
    mode::Mode,
    todo::TodoInput,
};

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
    #[cfg(feature = "local")]
    pub(crate) fn kind(&self) -> &'static str {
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

impl From<Permissions> for ControlOp {
    fn from(permissions: Permissions) -> Self {
        Self::SetPermissions {
            sandbox: permissions.sandbox,
            approval: permissions.approval,
            network: permissions.network,
            gpu: permissions.gpu,
            writable_roots: permissions.writable_roots,
        }
    }
}

#[cfg(feature = "local")]
pub const DEFAULT_AUTO_TURNS: u32 = 20;
#[cfg(feature = "local")]
pub const DEFAULT_AUTO_TIME_MS: u64 = 3_600_000;

/// Parse and validate `/auto` budget options shared by CLI and TUI.
/// `Some(0)` for turns, `"0"`/`"none"`/`"unlimited"` for time, or `Some(0.0)`
/// for cost clears that limit; `None` keeps the default (or existing value on
/// update).
pub fn parse_auto_budget(
    turns: Option<u32>,
    time: Option<&str>,
    cost: Option<f64>,
) -> Result<(Option<u32>, Option<u64>, Option<f64>)> {
    let time_ms = match time.map(str::trim) {
        Some("0" | "none" | "unlimited") => Some(0),
        Some(raw) => {
            let dur = humantime::parse_duration(raw)
                .map_err(|e| format!("invalid auto time budget {raw:?}: {e}"))?;
            Some(u64::try_from(dur.as_millis())?)
        }
        None => None,
    };
    if let Some(limit) = cost
        && (!limit.is_finite() || limit < 0.0)
    {
        return Err("auto cost budget must be non-negative".into());
    }
    Ok((turns, time_ms, cost))
}
