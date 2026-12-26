use super::{McpServer, McpTransport};
use agent_client_protocol::v1::schema::{HttpHeader, McpServer as AcpServer, McpServerHttp};
use std::collections::BTreeMap;

pub(super) fn endpoints(servers: &BTreeMap<String, McpServer>) -> Vec<McpServerHttp> {
    servers
        .iter()
        .filter_map(|(name, server)| {
            let url = server.url.as_ref()?;
            // The stdio bridge already uses the name praxis.
            if name == "praxis"
                || server.enabled == Some(false)
                || server.transport == Some(McpTransport::Stdio)
                || server.command.is_some()
                || !matches!(
                    url.split_once(':')?.0.to_ascii_lowercase().as_str(),
                    "http" | "https"
                )
            {
                return None;
            }
            let headers = server
                .headers
                .iter()
                .map(|(k, v)| HttpHeader::new(k, v))
                .collect();
            Some(McpServerHttp::new(name, url).headers(headers))
        })
        .collect()
}

// Resolve headers only once the agent has negotiated HTTP support.
pub(crate) fn http_servers(servers: Vec<McpServerHttp>) -> crate::Result<Vec<AcpServer>> {
    servers
        .into_iter()
        .map(|mut server| {
            for header in &mut server.headers {
                header.value = super::resolve_config_value(&header.value)?;
            }
            Ok(AcpServer::Http(server))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{AcpProfileConfig, Agents, load_mcp};
    use serde_json::json;
    use std::{collections::BTreeSet, fs};

    #[test]
    fn launch_forwards_enabled_http_urls_and_headers() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let config = json!({"mcpServers": {
            "public": {"url": "https://example.invalid/mcp"},
            "local": {"type": "streamable-http", "url": "http://localhost:1234/mcp"},
            "praxis": {"url": "https://example.invalid/mcp"},
            "off": {"enabled": false, "url": "https://example.invalid/mcp"},
            "stdio": {"command": "fake", "url": "https://example.invalid/mcp"},
            "private": {"url": "https://example.invalid/mcp", "headers": {"X-Key": "${PRAXIS_TEST_MISSING:-secret}"}},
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
        assert!(launch.http_mcp_servers.is_empty());
        agents.profiles.get_mut("test").unwrap().http_mcp =
            ["auth", "env", "fragment", "local", "private", "query"]
                .map(String::from)
                .to_vec();
        let launch = agents.resolve_acp_launch("test", root.into()).unwrap();
        let wire = http_servers(launch.http_mcp_servers).unwrap();
        assert_eq!(
            serde_json::to_value(wire).unwrap(),
            json!([
                {"type":"http", "name":"auth", "url":"https://user:secret@example.invalid/mcp", "headers":[]},
                {"type":"http", "name":"env", "url":"https://example.invalid/secret", "headers":[]},
                {"type":"http", "name":"fragment", "url":"https://example.invalid/mcp#secret", "headers":[]},
                {"type":"http", "name":"local", "url":"http://localhost:1234/mcp", "headers":[]},
                {"type":"http", "name":"private", "url":"https://example.invalid/mcp", "headers":[{"name":"X-Key","value":"secret"}]},
                {"type":"http", "name":"query", "url":"https://example.invalid/mcp?key=secret", "headers":[]}
            ])
        );
        agents.profiles.get_mut("test").unwrap().inject_mcp = Some(false);
        let launch = agents.resolve_acp_launch("test", root.into()).unwrap();
        assert!(launch.http_mcp_servers.is_empty());
    }
}
