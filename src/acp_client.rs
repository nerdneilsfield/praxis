//! Long-lived ACP v1 stdio process client used by Daemon ACP sessions.
//!
//! Owns one persistent ACP child process per active external session, serializes
//! prompts and cancellation on that connection, streams typed `SessionUpdate`
//! events, and forwards interactive `session/request_permission` calls without
//! auto-approving.

use crate::Result;
use agent_client_protocol::{
    AcpAgent, AcpAgentConfig, Agent, Client,
    schema::ProtocolVersion,
    v1::{
        ConnectionTo, Responder,
        schema::{
            CancelNotification, CloseSessionRequest, ContentBlock, EnvVariable, ImageContent,
            Implementation, InitializeRequest, LoadSessionRequest, McpServer, McpServerStdio,
            NewSessionRequest, PermissionOptionKind, PlanEntryStatus, PromptRequest,
            PromptResponse, RequestPermissionOutcome, RequestPermissionRequest,
            RequestPermissionResponse, SelectedPermissionOutcome, SessionConfigKind,
            SessionConfigOption, SessionConfigOptionCategory, SessionConfigSelectOptions,
            SessionId, SessionModeState, SessionNotification, SessionUpdate,
            SetSessionConfigOptionRequest, SetSessionModeRequest, StopReason, TextContent,
            ToolCallContent, ToolCallStatus, ToolKind,
        },
    },
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    path::PathBuf,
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

/// How long to wait for an external ACP agent process to complete `initialize`
/// and `session/new` or `session/load`.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// Base64-encoded image attachment sent to an external ACP agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AcpImage {
    pub data: String,
    pub mime: String,
}

/// Stdio MCP server specification injected into an ACP session via `mcpServers`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AcpMcpServerSpec {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
}

/// Structured process launch configuration for an ACP agent profile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AcpLaunchSpec {
    pub profile: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub workspace: PathBuf,
    pub mcp_servers: Vec<AcpMcpServerSpec>,
    pub inject_mcp: bool,
}

impl AcpLaunchSpec {
    pub fn validate(&self) -> Result<()> {
        if self.command.trim().is_empty() {
            return Err("ACP profile command must not be empty".into());
        }
        if !self.workspace.is_absolute() {
            return Err("ACP workspace must be absolute".into());
        }
        if !self.workspace.is_dir() {
            return Err(
                format!("ACP workspace does not exist: {}", self.workspace.display()).into(),
            );
        }
        Ok(())
    }

    fn build_agent(&self) -> Result<AcpAgent> {
        self.validate()?;
        let config = AcpAgentConfig::new(self.command.as_str())
            .args(self.args.iter().cloned())
            .envs(self.env.iter().map(|(k, v)| (k.clone(), v.clone())));
        Ok(AcpAgent::new(config))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpConfigChoice {
    pub value: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpConfigOption {
    pub id: String,
    pub name: String,
    pub category: Option<String>,
    pub current_value: String,
    pub options: Vec<AcpConfigChoice>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpPlanStep {
    pub content: String,
    pub status: String,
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
            _ => Self::EndTurn,
        }
    }
}

pub enum AcpEvent {
    TextDelta(String),
    ThoughtDelta(String),
    ToolCall(AcpToolEvent),
    Plan(Vec<AcpPlanStep>),
    ConfigOptions(Vec<AcpConfigOption>),
    ModeChanged(String),
    Usage {
        used: u64,
        size: u64,
        cost_usd: Option<f64>,
    },
    Notice(String),
    Permission(AcpPermissionRequest),
    Disconnected(String),
}

enum AcpCommand {
    Prompt {
        text: String,
        images: Vec<AcpImage>,
        events_tx: mpsc::UnboundedSender<AcpEvent>,
        cancel_rx: oneshot::Receiver<()>,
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
    profile: String,
    acp_session_id: String,
    load_session: bool,
    agent_name: Option<String>,
    config_options: Arc<Mutex<Vec<AcpConfigOption>>>,
    config_version: Arc<AtomicU64>,
    persisted_version: Arc<AtomicU64>,
    last_usage: Arc<Mutex<Option<AcpUsageSnapshot>>>,
    last_cost_usd: Arc<Mutex<f64>>,
    alive: Arc<AtomicBool>,
    cmd_tx: mpsc::UnboundedSender<AcpCommand>,
    abort_handle: tokio::task::AbortHandle,
}

impl AcpSessionHandle {
    /// Spawn a persistent ACP agent process, run `initialize`, and either create
    /// a new ACP session or `session/load` an existing one.
    ///
    /// If `resume_session_id` is `Some` and the agent does not advertise
    /// `loadSession`, returns an explicit error without creating a new session.
    pub async fn connect(
        spec: AcpLaunchSpec,
        resume_session_id: Option<String>,
    ) -> std::result::Result<Self, String> {
        Self::connect_with_cancel(spec, resume_session_id, None).await
    }

    /// Like [`Self::connect`], bounding initialization by [`CONNECT_TIMEOUT`] and
    /// aborting the handshake immediately if `cancel` is triggered.
    pub(crate) async fn connect_with_cancel(
        spec: AcpLaunchSpec,
        resume_session_id: Option<String>,
        cancel: Option<crate::cancel::Cancellation>,
    ) -> std::result::Result<Self, String> {
        let agent = spec.build_agent().map_err(|e| e.to_string())?;
        let profile = spec.profile.clone();
        let profile_arc: Arc<str> = Arc::from(profile.as_str());
        let workspace = spec.workspace.clone();
        let acp_mcp_servers = build_acp_mcp_servers(&spec.mcp_servers);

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
        let last_usage: Arc<Mutex<Option<AcpUsageSnapshot>>> = Arc::new(Mutex::new(None));
        let pending_mode: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let active_tools: Arc<Mutex<HashMap<String, AcpToolEvent>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let alive = Arc::new(AtomicBool::new(true));
        let closing_requested = Arc::new(AtomicBool::new(false));
        let session_id_slot: Arc<Mutex<Option<String>>> =
            Arc::new(Mutex::new(resume_session_id.clone()));

        let notif_active = Arc::clone(&active_tx);
        let notif_configs = Arc::clone(&config_options);
        let notif_config_version = Arc::clone(&config_version);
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

        let join = tokio::spawn(async move {
            let init_slot = Arc::new(Mutex::new(Some(init_tx)));
            let inner_init = Arc::clone(&init_slot);
            let inner_alive = Arc::clone(&task_alive);
            let outcome = Client
                .v1()
                .name("praxis")
                .on_receive_notification(
                    async move |notification: SessionNotification, _cx| {
                        let ev = translate_update(notification.update);
                        match &ev {
                            Some(AcpEvent::ConfigOptions(opts)) => {
                                if let Ok(mut guard) = notif_configs.lock() {
                                    let preserved_legacy = (!has_mode_option(opts))
                                        .then(|| {
                                            guard
                                                .iter()
                                                .find(|o| o.id == LEGACY_MODE_CONFIG_ID)
                                                .cloned()
                                        })
                                        .flatten();
                                    *guard = opts.clone();
                                    if let Some(legacy) = preserved_legacy {
                                        guard.push(legacy);
                                    }
                                    notif_config_version.fetch_add(1, Ordering::AcqRel);
                                }
                            }
                            Some(AcpEvent::ModeChanged(mode_id)) => {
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
                            Some(AcpEvent::Usage {
                                used,
                                size,
                                cost_usd,
                            }) => {
                                if let Ok(mut guard) = notif_usage.lock() {
                                    *guard = Some((*used, *size, *cost_usd));
                                }
                            }
                            Some(AcpEvent::ToolCall(tool)) => {
                                if let Ok(mut guard) = notif_tools.lock() {
                                    if matches!(
                                        tool.status.as_deref(),
                                        Some("completed" | "failed")
                                    ) {
                                        guard.remove(&tool.id);
                                    } else {
                                        merge_tool_cache(&mut guard, tool);
                                    }
                                }
                            }
                            _ => {}
                        }
                        if let Some(ev) = ev {
                            let is_state_meta = matches!(
                                ev,
                                AcpEvent::ConfigOptions(_)
                                    | AcpEvent::ModeChanged(_)
                                    | AcpEvent::Usage { .. }
                            );
                            let tx = notif_active.lock().ok().and_then(|g| g.clone());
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
                    async move |request: RequestPermissionRequest,
                                responder: Responder<RequestPermissionResponse>,
                                _cx| {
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
                        .client_info(Implementation::new("praxis", env!("CARGO_PKG_VERSION")));
                    let init_res = cx.send_request(init_req).block_task().await?;
                    let load_session = init_res.agent_capabilities.load_session;
                    let supports_close =
                        init_res.agent_capabilities.session_capabilities.close.is_some();
                    let agent_name = init_res.agent_info.map(|info| info.name);

                    let (acp_session_id, initial_options) = match resume_session_id {
                        Some(existing_id) => {
                            if !load_session {
                                tracing::warn!(
                                    profile = &*task_profile,
                                    session_id = %existing_id,
                                    agent_name = ?agent_name,
                                    "ACP agent does not support session/load"
                                );
                                if let Some(tx) = inner_init.lock().ok().and_then(|mut g| g.take())
                                {
                                    let _ = tx.send(Err(format!(
                                        "ACP session cannot be reconnected: agent {} does not support session/load",
                                        agent_name.as_deref().unwrap_or("unknown")
                                    )));
                                }
                                return Ok(());
                            }
                            let loaded = match cx
                                .send_request(
                                    LoadSessionRequest::new(
                                        SessionId::new(existing_id.clone()),
                                        workspace.clone(),
                                    )
                                    .mcp_servers(acp_mcp_servers.clone()),
                                )
                                .block_task()
                                .await
                            {
                                Ok(loaded) => loaded,
                                Err(err) if should_retry_without_mcp(&acp_mcp_servers, &err) => {
                                    tracing::warn!(
                                        profile = &*task_profile,
                                        session_id = %existing_id,
                                        error = %format_acp_error(&err),
                                        "ACP session/load with mcpServers failed; retrying without mcpServers"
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
                                    match cx
                                        .send_request(LoadSessionRequest::new(
                                            SessionId::new(existing_id.clone()),
                                            workspace,
                                        ))
                                        .block_task()
                                        .await
                                    {
                                        Ok(loaded) => loaded,
                                        Err(retry_err) => {
                                            tracing::warn!(
                                                profile = &*task_profile,
                                                session_id = %existing_id,
                                                error = %format_acp_error(&retry_err),
                                                "ACP session/load retry without mcpServers failed"
                                            );
                                            return Err(attach_mcp_retry_context(err, &retry_err));
                                        }
                                    }
                                }
                                Err(err) => return Err(err),
                            };
                            let opts = merge_legacy_mode(
                                convert_config_options(loaded.config_options),
                                loaded.modes,
                            );
                            (SessionId::new(existing_id), opts)
                        }
                        None => {
                            let created = match cx
                                .send_request(
                                    NewSessionRequest::new(workspace.clone())
                                        .mcp_servers(acp_mcp_servers.clone()),
                                )
                                .block_task()
                                .await
                            {
                                Ok(created) => created,
                                Err(err) if should_retry_without_mcp(&acp_mcp_servers, &err) => {
                                    tracing::warn!(
                                        profile = &*task_profile,
                                        error = %format_acp_error(&err),
                                        "ACP session/new with mcpServers failed; retrying without mcpServers"
                                    );
                                    match cx
                                        .send_request(NewSessionRequest::new(workspace))
                                        .block_task()
                                        .await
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
                            let opts = merge_legacy_mode(
                                convert_config_options(created.config_options),
                                created.modes,
                            );
                            (created.session_id, opts)
                        }
                    };

                    if let Ok(mut guard) = task_session.lock() {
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
                        // Preserve ConfigOptionUpdate / CurrentModeUpdate notifications received
                        // during session/load if the response itself returned no config options.
                        if !initial_options.is_empty() {
                            *guard = initial_options;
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
                                done_tx,
                            } => {
                                if let Ok(mut guard) = task_tools.lock() {
                                    guard.clear();
                                }
                                if let Ok(mut guard) = task_active.lock() {
                                    *guard = Some(events_tx);
                                }
                                let mut blocks = Vec::with_capacity(1 + images.len());
                                blocks.push(ContentBlock::Text(TextContent::new(text)));
                                for image in images {
                                    blocks.push(ContentBlock::Image(ImageContent::new(
                                        image.data,
                                        image.mime,
                                    )));
                                }
                                let req = PromptRequest::new(acp_session_id.clone(), blocks);
                                let mut prompt_fut = Box::pin(cx.send_request(req).block_task());
                                let mut desynced = false;
                                let result = tokio::select! {
                                    res = &mut prompt_fut => {
                                        res.map(|r| {
                                            let usage = extract_prompt_usage(&r);
                                            (AcpStopReason::from(r.stop_reason), usage)
                                        })
                                        .map_err(|e| format_acp_error(&e))
                                    }
                                    _ = &mut cancel_rx => {
                                        let _ = cx.send_notification(CancelNotification::new(
                                            acp_session_id.clone(),
                                        ));
                                        match tokio::time::timeout(CANCEL_SETTLE_TIMEOUT, prompt_fut).await {
                                            Ok(Ok(r)) => {
                                                let usage = extract_prompt_usage(&r);
                                                Ok((AcpStopReason::from(r.stop_reason), usage))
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
                                                Ok((AcpStopReason::Cancelled, None))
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
                                                Ok((AcpStopReason::Cancelled, None))
                                            }
                                        }
                                    }
                                };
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
                                if use_legacy_mode {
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
                                                if !has_mode_option(&opts)
                                                    && let Some(legacy) = guard
                                                        .iter()
                                                        .find(|o| o.id == LEGACY_MODE_CONFIG_ID)
                                                        .cloned()
                                                {
                                                    opts.push(legacy);
                                                }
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
            res = init_rx => res.map_err(|_| "ACP agent process exited during initialization".to_owned()),
            _ = tokio::time::sleep(CONNECT_TIMEOUT) => {
                tracing::warn!(
                    profile = %profile,
                    timeout_secs = CONNECT_TIMEOUT.as_secs(),
                    "external ACP agent initialization timed out"
                );
                Err(format!("ACP agent profile `{profile}` timed out during initialization"))
            }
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
            profile,
            acp_session_id: init.acp_session_id,
            load_session: init.load_session,
            agent_name: init.agent_name,
            config_options,
            config_version,
            persisted_version,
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

    pub async fn prompt(
        &self,
        text: String,
        images: Vec<AcpImage>,
        events_tx: mpsc::UnboundedSender<AcpEvent>,
        cancel_rx: oneshot::Receiver<()>,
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
        done_rx
            .await
            .map_err(|_| "ACP agent exited during config update".to_owned())?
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
                        });
                    }
                }
                SessionConfigSelectOptions::Grouped(groups) => {
                    for group in groups {
                        for item in group.options {
                            choices.push(AcpConfigChoice {
                                value: (*item.value.0).to_owned(),
                                name: format!("{} / {}", group.name, item.name),
                            });
                        }
                    }
                }
                _ => {}
            }
            out.push(AcpConfigOption {
                id: (*opt.id.0).to_owned(),
                name: opt.name,
                category,
                current_value: (*select.current_value.0).to_owned(),
                options: choices,
            });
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
        })
        .collect();
    options.push(AcpConfigOption {
        id: LEGACY_MODE_CONFIG_ID.to_owned(),
        name: "Mode".to_owned(),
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
}

fn format_raw_input_preview(val: &serde_json::Value) -> Option<String> {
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

fn translate_update(update: SessionUpdate) -> Option<AcpEvent> {
    match update {
        SessionUpdate::AgentMessageChunk(chunk) => {
            content_block_text(&chunk.content).map(AcpEvent::TextDelta)
        }
        SessionUpdate::AgentThoughtChunk(chunk) => {
            content_block_text(&chunk.content).map(AcpEvent::ThoughtDelta)
        }
        SessionUpdate::ToolCall(call) => {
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
                is_update: false,
            }))
        }
        SessionUpdate::ToolCallUpdate(upd) => {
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
            title.map(|t| AcpEvent::Notice(format!("ACP session: {t}")))
        }
        // Ignore UserMessageChunk replay and unknown future variants without failing the turn.
        SessionUpdate::UserMessageChunk(_) => None,
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_spec(env: BTreeMap<String, String>) -> AcpLaunchSpec {
        AcpLaunchSpec {
            profile: "fixture".into(),
            command: "python3".into(),
            args: vec![format!(
                "{}/tests/fixtures/acp_echo.py",
                env!("CARGO_MANIFEST_DIR")
            )],
            env,
            workspace: std::env::current_dir().unwrap(),
            mcp_servers: Vec::new(),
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
            inject_mcp: false,
        };
        assert!(bad_cmd.validate().is_err());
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
}
