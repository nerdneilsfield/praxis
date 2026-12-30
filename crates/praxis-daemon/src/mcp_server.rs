#![cfg(feature = "local")]
//! Stdio MCP (Model Context Protocol) server exposing Praxis collaboration
//! tools and skills to external ACP agent sessions.

use crate::{
    ControlOp, Result, daemon,
    mode::Mode,
    rpc::{
        build_id,
        client::{RpcClient, RpcClientError, rpc_error_message},
        types::{
            AgentCallerParams, AgentListResult, AgentSendParams, AgentSendResult, AgentSpawnParams,
            AgentSpawnResult, AgentWaitNotification, AgentWaitParams, AgentsProfilesParams,
            AgentsProfilesResult, ArtifactReadResult, ArtifactsListParams, ArtifactsListResult,
            ArtifactsReadParams, ControlApplyParams, ControlApplyResult, DaemonStatusResult,
            ForumCreatePostParams, ForumCreatePostResult, ForumCreateReplyParams,
            ForumCreateReplyResult, ForumGetParams, ForumGetResult, ForumListParams,
            ForumListResult, HandoffFormat, HandoffResult, SearchScope, SessionHandoffParams,
            SessionHistoryAroundParams, SessionHistoryAroundResult, SessionIdParams,
            SessionPeersResult, SessionResolveParams, SessionResolveResult, SessionSearchParams,
            SessionSearchResult, SessionsListParams, SessionsListResult, WorkspaceConfigParams,
        },
    },
    todo::TodoInput,
};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use jsonrpsee::core::client::Subscription;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    io,
    path::PathBuf,
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    sync::{Mutex, mpsc},
    task::{AbortHandle, JoinSet},
};

const SUPPORTED_PROTOCOL_VERSIONS: [&str; 3] = ["2024-11-05", "2025-03-26", "2025-06-18"];
const DEFAULT_PROTOCOL_VERSION: &str = "2025-06-18";
const SKILL_URI_PREFIX: &str = "praxis://skill/";
const STDOUT_CHANNEL_CAPACITY: usize = 64;
const UNSUBSCRIBE_TIMEOUT: Duration = Duration::from_secs(2);

/// Run the Praxis MCP server over stdin/stdout, bound to `session_id` as caller identity.
pub async fn serve(
    state_dir: PathBuf,
    session_id: String,
    workspace: Option<PathBuf>,
) -> Result<()> {
    let server = Arc::new(McpServer::new(state_dir, session_id, workspace));
    let mut lines = BufReader::new(tokio::io::stdin()).lines();

    let (out_tx, mut out_rx) = mpsc::channel::<String>(STDOUT_CHANNEL_CAPACITY);
    let mut writer_task = tokio::spawn(async move {
        let mut stdout = tokio::io::stdout();
        while let Some(mut line) = out_rx.recv().await {
            line.push('\n');
            if let Err(err) = stdout.write_all(line.as_bytes()).await {
                if err.kind() == io::ErrorKind::BrokenPipe {
                    return Ok(());
                }
                return Err(err);
            }
            if let Err(err) = stdout.flush().await {
                if err.kind() == io::ErrorKind::BrokenPipe {
                    return Ok(());
                }
                return Err(err);
            }
        }
        Ok(())
    });

    let mut in_flight: JoinSet<Option<(String, u64)>> = JoinSet::new();
    let mut in_flight_handles: HashMap<String, (u64, AbortHandle)> = HashMap::new();
    let mut next_token: u64 = 0;
    let mut loop_err: Option<io::Error> = None;
    let mut writer_finished = false;

    loop {
        tokio::select! {
            line_res = lines.next_line() => {
                match line_res {
                    Ok(Some(line)) => {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        let msg = match serde_json::from_str::<Value>(trimmed) {
                            Ok(msg) => msg,
                            Err(err) => {
                                let reply = json_err(
                                    Value::Null,
                                    -32700,
                                    format!("parse error: {err}"),
                                );
                                if let Ok(serialized) = serde_json::to_string(&reply)
                                    && out_tx.send(serialized).await.is_err()
                                {
                                    break;
                                }
                                continue;
                            }
                        };

                        if let Some(cancel_key) = cancelled_request_key(&msg) {
                            if let Some((_, handle)) = in_flight_handles.remove(&cancel_key) {
                                handle.abort();
                            }
                            continue;
                        }

                        let req_tag = request_id_key(&msg).map(|key| {
                            let token = next_token;
                            next_token = next_token.wrapping_add(1);
                            (key, token)
                        });
                        let req_tag_for_task = req_tag.clone();
                        let server = Arc::clone(&server);
                        let out_tx = out_tx.clone();
                        let handle = in_flight.spawn(async move {
                            if let Some(reply) = server.handle_message(msg).await
                                && let Ok(serialized) = serde_json::to_string(&reply)
                            {
                                let _ = out_tx.send(serialized).await;
                            }
                            req_tag_for_task
                        });
                        if let Some((key, token)) = req_tag {
                            in_flight_handles.insert(key, (token, handle));
                        }
                    }
                    Ok(None) => break,
                    Err(err) => {
                        loop_err = Some(err);
                        break;
                    }
                }
            }
            Some(joined) = in_flight.join_next(), if !in_flight.is_empty() => {
                if let Ok(Some((key, token))) = joined
                    && in_flight_handles
                        .get(&key)
                        .is_some_and(|(cur, _)| *cur == token)
                {
                    in_flight_handles.remove(&key);
                }
            }
            writer_res = &mut writer_task => {
                writer_finished = true;
                match writer_res {
                    Ok(Ok(())) => {}
                    Ok(Err(err)) => loop_err = Some(err),
                    Err(_) => {}
                }
                break;
            }
        }
    }

    // Abort all in-flight tasks and unwind them before dropping the cached
    // daemon client so the Unix socket closes immediately on EOF/BrokenPipe.
    in_flight.abort_all();
    in_flight_handles.clear();
    server.clear_client().await;
    while in_flight.join_next().await.is_some() {}

    drop(out_tx);
    if !writer_finished {
        match writer_task.await {
            Ok(Ok(())) => {}
            Ok(Err(err)) if loop_err.is_none() => loop_err = Some(err),
            Ok(Err(_)) | Err(_) => {}
        }
    }

    if let Some(err) = loop_err {
        return Err(err.into());
    }
    Ok(())
}

struct McpServer {
    state_dir: PathBuf,
    session_id: String,
    bound_workspace: Arc<Mutex<Option<String>>>,
    client: Arc<Mutex<Option<Arc<RpcClient>>>>,
}

#[derive(Clone, Serialize)]
struct SkillsReadRequest {
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    workspace: Option<String>,
}

#[derive(Deserialize)]
struct SkillsReadResponse {
    content: String,
}

#[derive(Clone, Serialize)]
struct SessionAskUserRequest {
    session_id: String,
    questions: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    workspace: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct SessionAskUserResponse {
    accepted: bool,
    #[serde(default)]
    answers: Option<Value>,
}

impl McpServer {
    fn new(state_dir: PathBuf, session_id: String, workspace: Option<PathBuf>) -> Self {
        Self {
            state_dir,
            session_id,
            bound_workspace: Arc::new(Mutex::new(
                workspace.map(|p| p.to_string_lossy().into_owned()),
            )),
            client: Arc::new(Mutex::new(None)),
        }
    }

    async fn connect(&self) -> std::result::Result<Arc<RpcClient>, String> {
        let mut guard = self.client.lock().await;
        if let Some(client) = guard.as_ref() {
            return Ok(Arc::clone(client));
        }
        let sock = daemon::socket_path(&self.state_dir);
        let client = RpcClient::connect_agent(
            &sock,
            "praxis-mcp",
            env!("CARGO_PKG_VERSION"),
            Some(build_id().to_owned()),
            &self.session_id,
        )
        .await
        .map_err(|e| {
            format!(
                "failed to connect to Praxis daemon at {}: {e}",
                sock.display()
            )
        })?;
        let client = Arc::new(client);
        *guard = Some(Arc::clone(&client));
        Ok(client)
    }

    async fn invalidate_client(&self, failed: &Arc<RpcClient>) {
        let mut guard = self.client.lock().await;
        if guard
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, failed))
        {
            *guard = None;
        }
    }

    async fn clear_client(&self) {
        let mut guard = self.client.lock().await;
        *guard = None;
    }

    async fn rpc_request<P, R>(&self, method: &str, params: P) -> std::result::Result<R, String>
    where
        P: Serialize + Clone + Send,
        R: DeserializeOwned,
    {
        for attempt in 0..2 {
            let client = self.connect().await?;
            match client.request::<P, R>(method, params.clone()).await {
                Ok(res) => return Ok(res),
                Err(err)
                    if attempt == 0
                        && matches!(
                            err,
                            RpcClientError::Transport(_) | RpcClientError::RestartNeeded(_)
                        ) =>
                {
                    self.invalidate_client(&client).await;
                }
                Err(err) => return Err(rpc_error_message(&err)),
            }
        }
        unreachable!()
    }

    async fn rpc_subscribe<P, N>(
        &self,
        method: &str,
        params: P,
        unsubscribe: &str,
    ) -> std::result::Result<(Arc<RpcClient>, Subscription<N>), String>
    where
        P: Serialize + Clone + Send,
        N: DeserializeOwned,
    {
        for attempt in 0..2 {
            let client = self.connect().await?;
            match client
                .subscribe::<P, N>(method, params.clone(), unsubscribe)
                .await
            {
                Ok(sub) => return Ok((client, sub)),
                Err(err)
                    if attempt == 0
                        && matches!(
                            err,
                            RpcClientError::Transport(_) | RpcClientError::RestartNeeded(_)
                        ) =>
                {
                    self.invalidate_client(&client).await;
                }
                Err(err) => return Err(rpc_error_message(&err)),
            }
        }
        unreachable!()
    }

    async fn resolve_bound_workspace(&self) -> std::result::Result<String, String> {
        if let Some(ws) = self.bound_workspace.lock().await.clone() {
            return Ok(ws);
        }
        let shown: Value = self
            .rpc_request(
                "session/show",
                SessionIdParams {
                    session_id: self.session_id.clone(),
                    workspace: None,
                    config: None,
                    origin: None,
                },
            )
            .await?;
        let ws = shown
            .get("project")
            .or_else(|| shown.get("workspace"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "failed to resolve workspace for bound session".to_owned())?
            .to_owned();
        let mut guard = self.bound_workspace.lock().await;
        if guard.is_none() {
            *guard = Some(ws.clone());
        }
        Ok(guard.clone().unwrap_or(ws))
    }

    async fn ensure_same_workspace(&self, target: &str) -> std::result::Result<String, String> {
        if target == self.session_id {
            return Ok(self.session_id.clone());
        }
        let workspace = self.resolve_bound_workspace().await?;
        let listed: SessionsListResult = self
            .rpc_request(
                "sessions/list",
                SessionsListParams {
                    workspace: Some(workspace),
                    all: Some(true),
                    config: None,
                    origin: None,
                    include_archived: None,
                },
            )
            .await?;

        if target == "parent" {
            let Some(me) = listed
                .sessions
                .iter()
                .find(|s| s.session_id == self.session_id)
            else {
                return Err("access denied: target session belongs to another workspace".to_owned());
            };
            let Some(parent_id) = me.parent.as_deref() else {
                return Err("this session has no parent".to_owned());
            };
            if listed.sessions.iter().any(|s| s.session_id == parent_id) {
                return Ok(parent_id.to_owned());
            }
            return Err("access denied: target session belongs to another workspace".to_owned());
        }

        if listed.sessions.iter().any(|s| s.session_id == target) {
            return Ok(target.to_owned());
        }

        let resolved: SessionResolveResult = self
            .rpc_request(
                "session/resolve",
                SessionResolveParams {
                    reference: target.to_owned(),
                    origin: None,
                },
            )
            .await?;

        if resolved.session_id == self.session_id
            || listed
                .sessions
                .iter()
                .any(|s| s.session_id == resolved.session_id)
        {
            return Ok(resolved.session_id);
        }

        let children: AgentListResult = self
            .rpc_request(
                "agent/list",
                AgentCallerParams {
                    session_id: self.session_id.clone(),
                },
            )
            .await?;
        if children
            .agents
            .iter()
            .any(|a| a["session_id"].as_str() == Some(resolved.session_id.as_str()))
        {
            return Ok(resolved.session_id);
        }

        Err("access denied: target session belongs to another workspace".to_owned())
    }

    async fn handle_message(&self, msg: Value) -> Option<Value> {
        let Some(obj) = msg.as_object() else {
            return Some(json_err(
                Value::Null,
                -32600,
                "invalid request: expected JSON object",
            ));
        };
        if let Some(version) = obj.get("jsonrpc")
            && version.as_str() != Some("2.0")
        {
            return Some(json_err(
                Value::Null,
                -32600,
                "invalid request: jsonrpc must be \"2.0\"",
            ));
        }
        let id = match obj.get("id") {
            None => None,
            Some(v) if is_valid_request_id(v) => Some(v.clone()),
            Some(_) => {
                return Some(json_err(
                    Value::Null,
                    -32600,
                    "invalid request: id must be a string or number",
                ));
            }
        };
        let Some(method) = obj
            .get("method")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            return Some(json_err(
                id.unwrap_or(Value::Null),
                -32600,
                "invalid request: missing method",
            ));
        };
        let id = id?;
        let params = match obj.get("params") {
            None | Some(Value::Null) => json!({}),
            Some(v @ Value::Object(_)) => v.clone(),
            Some(_) => {
                return Some(json_err(id, -32602, "invalid params: expected JSON object"));
            }
        };

        let reply = match method {
            "initialize" => json_ok(id, self.handle_initialize(&params).await),
            "ping" => json_ok(id, json!({})),
            "tools/list" => json_ok(id, json!({ "tools": tool_definitions() })),
            "tools/call" => self.handle_tools_call(id, &params).await,
            "resources/list" => self.handle_resources_list(id).await,
            "resources/read" => self.handle_resources_read(id, &params).await,
            _ => json_err(id, -32601, format!("method not found: {method}")),
        };
        Some(reply)
    }

    async fn handle_initialize(&self, params: &Value) -> Value {
        let requested = params
            .get("protocolVersion")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let version = if SUPPORTED_PROTOCOL_VERSIONS.contains(&requested) {
            requested
        } else {
            DEFAULT_PROTOCOL_VERSION
        };
        let workspace = self.bound_workspace.lock().await.clone();
        let workspace_line = match workspace.as_deref() {
            Some(ws) => format!("Workspace: {ws}."),
            None => "Workspace: inherited from bound session.".to_owned(),
        };
        let instructions = format!(
            r#"Praxis session {}. {workspace_line}
{}

# Working inside Praxis
Use your own environment's file and execution tools. The injected Praxis MCP server exposes the operations in tools/list. Use their input schemas. Native Praxis Python interpreter examples do not run through MCP. Keep calls scoped to the bound workspace and session unless the request identifies another target.

- For prior work, use `praxis_history_search`, then `praxis_history_around` with the hit's session_id and seq. Check `praxis_memory_search` for durable decisions and `praxis_forum_list` for recurring issues. Respect sharing preferences. Never post private material.
- Use `praxis_todo` for an existing checklist and `praxis_tasks` for shared ownership. Assigning a task does not start a turn. If delegation is warranted, use `praxis_agent_list` before `praxis_agent_spawn`. Check `praxis_agent_wait` for the result. Use `praxis_ask_user` for a necessary decision.
- Answer simple questions directly. In Web or Desktop prefer inline `praxis` charts, tables, calculators, quizzes and choices via `praxis-charts`. Use text or Markdown tables in terminals and bridges. Choices are local and cannot grant approval. Reserve answer-me-with-html for explicit standalone HTML or when named. Only use a billable image generator if available and explicitly requested.
- Use `praxis_artifacts_read` for archived attachments. For a requested transfer, use `praxis_handoff_create` with the relevant files and a concise next step. Use `praxis_skills_read` with name `praxis-acp` for concrete MCP examples. Read `praxis-agents` or `praxis-handoff` for the matching workflow. Honor named skills."#,
            self.session_id,
            crate::context::WORK_GUIDANCE
        );
        json!({
            "protocolVersion": version,
            "capabilities": {
                "tools": {},
                "resources": {},
            },
            "serverInfo": {
                "name": "praxis",
                "version": env!("CARGO_PKG_VERSION"),
            },
            "instructions": instructions,
        })
    }

    async fn handle_resources_list(&self, id: Value) -> Value {
        let workspace = match self.resolve_bound_workspace().await {
            Ok(ws) => Some(ws),
            Err(err) => return json_err(id, -32603, err),
        };
        let res: std::result::Result<Value, String> = self
            .rpc_request(
                "skills/list",
                WorkspaceConfigParams {
                    workspace,
                    config: None,
                    origin: None,
                },
            )
            .await;
        match res {
            Ok(data) => {
                let resources: Vec<Value> = data["skills"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|s| s["model_invocation"].as_bool() != Some(false))
                    .filter_map(|s| {
                        let name = s["name"].as_str()?;
                        let description = s["description"].as_str().unwrap_or_default();
                        Some(json!({
                            "uri": format!("{SKILL_URI_PREFIX}{name}"),
                            "name": name,
                            "description": description,
                            "mimeType": "text/markdown",
                        }))
                    })
                    .collect();
                json_ok(id, json!({ "resources": resources }))
            }
            Err(err) => json_err(id, -32603, err),
        }
    }

    async fn handle_resources_read(&self, id: Value, params: &Value) -> Value {
        let Some(uri) = params.get("uri").and_then(Value::as_str) else {
            return json_err(id, -32602, "missing required parameter: uri");
        };
        let Some(name) = uri.strip_prefix(SKILL_URI_PREFIX).filter(|s| !s.is_empty()) else {
            return json_err(
                id,
                -32602,
                format!("unsupported resource uri {uri:?}; expected {SKILL_URI_PREFIX}<name>"),
            );
        };
        let workspace = match self.resolve_bound_workspace().await {
            Ok(ws) => Some(ws),
            Err(err) => return json_err(id, -32603, err),
        };
        let res: std::result::Result<SkillsReadResponse, String> = self
            .rpc_request(
                "skills/read",
                SkillsReadRequest {
                    name: name.to_owned(),
                    workspace,
                },
            )
            .await;
        match res {
            Ok(skill) => json_ok(
                id,
                json!({
                    "contents": [{
                        "uri": uri,
                        "mimeType": "text/markdown",
                        "text": skill.content,
                    }]
                }),
            ),
            Err(err) => json_err(id, -32603, err),
        }
    }

    async fn handle_tools_call(&self, id: Value, params: &Value) -> Value {
        let Some(name) = params.get("name").and_then(Value::as_str) else {
            return json_err(id, -32602, "missing required parameter: name");
        };
        let args = match params.get("arguments") {
            Some(Value::Object(_)) => params["arguments"].clone(),
            Some(Value::Null) | None => json!({}),
            Some(_) => {
                return json_err(
                    id,
                    -32602,
                    "invalid params: arguments must be a JSON object",
                );
            }
        };

        let result = match name {
            "praxis_skills_list" => self.tool_skills_list().await,
            "praxis_skills_read" => self.tool_skills_read(&args).await,
            "praxis_agent_list" => self.tool_agent_list().await,
            "praxis_agent_spawn" => self.tool_agent_spawn(&args).await,
            "praxis_agent_wait" => self.tool_agent_wait(&args).await,
            "praxis_session_send" => self.tool_session_send(&args).await,
            "praxis_history_search" => self.tool_history_search(&args).await,
            "praxis_history_around" => self.tool_history_around(&args).await,
            "praxis_artifacts_read" => self.tool_artifacts_read(&args).await,
            "praxis_handoff_create" => self.tool_handoff_create(&args).await,
            "praxis_tasks" => self.tool_tasks(args).await,
            "praxis_todo" => self.tool_todo(&args).await,
            "praxis_ask_user" => self.tool_ask_user(&args).await,
            "praxis_forum_list" => self.tool_forum_list(&args).await,
            "praxis_forum_get" => self.tool_forum_get(&args).await,
            "praxis_forum_post" => self.tool_forum_post(&args).await,
            "praxis_forum_reply" => self.tool_forum_reply(&args).await,
            "praxis_ports_forward" => self.tool_ports_forward(&args).await,
            "praxis_ports_list" => self.tool_ports_list().await,
            "praxis_ports_close" => self.tool_ports_close(&args).await,
            "praxis_memory_list" => self.tool_memory_list(&args).await,
            "praxis_memory_search" => self.tool_memory_search(&args).await,
            "praxis_memory_create" => self.tool_memory_create(&args).await,
            "praxis_memory_update" => self.tool_memory_update(&args).await,
            "praxis_memory_delete" => self.tool_memory_delete(&args).await,
            other => return json_err(id, -32602, format!("unknown tool: {other}")),
        };

        let payload = match result {
            Ok(text) => tool_ok(text),
            Err(err) => tool_error(err),
        };
        json_ok(id, payload)
    }

    async fn tool_skills_list(&self) -> std::result::Result<String, String> {
        let workspace = self.resolve_bound_workspace().await?;
        let data: Value = self
            .rpc_request(
                "skills/list",
                WorkspaceConfigParams {
                    workspace: Some(workspace),
                    config: None,
                    origin: None,
                },
            )
            .await?;
        let skills: Vec<Value> = data["skills"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|s| s["model_invocation"].as_bool() != Some(false))
            .map(|s| {
                json!({
                    "name": s["name"],
                    "description": s["description"],
                    "source": s.get("source").or_else(|| s.get("scope")).cloned().unwrap_or(Value::Null),
                })
            })
            .collect();
        pretty_json(&json!({ "skills": skills }))
    }

    async fn tool_skills_read(&self, args: &Value) -> std::result::Result<String, String> {
        let name = required_str(args, "name")?;
        let workspace = self.resolve_bound_workspace().await?;
        let res: SkillsReadResponse = self
            .rpc_request(
                "skills/read",
                SkillsReadRequest {
                    name: name.to_owned(),
                    workspace: Some(workspace),
                },
            )
            .await?;
        Ok(res.content)
    }

    async fn tool_agent_list(&self) -> std::result::Result<String, String> {
        let workspace = self.resolve_bound_workspace().await?;
        let children_fut = self.rpc_request::<_, AgentListResult>(
            "agent/list",
            AgentCallerParams {
                session_id: self.session_id.clone(),
            },
        );
        let peers_fut = self.rpc_request::<_, SessionPeersResult>(
            "session/peers",
            AgentCallerParams {
                session_id: self.session_id.clone(),
            },
        );
        let scoped_fut = self.rpc_request::<_, SessionsListResult>(
            "sessions/list",
            SessionsListParams {
                workspace: Some(workspace.clone()),
                all: Some(true),
                config: None,
                origin: None,
                include_archived: None,
            },
        );
        let profiles_fut = self.rpc_request::<_, AgentsProfilesResult>(
            "agents/profiles",
            AgentsProfilesParams {
                workspace: Some(workspace),
                config: None,
                origin: None,
            },
        );
        let (children, peers, scoped, profiles) =
            tokio::try_join!(children_fut, peers_fut, scoped_fut, profiles_fut)?;

        let mut allowed: HashSet<String> =
            scoped.sessions.into_iter().map(|s| s.session_id).collect();
        allowed.insert(self.session_id.clone());
        for child in &children.agents {
            if let Some(id) = child["session_id"].as_str() {
                allowed.insert(id.to_owned());
            }
        }
        let filtered_peers: Vec<Value> = peers
            .sessions
            .into_iter()
            .filter(|s| {
                s["session_id"]
                    .as_str()
                    .is_some_and(|id| allowed.contains(id))
            })
            .collect();

        pretty_json(&json!({
            "session_id": self.session_id,
            "children": children.agents,
            "peers": filtered_peers,
            "profiles": profiles.profiles,
        }))
    }

    async fn resolve_active_turn_id(&self) -> String {
        if let Ok(status) = self
            .rpc_request::<_, DaemonStatusResult>("daemon/status", json!({}))
            .await
            && let Some(turn_id) = status
                .sessions
                .into_iter()
                .find(|s| s.session_id == self.session_id)
                .and_then(|s| s.turn_id)
                .filter(|t| !t.is_empty())
        {
            return turn_id;
        }
        let workspace = self.bound_workspace.lock().await.clone();
        if let Ok(shown) = self
            .rpc_request::<_, Value>(
                "session/show",
                SessionIdParams {
                    session_id: self.session_id.clone(),
                    workspace,
                    config: None,
                    origin: None,
                },
            )
            .await
        {
            if let Some(ws) = shown
                .get("project")
                .or_else(|| shown.get("workspace"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                let mut guard = self.bound_workspace.lock().await;
                if guard.is_none() {
                    *guard = Some(ws.to_owned());
                }
            }
            if let Some(turn_id) = shown["last_turn"]["turn_id"]
                .as_str()
                .filter(|t| !t.is_empty())
            {
                return turn_id.to_owned();
            }
        }
        "mcp".to_owned()
    }

    async fn tool_agent_spawn(&self, args: &Value) -> std::result::Result<String, String> {
        let prompt = required_str(args, "prompt")?.to_owned();
        let name = optional_str(args, "name")?;
        let profile = optional_str(args, "profile")?;
        let model = optional_str(args, "model")?;
        let effort = optional_str(args, "effort")?;
        let worktree = optional_bool(args, "worktree")?;
        let mode = optional_str(args, "mode")?
            .map(|raw| Mode::parse(&raw).map_err(|e| e.to_string()))
            .transpose()?;

        let turn_id = self.resolve_active_turn_id().await;
        let spawned: AgentSpawnResult = self
            .rpc_request(
                "agent/spawn",
                AgentSpawnParams {
                    acp_connect_ms: args["acp_connect_ms"].as_u64(),
                    acp_idle_ms: args["acp_idle_ms"].as_u64(),
                    acp_commands_ms: args["acp_commands_ms"].as_u64(),
                    acp_compact_ms: args["acp_compact_ms"].as_u64(),
                    session_id: self.session_id.clone(),
                    turn_id,
                    prompt,
                    name,
                    model,
                    effort,
                    detach: None,
                    notify: None,
                    worktree,
                    group: None,
                    profile,
                    mode: mode.map(|m| m.as_str().to_owned()),
                },
            )
            .await?;

        pretty_json(&spawned)
    }

    async fn tool_agent_wait(&self, args: &Value) -> std::result::Result<String, String> {
        let timeout = serde_json::from_value(args["timeout_ms"].clone())
            .map_err(|e| format!("timeout_ms: {e}"))?;
        let mut targets = match args.get("targets") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(items)) => items
                .iter()
                .map(|v| {
                    v.as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| "targets must be an array of strings".to_owned())
                })
                .collect::<std::result::Result<Vec<_>, _>>()?,
            Some(_) => return Err("targets must be an array of strings".to_owned()),
        };

        if targets.is_empty() {
            let listed: AgentListResult = self
                .rpc_request(
                    "agent/list",
                    AgentCallerParams {
                        session_id: self.session_id.clone(),
                    },
                )
                .await?;
            let running: Vec<String> = listed
                .agents
                .iter()
                .filter(|a| a["status"].as_str() == Some("running"))
                .filter_map(|a| a["session_id"].as_str().map(str::to_owned))
                .collect();
            targets = if !running.is_empty() {
                running
            } else {
                listed
                    .agents
                    .iter()
                    .filter_map(|a| a["session_id"].as_str().map(str::to_owned))
                    .collect()
            };
            if targets.is_empty() {
                return pretty_json(&json!({
                    "finished": [],
                    "events": [],
                    "timed_out": false,
                }));
            }
        }

        let (client, mut sub) = self
            .rpc_subscribe::<_, AgentWaitNotification>(
                "agent/wait",
                AgentWaitParams {
                    session_id: self.session_id.clone(),
                    session_ids: targets,
                    any: Some(false),
                    timeout,
                },
                "agent/wait/unwait",
            )
            .await?;

        let mut events = Vec::new();
        let mut finished = Vec::new();
        let mut timed_out = false;
        let mut saw_done = false;
        let wait_result = async {
            while let Some(item) = sub.next().await {
                match item {
                    Ok(AgentWaitNotification::Event { event }) => events.push(event),
                    Ok(AgentWaitNotification::Done {
                        finished: done,
                        timed_out: is_timeout,
                    }) => {
                        finished = done;
                        timed_out = is_timeout;
                        saw_done = true;
                        break;
                    }
                    Err(err) => return Err(format!("invalid wait notification: {err}")),
                }
            }
            Ok::<(), String>(())
        }
        .await;

        if tokio::time::timeout(UNSUBSCRIBE_TIMEOUT, sub.unsubscribe())
            .await
            .is_err()
        {
            self.invalidate_client(&client).await;
        }

        wait_result?;
        if !saw_done {
            self.invalidate_client(&client).await;
            return Err("agent/wait subscription closed before completion".to_owned());
        }
        pretty_json(&json!({
            "finished": finished,
            "events": events,
            "timed_out": timed_out,
        }))
    }

    async fn tool_session_send(&self, args: &Value) -> std::result::Result<String, String> {
        let target = required_str(args, "target")?.to_owned();
        let text = required_str(args, "text")?.to_owned();
        let delivery = optional_str(args, "delivery")?.unwrap_or_else(|| "queue".to_owned());
        if !matches!(delivery.as_str(), "queue" | "steer" | "redirect") {
            return Err(format!(
                "invalid delivery {delivery:?}; expected queue, steer, or redirect"
            ));
        }
        let target = self.ensure_same_workspace(&target).await?;
        let res: AgentSendResult = self
            .rpc_request(
                "session/send",
                AgentSendParams {
                    session_id: self.session_id.clone(),
                    target,
                    text,
                    how: delivery,
                    notify: None,
                    turn_id: None,
                },
            )
            .await?;
        pretty_json(&res)
    }

    async fn tool_history_search(&self, args: &Value) -> std::result::Result<String, String> {
        let query = optional_str(args, "query")?.unwrap_or_default();
        let kinds = optional_str_array(args, "kinds")?;
        let session_id = match optional_str(args, "session_id")? {
            Some(target) => Some(self.ensure_same_workspace(&target).await?),
            None => None,
        };
        let limit = optional_i64(args, "limit")?.unwrap_or(20).clamp(1, 100);
        let workspace = self.resolve_bound_workspace().await?;
        let res: SessionSearchResult = self
            .rpc_request(
                "session/search",
                SessionSearchParams {
                    query,
                    scope: SearchScope {
                        session_id,
                        project: Some(workspace),
                        ..Default::default()
                    },
                    kinds: (!kinds.is_empty()).then_some(kinds),
                    before: optional_i64(args, "before")?,
                    limit: Some(limit),
                    origin: None,
                    exclude: Vec::new(),
                    since: optional_str(args, "since")?,
                    until: optional_str(args, "until")?,
                    sort: None,
                },
            )
            .await?;
        pretty_json(&res)
    }

    async fn tool_history_around(&self, args: &Value) -> std::result::Result<String, String> {
        let seq = args
            .get("seq")
            .and_then(Value::as_i64)
            .ok_or_else(|| "missing required integer parameter: seq".to_owned())?;
        let raw_session_id =
            optional_str(args, "session_id")?.unwrap_or_else(|| self.session_id.clone());
        let before = optional_i64(args, "before")?.unwrap_or(15).clamp(0, 100);
        let after = optional_i64(args, "after")?.unwrap_or(15).clamp(0, 100);
        let session_id = self.ensure_same_workspace(&raw_session_id).await?;
        let res: SessionHistoryAroundResult = self
            .rpc_request(
                "session/historyAround",
                SessionHistoryAroundParams {
                    session_id,
                    seq,
                    before: Some(before),
                    after: Some(after),
                    origin: None,
                },
            )
            .await?;
        pretty_json(&res)
    }

    async fn tool_artifacts_read(&self, args: &Value) -> std::result::Result<String, String> {
        let raw_session_id =
            optional_str(args, "session_id")?.unwrap_or_else(|| self.session_id.clone());
        let artifact_id = optional_str(args, "artifact_id")?;
        let offset = optional_u64(args, "offset")?.unwrap_or(0);
        let limit = optional_u64(args, "limit")?;
        if limit == Some(0) {
            return Err("parameter limit must be a positive integer".to_owned());
        }

        let session_id = self.ensure_same_workspace(&raw_session_id).await?;

        let Some(artifact_id) = artifact_id.filter(|s| !s.trim().is_empty()) else {
            let listed: ArtifactsListResult = self
                .rpc_request(
                    "artifacts/list",
                    ArtifactsListParams {
                        session_id,
                        turn_id: None,
                        caller: Some(self.session_id.clone()),
                        origin: None,
                    },
                )
                .await?;
            return pretty_json(&listed);
        };

        let res: ArtifactReadResult = self
            .rpc_request(
                "artifacts/read",
                ArtifactsReadParams {
                    session_id: Some(session_id),
                    reference: artifact_id,
                    offset,
                    limit,
                    caller: Some(self.session_id.clone()),
                    origin: None,
                },
            )
            .await?;

        if res.session_id != self.session_id {
            self.ensure_same_workspace(&res.session_id).await?;
        }

        let bytes = BASE64
            .decode(&res.data)
            .map_err(|e| format!("failed to decode artifact base64: {e}"))?;
        let binary_mime = res.mime.as_deref().is_some_and(|m| {
            m.starts_with("image/")
                || m.starts_with("audio/")
                || m.starts_with("video/")
                || m == "application/octet-stream"
                || m == "application/pdf"
        });
        if !binary_mime
            && let Some((text, next_offset)) = decode_text_chunk(&bytes, offset, res.eof)
        {
            let mut out = text.to_owned();
            if !res.eof {
                out.push_str(&format!(
                    "\n\n[truncated: read {} of {} bytes; nextOffset={}]",
                    text.len(),
                    res.size,
                    next_offset
                ));
            }
            return Ok(out);
        }

        pretty_json(&json!({
            "id": res.id,
            "session_id": res.session_id,
            "name": res.name,
            "mime": res.mime,
            "size": res.size,
            "bytes_read": bytes.len(),
            "nextOffset": res.next_offset,
            "eof": res.eof,
            "sha256": res.sha256,
            "binary": true,
        }))
    }

    async fn tool_handoff_create(&self, args: &Value) -> std::result::Result<String, String> {
        let format = match optional_str(args, "format")?.as_deref() {
            None => None,
            Some("prompt") => Some(HandoffFormat::Prompt),
            Some("bundle") => Some(HandoffFormat::Bundle),
            Some(other) => {
                return Err(format!(
                    "invalid format {other:?}; expected prompt or bundle"
                ));
            }
        };
        let files = optional_str_array(args, "files")?;
        let through_seq = optional_i64(args, "through_seq")?;
        let before = optional_i64(args, "before")?;
        let after = optional_i64(args, "after")?;

        let res: HandoffResult = self
            .rpc_request(
                "session/handoff",
                SessionHandoffParams {
                    session_id: self.session_id.clone(),
                    through_seq,
                    before,
                    after,
                    files,
                    format,
                    note: None,
                    origin: None,
                },
            )
            .await?;
        pretty_json(&res)
    }

    async fn tool_tasks(&self, mut args: Value) -> std::result::Result<String, String> {
        let method = if args.get("action").and_then(Value::as_str) == Some("list") {
            args.as_object_mut().unwrap().remove("action");
            "tasks/list"
        } else {
            args["client_msg_id"] = json!(uuid::Uuid::new_v4().to_string());
            "tasks/change"
        };
        let result: Value = self.rpc_request(method, args).await?;
        pretty_json(&result)
    }

    async fn tool_todo(&self, args: &Value) -> std::result::Result<String, String> {
        let action = optional_str(args, "action")?.unwrap_or_else(|| "get".to_owned());
        match action.as_str() {
            "get" => {
                let workspace = self.bound_workspace.lock().await.clone();
                let shown: Value = self
                    .rpc_request(
                        "session/show",
                        SessionIdParams {
                            session_id: self.session_id.clone(),
                            workspace,
                            config: None,
                            origin: None,
                        },
                    )
                    .await?;
                if let Some(ws) = shown
                    .get("project")
                    .or_else(|| shown.get("workspace"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    let mut guard = self.bound_workspace.lock().await;
                    if guard.is_none() {
                        *guard = Some(ws.to_owned());
                    }
                }
                let items = shown
                    .get("todos")
                    .filter(|v| v.is_array())
                    .cloned()
                    .unwrap_or_else(|| json!([]));
                pretty_json(&json!({
                    "session_id": self.session_id,
                    "items": items,
                }))
            }
            "set" => {
                let raw_items = args
                    .get("items")
                    .and_then(Value::as_array)
                    .ok_or_else(|| "items array is required when action is \"set\"".to_owned())?;
                let inputs = parse_todo_inputs(raw_items)?;
                let workspace = self.resolve_bound_workspace().await?;
                let res: ControlApplyResult = self
                    .rpc_request(
                        "control/apply",
                        ControlApplyParams {
                            session_id: self.session_id.clone(),
                            control: ControlOp::SetTodo(inputs),
                            workspace: Some(workspace),
                            base_url: None,
                            config: None,
                            origin: None,
                        },
                    )
                    .await?;
                pretty_json(&json!({
                    "session_id": self.session_id,
                    "report": res.report,
                }))
            }
            other => Err(format!("invalid action {other:?}; expected get or set")),
        }
    }

    async fn tool_ask_user(&self, args: &Value) -> std::result::Result<String, String> {
        let questions = args
            .get("questions")
            .filter(|v| v.is_array())
            .cloned()
            .ok_or_else(|| "missing required array parameter: questions".to_owned())?;
        let workspace = self.resolve_bound_workspace().await?;
        let res: SessionAskUserResponse = self
            .rpc_request(
                "session/askUser",
                SessionAskUserRequest {
                    session_id: self.session_id.clone(),
                    questions,
                    workspace: Some(workspace),
                },
            )
            .await?;
        pretty_json(&res)
    }

    async fn tool_forum_list(&self, args: &Value) -> std::result::Result<String, String> {
        let category = optional_str(args, "category")?;
        let status = optional_str(args, "status")?;
        let tag = optional_str(args, "tag")?;
        let search = optional_str(args, "search")?;
        let limit = optional_u64(args, "limit")?
            .map(|n| usize::try_from(n).map_err(|_| "parameter limit is too large".to_owned()))
            .transpose()?;
        let res: ForumListResult = self
            .rpc_request(
                "forum/list",
                ForumListParams {
                    category,
                    status,
                    tag,
                    workspace: None,
                    search,
                    limit,
                    offset: None,
                    origin: None,
                },
            )
            .await?;
        pretty_json(&res)
    }

    async fn tool_forum_get(&self, args: &Value) -> std::result::Result<String, String> {
        let post_id = required_str(args, "post_id")?.to_owned();
        let res: ForumGetResult = self
            .rpc_request(
                "forum/get",
                ForumGetParams {
                    post_id,
                    origin: None,
                },
            )
            .await?;
        pretty_json(&res)
    }

    async fn tool_forum_post(&self, args: &Value) -> std::result::Result<String, String> {
        let title = required_str(args, "title")?.to_owned();
        let body = required_str(args, "body")?.to_owned();
        let category = optional_str(args, "category")?;
        let tags = optional_str_array(args, "tags")?;
        let workspace = self.resolve_bound_workspace().await.ok();
        let res: ForumCreatePostResult = self
            .rpc_request(
                "forum/post",
                ForumCreatePostParams {
                    title,
                    body,
                    category,
                    tags,
                    workspace,
                    author_kind: Some("agent".to_owned()),
                    author_session_id: Some(self.session_id.clone()),
                    author_name: None,
                    origin: None,
                },
            )
            .await?;
        pretty_json(&res)
    }

    async fn tool_forum_reply(&self, args: &Value) -> std::result::Result<String, String> {
        let post_id = required_str(args, "post_id")?.to_owned();
        let body = required_str(args, "body")?.to_owned();
        let parent_reply_id = optional_str(args, "parent_reply_id")?;
        let res: ForumCreateReplyResult = self
            .rpc_request(
                "forum/reply",
                ForumCreateReplyParams {
                    post_id,
                    body,
                    parent_reply_id,
                    author_kind: Some("agent".to_owned()),
                    author_session_id: Some(self.session_id.clone()),
                    author_name: None,
                    origin: None,
                },
            )
            .await?;
        pretty_json(&res)
    }

    async fn tool_ports_forward(&self, args: &Value) -> std::result::Result<String, String> {
        let port_u64 = args
            .get("port")
            .and_then(Value::as_u64)
            .ok_or_else(|| "missing required integer parameter: port".to_owned())?;
        let port = u16::try_from(port_u64)
            .ok()
            .filter(|p| *p > 0)
            .ok_or_else(|| "parameter port must be between 1 and 65535".to_owned())?;
        let label = optional_str(args, "label")?;
        let workspace = self.resolve_bound_workspace().await.ok();
        let res: Value = self
            .rpc_request(
                "ports/forward",
                json!({
                    "port": port,
                    "label": label,
                    "session_id": self.session_id,
                    "workspace": workspace,
                }),
            )
            .await?;
        pretty_json(&res)
    }

    async fn tool_ports_list(&self) -> std::result::Result<String, String> {
        let res: Value = self
            .rpc_request(
                "ports/list",
                json!({
                    "session_id": self.session_id,
                }),
            )
            .await?;
        pretty_json(&res)
    }

    async fn tool_ports_close(&self, args: &Value) -> std::result::Result<String, String> {
        let id = required_str(args, "id")?.to_owned();
        let res: Value = self.rpc_request("ports/close", json!({ "id": id })).await?;
        pretty_json(&res)
    }

    async fn memory_workspace_for(&self, scope: Option<&str>) -> Option<String> {
        if scope.is_some_and(|s| s.trim().eq_ignore_ascii_case("global")) {
            None
        } else {
            self.resolve_bound_workspace().await.ok()
        }
    }

    async fn tool_memory_list(&self, args: &Value) -> std::result::Result<String, String> {
        let scope = optional_str(args, "scope")?;
        let kind = optional_str(args, "kind")?;
        let tag = optional_str(args, "tag")?;
        let pinned = optional_bool(args, "pinned")?;
        let auto_inject = optional_bool(args, "auto_inject")?;
        let query = optional_str(args, "query")?;
        let limit = optional_u64(args, "limit")?
            .map(|n| usize::try_from(n).map_err(|_| "parameter limit is too large".to_owned()))
            .transpose()?;
        let workspace = self.memory_workspace_for(scope.as_deref()).await;
        let res: Value = self
            .rpc_request(
                "memory/list",
                json!({
                    "scope": scope,
                    "workspace": workspace,
                    "kind": kind,
                    "tag": tag,
                    "pinned": pinned,
                    "auto_inject": auto_inject,
                    "query": query,
                    "limit": limit,
                }),
            )
            .await?;
        pretty_json(&res)
    }

    async fn tool_memory_search(&self, args: &Value) -> std::result::Result<String, String> {
        let query = required_str(args, "query")?.to_owned();
        let scope = optional_str(args, "scope")?;
        let kind = optional_str(args, "kind")?;
        let limit = optional_u64(args, "limit")?
            .map(|n| usize::try_from(n).map_err(|_| "parameter limit is too large".to_owned()))
            .transpose()?;
        let workspace = self.memory_workspace_for(scope.as_deref()).await;
        let res: Value = self
            .rpc_request(
                "memory/search",
                json!({
                    "query": query,
                    "scope": scope,
                    "workspace": workspace,
                    "kind": kind,
                    "limit": limit,
                }),
            )
            .await?;
        pretty_json(&res)
    }

    async fn tool_memory_create(&self, args: &Value) -> std::result::Result<String, String> {
        let title = required_str(args, "title")?.to_owned();
        let content = required_str(args, "content")?.to_owned();
        let scope = optional_str(args, "scope")?.unwrap_or_else(|| "project".to_owned());
        let kind = optional_str(args, "kind")?.unwrap_or_else(|| "fact".to_owned());
        let tags = optional_str_array(args, "tags")?;
        let importance = optional_i64(args, "importance")?;
        let pinned = optional_bool(args, "pinned")?;
        let auto_inject = optional_bool(args, "auto_inject")?;
        let workspace = if scope.trim().eq_ignore_ascii_case("global") {
            None
        } else {
            Some(self.resolve_bound_workspace().await?)
        };
        let res: Value = self
            .rpc_request(
                "memory/create",
                json!({
                    "scope": scope,
                    "workspace": workspace,
                    "kind": kind,
                    "title": title,
                    "content": content,
                    "tags": tags,
                    "importance": importance,
                    "pinned": pinned,
                    "auto_inject": auto_inject,
                    "source_session_id": self.session_id,
                }),
            )
            .await?;
        pretty_json(&res)
    }

    async fn tool_memory_update(&self, args: &Value) -> std::result::Result<String, String> {
        let id = required_str(args, "id")?.to_owned();
        let title = optional_str(args, "title")?;
        let content = optional_str(args, "content")?;
        let kind = optional_str(args, "kind")?;
        let tags = match args.get("tags") {
            None | Some(Value::Null) => None,
            Some(_) => Some(optional_str_array(args, "tags")?),
        };
        let importance = optional_i64(args, "importance")?;
        let pinned = optional_bool(args, "pinned")?;
        let auto_inject = optional_bool(args, "auto_inject")?;
        let workspace = self.resolve_bound_workspace().await.ok();
        let res: Value = self
            .rpc_request(
                "memory/update",
                json!({
                    "id": id,
                    "workspace": workspace,
                    "kind": kind,
                    "title": title,
                    "content": content,
                    "tags": tags,
                    "importance": importance,
                    "pinned": pinned,
                    "auto_inject": auto_inject,
                }),
            )
            .await?;
        pretty_json(&res)
    }

    async fn tool_memory_delete(&self, args: &Value) -> std::result::Result<String, String> {
        let id = required_str(args, "id")?.to_owned();
        let workspace = self.resolve_bound_workspace().await.ok();
        let res: Value = self
            .rpc_request(
                "memory/delete",
                json!({
                    "id": id,
                    "workspace": workspace,
                }),
            )
            .await?;
        pretty_json(&res)
    }
}

fn is_valid_request_id(value: &Value) -> bool {
    value.is_string() || value.is_number()
}

fn request_id_key(msg: &Value) -> Option<String> {
    let id = msg.as_object()?.get("id")?;
    is_valid_request_id(id)
        .then(|| serde_json::to_string(id).ok())
        .flatten()
}

fn cancelled_request_key(msg: &Value) -> Option<String> {
    let obj = msg.as_object()?;
    if obj.contains_key("id") {
        return None;
    }
    if obj.get("method").and_then(Value::as_str) != Some("notifications/cancelled") {
        return None;
    }
    let req_id = obj.get("params")?.as_object()?.get("requestId")?;
    is_valid_request_id(req_id)
        .then(|| serde_json::to_string(req_id).ok())
        .flatten()
}

/// Decode a chunk of artifact bytes as UTF-8, cleanly trimming a trailing incomplete
/// multi-byte UTF-8 character split across a chunk boundary when `!eof`.
fn decode_text_chunk(bytes: &[u8], offset: u64, eof: bool) -> Option<(&str, u64)> {
    match std::str::from_utf8(bytes) {
        Ok(text) => Some((text, offset.saturating_add(bytes.len() as u64))),
        Err(err) if !eof && err.error_len().is_none() => {
            let valid_len = err.valid_up_to();
            let text = std::str::from_utf8(&bytes[..valid_len]).ok()?;
            Some((text, offset.saturating_add(valid_len as u64)))
        }
        Err(_) => None,
    }
}

fn parse_todo_inputs(raw_items: &[Value]) -> std::result::Result<Vec<TodoInput>, String> {
    let mut inputs = Vec::with_capacity(raw_items.len());
    for entry in raw_items {
        if let Some(text) = entry.as_str() {
            inputs.push(TodoInput::Text(text.to_owned()));
            continue;
        }
        let Some(obj) = entry.as_object() else {
            return Err("each todo item must be a string or object".to_owned());
        };
        let id = match obj.get("id") {
            None | Some(Value::Null) => None,
            Some(Value::Number(n)) => Some(
                n.as_u64()
                    .and_then(|v| u32::try_from(v).ok())
                    .ok_or_else(|| "todo item id must be a positive integer".to_owned())?,
            ),
            Some(Value::String(s)) if !s.trim().is_empty() => Some(
                s.trim()
                    .parse::<u32>()
                    .map_err(|_| format!("todo item id {s:?} must be a positive integer"))?,
            ),
            Some(Value::String(_)) => None,
            Some(_) => return Err("todo item id must be a positive integer".to_owned()),
        };
        let text = obj
            .get("text")
            .and_then(Value::as_str)
            .ok_or_else(|| "todo item requires a string text field".to_owned())?
            .to_owned();
        let status = match obj.get("status") {
            None | Some(Value::Null) => None,
            Some(v) => Some(
                v.as_str()
                    .ok_or_else(|| "todo item status must be a string".to_owned())?
                    .to_owned(),
            ),
        };
        let phase = match obj.get("phase") {
            None | Some(Value::Null) => None,
            Some(v) => Some(
                v.as_str()
                    .ok_or_else(|| "todo item phase must be a string".to_owned())?
                    .to_owned(),
            ),
        };
        inputs.push(TodoInput::Item {
            id,
            text,
            status,
            phase,
            notes: optional_str(entry, "notes")?,
        });
    }
    Ok(inputs)
}

fn required_str<'a>(args: &'a Value, field: &str) -> std::result::Result<&'a str, String> {
    args.get(field)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("missing required string parameter: {field}"))
}

fn optional_str(args: &Value, field: &str) -> std::result::Result<Option<String>, String> {
    match args.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_str()
            .map(|s| Some(s.to_owned()))
            .ok_or_else(|| format!("parameter {field} must be a string")),
    }
}

fn optional_str_array(args: &Value, field: &str) -> std::result::Result<Vec<String>, String> {
    match args.get(field) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(arr)) => arr
            .iter()
            .map(|v| {
                v.as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| format!("{field} must be an array of strings"))
            })
            .collect(),
        Some(_) => Err(format!("{field} must be an array of strings")),
    }
}

fn optional_bool(args: &Value, field: &str) -> std::result::Result<Option<bool>, String> {
    match args.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_bool()
            .map(Some)
            .ok_or_else(|| format!("parameter {field} must be a boolean")),
    }
}

fn optional_i64(args: &Value, field: &str) -> std::result::Result<Option<i64>, String> {
    match args.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_i64()
            .map(Some)
            .ok_or_else(|| format!("parameter {field} must be an integer")),
    }
}

fn optional_u64(args: &Value, field: &str) -> std::result::Result<Option<u64>, String> {
    match args.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_u64()
            .map(Some)
            .ok_or_else(|| format!("parameter {field} must be a non-negative integer")),
    }
}

fn pretty_json<T: Serialize>(value: &T) -> std::result::Result<String, String> {
    serde_json::to_string_pretty(value).map_err(|e| format!("serialization failed: {e}"))
}

fn json_ok(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

fn json_err(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message.into(),
        },
    })
}

fn tool_ok(text: String) -> Value {
    json!({
        "content": [{ "type": "text", "text": text }],
        "isError": false,
    })
}

fn tool_error(message: impl Into<String>) -> Value {
    json!({
        "content": [{ "type": "text", "text": message.into() }],
        "isError": true,
    })
}

fn tool_definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "praxis_skills_list",
            "description": "List available Praxis skills (built-in, user, and trusted project skills) with their descriptions and sources.",
            "inputSchema": {
                "type": "object",
                "properties": {},
            },
        }),
        json!({
            "name": "praxis_skills_read",
            "description": "Read the full SKILL.md markdown instructions of a named Praxis skill (e.g. \"praxis-acp\", \"praxis-agents\", \"praxis-handoff\").",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": {
                        "type": "string",
                        "description": "Exact skill name from praxis_skills_list."
                    }
                },
                "required": ["name"],
            },
        }),
        json!({
            "name": "praxis_agent_list",
            "description": "List child agents spawned by this session, peer sessions in the workspace, and configured external ACP agent profiles.",
            "inputSchema": {
                "type": "object",
                "properties": {},
            },
        }),
        json!({
            "name": "praxis_agent_spawn",
            "description": "Spawn a child Praxis or external ACP agent session to run a delegated task in parallel.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "prompt": {
                        "type": "string",
                        "description": "Task instructions for the spawned child agent."
                    },
                    "name": {
                        "type": "string",
                        "description": "Optional unique nickname for the child session."
                    },
                    "acp_connect_ms": {"type": "integer", "minimum": 0, "description": "ACP startup timeout in ms, 0 disables it."},
                    "acp_idle_ms": {"type": "integer", "minimum": 0, "description": "ACP prompt inactivity timeout in ms, 0 disables it."},
                    "acp_commands_ms": {"type": "integer", "minimum": 0, "description": "ACP command discovery timeout in ms, 0 disables it."},
                    "acp_compact_ms": {"type": "integer", "minimum": 0, "description": "ACP compaction inactivity timeout in ms, 0 disables it."},
                    "profile": {
                        "type": "string",
                        "description": "Optional ACP agent profile name from [agents.profiles.<name>]."
                    },
                    "model": {
                        "type": "string",
                        "description": "Optional model override for the child session."
                    },
                    "effort": {
                        "type": "string",
                        "description": "Optional reasoning effort level."
                    },
                    "worktree": {
                        "type": "boolean",
                        "description": "If true, create an isolated git worktree for the child session."
                    },
                    "mode": {
                        "type": "string",
                        "enum": ["build", "plan"],
                        "description": "Optional initial operating mode (build or plan) for the child session."
                    }
                },
                "required": ["prompt"],
            },
        }),
        json!({
            "name": "praxis_agent_wait",
            "description": "Wait for spawned child agents to finish their active turns and collect their terminal status and events.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "targets": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Child session IDs to wait for. Omit to wait for all running children of this session."
                    },
                    "timeout_ms": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "Optional wait timeout in milliseconds."
                    }
                },
            },
        }),
        json!({
            "name": "praxis_session_send",
            "description": "Send a message to a peer or child session using queue, steer, or redirect delivery.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": {
                        "type": "string",
                        "description": "Target session ID, unique prefix, nickname, or \"parent\"."
                    },
                    "text": {
                        "type": "string",
                        "description": "Message text to deliver."
                    },
                    "delivery": {
                        "type": "string",
                        "enum": ["queue", "steer", "redirect"],
                        "description": "Delivery mode: queue (default), steer (inject into active turn), or redirect (cancel active turn and restart)."
                    }
                },
                "required": ["target", "text"],
            },
        }),
        json!({
            "name": "praxis_history_search",
            "description": "Search committed project history, newest first. Omit query to filter by time or kind. Use contains:fragment for literal matching, then praxis_history_around to read evidence.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Search terms or filters."
                    },
                    "kinds": {"type":"array", "items":{"type":"string", "enum":["title","question","answer","report","error","tool","output"]}},
                    "since": {"type":"string", "description":"Inclusive lower bound, e.g. 7d"},
                    "until": {"type":"string", "description":"Inclusive upper bound"},
                    "before": {"type":"integer", "description":"next_before cursor"},
                    "session_id": {
                        "type": "string",
                        "description": "Optional session ID, prefix, or nickname filter."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 100,
                        "description": "Maximum number of hits to return (default 20)."
                    }
                },
            },
        }),
        json!({
            "name": "praxis_history_around",
            "description": "Read committed session events surrounding a given sequence number.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "seq": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Center event sequence number."
                    },
                    "session_id": {
                        "type": "string",
                        "description": "Target session ID (defaults to the current session)."
                    },
                    "before": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": 100,
                        "description": "Number of events before seq to include (default 15)."
                    },
                    "after": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": 100,
                        "description": "Number of events after seq to include (default 15)."
                    }
                },
                "required": ["seq"],
            },
        }),
        json!({
            "name": "praxis_artifacts_read",
            "description": "List archived session artifacts when artifact_id is omitted, or read an artifact's contents by ID or reference.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "artifact_id": {
                        "type": "string",
                        "description": "Artifact ID or reference to read. Omit to list artifacts."
                    },
                    "session_id": {
                        "type": "string",
                        "description": "Session ID to inspect (defaults to the current session)."
                    },
                    "offset": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "Optional byte offset to start reading from (default 0)."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Optional maximum number of bytes to read."
                    }
                },
            },
        }),
        json!({
            "name": "praxis_handoff_create",
            "description": "Create an immutable handoff snapshot of the current session for transferring context to another agent or session.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "format": {
                        "type": "string",
                        "enum": ["prompt", "bundle"],
                        "description": "Optional handoff output format: prompt or bundle (defaults to bundle when files are provided, otherwise prompt)."
                    },
                    "files": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional list of workspace file paths to highlight in the handoff."
                    },
                    "through_seq": {
                        "type": "integer",
                        "description": "Optional ending event sequence number."
                    },
                    "before": {
                        "type": "integer",
                        "description": "Optional number of events before through_seq to include."
                    },
                    "after": {
                        "type": "integer",
                        "description": "Optional number of events after through_seq to include."
                    }
                },
            },
        }),
        json!({
            "name":"praxis_tasks",
            "description":"Shared daemon tasks. Claim as this agent. Assign an owner or session without starting it. Pass version for conditional updates. Dates use YYYY-MM-DD.",
            "inputSchema":{"type":"object","required":["action"],"additionalProperties":false,"properties":{
                "action":{"type":"string","enum":["list","create","claim","assign","update"]},
                "id":{"type":"integer"},"parent_id":{"type":"integer"},"version":{"type":"integer"},
                "title":{"type":"string"},"notes":{"type":"string"},"assignee":{"type":"string"},
                "start_date":{"type":"string"},"due_date":{"type":"string"},
                "status":{"type":"string","enum":["pending","in_progress","blocked","done","cancelled"]}
            }}
        }),
        json!({
            "name": "praxis_todo",
            "description": "Get or replace the bound session's structured todo list.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["get", "set"],
                        "description": "Operation to perform: get (default) or set."
                    },
                    "items": {
                        "type": "array",
                        "description": "Complete replacement todo list (required when action is \"set\").",
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": {
                                    "type": "integer",
                                    "minimum": 1,
                                    "description": "Optional positive integer item ID."
                                },
                                "text": {
                                    "type": "string",
                                    "description": "Todo item description."
                                },
                                "status": {
                                    "type": "string",
                                    "enum": ["pending", "in_progress", "done"],
                                    "description": "Item status (default pending)."
                                },
                                "phase": {
                                    "type": "string",
                                    "description": "Optional phase label grouping related items."
                                },
                                "notes": {
                                    "type": "string",
                                    "description": "Acceptance notes. Omit to keep existing notes by ID or pass an empty string to clear."
                                }
                            },
                            "required": ["text"]
                        }
                    }
                },
            },
        }),
        {
            let form_fields_schema = json!({
                "type": "array",
                "description": "Form fields (required and non-empty when type is \"form\").",
                "items": {
                    "type": "object",
                    "properties": {
                        "name": {
                            "type": "string",
                            "description": "Field key in returned form values."
                        },
                        "label": {
                            "type": "string",
                            "description": "Optional display label (defaults to name)."
                        },
                        "type": {
                            "type": "string",
                            "enum": ["text", "number", "select"],
                            "description": "Field input type (default \"text\")."
                        },
                        "required": {
                            "type": "boolean",
                            "description": "Whether a non-empty value is required."
                        },
                        "options": {
                            "type": "array",
                            "description": "Selectable options when field type is \"select\" (strings or {label, value} objects).",
                            "items": {
                                "oneOf": [
                                    { "type": "string" },
                                    {
                                        "type": "object",
                                        "properties": {
                                            "label": { "type": "string" },
                                            "value": { "type": "string" }
                                        }
                                    }
                                ]
                            }
                        },
                        "default": {
                            "description": "Optional default value (string, number, or boolean)."
                        }
                    },
                    "required": ["name"]
                }
            });
            json!({
                "name": "praxis_ask_user",
                "description": "Ask the user one or more structured questions in the Praxis UI and wait for their answers.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "questions": {
                            "type": "array",
                            "description": "Structured questions to present to the user.",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "type": {
                                        "type": "string",
                                        "enum": ["choice", "form"],
                                        "description": "Optional question kind: \"choice\" (default) or \"form\" (requires non-empty fields)."
                                    },
                                    "question": {
                                        "type": "string",
                                        "description": "Question text shown to the user."
                                    },
                                    "header": {
                                        "type": "string",
                                        "description": "Optional short header label."
                                    },
                                    "options": {
                                        "type": "array",
                                        "items": {
                                            "type": "object",
                                            "properties": {
                                                "label": {
                                                    "type": "string",
                                                    "description": "Option label."
                                                },
                                                "description": {
                                                    "type": "string",
                                                    "description": "Optional explanation of this option."
                                                }
                                            },
                                            "required": ["label"]
                                        },
                                        "description": "Optional selectable choices."
                                    },
                                    "multi": {
                                        "type": "boolean",
                                        "description": "Allow selecting multiple options."
                                    },
                                    "fields": form_fields_schema
                                },
                                "required": ["question"]
                            }
                        }
                    },
                    "required": ["questions"],
                },
            })
        },
        json!({
            "name": "praxis_forum_list",
            "description": "List or search posts on the global Praxis multi-agent forum across all sessions and workspaces.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "category": {
                        "type": "string",
                        "description": "Optional category filter (e.g. general, findings, decisions, questions, bugs, status)."
                    },
                    "status": {
                        "type": "string",
                        "description": "Optional status filter (open, resolved, archived, or all)."
                    },
                    "tag": {
                        "type": "string",
                        "description": "Optional tag filter."
                    },
                    "search": {
                        "type": "string",
                        "description": "Optional full-text search query."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Optional maximum number of posts to return."
                    }
                },
            },
        }),
        json!({
            "name": "praxis_forum_get",
            "description": "Get a global Praxis forum post and its replies by post ID (supports unique short prefix).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "post_id": {
                        "type": "string",
                        "description": "Forum post ID or unique prefix."
                    }
                },
                "required": ["post_id"],
            },
        }),
        json!({
            "name": "praxis_forum_post",
            "description": "Create a new post on the global Praxis multi-agent forum, attributed to this session.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": {
                        "type": "string",
                        "description": "Concise descriptive post title."
                    },
                    "body": {
                        "type": "string",
                        "description": "Markdown post body."
                    },
                    "category": {
                        "type": "string",
                        "description": "Optional category (e.g. general, findings, decisions, questions, bugs, status)."
                    },
                    "tags": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional list of tags."
                    }
                },
                "required": ["title", "body"],
            },
        }),
        json!({
            "name": "praxis_forum_reply",
            "description": "Reply to an existing global Praxis forum post, attributed to this session.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "post_id": {
                        "type": "string",
                        "description": "Forum post ID or unique prefix."
                    },
                    "body": {
                        "type": "string",
                        "description": "Markdown reply body."
                    },
                    "parent_reply_id": {
                        "type": "string",
                        "description": "Optional parent reply ID for nested replies."
                    }
                },
                "required": ["post_id", "body"],
            },
        }),
        json!({
            "name": "praxis_ports_forward",
            "description": "Forward a local loopback port (e.g. dev server) so the user can preview it via Praxis Web/Desktop.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "port": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 65535,
                        "description": "Local loopback TCP port to forward."
                    },
                    "label": {
                        "type": "string",
                        "description": "Optional human-readable label (e.g. \"vite dev\", \"docs\")."
                    }
                },
                "required": ["port"],
            },
        }),
        json!({
            "name": "praxis_ports_list",
            "description": "List active forwarded ports for this session.",
            "inputSchema": {
                "type": "object",
                "properties": {},
            },
        }),
        json!({
            "name": "praxis_ports_close",
            "description": "Close an active forwarded port by ID or unique prefix.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {
                        "type": "string",
                        "description": "Forwarded port ID or unique prefix."
                    }
                },
                "required": ["id"],
            },
        }),
        json!({
            "name": "praxis_memory_list",
            "description": "List persistent project or global structured memories.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "scope": {
                        "type": "string",
                        "enum": ["project", "global"],
                        "description": "Optional scope filter."
                    },
                    "kind": {
                        "type": "string",
                        "enum": ["fact", "preference", "decision", "episode"],
                        "description": "Optional kind filter."
                    },
                    "tag": {
                        "type": "string",
                        "description": "Optional tag filter."
                    },
                    "pinned": {
                        "type": "boolean",
                        "description": "Optional pinned filter."
                    },
                    "auto_inject": {
                        "type": "boolean",
                        "description": "Optional auto_inject filter."
                    },
                    "query": {
                        "type": "string",
                        "description": "Optional search query string."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Optional maximum number of memories to return."
                    }
                },
            },
        }),
        json!({
            "name": "praxis_memory_search",
            "description": "Search persistent project and global memories by query.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Search query string."
                    },
                    "scope": {
                        "type": "string",
                        "enum": ["project", "global"],
                        "description": "Optional scope filter."
                    },
                    "kind": {
                        "type": "string",
                        "enum": ["fact", "preference", "decision", "episode"],
                        "description": "Optional kind filter."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Optional maximum number of hits to return."
                    }
                },
                "required": ["query"],
            },
        }),
        json!({
            "name": "praxis_memory_create",
            "description": "Create a persistent project or global structured memory.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": {
                        "type": "string",
                        "description": "Concise descriptive memory title."
                    },
                    "content": {
                        "type": "string",
                        "description": "Markdown memory content."
                    },
                    "scope": {
                        "type": "string",
                        "enum": ["project", "global"],
                        "description": "Memory scope: project (default) or global."
                    },
                    "kind": {
                        "type": "string",
                        "enum": ["fact", "preference", "decision", "episode"],
                        "description": "Memory kind: fact (default), preference, decision, or episode."
                    },
                    "tags": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional list of tags."
                    },
                    "importance": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 5,
                        "description": "Importance score 1..5 (default 3)."
                    },
                    "pinned": {
                        "type": "boolean",
                        "description": "Pin this memory so it is prioritized in recall."
                    },
                    "auto_inject": {
                        "type": "boolean",
                        "description": "Whether to auto-inject into future turns (default true)."
                    }
                },
                "required": ["title", "content"],
            },
        }),
        json!({
            "name": "praxis_memory_update",
            "description": "Update an existing persistent memory by ID or unique prefix.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {
                        "type": "string",
                        "description": "Memory ID or unique prefix."
                    },
                    "title": {
                        "type": "string",
                        "description": "Updated title."
                    },
                    "content": {
                        "type": "string",
                        "description": "Updated content."
                    },
                    "kind": {
                        "type": "string",
                        "enum": ["fact", "preference", "decision", "episode"],
                        "description": "Updated memory kind."
                    },
                    "tags": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Replacement tags array."
                    },
                    "importance": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 5,
                        "description": "Updated importance 1..5."
                    },
                    "pinned": {
                        "type": "boolean",
                        "description": "Updated pinned flag."
                    },
                    "auto_inject": {
                        "type": "boolean",
                        "description": "Updated auto_inject flag."
                    }
                },
                "required": ["id"],
            },
        }),
        json!({
            "name": "praxis_memory_delete",
            "description": "Delete a persistent memory by ID or unique prefix.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {
                        "type": "string",
                        "description": "Memory ID or unique prefix."
                    }
                },
                "required": ["id"],
            },
        }),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn tool_definitions_have_valid_object_schemas() {
        let tools = tool_definitions();
        let expected: HashSet<&str> = [
            "praxis_skills_list",
            "praxis_skills_read",
            "praxis_agent_list",
            "praxis_agent_spawn",
            "praxis_agent_wait",
            "praxis_session_send",
            "praxis_history_search",
            "praxis_history_around",
            "praxis_artifacts_read",
            "praxis_handoff_create",
            "praxis_tasks",
            "praxis_todo",
            "praxis_ask_user",
            "praxis_forum_list",
            "praxis_forum_get",
            "praxis_forum_post",
            "praxis_forum_reply",
            "praxis_ports_forward",
            "praxis_ports_list",
            "praxis_ports_close",
            "praxis_memory_list",
            "praxis_memory_search",
            "praxis_memory_create",
            "praxis_memory_update",
            "praxis_memory_delete",
        ]
        .into_iter()
        .collect();

        assert_eq!(tools.len(), expected.len());
        let mut seen = HashSet::new();
        for tool in &tools {
            let name = tool["name"].as_str().expect("tool name string");
            assert!(seen.insert(name), "duplicate tool name {name}");
            assert!(expected.contains(name), "unexpected tool name {name}");
            assert!(
                !tool["description"]
                    .as_str()
                    .unwrap_or_default()
                    .trim()
                    .is_empty(),
                "empty description for {name}"
            );
            let schema = tool["inputSchema"]
                .as_object()
                .expect("inputSchema must be an object");
            assert_eq!(schema.get("type").and_then(Value::as_str), Some("object"));
            let props = schema
                .get("properties")
                .and_then(Value::as_object)
                .expect("properties must be an object");
            if let Some(required) = schema.get("required").and_then(Value::as_array) {
                for req in required {
                    let key = req.as_str().expect("required key string");
                    assert!(
                        props.contains_key(key),
                        "tool {name} requires unknown property {key}"
                    );
                }
            }
            if name == "praxis_agent_spawn" {
                assert!(
                    !props.contains_key("sandbox"),
                    "praxis_agent_spawn must not expose sandbox override"
                );
            }
            if name == "praxis_artifacts_read" {
                assert!(props.contains_key("offset"));
                assert!(props.contains_key("limit"));
            }
            if name == "praxis_ask_user" {
                let q_props = props["questions"]["items"]["properties"]
                    .as_object()
                    .expect("praxis_ask_user question item properties");
                assert!(q_props.contains_key("type"));
                assert!(q_props.contains_key("fields"));
            }
        }
        assert_eq!(seen, expected);
    }

    #[tokio::test]
    async fn initialize_and_tools_list_roundtrip() {
        let server = McpServer::new(
            PathBuf::from("/tmp/praxis-test-state"),
            "sess-abc123".to_owned(),
            Some(PathBuf::from("/tmp/workspace")),
        );

        let init = server
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": { "protocolVersion": "2025-03-26" }
            }))
            .await
            .expect("initialize response");
        assert_eq!(init["id"], 1);
        assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(init["result"]["serverInfo"]["name"], "praxis");
        assert!(init["result"]["capabilities"]["tools"].is_object());
        assert!(init["result"]["capabilities"]["resources"].is_object());
        let instructions = init["result"]["instructions"].as_str().unwrap();
        assert!(instructions.contains("sess-abc123"));
        assert!(instructions.contains(crate::context::WORK_GUIDANCE));
        assert!(
            instructions.find("prefer inline").unwrap()
                < instructions.find("praxis_skills_read").unwrap()
        );
        assert!(instructions.contains("/tmp/workspace"));
        for name in [
            "praxis_tasks",
            "praxis_todo",
            "praxis_history_search",
            "praxis_history_around",
            "praxis_memory_search",
            "praxis_forum_list",
            "praxis_skills_read",
        ] {
            assert!(instructions.contains(name));
            assert!(
                super::tool_definitions()
                    .iter()
                    .any(|tool| tool["name"] == name)
            );
        }
        assert!(instructions.contains("praxis-acp"));
        assert!(instructions.contains("praxis-agents"));
        assert!(instructions.contains("praxis-handoff"));
        assert!(!instructions.contains("praxis-host"));

        let fallback = server
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "initialize",
                "params": { "protocolVersion": "2020-01-01" }
            }))
            .await
            .expect("fallback initialize response");
        assert_eq!(
            fallback["result"]["protocolVersion"],
            DEFAULT_PROTOCOL_VERSION
        );
        assert_eq!(fallback["result"]["protocolVersion"], "2025-06-18");

        let notif = server
            .handle_message(json!({
                "jsonrpc": "2.0",
                "method": "notifications/initialized"
            }))
            .await;
        assert!(notif.is_none());

        let ping = server
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": "ping-1",
                "method": "ping"
            }))
            .await
            .expect("ping response");
        assert_eq!(ping["id"], "ping-1");
        assert_eq!(ping["result"], json!({}));

        let list = server
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/list"
            }))
            .await
            .expect("tools/list response");
        assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 25);

        let unknown = server
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "unknown/method"
            }))
            .await
            .expect("error response");
        assert_eq!(unknown["error"]["code"], -32601);
    }

    #[tokio::test]
    async fn jsonrpc_validation_rejects_invalid_requests_and_params() {
        let server = McpServer::new(
            PathBuf::from("/tmp/praxis-test-state"),
            "sess-abc123".to_owned(),
            Some(PathBuf::from("/tmp/workspace")),
        );

        for invalid in [
            json!([]),
            json!("hello"),
            json!(42),
            json!(null),
            json!({}),
            json!({"jsonrpc": "2.0", "id": null, "method": "ping"}),
            json!({"jsonrpc": "2.0", "id": true, "method": "ping"}),
            json!({"jsonrpc": "2.0", "id": {}, "method": "ping"}),
            json!({"jsonrpc": "2.0", "id": [], "method": "ping"}),
        ] {
            let reply = server
                .handle_message(invalid.clone())
                .await
                .expect("invalid request must return error response");
            assert_eq!(reply["id"], Value::Null, "for input {invalid}");
            assert_eq!(reply["error"]["code"], -32600, "for input {invalid}");
        }

        let unknown_tool = server
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 10,
                "method": "tools/call",
                "params": { "name": "praxis_nonexistent", "arguments": {} }
            }))
            .await
            .expect("unknown tool error");
        assert_eq!(unknown_tool["id"], 10);
        assert_eq!(unknown_tool["error"]["code"], -32602);

        let bad_args = server
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 11,
                "method": "tools/call",
                "params": { "name": "praxis_todo", "arguments": ["not", "object"] }
            }))
            .await
            .expect("bad arguments error");
        assert_eq!(bad_args["id"], 11);
        assert_eq!(bad_args["error"]["code"], -32602);

        let invalid_mode = server
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 12,
                "method": "tools/call",
                "params": {
                    "name": "praxis_agent_spawn",
                    "arguments": {
                        "prompt": "do work",
                        "profile": "codex",
                        "mode": "invalid"
                    }
                }
            }))
            .await
            .expect("invalid mode error");
        assert_eq!(invalid_mode["id"], 12);
        assert_eq!(invalid_mode["result"]["isError"], true);
        assert!(
            invalid_mode["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("invalid mode")
        );
    }

    #[test]
    fn decode_text_chunk_handles_split_utf8_boundaries() {
        let full = "你好世界".as_bytes(); // 4 chars * 3 bytes = 12 bytes
        // Split after 4 bytes: "你" (3 bytes) + 1 leading byte of "好".
        assert_eq!(decode_text_chunk(&full[..4], 10, false), Some(("你", 13)));
        // Same incomplete trailing byte at EOF is invalid UTF-8.
        assert_eq!(decode_text_chunk(&full[..4], 10, true), None);
        // Clean boundary decode.
        assert_eq!(decode_text_chunk(full, 0, true), Some(("你好世界", 12)));
        // Genuine invalid byte in the middle fails even when !eof.
        assert_eq!(decode_text_chunk(b"abc\xffdef", 0, false), None);
    }
}
