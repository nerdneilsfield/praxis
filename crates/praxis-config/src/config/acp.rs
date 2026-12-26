//! Launch specification for an external ACP agent profile.

use crate::Result;
use agent_client_protocol::{AcpAgent, AcpAgentConfig};
use std::{collections::BTreeMap, path::PathBuf};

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
    pub timeouts: super::Timeouts,
    pub profile: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub workspace: PathBuf,
    pub mcp_servers: Vec<AcpMcpServerSpec>,
    pub http_mcp_servers: Vec<agent_client_protocol::v1::schema::McpServerHttp>,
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

    pub fn build_agent(&self) -> Result<AcpAgent> {
        self.validate()?;
        let config = AcpAgentConfig::new(self.command.as_str())
            .args(self.args.iter().cloned())
            .envs(self.env.iter().map(|(k, v)| (k.clone(), v.clone())));
        Ok(AcpAgent::new(config))
    }
}
