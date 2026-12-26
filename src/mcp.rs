use crate::{
    Result,
    cancel::Cancellation,
    config::{Execution, Mcp as McpConfig, McpServer, McpTransport},
};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use rmcp::{
    RoleClient, ServiceExt,
    model::{
        CallToolRequest, CallToolRequestParams, ClientRequest, ListToolsRequest,
        PaginatedRequestParams, ServerResult,
    },
    service::{Peer, PeerRequestOptions, RunningService, ServiceError},
    transport::{
        StreamableHttpClientTransport, TokioChildProcess,
        streamable_http_client::StreamableHttpClientTransportConfig,
    },
};
use serde_json::{Map, Value};
use std::{
    collections::BTreeMap,
    path::Path,
    process::Command,
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant},
};
use tokio::runtime::Runtime;
use tracing::Instrument as _;

const CANCEL_TIMEOUT: Duration = Duration::from_millis(100);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const TCP_KEEPALIVE: Duration = Duration::from_secs(30);
const POOL_IDLE_TIMEOUT: Duration = Duration::from_secs(60);
static RUNTIME: LazyLock<Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .thread_name("praxis-mcp")
        .enable_all()
        .build()
        .expect("failed to build shared MCP runtime")
});

/// The configured servers as (name, transport, enabled).
fn servers(config: &McpConfig) -> impl Iterator<Item = (&String, &'static str, bool)> {
    config.servers.iter().map(|(name, server)| {
        let transport = match server.transport {
            Some(McpTransport::Stdio) => "stdio",
            Some(McpTransport::StreamableHttp) => "streamable-http",
            None if server.url.is_some() => "streamable-http",
            None => "stdio",
        };
        (name, transport, server.enabled.unwrap_or(true))
    })
}

pub(crate) fn report_json(config: &McpConfig) -> Value {
    serde_json::json!({
        "servers": servers(config)
            .map(|(name, transport, enabled)| {
                serde_json::json!({"name": name, "transport": transport, "enabled": enabled})
            })
            .collect::<Vec<_>>(),
    })
}

#[derive(Debug)]
pub(crate) struct Timeout {
    pub(crate) execute: bool,
}

impl std::fmt::Display for Timeout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.execute {
            "execute timeout"
        } else {
            "MCP server timeout"
        })
    }
}

impl std::error::Error for Timeout {}

struct ConnectedServer {
    client: Arc<RunningService<RoleClient, ()>>,
    tools: Mutex<Option<Value>>,
}

pub(crate) struct Mcp {
    config: McpConfig,
    workspace: std::path::PathBuf,
    execution: Execution,
    env_references: Vec<String>,
    /// Shared so that calls from concurrent programs run side by side; the
    /// lock is held only to look up, connect or drop a server.
    servers: Mutex<BTreeMap<String, Arc<ConnectedServer>>>,
    /// Per-server singleflight locks so concurrent callers never spawn duplicate processes.
    init_locks: Mutex<BTreeMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl Mcp {
    pub(crate) fn new(
        config: McpConfig,
        workspace: &Path,
        execution: &Execution,
        env_references: &[String],
    ) -> Result<Self> {
        Ok(Self {
            config,
            workspace: workspace.to_path_buf(),
            execution: execution.clone(),
            env_references: env_references.to_vec(),
            servers: Mutex::new(BTreeMap::new()),
            init_locks: Mutex::new(BTreeMap::new()),
        })
    }

    pub(crate) fn servers(&self) -> Value {
        Value::Array(
            self.config
                .servers
                .iter()
                .filter(|(_, server)| server.enabled.unwrap_or(true))
                .map(|(name, _)| name.clone())
                .map(Value::String)
                .collect(),
        )
    }

    pub(crate) fn config(&self) -> &McpConfig {
        &self.config
    }

    pub(crate) fn set_env_references(&mut self, env_references: &[String]) {
        if self.env_references != env_references {
            self.env_references = env_references.to_vec();
            self.servers.get_mut().unwrap().clear();
            self.init_locks.get_mut().unwrap().clear();
        }
    }

    pub(crate) fn cached_tools(&self, server: &str) -> Option<Value> {
        let entry = self
            .servers
            .lock()
            .unwrap()
            .get(server)
            .filter(|entry| !entry.client.peer().is_transport_closed())
            .cloned()?;
        entry.tools.lock().unwrap().clone()
    }

    pub(crate) fn tools(
        &self,
        server: &str,
        cancellation: &Cancellation,
        deadline: Option<Instant>,
    ) -> Result<Value> {
        let entry = self.ensure(server, cancellation, deadline)?;
        if let Some(cached) = entry.tools.lock().unwrap().clone() {
            return Ok(cached);
        }
        let (deadline, server_timeout) = request_deadline(&self.config.servers[server], deadline)?;
        let mut cursor = None;
        let mut tools = Vec::new();
        loop {
            let wire_request = ClientRequest::ListToolsRequest(ListToolsRequest::with_param(
                PaginatedRequestParams::default().with_cursor(cursor.clone()),
            ));
            let result = self.request(
                server,
                None,
                &entry.client,
                wire_request,
                cancellation,
                deadline,
                server_timeout,
            )?;
            let ServerResult::ListToolsResult(result) = result else {
                tracing::warn!(
                    server = %server,
                    "MCP server returned an unexpected tools/list result"
                );
                return Err("MCP server returned an unexpected tools/list result".into());
            };
            tools.extend(result.tools);
            cursor = result.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
        let value = serde_json::to_value(tools)?;
        *entry.tools.lock().unwrap() = Some(value.clone());
        Ok(value)
    }

    pub(crate) fn search(
        &self,
        query: &str,
        limit: usize,
        cancellation: &Cancellation,
        deadline: Option<Instant>,
    ) -> Result<Value> {
        let query = query.trim().to_lowercase();
        if query.is_empty() || limit == 0 {
            return Err(
                "invalid host request: MCP search requires a query and a positive limit".into(),
            );
        }
        let mut matches = Vec::new();
        let mut errors = Map::new();
        for (server, _, _) in servers(&self.config).filter(|(_, _, enabled)| *enabled) {
            cancellation.check()?;
            let tools = match self.cached_tools(server) {
                Some(tools) => tools,
                None => match self.tools(server, cancellation, deadline) {
                    Ok(tools) => tools,
                    Err(error) => {
                        cancellation.check()?;
                        if error
                            .downcast_ref::<Timeout>()
                            .is_some_and(|timeout| timeout.execute)
                        {
                            return Err(error);
                        }
                        errors.insert(server.clone(), Value::String(error.to_string()));
                        continue;
                    }
                },
            };
            for tool in tools.as_array().unwrap() {
                let name = tool["name"].as_str().unwrap();
                let description = tool["description"].as_str().unwrap_or_default();
                let name_match = name.to_lowercase().contains(&query);
                if name_match || description.to_lowercase().contains(&query) {
                    matches.push((
                        !name_match,
                        serde_json::json!({
                            "server": server, "name": name, "description": description
                        }),
                    ));
                }
            }
        }
        cancellation.check()?;
        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            return Err(Box::new(Timeout { execute: true }));
        }
        matches.sort_by_key(|(description_only, _)| *description_only);
        let tools: Vec<_> = matches
            .into_iter()
            .take(limit)
            .map(|(_, tool)| tool)
            .collect();
        Ok(serde_json::json!({"tools": tools, "errors": errors}))
    }

    pub(crate) fn call(
        &self,
        server: &str,
        tool: &str,
        arguments: &Value,
        cancellation: &Cancellation,
        deadline: Option<Instant>,
    ) -> Result<Value> {
        let entry = self.ensure(server, cancellation, deadline)?;
        let (deadline, server_timeout) = request_deadline(&self.config.servers[server], deadline)?;
        let arguments: Map<String, Value> = match arguments {
            Value::Null => Map::new(),
            Value::Object(arguments) => arguments.clone(),
            _ => {
                tracing::warn!(
                    server = %server,
                    tool = %tool,
                    "MCP tool call arguments must be an object"
                );
                return Err(format!("MCP tool {tool:?} arguments must be an object").into());
            }
        };
        let wire_request = ClientRequest::CallToolRequest(CallToolRequest::new(
            CallToolRequestParams::new(tool.to_owned()).with_arguments(arguments),
        ));
        let result = self.request(
            server,
            Some(tool),
            &entry.client,
            wire_request,
            cancellation,
            deadline,
            server_timeout,
        )?;
        let ServerResult::CallToolResult(result) = result else {
            tracing::warn!(
                server = %server,
                tool = %tool,
                "MCP server returned an unexpected tools/call result"
            );
            return Err("MCP server returned an unexpected tools/call result".into());
        };
        Ok(serde_json::to_value(result)?)
    }

    #[allow(clippy::too_many_arguments)]
    fn request(
        &self,
        server: &str,
        tool: Option<&str>,
        client: &Arc<RunningService<RoleClient, ()>>,
        wire_request: ClientRequest,
        cancellation: &Cancellation,
        deadline: Option<Instant>,
        server_timeout: bool,
    ) -> Result<ServerResult> {
        cancellation.check()?;
        if deadline.is_some_and(|end| Instant::now() >= end) {
            return Err(Box::new(Timeout {
                execute: !server_timeout,
            }));
        }
        let notify_cancel = matches!(
            (
                self.config.servers[server].transport,
                self.config.servers[server].url.as_deref()
            ),
            (Some(McpTransport::Stdio), _) | (None, None)
        );
        let span = tracing::Span::current();
        let result = RUNTIME.block_on(
            request(
                client.peer(),
                wire_request,
                cancellation,
                deadline,
                server_timeout,
                notify_cancel,
            )
            .instrument(span),
        );
        match result {
            Ok(result) => Ok(result),
            Err(RequestError::Service(error)) => {
                let transport_closed = matches!(
                    &error,
                    ServiceError::TransportClosed | ServiceError::TransportSend(_)
                );
                let err_str = error.to_string();
                tracing::warn!(
                    server = %server,
                    tool = tool.unwrap_or(""),
                    transport_closed,
                    error = %crate::logging::redact_secrets(&err_str),
                    "MCP request failed"
                );
                if transport_closed {
                    self.drop_server(server, client);
                }
                Err(Box::new(error))
            }
            Err(RequestError::Timeout(timeout)) => {
                tracing::warn!(
                    server = %server,
                    tool = tool.unwrap_or(""),
                    execute_timeout = timeout.execute,
                    error = %timeout,
                    "MCP request timed out"
                );
                self.drop_server(server, client);
                Err(Box::new(timeout))
            }
            Err(RequestError::Cancelled { notified }) => {
                tracing::debug!(
                    server = %server,
                    tool = tool.unwrap_or(""),
                    notified,
                    "MCP request cancelled"
                );
                if !notified {
                    self.drop_server(server, client);
                }
                Err("turn cancelled".into())
            }
        }
    }

    /// Forget a broken connection unless another caller already replaced it.
    fn drop_server(&self, name: &str, client: &Arc<RunningService<RoleClient, ()>>) {
        let mut servers = self.servers.lock().unwrap();
        if servers
            .get(name)
            .is_some_and(|entry| Arc::ptr_eq(&entry.client, client))
        {
            servers.remove(name);
        }
    }

    fn live_server(&self, name: &str) -> Option<Arc<ConnectedServer>> {
        let mut servers = self.servers.lock().unwrap();
        if let Some(entry) = servers
            .get(name)
            .filter(|entry| !entry.client.peer().is_transport_closed())
        {
            return Some(Arc::clone(entry));
        }
        servers.remove(name);
        None
    }

    fn ensure(
        &self,
        name: &str,
        cancellation: &Cancellation,
        deadline: Option<Instant>,
    ) -> Result<Arc<ConnectedServer>> {
        if let Some(entry) = self.live_server(name) {
            cancellation.check()?;
            return Ok(entry);
        }
        let server = self
            .config
            .servers
            .get(name)
            .cloned()
            .ok_or_else(|| format!("unknown MCP server {name:?}"))?;
        if !server.enabled.unwrap_or(true) {
            return Err(format!("MCP server {name:?} is disabled").into());
        }
        cancellation.check()?;
        let (deadline, server_timeout) = request_deadline(&server, deadline)?;
        let init_lock = {
            let mut locks = self.init_locks.lock().unwrap();
            locks
                .entry(name.to_owned())
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
                .clone()
        };
        let workspace = self.workspace.clone();
        let execution = self.execution.clone();
        let env_references = self.env_references.clone();
        let span = tracing::Span::current();
        let result = RUNTIME.block_on(
            cancellable(cancellation, deadline, server_timeout, async move {
                let _guard = init_lock.lock().await;
                if let Some(entry) = self.live_server(name) {
                    return Ok::<_, Box<dyn std::error::Error>>(entry);
                }
                let client = match (server.transport, server.url.as_deref()) {
                    (Some(McpTransport::Stdio), _) | (None, None) => {
                        let command = command(&server, &workspace, &execution, &env_references)?;
                        let transport = TokioChildProcess::new(command)?;
                        ().serve(transport).await?
                    }
                    (Some(McpTransport::StreamableHttp), _) | (None, Some(_)) => {
                        let url = server
                            .url
                            .as_deref()
                            .ok_or("MCP Streamable HTTP server requires url")?;
                        let config = StreamableHttpClientTransportConfig::with_uri(url.to_owned());
                        let transport = StreamableHttpClientTransport::with_client(
                            http_client(&server)?,
                            config,
                        );
                        ().serve(transport).await?
                    }
                };
                tracing::debug!(server = %name, "connected MCP server");
                let entry = Arc::new(ConnectedServer {
                    client: Arc::new(client),
                    tools: Mutex::new(None),
                });
                let mut servers = self.servers.lock().unwrap();
                servers.insert(name.to_owned(), Arc::clone(&entry));
                Ok(entry)
            })
            .instrument(span),
        );
        match result {
            Ok(entry) => Ok(entry),
            Err(error) => {
                let err_str = error.to_string();
                let timed_out = error.downcast_ref::<Timeout>().is_some();
                tracing::warn!(
                    server = %name,
                    timed_out,
                    error = %crate::logging::redact_secrets(&err_str),
                    "MCP server connection failed"
                );
                Err(error)
            }
        }
    }
}

fn command(
    server: &McpServer,
    workspace: &Path,
    execution: &Execution,
    env_references: &[String],
) -> Result<tokio::process::Command> {
    let command_path = server
        .command
        .as_deref()
        .ok_or("stdio MCP server requires command")?;
    let mut command = Command::new(command_path);
    command
        .args(&server.args)
        .current_dir(server.cwd.as_deref().unwrap_or(workspace));
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    execution.filter_env(&mut command, env_references);
    let env = server
        .env
        .iter()
        .map(|(name, value)| crate::config::resolve_config_value(value).map(|value| (name, value)))
        .collect::<Result<BTreeMap<_, _>>>()?;
    command.envs(env);
    Ok(command.into())
}

fn http_client(server: &McpServer) -> Result<reqwest::Client> {
    let mut headers = HeaderMap::new();
    for (name, value) in &server.headers {
        headers.insert(
            HeaderName::from_bytes(name.as_bytes())?,
            HeaderValue::from_str(&crate::config::resolve_config_value(value)?)?,
        );
    }
    Ok(reqwest::Client::builder()
        .default_headers(headers)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(CONNECT_TIMEOUT)
        .tcp_keepalive(Some(TCP_KEEPALIVE))
        .pool_idle_timeout(POOL_IDLE_TIMEOUT)
        .build()?)
}

async fn cancellable<T, E, F>(
    cancellation: &Cancellation,
    deadline: Option<Instant>,
    server_timeout: bool,
    future: F,
) -> std::result::Result<T, Box<dyn std::error::Error>>
where
    F: Future<Output = std::result::Result<T, E>>,
    E: std::fmt::Display,
{
    cancellation.check()?;
    let mut future = Box::pin(future);
    tokio::select! {
        result = &mut future => {
            result.map_err(|error| error.to_string().into())
        }
        () = cancellation.cancelled() => {
            drop(future);
            tokio::task::yield_now().await;
            Err("turn cancelled".into())
        }
        () = wait_until(deadline) => {
            drop(future);
            tokio::task::yield_now().await;
            Err(Box::new(Timeout { execute: !server_timeout }))
        }
    }
}

enum RequestError {
    Service(ServiceError),
    Cancelled { notified: bool },
    Timeout(Timeout),
}

async fn receive_reply<T>(
    future: impl Future<Output = T>,
    cancellation: &Cancellation,
    deadline: Option<Instant>,
    server_timeout: bool,
) -> std::result::Result<T, RequestError> {
    tokio::select! {
        biased;
        result = future => Ok(result),
        () = cancellation.cancelled() => Err(RequestError::Cancelled { notified: false }),
        () = wait_until(deadline) => Err(RequestError::Timeout(Timeout {
            execute: !server_timeout,
        })),
    }
}

async fn request(
    client: &Peer<RoleClient>,
    request: ClientRequest,
    cancellation: &Cancellation,
    deadline: Option<Instant>,
    server_timeout: bool,
    notify_cancel: bool,
) -> std::result::Result<ServerResult, RequestError> {
    // Cancellation wins before dispatch. Once sent, preserve a ready reply.
    let send = client.send_cancellable_request(request, PeerRequestOptions::no_options());
    let mut handle = tokio::select! {
        biased;
        () = cancellation.cancelled() => return Err(RequestError::Cancelled { notified: false }),
        () = wait_until(deadline) => return Err(RequestError::Timeout(Timeout { execute: !server_timeout })),
        result = send => result.map_err(RequestError::Service)?,
    };
    let received = receive_reply(&mut handle.rx, cancellation, deadline, server_timeout)
        .await
        .and_then(|result| {
            result.map_err(|_| RequestError::Service(ServiceError::TransportClosed))
        });
    match received {
        Ok(result) => result.map_err(RequestError::Service),
        Err(RequestError::Cancelled { .. }) => {
            if notify_cancel {
                let notified = tokio::time::timeout(
                    CANCEL_TIMEOUT,
                    handle.cancel(Some("turn cancelled".into())),
                )
                .await
                .is_ok_and(|result| result.is_ok());
                Err(RequestError::Cancelled { notified })
            } else {
                Err(RequestError::Cancelled { notified: false })
            }
        }
        Err(RequestError::Timeout(timeout)) => {
            if notify_cancel {
                let _ =
                    tokio::time::timeout(CANCEL_TIMEOUT, handle.cancel(Some(timeout.to_string())))
                        .await;
            }
            Err(RequestError::Timeout(timeout))
        }
        Err(error) => Err(error),
    }
}

async fn wait_until(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline.into()).await,
        None => std::future::pending().await,
    }
}

fn request_deadline(
    server: &McpServer,
    deadline: Option<Instant>,
) -> Result<(Option<Instant>, bool)> {
    let server_deadline = server
        .timeout
        .map(|value| {
            Instant::now()
                .checked_add(Duration::from_secs(value.get()))
                .ok_or("MCP timeout is too large")
        })
        .transpose()?;
    Ok(match (deadline, server_deadline) {
        (Some(deadline), Some(server_deadline)) if deadline <= server_deadline => {
            (Some(deadline), false)
        }
        (_, Some(server_deadline)) => (Some(server_deadline), true),
        (deadline, None) => (deadline, false),
    })
}

#[cfg(test)]
#[tokio::test]
async fn blocked_receive_reply_observes_cancel_and_deadline() {
    let cancellation = Cancellation::new();
    let blocked = receive_reply(
        tokio::time::sleep(Duration::from_secs(2)),
        &cancellation,
        None,
        false,
    );
    let cancel = async {
        tokio::task::yield_now().await;
        cancellation.cancel();
    };
    let (result, ()) = tokio::join!(blocked, cancel);
    assert!(matches!(
        result,
        Err(RequestError::Cancelled { notified: false })
    ));

    assert!(matches!(
        receive_reply(std::future::ready(42), &cancellation, None, false).await,
        Ok(42)
    ));
    let result = receive_reply(
        tokio::time::sleep(Duration::from_secs(2)),
        &Cancellation::new(),
        Some(Instant::now()),
        true,
    )
    .await;
    assert!(matches!(
        result,
        Err(RequestError::Timeout(Timeout { execute: false }))
    ));
}
