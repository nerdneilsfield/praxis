//! Long-lived ACP v1 stdio process client used by Daemon ACP sessions.
//!
//! Owns one persistent ACP process per session. Each turn can receive additional
//! prompts on its own channel. The connection streams typed `SessionUpdate`
//! events, and forwards interactive `session/request_permission` calls without
//! auto-approving.

mod acp_fs;
mod acp_terminal;

// Match the workbench's text file budget. Range reads count only returned lines.
const MAX_CLIENT_READ: u64 = 6 * 1024 * 1024;

pub use praxis_config::config::{AcpLaunchSpec, AcpMcpServerSpec};

pub type AcpPermissions = Arc<dyn Fn() -> Option<praxis_config::config::Permissions> + Send + Sync>;

use agent_client_protocol::{
    Agent, Client, JsonRpcRequest, JsonRpcResponse, UntypedMessage,
    schema::ProtocolVersion,
    v1::{
        ConnectionTo, Responder,
        schema::{
            AvailableCommandInput, CancelNotification, ClientCapabilities,
            ClientSessionCapabilities, CloseSessionRequest, CompactionCapabilities, ContentBlock,
            EmbeddedResourceResource, EnvVariable, ForkSessionRequest, ImageContent,
            Implementation, InitializeRequest, LoadSessionRequest, McpServer, McpServerStdio,
            NewSessionRequest, PermissionOptionKind, PlanEntryStatus, PromptRequest,
            PromptResponse, ReadTextFileRequest, ReadTextFileResponse, RequestPermissionOutcome,
            RequestPermissionRequest, RequestPermissionResponse, ResumeSessionRequest,
            SelectedPermissionOutcome, SessionConfigKind, SessionConfigOption,
            SessionConfigOptionCategory, SessionConfigSelectOptions, SessionId, SessionModeState,
            SessionNotification, SessionUpdate, SetSessionConfigOptionRequest,
            SetSessionModeRequest, StopReason, TextContent, ToolCallContent, ToolCallStatus,
            ToolKind, WriteTextFileRequest, WriteTextFileResponse,
        },
    },
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::sync::{mpsc, oneshot};

/// How long to wait for an external ACP agent to acknowledge `session/cancel`
/// before detaching the active turn listener.
const CANCEL_SETTLE_TIMEOUT: Duration = Duration::from_secs(8);

/// Synthetic config id used when an agent only advertises legacy `modes`
/// without a `mode` entry in `configOptions`.
const LEGACY_MODE_CONFIG_ID: &str = "__legacy_mode__";
const LEGACY_MODEL_CONFIG_ID: &str = "__legacy_model__";

/// Synthetic config id exposed for ACP agents that do not advertise native
/// security/permission levels (such as OpenCode `build`/`plan` or generic agents).
pub const PRAXIS_PERMISSIONS_CONFIG_ID: &str = "__praxis_permissions__";

/// Synthetic mode value appended to Antigravity (`agy acp`), whose native modes
/// stop at `auto` and omit an in-session full-bypass choice.
pub const AGY_FULL_ACCESS_MODE_VALUE: &str = "__praxis_full_access__";

/// Base64-encoded image attachment sent to an external ACP agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AcpImage {
    pub data: String,
    pub mime: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpConfigChoice {
    pub value: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpConfigOption {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub category: Option<String>,
    pub current_value: String,
    pub options: Vec<AcpConfigChoice>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AcpAgentKind {
    Codex,
    Claude,
    Copilot,
    Gemini,
    CommandCode,
    Agy,
    OpenCode,
    Kimi,
    Goose,
    Qwen,
    Cline,
    Kiro,
    FactoryDroid,
    Cursor,
    Trae,
    Kilo,
    MiniMax,
    Auggie,
    Amp,
    Pi,
    Praxis,
    Generic,
}

fn matches_pi_name(text: &str) -> bool {
    text.split_whitespace().any(|part| {
        let lower = part.to_ascii_lowercase();
        if lower.contains("pi-acp")
            || lower.contains("@openma/pi-acp")
            || lower.contains("pi-coding-agent")
            || lower.contains("pi-agent")
            || lower.contains("pi_acp")
        {
            return true;
        }
        let base = lower
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(&lower)
            .trim_matches(|c: char| !c.is_ascii_alphanumeric());
        let stem = base.strip_suffix(".exe").unwrap_or(base);
        stem == "pi"
    })
}

fn is_thought_level_choice(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "off" | "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
    )
}

fn normalize_config_option(opt: &mut AcpConfigOption) {
    let cat_low = opt.category.as_deref().map(str::to_ascii_lowercase);
    let is_unset_or_other = matches!(
        cat_low.as_deref(),
        None | Some(
            "other"
                | "thoughtlevel"
                | "thought_level"
                | "thinking"
                | "reasoning"
                | "reasoning_effort"
                | "variant"
        )
    );
    if is_unset_or_other
        && (opt.id.eq_ignore_ascii_case("thought_level")
            || opt.id.eq_ignore_ascii_case("thoughtlevel")
            || opt.id.eq_ignore_ascii_case("thinking")
            || opt.id.eq_ignore_ascii_case("thinking_level")
            || opt.id.eq_ignore_ascii_case("thinkinglevel")
            || opt.id.eq_ignore_ascii_case("effort")
            || opt.id.eq_ignore_ascii_case("reasoning")
            || opt.id.eq_ignore_ascii_case("reasoning_effort")
            || cat_low.as_deref() == Some("thoughtlevel")
            || (opt.id.eq_ignore_ascii_case("variant")
                && (cat_low.as_deref().is_some_and(|c| c != "other")
                    || opt
                        .options
                        .iter()
                        .any(|c| is_thought_level_choice(&c.value)))))
    {
        opt.category = Some("thought_level".to_owned());
        return;
    }

    if matches!(cat_low.as_deref(), None | Some("other" | "model"))
        && (opt.id.eq_ignore_ascii_case("model") || opt.id.eq_ignore_ascii_case("models"))
    {
        opt.category = Some("model".to_owned());
        return;
    }

    if matches!(cat_low.as_deref(), None | Some("other")) {
        if opt.id.eq_ignore_ascii_case("mode")
            || (opt.id.eq_ignore_ascii_case("agent")
                && opt.options.iter().any(|c| {
                    matches!(
                        c.value.to_ascii_lowercase().as_str(),
                        "build" | "plan" | "general"
                    )
                }))
        {
            opt.category = Some("mode".to_owned());
        } else if opt.id.eq_ignore_ascii_case("permissions")
            || opt.id.eq_ignore_ascii_case("approval_mode")
            || opt.id.eq_ignore_ascii_case("allow_all")
            || opt.id.eq_ignore_ascii_case("autonomy")
        {
            opt.category = Some("permissions".to_owned());
        }
    }
}

/// Concurrent prompts are an Antigravity extension, not an ACP capability.
pub fn supports_steer(agent: Option<&str>, profile: &str, command: Option<&str>) -> bool {
    let kind = AcpAgentKind::detect(agent, None);
    if kind != AcpAgentKind::Generic {
        return kind == AcpAgentKind::Agy;
    }
    command
        .and_then(|cmd| std::path::Path::new(cmd).file_stem())
        .is_some_and(|name| name == "agy")
        || (agent.is_none() && AcpAgentKind::detect(None, Some(profile)) == AcpAgentKind::Agy)
}

impl AcpAgentKind {
    pub fn detect(agent_name: Option<&str>, profile: Option<&str>) -> Self {
        let mut hay = String::new();
        if let Some(n) = agent_name {
            hay.push_str(&n.to_ascii_lowercase());
            hay.push(' ');
        }
        if let Some(p) = profile {
            hay.push_str(&p.to_ascii_lowercase());
        }
        let p_low = profile.map(str::to_ascii_lowercase).unwrap_or_default();
        if hay.contains("codex") {
            Self::Codex
        } else if hay.contains("claude") {
            Self::Claude
        } else if hay.contains("copilot") {
            Self::Copilot
        } else if hay.contains("gemini") {
            Self::Gemini
        } else if hay.contains("command-code") || hay.contains("command code") {
            Self::CommandCode
        } else if p_low == "agy"
            || agent_name.is_some_and(|name| name.eq_ignore_ascii_case("agy"))
            || hay.contains("antigravity")
        {
            Self::Agy
        } else if hay.contains("opencode") || hay.contains("open-code") {
            Self::OpenCode
        } else if hay.contains("kimi") {
            Self::Kimi
        } else if hay.contains("goose") {
            Self::Goose
        } else if hay.contains("qwen") {
            Self::Qwen
        } else if hay.contains("cline") {
            Self::Cline
        } else if hay.contains("kiro") {
            Self::Kiro
        } else if hay.contains("droid") || hay.contains("factory") {
            Self::FactoryDroid
        } else if hay.contains("cursor") {
            Self::Cursor
        } else if hay.contains("trae") {
            Self::Trae
        } else if p_low == "kilo" || hay.contains("kilocode") || hay.contains("kilo code") {
            Self::Kilo
        } else if hay.contains("minimax") || p_low == "mcode" {
            Self::MiniMax
        } else if hay.contains("auggie") || hay.contains("augment") {
            Self::Auggie
        } else if p_low == "amp" || p_low == "amp-acp" || hay.contains("ampcode") {
            Self::Amp
        } else if agent_name.is_some_and(matches_pi_name) || profile.is_some_and(matches_pi_name) {
            Self::Pi
        } else if hay.contains("praxis") {
            Self::Praxis
        } else {
            Self::Generic
        }
    }

    /// Whether this ACP agent accepts `mcpServers` in `session/new` / `session/load`.
    /// Factory Droid does not support ACP `mcpServers` injection.
    pub fn supports_mcp_servers(self) -> bool {
        !matches!(self, Self::FactoryDroid)
    }

    pub fn has_native_security_option(options: &[AcpConfigOption]) -> bool {
        if options.iter().any(|opt| {
            opt.id.eq_ignore_ascii_case("permissions")
                || opt.id.eq_ignore_ascii_case("allow_all")
                || opt.id.eq_ignore_ascii_case("approval_mode")
                || opt.id.eq_ignore_ascii_case("autonomy")
                || opt.category.as_deref() == Some("permissions")
        }) {
            return true;
        }
        let Some(mode_opt) = options.iter().find(|opt| {
            opt.category.as_deref() == Some("mode") || opt.id.eq_ignore_ascii_case("mode")
        }) else {
            return false;
        };
        mode_opt.options.iter().any(|c| {
            matches!(
                c.value.to_ascii_lowercase().as_str(),
                "read-only"
                    | "workspace-write"
                    | "agent-full-access"
                    | "bypass"
                    | "bypasspermissions"
                    | "dont-ask"
                    | "dontask"
                    | "accept-edits"
                    | "acceptedits"
                    | "auto-accept"
                    | "auto_edit"
                    | "auto-edit"
                    | "smart_approve"
                    | "smart-approve"
                    | "approve"
                    | "auto"
                    | "yolo"
                    | "skip-permissions-unsafe"
                    | "auto-high"
                    | "auto-medium"
                    | "auto-low"
                    | "trust-all"
            )
        })
    }

    /// Map a synthetic permission option value (which uses agent-native terminology
    /// like OpenCode's `allow`/`ask`, Kimi's `yolo`, Kiro's `trust-all`, or Droid's
    /// `skip-permissions-unsafe`) back to a Praxis preset name.
    pub fn synthetic_value_to_praxis_preset(value: &str) -> Option<&'static str> {
        match value.to_ascii_lowercase().as_str() {
            "full-access"
            | "allow"
            | "yolo"
            | "bypass"
            | "on"
            | "trust-all"
            | "skip-permissions-unsafe" => Some("full-access"),
            "auto" | "auto-high" | "auto-medium" => Some("auto"),
            "low" | "default" | "ask" | "off" | "normal" => Some("low"),
            "read-only" | "deny" | "plan" => Some("read-only"),
            _ => None,
        }
    }

    /// Augment an agent's raw ACP `configOptions` with agent-specific security
    /// adaptations where the upstream agent lacks a full-access or permissions option,
    /// using each agent's own native terminology.
    pub fn augment_config_options(
        self,
        options: &mut Vec<AcpConfigOption>,
        perms: &praxis_config::config::Permissions,
    ) {
        for opt in options.iter_mut() {
            normalize_config_option(opt);
        }
        if self == Self::Agy {
            if let Some(mode_opt) = options.iter_mut().find(|opt| {
                opt.category.as_deref() == Some("mode") || opt.id.eq_ignore_ascii_case("mode")
            }) {
                let has_full = mode_opt.options.iter().any(|c| {
                    matches!(
                        c.value.as_str(),
                        AGY_FULL_ACCESS_MODE_VALUE | "bypass" | "full-access" | "agent-full-access"
                    )
                });
                if !has_full {
                    mode_opt.options.push(AcpConfigChoice {
                        value: AGY_FULL_ACCESS_MODE_VALUE.to_owned(),
                        name: "Skip Permissions".to_owned(),
                        description: Some(
                            "Run Antigravity in Auto and auto-approve all remaining permission prompts."
                                .to_owned(),
                        ),
                    });
                }
                if perms.sandbox == praxis_config::config::SandboxMode::Off {
                    mode_opt.current_value = AGY_FULL_ACCESS_MODE_VALUE.to_owned();
                }
            }
            return;
        }

        if !Self::has_native_security_option(options)
            && !options
                .iter()
                .any(|opt| opt.id == PRAXIS_PERMISSIONS_CONFIG_ID)
        {
            let preset = perms.preset().unwrap_or("low");
            let (name, current_value, choices) = match self {
                Self::OpenCode | Self::Kilo => {
                    let cur = match preset {
                        "full-access" => "allow",
                        "auto" => "auto",
                        "read-only" => "deny",
                        _ => "ask",
                    };
                    (
                        "Permission",
                        cur,
                        vec![
                            AcpConfigChoice {
                                value: "allow".to_owned(),
                                name: "Allow All".to_owned(),
                                description: Some(
                                    "Automatically approve all tool permission requests."
                                        .to_owned(),
                                ),
                            },
                            AcpConfigChoice {
                                value: "auto".to_owned(),
                                name: "Auto".to_owned(),
                                description: Some(
                                    "Auto-approve routine tool permission requests.".to_owned(),
                                ),
                            },
                            AcpConfigChoice {
                                value: "ask".to_owned(),
                                name: "Ask".to_owned(),
                                description: Some(
                                    "Prompt for approval when the agent requests permission."
                                        .to_owned(),
                                ),
                            },
                            AcpConfigChoice {
                                value: "deny".to_owned(),
                                name: "Read-only".to_owned(),
                                description: Some(
                                    "Switch to Plan mode and keep manual approval required."
                                        .to_owned(),
                                ),
                            },
                        ],
                    )
                }
                Self::Kimi => {
                    let cur = match preset {
                        "full-access" => "yolo",
                        "auto" => "auto",
                        "read-only" => "read-only",
                        _ => "ask",
                    };
                    (
                        "Permission Mode",
                        cur,
                        vec![
                            AcpConfigChoice {
                                value: "yolo".to_owned(),
                                name: "YOLO".to_owned(),
                                description: Some(
                                    "Auto-approve all tool permission requests from Kimi Code."
                                        .to_owned(),
                                ),
                            },
                            AcpConfigChoice {
                                value: "auto".to_owned(),
                                name: "Auto".to_owned(),
                                description: Some(
                                    "Auto-approve routine tool calls from Kimi Code.".to_owned(),
                                ),
                            },
                            AcpConfigChoice {
                                value: "ask".to_owned(),
                                name: "Always Ask".to_owned(),
                                description: Some(
                                    "Prompt before tool executions and file edits.".to_owned(),
                                ),
                            },
                            AcpConfigChoice {
                                value: "read-only".to_owned(),
                                name: "Read-only".to_owned(),
                                description: Some(
                                    "Do not auto-approve; keep interactive approval required."
                                        .to_owned(),
                                ),
                            },
                        ],
                    )
                }
                Self::FactoryDroid => {
                    let cur = match preset {
                        "full-access" => "skip-permissions-unsafe",
                        "auto" => "auto-high",
                        "read-only" => "read-only",
                        _ => "normal",
                    };
                    (
                        "Autonomy",
                        cur,
                        vec![
                            AcpConfigChoice {
                                value: "skip-permissions-unsafe".to_owned(),
                                name: "Skip Permissions".to_owned(),
                                description: Some(
                                    "Run Droid without permission prompts (equivalent to --skip-permissions-unsafe)."
                                        .to_owned(),
                                ),
                            },
                            AcpConfigChoice {
                                value: "auto-high".to_owned(),
                                name: "Auto High".to_owned(),
                                description: Some(
                                    "Auto-approve tool executions at high autonomy.".to_owned(),
                                ),
                            },
                            AcpConfigChoice {
                                value: "normal".to_owned(),
                                name: "Normal".to_owned(),
                                description: Some(
                                    "Prompt before tool executions and edits.".to_owned(),
                                ),
                            },
                            AcpConfigChoice {
                                value: "read-only".to_owned(),
                                name: "Read-only".to_owned(),
                                description: Some(
                                    "Keep manual approval required for all actions.".to_owned(),
                                ),
                            },
                        ],
                    )
                }
                Self::Cursor | Self::Trae => {
                    let cur = match preset {
                        "full-access" => "yolo",
                        "auto" => "auto",
                        "read-only" => "read-only",
                        _ => "ask",
                    };
                    (
                        "Permissions",
                        cur,
                        vec![
                            AcpConfigChoice {
                                value: "yolo".to_owned(),
                                name: "Auto-Run".to_owned(),
                                description: Some(
                                    "Automatically approve all tool and shell permission prompts."
                                        .to_owned(),
                                ),
                            },
                            AcpConfigChoice {
                                value: "auto".to_owned(),
                                name: "Auto".to_owned(),
                                description: Some(
                                    "Auto-approve routine tool permission requests.".to_owned(),
                                ),
                            },
                            AcpConfigChoice {
                                value: "ask".to_owned(),
                                name: "Ask".to_owned(),
                                description: Some(
                                    "Prompt before running tools and edits.".to_owned(),
                                ),
                            },
                            AcpConfigChoice {
                                value: "read-only".to_owned(),
                                name: "Read-only".to_owned(),
                                description: Some(
                                    "Switch to Plan/Ask mode when supported and require manual approval."
                                        .to_owned(),
                                ),
                            },
                        ],
                    )
                }
                Self::Kiro => {
                    let cur = match preset {
                        "full-access" => "trust-all",
                        "auto" => "auto",
                        "read-only" => "read-only",
                        _ => "ask",
                    };
                    (
                        "Tool Trust",
                        cur,
                        vec![
                            AcpConfigChoice {
                                value: "trust-all".to_owned(),
                                name: "Trust All".to_owned(),
                                description: Some(
                                    "Trust all Kiro tool invocations without prompting (--trust-all-tools)."
                                        .to_owned(),
                                ),
                            },
                            AcpConfigChoice {
                                value: "auto".to_owned(),
                                name: "Auto".to_owned(),
                                description: Some(
                                    "Auto-approve routine Kiro tool requests.".to_owned(),
                                ),
                            },
                            AcpConfigChoice {
                                value: "ask".to_owned(),
                                name: "Ask".to_owned(),
                                description: Some(
                                    "Prompt before executing untrusted tools.".to_owned(),
                                ),
                            },
                            AcpConfigChoice {
                                value: "read-only".to_owned(),
                                name: "Read-only".to_owned(),
                                description: Some(
                                    "Keep manual approval required for all actions.".to_owned(),
                                ),
                            },
                        ],
                    )
                }
                Self::Cline => {
                    let cur = match preset {
                        "full-access" => "yolo",
                        "auto" => "auto",
                        "read-only" => "plan",
                        _ => "ask",
                    };
                    (
                        "Auto-Approve",
                        cur,
                        vec![
                            AcpConfigChoice {
                                value: "yolo".to_owned(),
                                name: "Auto-Approve All".to_owned(),
                                description: Some(
                                    "Auto-approve all Cline file edits and command requests."
                                        .to_owned(),
                                ),
                            },
                            AcpConfigChoice {
                                value: "auto".to_owned(),
                                name: "Auto".to_owned(),
                                description: Some(
                                    "Auto-approve routine tool requests in Act mode.".to_owned(),
                                ),
                            },
                            AcpConfigChoice {
                                value: "ask".to_owned(),
                                name: "Ask".to_owned(),
                                description: Some(
                                    "Prompt for approval before tool actions.".to_owned(),
                                ),
                            },
                            AcpConfigChoice {
                                value: "plan".to_owned(),
                                name: "Plan Only".to_owned(),
                                description: Some(
                                    "Switch to Plan mode and keep manual approval required."
                                        .to_owned(),
                                ),
                            },
                        ],
                    )
                }
                _ => (
                    "Permissions",
                    preset,
                    vec![
                        AcpConfigChoice {
                            value: "full-access".to_owned(),
                            name: "Full Access".to_owned(),
                            description: Some(
                                "Auto-approve all permission requests without prompting."
                                    .to_owned(),
                            ),
                        },
                        AcpConfigChoice {
                            value: "auto".to_owned(),
                            name: "Auto".to_owned(),
                            description: Some(
                                "Auto-approve permission requests from this agent.".to_owned(),
                            ),
                        },
                        AcpConfigChoice {
                            value: "low".to_owned(),
                            name: "Low permissions".to_owned(),
                            description: Some(
                                "Prompt for approval when the agent requests permission."
                                    .to_owned(),
                            ),
                        },
                        AcpConfigChoice {
                            value: "read-only".to_owned(),
                            name: "Read-only".to_owned(),
                            description: Some(
                                "Do not auto-approve; keep interactive approval required."
                                    .to_owned(),
                            ),
                        },
                    ],
                ),
            };
            options.push(AcpConfigOption {
                id: PRAXIS_PERMISSIONS_CONFIG_ID.to_owned(),
                name: name.to_owned(),
                description: Some(
                    "Control how Praxis handles tool permission requests from this ACP agent."
                        .to_owned(),
                ),
                category: Some("permissions".to_owned()),
                current_value: current_value.to_owned(),
                options: choices,
            });
        }
    }

    /// Companion config updates that should run alongside a native option switch to
    /// preserve provider invariants (e.g. Copilot `mode` <-> `allow_all` sync,
    /// matching Paseo's `CopilotACPAgentClient`).
    pub fn companion_updates_on_option_change(
        self,
        opt_id: &str,
        opt_category: Option<&str>,
        value: &str,
        options: &[AcpConfigOption],
    ) -> Vec<(String, String)> {
        if self != Self::Copilot {
            return Vec::new();
        }
        let low = value.to_ascii_lowercase();
        let is_perm_opt = opt_category == Some("permissions")
            || opt_id.eq_ignore_ascii_case("allow_all")
            || opt_id.eq_ignore_ascii_case("permissions");
        let is_mode_opt = opt_category == Some("mode") || opt_id.eq_ignore_ascii_case("mode");

        if is_mode_opt {
            let Some(allow_opt) = options
                .iter()
                .find(|o| o.id.eq_ignore_ascii_case("allow_all"))
            else {
                return Vec::new();
            };
            if (low.ends_with("#plan")
                || low == "plan"
                || low.ends_with("#agent")
                || low == "agent")
                && !allow_opt.current_value.eq_ignore_ascii_case("off")
                && let Some(off) = allow_opt
                    .options
                    .iter()
                    .find(|c| c.value.eq_ignore_ascii_case("off"))
            {
                return vec![(allow_opt.id.clone(), off.value.clone())];
            }
            if (low.ends_with("#autopilot") || low == "autopilot")
                && !allow_opt.current_value.eq_ignore_ascii_case("on")
                && let Some(on) = allow_opt
                    .options
                    .iter()
                    .find(|c| c.value.eq_ignore_ascii_case("on"))
            {
                return vec![(allow_opt.id.clone(), on.value.clone())];
            }
        } else if is_perm_opt && low == "on" {
            let Some(mode_opt) = options.iter().find(|o| {
                o.category.as_deref() == Some("mode") || o.id.eq_ignore_ascii_case("mode")
            }) else {
                return Vec::new();
            };
            let cur_mode = mode_opt.current_value.to_ascii_lowercase();
            if (cur_mode.ends_with("#plan") || cur_mode == "plan")
                && let Some(agent_choice) = mode_opt.options.iter().find(|c| {
                    let v = c.value.to_ascii_lowercase();
                    v.ends_with("#agent") || v == "agent"
                })
            {
                return vec![(mode_opt.id.clone(), agent_choice.value.clone())];
            }
        }
        Vec::new()
    }

    /// Map a Praxis permission preset (`read-only`, `low`, `auto`, `full-access`)
    /// to the agent's native `(config_id, value)` option when advertised.
    pub fn map_praxis_preset(
        self,
        preset: &str,
        options: &[AcpConfigOption],
    ) -> Option<(String, String)> {
        if let Some(perm_opt) = options.iter().find(|opt| {
            opt.id != PRAXIS_PERMISSIONS_CONFIG_ID
                && (opt.category.as_deref() == Some("permissions")
                    || opt.id.eq_ignore_ascii_case("permissions")
                    || opt.id.eq_ignore_ascii_case("allow_all")
                    || opt.id.eq_ignore_ascii_case("approval_mode")
                    || opt.id.eq_ignore_ascii_case("autonomy"))
        }) {
            let candidates: &[&str] = match (self, preset) {
                (Self::Copilot, "full-access") => &["on"],
                (Self::Copilot, "auto") => &["auto"],
                (Self::Copilot, "low" | "read-only") => &["off"],
                (Self::Gemini | Self::Qwen, "full-access") => &["yolo"],
                (Self::Gemini | Self::Qwen, "auto") => &["auto_edit", "auto-edit"],
                (Self::Gemini | Self::Qwen, "low") => &["default"],
                (Self::Gemini | Self::Qwen, "read-only") => &["plan"],
                (Self::FactoryDroid, "full-access") => {
                    &["skip-permissions-unsafe", "high", "auto-high"]
                }
                (Self::FactoryDroid, "auto") => &["auto-high", "high", "auto-medium", "medium"],
                (Self::FactoryDroid, "low") => &["default", "normal", "low", "off"],
                (Self::FactoryDroid, "read-only") => &["read-only", "off"],
                (Self::Pi, "full-access") => &["full-access", "yolo", "allow", "bypass", "on"],
                (Self::Pi, "auto") => &["auto", "auto-edit", "auto_edit"],
                (Self::Pi, "low") => &["default", "ask", "normal", "off"],
                (Self::Pi, "read-only") => &["read-only", "plan", "deny", "off"],
                (_, "full-access") => &[
                    "full-access",
                    "on",
                    "yolo",
                    "allow",
                    "bypass",
                    "trust-all",
                    "skip-permissions-unsafe",
                ],
                (_, "auto") => &["auto", "auto_edit", "auto-edit", "auto-high"],
                (_, "low") => &["default", "off", "ask", "normal"],
                (_, "read-only") => &["read-only", "plan", "off"],
                _ => &[],
            };
            for wanted in candidates {
                if let Some(choice) = perm_opt
                    .options
                    .iter()
                    .find(|c| c.value.eq_ignore_ascii_case(wanted))
                {
                    return Some((perm_opt.id.clone(), choice.value.clone()));
                }
            }
        }

        let mode_opt = options.iter().find(|opt| {
            opt.category.as_deref() == Some("mode") || opt.id.eq_ignore_ascii_case("mode")
        })?;

        let candidates: &[&str] = match (self, preset) {
            (Self::Codex, "read-only") => &["read-only"],
            (Self::Codex, "low") => &["workspace-write", "default"],
            (Self::Codex, "auto") => &["agent", "auto"],
            (Self::Codex, "full-access") => &["agent-full-access", "full-access"],

            (Self::Claude, "read-only") => &["plan"],
            (Self::Claude, "low") => &["default"],
            (Self::Claude, "auto") => &["auto", "acceptEdits"],
            (Self::Claude, "full-access") => &["bypassPermissions", "bypass"],

            (Self::CommandCode, "read-only") => &["plan"],
            (Self::CommandCode, "low") => &["default"],
            (Self::CommandCode, "auto") => &["dont-ask", "auto-accept"],
            (Self::CommandCode, "full-access") => &["bypass"],

            (Self::Agy, "read-only") => &["plan"],
            (Self::Agy, "low") => &["default"],
            (Self::Agy, "auto") => &["auto", "accept-edits"],
            (Self::Agy, "full-access") => &["auto"],

            (Self::Gemini | Self::Qwen, "read-only") => &["plan"],
            (Self::Gemini | Self::Qwen, "low") => &["default"],
            (Self::Gemini | Self::Qwen, "auto") => &["auto_edit", "auto-edit", "auto"],
            (Self::Gemini | Self::Qwen, "full-access") => &["yolo"],

            (Self::Goose, "read-only") => &["chat", "approve"],
            (Self::Goose, "low") => &["approve"],
            (Self::Goose, "auto") => &["smart_approve", "smart-approve", "auto"],
            (Self::Goose, "full-access") => &["auto"],

            (Self::Cline, "read-only") => &["plan"],
            (Self::Cline, "low") => &["act", "default"],
            (Self::Cline, "auto") => &["dontAsk", "act"],
            (Self::Cline, "full-access") => &["bypassPermissions", "yolo", "act"],

            (Self::FactoryDroid, "read-only") => &["plan", "read-only", "off"],
            (Self::FactoryDroid, "low") => &["default", "normal", "low"],
            (Self::FactoryDroid, "auto") => &["auto-high", "high", "auto-medium", "medium"],
            (Self::FactoryDroid, "full-access") => {
                &["skip-permissions-unsafe", "auto-high", "high"]
            }

            (Self::Cursor, "read-only") => &["plan", "ask"],
            (Self::Cursor, "low" | "auto" | "full-access") => &["agent"],

            (Self::OpenCode | Self::Kilo, "read-only") => &["plan"],
            (Self::OpenCode | Self::Kilo, "low" | "auto" | "full-access") => &["build", "general"],

            (Self::Pi, "read-only") => &["read-only", "plan", "ask"],
            (Self::Pi, "low") => &["default", "normal", "ask", "build", "code"],
            (Self::Pi, "auto") => &["auto", "auto-edit", "auto_edit", "build", "code"],
            (Self::Pi, "full-access") => &[
                "full-access",
                "yolo",
                "bypass",
                "bypassPermissions",
                "build",
                "code",
            ],

            (Self::Kimi, "read-only") => &["plan", "read-only"],
            (Self::Kimi, "low") => &["default", "manual"],
            (Self::Kimi, "auto") => &["auto"],
            (Self::Kimi, "full-access") => &["yolo", "auto"],

            (_, "read-only") => &["read-only", "plan"],
            (_, "low") => &["default", "workspace-write", "manual", "approve", "build"],
            (_, "auto") => &[
                "auto",
                "agent",
                "dont-ask",
                "dontAsk",
                "accept-edits",
                "acceptEdits",
                "auto_edit",
                "auto-edit",
                "smart_approve",
                "smart-approve",
            ],
            (_, "full-access") => &[
                "agent-full-access",
                "bypassPermissions",
                "bypass",
                "yolo",
                "full-access",
                "skip-permissions-unsafe",
                "trust-all",
            ],
            _ => &[],
        };

        for wanted in candidates {
            if let Some(choice) = mode_opt
                .options
                .iter()
                .find(|c| c.value.eq_ignore_ascii_case(wanted))
            {
                return Some((mode_opt.id.clone(), choice.value.clone()));
            }
        }
        None
    }

    /// When a user switches a native agent security/mode option directly via `set_acp_config`,
    /// return the corresponding Praxis permission preset to keep Praxis's
    /// `session/request_permission` handling aligned with the agent's security level.
    pub fn sync_praxis_preset_from_option(
        self,
        opt_id: &str,
        opt_category: Option<&str>,
        value: &str,
    ) -> Option<&'static str> {
        let low = value.to_ascii_lowercase();
        let is_perm_opt = opt_category == Some("permissions")
            || opt_id.eq_ignore_ascii_case("permissions")
            || opt_id.eq_ignore_ascii_case("allow_all")
            || opt_id.eq_ignore_ascii_case("approval_mode")
            || opt_id.eq_ignore_ascii_case("autonomy");
        let is_mode_opt = opt_category == Some("mode") || opt_id.eq_ignore_ascii_case("mode");
        if !is_perm_opt && !is_mode_opt {
            return None;
        }
        match self {
            Self::OpenCode | Self::Kilo | Self::Cursor if is_mode_opt => match low.as_str() {
                "plan" | "ask" | "read-only" => Some("read-only"),
                "build" | "general" | "agent" | "code" => Some("low"),
                _ => None,
            },
            Self::Copilot if is_perm_opt => match low.as_str() {
                "on" => Some("full-access"),
                "auto" => Some("auto"),
                "off" => Some("low"),
                _ => None,
            },
            Self::Copilot if is_mode_opt => {
                if low.ends_with("#autopilot") || low == "autopilot" {
                    Some("full-access")
                } else if low.ends_with("#plan") || low == "plan" {
                    Some("read-only")
                } else if low.ends_with("#agent") || low == "agent" {
                    Some("low")
                } else {
                    None
                }
            }
            Self::Agy if is_mode_opt => match low.as_str() {
                "plan" => Some("read-only"),
                "default" | "accept-edits" | "auto" => Some("low"),
                _ => None,
            },
            Self::Goose if is_mode_opt => match low.as_str() {
                "auto" => Some("full-access"),
                "smart_approve" | "smart-approve" => Some("auto"),
                "approve" => Some("low"),
                "chat" => Some("read-only"),
                _ => None,
            },
            Self::Pi => match low.as_str() {
                "full-access" | "yolo" | "bypass" | "bypasspermissions" | "allow" | "on" => {
                    Some("full-access")
                }
                "auto" | "auto-edit" | "auto_edit" => Some("auto"),
                "read-only" | "plan" | "deny" => Some("read-only"),
                "default" | "normal" | "ask" | "off" => Some("low"),
                _ => None,
            },
            _ => match low.as_str() {
                "agent-full-access"
                | "bypass"
                | "bypasspermissions"
                | "yolo"
                | "full-access"
                | "allow"
                | "skip-permissions-unsafe"
                | "trust-all"
                | "on" => Some("full-access"),
                "agent" | "auto" | "dont-ask" | "dontask" | "auto_edit" | "auto-edit"
                | "auto-high" | "auto-medium" => Some("auto"),
                "read-only" | "plan" | "deny" => Some("read-only"),
                "workspace-write" | "default" | "accept-edits" | "acceptedits" | "auto-accept"
                | "normal" | "off" => Some("low"),
                _ => None,
            },
        }
    }

    /// Whether `value` for `opt` maps back to `preset`, so reconnecting does not
    /// overwrite a distinct native mode (e.g. AGY `auto` / `accept-edits`) with a
    /// many-to-one reverse mapping.
    pub fn option_matches_preset(self, opt: &AcpConfigOption, value: &str, preset: &str) -> bool {
        !value.is_empty()
            && (opt.options.is_empty() || opt.options.iter().any(|c| c.value == value))
            && self.sync_praxis_preset_from_option(&opt.id, opt.category.as_deref(), value)
                == Some(preset)
    }
}

/// True when an ACP `session/request_permission` carries multiple `allow_*`
/// options of the same kind (for example, an interactive plan-exit chooser with
/// two `allow_once` choices). Auto-approve must never swallow chooser prompts.
pub fn is_chooser_permission_request(options: &[AcpPermissionOption]) -> bool {
    let mut seen_allow_once = false;
    let mut seen_allow_always = false;
    for opt in options {
        match opt.kind.as_str() {
            "allow_once" => {
                if seen_allow_once {
                    return true;
                }
                seen_allow_once = true;
            }
            "allow_always" => {
                if seen_allow_always {
                    return true;
                }
                seen_allow_always = true;
            }
            _ => {}
        }
    }
    false
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpPlanStep {
    pub content: String,
    pub status: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpSubagentChild {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpSubagentInfo {
    /// Provider family ("codex", "agy", "claude", "acp").
    pub provider: String,
    /// Action kind ("spawn", "wait", "send", "close", "resume", "manage", "swarm").
    pub action: String,
    /// Human-readable role or agent label (e.g. "Cargo Version Checker (research)").
    pub label: String,
    /// Task prompt / brief / message handed to the subagent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// Model override reported for the subagent, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Reasoning effort reported for the subagent, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    /// Child agent/thread IDs and their latest reported status/messages.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<AcpSubagentChild>,
}

impl AcpSubagentInfo {
    /// Concise single-line command label for TUI and timeline summaries.
    pub fn summary_command(&self) -> String {
        let mut head = format!("[{}:{}] {}", self.provider, self.action, self.label);
        match (self.model.as_deref(), self.reasoning_effort.as_deref()) {
            (Some(m), Some(e)) => head.push_str(&format!(" ({m} · {e})")),
            (Some(m), None) => head.push_str(&format!(" ({m})")),
            (None, Some(e)) => head.push_str(&format!(" ({e})")),
            (None, None) => {}
        }
        if let Some(prompt) = self.prompt.as_deref() {
            let one_line = prompt.lines().next().unwrap_or("").trim();
            if !one_line.is_empty() {
                let preview: String = one_line.chars().take(100).collect();
                let ellipsis = if one_line.chars().count() > 100 {
                    "…"
                } else {
                    ""
                };
                head.push_str(&format!(" — {preview}{ellipsis}"));
            }
        } else if !self.agents.is_empty() {
            let ids: Vec<String> = self
                .agents
                .iter()
                .map(|a| a.id.chars().take(8).collect())
                .collect();
            head.push_str(&format!(" ({})", ids.join(", ")));
        }
        head
    }

    /// Readable fallback output when the ACP agent puts subagent results in
    /// `rawInput.agentsStates` or `rawOutput` instead of `ToolCall.content`.
    pub fn format_output(&self) -> Option<String> {
        let mut lines = Vec::new();
        for child in &self.agents {
            let short_id: String = child.id.chars().take(12).collect();
            match (child.status.as_deref(), child.message.as_deref()) {
                (Some(st), Some(msg)) => lines.push(format!("[{short_id}] {st}: {msg}")),
                (None, Some(msg)) => lines.push(format!("[{short_id}] {msg}")),
                (Some(st), None) => lines.push(format!("[{short_id}] {st}")),
                (None, None) => lines.push(format!("[{short_id}]")),
            }
        }
        (!lines.is_empty()).then(|| lines.join("\n"))
    }

    /// True if any child agent reported a terminal failure state.
    pub fn any_child_failed(&self) -> bool {
        self.agents.iter().any(|child| {
            child
                .status
                .as_deref()
                .map(|s| {
                    matches!(
                        s.to_ascii_lowercase().as_str(),
                        "failed" | "error" | "errored"
                    )
                })
                .unwrap_or(false)
        })
    }

    /// First non-empty message from a failed child agent, if any.
    pub fn first_failure_message(&self) -> Option<String> {
        self.agents.iter().find_map(|child| {
            let failed = child
                .status
                .as_deref()
                .map(|s| {
                    matches!(
                        s.to_ascii_lowercase().as_str(),
                        "failed" | "error" | "errored"
                    )
                })
                .unwrap_or(false);
            if failed {
                child.message.clone().or_else(|| {
                    Some(format!(
                        "Subagent {} failed",
                        child.id.chars().take(12).collect::<String>()
                    ))
                })
            } else {
                None
            }
        })
    }
}

fn non_empty_str<'a>(val: &'a serde_json::Value, keys: &[&str]) -> Option<&'a str> {
    let obj = val.as_object()?;
    for key in keys {
        if let Some(s) = obj.get(*key).and_then(|v| v.as_str()) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
    }
    None
}

/// Extract structured subagent metadata from an ACP tool call, prioritizing
/// Codex (`spawnAgent` / `wait` / `sendInput` / `closeAgent` / `resumeAgent`)
/// and Antigravity (`invoke_subagent` / `send_message` / `manage_subagents` / `swarm`),
/// plus Claude/Command Code `Task`/`Agent` subagent calls.
pub fn extract_acp_subagent(
    agent_kind: AcpAgentKind,
    title: &str,
    raw_input: Option<&serde_json::Value>,
    raw_output: Option<&serde_json::Value>,
    output: Option<&str>,
) -> Option<AcpSubagentInfo> {
    let title_trimmed = title.trim();
    let title_low = title_trimmed.to_ascii_lowercase();
    let norm_tool = title_low.strip_prefix("run ").unwrap_or(&title_low).trim();

    // 1. Codex collab subagent calls (`spawnAgent`, `wait`, `sendInput`, `closeAgent`, `resumeAgent`)
    let has_codex_collab_shape = raw_input.and_then(|v| v.as_object()).is_some_and(|obj| {
        obj.contains_key("senderThreadId")
            || obj.contains_key("receiverThreadIds")
            || obj.contains_key("agentsStates")
    });
    let codex_action = match norm_tool {
        "spawnagent" | "spawn_agent" => Some("spawn"),
        "wait" | "waitagent" | "wait_agent"
            if agent_kind == AcpAgentKind::Codex || has_codex_collab_shape =>
        {
            Some("wait")
        }
        "sendinput" | "send_input"
            if agent_kind == AcpAgentKind::Codex || has_codex_collab_shape =>
        {
            Some("send")
        }
        "closeagent" | "close_agent" => Some("close"),
        "resumeagent" | "resume_agent" => Some("resume"),
        _ if has_codex_collab_shape => Some("spawn"),
        _ => None,
    };
    if let Some(action) = codex_action {
        let mut agents: Vec<AcpSubagentChild> = Vec::new();
        if let Some(obj) = raw_input.and_then(|v| v.as_object()) {
            let states = obj.get("agentsStates").and_then(|v| v.as_object());
            if let Some(ids) = obj.get("receiverThreadIds").and_then(|v| v.as_array()) {
                for id_val in ids {
                    let Some(id) = id_val.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                        continue;
                    };
                    let state_obj = states.and_then(|m| m.get(id)).and_then(|v| v.as_object());
                    let status = state_obj
                        .and_then(|s| s.get("status"))
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    let message = state_obj
                        .and_then(|s| s.get("message"))
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    agents.push(AcpSubagentChild {
                        id: id.to_owned(),
                        status,
                        message,
                    });
                }
            }
            if let Some(states) = states {
                for (id, st_val) in states {
                    if agents.iter().any(|a| a.id == *id) {
                        continue;
                    }
                    let state_obj = st_val.as_object();
                    let status = state_obj
                        .and_then(|s| s.get("status"))
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    let message = state_obj
                        .and_then(|s| s.get("message"))
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    agents.push(AcpSubagentChild {
                        id: id.clone(),
                        status,
                        message,
                    });
                }
            }
        }
        let prompt = raw_input
            .and_then(|v| non_empty_str(v, &["prompt", "message", "input"]))
            .map(str::to_owned);
        let model = raw_input
            .and_then(|v| non_empty_str(v, &["model"]))
            .map(str::to_owned);
        let reasoning_effort = raw_input
            .and_then(|v| non_empty_str(v, &["reasoningEffort", "reasoning_effort"]))
            .map(str::to_owned);
        let role = raw_input.and_then(|v| non_empty_str(v, &["nickname", "role", "agent_type"]));
        let label = match (action, role) {
            (_, Some(r)) => r.to_owned(),
            ("spawn", None) => "Codex Subagent".to_owned(),
            ("wait", None) if agents.len() > 1 => format!("Wait {} Subagents", agents.len()),
            ("wait", None) => "Wait Subagent".to_owned(),
            ("send", None) => "Send to Subagent".to_owned(),
            ("close", None) => "Close Subagent".to_owned(),
            ("resume", None) => "Resume Subagent".to_owned(),
            _ => "Codex Subagent".to_owned(),
        };
        return Some(AcpSubagentInfo {
            provider: "codex".to_owned(),
            action: action.to_owned(),
            label,
            prompt,
            model,
            reasoning_effort,
            agents,
        });
    }

    // 2. Antigravity (`agy`) subagent & swarm tools
    let is_agy_subagent = agent_kind == AcpAgentKind::Agy
        && matches!(
            norm_tool,
            "invoke_subagent" | "send_message" | "manage_subagents" | "define_subagent" | "swarm"
        );
    if is_agy_subagent {
        let action = match norm_tool {
            "invoke_subagent" => "spawn",
            "send_message" => "send",
            "manage_subagents" => "manage",
            "define_subagent" => "define",
            "swarm" => "swarm",
            _ => "spawn",
        };
        let mut agents: Vec<AcpSubagentChild> = Vec::new();
        if let Some(conv_id) =
            raw_output.and_then(|v| non_empty_str(v, &["conversationId", "conversation_id", "id"]))
        {
            agents.push(AcpSubagentChild {
                id: conv_id.to_owned(),
                status: None,
                message: None,
            });
        }
        if let Some(recipient) =
            raw_input.and_then(|v| non_empty_str(v, &["Recipient", "recipient"]))
            && !agents.iter().any(|a| a.id == recipient)
        {
            agents.push(AcpSubagentChild {
                id: recipient.to_owned(),
                status: None,
                message: None,
            });
        }
        if let Some(ids) = raw_input
            .and_then(|v| v.as_object())
            .and_then(|o| {
                o.get("ConversationIds")
                    .or_else(|| o.get("conversation_ids"))
            })
            .and_then(|v| v.as_array())
        {
            for id in ids
                .iter()
                .filter_map(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if !agents.iter().any(|a| a.id == id) {
                    agents.push(AcpSubagentChild {
                        id: id.to_owned(),
                        status: None,
                        message: None,
                    });
                }
            }
        }
        let role = raw_input.and_then(|v| non_empty_str(v, &["Role", "role", "Name", "name"]));
        let type_name = raw_input.and_then(|v| non_empty_str(v, &["TypeName", "type_name"]));
        let swarm_act = raw_input.and_then(|v| non_empty_str(v, &["action", "Action"]));
        let label = match norm_tool {
            "invoke_subagent" => match (role, type_name) {
                (Some(r), Some(t)) => format!("{r} ({t})"),
                (Some(r), None) => r.to_owned(),
                (None, Some(t)) => format!("Subagent ({t})"),
                (None, None) => "AGY Subagent".to_owned(),
            },
            "send_message" => "Message Subagent".to_owned(),
            "manage_subagents" => match swarm_act {
                Some(a) => format!("Manage Subagents ({a})"),
                None => "Manage Subagents".to_owned(),
            },
            "define_subagent" => match role {
                Some(n) => format!("Define Subagent ({n})"),
                None => "Define Subagent".to_owned(),
            },
            "swarm" => match (swarm_act, role) {
                (Some(a), Some(n)) => format!("Swarm {a}: {n}"),
                (Some(a), None) => format!("Swarm {a}"),
                _ => "Swarm".to_owned(),
            },
            _ => "AGY Subagent".to_owned(),
        };
        let prompt = raw_input
            .and_then(|v| {
                non_empty_str(
                    v,
                    &[
                        "Prompt",
                        "prompt",
                        "Message",
                        "message",
                        "brief",
                        "Description",
                    ],
                )
            })
            .map(str::to_owned);
        let model = raw_input
            .and_then(|v| non_empty_str(v, &["Model", "model"]))
            .filter(|m| !m.eq_ignore_ascii_case("inherit"))
            .map(str::to_owned);
        // If AGY returned a conversationId inside plain-text output, attach it too.
        if agents.is_empty()
            && let Some(out) = output
            && let Ok(parsed) = serde_json::from_str::<serde_json::Value>(out.trim())
            && let Some(conv_id) = non_empty_str(&parsed, &["conversationId", "conversation_id"])
        {
            agents.push(AcpSubagentChild {
                id: conv_id.to_owned(),
                status: None,
                message: None,
            });
        }
        return Some(AcpSubagentInfo {
            provider: "agy".to_owned(),
            action: action.to_owned(),
            label,
            prompt,
            model,
            reasoning_effort: None,
            agents,
        });
    }

    // 3. Claude / Command Code / OpenCode / Pi `Agent` / `Task` / `Subagent` calls
    let has_subagent_type = raw_input
        .and_then(|v| non_empty_str(v, &["subagent_type", "subagentType"]))
        .is_some();
    let is_delegation_tool = matches!(
        norm_tool,
        "agent" | "task" | "subagent" | "delegate" | "spawn_subagent"
    ) || norm_tool.starts_with("task:")
        || norm_tool.starts_with("subagent:");
    let has_delegation_payload = raw_input.is_some_and(|v| {
        non_empty_str(
            v,
            &[
                "prompt",
                "task",
                "instruction",
                "description",
                "agent",
                "subagent",
            ],
        )
        .is_some()
            || v.get("tasks")
                .and_then(|t| t.as_array())
                .is_some_and(|a| !a.is_empty())
            || v.get("chain")
                .and_then(|t| t.as_array())
                .is_some_and(|a| !a.is_empty())
    });
    if has_subagent_type || (is_delegation_tool && has_delegation_payload) {
        let desc = raw_input.and_then(|v| non_empty_str(v, &["description", "title"]));
        let sub_type = raw_input.and_then(|v| {
            non_empty_str(
                v,
                &["subagent_type", "subagentType", "subagent", "agent", "role"],
            )
        });
        let first_list_item = raw_input.and_then(|v| {
            v.get("tasks")
                .or_else(|| v.get("chain"))
                .and_then(|arr| arr.as_array())
                .and_then(|arr| arr.first())
        });
        let effective_sub_type = sub_type.or_else(|| {
            first_list_item.and_then(|item| non_empty_str(item, &["agent", "subagent", "role"]))
        });
        let label = match (desc, effective_sub_type) {
            (Some(d), Some(t)) => format!("{d} ({t})"),
            (Some(d), None) => d.to_owned(),
            (None, Some(t)) => format!("Subagent ({t})"),
            (None, None) => "Subagent".to_owned(),
        };
        let prompt = raw_input
            .and_then(|v| non_empty_str(v, &["prompt", "task", "instruction", "message"]))
            .or_else(|| {
                first_list_item
                    .and_then(|item| non_empty_str(item, &["prompt", "task", "instruction"]))
            })
            .map(str::to_owned);
        let model = raw_input
            .and_then(|v| non_empty_str(v, &["model"]))
            .map(str::to_owned);
        let reasoning_effort = raw_input
            .and_then(|v| {
                non_empty_str(
                    v,
                    &["reasoningEffort", "reasoning_effort", "thinking", "variant"],
                )
            })
            .map(str::to_owned);
        let mut agents = Vec::new();
        let mut push_child_id = |id: &str| {
            let trimmed = id.trim();
            if !trimmed.is_empty() && !agents.iter().any(|c: &AcpSubagentChild| c.id == trimmed) {
                agents.push(AcpSubagentChild {
                    id: trimmed.to_owned(),
                    status: None,
                    message: None,
                });
            }
        };
        if let Some(sid) =
            raw_input.and_then(|v| non_empty_str(v, &["session_id", "sessionId", "task_id"]))
        {
            push_child_id(sid);
        }
        if let Some(sid) =
            raw_output.and_then(|v| non_empty_str(v, &["session_id", "sessionId", "task_id", "id"]))
        {
            push_child_id(sid);
        }
        let action = if raw_input
            .and_then(|v| non_empty_str(v, &["session_id", "sessionId"]))
            .is_some()
        {
            "resume"
        } else {
            "spawn"
        };
        let provider = match agent_kind {
            AcpAgentKind::Claude => "claude",
            AcpAgentKind::CommandCode => "command-code",
            AcpAgentKind::OpenCode => "opencode",
            AcpAgentKind::Pi => "pi",
            _ => "acp",
        };
        return Some(AcpSubagentInfo {
            provider: provider.to_owned(),
            action: action.to_owned(),
            label,
            prompt,
            model,
            reasoning_effort,
            agents,
        });
    }

    None
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AcpToolEvent {
    pub id: String,
    pub title: Option<String>,
    pub kind: Option<String>,
    pub status: Option<String>,
    pub output: Option<String>,
    pub diff: Option<String>,
    pub paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_input: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_output: Option<serde_json::Value>,
    pub is_update: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpTurnUsage {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cached_read_tokens: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpPermissionOption {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub allows: bool,
}

pub struct AcpPermissionRequest {
    pub tool_call_id: String,
    pub title: String,
    pub kind: String,
    pub diff: Option<String>,
    pub paths: Vec<String>,
    pub raw_input: Option<serde_json::Value>,
    pub options: Vec<AcpPermissionOption>,
    pub respond: oneshot::Sender<AcpPermissionReply>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AcpPermissionReply {
    Selected(String),
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AcpStopReason {
    EndTurn,
    MaxTokens,
    MaxTurnRequests,
    Refusal,
    Unknown,
    Cancelled,
}

impl From<StopReason> for AcpStopReason {
    fn from(reason: StopReason) -> Self {
        match reason {
            StopReason::EndTurn => Self::EndTurn,
            StopReason::MaxTokens => Self::MaxTokens,
            StopReason::MaxTurnRequests => Self::MaxTurnRequests,
            StopReason::Refusal => Self::Refusal,
            StopReason::Cancelled => Self::Cancelled,
            _ => Self::Unknown,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AcpSlashCommand {
    pub name: String,
    pub description: String,
    pub hint: Option<String>,
}

pub struct AcpSteer {
    pub seq: i64,
    pub text: String,
    pub images: Vec<AcpImage>,
}

fn prompt_request(id: &SessionId, text: String, images: Vec<AcpImage>) -> PromptRequest {
    let mut blocks = Vec::with_capacity(1 + images.len());
    blocks.push(ContentBlock::Text(TextContent::new(text)));
    blocks.extend(
        images
            .into_iter()
            .map(|image| ContentBlock::Image(ImageContent::new(image.data, image.mime))),
    );
    PromptRequest::new(id.clone(), blocks)
}

pub enum AcpEvent {
    SteerReady,
    SteerResult(i64, std::result::Result<(), String>),
    TextDelta(String),
    Media {
        text: String,
        mime: String,
        data: String,
    },
    ThoughtDelta(String),
    ToolCall(AcpToolEvent),
    Plan(Vec<AcpPlanStep>),
    Commands(Vec<AcpSlashCommand>),
    Compaction {
        id: String,
        status: String,
    },
    ConfigOptions(Vec<AcpConfigOption>),
    ModeChanged(String),
    Usage {
        used: u64,
        size: u64,
        cost_usd: Option<f64>,
    },
    Title(String),
    Permission(AcpPermissionRequest),
    Disconnected(String),
}

enum AcpCommand {
    Prompt {
        text: String,
        images: Vec<AcpImage>,
        events_tx: mpsc::UnboundedSender<AcpEvent>,
        cancel_rx: oneshot::Receiver<()>,
        steers: mpsc::UnboundedReceiver<AcpSteer>,
        done_tx:
            oneshot::Sender<std::result::Result<(AcpStopReason, Option<AcpTurnUsage>), String>>,
    },
    SetConfigOption {
        config_id: String,
        value: String,
        done_tx: oneshot::Sender<std::result::Result<Vec<AcpConfigOption>, String>>,
    },
    Close {
        done_tx: oneshot::Sender<()>,
    },
}

struct InitResult {
    acp_session_id: String,
    load_session: bool,
    agent_name: Option<String>,
}

type AcpUsageSnapshot = (u64, u64, Option<f64>);

/// Persistent handle to a single live ACP agent process and session.
#[derive(Clone)]
pub struct AcpSessionHandle {
    pub timeouts: praxis_config::config::Timeouts,
    profile: String,
    acp_session_id: String,
    load_session: bool,
    agent_name: Option<String>,
    supports_steer: bool,
    config_options: Arc<Mutex<Vec<AcpConfigOption>>>,
    config_version: Arc<AtomicU64>,
    persisted_version: Arc<AtomicU64>,
    commands: Arc<Mutex<Option<Vec<AcpSlashCommand>>>>,
    last_usage: Arc<Mutex<Option<AcpUsageSnapshot>>>,
    last_cost_usd: Arc<Mutex<f64>>,
    alive: Arc<AtomicBool>,
    cmd_tx: mpsc::UnboundedSender<AcpCommand>,
    abort_handle: tokio::task::AbortHandle,
}

enum SessionOpen {
    New,
    Restore(String),
    Fork(String),
}

impl AcpSessionHandle {
    /// Restore an existing session via load or resume without silently starting over.
    pub async fn connect(
        spec: AcpLaunchSpec,
        resume_session_id: Option<String>,
    ) -> std::result::Result<Self, String> {
        Self::connect_with_cancel(spec, resume_session_id, None).await
    }

    /// Abort the handshake when the caller cancels the turn.
    pub(crate) async fn connect_with_cancel(
        spec: AcpLaunchSpec,
        resume_session_id: Option<String>,
        cancel: Option<praxis_execution::cancel::Cancellation>,
    ) -> std::result::Result<Self, String> {
        Self::connect_with_services(spec, resume_session_id, cancel, Arc::new(|| None)).await
    }

    pub async fn connect_with_services(
        spec: AcpLaunchSpec,
        resume_session_id: Option<String>,
        cancel: Option<praxis_execution::cancel::Cancellation>,
        permissions: AcpPermissions,
    ) -> std::result::Result<Self, String> {
        let open = resume_session_id.map_or(SessionOpen::New, SessionOpen::Restore);
        Self::open(spec, open, cancel, permissions).await
    }

    pub async fn fork_with_services(
        spec: AcpLaunchSpec,
        source: String,
        permissions: AcpPermissions,
    ) -> std::result::Result<Self, String> {
        Self::open(spec, SessionOpen::Fork(source), None, permissions).await
    }

    async fn open(
        spec: AcpLaunchSpec,
        open: SessionOpen,
        cancel: Option<praxis_execution::cancel::Cancellation>,
        permissions: AcpPermissions,
    ) -> std::result::Result<Self, String> {
        let resume_session_id = match &open {
            SessionOpen::Restore(id) => Some(id.clone()),
            _ => None,
        };
        let timeouts = spec.timeouts;
        let agent = spec.build_agent().map_err(|e| e.to_string())?;
        let profile = spec.profile.clone();
        let command = spec.command.clone();
        let profile_arc: Arc<str> = Arc::from(profile.as_str());
        let workspace = spec.workspace.clone();
        let inject_mcp =
            spec.inject_mcp && AcpAgentKind::detect(None, Some(&profile)).supports_mcp_servers();
        let mut acp_mcp_servers = if inject_mcp {
            build_acp_mcp_servers(&spec.mcp_servers)
        } else {
            Vec::new()
        };

        tracing::info!(
            profile = %profile,
            resume_session_id = ?resume_session_id,
            mcp_servers = acp_mcp_servers.len(),
            workspace = %workspace.display(),
            "spawning external ACP agent"
        );

        let (init_tx, init_rx) = oneshot::channel::<std::result::Result<InitResult, String>>();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<AcpCommand>();
        let active_tx: Arc<Mutex<Option<mpsc::UnboundedSender<AcpEvent>>>> =
            Arc::new(Mutex::new(None));
        let config_options: Arc<Mutex<Vec<AcpConfigOption>>> = Arc::new(Mutex::new(Vec::new()));
        let config_version = Arc::new(AtomicU64::new(0));
        let persisted_version = Arc::new(AtomicU64::new(0));
        let commands = Arc::new(Mutex::new(None));
        let last_usage: Arc<Mutex<Option<AcpUsageSnapshot>>> = Arc::new(Mutex::new(None));
        let pending_mode: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let active_tools: Arc<Mutex<HashMap<String, AcpToolEvent>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let alive = Arc::new(AtomicBool::new(true));
        let closing_requested = Arc::new(AtomicBool::new(false));
        let session_id_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(resume_session_id));

        let fs_session = session_id_slot.clone();
        let fs_active = active_tx.clone();
        let read_fs = Arc::new(acp_fs::FileService::new(
            &workspace,
            permissions.clone(),
            move |id| {
                !id.is_empty()
                    && fs_session.lock().unwrap().as_deref() == Some(id)
                    && fs_active
                        .lock()
                        .unwrap()
                        .as_ref()
                        .is_some_and(|tx| !tx.is_closed())
            },
        ));
        let write_fs = read_fs.clone();
        let fs_capabilities = read_fs.capabilities.clone();

        let (compacting, mut pending_compactions) = tokio::sync::watch::channel(HashSet::new());
        let reset_compactions = compacting.clone();
        let notif_active = Arc::clone(&active_tx);
        let notif_configs = Arc::clone(&config_options);
        let notif_config_version = Arc::clone(&config_version);
        let notif_commands = Arc::clone(&commands);
        let notif_usage = Arc::clone(&last_usage);
        let notif_pending_mode = Arc::clone(&pending_mode);
        let notif_tools = Arc::clone(&active_tools);
        let notif_profile = Arc::clone(&profile_arc);
        let notif_session = Arc::clone(&session_id_slot);
        let perm_active = Arc::clone(&active_tx);
        let perm_tools = Arc::clone(&active_tools);
        let perm_profile = Arc::clone(&profile_arc);
        let perm_session = Arc::clone(&session_id_slot);
        let task_alive = Arc::clone(&alive);
        let task_closing = Arc::clone(&closing_requested);
        let task_configs = Arc::clone(&config_options);
        let task_config_version = Arc::clone(&config_version);
        let task_usage = Arc::clone(&last_usage);
        let task_pending_mode = Arc::clone(&pending_mode);
        let task_tools = Arc::clone(&active_tools);
        let task_active = Arc::clone(&active_tx);
        let task_profile = Arc::clone(&profile_arc);
        let task_session = Arc::clone(&session_id_slot);
        let exit_profile = Arc::clone(&profile_arc);
        let exit_closing = Arc::clone(&closing_requested);
        let exit_session = Arc::clone(&session_id_slot);

        // new/fork may announce state before returning the target session ID.
        let pending = Arc::new(Mutex::new(Vec::new()));
        let task_pending = Arc::clone(&pending);
        let apply_update = move |ev: &mut AcpEvent| match ev {
            AcpEvent::Commands(commands) => {
                if let Ok(mut guard) = notif_commands.lock() {
                    *guard = Some(commands.clone());
                }
            }
            AcpEvent::ConfigOptions(opts) => {
                if let Ok(mut guard) = notif_configs.lock() {
                    if has_mode_option(opts) {
                        notif_pending_mode.lock().unwrap().take();
                    }
                    preserve_legacy_options(opts, &guard);
                    *guard = opts.clone();
                    notif_config_version.fetch_add(1, Ordering::AcqRel);
                }
            }
            AcpEvent::ModeChanged(mode_id) => {
                let updated = if let Ok(mut guard) = notif_configs.lock() {
                    let changed = apply_mode_to_options(&mut guard, mode_id);
                    if changed {
                        notif_config_version.fetch_add(1, Ordering::AcqRel);
                    }
                    changed
                } else {
                    false
                };
                if !updated && let Ok(mut guard) = notif_pending_mode.lock() {
                    *guard = Some(mode_id.clone());
                }
            }
            AcpEvent::Usage {
                used,
                size,
                cost_usd,
            } => {
                if let Ok(mut guard) = notif_usage.lock() {
                    *guard = Some((*used, *size, *cost_usd));
                }
            }
            AcpEvent::ToolCall(tool) => {
                if let Ok(mut guard) = notif_tools.lock() {
                    if matches!(tool.status.as_deref(), Some("completed" | "failed")) {
                        guard.remove(&tool.id);
                    } else {
                        merge_tool_cache(&mut guard, tool);
                    }
                }
            }
            _ => {}
        };
        let replay_update = apply_update.clone();

        let join = tokio::spawn(async move {
            let init_slot = Arc::new(Mutex::new(Some(init_tx)));
            let inner_init = Arc::clone(&init_slot);
            let inner_alive = Arc::clone(&task_alive);
            let terminals =
                crate::acp_terminal::Terminals::new(workspace.clone(), permissions.clone());
            let terminal_enabled = fs_capabilities.read_text_file;
            let outcome = crate::acp_terminal::with_terminals!(Client.v1().name("praxis"), terminals)
                .on_receive_notification(
                    async move |notification: SessionNotification, _cx| {
                        let session = notif_session.lock().unwrap();
                        let Some(id) = session.as_deref() else {
                            if let Some(ev @ (AcpEvent::Commands(_) | AcpEvent::ConfigOptions(_)
                                | AcpEvent::ModeChanged(_) | AcpEvent::Usage { .. })) =
                                translate_update(notification.update, false)
                            {
                                pending.lock().unwrap().push((notification.session_id, ev));
                            }
                            return Ok(());
                        };
                        if id != &*notification.session_id.0 {
                            return Ok(());
                        }
                        drop(session);
                        let tx = notif_active.lock().ok().and_then(|g| g.clone());
                        if let Some(mut ev) = translate_update(notification.update, tx.is_some()) {
                            apply_update(&mut ev);
                            if tx.is_some() && let AcpEvent::Compaction { id, status } = &ev {
                                compacting.send_modify(|ids| {
                                    if status == "in_progress" {
                                        ids.insert(id.clone());
                                    } else {
                                        ids.remove(id);
                                    }
                                });
                            }
                            let is_state_meta = matches!(
                                ev,
                                AcpEvent::ConfigOptions(_)
                                    | AcpEvent::Commands(_)
                                    | AcpEvent::ModeChanged(_)
                                    | AcpEvent::Usage { .. }
                            );
                            if let Some(tx) = tx {
                                if tx.send(ev).is_err() {
                                    let sid = notif_session.lock().ok().and_then(|g| g.clone());
                                    tracing::warn!(
                                        profile = &*notif_profile,
                                        session_id = ?sid,
                                        "dropped ACP notification: turn event receiver closed"
                                    );
                                }
                            } else if !is_state_meta {
                                let sid = notif_session.lock().ok().and_then(|g| g.clone());
                                tracing::debug!(
                                    profile = &*notif_profile,
                                    session_id = ?sid,
                                    "dropped ACP notification with no active turn listener"
                                );
                            }
                        }
                        Ok(())
                    },
                    agent_client_protocol::on_receive_notification!(),
                )
                .on_receive_request(
                    async move |request: ReadTextFileRequest, responder: Responder<ReadTextFileResponse>, _cx| {
                        let _ = responder.respond_with_result(read_fs.read(request).map_err(agent_client_protocol::Error::into_internal_error));
                        Ok(())
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .on_receive_request(
                    async move |request: WriteTextFileRequest, responder: Responder<WriteTextFileResponse>, _cx| {
                        let _ = responder.respond_with_result(write_fs.write(request).map_err(agent_client_protocol::Error::into_internal_error));
                        Ok(())
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .on_receive_request(
                    async move |request: RequestPermissionRequest,
                                responder: Responder<RequestPermissionResponse>,
                                _cx| {
                        if perm_session.lock().unwrap().as_deref() != Some(&*request.session_id.0) {
                            let _ = responder.respond(RequestPermissionResponse::new(
                                RequestPermissionOutcome::Cancelled,
                            ));
                            return Ok(());
                        }
                        let tx = perm_active.lock().ok().and_then(|g| g.clone());
                        let tool_call_id = (*request.tool_call.tool_call_id.0).to_owned();
                        let Some(tx) = tx else {
                            let sid = perm_session.lock().ok().and_then(|g| g.clone());
                            tracing::warn!(
                                profile = &*perm_profile,
                                session_id = ?sid,
                                tool_call_id = %tool_call_id,
                                "cancelled ACP permission request: no active turn listener"
                            );
                            // Never auto-approve when no turn listener is active.
                            let _ = responder.respond(RequestPermissionResponse::new(
                                RequestPermissionOutcome::Cancelled,
                            ));
                            return Ok(());
                        };
                        let cached = perm_tools
                            .lock()
                            .ok()
                            .and_then(|g| g.get(&tool_call_id).cloned());
                        let (reply_tx, reply_rx) = oneshot::channel();
                        let perm = build_permission_request(&request, cached.as_ref(), reply_tx);
                        if tx.send(AcpEvent::Permission(perm)).is_err() {
                            let sid = perm_session.lock().ok().and_then(|g| g.clone());
                            tracing::warn!(
                                profile = &*perm_profile,
                                session_id = ?sid,
                                tool_call_id = %tool_call_id,
                                "cancelled ACP permission request: turn event receiver closed"
                            );
                            let _ = responder.respond(RequestPermissionResponse::new(
                                RequestPermissionOutcome::Cancelled,
                            ));
                            return Ok(());
                        }
                        let reply_profile = Arc::clone(&perm_profile);
                        let reply_session = Arc::clone(&perm_session);
                        // Await human/client decision asynchronously without blocking the event loop.
                        tokio::spawn(async move {
                            let outcome = match reply_rx.await {
                                Ok(AcpPermissionReply::Selected(option_id)) => {
                                    RequestPermissionOutcome::Selected(
                                        SelectedPermissionOutcome::new(option_id),
                                    )
                                }
                                Ok(AcpPermissionReply::Cancelled) => {
                                    let sid = reply_session.lock().ok().and_then(|g| g.clone());
                                    tracing::debug!(
                                        profile = &*reply_profile,
                                        session_id = ?sid,
                                        tool_call_id = %tool_call_id,
                                        "ACP permission request cancelled by user"
                                    );
                                    RequestPermissionOutcome::Cancelled
                                }
                                Err(_) => {
                                    let sid = reply_session.lock().ok().and_then(|g| g.clone());
                                    tracing::warn!(
                                        profile = &*reply_profile,
                                        session_id = ?sid,
                                        tool_call_id = %tool_call_id,
                                        "ACP permission reply channel dropped; cancelling request"
                                    );
                                    RequestPermissionOutcome::Cancelled
                                }
                            };
                            let _ = responder.respond(RequestPermissionResponse::new(outcome));
                        });
                        Ok(())
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .connect_with(agent, async move |cx: ConnectionTo<Agent>| {
                    let init_req = InitializeRequest::new(ProtocolVersion::V1)
                        .client_capabilities(ClientCapabilities::new().terminal(terminal_enabled).fs(fs_capabilities).session(
                            ClientSessionCapabilities::new().compaction(CompactionCapabilities::new()),
                        ))
                        .client_info(Implementation::new("praxis", env!("CARGO_PKG_VERSION")));
                    let init_res = cx.send_request(init_req).block_task().await?;
                    if inject_mcp && init_res.agent_capabilities.mcp_capabilities.http {
                        acp_mcp_servers.extend(praxis_config::config::acp_mcp::http_servers(spec.http_mcp_servers).map_err(|e| agent_client_protocol::Error::internal_error().data(e.to_string()))?);
                    }
                    let load_session = init_res.agent_capabilities.load_session;
                    let accepts_images = init_res.agent_capabilities.prompt_capabilities.image;
                    let supports_close =
                        init_res.agent_capabilities.session_capabilities.close.is_some();
                    let agent_name = init_res.agent_info.map(|info| info.name);

                    let capabilities = init_res.agent_capabilities.session_capabilities;
                    let (acp_session_id, initial_options, initial_modes, legacy_model) = match open {
                        SessionOpen::Fork(source) => {
                            if capabilities.fork.is_none() {
                                return Err(agent_client_protocol::Error::new(
                                    -32601,
                                    "ACP sessions do not support session/fork on this agent",
                                ));
                            }
                            let (fork, model) = open_session(
                                &cx,
                                ForkSessionRequest::new(SessionId::new(source.clone()), workspace)
                                    .mcp_servers(acp_mcp_servers),
                            )
                            .await?;
                            if fork.session_id.0.trim().is_empty() || fork.session_id.0.as_ref() == source.as_str() {
                                return Err(agent_client_protocol::Error::new(
                                    -32603,
                                    "ACP session/fork did not return an independent session ID",
                                ));
                            }
                            (
                                fork.session_id,
                                convert_config_options(fork.config_options),
                                fork.modes,
                                model,
                            )
                        }
                        SessionOpen::Restore(existing_id) => {
                            if !load_session && capabilities.resume.is_none() {
                                return Err(agent_client_protocol::Error::new(
                                    -32601,
                                    format!(
                                        "ACP agent {} supports neither session/load nor session/resume. Start a new session to continue.",
                                        agent_name.as_deref().unwrap_or("unknown")
                                    ),
                                ));
                            }
                            let restore = async |servers: Vec<McpServer>| {
                                let id = SessionId::new(existing_id.clone());
                                if load_session {
                                    open_session(
                                        &cx,
                                        LoadSessionRequest::new(id, workspace.clone())
                                            .mcp_servers(servers),
                                    )
                                    .await
                                    .map(|(r, model)| (r.config_options, r.modes, model))
                                } else {
                                    open_session(
                                        &cx,
                                        ResumeSessionRequest::new(id, workspace.clone())
                                            .mcp_servers(servers),
                                    )
                                    .await
                                    .map(|(r, model)| (r.config_options, r.modes, model))
                                }
                            };
                            let (options, modes, model) = match restore(acp_mcp_servers.clone()).await {
                                Ok(loaded) => loaded,
                                Err(err) if should_retry_without_mcp(&acp_mcp_servers, &err) => {
                                    tracing::warn!(
                                        profile = &*task_profile,
                                        session_id = %existing_id,
                                        error = %format_acp_error(&err),
                                        "ACP restore with mcpServers failed; retrying without mcpServers"
                                    );
                                    if let Ok(mut guard) = task_configs.lock() {
                                        guard.clear();
                                    }
                                    if let Ok(mut guard) = task_usage.lock() {
                                        *guard = None;
                                    }
                                    if let Ok(mut guard) = task_pending_mode.lock() {
                                        *guard = None;
                                    }
                                    if let Ok(mut guard) = task_tools.lock() {
                                        guard.clear();
                                    }
                                    match restore(Vec::new()).await {
                                        Ok(loaded) => loaded,
                                        Err(retry_err) => {
                                            tracing::warn!(
                                                profile = &*task_profile,
                                                session_id = %existing_id,
                                                error = %format_acp_error(&retry_err),
                                                "ACP restore retry without mcpServers failed"
                                            );
                                            return Err(attach_mcp_retry_context(err, &retry_err));
                                        }
                                    }
                                }
                                Err(err) => return Err(err),
                            };
                            (
                                SessionId::new(existing_id),
                                convert_config_options(options),
                                modes,
                                model,
                            )
                        }
                        SessionOpen::New => {
                            let (created, model) = match open_session(
                                &cx,
                                NewSessionRequest::new(workspace.clone())
                                    .mcp_servers(acp_mcp_servers.clone()),
                            )
                            .await
                            {
                                Ok(created) => created,
                                Err(err) if should_retry_without_mcp(&acp_mcp_servers, &err) => {
                                    tracing::warn!(
                                        profile = &*task_profile,
                                        error = %format_acp_error(&err),
                                        "ACP session/new with mcpServers failed; retrying without mcpServers"
                                    );
                                    match open_session(&cx, NewSessionRequest::new(workspace)).await
                                    {
                                        Ok(created) => created,
                                        Err(retry_err) => {
                                            tracing::warn!(
                                                profile = &*task_profile,
                                                error = %format_acp_error(&retry_err),
                                                "ACP session/new retry without mcpServers failed"
                                            );
                                            return Err(attach_mcp_retry_context(err, &retry_err));
                                        }
                                    }
                                }
                                Err(err) => return Err(err),
                            };
                            (
                                created.session_id,
                                convert_config_options(created.config_options),
                                created.modes,
                                model,
                            )
                        }
                    };

                    if let Ok(mut guard) = task_session.lock() {
                        // Serialize replay with ID binding so a later refresh always wins.
                        for (id, mut event) in std::mem::take(&mut *task_pending.lock().unwrap()) {
                            if id == acp_session_id {
                                replay_update(&mut event);
                            }
                        }
                        *guard = Some((*acp_session_id.0).to_owned());
                    }
                    tracing::info!(
                        profile = &*task_profile,
                        session_id = %acp_session_id.0,
                        agent_name = ?agent_name,
                        load_session,
                        supports_close,
                        "external ACP agent initialized"
                    );

                    if let Ok(mut guard) = task_configs.lock() {
                        let mut changed = false;
                        // A modes-only reply supplements the options received during replay.
                        if !initial_options.is_empty() {
                            *guard = initial_options;
                            changed = true;
                        }
                        if let Some(model) = legacy_model
                            && !has_model_option(&guard)
                        {
                            guard.push(model);
                            changed = true;
                        }
                        if initial_modes.is_some() && !has_mode_option(&guard) {
                            *guard = merge_legacy_mode(std::mem::take(&mut *guard), initial_modes);
                            changed = true;
                        }
                        if let Some(mode_id) =
                            task_pending_mode.lock().ok().and_then(|mut m| m.take())
                            && apply_mode_to_options(&mut guard, &mode_id)
                        {
                            changed = true;
                        }
                        if changed {
                            task_config_version.fetch_add(1, Ordering::AcqRel);
                        }
                    }
                    if let Some(tx) = inner_init.lock().ok().and_then(|mut g| g.take()) {
                        let _ = tx.send(Ok(InitResult {
                            acp_session_id: (*acp_session_id.0).to_owned(),
                            load_session,
                            agent_name,
                        }));
                    }

                    while let Some(cmd) = cmd_rx.recv().await {
                        match cmd {
                            AcpCommand::Prompt {
                                text,
                                images,
                                events_tx,
                                mut cancel_rx,
                                mut steers,
                                done_tx,
                            } => {
                                // A queued prompt can be cancelled before the connection is free.
                                if !matches!(cancel_rx.try_recv(), Err(oneshot::error::TryRecvError::Empty)) {
                                    let _ = done_tx.send(Ok((AcpStopReason::Cancelled, None)));
                                    continue;
                                }
                                if !images.is_empty() && !accepts_images {
                                    let _ = done_tx.send(Err(
                                        "ACP agent does not support image input (promptCapabilities.image)".into(),
                                    ));
                                    continue;
                                }
                                if let Ok(mut guard) = task_tools.lock() {
                                    guard.clear();
                                }
                                terminals.begin_turn(acp_session_id.0.as_ref());
                                reset_compactions.send_modify(HashSet::clear);
                                if let Ok(mut guard) = task_active.lock() {
                                    *guard = Some(events_tx.clone());
                                }
                                let compact = text.split_whitespace().next() == Some("/compact");
                                let req = prompt_request(&acp_session_id, text, images);
                                let mut primary = Box::pin(cx.send_request(req).block_task());
                                // Only the primary response owns the stop reason and usage. Close
                                // admission as soon as it arrives, even if a steer replies later.
                                let cancelling = AtomicBool::new(false);
                                let mut prompt_fut = Box::pin(async {
                                    let mut replies = tokio::task::JoinSet::new();
                                    let mut completed = None;
                                    loop {
                                        tokio::select! {
                                            biased;
                                            res = &mut primary, if completed.is_none() => {
                                                steers.close();
                                                completed = Some(res);
                                            }
                                            Some(reply) = replies.join_next(), if !replies.is_empty() => {
                                                let (seq, result) = reply.expect("ACP steer response task");
                                                let _ = events_tx.send(AcpEvent::SteerResult(seq, result));
                                            }
                                            Some(steer) = steers.recv(), if completed.is_none() && !compact && !cancelling.load(Ordering::Relaxed) => {
                                                let seq = steer.seq;
                                                if !accepts_images && !steer.images.is_empty() {
                                                    let _ = events_tx.send(AcpEvent::SteerResult(seq, Err("ACP agent does not support image input".into())));
                                                    continue;
                                                }
                                                let req = prompt_request(&acp_session_id, steer.text, steer.images);
                                                let sent = cx.send_request(req);
                                                replies.spawn(async move {
                                                    let result = match sent.block_task().await {
                                                        Ok(r) if r.stop_reason == StopReason::EndTurn => Ok(()),
                                                        Ok(r) => Err(format!("{:?}", r.stop_reason)),
                                                        Err(e) => Err(format_acp_error(&e)),
                                                    };
                                                    (seq, result)
                                                });
                                            }
                                        }
                                        if replies.is_empty() && let Some(res) = completed.take() {
                                            return res;
                                        }
                                    }
                                });
                                let mut desynced = false;
                                let result = tokio::select! {
                                    biased;
                                    res = &mut prompt_fut => {
                                        // Some agents acknowledge /compact before publishing its final patch.
                                        if compact && matches!(&res, Ok(r) if r.stop_reason == StopReason::EndTurn)
                                            && !pending_compactions.borrow().is_empty()
                                        {
                                            tokio::select! {
                                                _ = pending_compactions.wait_for(HashSet::is_empty) => {}
                                                _ = &mut cancel_rx => {
                                                    let _ = cx.send_notification(CancelNotification::new(acp_session_id.clone()));
                                                    desynced = true;
                                                }
                                            }
                                        }
                                        res.map(|r| {
                                            let usage = extract_prompt_usage(&r);
                                            let stop = if desynced {
                                                AcpStopReason::Cancelled
                                            } else {
                                                AcpStopReason::from(r.stop_reason)
                                            };
                                            (stop, usage)
                                        })
                                        .map_err(|e| format_acp_error(&e))
                                    }
                                    _ = &mut cancel_rx => {
                                        cancelling.store(true, Ordering::Relaxed);
                                        terminals.cancel_all();
                                        let _ = cx.send_notification(CancelNotification::new(
                                            acp_session_id.clone(),
                                        ));
                                        match tokio::time::timeout(CANCEL_SETTLE_TIMEOUT, prompt_fut).await {
                                            Ok(Ok(r)) => {
                                                let usage = extract_prompt_usage(&r);
                                                // A compact acknowledgement can still have a late final patch.
                                                desynced = compact;
                                                Ok((AcpStopReason::Cancelled, usage))
                                            }
                                            Ok(Err(err)) => {
                                                tracing::warn!(
                                                    profile = &*task_profile,
                                                    session_id = %acp_session_id.0,
                                                    error = %format_acp_error(&err),
                                                    "ACP prompt failed after cancel; dropping connection"
                                                );
                                                // Prompt never settled after cancel; drop the connection so the
                                                // next turn cannot overlap with late frames from this prompt.
                                                desynced = true;
                                                Err(format!("ACP cancellation failed: {}",format_acp_error(&err)))
                                            }
                                            Err(_) => {
                                                tracing::warn!(
                                                    profile = &*task_profile,
                                                    session_id = %acp_session_id.0,
                                                    timeout_secs = CANCEL_SETTLE_TIMEOUT.as_secs(),
                                                    "ACP cancel settle timed out; dropping connection"
                                                );
                                                // Prompt never settled after cancel; drop the connection so the
                                                // next turn cannot overlap with late frames from this prompt.
                                                desynced = true;
                                                Err("ACP cancellation timed out; connection dropped".to_owned())
                                            }
                                        }
                                    }
                                };
                                terminals.cancel_all();
                                // Detach listener before reporting terminal status so late updates never reopen the turn.
                                if let Ok(mut guard) = task_active.lock() {
                                    *guard = None;
                                }
                                if let Ok(mut guard) = task_tools.lock() {
                                    guard.clear();
                                }
                                if let Err(ref err) = result {
                                    tracing::warn!(
                                        profile = &*task_profile,
                                        session_id = %acp_session_id.0,
                                        error = %err,
                                        "ACP prompt failed"
                                    );
                                }
                                let failed = result.is_err();
                                if failed || desynced {
                                    // Publish dead state before waking the caller so immediate next turns evict cleanly.
                                    inner_alive.store(false, Ordering::Release);
                                }
                                let _ = done_tx.send(result);
                                if failed || desynced {
                                    break;
                                }
                            }
                            AcpCommand::SetConfigOption {
                                config_id,
                                value,
                                done_tx,
                            } => {
                                let use_legacy_mode = config_id == LEGACY_MODE_CONFIG_ID
                                    || (config_id.eq_ignore_ascii_case("mode")
                                        && task_configs.lock().ok().is_some_and(|g| {
                                            g.iter().any(|o| o.id == LEGACY_MODE_CONFIG_ID)
                                        }));
                                let use_legacy_model = (config_id == LEGACY_MODEL_CONFIG_ID
                                    || config_id.eq_ignore_ascii_case("model"))
                                    && task_configs.lock().ok().is_some_and(|g| {
                                        g.iter().any(|o| o.id == LEGACY_MODEL_CONFIG_ID)
                                    });
                                if use_legacy_model {
                                    let request = UntypedMessage::new(
                                        "session/set_model",
                                        serde_json::json!({"sessionId": acp_session_id, "modelId": value}),
                                    )?;
                                    let result = cx.send_request(request).block_task().await;
                                    let opts = result.map(|_| {
                                        let Ok(mut guard) = task_configs.lock() else {
                                            return Vec::new();
                                        };
                                        if let Some(model) = guard
                                            .iter_mut()
                                            .find(|o| o.id == LEGACY_MODEL_CONFIG_ID)
                                        {
                                            model.current_value = value;
                                            task_config_version.fetch_add(1, Ordering::AcqRel);
                                        }
                                        guard.clone()
                                    });
                                    let _ = done_tx.send(opts.map_err(|err| format_acp_error(&err)));
                                } else if use_legacy_mode {
                                    let res = cx
                                        .send_request(SetSessionModeRequest::new(
                                            acp_session_id.clone(),
                                            value.clone(),
                                        ))
                                        .block_task()
                                        .await;
                                    match res {
                                        Ok(_) => {
                                            let opts = if let Ok(mut guard) = task_configs.lock() {
                                                if apply_mode_to_options(&mut guard, &value) {
                                                    task_config_version
                                                        .fetch_add(1, Ordering::AcqRel);
                                                }
                                                guard.clone()
                                            } else {
                                                Vec::new()
                                            };
                                            let _ = done_tx.send(Ok(opts));
                                        }
                                        Err(err) => {
                                            let _ = done_tx.send(Err(format_acp_error(&err)));
                                        }
                                    }
                                } else {
                                    let res = cx
                                        .send_request(SetSessionConfigOptionRequest::new(
                                            acp_session_id.clone(),
                                            config_id,
                                            value.as_str(),
                                        ))
                                        .block_task()
                                        .await;
                                    match res {
                                        Ok(resp) => {
                                            let mut opts =
                                                convert_config_options(Some(resp.config_options));
                                            if let Ok(mut guard) = task_configs.lock() {
                                                preserve_legacy_options(&mut opts, &guard);
                                                *guard = opts.clone();
                                                task_config_version.fetch_add(1, Ordering::AcqRel);
                                            }
                                            let _ = done_tx.send(Ok(opts));
                                        }
                                        Err(err) => {
                                            let _ = done_tx.send(Err(format_acp_error(&err)));
                                        }
                                    }
                                }
                            }
                            AcpCommand::Close { done_tx } => {
                                task_closing.store(true, Ordering::Release);
                                if supports_close {
                                    match tokio::time::timeout(
                                        Duration::from_secs(1),
                                        cx.send_request(CloseSessionRequest::new(
                                            acp_session_id.clone(),
                                        ))
                                        .block_task(),
                                    )
                                    .await
                                    {
                                        Ok(Ok(_)) => {}
                                        Ok(Err(err)) => {
                                            tracing::warn!(
                                                profile = &*task_profile,
                                                session_id = %acp_session_id.0,
                                                error = %format_acp_error(&err),
                                                "ACP session/close request failed"
                                            );
                                        }
                                        Err(_) => {
                                            tracing::warn!(
                                                profile = &*task_profile,
                                                session_id = %acp_session_id.0,
                                                timeout_secs = 1,
                                                "ACP session/close request timed out"
                                            );
                                        }
                                    }
                                }
                                let _ = done_tx.send(());
                                break;
                            }
                        }
                    }
                    Ok(())
                })
                .await;

            task_alive.store(false, Ordering::Release);
            let exit_sid = exit_session.lock().ok().and_then(|g| g.clone());
            let clean_close = exit_closing.load(Ordering::Acquire);
            let reason = match outcome {
                Ok(()) => {
                    if clean_close {
                        tracing::info!(
                            profile = &*exit_profile,
                            session_id = ?exit_sid,
                            "external ACP agent exited"
                        );
                    } else {
                        tracing::warn!(
                            profile = &*exit_profile,
                            session_id = ?exit_sid,
                            "external ACP agent exited unexpectedly"
                        );
                    }
                    "ACP agent process exited".to_owned()
                }
                Err(err) => {
                    let msg = format_acp_error(&err);
                    tracing::warn!(
                        profile = &*exit_profile,
                        session_id = ?exit_sid,
                        error = %msg,
                        "external ACP agent crashed or disconnected"
                    );
                    format!("ACP agent connection failed: {msg}")
                }
            };
            if let Some(tx) = init_slot.lock().ok().and_then(|mut g| g.take()) {
                let _ = tx.send(Err(reason.clone()));
            }
            if let Ok(mut guard) = active_tx.lock()
                && let Some(tx) = guard.take()
            {
                let _ = tx.send(AcpEvent::Disconnected(reason));
            }
        });

        let abort_handle = join.abort_handle();
        let init_outcome = tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(timeouts.acp_connect_ms)), if timeouts.acp_connect_ms != 0 => Err(format!("ACP initialization timed out after {} ms", timeouts.acp_connect_ms)),
            res = init_rx => res.map_err(|_| "ACP agent process exited during initialization".to_owned()),
            _ = async {
                match &cancel {
                    Some(token) => token.cancelled().await,
                    None => std::future::pending().await,
                }
            } => {
                tracing::info!(profile = %profile, "external ACP agent initialization cancelled");
                Err("turn cancelled".to_owned())
            }
        };
        let init = match init_outcome {
            Ok(Ok(init)) => init,
            Ok(Err(err)) | Err(err) => {
                tracing::warn!(profile = %profile, error = %err, "external ACP agent initialization failed");
                abort_handle.abort();
                alive.store(false, Ordering::Release);
                return Err(err);
            }
        };

        Ok(Self {
            supports_steer: supports_steer(init.agent_name.as_deref(), &profile, Some(&command)),
            profile,
            timeouts,
            acp_session_id: init.acp_session_id,
            load_session: init.load_session,
            agent_name: init.agent_name,
            config_options,
            config_version,
            persisted_version,
            commands,
            last_usage,
            last_cost_usd: Arc::new(Mutex::new(0.0)),
            alive,
            cmd_tx,
            abort_handle,
        })
    }

    pub fn profile(&self) -> &str {
        &self.profile
    }

    pub fn acp_session_id(&self) -> &str {
        &self.acp_session_id
    }

    pub fn supports_steer(&self) -> bool {
        self.supports_steer
    }

    pub fn supports_load(&self) -> bool {
        self.load_session
    }

    pub fn agent_name(&self) -> Option<&str> {
        self.agent_name.as_deref()
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire) && !self.cmd_tx.is_closed()
    }

    pub fn config_options(&self) -> Vec<AcpConfigOption> {
        self.config_options
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn current_model(&self) -> Option<String> {
        let guard = self.config_options.lock().ok()?;
        guard
            .iter()
            .find(|opt| opt.category.as_deref() == Some("model"))
            .or_else(|| {
                guard
                    .iter()
                    .find(|opt| opt.id.eq_ignore_ascii_case("model"))
            })
            .map(|opt| opt.current_value.clone())
            .filter(|v| !v.is_empty())
    }

    pub fn take_unpersisted_config(&self) -> Option<(u64, Vec<AcpConfigOption>)> {
        let version = self.config_version.load(Ordering::Acquire);
        if version == 0 || version == self.persisted_version.load(Ordering::Acquire) {
            return None;
        }
        let guard = self.config_options.lock().ok()?;
        let version = self.config_version.load(Ordering::Acquire);
        if version == 0 || version == self.persisted_version.load(Ordering::Acquire) {
            return None;
        }
        if guard.is_empty() {
            return None;
        }
        Some((version, guard.clone()))
    }

    pub fn mark_config_persisted(&self, version: u64) {
        self.persisted_version.fetch_max(version, Ordering::AcqRel);
    }

    /// None until the agent advertises commands, including an explicitly empty list.
    pub fn commands(&self) -> Option<Vec<AcpSlashCommand>> {
        self.commands.lock().ok().and_then(|g| g.clone())
    }

    pub fn last_usage(&self) -> Option<(u64, u64, Option<f64>)> {
        self.last_usage.lock().ok().and_then(|g| *g)
    }

    /// Seed the cumulative cost watermark (e.g. after reconnecting via `session/load`)
    /// so subsequent ACP `UsageUpdate.cost` totals do not double-count prior turns.
    pub fn seed_cost_usd(&self, cumulative_cost: f64) {
        if !cumulative_cost.is_finite() || cumulative_cost <= 0.0 {
            return;
        }
        let mut prev = self.last_cost_usd.lock().unwrap_or_else(|e| e.into_inner());
        if cumulative_cost > *prev {
            *prev = cumulative_cost;
        }
    }

    /// Convert a cumulative ACP session cost into a non-negative per-turn delta
    /// so Praxis `SUM(cost_usd)` queries never double-count across turns.
    pub fn take_cost_delta(&self, cumulative_cost: f64) -> Option<f64> {
        if !cumulative_cost.is_finite() || cumulative_cost < 0.0 {
            return None;
        }
        let mut prev = self.last_cost_usd.lock().unwrap_or_else(|e| e.into_inner());
        let delta = (cumulative_cost - *prev).max(0.0);
        if cumulative_cost > *prev {
            *prev = cumulative_cost;
        }
        Some(delta)
    }

    #[cfg(test)]
    async fn prompt(
        &self,
        text: String,
        images: Vec<AcpImage>,
        events_tx: mpsc::UnboundedSender<AcpEvent>,
        cancel_rx: oneshot::Receiver<()>,
    ) -> std::result::Result<(AcpStopReason, Option<AcpTurnUsage>), String> {
        self.prompt_with_steers(
            text,
            images,
            events_tx,
            cancel_rx,
            mpsc::unbounded_channel().1,
        )
        .await
    }

    pub async fn prompt_with_steers(
        &self,
        text: String,
        images: Vec<AcpImage>,
        events_tx: mpsc::UnboundedSender<AcpEvent>,
        cancel_rx: oneshot::Receiver<()>,
        steers: mpsc::UnboundedReceiver<AcpSteer>,
    ) -> std::result::Result<(AcpStopReason, Option<AcpTurnUsage>), String> {
        if !self.is_alive() {
            return Err("ACP agent process is not running".into());
        }
        let (done_tx, done_rx) = oneshot::channel();
        self.cmd_tx
            .send(AcpCommand::Prompt {
                text,
                images,
                events_tx,
                cancel_rx,
                steers,
                done_tx,
            })
            .map_err(|_| "ACP agent connection closed".to_owned())?;
        done_rx
            .await
            .map_err(|_| "ACP agent exited before completing prompt".to_owned())?
    }

    pub async fn set_config_option(
        &self,
        config_id: String,
        value: String,
    ) -> std::result::Result<Vec<AcpConfigOption>, String> {
        if !self.is_alive() {
            return Err("ACP agent process is not running".into());
        }
        let (done_tx, done_rx) = oneshot::channel();
        self.cmd_tx
            .send(AcpCommand::SetConfigOption {
                config_id,
                value,
                done_tx,
            })
            .map_err(|_| "ACP agent connection closed".to_owned())?;
        let ms = self.timeouts.acp_connect_ms;
        tokio::select! {
            result = done_rx => result.map_err(|_| "ACP agent exited during config update".to_owned())?,
            _ = tokio::time::sleep(Duration::from_millis(ms)), if ms != 0 => {
                self.abort();
                Err(format!("ACP configuration timed out after {ms} ms"))
            }
        }
    }

    pub async fn close(&self) {
        let (done_tx, done_rx) = oneshot::channel();
        if self.cmd_tx.send(AcpCommand::Close { done_tx }).is_ok()
            && tokio::time::timeout(Duration::from_secs(2), done_rx)
                .await
                .is_err()
        {
            tracing::warn!(
                profile = %self.profile,
                session_id = %self.acp_session_id,
                timeout_secs = 2,
                "timed out waiting for external ACP agent close"
            );
        }
        self.abort();
    }

    pub fn abort(&self) {
        self.abort_handle.abort();
        self.alive.store(false, Ordering::Release);
    }
}

fn should_retry_without_mcp(
    acp_mcp_servers: &[McpServer],
    err: &agent_client_protocol::Error,
) -> bool {
    if acp_mcp_servers.is_empty()
        || agent_client_protocol::is_connection_terminated(err)
        || agent_client_protocol::is_incoming_transport_closed(err)
    {
        return false;
    }
    !matches!(i32::from(err.code), -32000 | -32002 | -32800)
}

fn attach_mcp_retry_context(
    mut original: agent_client_protocol::Error,
    retry_err: &agent_client_protocol::Error,
) -> agent_client_protocol::Error {
    let orig_msg = format_acp_error(&original);
    let retry_msg = format_acp_error(retry_err);
    original.message = format!("{orig_msg} (retry without mcpServers also failed: {retry_msg})");
    original
}

fn build_acp_mcp_servers(specs: &[AcpMcpServerSpec]) -> Vec<McpServer> {
    specs
        .iter()
        .map(|s| {
            let env_vars = s
                .env
                .iter()
                .map(|(k, v)| EnvVariable::new(k.clone(), v.clone()))
                .collect();
            McpServer::Stdio(
                McpServerStdio::new(s.name.clone(), s.command.clone())
                    .args(s.args.clone())
                    .env(env_vars),
            )
        })
        .collect()
}

fn content_block_text(block: &ContentBlock) -> Option<String> {
    match block {
        ContentBlock::Text(t) => Some(t.text.clone()),
        ContentBlock::Image(image) => Some(match &image.uri {
            Some(uri) => format!("[Image: {}, {uri}]", image.mime_type),
            None => format!("[Image: {}]", image.mime_type),
        }),
        ContentBlock::Audio(audio) => Some(format!("[Audio: {}]", audio.mime_type)),
        ContentBlock::Resource(resource) => Some(match &resource.resource {
            EmbeddedResourceResource::TextResourceContents(text) => {
                format!("[Resource: {}]\n{}", text.uri, text.text)
            }
            EmbeddedResourceResource::BlobResourceContents(blob) => format!(
                "[Binary resource: {}, {}]",
                blob.uri,
                blob.mime_type
                    .as_deref()
                    .unwrap_or("application/octet-stream")
            ),
            _ => "[Embedded resource]".into(),
        }),
        ContentBlock::ResourceLink(link) => Some(format!("[{}]({})", link.name, link.uri)),
        _ => None,
    }
}

fn tool_kind_str(kind: ToolKind) -> &'static str {
    match kind {
        ToolKind::Read => "read",
        ToolKind::Edit => "edit",
        ToolKind::Delete => "delete",
        ToolKind::Move => "move",
        ToolKind::Search => "search",
        ToolKind::Execute => "execute",
        ToolKind::Think => "think",
        ToolKind::Fetch => "fetch",
        ToolKind::SwitchMode => "switch_mode",
        ToolKind::Other => "other",
        _ => "other",
    }
}

fn tool_status_str(status: ToolCallStatus) -> &'static str {
    match status {
        ToolCallStatus::Pending => "pending",
        ToolCallStatus::InProgress => "in_progress",
        ToolCallStatus::Completed => "completed",
        ToolCallStatus::Failed => "failed",
        _ => "in_progress",
    }
}

fn extract_tool_content(items: &[ToolCallContent]) -> (Option<String>, Option<String>) {
    let mut texts = Vec::new();
    let mut diffs = Vec::new();
    for item in items {
        match item {
            ToolCallContent::Content(content) => {
                if let Some(t) = content_block_text(&content.content)
                    && !t.is_empty()
                {
                    texts.push(t);
                }
            }
            ToolCallContent::Diff(diff) => {
                let path = diff.path.display();
                let old = diff.old_text.as_deref().unwrap_or_default();
                diffs.push(format!(
                    "--- {path}\n+++ {path}\n- {old}\n+ {}",
                    diff.new_text
                ));
            }
            ToolCallContent::Terminal(term) => {
                texts.push(format!("[terminal {}]", term.terminal_id.0));
            }
            _ => {}
        }
    }
    let output = (!texts.is_empty()).then(|| texts.join("\n"));
    let diff = (!diffs.is_empty()).then(|| diffs.join("\n"));
    (output, diff)
}

fn convert_config_options(options: Option<Vec<SessionConfigOption>>) -> Vec<AcpConfigOption> {
    let mut out = Vec::new();
    for opt in options.unwrap_or_default() {
        let category = opt.category.map(|cat| match cat {
            SessionConfigOptionCategory::Mode => "mode".to_owned(),
            SessionConfigOptionCategory::Model => "model".to_owned(),
            SessionConfigOptionCategory::ThoughtLevel => "thought_level".to_owned(),
            SessionConfigOptionCategory::Other(s) => s,
            _ => "other".to_owned(),
        });
        if let SessionConfigKind::Select(select) = opt.kind {
            let mut choices = Vec::new();
            match select.options {
                SessionConfigSelectOptions::Ungrouped(items) => {
                    for item in items {
                        choices.push(AcpConfigChoice {
                            value: (*item.value.0).to_owned(),
                            name: item.name,
                            description: item.description,
                        });
                    }
                }
                SessionConfigSelectOptions::Grouped(groups) => {
                    for group in groups {
                        for item in group.options {
                            choices.push(AcpConfigChoice {
                                value: (*item.value.0).to_owned(),
                                name: format!("{} / {}", group.name, item.name),
                                description: item.description,
                            });
                        }
                    }
                }
                _ => {}
            }
            let mut config_opt = AcpConfigOption {
                id: (*opt.id.0).to_owned(),
                name: opt.name,
                description: opt.description,
                category,
                current_value: (*select.current_value.0).to_owned(),
                options: choices,
            };
            normalize_config_option(&mut config_opt);
            out.push(config_opt);
        }
    }
    out
}

pub(crate) fn format_acp_error(err: &agent_client_protocol::Error) -> String {
    fn extract_detail(val: &serde_json::Value, depth: u8) -> Option<String> {
        if depth > 4 {
            return None;
        }
        match val {
            serde_json::Value::String(s) => {
                let trimmed = s.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_owned())
            }
            serde_json::Value::Object(map) => {
                for key in ["details", "errorMessage", "message", "detail", "title"] {
                    if let Some(found) = map.get(key).and_then(|v| extract_detail(v, depth + 1)) {
                        return Some(found);
                    }
                }
                for key in ["error", "data"] {
                    if let Some(found) = map.get(key).and_then(|v| extract_detail(v, depth + 1)) {
                        return Some(found);
                    }
                }
                None
            }
            _ => None,
        }
    }

    let base = err.message.trim();
    let detail = err.data.as_ref().and_then(|d| extract_detail(d, 0));
    match (base.is_empty(), detail) {
        (false, Some(detail)) if !base.contains(&detail) => format!("{base}: {detail}"),
        (false, _) => base.to_owned(),
        (true, Some(detail)) => detail,
        (true, None) => err.to_string(),
    }
}

// The v1 SDK drops the deprecated `models` field when decoding session replies.
async fn open_session<R: JsonRpcRequest>(
    cx: &ConnectionTo<Agent>,
    request: R,
) -> std::result::Result<(R::Response, Option<AcpConfigOption>), agent_client_protocol::Error> {
    let raw = cx
        .send_request(request.to_untyped_message()?)
        .block_task()
        .await?;
    let model = raw.get("models").and_then(legacy_model_option);
    Ok((R::Response::from_json(request.method(), raw)?, model))
}

fn legacy_model_option(state: &serde_json::Value) -> Option<AcpConfigOption> {
    let options = state
        .get("availableModels")?
        .as_array()?
        .iter()
        .filter_map(|model| {
            let id = model.get("modelId")?.as_str()?;
            Some(AcpConfigChoice {
                value: id.into(),
                name: model["name"].as_str().unwrap_or(id).into(),
                description: model["description"].as_str().map(str::to_owned),
            })
        })
        .collect();
    Some(AcpConfigOption {
        id: LEGACY_MODEL_CONFIG_ID.into(),
        name: "Model".into(),
        description: None,
        category: Some("model".into()),
        current_value: state.get("currentModelId")?.as_str()?.into(),
        options,
    })
}

fn has_model_option(options: &[AcpConfigOption]) -> bool {
    options
        .iter()
        .any(|o| o.category.as_deref() == Some("model") || o.id.eq_ignore_ascii_case("model"))
}

fn preserve_legacy_options(options: &mut Vec<AcpConfigOption>, previous: &[AcpConfigOption]) {
    for opt in previous {
        if (opt.id == LEGACY_MODE_CONFIG_ID && !has_mode_option(options))
            || (opt.id == LEGACY_MODEL_CONFIG_ID && !has_model_option(options))
        {
            options.push(opt.clone());
        }
    }
}

fn has_mode_option(options: &[AcpConfigOption]) -> bool {
    options
        .iter()
        .any(|opt| opt.category.as_deref() == Some("mode") || opt.id.eq_ignore_ascii_case("mode"))
}

fn apply_mode_to_options(options: &mut [AcpConfigOption], mode_id: &str) -> bool {
    if let Some(opt) = options
        .iter_mut()
        .find(|opt| opt.category.as_deref() == Some("mode") || opt.id.eq_ignore_ascii_case("mode"))
    {
        opt.current_value = mode_id.to_owned();
        true
    } else {
        false
    }
}

fn merge_legacy_mode(
    mut options: Vec<AcpConfigOption>,
    modes: Option<SessionModeState>,
) -> Vec<AcpConfigOption> {
    if has_mode_option(&options) {
        return options;
    }
    let Some(modes) = modes else {
        return options;
    };
    let choices = modes
        .available_modes
        .into_iter()
        .map(|mode| AcpConfigChoice {
            value: (*mode.id.0).to_owned(),
            name: mode.name,
            description: mode.description,
        })
        .collect();
    options.push(AcpConfigOption {
        id: LEGACY_MODE_CONFIG_ID.to_owned(),
        name: "Mode".to_owned(),
        description: None,
        category: Some("mode".to_owned()),
        current_value: (*modes.current_mode_id.0).to_owned(),
        options: choices,
    });
    options
}

fn extract_prompt_usage(resp: &PromptResponse) -> Option<AcpTurnUsage> {
    let val = serde_json::to_value(resp).ok()?;
    let usage = val
        .get("usage")
        .or_else(|| val.get("_meta").and_then(|m| m.get("usage")))?;
    let u64_field = |camel: &str, snake: &str| {
        usage
            .get(camel)
            .or_else(|| usage.get(snake))
            .and_then(|v| v.as_u64())
    };
    let input_tokens = u64_field("inputTokens", "input_tokens");
    let output_tokens = u64_field("outputTokens", "output_tokens");
    let cached_read_tokens = u64_field("cachedReadTokens", "cached_read_tokens");
    if input_tokens.is_none() && output_tokens.is_none() && cached_read_tokens.is_none() {
        return None;
    }
    Some(AcpTurnUsage {
        input_tokens,
        output_tokens,
        cached_read_tokens,
    })
}

fn merge_tool_cache(cache: &mut HashMap<String, AcpToolEvent>, tool: &AcpToolEvent) {
    let entry = cache.entry(tool.id.clone()).or_insert_with(|| tool.clone());
    if let Some(title) = tool.title.as_deref().filter(|t| !t.is_empty()) {
        entry.title = Some(title.to_owned());
    }
    if let Some(kind) = tool.kind.as_deref().filter(|k| !k.is_empty()) {
        entry.kind = Some(kind.to_owned());
    }
    if let Some(status) = tool.status.as_deref().filter(|s| !s.is_empty()) {
        entry.status = Some(status.to_owned());
    }
    if let Some(output) = tool.output.as_deref().filter(|o| !o.is_empty()) {
        entry.output = Some(output.to_owned());
    }
    if let Some(diff) = tool.diff.as_deref().filter(|d| !d.is_empty()) {
        entry.diff = Some(diff.to_owned());
    }
    if !tool.paths.is_empty() {
        entry.paths = tool.paths.clone();
    }
    if tool.raw_input.is_some() {
        entry.raw_input = tool.raw_input.clone();
    }
    if tool.raw_output.is_some() {
        entry.raw_output = tool.raw_output.clone();
    }
}

pub fn format_raw_input_preview(val: &serde_json::Value) -> Option<String> {
    match val {
        serde_json::Value::Null => None,
        serde_json::Value::String(s) if s.trim().is_empty() => None,
        serde_json::Value::Object(m) if m.is_empty() => None,
        serde_json::Value::Array(a) if a.is_empty() => None,
        serde_json::Value::String(s) => Some(s.clone()),
        other => serde_json::to_string_pretty(other).ok(),
    }
}

fn build_permission_request(
    req: &RequestPermissionRequest,
    cached: Option<&AcpToolEvent>,
    respond: oneshot::Sender<AcpPermissionReply>,
) -> AcpPermissionRequest {
    let fields = &req.tool_call.fields;
    let title = fields
        .title
        .clone()
        .filter(|t| !t.trim().is_empty())
        .or_else(|| {
            cached
                .and_then(|c| c.title.clone())
                .filter(|t| !t.trim().is_empty())
        })
        .unwrap_or_else(|| format!("ACP permission ({})", req.tool_call.tool_call_id.0));
    let kind = fields
        .kind
        .map(tool_kind_str)
        .map(str::to_owned)
        .or_else(|| cached.and_then(|c| c.kind.clone()))
        .unwrap_or_else(|| "other".to_owned());
    let req_paths: Vec<String> = fields
        .locations
        .as_deref()
        .unwrap_or_default()
        .iter()
        .map(|loc| loc.path.display().to_string())
        .collect();
    let paths = if req_paths.is_empty() {
        cached.map(|c| c.paths.clone()).unwrap_or_default()
    } else {
        req_paths
    };
    let (output, diff) = fields
        .content
        .as_deref()
        .map(extract_tool_content)
        .unwrap_or((None, None));
    let raw_input = fields
        .raw_input
        .clone()
        .or_else(|| cached.and_then(|c| c.raw_input.clone()));
    let preview = diff
        .or(output)
        .or_else(|| cached.and_then(|c| c.diff.clone().or_else(|| c.output.clone())))
        .or_else(|| raw_input.as_ref().and_then(format_raw_input_preview));
    let options = req
        .options
        .iter()
        .map(|opt| {
            let (kind_str, allows) = match opt.kind {
                PermissionOptionKind::AllowOnce => ("allow_once", true),
                PermissionOptionKind::AllowAlways => ("allow_always", true),
                PermissionOptionKind::RejectOnce => ("reject_once", false),
                PermissionOptionKind::RejectAlways => ("reject_always", false),
                _ => ("reject_once", false),
            };
            AcpPermissionOption {
                id: (*opt.option_id.0).to_owned(),
                name: opt.name.clone(),
                kind: kind_str.to_owned(),
                allows,
            }
        })
        .collect();
    AcpPermissionRequest {
        tool_call_id: (*req.tool_call.tool_call_id.0).to_owned(),
        title,
        kind,
        diff: preview,
        paths,
        raw_input,
        options,
        respond,
    }
}

fn translate_update(update: SessionUpdate, active_turn: bool) -> Option<AcpEvent> {
    match update {
        SessionUpdate::AgentMessageChunk(chunk) if active_turn => {
            let text = content_block_text(&chunk.content)?;
            let (mime, data) = match chunk.content {
                ContentBlock::Image(image) => (image.mime_type, image.data),
                ContentBlock::Audio(audio) => (audio.mime_type, audio.data),
                ContentBlock::Resource(resource) => match resource.resource {
                    EmbeddedResourceResource::BlobResourceContents(blob) => (
                        blob.mime_type
                            .unwrap_or_else(|| "application/octet-stream".into()),
                        blob.blob,
                    ),
                    _ => return Some(AcpEvent::TextDelta(text)),
                },
                _ => return Some(AcpEvent::TextDelta(text)),
            };
            Some(AcpEvent::Media {
                text,
                mime: mime.to_string(),
                data,
            })
        }
        SessionUpdate::AgentThoughtChunk(chunk) if active_turn => {
            content_block_text(&chunk.content).map(AcpEvent::ThoughtDelta)
        }
        SessionUpdate::ToolCall(call) if active_turn => {
            let (output, diff) = extract_tool_content(&call.content);
            let paths = call
                .locations
                .into_iter()
                .map(|loc| loc.path.display().to_string())
                .collect();
            Some(AcpEvent::ToolCall(AcpToolEvent {
                id: (*call.tool_call_id.0).to_owned(),
                title: Some(call.title),
                kind: Some(tool_kind_str(call.kind).to_owned()),
                status: Some(tool_status_str(call.status).to_owned()),
                output,
                diff,
                paths,
                raw_input: call.raw_input,
                raw_output: call.raw_output,
                is_update: false,
            }))
        }
        SessionUpdate::ToolCallUpdate(upd) if active_turn => {
            let (output, diff) = upd
                .fields
                .content
                .as_deref()
                .map(extract_tool_content)
                .unwrap_or((None, None));
            let paths = upd
                .fields
                .locations
                .unwrap_or_default()
                .into_iter()
                .map(|loc| loc.path.display().to_string())
                .collect();
            Some(AcpEvent::ToolCall(AcpToolEvent {
                id: (*upd.tool_call_id.0).to_owned(),
                title: upd.fields.title,
                kind: upd.fields.kind.map(|k| tool_kind_str(k).to_owned()),
                status: upd.fields.status.map(|s| tool_status_str(s).to_owned()),
                output,
                diff,
                paths,
                raw_input: upd.fields.raw_input,
                raw_output: upd.fields.raw_output,
                is_update: true,
            }))
        }
        SessionUpdate::Plan(plan) => {
            let steps = plan
                .entries
                .into_iter()
                .map(|entry| {
                    let status = match entry.status {
                        PlanEntryStatus::Completed => "done",
                        PlanEntryStatus::InProgress => "in_progress",
                        PlanEntryStatus::Pending => "pending",
                        _ => "pending",
                    };
                    AcpPlanStep {
                        content: entry.content,
                        status: status.to_owned(),
                    }
                })
                .collect();
            Some(AcpEvent::Plan(steps))
        }
        SessionUpdate::AvailableCommandsUpdate(update) => Some(AcpEvent::Commands(
            update
                .available_commands
                .into_iter()
                .map(|command| AcpSlashCommand {
                    name: command.name,
                    description: command.description,
                    hint: match command.input {
                        Some(AvailableCommandInput::Unstructured(input)) => Some(input.hint),
                        _ => None,
                    },
                })
                .collect(),
        )),
        SessionUpdate::CompactionUpdate(update) => Some(AcpEvent::Compaction {
            id: update.compaction_id.0.to_string(),
            status: serde_json::to_value(update.status)
                .ok()?
                .as_str()?
                .to_owned(),
        }),
        SessionUpdate::ConfigOptionUpdate(cfg) => Some(AcpEvent::ConfigOptions(
            convert_config_options(Some(cfg.config_options)),
        )),
        SessionUpdate::UsageUpdate(usage) => Some(AcpEvent::Usage {
            used: usage.used,
            size: usage.size,
            cost_usd: usage.cost.map(|c| c.amount),
        }),
        SessionUpdate::CurrentModeUpdate(mode) => {
            Some(AcpEvent::ModeChanged((*mode.current_mode_id.0).to_owned()))
        }
        SessionUpdate::SessionInfoUpdate(info) => {
            let title = info.title.value().cloned();
            title.map(AcpEvent::Title)
        }
        // Ignore UserMessageChunk replay and unknown future variants without failing the turn.
        SessionUpdate::UserMessageChunk(_) => None,
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::BTreeMap, path::PathBuf};

    fn fixture_spec(env: BTreeMap<String, String>) -> AcpLaunchSpec {
        AcpLaunchSpec {
            profile: "fixture".into(),
            command: "python3".into(),
            args: vec![format!(
                "{}/../../tests/fixtures/acp_echo.py",
                env!("CARGO_MANIFEST_DIR")
            )],
            env,
            workspace: std::env::current_dir().unwrap(),
            mcp_servers: Vec::new(),
            http_mcp_servers: Default::default(),
            timeouts: Default::default(),
            inject_mcp: false,
        }
    }

    #[test]
    fn launch_spec_validates_command_and_absolute_workspace() {
        let bad_ws = AcpLaunchSpec {
            profile: "x".into(),
            command: "echo".into(),
            args: Vec::new(),
            env: BTreeMap::new(),
            workspace: PathBuf::from("relative"),
            mcp_servers: Vec::new(),
            http_mcp_servers: Default::default(),
            timeouts: Default::default(),
            inject_mcp: false,
        };
        assert!(bad_ws.validate().is_err());

        let bad_cmd = AcpLaunchSpec {
            profile: "x".into(),
            command: "   ".into(),
            args: Vec::new(),
            env: BTreeMap::new(),
            workspace: std::env::current_dir().unwrap(),
            mcp_servers: Vec::new(),
            http_mcp_servers: Default::default(),
            timeouts: Default::default(),
            inject_mcp: false,
        };
        assert!(bad_cmd.validate().is_err());
    }

    #[test]
    fn media_outputs_identify_binary_content_and_keep_embedded_text() {
        for (block, expected) in [
            (
                serde_json::json!({"type":"image","mimeType":"image/png","data":"YWJj"}),
                "[Image: image/png]",
            ),
            (
                serde_json::json!({"type":"resource","resource":{"uri":"file:///a","text":"abc"}}),
                "[Resource: file:///a]\nabc",
            ),
            (
                serde_json::json!({"type":"resource","resource":{"uri":"file:///b","blob":"YWJj"}}),
                "[Binary resource: file:///b, application/octet-stream]",
            ),
        ] {
            let block = serde_json::from_value(block).unwrap();
            assert_eq!(content_block_text(&block).as_deref(), Some(expected));
        }
    }

    #[tokio::test]
    async fn acp_silent_handshake_expires() {
        let mut spec = fixture_spec(BTreeMap::new());
        spec.args = vec!["-c".into(), "import time; time.sleep(30)".into()];
        spec.timeouts.acp_connect_ms = 100;
        let error = AcpSessionHandle::connect(spec, None).await.err().unwrap();
        assert!(error.contains("initialization timed out"), "{error}");
    }

    #[tokio::test]
    async fn legacy_model_switch_and_unadvertised_image_rejection() {
        let mut spec = fixture_spec(BTreeMap::new());
        spec.args = vec![
            "-c".into(),
            r#"
import json, sys
for line in sys.stdin:
    req = json.loads(line)
    if req["method"] == "initialize":
        result = dict(protocolVersion=1, agentCapabilities={})
    elif req["method"] == "session/new":
        result = dict(sessionId="s", models=dict(currentModelId="a", availableModels=[
            dict(modelId="a", name="A"), dict(modelId="b", name="B")]))
    else:
        assert req["method"] == "session/set_model"
        assert req["params"] == dict(sessionId="s", modelId="b")
        result = {}
    print(json.dumps(dict(jsonrpc="2.0", id=req["id"], result=result)), flush=True)
"#
            .into(),
        ];
        let handle = AcpSessionHandle::connect(spec, None).await.unwrap();
        assert_eq!(handle.current_model().as_deref(), Some("a"));
        let options = handle.config_options();
        assert_eq!(options[0].options[1].name, "B");
        let (tx, _rx) = mpsc::unbounded_channel();
        let (_cancel, cancel_rx) = oneshot::channel();
        let image = AcpImage {
            data: "YWJj".into(),
            mime: "image/png".into(),
        };
        let err = handle
            .prompt("test".into(), vec![image], tx, cancel_rx)
            .await
            .unwrap_err();
        assert!(err.contains("promptCapabilities.image"));
        handle
            .set_config_option(options[0].id.clone(), "b".into())
            .await
            .unwrap();
        assert_eq!(handle.current_model().as_deref(), Some("b"));
        handle.close().await;
    }

    #[tokio::test]
    async fn restore_and_fork_use_advertised_methods_and_external_ids() {
        for (method, returned) in [
            ("session/load", "parent"),
            ("session/resume", "parent"),
            ("session/fork", "child"),
            ("session/fork", "parent"),
        ] {
            let mut spec = fixture_spec(BTreeMap::new());
            spec.args = vec![
                "-c".into(),
                r#"
import json, sys
method, returned = sys.argv[1:]
for line in sys.stdin:
    req = json.loads(line)
    if req['method'] == 'initialize':
        result = dict(protocolVersion=1, agentCapabilities=dict(
            loadSession=method == 'session/load', sessionCapabilities=dict(resume={}, fork={})))
    else:
        assert req['method'] == method and req['params']['sessionId'] == 'parent'
        for sid, names in [(returned, ['compact']), (returned, []), ('other', ['compact'])]:
            update = dict(sessionUpdate='available_commands_update',
                          availableCommands=[dict(name=n, description=n) for n in names])
            print(json.dumps(dict(jsonrpc='2.0', method='session/update',
                                  params=dict(sessionId=sid, update=update))), flush=True)
        if method == 'session/resume':
            for update in [dict(sessionUpdate='current_mode_update', currentModeId='plan'),
                           dict(sessionUpdate='config_option_update', configOptions=[dict(
                               id='mode', name='Mode', category='mode', type='select',
                               currentValue='build', options=[dict(value='build', name='Build')])])]:
                print(json.dumps(dict(jsonrpc='2.0', method='session/update',
                                      params=dict(sessionId=returned, update=update))), flush=True)
        result = dict(sessionId=returned) if method == 'session/fork' else {}
    print(json.dumps(dict(jsonrpc='2.0', id=req['id'], result=result)), flush=True)
"#
                .into(),
                method.into(),
                returned.into(),
            ];
            let opened = if method == "session/fork" {
                AcpSessionHandle::fork_with_services(
                    spec,
                    "parent".into(),
                    std::sync::Arc::new(|| None),
                )
                .await
            } else {
                AcpSessionHandle::connect(spec, Some("parent".into())).await
            };
            if method == "session/fork" && returned == "parent" {
                assert!(opened.err().unwrap().contains("independent session ID"));
            } else {
                let handle = opened.unwrap();
                assert_eq!(handle.acp_session_id(), returned);
                assert_eq!(handle.commands(), Some(vec![]));
                if method == "session/resume" {
                    assert_eq!(handle.config_options()[0].current_value, "build");
                }
                handle.close().await;
            }
        }
    }

    #[tokio::test]
    async fn load_with_legacy_modes_keeps_replayed_config_options() {
        let mut spec = fixture_spec(BTreeMap::new());
        spec.args = vec![
            "-c".into(),
            r#"
import json, sys

def send(**message):
    print(json.dumps(dict(jsonrpc="2.0", **message)), flush=True)

for line in sys.stdin:
    req = json.loads(line)
    if req["method"] == "initialize":
        assert req["params"]["clientCapabilities"]["session"]["compaction"] == {}
        send(id=req["id"], result=dict(protocolVersion=1, agentCapabilities=dict(loadSession=True)))
    elif req["method"] == "session/load":
        def update(kind, **fields):
            send(method="session/update", params=dict(
                sessionId=req["params"]["sessionId"], update=dict(sessionUpdate=kind, **fields)))

        update("config_option_update", configOptions=[dict(
            id="model", name="Model", category="model", type="select",
            currentValue="replayed", options=[dict(value="replayed", name="Replayed")])])
        update("current_mode_update", currentModeId="plan")
        update("available_commands_update", availableCommands=[dict(name="compact", description="Summarize")])
        update("available_commands_update", availableCommands=[])
        update("usage_update", used=100, size=128000)
        send(id=req["id"], result=dict(models=dict(currentModelId="old", availableModels=[]),
            modes=dict(currentModeId="build", availableModes=[
            dict(id="build", name="Build"), dict(id="plan", name="Plan")])))
"#
            .into(),
        ];
        let handle = AcpSessionHandle::connect(spec, Some("fixture".into()))
            .await
            .unwrap();
        let options = handle.config_options();
        assert_eq!(options.len(), 2);
        assert!(
            options
                .iter()
                .any(|o| o.id == "model" && o.current_value == "replayed")
        );
        assert!(
            options
                .iter()
                .any(|o| o.id == LEGACY_MODE_CONFIG_ID && o.current_value == "plan")
        );
        assert_eq!(handle.commands(), Some(vec![]));
        assert_eq!(handle.last_usage(), Some((100, 128000, None)));
        handle.close().await;
    }

    #[test]
    fn compaction_status_preserves_wire_spelling() {
        let update = serde_json::from_value(serde_json::json!({
            "sessionUpdate": "compaction_update", "compactionId": "c1", "status": "in_progress"
        }))
        .unwrap();
        assert!(matches!(
            translate_update(update, true),
            Some(AcpEvent::Compaction { id, status }) if id == "c1" && status == "in_progress"
        ));
    }

    #[test]
    fn idle_update_translation_skips_text_and_tools() {
        for update in [
            serde_json::json!({
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": "replayed text"},
            }),
            serde_json::json!({
                "sessionUpdate": "agent_thought_chunk",
                "content": {"type": "text", "text": "replayed thought"},
            }),
            serde_json::json!({
                "sessionUpdate": "tool_call", "toolCallId": "call", "title": "Tool",
                "kind": "execute", "status": "in_progress",
            }),
            serde_json::json!({
                "sessionUpdate": "tool_call_update", "toolCallId": "call", "status": "completed",
            }),
        ] {
            assert!(
                translate_update(serde_json::from_value(update.clone()).unwrap(), false).is_none()
            );
            assert!(translate_update(serde_json::from_value(update).unwrap(), true).is_some());
        }
    }

    #[tokio::test]
    async fn fork_and_resume_without_load_use_external_child_id() {
        let spec = || fixture_spec(BTreeMap::from([("ACP_FORK_RESUME".into(), "1".into())]));
        let child = AcpSessionHandle::fork_with_services(
            spec(),
            "fixture-acp-sess-1".into(),
            std::sync::Arc::new(|| None),
        )
        .await
        .unwrap();
        let id = child.acp_session_id().to_owned();
        assert_eq!(id, "fixture-acp-sess-1-fork");
        child.close().await;
        let restored = AcpSessionHandle::connect(spec(), Some(id.clone()))
            .await
            .unwrap();
        assert_eq!(restored.acp_session_id(), id);
        assert_eq!(restored.config_options()[0].current_value, "build");
        restored.close().await;
    }

    #[tokio::test]
    async fn cancelling_pending_compaction_discards_the_early_end_turn() {
        let handle = AcpSessionHandle::connect(fixture_spec(BTreeMap::new()), None)
            .await
            .unwrap();
        let (events, mut updates) = mpsc::unbounded_channel();
        let (cancel, cancelled) = oneshot::channel();
        let prompt = handle.prompt("/compact stalled".into(), Vec::new(), events, cancelled);
        let cancel_pending = async {
            while let Some(event) = updates.recv().await {
                if matches!(event, AcpEvent::Compaction { .. }) {
                    cancel.send(()).unwrap();
                    return;
                }
            }
            panic!("missing compaction update");
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(prompt, cancel_pending)
        })
        .await
        .unwrap();
        assert_eq!(result.unwrap().0, AcpStopReason::Cancelled);
        assert!(!handle.is_alive());
        let restored = AcpSessionHandle::connect(
            fixture_spec(BTreeMap::new()),
            Some(handle.acp_session_id().to_owned()),
        )
        .await
        .unwrap();
        assert_eq!(restored.acp_session_id(), handle.acp_session_id());
        restored.close().await;
    }

    #[tokio::test]
    async fn persistent_process_streams_multiturn_config_permission_cancel_and_crash() {
        // 1. Connect once and run two turns on the SAME persistent process + config option update.
        let handle = AcpSessionHandle::connect(fixture_spec(BTreeMap::new()), None)
            .await
            .unwrap();
        assert_eq!(handle.acp_session_id(), "fixture-acp-sess-1");
        assert!(handle.supports_load());
        assert!(handle.is_alive());
        assert_eq!(handle.config_options().len(), 1);
        assert_eq!(handle.config_options()[0].current_value, "build");

        let (cancel, cancelled) = oneshot::channel();
        cancel.send(()).unwrap();
        let (events, mut updates) = mpsc::unbounded_channel();
        let (stop, _) = handle
            .prompt("CRASH_EXIT".into(), Vec::new(), events, cancelled)
            .await
            .unwrap();
        assert_eq!(stop, AcpStopReason::Cancelled);
        assert!(updates.recv().await.is_none());

        let (tx1, mut rx1) = mpsc::unbounded_channel();
        let (_c1_tx, c1_rx) = oneshot::channel();
        let (stop1, _) = handle
            .prompt("first".into(), Vec::new(), tx1, c1_rx)
            .await
            .unwrap();
        assert_eq!(stop1, AcpStopReason::EndTurn);
        let mut text1 = String::new();
        let mut saw_thought = false;
        let mut saw_tool = false;
        let mut saw_plan = false;
        let mut saw_usage = false;
        while let Ok(ev) = rx1.try_recv() {
            match ev {
                AcpEvent::TextDelta(t) => text1.push_str(&t),
                AcpEvent::ThoughtDelta(t) if t.contains("turn 1") => saw_thought = true,
                AcpEvent::ToolCall(_) => saw_tool = true,
                AcpEvent::Plan(steps) if steps.len() == 2 => saw_plan = true,
                AcpEvent::Usage { used: 100, .. } => saw_usage = true,
                _ => {}
            }
        }
        assert_eq!(text1, "echo[1|build]: first");
        assert!(saw_thought && saw_tool && saw_plan && saw_usage);

        // Update config option on the same live session.
        let updated = handle
            .set_config_option("mode".into(), "plan".into())
            .await
            .unwrap();
        assert_eq!(updated[0].current_value, "plan");

        // Second turn proves same persistent process (turn counter = 2, mode = plan).
        let (tx2, mut rx2) = mpsc::unbounded_channel();
        let (_c2_tx, c2_rx) = oneshot::channel();
        let (stop2, _) = handle
            .prompt("second".into(), Vec::new(), tx2, c2_rx)
            .await
            .unwrap();
        assert_eq!(stop2, AcpStopReason::EndTurn);
        let mut text2 = String::new();
        while let Ok(ev) = rx2.try_recv() {
            if let AcpEvent::TextDelta(t) = ev {
                text2.push_str(&t);
            }
        }
        assert_eq!(text2, "echo[2|plan]: second");

        // 2. Interactive permission request (accept AND reject, never auto-approved).
        for (allow, expected) in [(true, "perm=allow_once"), (false, "perm=reject_once")] {
            let (tx, mut rx) = mpsc::unbounded_channel();
            let (_c_tx, c_rx) = oneshot::channel();
            let h = handle.clone();
            let prompt_task =
                tokio::spawn(
                    async move { h.prompt("ASK_PERM".into(), Vec::new(), tx, c_rx).await },
                );
            let mut reply_text = String::new();
            let mut saw_perm = false;
            while let Some(ev) = rx.recv().await {
                match ev {
                    AcpEvent::Permission(perm) => {
                        saw_perm = true;
                        let opt = perm
                            .options
                            .iter()
                            .find(|o| o.allows == allow)
                            .unwrap()
                            .id
                            .clone();
                        let _ = perm.respond.send(AcpPermissionReply::Selected(opt));
                    }
                    AcpEvent::TextDelta(t) => reply_text.push_str(&t),
                    _ => {}
                }
            }
            let (stop, _) = prompt_task.await.unwrap().unwrap();
            assert_eq!(stop, AcpStopReason::EndTurn);
            assert!(saw_perm);
            assert!(reply_text.contains(expected), "{reply_text}");
        }

        // 3. In-flight cancellation sends ACP session/cancel and settles as Cancelled.
        let (tx_c, mut rx_c) = mpsc::unbounded_channel();
        let (cancel_tx, cancel_rx) = oneshot::channel();
        let h = handle.clone();
        let cancel_task = tokio::spawn(async move {
            h.prompt("SLOW_CANCEL".into(), Vec::new(), tx_c, cancel_rx)
                .await
        });
        // Wait for initial streaming delta to confirm prompt is actively running.
        let first_ev = tokio::time::timeout(Duration::from_secs(5), rx_c.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(first_ev, AcpEvent::TextDelta(ref t) if t.contains("working")));
        let _ = cancel_tx.send(());
        let (stop_c, _) = cancel_task.await.unwrap().unwrap();
        assert_eq!(stop_c, AcpStopReason::Cancelled);

        // 4. Child crash mid-prompt reports error and marks handle dead.
        let (tx_x, _rx_x) = mpsc::unbounded_channel();
        let (_cx_tx, cx_rx) = oneshot::channel();
        let crash_res = handle
            .prompt("CRASH_EXIT".into(), Vec::new(), tx_x, cx_rx)
            .await;
        assert!(crash_res.is_err());
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!handle.is_alive());

        // 5. Reconnect succeeds with loadSession=true and explicitly fails with loadSession=false.
        let resumed = AcpSessionHandle::connect(
            fixture_spec(BTreeMap::new()),
            Some("fixture-acp-sess-1".into()),
        )
        .await
        .unwrap();
        assert_eq!(resumed.acp_session_id(), "fixture-acp-sess-1");
        resumed.close().await;

        let no_load_err = AcpSessionHandle::connect(
            fixture_spec(BTreeMap::from([("ACP_NO_LOAD".into(), "1".into())])),
            Some("fixture-acp-sess-1".into()),
        )
        .await;
        assert!(no_load_err.is_err());
    }

    #[test]
    fn per_agent_security_adapters_match_each_agent() {
        let mk_opt =
            |id: &str, category: Option<&str>, current: &str, values: &[&str]| AcpConfigOption {
                id: id.into(),
                name: id.into(),
                description: None,
                category: category.map(str::to_owned),
                current_value: current.into(),
                options: values
                    .iter()
                    .map(|v| AcpConfigChoice {
                        value: (*v).into(),
                        name: (*v).into(),
                        description: None,
                    })
                    .collect(),
            };
        let low_perms = praxis_config::config::Permissions::parse("low").unwrap();
        let full_perms = praxis_config::config::Permissions::parse("full-access").unwrap();

        // Codex exposes native read-only / workspace-write / agent / agent-full-access without duplicate permissions dropdown.
        let codex = AcpAgentKind::detect(Some("@agentclientprotocol/codex-acp"), Some("codex"));
        assert_eq!(codex, AcpAgentKind::Codex);
        let mut codex_opts = vec![mk_opt(
            "mode",
            Some("mode"),
            "workspace-write",
            &["read-only", "workspace-write", "agent", "agent-full-access"],
        )];
        codex.augment_config_options(&mut codex_opts, &low_perms);
        assert_eq!(codex_opts.len(), 1);
        assert_eq!(
            codex.map_praxis_preset("full-access", &codex_opts),
            Some(("mode".into(), "agent-full-access".into()))
        );
        assert_eq!(
            codex.map_praxis_preset("auto", &codex_opts),
            Some(("mode".into(), "agent".into()))
        );
        assert_eq!(
            codex.sync_praxis_preset_from_option("mode", Some("mode"), "agent-full-access"),
            Some("full-access")
        );

        // GitHub Copilot exposes native `allow_all` (Manual / Assisted / Allow All).
        let copilot = AcpAgentKind::detect(Some("Copilot"), Some("copilot"));
        assert_eq!(copilot, AcpAgentKind::Copilot);
        let mut copilot_opts = vec![
            mk_opt(
                "mode",
                Some("mode"),
                "https://agentclientprotocol.com/protocol/session-modes#agent",
                &[
                    "https://agentclientprotocol.com/protocol/session-modes#agent",
                    "https://agentclientprotocol.com/protocol/session-modes#plan",
                    "https://agentclientprotocol.com/protocol/session-modes#autopilot",
                ],
            ),
            mk_opt(
                "allow_all",
                Some("permissions"),
                "off",
                &["off", "auto", "on"],
            ),
        ];
        copilot.augment_config_options(&mut copilot_opts, &low_perms);
        assert_eq!(copilot_opts.len(), 2);
        assert_eq!(
            copilot.map_praxis_preset("full-access", &copilot_opts),
            Some(("allow_all".into(), "on".into()))
        );
        assert_eq!(
            copilot.map_praxis_preset("auto", &copilot_opts),
            Some(("allow_all".into(), "auto".into()))
        );
        assert_eq!(
            copilot.sync_praxis_preset_from_option("allow_all", Some("permissions"), "on"),
            Some("full-access")
        );

        // Gemini CLI maps full-access -> yolo and auto -> auto_edit.
        let gemini = AcpAgentKind::detect(Some("Gemini CLI"), Some("gemini"));
        assert_eq!(gemini, AcpAgentKind::Gemini);
        let gemini_opts = vec![mk_opt(
            "mode",
            Some("mode"),
            "default",
            &["default", "auto_edit", "yolo", "plan"],
        )];
        assert_eq!(
            gemini.map_praxis_preset("full-access", &gemini_opts),
            Some(("mode".into(), "yolo".into()))
        );
        assert_eq!(
            gemini.map_praxis_preset("auto", &gemini_opts),
            Some(("mode".into(), "auto_edit".into()))
        );

        // Goose maps full-access -> auto and auto -> smart_approve.
        let goose = AcpAgentKind::detect(Some("goose"), Some("goose"));
        assert_eq!(goose, AcpAgentKind::Goose);
        let goose_opts = vec![mk_opt(
            "mode",
            Some("mode"),
            "approve",
            &["approve", "smart_approve", "auto"],
        )];
        assert_eq!(
            goose.map_praxis_preset("full-access", &goose_opts),
            Some(("mode".into(), "auto".into()))
        );
        assert_eq!(
            goose.map_praxis_preset("auto", &goose_opts),
            Some(("mode".into(), "smart_approve".into()))
        );

        // Command Code maps full-access -> bypass and keeps its 5 native modes untouched.
        let cc = AcpAgentKind::detect(Some("Command Code"), Some("command-code"));
        assert_eq!(cc, AcpAgentKind::CommandCode);
        let mut cc_opts = vec![mk_opt(
            LEGACY_MODE_CONFIG_ID,
            Some("mode"),
            "default",
            &["default", "auto-accept", "plan", "dont-ask", "bypass"],
        )];
        cc.augment_config_options(&mut cc_opts, &low_perms);
        assert_eq!(cc_opts.len(), 1);
        assert_eq!(
            cc.map_praxis_preset("full-access", &cc_opts),
            Some((LEGACY_MODE_CONFIG_ID.into(), "bypass".into()))
        );

        // AGY appends Full access to its native [default, accept-edits, auto, plan] mode option.
        let agy = AcpAgentKind::detect(Some("Antigravity"), Some("agy"));
        assert_eq!(agy, AcpAgentKind::Agy);
        let mut agy_opts = vec![mk_opt(
            "mode",
            Some("mode"),
            "auto",
            &["default", "accept-edits", "auto", "plan"],
        )];
        agy.augment_config_options(&mut agy_opts, &full_perms);
        assert_eq!(agy_opts.len(), 1);
        assert!(
            agy_opts[0]
                .options
                .iter()
                .any(|c| c.value == AGY_FULL_ACCESS_MODE_VALUE)
        );
        assert_eq!(agy_opts[0].current_value, AGY_FULL_ACCESS_MODE_VALUE);

        // OpenCode only advertises build/plan so it receives the adapted Permission option using OpenCode's own names.
        let oc = AcpAgentKind::detect(Some("OpenCode"), Some("opencode"));
        assert_eq!(oc, AcpAgentKind::OpenCode);
        let mut oc_opts = vec![mk_opt("mode", Some("mode"), "build", &["build", "plan"])];
        oc.augment_config_options(&mut oc_opts, &full_perms);
        assert_eq!(oc_opts.len(), 2);
        assert_eq!(oc_opts[1].id, PRAXIS_PERMISSIONS_CONFIG_ID);
        assert_eq!(oc_opts[1].current_value, "allow");

        // Copilot companion updates keep `mode` and `allow_all` synchronized.
        let copilot_plan_sync = copilot.companion_updates_on_option_change(
            "mode",
            Some("mode"),
            "https://agentclientprotocol.com/protocol/session-modes#plan",
            &[
                copilot_opts[0].clone(),
                mk_opt(
                    "allow_all",
                    Some("permissions"),
                    "on",
                    &["off", "auto", "on"],
                ),
            ],
        );
        assert_eq!(copilot_plan_sync, vec![("allow_all".into(), "off".into())]);

        // Factory Droid disables ACP mcpServers injection and exposes Droid's Autonomy levels.
        let droid = AcpAgentKind::detect(Some("Factory Droid"), Some("factory-droid"));
        assert_eq!(droid, AcpAgentKind::FactoryDroid);
        assert!(!droid.supports_mcp_servers());
        let mut droid_opts = Vec::new();
        droid.augment_config_options(&mut droid_opts, &full_perms);
        assert_eq!(droid_opts.len(), 1);
        assert_eq!(droid_opts[0].name, "Autonomy");
        assert_eq!(droid_opts[0].current_value, "skip-permissions-unsafe");

        // Kiro uses Kiro's native Tool Trust vocabulary.
        let kiro = AcpAgentKind::detect(Some("Kiro CLI"), Some("kiro"));
        assert_eq!(kiro, AcpAgentKind::Kiro);
        let mut kiro_opts = Vec::new();
        kiro.augment_config_options(&mut kiro_opts, &full_perms);
        assert_eq!(kiro_opts[0].name, "Tool Trust");
        assert_eq!(kiro_opts[0].current_value, "trust-all");

        // Chooser detection skips auto-approve when multiple allow_once choices exist.
        let normal_perm = vec![
            AcpPermissionOption {
                id: "once".into(),
                name: "Allow once".into(),
                kind: "allow_once".into(),
                allows: true,
            },
            AcpPermissionOption {
                id: "always".into(),
                name: "Allow always".into(),
                kind: "allow_always".into(),
                allows: true,
            },
            AcpPermissionOption {
                id: "deny".into(),
                name: "Reject".into(),
                kind: "reject_once".into(),
                allows: false,
            },
        ];
        assert!(!is_chooser_permission_request(&normal_perm));
        let chooser_perm = vec![
            AcpPermissionOption {
                id: "impl_auto".into(),
                name: "Implement with Auto".into(),
                kind: "allow_once".into(),
                allows: true,
            },
            AcpPermissionOption {
                id: "impl_bypass".into(),
                name: "Implement with Bypass".into(),
                kind: "allow_once".into(),
                allows: true,
            },
        ];
        assert!(is_chooser_permission_request(&chooser_perm));
    }

    #[test]
    fn extracts_codex_and_agy_subagent_metadata_from_tool_calls() {
        let codex_spawn = serde_json::json!({
            "prompt": "Read Cargo.toml version",
            "senderThreadId": "01a29c7f-67d8",
            "receiverThreadIds": ["01a29c7f-aa87"],
            "agentsStates": {
                "01a29c7f-aa87": {"status": "pendingInit", "message": null}
            },
            "model": "gpt-6.3-astra",
            "reasoningEffort": "low",
            "status": "completed"
        });
        let spawned = extract_acp_subagent(
            AcpAgentKind::Codex,
            "spawnAgent",
            Some(&codex_spawn),
            None,
            None,
        )
        .expect("codex spawnAgent");
        assert_eq!(spawned.provider, "codex");
        assert_eq!(spawned.action, "spawn");
        assert_eq!(spawned.model.as_deref(), Some("gpt-6.3-astra"));
        assert_eq!(spawned.reasoning_effort.as_deref(), Some("low"));
        assert_eq!(spawned.prompt.as_deref(), Some("Read Cargo.toml version"));
        assert_eq!(spawned.agents.len(), 1);
        assert_eq!(spawned.agents[0].id, "01a29c7f-aa87");
        assert_eq!(spawned.agents[0].status.as_deref(), Some("pendingInit"));
        assert!(!spawned.any_child_failed());

        let codex_wait = serde_json::json!({
            "prompt": null,
            "senderThreadId": "01a29c7f-67d8",
            "receiverThreadIds": ["01a29c7f-aa87"],
            "agentsStates": {
                "01a29c7f-aa87": {"status": "completed", "message": "0.6.1"}
            },
            "status": "completed"
        });
        let waited =
            extract_acp_subagent(AcpAgentKind::Codex, "wait", Some(&codex_wait), None, None)
                .expect("codex wait");
        assert_eq!(waited.action, "wait");
        assert_eq!(waited.agents[0].message.as_deref(), Some("0.6.1"));
        assert_eq!(
            waited.format_output().as_deref(),
            Some("[01a29c7f-aa8] completed: 0.6.1")
        );

        let codex_failed = serde_json::json!({
            "receiverThreadIds": ["child-1"],
            "agentsStates": {
                "child-1": {"status": "failed", "message": "timeout"}
            }
        });
        let failed =
            extract_acp_subagent(AcpAgentKind::Codex, "wait", Some(&codex_failed), None, None)
                .expect("codex failed wait");
        assert!(failed.any_child_failed());
        assert_eq!(failed.first_failure_message().as_deref(), Some("timeout"));

        let agy_invoke = serde_json::json!({
            "TypeName": "research",
            "Role": "Cargo Version Checker",
            "Prompt": "Read Cargo.toml and return the version.",
            "Model": "flash"
        });
        let agy_out = serde_json::json!({"conversationId": "conv-999"});
        let agy = extract_acp_subagent(
            AcpAgentKind::Agy,
            "Run invoke_subagent",
            Some(&agy_invoke),
            Some(&agy_out),
            None,
        )
        .expect("agy invoke_subagent");
        assert_eq!(agy.provider, "agy");
        assert_eq!(agy.action, "spawn");
        assert_eq!(agy.label, "Cargo Version Checker (research)");
        assert_eq!(agy.model.as_deref(), Some("flash"));
        assert_eq!(agy.agents.len(), 1);
        assert_eq!(agy.agents[0].id, "conv-999");

        // Regular non-subagent tool calls return None.
        assert!(
            extract_acp_subagent(AcpAgentKind::Codex, "Run command", None, None, None).is_none()
        );
    }

    #[test]
    fn pi_and_opencode_detection_normalization_presets_and_subagents() {
        let mk_opt =
            |id: &str, category: Option<&str>, current: &str, values: &[&str]| AcpConfigOption {
                id: id.into(),
                name: id.into(),
                description: None,
                category: category.map(str::to_owned),
                current_value: current.into(),
                options: values
                    .iter()
                    .map(|v| AcpConfigChoice {
                        value: (*v).into(),
                        name: (*v).into(),
                        description: None,
                    })
                    .collect(),
            };

        // Detection: Pi matches pi-acp / @openma/pi-acp / pi-coding-agent / exact "pi" basename,
        // and never false-matches "copilot" or "api".
        assert_eq!(
            AcpAgentKind::detect(Some("pi-acp"), Some("npx")),
            AcpAgentKind::Pi
        );
        assert_eq!(
            AcpAgentKind::detect(Some("@openma/pi-acp"), None),
            AcpAgentKind::Pi
        );
        assert_eq!(
            AcpAgentKind::detect(Some("pi-coding-agent"), Some("custom")),
            AcpAgentKind::Pi
        );
        assert_eq!(
            AcpAgentKind::detect(None, Some("/opt/homebrew/bin/pi")),
            AcpAgentKind::Pi
        );
        assert_eq!(
            AcpAgentKind::detect(Some("Pi"), Some("pi")),
            AcpAgentKind::Pi
        );
        assert_eq!(
            AcpAgentKind::detect(Some("pi-agent"), None),
            AcpAgentKind::Pi
        );
        assert_eq!(AcpAgentKind::detect(None, Some("pi_acp")), AcpAgentKind::Pi);
        assert_eq!(
            AcpAgentKind::detect(Some("Copilot"), Some("copilot")),
            AcpAgentKind::Copilot
        );
        assert_eq!(
            AcpAgentKind::detect(Some("OpenAPI Agent"), Some("api")),
            AcpAgentKind::Generic
        );
        assert_eq!(
            AcpAgentKind::detect(Some("Rapid Agent"), Some("my-api")),
            AcpAgentKind::Generic
        );

        // OpenCode detection, normalization (agent -> mode, variant -> thought_level, model -> model),
        // and preset mapping.
        assert_eq!(
            AcpAgentKind::detect(Some("open-code"), Some("custom")),
            AcpAgentKind::OpenCode
        );
        let oc = AcpAgentKind::detect(Some("OpenCode"), Some("opencode"));
        assert_eq!(oc, AcpAgentKind::OpenCode);
        let auto_perms = praxis_config::config::Permissions::parse("auto").unwrap();
        let full_perms = praxis_config::config::Permissions::parse("full-access").unwrap();

        let mut oc_opts = vec![
            mk_opt("agent", None, "Build", &["Build", "Plan", "General"]),
            mk_opt(
                "model",
                None,
                "anthropic/claude-sonnet-4-6",
                &["anthropic/claude-sonnet-4-6"],
            ),
            mk_opt("variant", None, "high", &["low", "medium", "high", "max"]),
        ];
        oc.augment_config_options(&mut oc_opts, &auto_perms);
        assert_eq!(oc_opts[0].category.as_deref(), Some("mode"));
        assert_eq!(oc_opts[1].category.as_deref(), Some("model"));
        assert_eq!(oc_opts[2].category.as_deref(), Some("thought_level"));
        assert_eq!(oc_opts[3].id, PRAXIS_PERMISSIONS_CONFIG_ID);
        assert_eq!(oc_opts[3].current_value, "auto");
        assert_eq!(
            oc.map_praxis_preset("read-only", &oc_opts),
            Some(("agent".into(), "Plan".into()))
        );
        assert_eq!(
            oc.map_praxis_preset("auto", &oc_opts),
            Some(("agent".into(), "Build".into()))
        );
        assert_eq!(
            oc.map_praxis_preset("full-access", &oc_opts),
            Some(("agent".into(), "Build".into()))
        );
        assert_eq!(
            oc.sync_praxis_preset_from_option("agent", Some("mode"), "Plan"),
            Some("read-only")
        );
        assert_eq!(
            oc.sync_praxis_preset_from_option("agent", Some("mode"), "Build"),
            Some("low")
        );
        assert_eq!(
            oc.sync_praxis_preset_from_option("agent", Some("mode"), "general"),
            Some("low")
        );
        assert_eq!(
            AcpAgentKind::Cursor.sync_praxis_preset_from_option("mode", Some("mode"), "ask"),
            Some("read-only")
        );
        assert_eq!(
            AcpAgentKind::Cursor.sync_praxis_preset_from_option("mode", Some("mode"), "agent"),
            Some("low")
        );
        assert_eq!(
            AcpAgentKind::Kilo.sync_praxis_preset_from_option("mode", Some("mode"), "read-only"),
            Some("read-only")
        );
        assert_eq!(
            AcpAgentKind::Kilo.sync_praxis_preset_from_option("mode", Some("mode"), "code"),
            Some("low")
        );

        // Pi thinking normalization, model option, presets, and auto-approve rules.
        let pi = AcpAgentKind::detect(Some("@openma/pi-acp"), Some("pi"));
        let mut pi_opts = vec![
            mk_opt(
                "thinking",
                Some("other"),
                "medium",
                &["off", "minimal", "low", "medium", "high", "xhigh"],
            ),
            mk_opt(
                "model",
                None,
                "openai/gpt-5",
                &["openai/gpt-5", "anthropic/claude-opus-4-6"],
            ),
        ];
        pi.augment_config_options(&mut pi_opts, &full_perms);
        assert_eq!(pi_opts[0].category.as_deref(), Some("thought_level"));
        assert_eq!(pi_opts[1].category.as_deref(), Some("model"));
        assert_eq!(pi_opts[2].id, PRAXIS_PERMISSIONS_CONFIG_ID);
        assert_eq!(pi_opts[2].current_value, "full-access");

        // Pi with native mode/permissions option maps presets and honors auto vs on-request/read-only.
        let pi_native_auto = vec![mk_opt(
            "mode",
            Some("mode"),
            "auto",
            &["read-only", "low", "auto", "full-access"],
        )];
        assert_eq!(
            pi.map_praxis_preset("read-only", &pi_native_auto),
            Some(("mode".into(), "read-only".into()))
        );
        assert_eq!(
            pi.map_praxis_preset("auto", &pi_native_auto),
            Some(("mode".into(), "auto".into()))
        );
        assert_eq!(
            pi.map_praxis_preset("full-access", &pi_native_auto),
            Some(("mode".into(), "full-access".into()))
        );
        assert_eq!(
            pi.sync_praxis_preset_from_option("mode", Some("mode"), "auto"),
            Some("auto")
        );

        // Directory segment named "pi" must not misclassify another agent as Pi.
        assert_eq!(
            AcpAgentKind::detect(None, Some("/Users/pi/bin/custom-agent")),
            AcpAgentKind::Generic
        );
        assert_eq!(
            AcpAgentKind::detect(Some("Custom Agent"), Some("/opt/pi/my-bot")),
            AcpAgentKind::Generic
        );

        // OpenCode `task` subagent extraction (spawn & resume) + Pi `subagent` extraction.
        let oc_task = serde_json::json!({
            "subagent_type": "explore",
            "description": "Find ACP handlers",
            "prompt": "Search src/ for AcpAgentKind call sites",
            "session_id": "ses_oc_123"
        });
        let oc_sub =
            extract_acp_subagent(AcpAgentKind::OpenCode, "task", Some(&oc_task), None, None)
                .expect("opencode task subagent");
        assert_eq!(oc_sub.provider, "opencode");
        assert_eq!(oc_sub.action, "resume");
        assert_eq!(oc_sub.label, "Find ACP handlers (explore)");
        assert_eq!(
            oc_sub.prompt.as_deref(),
            Some("Search src/ for AcpAgentKind call sites")
        );
        assert_eq!(oc_sub.agents.len(), 1);
        assert_eq!(oc_sub.agents[0].id, "ses_oc_123");

        let pi_task = serde_json::json!({
            "agent": "reviewer",
            "task": "Audit auth token refresh",
            "thinking": "high"
        });
        let pi_out = serde_json::json!({"session_id": "pi-sub-42"});
        let pi_sub = extract_acp_subagent(
            AcpAgentKind::Pi,
            "subagent",
            Some(&pi_task),
            Some(&pi_out),
            None,
        )
        .expect("pi subagent");
        assert_eq!(pi_sub.provider, "pi");
        assert_eq!(pi_sub.action, "spawn");
        assert_eq!(pi_sub.label, "Subagent (reviewer)");
        assert_eq!(pi_sub.prompt.as_deref(), Some("Audit auth token refresh"));
        assert_eq!(pi_sub.reasoning_effort.as_deref(), Some("high"));
        assert_eq!(pi_sub.agents.len(), 1);
        assert_eq!(pi_sub.agents[0].id, "pi-sub-42");
    }

    #[test]
    fn copilot_agent_mode_resets_allow_all_and_syncs_default_preset() {
        let mk_opt =
            |id: &str, category: Option<&str>, current: &str, values: &[&str]| AcpConfigOption {
                id: id.into(),
                name: id.into(),
                description: None,
                category: category.map(str::to_owned),
                current_value: current.into(),
                options: values
                    .iter()
                    .map(|v| AcpConfigChoice {
                        value: (*v).into(),
                        name: (*v).into(),
                        description: None,
                    })
                    .collect(),
            };
        let copilot = AcpAgentKind::detect(Some("Copilot"), Some("copilot"));
        let mode_opt = mk_opt(
            "mode",
            Some("mode"),
            "https://agentclientprotocol.com/protocol/session-modes#agent",
            &[
                "https://agentclientprotocol.com/protocol/session-modes#agent",
                "https://agentclientprotocol.com/protocol/session-modes#plan",
                "https://agentclientprotocol.com/protocol/session-modes#autopilot",
            ],
        );

        let opts_with_on = vec![
            mode_opt.clone(),
            mk_opt(
                "allow_all",
                Some("permissions"),
                "on",
                &["off", "auto", "on"],
            ),
        ];
        assert_eq!(
            copilot.companion_updates_on_option_change(
                "mode",
                Some("mode"),
                "https://agentclientprotocol.com/protocol/session-modes#agent",
                &opts_with_on,
            ),
            vec![("allow_all".into(), "off".into())]
        );
        assert_eq!(
            copilot.companion_updates_on_option_change(
                "mode",
                Some("mode"),
                "agent",
                &opts_with_on
            ),
            vec![("allow_all".into(), "off".into())]
        );

        let opts_with_auto = vec![
            mode_opt.clone(),
            mk_opt(
                "allow_all",
                Some("permissions"),
                "auto",
                &["off", "auto", "on"],
            ),
        ];
        assert_eq!(
            copilot.companion_updates_on_option_change(
                "mode",
                Some("mode"),
                "https://agentclientprotocol.com/protocol/session-modes#agent",
                &opts_with_auto,
            ),
            vec![("allow_all".into(), "off".into())]
        );

        let opts_with_off = vec![
            mode_opt,
            mk_opt(
                "allow_all",
                Some("permissions"),
                "off",
                &["off", "auto", "on"],
            ),
        ];
        assert!(
            copilot
                .companion_updates_on_option_change(
                    "mode",
                    Some("mode"),
                    "https://agentclientprotocol.com/protocol/session-modes#agent",
                    &opts_with_off,
                )
                .is_empty()
        );

        assert_eq!(
            copilot.sync_praxis_preset_from_option(
                "mode",
                Some("mode"),
                "https://agentclientprotocol.com/protocol/session-modes#agent",
            ),
            Some("low")
        );
        assert_eq!(
            copilot.sync_praxis_preset_from_option("mode", Some("mode"), "agent"),
            Some("low")
        );
        assert_eq!(
            copilot.sync_praxis_preset_from_option(
                "mode",
                Some("mode"),
                "https://agentclientprotocol.com/protocol/session-modes#autopilot",
            ),
            Some("full-access")
        );
        assert_eq!(
            copilot.sync_praxis_preset_from_option(
                "mode",
                Some("mode"),
                "https://agentclientprotocol.com/protocol/session-modes#plan",
            ),
            Some("read-only")
        );
        assert_eq!(
            copilot.map_praxis_preset("low", &opts_with_off),
            Some(("allow_all".into(), "off".into()))
        );
        assert_eq!(
            copilot.sync_praxis_preset_from_option("allow_all", Some("permissions"), "off"),
            Some("low")
        );
    }

    #[test]
    fn agy_subagent_extraction_requires_agy_agent_kind() {
        let send_input = serde_json::json!({
            "Recipient": "worker-1",
            "Message": "report status"
        });
        let swarm_input = serde_json::json!({
            "action": "status",
            "Name": "worker-1"
        });

        for kind in [
            AcpAgentKind::Codex,
            AcpAgentKind::Claude,
            AcpAgentKind::OpenCode,
            AcpAgentKind::Generic,
        ] {
            assert!(
                extract_acp_subagent(kind, "send_message", Some(&send_input), None, None).is_none()
            );
            assert!(
                extract_acp_subagent(kind, "Run send_message", Some(&send_input), None, None)
                    .is_none()
            );
            assert!(extract_acp_subagent(kind, "swarm", Some(&swarm_input), None, None).is_none());
        }

        let agy_send = extract_acp_subagent(
            AcpAgentKind::Agy,
            "send_message",
            Some(&send_input),
            None,
            None,
        )
        .expect("agy send_message");
        assert_eq!(agy_send.provider, "agy");
        assert_eq!(agy_send.action, "send");
        assert_eq!(agy_send.prompt.as_deref(), Some("report status"));
        assert_eq!(agy_send.agents.len(), 1);
        assert_eq!(agy_send.agents[0].id, "worker-1");
    }
}
