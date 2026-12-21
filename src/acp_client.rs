//! Long-lived ACP v1 stdio process client used by Daemon ACP sessions.
//!
//! Owns one persistent ACP child process per active external session, serializes
//! prompts and cancellation on that connection, streams typed `SessionUpdate`
//! events, and forwards interactive `session/request_permission` calls without
//! auto-approving.

use crate::Result;
use agent_client_protocol::{
    AcpAgent, Agent, Client,
    schema::ProtocolVersion,
    v1::{
        ConnectionTo, Responder,
        schema::{
            CancelNotification, CloseSessionRequest, ContentBlock, ImageContent, Implementation,
            InitializeRequest, LoadSessionRequest, NewSessionRequest, PermissionOptionKind,
            PlanEntryStatus, PromptRequest, RequestPermissionOutcome, RequestPermissionRequest,
            RequestPermissionResponse, SelectedPermissionOutcome, SessionConfigKind,
            SessionConfigOption, SessionConfigOptionCategory, SessionConfigSelectOptions,
            SessionId, SessionNotification, SessionUpdate, SetSessionConfigOptionRequest,
            StopReason, TextContent, ToolCallContent, ToolCallStatus, ToolKind,
        },
    },
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::sync::{mpsc, oneshot};

/// How long to wait for an external ACP agent to acknowledge `session/cancel`
/// before detaching the active turn listener.
const CANCEL_SETTLE_TIMEOUT: Duration = Duration::from_secs(2);

/// How long to wait for an external ACP agent process to complete `initialize`
/// and `session/new` or `session/load`.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// Base64-encoded image attachment sent to an external ACP agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AcpImage {
    pub data: String,
    pub mime: String,
}

/// Structured process launch configuration for an ACP agent profile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AcpLaunchSpec {
    pub profile: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub workspace: PathBuf,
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
        let mut argv: Vec<String> = Vec::with_capacity(self.env.len() + 1 + self.args.len());
        for (key, value) in &self.env {
            argv.push(format!("{key}={value}"));
        }
        argv.push(self.command.clone());
        argv.extend(self.args.iter().cloned());
        AcpAgent::from_args(argv)
            .map_err(|e| format!("invalid ACP command for profile {}: {e}", self.profile).into())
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpToolEvent {
    pub id: String,
    pub title: Option<String>,
    pub kind: Option<String>,
    pub status: Option<String>,
    pub output: Option<String>,
    pub diff: Option<String>,
    pub paths: Vec<String>,
    pub is_update: bool,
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
        done_tx: oneshot::Sender<std::result::Result<AcpStopReason, String>>,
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

/// Persistent handle to a single live ACP agent process and session.
#[derive(Clone)]
pub struct AcpSessionHandle {
    profile: String,
    acp_session_id: String,
    load_session: bool,
    agent_name: Option<String>,
    config_options: Arc<Mutex<Vec<AcpConfigOption>>>,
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
        let workspace = spec.workspace.clone();

        let (init_tx, init_rx) = oneshot::channel::<std::result::Result<InitResult, String>>();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<AcpCommand>();
        let active_tx: Arc<Mutex<Option<mpsc::UnboundedSender<AcpEvent>>>> =
            Arc::new(Mutex::new(None));
        let config_options: Arc<Mutex<Vec<AcpConfigOption>>> = Arc::new(Mutex::new(Vec::new()));
        let alive = Arc::new(AtomicBool::new(true));

        let notif_active = Arc::clone(&active_tx);
        let notif_configs = Arc::clone(&config_options);
        let perm_active = Arc::clone(&active_tx);
        let task_alive = Arc::clone(&alive);
        let task_configs = Arc::clone(&config_options);
        let task_active = Arc::clone(&active_tx);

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
                        if let Some(AcpEvent::ConfigOptions(ref opts)) = ev
                            && let Ok(mut guard) = notif_configs.lock()
                        {
                            *guard = opts.clone();
                        }
                        if let Some(ev) = ev {
                            let tx = notif_active.lock().ok().and_then(|g| g.clone());
                            if let Some(tx) = tx {
                                let _ = tx.send(ev);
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
                        let Some(tx) = tx else {
                            // Never auto-approve when no turn listener is active.
                            let _ = responder.respond(RequestPermissionResponse::new(
                                RequestPermissionOutcome::Cancelled,
                            ));
                            return Ok(());
                        };
                        let (reply_tx, reply_rx) = oneshot::channel();
                        let perm = build_permission_request(&request, reply_tx);
                        if tx.send(AcpEvent::Permission(perm)).is_err() {
                            let _ = responder.respond(RequestPermissionResponse::new(
                                RequestPermissionOutcome::Cancelled,
                            ));
                            return Ok(());
                        }
                        // Await human/client decision asynchronously without blocking the event loop.
                        tokio::spawn(async move {
                            let outcome = match reply_rx.await {
                                Ok(AcpPermissionReply::Selected(option_id)) => {
                                    RequestPermissionOutcome::Selected(
                                        SelectedPermissionOutcome::new(option_id),
                                    )
                                }
                                _ => RequestPermissionOutcome::Cancelled,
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
                    let agent_name = init_res.agent_info.map(|info| info.name);

                    let (acp_session_id, initial_options) = match resume_session_id {
                        Some(existing_id) => {
                            if !load_session {
                                if let Some(tx) = inner_init.lock().ok().and_then(|mut g| g.take())
                                {
                                    let _ = tx.send(Err(format!(
                                        "ACP session cannot be reconnected: agent {} does not support session/load",
                                        agent_name.as_deref().unwrap_or("unknown")
                                    )));
                                }
                                return Ok(());
                            }
                            let loaded = cx
                                .send_request(LoadSessionRequest::new(
                                    SessionId::new(existing_id.clone()),
                                    workspace,
                                ))
                                .block_task()
                                .await?;
                            let opts = convert_config_options(loaded.config_options);
                            (SessionId::new(existing_id), opts)
                        }
                        None => {
                            let created = cx
                                .send_request(NewSessionRequest::new(workspace))
                                .block_task()
                                .await?;
                            let opts = convert_config_options(created.config_options);
                            (created.session_id, opts)
                        }
                    };

                    if let Ok(mut guard) = task_configs.lock() {
                        *guard = initial_options;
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
                                        res.map(|r| AcpStopReason::from(r.stop_reason))
                                            .map_err(|e| e.to_string())
                                    }
                                    _ = &mut cancel_rx => {
                                        let _ = cx.send_notification(CancelNotification::new(
                                            acp_session_id.clone(),
                                        ));
                                        match tokio::time::timeout(CANCEL_SETTLE_TIMEOUT, prompt_fut).await {
                                            Ok(Ok(r)) => Ok(AcpStopReason::from(r.stop_reason)),
                                            Ok(Err(_)) | Err(_) => {
                                                // Prompt never settled after cancel; drop the connection so the
                                                // next turn cannot overlap with late frames from this prompt.
                                                desynced = true;
                                                Ok(AcpStopReason::Cancelled)
                                            }
                                        }
                                    }
                                };
                                // Detach listener before reporting terminal status so late updates never reopen the turn.
                                if let Ok(mut guard) = task_active.lock() {
                                    *guard = None;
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
                                        let opts = convert_config_options(Some(resp.config_options));
                                        if let Ok(mut guard) = task_configs.lock() {
                                            *guard = opts.clone();
                                        }
                                        let _ = done_tx.send(Ok(opts));
                                    }
                                    Err(err) => {
                                        let _ = done_tx.send(Err(err.to_string()));
                                    }
                                }
                            }
                            AcpCommand::Close { done_tx } => {
                                let _ = tokio::time::timeout(
                                    Duration::from_secs(1),
                                    cx.send_request(CloseSessionRequest::new(
                                        acp_session_id.clone(),
                                    ))
                                    .block_task(),
                                )
                                .await;
                                let _ = done_tx.send(());
                                break;
                            }
                        }
                    }
                    Ok(())
                })
                .await;

            task_alive.store(false, Ordering::Release);
            let reason = match outcome {
                Ok(()) => "ACP agent process exited".to_owned(),
                Err(err) => format!("ACP agent connection failed: {err}"),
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
                Err(format!("ACP agent profile `{profile}` timed out during initialization"))
            }
            _ = async {
                match &cancel {
                    Some(token) => token.cancelled().await,
                    None => std::future::pending().await,
                }
            } => Err("turn cancelled".to_owned()),
        };
        let init = match init_outcome {
            Ok(Ok(init)) => init,
            Ok(Err(err)) => {
                abort_handle.abort();
                alive.store(false, Ordering::Release);
                return Err(err);
            }
            Err(err) => {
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
    ) -> std::result::Result<AcpStopReason, String> {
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
        if self.cmd_tx.send(AcpCommand::Close { done_tx }).is_ok() {
            let _ = tokio::time::timeout(Duration::from_secs(2), done_rx).await;
        }
        self.abort_handle.abort();
        self.alive.store(false, Ordering::Release);
    }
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

fn build_permission_request(
    req: &RequestPermissionRequest,
    respond: oneshot::Sender<AcpPermissionReply>,
) -> AcpPermissionRequest {
    let fields = &req.tool_call.fields;
    let title = fields
        .title
        .clone()
        .unwrap_or_else(|| format!("ACP permission ({})", req.tool_call.tool_call_id.0));
    let kind = fields.kind.map(tool_kind_str).unwrap_or("other").to_owned();
    let paths: Vec<String> = fields
        .locations
        .as_deref()
        .unwrap_or_default()
        .iter()
        .map(|loc| loc.path.display().to_string())
        .collect();
    let (output, diff) = fields
        .content
        .as_deref()
        .map(extract_tool_content)
        .unwrap_or((None, None));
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
        diff: diff.or(output),
        paths,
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
        SessionUpdate::CurrentModeUpdate(mode) => Some(AcpEvent::Notice(format!(
            "ACP mode: {}",
            mode.current_mode_id.0
        ))),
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
        };
        assert!(bad_ws.validate().is_err());

        let bad_cmd = AcpLaunchSpec {
            profile: "x".into(),
            command: "   ".into(),
            args: Vec::new(),
            env: BTreeMap::new(),
            workspace: std::env::current_dir().unwrap(),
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
        let stop1 = handle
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
        let stop2 = handle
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
            let stop = prompt_task.await.unwrap().unwrap();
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
        let stop_c = cancel_task.await.unwrap().unwrap();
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
