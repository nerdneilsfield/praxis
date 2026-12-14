use crate::{
    Result,
    cancel::Cancellation,
    config::{Execution, Mcp as McpConfig, McpServer},
};
use rmcp::{
    RoleClient, ServiceExt, model::CallToolRequestParams, service::RunningService,
    transport::TokioChildProcess,
};
use serde_json::{Map, Value};
use std::{
    collections::BTreeMap,
    path::Path,
    time::{Duration, Instant},
};
use tokio::runtime::Runtime;

const CANCEL_POLL: Duration = Duration::from_millis(25);

#[derive(Debug)]
pub(crate) struct Timeout;

impl std::fmt::Display for Timeout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("execute timeout")
    }
}

impl std::error::Error for Timeout {}

pub(crate) struct Mcp {
    config: McpConfig,
    workspace: std::path::PathBuf,
    execution: Execution,
    env_references: Vec<String>,
    runtime: Runtime,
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
            runtime: tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?,
            servers: BTreeMap::new(),
        })
    }

    pub(crate) fn servers(&self) -> Value {
        Value::Array(
            self.config
                .servers
                .keys()
                .cloned()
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
        deadline: Instant,
    ) -> Result<Value> {
        self.ensure(server, cancellation, deadline)?;
        let runtime = &self.runtime;
        let client = &self.servers[server];
        let tools = runtime.block_on(cancellable(
            cancellation,
            deadline,
            client.peer().list_all_tools(),
        ))?;
        Ok(serde_json::to_value(tools)?)
    }

    pub(crate) fn call(
        &mut self,
        server: &str,
        tool: &str,
        arguments: &Value,
        cancellation: &Cancellation,
        deadline: Instant,
    ) -> Result<Value> {
        self.ensure(server, cancellation, deadline)?;
        let arguments: Map<String, Value> = match arguments {
            Value::Null => Map::new(),
            Value::Object(arguments) => arguments.clone(),
            _ => return Err(format!("MCP tool {tool:?} arguments must be an object").into()),
        };
        let request = CallToolRequestParams::new(tool.to_owned()).with_arguments(arguments);
        let runtime = &self.runtime;
        let client = &self.servers[server];
        let result = runtime.block_on(cancellable(
            cancellation,
            deadline,
            client.call_tool(request),
        ))?;
        Ok(serde_json::to_value(result)?)
    }

    fn ensure(&mut self, name: &str, cancellation: &Cancellation, deadline: Instant) -> Result<()> {
        if self
            .servers
            .get(name)
            .is_some_and(|client| !client.is_closed() && !client.peer().is_transport_closed())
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
        let command = self.command(&server);
        let runtime = &self.runtime;
        let client = runtime.block_on(cancellable(cancellation, deadline, async move {
            let transport = TokioChildProcess::new(command)?;
            ().serve(transport)
                .await
                .map_err(|error| std::io::Error::other(error.to_string()))
        }))?;
        self.servers.insert(name.to_owned(), client);
        Ok(())
    }

    fn command(&self, server: &McpServer) -> tokio::process::Command {
        let mut command = tokio::process::Command::new(&server.command);
        command
            .args(&server.args)
            .current_dir(&self.workspace)
            .env_clear();
        for (name, value) in std::env::vars_os() {
            let name = name.to_string_lossy();
            if !self.execution.excludes_env(&name, &self.env_references) {
                command.env(name.as_ref(), value);
            }
        }
        command
    }
}

async fn cancellable<T, E, F>(
    cancellation: &Cancellation,
    deadline: Instant,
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
            _ = tokio::time::sleep_until(deadline.into()) => {
                drop(future);
                tokio::task::yield_now().await;
                return Err(Box::new(Timeout));
            },
        }
    }
}
