//! ACP server: an editor starts `praxis acp` and talks to it over stdio. It is
//! one more daemon client next to the TUI and the CLI. The daemon owns the
//! session, so the work goes on after the editor closes.

use crate::{
    Result, Session, TurnOp,
    client::Connection,
    config::{Config, Options},
    daemon,
};
use agent_client_protocol::{
    Agent, Client, Stdio,
    v1::{
        ConnectionTo, Responder,
        schema::{
            AgentCapabilities, CancelNotification, ContentBlock, ContentChunk,
            EmbeddedResourceResource, Implementation, InitializeRequest, InitializeResponse,
            LoadSessionRequest, LoadSessionResponse, NewSessionRequest, NewSessionResponse,
            PermissionOption, PermissionOptionKind, PromptCapabilities, PromptRequest,
            PromptResponse, RequestPermissionOutcome, RequestPermissionRequest, SessionId,
            SessionNotification, SessionUpdate, StopReason, ToolCall, ToolCallContent,
            ToolCallStatus, ToolCallUpdate, ToolCallUpdateFields, ToolKind,
        },
    },
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fmt::Display,
    sync::{Arc, Mutex},
    thread,
};

type AcpResult<T> = std::result::Result<T, agent_client_protocol::Error>;

/// Longest tool output preview sent to the editor.
const PREVIEW_CHARS: usize = 4000;

struct State {
    opts: Options,
    runtime: tokio::runtime::Handle,
    sessions: Mutex<HashMap<String, Arc<Live>>>,
}

/// A session this connection knows, with the configuration its turns run under.
struct Live {
    config: Config,
    turn: Mutex<Turn>,
}

/// The turn that `session/cancel` targets. A cancel that arrives before the
/// daemon has named the turn is applied when it does.
#[derive(Default)]
struct Turn {
    id: Option<String>,
    cancel: bool,
}

fn internal(error: impl Display) -> agent_client_protocol::Error {
    agent_client_protocol::Error::internal_error().data(error.to_string())
}

/// Serve one editor on stdin and stdout until it closes the connection.
pub fn run(opts: Options) -> Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let state = Arc::new(State {
        opts,
        runtime: runtime.handle().clone(),
        sessions: Mutex::default(),
    });
    let (new, load, prompt, cancel) = (
        Arc::clone(&state),
        Arc::clone(&state),
        Arc::clone(&state),
        Arc::clone(&state),
    );
    runtime.block_on(
        Agent
            .v1()
            .name("praxis")
            .on_receive_request(
                async move |request: InitializeRequest,
                            responder: Responder<InitializeResponse>,
                            _cx| {
                    responder.respond(
                        InitializeResponse::new(request.protocol_version)
                            .agent_capabilities(
                                AgentCapabilities::new()
                                    .load_session(true)
                                    .prompt_capabilities(
                                        PromptCapabilities::new().embedded_context(true),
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
                    thread::spawn(move || {
                        responder.respond_with_result(
                            new_session(&state, request).map(NewSessionResponse::new),
                        )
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
                    thread::spawn(move || {
                        responder.respond_with_result(
                            load_session(&state, &cx, request).map(|()| LoadSessionResponse::new()),
                        )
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
                    thread::spawn(move || {
                        responder.respond_with_result(
                            prompt_turn(&state, &cx, request).map(PromptResponse::new),
                        )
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
    )?;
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

fn open(state: &State, cwd: std::path::PathBuf, mcp_servers: usize) -> AcpResult<Arc<Live>> {
    if mcp_servers > 0 {
        eprintln!("praxis acp: ignoring {mcp_servers} MCP server(s) sent by the client");
    }
    let config = Config::load(Options {
        workspace: Some(cwd),
        ..state.opts.clone()
    })
    .map_err(internal)?;
    Ok(Arc::new(Live {
        config,
        turn: Mutex::default(),
    }))
}

fn new_session(state: &State, request: NewSessionRequest) -> AcpResult<SessionId> {
    let live = open(state, request.cwd, request.mcp_servers.len())?;
    let id = Session::create(&live.config)
        .map_err(internal)?
        .id()
        .to_owned();
    state.sessions.lock().unwrap().insert(id.clone(), live);
    Ok(SessionId::new(id))
}

/// Replay the committed history as updates. A turn that is still running is
/// not followed: the replay ends where the daemon says it has caught up.
fn load_session(
    state: &State,
    cx: &ConnectionTo<Client>,
    request: LoadSessionRequest,
) -> AcpResult<()> {
    let live = open(state, request.cwd, request.mcp_servers.len())?;
    let id = request.session_id;
    let mut conn = daemon::for_work(&live.config.state_dir, true, live.config.daemon_config())
        .map_err(internal)?
        .ok_or_else(|| internal("no daemon"))?;
    conn.send(&json!({"op": "attach", "session_id": &*id.0, "after": 0}))
        .map_err(internal)?;
    let mut titles = HashMap::new();
    while let Some(frame) = conn.next_frame().map_err(internal)? {
        match frame["type"].as_str() {
            Some("error") => {
                return Err(internal(
                    frame["message"].as_str().unwrap_or("attach failed"),
                ));
            }
            Some("event") => {
                for update in updates(&frame, &mut titles, true) {
                    notify(cx, &id, update)?;
                }
            }
            Some("caught_up") => break,
            _ => {}
        }
    }
    state
        .sessions
        .lock()
        .unwrap()
        .insert((*id.0).to_owned(), live);
    Ok(())
}

fn prompt_turn(
    state: &State,
    cx: &ConnectionTo<Client>,
    request: PromptRequest,
) -> AcpResult<StopReason> {
    let id = request.session_id;
    let live = live(state, &id)?;
    let text = prompt_text(&request.prompt)?;
    *live.turn.lock().unwrap() = Turn::default();
    let config = &live.config;
    let mut conn = daemon::for_work(&config.state_dir, true, config.daemon_config())
        .map_err(internal)?
        .ok_or_else(|| internal("no daemon"))?;
    let mut run = json!({
        "op": "turn",
        "workspace": config.workspace.display().to_string(),
        "model": config.model_explicit.then_some(config.model.clone()).flatten(),
        "base_url": config.base_url_override,
        "session_id": &*id.0,
        "turn": TurnOp::Message(text),
    });
    if config.config_explicit {
        run["config"] = json!(config.config_path.display().to_string());
    }
    conn.send(&run).map_err(internal)?;
    let result = follow_turn(state, cx, &id, &live, &mut conn);
    *live.turn.lock().unwrap() = Turn::default();
    result
}

/// Forward one turn's frames until the daemon reports idle. The first verdict
/// wins: `turn_failed` carries the reason, the `failed` frame repeats it.
fn follow_turn(
    state: &State,
    cx: &ConnectionTo<Client>,
    id: &SessionId,
    live: &Live,
    conn: &mut Connection,
) -> AcpResult<StopReason> {
    let mut turn: Option<String> = None;
    let mut verdict: Option<AcpResult<StopReason>> = None;
    let mut titles = HashMap::new();
    let mut confirms = 0;
    while let Some(frame) = conn.next_frame().map_err(internal)? {
        match frame["type"].as_str() {
            Some("accepted") => {
                turn = frame["turn_id"].as_str().map(str::to_owned);
                let mut slot = live.turn.lock().unwrap();
                slot.id.clone_from(&turn);
                if slot.cancel {
                    cancel_in_background(live, id, turn.clone());
                }
            }
            Some("error" | "failed") => {
                let message = frame["message"].as_str().unwrap_or("the turn failed");
                verdict.get_or_insert_with(|| Err(internal(message)));
            }
            Some("response.output_text.delta") => {
                if let Some(delta) = frame["delta"].as_str() {
                    notify(
                        cx,
                        id,
                        SessionUpdate::AgentMessageChunk(ContentChunk::new(delta.into())),
                    )?;
                }
            }
            Some("event") if frame["kind"] == "decision_opened" => {
                confirms += 1;
                let accepted = confirm(state, cx, id, confirms, &frame["payload"])?;
                crate::client::decide(
                    &live.config.state_dir,
                    &id.0,
                    frame["payload"]["decision_id"].as_str().unwrap_or_default(),
                    accepted,
                )
                .map_err(internal)?;
            }
            Some("event") if frame["turn_id"].as_str() == turn.as_deref() => {
                let reason = frame["payload"]["reason"].as_str().unwrap_or("turn failed");
                match frame["kind"].as_str() {
                    Some("turn_finished") => verdict = verdict.or(Some(Ok(StopReason::EndTurn))),
                    Some("turn_cancelled") => verdict = verdict.or(Some(Ok(StopReason::Cancelled))),
                    Some("turn_failed") if reason == "output_limit" => {
                        verdict = verdict.or(Some(Ok(StopReason::MaxTokens)));
                    }
                    Some("turn_failed") => verdict = verdict.or(Some(Err(internal(reason)))),
                    _ => {
                        for update in updates(&frame, &mut titles, false) {
                            notify(cx, id, update)?;
                        }
                    }
                }
            }
            Some("idle") => break,
            _ => {}
        }
    }
    verdict.unwrap_or_else(|| {
        Err(internal(
            "the daemon closed the connection before the turn ended",
        ))
    })
}

/// Ask the editor whether the file may be written. A failed request counts as
/// a refusal, as a lost terminal does for the TUI.
fn confirm(
    state: &State,
    cx: &ConnectionTo<Client>,
    id: &SessionId,
    number: usize,
    payload: &Value,
) -> AcpResult<bool> {
    let call_id = format!("confirm-{number}");
    let path = payload["paths"][0].as_str().unwrap_or_default();
    let diff = payload["diff"].as_str().unwrap_or_default();
    notify(
        cx,
        id,
        SessionUpdate::ToolCall(
            ToolCall::new(call_id.clone(), format!("Write {path}"))
                .kind(ToolKind::Edit)
                .status(ToolCallStatus::Pending)
                .content(vec![ToolCallContent::from(diff)]),
        ),
    )?;
    let request = RequestPermissionRequest::new(
        id.clone(),
        ToolCallUpdate::new(call_id.clone(), ToolCallUpdateFields::new()),
        vec![
            PermissionOption::new("allow", "Allow once", PermissionOptionKind::AllowOnce),
            PermissionOption::new("reject", "Reject", PermissionOptionKind::RejectOnce),
        ],
    );
    let accepted = matches!(
        state.runtime.block_on(cx.send_request(request).block_task()),
        Ok(reply) if matches!(&reply.outcome,
            RequestPermissionOutcome::Selected(selected) if &*selected.option_id.0 == "allow")
    );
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
    Ok(accepted)
}

fn cancel_turn(state: &State, id: &SessionId) {
    let Ok(live) = live(state, id) else { return };
    let mut slot = live.turn.lock().unwrap();
    slot.cancel = true;
    if let Some(turn) = slot.id.clone() {
        cancel_in_background(&live, id, Some(turn));
    }
}

fn cancel_in_background(live: &Live, id: &SessionId, turn: Option<String>) {
    let Some(turn) = turn else { return };
    let (state_dir, session) = (live.config.state_dir.clone(), (*id.0).to_owned());
    thread::spawn(move || {
        if let Err(error) = crate::client::cancel_turn(&state_dir, &session, Some(&turn)) {
            eprintln!("praxis acp: cancel {session}/{turn}: {error}");
        }
    });
}

fn notify(cx: &ConnectionTo<Client>, id: &SessionId, update: SessionUpdate) -> AcpResult<()> {
    cx.send_notification(SessionNotification::new(id.clone(), update))
}

/// Text blocks are joined as they are. A link or an attached resource starts
/// on its own line.
fn prompt_text(blocks: &[ContentBlock]) -> AcpResult<String> {
    let mut text = String::new();
    for block in blocks {
        let piece = match block {
            ContentBlock::Text(block) => {
                text.push_str(&block.text);
                continue;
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
                    .data("praxis accepts text and resources only"));
            }
        };
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&piece);
    }
    Ok(text)
}

/// Updates for one committed event. The model's text and the user's message
/// are only replayed: a live turn already showed them through deltas and the
/// editor's own input.
fn updates(
    frame: &Value,
    titles: &mut HashMap<String, String>,
    replay: bool,
) -> Vec<SessionUpdate> {
    let payload = &frame["payload"];
    let chunk = |text: &str| ContentChunk::new(text.into());
    match frame["kind"].as_str() {
        Some("user_message") if replay => payload["content"]
            .as_str()
            .map(|text| vec![SessionUpdate::UserMessageChunk(chunk(text))])
            .unwrap_or_default(),
        Some("model_output") => {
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
        Some("execution_started") => {
            let call = payload["call_id"].as_str().unwrap_or_default();
            let title = titles
                .get(call)
                .cloned()
                .unwrap_or_else(|| "execute".into());
            vec![SessionUpdate::ToolCall(
                ToolCall::new(call.to_owned(), title)
                    .kind(ToolKind::Execute)
                    .status(ToolCallStatus::InProgress),
            )]
        }
        Some("execution_finished") => {
            // A finished execution carries the host's JSON result as a string.
            let result: Value = payload["output"]
                .as_str()
                .and_then(|text| serde_json::from_str(text).ok())
                .unwrap_or_default();
            let failed = payload.get("error").is_some()
                || payload.get("unknown").is_some()
                || result["exitCode"].as_i64().is_some_and(|code| code != 0);
            let output = result["output"]
                .as_str()
                .map_or_else(|| crate::history::output_text(payload), str::to_owned);
            let preview: String = output.chars().take(PREVIEW_CHARS).collect();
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
    let line = arguments["command"]
        .as_str()
        .and_then(|code| code.lines().find(|line| !line.trim().is_empty()))
        .unwrap_or_else(|| call["name"].as_str().unwrap_or("execute"));
    line.trim().chars().take(120).collect()
}
