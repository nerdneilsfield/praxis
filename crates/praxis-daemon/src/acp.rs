//! ACP server: an editor starts `praxis acp` and talks to it over stdio. It is
//! one more daemon client next to the TUI and the CLI. The daemon owns the
//! session, so the work goes on after the editor closes.

use crate::exec::{Outcome, turn::ToolResult};
use crate::{
    ControlOp, Result, TurnOp,
    config::{Options, Permissions, REASONING_EFFORTS},
    mode::Mode,
    rpc::{
        client::{RpcClient, RpcClientError, RpcTarget, rpc_error, warn_remote_mismatch},
        types::{
            ControlApplyParams, ControlApplyResult, DecisionAnswerParams, DecisionAnswerResult,
            ImageInput, ModelsListParams, QuestionAnswer, SessionCreateParams, SessionCreateResult,
            SessionDiscardResult, SessionIdParams, SessionNotification, SessionsListParams,
            TurnCancelParams, TurnCancelResult, TurnStartParams, TurnStartResult,
        },
    },
};
use agent_client_protocol::{
    Agent, Client, Stdio,
    v1::{
        ConnectionTo, Responder,
        schema::{
            AgentCapabilities, CancelNotification, CloseSessionRequest, CloseSessionResponse,
            ConfigOptionUpdate, ContentBlock, ContentChunk, EmbeddedResourceResource,
            Implementation, InitializeRequest, InitializeResponse, ListSessionsRequest,
            ListSessionsResponse, LoadSessionRequest, LoadSessionResponse, NewSessionRequest,
            NewSessionResponse, PermissionOption, PermissionOptionKind, PromptCapabilities,
            PromptRequest, PromptResponse, RequestPermissionOutcome, RequestPermissionRequest,
            SessionCapabilities, SessionCloseCapabilities, SessionConfigOption,
            SessionConfigOptionCategory, SessionConfigOptionValue, SessionConfigSelectOption,
            SessionId, SessionInfo, SessionListCapabilities,
            SessionNotification as AcpSessionNotification, SessionUpdate,
            SetSessionConfigOptionRequest, SetSessionConfigOptionResponse, StopReason, ToolCall,
            ToolCallContent, ToolCallStatus, ToolCallUpdate, ToolCallUpdateFields, ToolKind,
            UsageUpdate,
        },
    },
};
use serde_json::Value;
use std::{
    collections::HashMap,
    fmt::Display,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

type AcpResult<T> = std::result::Result<T, agent_client_protocol::Error>;

/// Longest tool output preview sent to the editor.
const PREVIEW_CHARS: usize = 4000;

struct State {
    target: RpcTarget,
    opts: Options,
    client: tokio::sync::Mutex<Option<Arc<RpcClient>>>,
    warned: AtomicBool,
    sessions: Mutex<HashMap<String, Arc<Live>>>,
}

/// A session this connection knows, with the workspace it uses on the daemon.
struct Live {
    workspace: String,
    turn: Mutex<Turn>,
}

/// The turn that `session/cancel` targets. A cancel that arrives before the
/// daemon has named the turn is applied when it does.
#[derive(Default)]
struct Turn {
    busy: bool,
    id: Option<String>,
    cancel: bool,
}

struct TurnGuard<'a>(&'a Mutex<Turn>);

impl Drop for TurnGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.0.lock() {
            *guard = Turn::default();
        }
    }
}

fn internal(error: impl Display) -> agent_client_protocol::Error {
    agent_client_protocol::Error::internal_error().data(error.to_string())
}

/// Serve one editor on stdin and stdout until it closes the connection.
pub fn run(target: RpcTarget, opts: Options) -> Result<()> {
    tracing::info!(
        remote = target.is_remote(),
        "starting praxis ACP stdio server"
    );
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let state = Arc::new(State {
        target,
        opts,
        client: tokio::sync::Mutex::new(None),
        warned: AtomicBool::new(false),
        sessions: Mutex::default(),
    });
    let list = Arc::clone(&state);
    let (new, load, prompt, cancel, set, close) = (
        Arc::clone(&state),
        Arc::clone(&state),
        Arc::clone(&state),
        Arc::clone(&state),
        Arc::clone(&state),
        Arc::clone(&state),
    );
    let outcome = runtime.block_on(
        Agent
            .v1()
            .name("praxis")
            .on_receive_request(
                async move |request: InitializeRequest,
                            responder: Responder<InitializeResponse>,
                            _cx| {
                    tracing::info!(
                        protocol_version = ?request.protocol_version,
                        "ACP server initialized"
                    );
                    responder.respond(
                        InitializeResponse::new(request.protocol_version)
                            .agent_capabilities(
                                AgentCapabilities::new()
                                    .load_session(true)
                                    .session_capabilities(
                                        SessionCapabilities::new()
                                            .list(SessionListCapabilities::new())
                                            .close(SessionCloseCapabilities::new()),
                                    )
                                    .prompt_capabilities(
                                        PromptCapabilities::new()
                                            .embedded_context(true)
                                            .image(true),
                                    ),
                            )
                            .agent_info(Implementation::new("praxis", env!("CARGO_PKG_VERSION"))),
                    )
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: NewSessionRequest,
                            responder: Responder<NewSessionResponse>,
                            _cx| {
                    let state = Arc::clone(&new);
                    tokio::spawn(async move {
                        let res = new_session(&state, request).await;
                        if let Err(ref err) = res {
                            tracing::warn!(error = %err, "ACP new_session failed");
                        }
                        let _ = responder.respond_with_result(res);
                    });
                    Ok(())
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: ListSessionsRequest,
                            responder: Responder<ListSessionsResponse>,
                            _cx| {
                    let state = Arc::clone(&list);
                    tokio::spawn(async move {
                        let _ = responder.respond_with_result(list_sessions(&state, request).await);
                    });
                    Ok(())
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: LoadSessionRequest,
                            responder: Responder<LoadSessionResponse>,
                            cx: ConnectionTo<Client>| {
                    let state = Arc::clone(&load);
                    tokio::spawn(async move {
                        let session_id = (*request.session_id.0).to_owned();
                        let res = load_session(&state, &cx, request).await;
                        if let Err(ref err) = res {
                            tracing::warn!(session_id = %session_id, error = %err, "ACP load_session failed");
                        }
                        let _ = responder.respond_with_result(res);
                    });
                    Ok(())
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: PromptRequest,
                            responder: Responder<PromptResponse>,
                            cx: ConnectionTo<Client>| {
                    let state = Arc::clone(&prompt);
                    tokio::spawn(async move {
                        let session_id = (*request.session_id.0).to_owned();
                        let res = prompt_turn(&state, &cx, request)
                            .await
                            .map(PromptResponse::new);
                        if let Err(ref err) = res {
                            tracing::warn!(session_id = %session_id, error = %err, "ACP prompt_turn failed");
                        }
                        let _ = responder.respond_with_result(res);
                    });
                    Ok(())
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: SetSessionConfigOptionRequest,
                            responder: Responder<SetSessionConfigOptionResponse>,
                            _cx| {
                    let state = Arc::clone(&set);
                    tokio::spawn(async move {
                        let session_id = (*request.session_id.0).to_owned();
                        let config_id = (*request.config_id.0).to_owned();
                        let res = set_config_option(&state, request).await;
                        if let Err(ref err) = res {
                            tracing::warn!(
                                session_id = %session_id,
                                config_id = %config_id,
                                error = %err,
                                "ACP set_config_option failed"
                            );
                        }
                        let _ = responder.respond_with_result(res);
                    });
                    Ok(())
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: CloseSessionRequest,
                            responder: Responder<CloseSessionResponse>,
                            _cx| {
                    let state = Arc::clone(&close);
                    tokio::spawn(async move {
                        let session_id = (*request.session_id.0).to_owned();
                        let res = close_session(&state, request).await;
                        if let Err(ref err) = res {
                            tracing::warn!(session_id = %session_id, error = %err, "ACP close_session failed");
                        }
                        let _ = responder.respond_with_result(res);
                    });
                    Ok(())
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_notification(
                async move |notification: CancelNotification, _cx| {
                    cancel_turn(&cancel, &notification.session_id);
                    Ok(())
                },
                agent_client_protocol::on_receive_notification!(),
            )
            .connect_to(Stdio::new()),
    );
    runtime.shutdown_timeout(Duration::from_millis(500));
    match &outcome {
        Ok(()) => tracing::info!("ACP stdio server stopped"),
        Err(err) => tracing::warn!(error = %err, "ACP stdio server exited with error"),
    }
    outcome?;
    Ok(())
}

fn live(state: &State, id: &SessionId) -> AcpResult<Arc<Live>> {
    state
        .sessions
        .lock()
        .unwrap()
        .get(&*id.0)
        .cloned()
        .ok_or_else(|| {
            agent_client_protocol::Error::invalid_params().data(format!("unknown session {}", id.0))
        })
}

async fn rpc(state: &State) -> AcpResult<Arc<RpcClient>> {
    let mut guard = state.client.lock().await;
    if let Some(client) = &*guard
        && client.inner().is_connected()
    {
        return Ok(Arc::clone(client));
    }
    let client = Arc::new(
        state
            .target
            .connect_required(true, "praxis-acp")
            .await
            .map_err(|err| {
                tracing::warn!(error = %err, "ACP failed to connect to daemon");
                internal(err)
            })?,
    );
    if state.target.is_remote() && !state.warned.swap(true, Ordering::Relaxed) {
        warn_remote_mismatch(&client);
    }
    *guard = Some(Arc::clone(&client));
    Ok(client)
}

fn open(workspace: String, mcp_servers: usize) -> Arc<Live> {
    if mcp_servers > 0 {
        tracing::warn!("ignoring {mcp_servers} MCP server(s) sent by the ACP client");
    }
    Arc::new(Live {
        workspace,
        turn: Mutex::default(),
    })
}

async fn new_session(state: &State, request: NewSessionRequest) -> AcpResult<NewSessionResponse> {
    let live = open(request.cwd.display().to_string(), request.mcp_servers.len());
    let workspace = live.workspace.clone();
    let client = rpc(state).await?;
    let created: SessionCreateResult = client
        .request(
            "session/create",
            SessionCreateParams {
                workspace,
                model: state.opts.model.clone(),
                effort: state.opts.effort.clone(),
                base_url: state.opts.base_url.clone(),
                config: state.opts.config.as_ref().map(|p| p.display().to_string()),
                backend: None,
                profile: None,
                worktree: None,
                branch: None,
                origin: None,
            },
        )
        .await
        .map_err(|e| internal(rpc_error(e)))?;
    let id = created.session_id;
    let options = config_options(state, &client, &id, &live.workspace).await?;
    tracing::info!(session_id = %id, workspace = %live.workspace, "ACP session created");
    state.sessions.lock().unwrap().insert(id.clone(), live);
    Ok(NewSessionResponse::new(id).config_options(options))
}

/// The model, mode and effort pickers, with the values the session has now.
async fn config_options(
    state: &State,
    client: &RpcClient,
    id: &str,
    workspace: &str,
) -> AcpResult<Vec<SessionConfigOption>> {
    let show: Value = client
        .request(
            "session/show",
            SessionIdParams {
                session_id: id.to_owned(),
                workspace: None,
                config: None,
                origin: None,
            },
        )
        .await
        .map_err(|e| internal(rpc_error(e)))?;
    let models: Value = client
        .request(
            "models/list",
            ModelsListParams {
                refresh: None,
                workspace: Some(workspace.to_owned()),
                config: state.opts.config.as_ref().map(|p| p.display().to_string()),
                origin: None,
            },
        )
        .await
        .map_err(|e| internal(rpc_error(e)))?;
    let pick = |values: Vec<String>| -> Vec<SessionConfigSelectOption> {
        values
            .into_iter()
            .map(|value| SessionConfigSelectOption::new(value.clone(), value))
            .collect()
    };
    let model = show["model"].as_str().unwrap_or_default().to_owned();
    let effort = show["effort"].as_str().unwrap_or("default").to_owned();
    let mut keys: Vec<String> = models["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| m["key"].as_str().map(str::to_owned))
        .collect();
    if !keys.contains(&model) {
        keys.insert(0, model.clone());
    }
    let efforts: Vec<String> = ["default"]
        .iter()
        .chain(REASONING_EFFORTS)
        .map(|e| (*e).to_owned())
        .collect();
    let permissions_preset = serde_json::from_value::<Permissions>(show["permissions"].clone())
        .ok()
        .and_then(|p| p.preset())
        .unwrap_or("low")
        .to_owned();
    let permission_values: Vec<String> = Permissions::PRESETS
        .iter()
        .map(|(name, _)| (*name).to_owned())
        .collect();
    Ok(vec![
        SessionConfigOption::select("model", "Model", model, pick(keys))
            .category(SessionConfigOptionCategory::Model),
        SessionConfigOption::select(
            "mode",
            "Mode",
            show["mode"].as_str().unwrap_or("build").to_owned(),
            pick(
                vec![Mode::Build, Mode::Plan]
                    .into_iter()
                    .map(|m| m.as_str().to_owned())
                    .collect(),
            ),
        )
        .category(SessionConfigOptionCategory::Mode),
        SessionConfigOption::select("effort", "Effort", effort, pick(efforts))
            .category(SessionConfigOptionCategory::ThoughtLevel),
        SessionConfigOption::select(
            "fast",
            "Fast",
            match show["fast_override"].as_bool() {
                Some(true) => "on",
                Some(false) => "off",
                None => "default",
            }
            .to_owned(),
            pick(vec!["on".into(), "off".into(), "default".into()]),
        ),
        SessionConfigOption::select(
            "permissions",
            "Permissions",
            permissions_preset,
            pick(permission_values),
        ),
    ])
}

/// Apply the change through the same `control/apply` the TUI uses.
async fn set_config_option(
    state: &State,
    request: SetSessionConfigOptionRequest,
) -> AcpResult<SetSessionConfigOptionResponse> {
    let live = live(state, &request.session_id)?;
    let SessionConfigOptionValue::ValueId { value } = request.value else {
        return Err(agent_client_protocol::Error::invalid_params()
            .data("praxis config options are selects"));
    };
    let value = (*value.0).to_owned();
    let control = match &*request.config_id.0 {
        "model" => ControlOp::SetModel(value),
        "mode" => ControlOp::SetMode(
            Mode::parse(&value)
                .map_err(|e| agent_client_protocol::Error::invalid_params().data(e.to_string()))?,
        ),
        "effort" => ControlOp::SetEffort(value),
        "fast" => ControlOp::SetFast(match value.as_str() {
            "on" => Some(true),
            "off" => Some(false),
            "default" => None,
            _ => {
                return Err(
                    agent_client_protocol::Error::invalid_params().data("invalid fast value")
                );
            }
        }),
        "permissions" => Permissions::parse(&value)
            .map_err(|e| agent_client_protocol::Error::invalid_params().data(e.to_string()))?
            .into(),
        other => {
            return Err(agent_client_protocol::Error::invalid_params()
                .data(format!("unknown config option {other}")));
        }
    };
    let client = rpc(state).await?;
    let _: ControlApplyResult = client
        .request(
            "control/apply",
            ControlApplyParams {
                session_id: (*request.session_id.0).to_owned(),
                control,
                workspace: Some(live.workspace.clone()),
                base_url: state.opts.base_url.clone(),
                config: state.opts.config.as_ref().map(|p| p.display().to_string()),
                origin: None,
            },
        )
        .await
        .map_err(|e| internal(rpc_error(e)))?;
    let options = config_options(state, &client, &request.session_id.0, &live.workspace).await?;
    Ok(SetSessionConfigOptionResponse::new(options))
}

async fn list_sessions(
    state: &State,
    request: ListSessionsRequest,
) -> AcpResult<ListSessionsResponse> {
    let client = rpc(state).await?;
    let cwd = request.cwd.map(|p| {
        if state.target.is_remote() {
            p
        } else {
            p.canonicalize().unwrap_or(p)
        }
    });
    let result = client
        .sessions_list(SessionsListParams {
            all: Some(cwd.is_none()),
            workspace: cwd.as_ref().map(|p| p.display().to_string()),
            config: state.opts.config.as_ref().map(|p| p.display().to_string()),
            origin: None,
            include_archived: Some(false),
        })
        .await
        .map_err(|e| internal(rpc_error(e)))?;
    let sessions = result
        .sessions
        .into_iter()
        // sessions/list groups worktrees by project, but ACP load requires the exact cwd.
        .filter(|row| {
            row.parent.is_none() && cwd.as_ref().is_none_or(|p| p == Path::new(&row.workspace))
        })
        .map(|row| {
            SessionInfo::new(SessionId::new(row.session_id), row.workspace)
                .title(row.name.unwrap_or(row.title))
        })
        .collect();
    Ok(ListSessionsResponse::new(sessions))
}

/// Replay the committed history as updates. A turn that is still running is
/// not followed: the replay ends where the daemon says it has caught up.
async fn load_session(
    state: &State,
    cx: &ConnectionTo<Client>,
    request: LoadSessionRequest,
) -> AcpResult<LoadSessionResponse> {
    let id = request.session_id;
    let client = rpc(state).await?;
    let show: Value = client
        .request(
            "session/show",
            SessionIdParams {
                session_id: (*id.0).to_owned(),
                workspace: None,
                config: None,
                origin: None,
            },
        )
        .await
        .map_err(|e| internal(rpc_error(e)))?;
    let Some(session_ws) = show["workspace"].as_str() else {
        return Err(internal("session/show omitted workspace"));
    };
    let matches = if state.target.is_remote() {
        request.cwd == Path::new(session_ws)
    } else {
        let wanted = std::fs::canonicalize(&request.cwd).unwrap_or_else(|_| request.cwd.clone());
        let actual =
            std::fs::canonicalize(session_ws).unwrap_or_else(|_| PathBuf::from(session_ws));
        wanted == actual
    };
    if !matches {
        return Err(agent_client_protocol::Error::invalid_params().data(format!(
            "session {} belongs to workspace {session_ws}, not {}",
            id.0,
            request.cwd.display()
        )));
    }
    let live = open(session_ws.to_owned(), request.mcp_servers.len());
    let mut titles = HashMap::new();
    let mut sub = client
        .subscribe_session(&*id.0, 0)
        .await
        .map_err(|e| internal(rpc_error(e)))?;
    let mut caught_up = false;
    while let Some(item) = sub.next().await {
        match item.map_err(|err| {
            tracing::warn!(session_id = %id.0, error = %err, "ACP load_session subscription protocol error");
            internal(err)
        })? {
            SessionNotification::Event { kind, payload, .. } => {
                for update in updates(&kind, &payload, &mut titles, true) {
                    notify(cx, &id, update)?;
                }
            }
            SessionNotification::State {
                caught_up: true, ..
            } => {
                caught_up = true;
                break;
            }
            _ => {}
        }
    }
    if !caught_up {
        tracing::warn!(session_id = %id.0, "ACP load_session subscription stream ended before caught_up");
        return Err(internal(
            "ACP load_session subscription stream ended before caught_up",
        ));
    }
    let options = config_options(state, &client, &id.0, &live.workspace).await?;
    tracing::info!(session_id = %id.0, workspace = %live.workspace, "ACP session loaded");
    state
        .sessions
        .lock()
        .unwrap()
        .insert((*id.0).to_owned(), live);
    Ok(LoadSessionResponse::new().config_options(options))
}

async fn prompt_turn(
    state: &Arc<State>,
    cx: &ConnectionTo<Client>,
    request: PromptRequest,
) -> AcpResult<StopReason> {
    let id = request.session_id;
    let live = live(state, &id)?;
    let (text, images) = prompt_text(&request.prompt)?;
    {
        let mut slot = live.turn.lock().unwrap();
        if slot.busy {
            return Err(agent_client_protocol::Error::invalid_params()
                .data(format!("session {} already has a prompt in progress", id.0)));
        }
        *slot = Turn {
            busy: true,
            id: None,
            cancel: false,
        };
    }
    let _turn_guard = TurnGuard(&live.turn);
    let workspace = live.workspace.clone();
    let client = rpc(state).await?;
    let show: Value = client
        .request(
            "session/show",
            SessionIdParams {
                session_id: (*id.0).to_owned(),
                workspace: None,
                config: None,
                origin: None,
            },
        )
        .await
        .map_err(|e| internal(rpc_error(e)))?;
    let mut sub = client
        .subscribe_session(&*id.0, show["last_seq"].as_i64().unwrap_or_default())
        .await
        .map_err(|e| internal(rpc_error(e)))?;
    let mut caught_up = false;
    while let Some(item) = sub.next().await {
        if matches!(
            item.map_err(|err| {
                tracing::warn!(session_id = %id.0, error = %err, "ACP subscription protocol error before turn/start");
                internal(err)
            })?,
            SessionNotification::State {
                caught_up: true,
                ..
            }
        ) {
            caught_up = true;
            break;
        }
    }
    if live.turn.lock().unwrap().cancel {
        return Ok(StopReason::Cancelled);
    }
    if !caught_up {
        return Err(internal("ACP subscription dropped before turn/start"));
    }

    let started: TurnStartResult = client
        .request(
            "turn/start",
            TurnStartParams {
                workspace,
                turn: TurnOp::Message(text),
                session_id: Some((*id.0).to_owned()),
                model: state.opts.model.clone(),
                effort: state.opts.effort.clone(),
                base_url: state.opts.base_url.clone(),
                config: state.opts.config.as_ref().map(|p| p.display().to_string()),
                origin: None,
                client_msg_id: None,
                images,
            },
        )
        .await
        .map_err(|e| internal(rpc_error(e)))?;
    {
        let mut slot = live.turn.lock().unwrap();
        slot.id = Some(started.turn_id.clone());
        if slot.cancel {
            cancel_in_background(state, &id, started.turn_id.clone());
        }
    }
    let size = show["context_window"].as_u64().unwrap_or_default();
    follow_turn(state, cx, &id, &client, &mut sub, &started.turn_id, size).await
}

enum TurnStep {
    Continue,
    Stop(StopReason),
    DecisionOpened(Value),
}

#[allow(clippy::too_many_arguments)]
async fn handle_turn_notification(
    state: &State,
    cx: &ConnectionTo<Client>,
    id: &SessionId,
    client: &Arc<RpcClient>,
    turn_id: &str,
    size: u64,
    titles: &mut HashMap<String, String>,
    notif: SessionNotification,
) -> AcpResult<TurnStep> {
    match notif {
        SessionNotification::Delta {
            turn_id: Some(t),
            delta,
        } if t == turn_id => {
            notify(
                cx,
                id,
                SessionUpdate::AgentMessageChunk(ContentChunk::new(delta.into())),
            )?;
        }
        SessionNotification::Delta {
            turn_id: None,
            delta,
        } => {
            notify(
                cx,
                id,
                SessionUpdate::AgentMessageChunk(ContentChunk::new(delta.into())),
            )?;
        }
        SessionNotification::ReasoningDelta { turn_id: t, delta }
            if t.as_deref().is_none_or(|t| t == turn_id) =>
        {
            notify(
                cx,
                id,
                SessionUpdate::AgentThoughtChunk(ContentChunk::new(delta.into())),
            )?;
        }
        SessionNotification::Event {
            turn_id: ev_turn,
            kind,
            payload,
            ..
        } if ev_turn == turn_id => {
            if kind == "decision_opened" {
                return Ok(TurnStep::DecisionOpened(payload));
            }
            if let Some(outcome) = Outcome::from_event(&kind, &payload) {
                return Ok(TurnStep::Stop(match outcome {
                    Outcome::Completed => StopReason::EndTurn,
                    Outcome::Cancelled(_) => StopReason::Cancelled,
                    Outcome::Failed(reason) if reason == "output_limit" => StopReason::MaxTokens,
                    Outcome::Failed(reason) => return Err(internal(reason)),
                }));
            }
            match kind.as_str() {
                // A plan approved by the user switches the session to build; permission edits
                // update the permissions picker.
                "mode_changed" | "sandbox_changed" => {
                    let workspace = live(state, id)?.workspace.clone();
                    let options = config_options(state, client, &id.0, &workspace).await?;
                    notify(
                        cx,
                        id,
                        SessionUpdate::ConfigOptionUpdate(ConfigOptionUpdate::new(options)),
                    )?;
                }
                // The input of the last turn call is what the context holds now.
                "model_usage" => {
                    if payload["purpose"].as_str().is_none_or(|p| p == "turn")
                        && let Some(used) = payload["input_tokens"].as_u64()
                    {
                        notify(
                            cx,
                            id,
                            SessionUpdate::UsageUpdate(UsageUpdate::new(used, size)),
                        )?;
                    }
                }
                _ => {
                    for update in updates(&kind, &payload, titles, false) {
                        notify(cx, id, update)?;
                    }
                }
            }
        }
        _ => {}
    }
    Ok(TurnStep::Continue)
}

/// Forward one turn's notifications until its terminal event arrives.
async fn follow_turn(
    state: &State,
    cx: &ConnectionTo<Client>,
    id: &SessionId,
    client: &Arc<RpcClient>,
    sub: &mut jsonrpsee::core::client::Subscription<SessionNotification>,
    turn_id: &str,
    size: u64,
) -> AcpResult<StopReason> {
    let mut titles = HashMap::new();
    let mut confirms = 0;
    while let Some(item) = sub.next().await {
        let notif = item.map_err(|err| {
            tracing::warn!(session_id = %id.0, turn_id = %turn_id, error = %err, "ACP daemon subscription protocol error");
            internal(err)
        })?;
        match handle_turn_notification(state, cx, id, client, turn_id, size, &mut titles, notif)
            .await?
        {
            TurnStep::Continue => {}
            TurnStep::Stop(reason) => return Ok(reason),
            TurnStep::DecisionOpened(payload) => {
                confirms += 1;
                let decision_id = payload["decision_id"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                let confirm_call_id = format!("confirm-{confirms}");
                let call_sent = AtomicBool::new(false);
                let close_confirm = |status: ToolCallStatus| {
                    if call_sent.load(Ordering::Relaxed) {
                        let _ = notify(
                            cx,
                            id,
                            SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
                                confirm_call_id.clone(),
                                ToolCallUpdateFields::new().status(status),
                            )),
                        );
                    }
                };
                // Ordinary forms have no ACP equivalent. Preserve native permission choosers.
                let decision = if payload["kind"] == "question"
                    && !is_plan_review(&payload)
                    && acp_choices(&payload).is_none()
                {
                    Some(Ok((false, false, None)))
                } else {
                    let mut confirm_fut =
                        std::pin::pin!(confirm(cx, id, confirms, &payload, &call_sent));
                    loop {
                        tokio::select! {
                            res = &mut confirm_fut => break Some(res),
                            item = sub.next() => {
                                let Some(item) = item else {
                                    close_confirm(ToolCallStatus::Failed);
                                    tracing::warn!(
                                        session_id = %id.0,
                                        turn_id = %turn_id,
                                        "daemon subscription stream dropped before ACP turn ended"
                                    );
                                    return Err(internal(
                                        "the daemon closed the connection before the turn ended",
                                    ));
                                };
                                let notif = match item {
                                    Ok(notif) => notif,
                                    Err(err) => {
                                        close_confirm(ToolCallStatus::Failed);
                                        tracing::warn!(
                                            session_id = %id.0,
                                            turn_id = %turn_id,
                                            error = %err,
                                            "ACP daemon subscription protocol error"
                                        );
                                        return Err(internal(err));
                                    }
                                };
                                if let SessionNotification::Event {
                                    turn_id: ref ev_turn,
                                    ref kind,
                                    payload: ref ev_payload,
                                    ..
                                } = notif
                                    && ev_turn == turn_id
                                    && kind == "decision_resolved"
                                    && !decision_id.is_empty()
                                    && ev_payload["decision_id"].as_str()
                                        == Some(decision_id.as_str())
                                {
                                    let status = if ev_payload["accepted"].as_bool().unwrap_or(false)
                                    {
                                        ToolCallStatus::Completed
                                    } else {
                                        ToolCallStatus::Failed
                                    };
                                    close_confirm(status);
                                    break None;
                                }
                                match handle_turn_notification(
                                    state,
                                    cx,
                                    id,
                                    client,
                                    turn_id,
                                    size,
                                    &mut titles,
                                    notif,
                                )
                                .await
                                {
                                    Ok(TurnStep::Continue) => {}
                                    Ok(TurnStep::Stop(reason)) => {
                                        close_confirm(ToolCallStatus::Failed);
                                        return Ok(reason);
                                    }
                                    Ok(TurnStep::DecisionOpened(_)) => {}
                                    Err(err) => {
                                        close_confirm(ToolCallStatus::Failed);
                                        return Err(err);
                                    }
                                }
                            }
                        }
                    }
                };
                let Some(decision) = decision else {
                    continue;
                };
                let (accepted, remember, answers) = decision.as_ref().cloned().unwrap_or_default();
                let answer = client
                    .request::<_, DecisionAnswerResult>(
                        "decision/answer",
                        DecisionAnswerParams {
                            session_id: (*id.0).to_owned(),
                            decision_id,
                            accepted,
                            remember,
                            answers,
                            origin: None,
                        },
                    )
                    .await;
                decision?;
                match answer {
                    Ok(_) => {}
                    Err(RpcClientError::Call(obj))
                        if obj
                            .data()
                            .is_some_and(|d| d.get().contains("already_resolved")) => {}
                    Err(err) => return Err(internal(rpc_error(err))),
                }
            }
        }
    }
    tracing::warn!(
        session_id = %id.0,
        turn_id = %turn_id,
        "daemon subscription stream dropped before ACP turn ended"
    );
    Err(internal(
        "the daemon closed the connection before the turn ended",
    ))
}

fn acp_choices(payload: &Value) -> Option<&Vec<Value>> {
    payload["questions"][0]["options"]
        .as_array()
        .filter(|opts| !opts.is_empty() && opts.iter().all(|opt| opt["acp_id"].is_string()))
}

fn is_plan_review(payload: &Value) -> bool {
    payload["kind"] == "question"
        && payload["questions"][0]["id"] == "plan_execution"
        && payload["questions"][1]["id"] == "plan_permissions"
}

// ACP supports one picker per request. Submit both choices as a single decision.
async fn review_plan(
    cx: &ConnectionTo<Client>,
    id: &SessionId,
    call_id: &str,
    payload: &Value,
) -> Option<Vec<QuestionAnswer>> {
    let mut answers = Vec::new();
    for q in payload["questions"].as_array()? {
        let choices = q["options"].as_array()?;
        let options = choices
            .iter()
            .enumerate()
            .map(|(i, option)| {
                let kind = if q["id"] == "plan_execution" && option["executes_plan"] != true {
                    PermissionOptionKind::RejectOnce
                } else {
                    PermissionOptionKind::AllowOnce
                };
                let label = option["label"].as_str().unwrap_or_default();
                let description = option["description"].as_str().unwrap_or_default();
                PermissionOption::new(i.to_string(), format!("{label} · {description}"), kind)
            })
            .collect();
        let title = format!("{}\n{}", q["header"].as_str()?, q["question"].as_str()?);
        let request = RequestPermissionRequest::new(
            id.clone(),
            ToolCallUpdate::new(call_id.to_owned(), ToolCallUpdateFields::new().title(title)),
            options,
        );
        let reply = cx.send_request(request).block_task().await.ok()?;
        let RequestPermissionOutcome::Selected(selected) = reply.outcome else {
            return None;
        };
        let option = choices.get(selected.option_id.0.parse::<usize>().ok()?)?;
        answers.push(QuestionAnswer {
            choices: vec![option["label"].as_str()?.to_owned()],
            text: None,
            values: None,
        });
        if option["executes_plan"] != true {
            break;
        }
    }
    Some(answers)
}

/// Ask the editor whether the file may be written. A failed request counts as
/// a refusal, as a lost terminal does for the TUI.
async fn confirm(
    cx: &ConnectionTo<Client>,
    id: &SessionId,
    number: usize,
    payload: &Value,
    call_sent: &AtomicBool,
) -> AcpResult<(bool, bool, Option<Vec<QuestionAnswer>>)> {
    let call_id = format!("confirm-{number}");
    let path = payload["paths"][0].as_str().unwrap_or_default();
    let diff = payload["diff"].as_str().unwrap_or_default();
    let summary = payload["summary"].as_str().unwrap_or_default();
    let (title, kind) = match payload["kind"].as_str() {
        Some("question" | "acp_permission") => (summary.to_owned(), ToolKind::Other),
        Some("escalate") => (
            format!("Run outside the sandbox: {summary}"),
            ToolKind::Execute,
        ),
        Some("auto") => (
            format!("Start autonomous mode: {summary}"),
            ToolKind::Execute,
        ),
        Some("undo") => (format!("Undo changes: {summary}"), ToolKind::Edit),
        _ => (format!("Write {path}"), ToolKind::Edit),
    };
    notify(
        cx,
        id,
        SessionUpdate::ToolCall(
            ToolCall::new(call_id.clone(), title)
                .kind(kind)
                .status(ToolCallStatus::Pending)
                .content(vec![ToolCallContent::from(diff)]),
        ),
    )?;
    call_sent.store(true, Ordering::Relaxed);
    let (accepted, remember, answers) = if is_plan_review(payload) {
        let answers = review_plan(cx, id, &call_id, payload).await;
        (answers.is_some(), false, answers)
    } else {
        confirm_permission(cx, id, &call_id, payload).await
    };
    let status = if accepted {
        ToolCallStatus::Completed
    } else {
        ToolCallStatus::Failed
    };
    notify(
        cx,
        id,
        SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
            call_id,
            ToolCallUpdateFields::new().status(status),
        )),
    )?;
    Ok((accepted, remember, answers))
}

async fn confirm_permission(
    cx: &ConnectionTo<Client>,
    id: &SessionId,
    call_id: &str,
    payload: &Value,
) -> (bool, bool, Option<Vec<QuestionAnswer>>) {
    let options = if let Some(choices) = acp_choices(payload) {
        choices
            .iter()
            .map(|opt| {
                PermissionOption::new(
                    opt["acp_id"].as_str().unwrap().to_owned(),
                    opt["label"].as_str().unwrap_or_default().to_owned(),
                    match opt["acp_kind"].as_str() {
                        Some("allow_once") => PermissionOptionKind::AllowOnce,
                        Some("allow_always") => PermissionOptionKind::AllowAlways,
                        Some("reject_always") => PermissionOptionKind::RejectAlways,
                        _ => PermissionOptionKind::RejectOnce,
                    },
                )
            })
            .collect()
    } else {
        let mut options = vec![PermissionOption::new(
            "allow",
            "Allow once",
            PermissionOptionKind::AllowOnce,
        )];
        if payload["kind"] == "escalate" {
            options.push(PermissionOption::new(
                "remember",
                "Allow this command for this session",
                PermissionOptionKind::AllowAlways,
            ));
        }
        options.push(PermissionOption::new(
            "reject",
            "Reject",
            PermissionOptionKind::RejectOnce,
        ));
        options
    };
    let request = RequestPermissionRequest::new(
        id.clone(),
        ToolCallUpdate::new(call_id.to_owned(), ToolCallUpdateFields::new()),
        options,
    );
    let mut answers = None;
    let mut remember = false;
    let accepted = match cx.send_request(request).block_task().await {
        Ok(reply) => match &reply.outcome {
            RequestPermissionOutcome::Selected(selected) => {
                let allowed = if let Some(choices) = acp_choices(payload) {
                    answers = choices
                        .iter()
                        .find(|v| v["acp_id"] == *selected.option_id.0)
                        .and_then(|v| v["label"].as_str())
                        .map(|label| {
                            vec![QuestionAnswer {
                                choices: vec![label.into()],
                                text: None,
                                values: None,
                            }]
                        });
                    answers.is_some()
                } else {
                    remember =
                        payload["kind"] == "escalate" && &*selected.option_id.0 == "remember";
                    remember || &*selected.option_id.0 == "allow"
                };
                if !allowed {
                    tracing::debug!(session_id = %id.0, call_id = %call_id, option_id = %selected.option_id.0, "ACP permission request rejected by client");
                }
                allowed
            }
            RequestPermissionOutcome::Cancelled => {
                tracing::warn!(session_id = %id.0, call_id = %call_id, "ACP permission request cancelled by client");
                false
            }
            _ => {
                tracing::warn!(session_id = %id.0, call_id = %call_id, "ACP permission request returned unhandled outcome; treating as rejected");
                false
            }
        },
        Err(err) => {
            tracing::warn!(session_id = %id.0, call_id = %call_id, error = %err, "ACP permission request failed; treating as rejected");
            false
        }
    };
    (accepted, remember, answers)
}

/// The editor is done with the session. Its work goes on in the daemon; a
/// session that never got a prompt, such as the one an editor opens to read
/// the config options, is removed.
async fn close_session(
    state: &State,
    request: CloseSessionRequest,
) -> AcpResult<CloseSessionResponse> {
    state
        .sessions
        .lock()
        .unwrap()
        .remove(&*request.session_id.0);
    let client = rpc(state).await?;
    let _: SessionDiscardResult = client
        .request(
            "session/discard",
            SessionIdParams {
                session_id: (*request.session_id.0).to_owned(),
                workspace: None,
                config: None,
                origin: None,
            },
        )
        .await
        .map_err(|e| internal(rpc_error(e)))?;
    tracing::info!(session_id = %request.session_id.0, "ACP session closed");
    Ok(CloseSessionResponse::new())
}

fn cancel_turn(state: &Arc<State>, id: &SessionId) {
    let Ok(live) = live(state, id) else { return };
    let mut slot = live.turn.lock().unwrap();
    slot.cancel = true;
    if let Some(turn) = slot.id.clone() {
        cancel_in_background(state, id, turn);
    }
}

fn cancel_in_background(state: &Arc<State>, id: &SessionId, turn: String) {
    let state = Arc::clone(state);
    let session = (*id.0).to_owned();
    tokio::spawn(async move {
        let client = match rpc(&state).await {
            Ok(client) => client,
            Err(err) => {
                tracing::warn!(session_id = %session, turn_id = %turn, error = %err, "ACP cancel failed to connect to daemon");
                return;
            }
        };
        if let Err(error) = client
            .request::<_, TurnCancelResult>(
                "turn/cancel",
                TurnCancelParams {
                    session_id: session.clone(),
                    turn_id: Some(turn.clone()),
                    origin: None,
                },
            )
            .await
        {
            tracing::warn!("acp cancel {session}/{turn}: {}", rpc_error(error));
        }
    });
}

fn notify(cx: &ConnectionTo<Client>, id: &SessionId, update: SessionUpdate) -> AcpResult<()> {
    cx.send_notification(AcpSessionNotification::new(id.clone(), update))
        .inspect_err(|err| {
            tracing::warn!(session_id = %id.0, error = %err, "failed to send ACP notification to client");
        })
}

/// Text blocks are joined as they are. A link or an attached resource starts
/// on its own line. An image block becomes an `[image #n]` marker in the text
/// and an attachment.
fn prompt_text(blocks: &[ContentBlock]) -> AcpResult<(String, Vec<ImageInput>)> {
    let mut text = String::new();
    let mut images = Vec::new();
    for block in blocks {
        let piece = match block {
            ContentBlock::Text(block) => {
                text.push_str(&block.text);
                continue;
            }
            ContentBlock::Image(image) => {
                images.push(ImageInput {
                    mime: image.mime_type.clone(),
                    data: image.data.clone(),
                    name: None,
                });
                format!("[image #{}]", images.len())
            }
            ContentBlock::ResourceLink(link) => format!("[{}]({})", link.name, link.uri),
            ContentBlock::Resource(resource) => match &resource.resource {
                EmbeddedResourceResource::TextResourceContents(file) => {
                    format!("{}:\n```\n{}\n```", file.uri, file.text)
                }
                EmbeddedResourceResource::BlobResourceContents(file) => {
                    format!("{} (binary content omitted)", file.uri)
                }
                _ => continue,
            },
            _ => {
                return Err(agent_client_protocol::Error::invalid_params()
                    .data("praxis accepts text, images and resources only"));
            }
        };
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&piece);
    }
    Ok((text, images))
}

/// Updates for one committed event. The model's text and the user's message
/// are only replayed: a live turn already showed them through deltas and the
/// editor's own input.
fn updates(
    kind: &str,
    payload: &Value,
    titles: &mut HashMap<String, String>,
    replay: bool,
) -> Vec<SessionUpdate> {
    let chunk = |text: &str| ContentChunk::new(text.into());
    match kind {
        "user_message" if replay => payload["content"]
            .as_str()
            .map(|text| vec![SessionUpdate::UserMessageChunk(chunk(text))])
            .unwrap_or_default(),
        "model_output" => {
            let mut out = Vec::new();
            for item in payload.as_array().into_iter().flatten() {
                if item["type"] == "function_call" {
                    titles.insert(
                        item["call_id"].as_str().unwrap_or_default().to_owned(),
                        title(item),
                    );
                } else if replay {
                    for part in item["content"].as_array().into_iter().flatten() {
                        if let Some(text) = part["text"].as_str() {
                            out.push(SessionUpdate::AgentMessageChunk(chunk(text)));
                        }
                    }
                }
            }
            out
        }
        "execution_started" => {
            let call = payload["call_id"].as_str().unwrap_or_default();
            let title = titles
                .get(call)
                .cloned()
                .or_else(|| payload["command"].as_str().and_then(first_line))
                .unwrap_or_else(|| "execute".into());
            vec![SessionUpdate::ToolCall(
                ToolCall::new(call.to_owned(), title)
                    .kind(ToolKind::Execute)
                    .status(ToolCallStatus::InProgress),
            )]
        }
        "execution_finished" => {
            let tool = ToolResult::read(payload);
            let failed = tool.failed();
            let output = tool.native["output"]
                .as_str()
                .map_or_else(|| crate::history::output_text(payload), str::to_owned);
            let warning = if tool.unknown == Some(true) {
                "Tool outcome unknown. Verify effects before retrying.\n"
            } else {
                ""
            };
            let preview: String = warning
                .chars()
                .chain(output.chars())
                .take(PREVIEW_CHARS)
                .collect();
            vec![SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
                payload["call_id"].as_str().unwrap_or_default().to_owned(),
                ToolCallUpdateFields::new()
                    .status(if failed {
                        ToolCallStatus::Failed
                    } else {
                        ToolCallStatus::Completed
                    })
                    .content(vec![ToolCallContent::from(preview)]),
            ))]
        }
        _ => Vec::new(),
    }
}

/// First line of the Bash command or Python code the model sent.
fn title(call: &Value) -> String {
    let arguments: Value = call["arguments"]
        .as_str()
        .and_then(|text| serde_json::from_str(text).ok())
        .unwrap_or_default();
    arguments["command"]
        .as_str()
        .and_then(first_line)
        .unwrap_or_else(|| call["name"].as_str().unwrap_or("execute").to_owned())
}

/// First non-empty line of a program, cut to 120 characters.
fn first_line(code: &str) -> Option<String> {
    code.lines()
        .find(|line| !line.trim().is_empty())
        .map(|line| line.trim().chars().take(120).collect())
}

#[test]
fn replay_diagnostics_do_not_complete_tool_calls() {
    for (output, expected) in [
        (
            "result unknown: execution started but no result was recorded.",
            ToolCallStatus::Failed,
        ),
        (
            "Conflicting arguments for an existing call_id. Tool was not executed.",
            ToolCallStatus::Failed,
        ),
        (
            r#"{"exitCode":0,"output":"result unknown"}"#,
            ToolCallStatus::Completed,
        ),
    ] {
        let event = serde_json::json!({"call_id":"c", "replayed_from":"e1", "output":output});
        let updates = updates("execution_finished", &event, &mut HashMap::new(), true);
        let [SessionUpdate::ToolCallUpdate(update)] = updates.as_slice() else {
            panic!("missing tool update");
        };
        assert_eq!(update.fields.status, Some(expected));
    }
}

#[test]
fn orphaned_acp_tool_preserves_partial_output_and_warns_on_replay() {
    let event = serde_json::json!({
        "call_id":"unfinished", "acp":true, "unknown":true,
        "error":"cancelled", "output":"last output"
    });
    for replay in [false, true] {
        let items = updates("execution_finished", &event, &mut HashMap::new(), replay);
        let [SessionUpdate::ToolCallUpdate(update)] = items.as_slice() else {
            panic!("missing tool update");
        };
        assert_eq!(update.fields.status, Some(ToolCallStatus::Failed));
        let content = serde_json::to_string(&update.fields.content).unwrap();
        assert!(content.contains("outcome unknown"));
        assert!(content.contains("last output"));
    }
}
