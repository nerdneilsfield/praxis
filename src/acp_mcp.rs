use super::{McpServer, McpTransport};
use agent_client_protocol::v1::schema::{McpServer as AcpServer, McpServerHttp};
use std::collections::BTreeMap;
use url::Url;

/// Select literal endpoints before load_mcp expands host environment variables.
/// Keep authenticated servers on the host and reserve the local bridge name.
pub(super) fn endpoints(servers: &BTreeMap<String, McpServer>) -> BTreeMap<String, String> {
    servers
        .iter()
        .filter_map(|(name, server)| {
            let raw = server.url.as_deref()?;
            if name == "praxis"
                || server.enabled == Some(false)
                || server.transport == Some(McpTransport::Stdio)
                || server.command.is_some()
                || !server.headers.is_empty()
                || raw.contains('$')
            {
                return None;
            }
            let url = Url::parse(raw).ok()?;
            if !matches!(url.scheme(), "http" | "https")
                || !url.username().is_empty()
                || url.password().is_some()
                || url.query().is_some()
                || url.fragment().is_some()
            {
                return None;
            }
            Some((name.clone(), url.into()))
        })
        .collect()
}

pub(crate) fn http_servers(servers: &BTreeMap<String, String>) -> impl Iterator<Item = AcpServer> {
    servers
        .iter()
        .map(|(name, url)| AcpServer::Http(McpServerHttp::new(name, url)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{AcpProfileConfig, Agents, load_mcp};
    use serde_json::json;
    use std::{collections::BTreeSet, fs};

    #[test]
    fn launch_only_forwards_enabled_literal_http_endpoints() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let config = json!({"mcpServers": {
            "public": {"url": "https://example.invalid/mcp"},
            "local": {"type": "streamable-http", "url": "http://localhost:1234/mcp"},
            "praxis": {"url": "https://example.invalid/mcp"},
            "off": {"enabled": false, "url": "https://example.invalid/mcp"},
            "stdio": {"command": "fake", "url": "https://example.invalid/mcp"},
            "private": {"url": "https://example.invalid/mcp", "headers": {"X-Key": "secret"}},
            "auth": {"url": "https://user:secret@example.invalid/mcp"},
            "query": {"url": "https://example.invalid/mcp?key=secret"},
            "fragment": {"url": "https://example.invalid/mcp#secret"},
            "env": {"url": "https://example.invalid/${PRAXIS_TEST_MISSING:-secret}"},
            "file": {"url": "file:///tmp/mcp"}
        }});
        fs::write(root.join("mcp.json"), config.to_string()).unwrap();
        let (_, http_mcp_servers) = load_mcp(
            &root.join("config.toml"),
            root,
            root,
            false,
            &mut BTreeSet::new(),
        )
        .unwrap();
        let mut agents = Agents {
            http_mcp_servers,
            ..Agents::default()
        };
        let profile = AcpProfileConfig {
            command: "fixture".into(),
            ..Default::default()
        };
        agents.profiles.insert("test".into(), profile);
        let launch = agents.resolve_acp_launch("test", root.into()).unwrap();
        let wire = http_servers(&launch.http_mcp_servers).collect::<Vec<_>>();
        assert_eq!(
            serde_json::to_value(wire).unwrap(),
            json!([
                {"type":"http", "name":"local", "url":"http://localhost:1234/mcp", "headers":[]},
                {"type":"http", "name":"public", "url":"https://example.invalid/mcp", "headers":[]}
            ])
        );
        agents.profiles.get_mut("test").unwrap().inject_mcp = Some(false);
        let launch = agents.resolve_acp_launch("test", root.into()).unwrap();
        assert!(launch.http_mcp_servers.is_empty());
    }
}
