use crate::{
    Result,
    cancel::Cancellation,
    config::{Execution, Mcp as McpConfig, McpServer, McpTransport},
};
use rmcp::{
    RoleClient, ServiceExt,
    model::{
        CallToolRequest, CallToolRequestParam, ClientRequest, ListToolsRequest,
        PaginatedRequestParam, ServerResult,
    },
    service::{Peer, PeerRequestOptions, RunningService, ServiceError},
    transport::{
        SseClientTransport, StreamableHttpClientTransport, TokioChildProcess,
        sse_client::SseClientConfig, streamable_http_client::StreamableHttpClientTransportConfig,
    },
};
use rmcp_reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde_json::{Map, Value};
use std::{
    collections::BTreeMap,
    path::Path,
    process::Command,
    sync::LazyLock,
    time::{Duration, Instant},
};
use tokio::runtime::Runtime;

const CANCEL_POLL: Duration = Duration::from_millis(25);
const CANCEL_TIMEOUT: Duration = Duration::from_millis(100);
static RUNTIME: LazyLock<Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .thread_name("praxis-mcp")
        .enable_all()
        .build()
        .expect("failed to build shared MCP runtime")
});

pub(crate) fn report(config: &McpConfig) -> String {
    if config.servers.is_empty() {
        return "no MCP servers configured".into();
    }
    config
        .servers
        .iter()
        .map(|(name, server)| {
            let transport = match server.transport {
                Some(McpTransport::Stdio) => "stdio",
                Some(McpTransport::StreamableHttp) => "streamable-http",
                Some(McpTransport::Sse) => "sse",
                None if server.url.is_some() => "streamable-http",
                None => "stdio",
            };
            let status = if server.enabled.unwrap_or(true) {
                "enabled"
            } else {
                "disabled"
            };
            format!("{name} [{transport}, {status}]")
        })
        .collect::<Vec<_>>()
        .join("\n")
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

pub(crate) struct Mcp {
    config: McpConfig,
    workspace: std::path::PathBuf,
    execution: Execution,
    env_references: Vec<String>,
    servers: BTreeMap<String, RunningService<RoleClient, ()>>,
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
            servers: BTreeMap::new(),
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
            self.servers.clear();
        }
    }

    pub(crate) fn tools(
        &mut self,
        server: &str,
        cancellation: &Cancellation,
        deadline: Option<Instant>,
    ) -> Result<Value> {
        self.ensure(server, cancellation, deadline)?;
        let (deadline, server_timeout) = request_deadline(&self.config.servers[server], deadline)?;
        let mut cursor = None;
        let mut tools = Vec::new();
        loop {
            let wire_request = ClientRequest::ListToolsRequest(ListToolsRequest {
                method: Default::default(),
                params: Some(PaginatedRequestParam {
                    cursor: cursor.clone(),
                }),
                extensions: Default::default(),
            });
            let result =
                self.request(server, wire_request, cancellation, deadline, server_timeout)?;
            let ServerResult::ListToolsResult(result) = result else {
                return Err("MCP server returned an unexpected tools/list result".into());
            };
            tools.extend(result.tools);
            cursor = result.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
        Ok(serde_json::to_value(tools)?)
    }

    pub(crate) fn call(
        &mut self,
        server: &str,
        tool: &str,
        arguments: &Value,
        cancellation: &Cancellation,
        deadline: Option<Instant>,
    ) -> Result<Value> {
        self.ensure(server, cancellation, deadline)?;
        let (deadline, server_timeout) = request_deadline(&self.config.servers[server], deadline)?;
        let arguments: Map<String, Value> = match arguments {
            Value::Null => Map::new(),
            Value::Object(arguments) => arguments.clone(),
            _ => return Err(format!("MCP tool {tool:?} arguments must be an object").into()),
        };
        let wire_request = ClientRequest::CallToolRequest(CallToolRequest {
            method: Default::default(),
            params: CallToolRequestParam {
                name: tool.to_owned().into(),
                arguments: Some(arguments),
            },
            extensions: Default::default(),
        });
        let result = self.request(server, wire_request, cancellation, deadline, server_timeout)?;
        let ServerResult::CallToolResult(result) = result else {
            return Err("MCP server returned an unexpected tools/call result".into());
        };
        Ok(serde_json::to_value(result)?)
    }

    fn request(
        &mut self,
        server: &str,
        wire_request: ClientRequest,
        cancellation: &Cancellation,
        deadline: Option<Instant>,
        server_timeout: bool,
    ) -> Result<ServerResult> {
        let notify_cancel = matches!(
            (
                self.config.servers[server].transport,
                self.config.servers[server].url.as_deref()
            ),
            (Some(McpTransport::Stdio), _) | (None, None)
        );
        let result = RUNTIME.block_on(request(
            self.servers[server].peer(),
            wire_request,
            cancellation,
            deadline,
            server_timeout,
            notify_cancel,
        ));
        match result {
            Ok(result) => Ok(result),
            Err(RequestError::Service(error)) => {
                if matches!(
                    &error,
                    ServiceError::TransportClosed | ServiceError::TransportSend(_)
                ) {
                    self.servers.remove(server);
                }
                Err(Box::new(error))
            }
            Err(RequestError::Timeout(timeout)) => {
                self.servers.remove(server);
                Err(Box::new(timeout))
            }
            Err(RequestError::Cancelled { notified }) => {
                if !notified {
                    self.servers.remove(server);
                }
                Err("turn cancelled".into())
            }
        }
    }

    fn ensure(
        &mut self,
        name: &str,
        cancellation: &Cancellation,
        deadline: Option<Instant>,
    ) -> Result<()> {
        if self
            .servers
            .get(name)
            .is_some_and(|client| !client.peer().is_transport_closed())
        {
            return cancellation.check();
        }
        self.servers.remove(name);
        let server = self
            .config
            .servers
            .get(name)
            .cloned()
            .ok_or_else(|| format!("unknown MCP server {name:?}"))?;
        if !server.enabled.unwrap_or(true) {
            return Err(format!("MCP server {name:?} is disabled").into());
        }
        let (deadline, server_timeout) = request_deadline(&server, deadline)?;
        let workspace = self.workspace.clone();
        let execution = self.execution.clone();
        let env_references = self.env_references.clone();
        let client = RUNTIME.block_on(cancellable(
            cancellation,
            deadline,
            server_timeout,
            async move {
                match (server.transport, server.url.as_deref()) {
                    (Some(McpTransport::Stdio), _) | (None, None) => {
                        let command = command(&server, &workspace, &execution, &env_references)?;
                        let transport = TokioChildProcess::new(command)?;
                        Ok::<_, Box<dyn std::error::Error>>(().serve(transport).await?)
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
                        Ok::<_, Box<dyn std::error::Error>>(().serve(transport).await?)
                    }
                    (Some(McpTransport::Sse), url) => {
                        let url = url.ok_or("MCP SSE server requires url")?;
                        let config = SseClientConfig {
                            sse_endpoint: url.to_owned().into(),
                            ..Default::default()
                        };
                        let transport =
                            SseClientTransport::start_with_client(http_client(&server)?, config)
                                .await?;
                        Ok::<_, Box<dyn std::error::Error>>(().serve(transport).await?)
                    }
                }
            },
        ))?;
        self.servers.insert(name.to_owned(), client);
        Ok(())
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
    execution.filter_env(&mut command, env_references);
    let env = server
        .env
        .iter()
        .map(|(name, value)| crate::config::resolve_config_value(value).map(|value| (name, value)))
        .collect::<Result<BTreeMap<_, _>>>()?;
    command.envs(env);
    Ok(command.into())
}

fn http_client(server: &McpServer) -> Result<rmcp_reqwest::Client> {
    let mut headers = HeaderMap::new();
    for (name, value) in &server.headers {
        headers.insert(
            HeaderName::from_bytes(name.as_bytes())?,
            HeaderValue::from_str(&crate::config::resolve_config_value(value)?)?,
        );
    }
    Ok(rmcp_reqwest::Client::builder()
        .default_headers(headers)
        .redirect(rmcp_reqwest::redirect::Policy::none())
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
    let mut future = Box::pin(future);
    loop {
        tokio::select! {
            result = &mut future => {
                return result.map_err(|error| error.to_string().into());
            }
            _ = tokio::time::sleep(CANCEL_POLL) => {
                if let Err(error) = cancellation.check() {
                    drop(future);
                    tokio::task::yield_now().await;
                    return Err(error);
                }
            },
            _ = wait_until(deadline) => {
                drop(future);
                tokio::task::yield_now().await;
                return Err(Box::new(Timeout { execute: !server_timeout }));
            },
        }
    }
}

enum RequestError {
    Service(ServiceError),
    Cancelled { notified: bool },
    Timeout(Timeout),
}

async fn request(
    client: &Peer<RoleClient>,
    request: ClientRequest,
    cancellation: &Cancellation,
    deadline: Option<Instant>,
    server_timeout: bool,
    notify_cancel: bool,
) -> std::result::Result<ServerResult, RequestError> {
    let mut handle = client
        .send_cancellable_request(request, PeerRequestOptions::no_options())
        .await
        .map_err(RequestError::Service)?;
    let received = {
        let mut response = &mut handle.rx;
        loop {
            tokio::select! {
                result = &mut response => {
                    break result.map_err(|_| RequestError::Service(ServiceError::TransportClosed));
                }
                _ = tokio::time::sleep(CANCEL_POLL) => {
                    if cancellation.is_cancelled() {
                        break Err(RequestError::Cancelled { notified: false });
                    }
                }
                _ = wait_until(deadline) => {
                    break Err(RequestError::Timeout(Timeout {
                        execute: !server_timeout,
                    }));
                }
            }
        }
    };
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
