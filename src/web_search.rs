//! Unified web search capability model, route cache, and normalized result types.

use crate::config::{ModelApi, WebMode};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    sync::{LazyLock, Mutex},
};

/// Cache key distinguishing provider, endpoint, API protocol, model, and auth kind.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct RouteKey {
    pub provider: String,
    pub endpoint: String,
    pub api: String,
    pub model: String,
    pub auth_kind: String,
}

impl RouteKey {
    pub fn new(
        provider: Option<&str>,
        endpoint: Option<&str>,
        api: ModelApi,
        model: &str,
        auth_kind: &str,
    ) -> Self {
        Self {
            provider: provider.unwrap_or_default().to_ascii_lowercase(),
            endpoint: endpoint
                .unwrap_or_default()
                .trim_end_matches('/')
                .to_ascii_lowercase(),
            api: api.as_str().to_owned(),
            model: model.to_owned(),
            auth_kind: auth_kind.to_ascii_lowercase(),
        }
    }
}

/// Discovered search capability for a single route.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SearchCapability {
    #[default]
    Unknown,
    Hosted {
        tool_name: String,
    },
    Mcp {
        server: String,
        tool: String,
    },
    PraxisBackend {
        backend: String,
    },
    Unsupported {
        reason: String,
    },
}

/// Thread-safe cache of discovered per-route search capabilities.
#[derive(Default)]
pub struct CapabilityCache {
    entries: Mutex<BTreeMap<RouteKey, SearchCapability>>,
}

impl CapabilityCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, key: &RouteKey) -> SearchCapability {
        self.entries
            .lock()
            .unwrap()
            .get(key)
            .cloned()
            .unwrap_or(SearchCapability::Unknown)
    }

    pub fn set(&self, key: RouteKey, capability: SearchCapability) {
        match &capability {
            SearchCapability::Unsupported { reason } => {
                tracing::warn!(
                    provider = %key.provider,
                    api = %key.api,
                    endpoint = %crate::logging::redact_secrets(&key.endpoint),
                    reason = %crate::logging::redact_secrets(reason),
                    "web_search route marked unsupported"
                );
            }
            SearchCapability::Unknown => {}
            _ => {
                tracing::debug!(
                    provider = %key.provider,
                    api = %key.api,
                    endpoint = %crate::logging::redact_secrets(&key.endpoint),
                    capability = ?capability,
                    "web_search capability cached"
                );
            }
        }
        self.entries.lock().unwrap().insert(key, capability);
    }

    pub fn clear(&self) {
        self.entries.lock().unwrap().clear();
    }
}

static GLOBAL_CACHE: LazyLock<CapabilityCache> = LazyLock::new(CapabilityCache::new);

pub fn global_cache() -> &'static CapabilityCache {
    &GLOBAL_CACHE
}

/// Whether the route's API protocol supports native Responses hosted `web_search` probing.
/// Never keys solely off model names.
pub fn route_supports_hosted_probe(
    api: ModelApi,
    provider: Option<&str>,
    base_url: Option<&str>,
) -> bool {
    match api {
        ModelApi::OpenaiResponses | ModelApi::OpenaiCodexResponses => {
            let _ = (provider, base_url);
            true
        }
        ModelApi::OpenaiCompletions
        | ModelApi::AnthropicMessages
        | ModelApi::GoogleGenerativeAi
        | ModelApi::GoogleInteractions => false,
    }
}

/// Hosted tool name declared for a Responses-compatible route.
pub fn hosted_tool_name(_provider: Option<&str>, _base_url: Option<&str>) -> &'static str {
    "web_search"
}

fn matches_mcp_tool(name: &str, exact: &[&str]) -> bool {
    let lower = name.to_ascii_lowercase();
    exact.iter().any(|candidate| {
        lower == *candidate
            || lower
                .strip_suffix(candidate)
                .is_some_and(|prefix| prefix.ends_with("__"))
    })
}

pub fn is_mcp_search_tool(name: &str) -> bool {
    matches_mcp_tool(
        name,
        &["web_search", "search_web", "crw_search", "firecrawl_search"],
    )
}

pub fn is_mcp_scrape_tool(name: &str) -> bool {
    matches_mcp_tool(
        name,
        &["crw_scrape", "firecrawl_scrape", "web_scrape", "scrape_url"],
    )
}

pub fn is_mcp_map_tool(name: &str) -> bool {
    matches_mcp_tool(name, &["crw_map", "firecrawl_map", "web_map", "map_url"])
}

pub fn is_mcp_crawl_tool(name: &str) -> bool {
    matches_mcp_tool(
        name,
        &["crw_crawl", "firecrawl_crawl", "web_crawl", "crawl_url"],
    )
}

pub fn is_mcp_crawl_status_tool(name: &str) -> bool {
    matches_mcp_tool(
        name,
        &[
            "crw_check_crawl_status",
            "crw_crawl_status",
            "firecrawl_check_crawl_status",
            "crw_get_crawl_status",
            "crawl_status",
        ],
    )
}

fn is_mcp_gateway_tool(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == "call_tool" || lower.ends_with("__call_tool")
}

/// Resolved MCP web tool invocation, either direct or nested behind a `call_tool` gateway.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum McpToolInvocation {
    Direct {
        tool: String,
    },
    Gateway {
        gateway_tool: String,
        nested_tool: String,
        name_param: String,
        args_param: String,
    },
}

impl McpToolInvocation {
    pub fn target_tool(&self) -> &str {
        match self {
            Self::Direct { tool } => tool.as_str(),
            Self::Gateway { nested_tool, .. } => nested_tool.as_str(),
        }
    }

    pub fn backend_label(&self, server: &str) -> String {
        match self {
            Self::Direct { tool } => format!("mcp:{server}:{tool}"),
            Self::Gateway {
                gateway_tool,
                nested_tool,
                ..
            } => format!("mcp:{server}:{gateway_tool}/{nested_tool}"),
        }
    }

    pub fn tool_label(&self) -> String {
        match self {
            Self::Direct { tool } => tool.clone(),
            Self::Gateway {
                gateway_tool,
                nested_tool,
                ..
            } => format!("{gateway_tool}/{nested_tool}"),
        }
    }

    pub fn wrap_args(&self, inner: Value) -> (&str, Value) {
        match self {
            Self::Direct { tool } => (tool.as_str(), inner),
            Self::Gateway {
                gateway_tool,
                nested_tool,
                name_param,
                args_param,
            } => (
                gateway_tool.as_str(),
                serde_json::json!({
                    name_param: nested_tool,
                    args_param: inner,
                }),
            ),
        }
    }

    pub fn call_args(&self, query: &str, limit: usize) -> (&str, Value) {
        let lower = self.target_tool().to_ascii_lowercase();
        let nested_args = if lower == "crw_search"
            || lower == "firecrawl_search"
            || lower.ends_with("__crw_search")
            || lower.ends_with("__firecrawl_search")
        {
            serde_json::json!({ "query": query, "limit": limit })
        } else {
            serde_json::json!({ "query": query })
        };
        self.wrap_args(nested_args)
    }
}

/// Discovers a direct tool matching `matcher`, or a nested one exposed through a `call_tool` gateway.
/// When `prefer` is given, tools whose lowercased name contains it are preferred over other matches.
pub fn discover_mcp_tool(
    tools: &Value,
    matcher: fn(&str) -> bool,
    prefer: Option<&str>,
) -> Option<McpToolInvocation> {
    let entries = tools.as_array()?;
    let hint = prefer
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    if let Some(hint) = hint.as_deref()
        && let Some(found) = discover_mcp_tool_pass(entries, matcher, Some(hint))
    {
        return Some(found);
    }
    discover_mcp_tool_pass(entries, matcher, None)
}

fn discover_mcp_tool_pass(
    entries: &[Value],
    matcher: fn(&str) -> bool,
    hint: Option<&str>,
) -> Option<McpToolInvocation> {
    let accept =
        |name: &str| matcher(name) && hint.is_none_or(|h| name.to_ascii_lowercase().contains(h));
    for tool in entries {
        if let Some(name) = tool["name"].as_str()
            && accept(name)
        {
            return Some(McpToolInvocation::Direct {
                tool: name.to_owned(),
            });
        }
    }
    for tool in entries {
        let Some(gateway_name) = tool["name"].as_str() else {
            continue;
        };
        if !is_mcp_gateway_tool(gateway_name) {
            continue;
        }
        let schema = &tool["inputSchema"];
        let props = schema.get("properties").and_then(Value::as_object);
        let name_param =
            pick_schema_param(props, &["name", "tool", "tool_name", "toolName"], "name");
        let args_param = pick_schema_param(
            props,
            &["arguments", "args", "input", "params"],
            "arguments",
        );
        let nested = props
            .and_then(|p| p.get(&name_param))
            .and_then(|s| find_nested_tool_in_schema(s, &accept))
            .or_else(|| find_nested_tool_in_schema(schema, &accept))
            .or_else(|| {
                tool["description"]
                    .as_str()
                    .and_then(|t| find_tool_token(t, &accept))
            });
        if let Some(nested_tool) = nested {
            return Some(McpToolInvocation::Gateway {
                gateway_tool: gateway_name.to_owned(),
                nested_tool,
                name_param,
                args_param,
            });
        }
    }
    None
}

/// Discovers a direct search tool or a nested search tool exposed through a `call_tool` gateway.
pub fn discover_mcp_search_tool(tools: &Value) -> Option<McpToolInvocation> {
    discover_mcp_tool(tools, is_mcp_search_tool, None)
}

/// Inspects `inputSchema.properties` of the resolved MCP tool (direct or gateway `args_param`)
/// and returns the first candidate property key declared, or `default` if the schema does not say.
pub fn pick_mcp_arg_key<'a>(
    tools: &Value,
    invocation: &McpToolInvocation,
    candidates: &[&'a str],
    default: &'a str,
) -> &'a str {
    let props = tools.as_array().and_then(|entries| match invocation {
        McpToolInvocation::Direct { tool } => entries
            .iter()
            .find(|entry| entry["name"].as_str() == Some(tool.as_str()))
            .and_then(|entry| entry.pointer("/inputSchema/properties"))
            .and_then(Value::as_object),
        McpToolInvocation::Gateway {
            gateway_tool,
            args_param,
            ..
        } => entries
            .iter()
            .find(|entry| entry["name"].as_str() == Some(gateway_tool.as_str()))
            .and_then(|entry| entry["inputSchema"]["properties"].get(args_param))
            .and_then(|arg_schema| arg_schema.get("properties"))
            .and_then(Value::as_object),
    });
    if let Some(props) = props {
        for candidate in candidates {
            if props.contains_key(*candidate) {
                return candidate;
            }
        }
    }
    default
}

/// Joins non-empty text blocks from an MCP `CallToolResult.content` array.
pub(crate) fn extract_mcp_text(raw: &Value) -> Option<String> {
    let parts = raw.get("content").and_then(Value::as_array)?;
    let texts: Vec<&str> = parts
        .iter()
        .filter_map(|part| part["text"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    (!texts.is_empty()).then(|| texts.join("\n"))
}

/// Extracts structured JSON from an MCP `CallToolResult` (`structuredContent` or JSON text content).
pub(crate) fn extract_mcp_json(raw: &Value) -> Option<Value> {
    if let Some(structured) = raw.get("structuredContent").filter(|v| !v.is_null()) {
        return Some(structured.clone());
    }
    if let Some(parts) = raw.get("content").and_then(Value::as_array) {
        for part in parts {
            if let Some(text) = part["text"].as_str()
                && let Ok(parsed) = serde_json::from_str::<Value>(text)
            {
                return Some(parsed);
            }
        }
    }
    None
}

/// Returns the error message when an MCP `CallToolResult` sets `isError: true`.
pub(crate) fn mcp_error_message(raw: &Value, fallback: &str) -> Option<String> {
    if raw["isError"] != true {
        return None;
    }
    Some(
        extract_mcp_text(raw)
            .or_else(|| {
                raw["error"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| fallback.to_owned()),
    )
}

fn pick_schema_param(
    props: Option<&serde_json::Map<String, Value>>,
    candidates: &[&str],
    default: &str,
) -> String {
    if let Some(props) = props {
        for candidate in candidates {
            if props.contains_key(*candidate) {
                return (*candidate).to_owned();
            }
        }
    }
    default.to_owned()
}

fn find_nested_tool_in_schema(schema: &Value, accept: &dyn Fn(&str) -> bool) -> Option<String> {
    if let Some(c) = schema.get("const").and_then(Value::as_str)
        && accept(c.trim())
    {
        return Some(c.trim().to_owned());
    }
    if let Some(values) = schema.get("enum").and_then(Value::as_array) {
        for v in values {
            if let Some(s) = v.as_str()
                && accept(s.trim())
            {
                return Some(s.trim().to_owned());
            }
        }
    }
    for key in ["oneOf", "anyOf"] {
        if let Some(branches) = schema.get(key).and_then(Value::as_array) {
            for branch in branches {
                if let Some(found) = find_nested_tool_in_schema(branch, accept) {
                    return Some(found);
                }
            }
        }
    }
    if let Some(props) = schema.get("properties").and_then(Value::as_object) {
        for prop in props.values() {
            if let Some(found) = find_nested_tool_in_schema(prop, accept) {
                return Some(found);
            }
        }
    }
    schema
        .get("description")
        .and_then(Value::as_str)
        .and_then(|text| find_tool_token(text, accept))
}

fn find_tool_token(text: &str, accept: &dyn Fn(&str) -> bool) -> Option<String> {
    text.split(|ch: char| !(ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | '-')))
        .map(|tok| tok.trim_matches('.'))
        .find(|tok| !tok.is_empty() && accept(tok))
        .map(str::to_owned)
}

/// Normalize search results from MCP (`CallToolResult`), Serper, Tavily, Brave, Firecrawl/CRW, or GitHub.
pub fn parse_search_results(
    raw: &Value,
    backend: &str,
    query: &str,
    limit: usize,
) -> (Vec<WebSearchResult>, Vec<WebCitation>) {
    let cap = limit.max(1);
    let root = extract_search_root(raw);
    let candidates = root
        .get("organic")
        .and_then(Value::as_array)
        .or_else(|| root.get("results").and_then(Value::as_array))
        .or_else(|| root.pointer("/web/results").and_then(Value::as_array))
        .or_else(|| root.get("web").and_then(Value::as_array))
        .or_else(|| root.pointer("/data/results").and_then(Value::as_array))
        .or_else(|| root.pointer("/data/organic").and_then(Value::as_array))
        .or_else(|| root.pointer("/data/web/results").and_then(Value::as_array))
        .or_else(|| root.pointer("/data/web").and_then(Value::as_array))
        .or_else(|| root.get("data").and_then(Value::as_array))
        .or_else(|| root.get("items").and_then(Value::as_array))
        .or_else(|| root.as_array());
    let mut results = Vec::new();
    let mut citations = Vec::new();
    for item in candidates.into_iter().flatten() {
        if results.len() >= cap {
            break;
        }
        let Some(url) = item["url"]
            .as_str()
            .or_else(|| item["link"].as_str())
            .or_else(|| item["html_url"].as_str())
            .map(str::trim)
            .filter(|u| u.starts_with("http://") || u.starts_with("https://"))
        else {
            continue;
        };
        let title = item["title"]
            .as_str()
            .or_else(|| item["full_name"].as_str())
            .or_else(|| item["name"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(url)
            .to_owned();
        let snippet = item["snippet"]
            .as_str()
            .or_else(|| item["content"].as_str())
            .or_else(|| item["description"].as_str())
            .unwrap_or_default()
            .trim()
            .to_owned();
        let published_at = item["published_at"]
            .as_str()
            .or_else(|| item["published_date"].as_str())
            .or_else(|| item["date"].as_str())
            .or_else(|| item["age"].as_str())
            .or_else(|| item["updated_at"].as_str())
            .or_else(|| item["pushed_at"].as_str())
            .or_else(|| item["created_at"].as_str())
            .map(str::to_owned);
        let citation = WebCitation {
            url: url.to_owned(),
            title: Some(title.clone()),
            start_index: None,
            end_index: None,
        };
        if !citations.iter().any(|c: &WebCitation| c.url == url) {
            citations.push(citation.clone());
        }
        results.push(WebSearchResult {
            backend: backend.to_owned(),
            query: query.to_owned(),
            title,
            url: url.to_owned(),
            snippet,
            published_at,
            citations: vec![citation],
        });
    }
    if results.is_empty() {
        tracing::debug!(backend = %backend, "web_search response parsed 0 valid http(s) results");
    }
    (results, citations)
}

fn extract_search_root(raw: &Value) -> Value {
    extract_mcp_json(raw).unwrap_or_else(|| raw.clone())
}

/// Select exactly one search backend for the current request/call.
/// `auto` prefers cached Hosted -> MCP/Magpie -> Praxis backend -> Unsupported.
pub fn select_backend(
    mode: WebMode,
    cached: &SearchCapability,
    mcp: Option<(&str, &str)>,
    praxis_backend: Option<&str>,
) -> SearchCapability {
    match mode {
        WebMode::Off => SearchCapability::Unsupported {
            reason: "web.mode = off".into(),
        },
        WebMode::Hosted => match cached {
            SearchCapability::Hosted { .. } => cached.clone(),
            SearchCapability::Unknown => SearchCapability::Unknown,
            SearchCapability::Unsupported { reason } => {
                tracing::warn!(mode = "hosted", reason = %reason, "web_search backend selection failed");
                cached.clone()
            }
            _ => {
                let reason = "hosted web search is unavailable on this route";
                tracing::warn!(
                    mode = "hosted",
                    reason,
                    "web_search backend selection failed"
                );
                SearchCapability::Unsupported {
                    reason: reason.into(),
                }
            }
        },
        WebMode::Mcp => match mcp {
            Some((server, tool)) => {
                tracing::debug!(mode = "mcp", server = %server, tool = %tool, "web_search selected backend");
                SearchCapability::Mcp {
                    server: server.to_owned(),
                    tool: tool.to_owned(),
                }
            }
            None => {
                let reason = "no MCP web search tool configured";
                tracing::warn!(mode = "mcp", reason, "web_search backend selection failed");
                SearchCapability::Unsupported {
                    reason: reason.into(),
                }
            }
        },
        WebMode::Praxis => match praxis_backend {
            Some(backend) if !backend.trim().is_empty() => {
                tracing::debug!(mode = "praxis", backend = %backend, "web_search selected backend");
                SearchCapability::PraxisBackend {
                    backend: backend.to_owned(),
                }
            }
            _ => {
                let reason = "no Praxis web search backend configured";
                tracing::warn!(
                    mode = "praxis",
                    reason,
                    "web_search backend selection failed"
                );
                SearchCapability::Unsupported {
                    reason: reason.into(),
                }
            }
        },
        WebMode::Auto => {
            if matches!(cached, SearchCapability::Hosted { .. }) {
                tracing::debug!(mode = "auto", selected = ?cached, "web_search selected backend");
                return cached.clone();
            }
            if let Some((server, tool)) = mcp {
                if let SearchCapability::Unsupported { reason } = cached {
                    tracing::debug!(
                        mode = "auto",
                        from = "hosted",
                        fallback_reason = %reason,
                        to = "mcp",
                        server = %server,
                        tool = %tool,
                        "web_search falling back from hosted"
                    );
                } else {
                    tracing::debug!(mode = "auto", server = %server, tool = %tool, "web_search selected backend");
                }
                return SearchCapability::Mcp {
                    server: server.to_owned(),
                    tool: tool.to_owned(),
                };
            }
            if let Some(backend) = praxis_backend.filter(|b| !b.trim().is_empty()) {
                if let SearchCapability::Unsupported { reason } = cached {
                    tracing::debug!(
                        mode = "auto",
                        from = "hosted",
                        fallback_reason = %reason,
                        to = "praxis",
                        backend = %backend,
                        "web_search falling back from hosted"
                    );
                } else {
                    tracing::debug!(mode = "auto", backend = %backend, "web_search selected backend");
                }
                return SearchCapability::PraxisBackend {
                    backend: backend.to_owned(),
                };
            }
            let reason = "no hosted, MCP, or Praxis web search backend available";
            tracing::warn!(mode = "auto", reason, "web_search backend selection failed");
            SearchCapability::Unsupported {
                reason: reason.into(),
            }
        }
    }
}

/// Source citation attached to a search result or model answer.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WebCitation {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_index: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_index: Option<usize>,
}

/// Normalized search result shared across Hosted, MCP/Magpie, and Praxis backends.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WebSearchResult {
    pub backend: String,
    pub query: String,
    pub title: String,
    pub url: String,
    pub snippet: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published_at: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub citations: Vec<WebCitation>,
}

/// Persisted structured search event payload shared by TUI, Bridge, and praxis-feishu.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WebSearchEvent {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    pub call_id: String,
    pub backend: String,
    pub query: String,
    #[serde(default)]
    pub provider_executed: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub results: Vec<WebSearchResult>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub citations: Vec<WebCitation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_key_distinguishes_all_dimensions() {
        let base = RouteKey::new(
            Some("openai"),
            Some("https://api.openai.com/v1"),
            ModelApi::OpenaiResponses,
            "gpt-5",
            "api_key",
        );
        let diff_auth = RouteKey::new(
            Some("openai"),
            Some("https://api.openai.com/v1"),
            ModelApi::OpenaiResponses,
            "gpt-5",
            "oauth",
        );
        let diff_api = RouteKey::new(
            Some("openai"),
            Some("https://api.openai.com/v1"),
            ModelApi::OpenaiCompletions,
            "gpt-5",
            "api_key",
        );
        let diff_endpoint = RouteKey::new(
            Some("openai"),
            Some("https://proxy.example/v1/"),
            ModelApi::OpenaiResponses,
            "gpt-5",
            "api_key",
        );
        let diff_provider = RouteKey::new(
            Some("xai"),
            Some("https://api.openai.com/v1"),
            ModelApi::OpenaiResponses,
            "gpt-5",
            "api_key",
        );
        assert_ne!(base, diff_auth);
        assert_ne!(base, diff_api);
        assert_ne!(base, diff_endpoint);
        assert_ne!(base, diff_provider);

        let cache = CapabilityCache::new();
        assert_eq!(cache.get(&base), SearchCapability::Unknown);
        cache.set(
            base.clone(),
            SearchCapability::Hosted {
                tool_name: "web_search".into(),
            },
        );
        assert!(matches!(cache.get(&base), SearchCapability::Hosted { .. }));
        assert_eq!(cache.get(&diff_auth), SearchCapability::Unknown);
    }

    #[test]
    fn select_backend_honors_mode_priority() {
        let hosted = SearchCapability::Hosted {
            tool_name: "web_search".into(),
        };
        assert!(matches!(
            select_backend(
                WebMode::Off,
                &hosted,
                Some(("magpie", "web_search")),
                Some("serper")
            ),
            SearchCapability::Unsupported { .. }
        ));
        assert_eq!(
            select_backend(
                WebMode::Auto,
                &hosted,
                Some(("magpie", "web_search")),
                Some("serper")
            ),
            hosted
        );
        assert_eq!(
            select_backend(
                WebMode::Auto,
                &SearchCapability::Unknown,
                Some(("magpie", "web_search")),
                Some("serper")
            ),
            SearchCapability::Mcp {
                server: "magpie".into(),
                tool: "web_search".into(),
            }
        );
        assert_eq!(
            select_backend(
                WebMode::Auto,
                &SearchCapability::Unknown,
                None,
                Some("serper")
            ),
            SearchCapability::PraxisBackend {
                backend: "serper".into(),
            }
        );
        assert!(matches!(
            select_backend(WebMode::Auto, &SearchCapability::Unknown, None, None),
            SearchCapability::Unsupported { .. }
        ));
        assert_eq!(
            select_backend(
                WebMode::Hosted,
                &SearchCapability::Unknown,
                Some(("magpie", "web_search")),
                None
            ),
            SearchCapability::Unknown
        );
        assert_eq!(
            select_backend(WebMode::Mcp, &hosted, Some(("magpie", "web_search")), None),
            SearchCapability::Mcp {
                server: "magpie".into(),
                tool: "web_search".into(),
            }
        );
        assert_eq!(
            select_backend(
                WebMode::Praxis,
                &hosted,
                Some(("magpie", "web_search")),
                Some("brave")
            ),
            SearchCapability::PraxisBackend {
                backend: "brave".into(),
            }
        );
    }

    #[test]
    fn event_and_result_roundtrip_json() {
        let event = WebSearchEvent {
            session_id: Some("s1".into()),
            turn_id: Some("t1".into()),
            call_id: "ws_1".into(),
            backend: "hosted:web_search".into(),
            query: "rust ratatui".into(),
            provider_executed: true,
            results: vec![WebSearchResult {
                backend: "hosted:web_search".into(),
                query: "rust ratatui".into(),
                title: "Ratatui".into(),
                url: "https://ratatui.rs".into(),
                snippet: "TUI library".into(),
                published_at: None,
                citations: vec![WebCitation {
                    url: "https://ratatui.rs".into(),
                    title: Some("Ratatui".into()),
                    start_index: Some(0),
                    end_index: Some(7),
                }],
            }],
            citations: vec![WebCitation {
                url: "https://ratatui.rs".into(),
                title: Some("Ratatui".into()),
                start_index: None,
                end_index: None,
            }],
            error: None,
        };
        let encoded = serde_json::to_value(&event).unwrap();
        let decoded: WebSearchEvent = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded, event);
    }

    #[test]
    fn parse_search_results_normalizes_mcp_serper_tavily_and_brave() {
        let mcp = serde_json::json!({
            "content": [{"type": "text", "text": r#"{"results":[{"title":"Doc","url":"https://example.org/doc","snippet":"Hello","published_date":"2026-01-01"},{"title":"Bad","url":"file:///etc/passwd"}]}"#}]
        });
        let (rows, cites) = parse_search_results(&mcp, "mcp:magpie:web_search", "q", 5);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].title, "Doc");
        assert_eq!(rows[0].url, "https://example.org/doc");
        assert_eq!(rows[0].published_at.as_deref(), Some("2026-01-01"));
        assert_eq!(cites.len(), 1);

        let serper =
            serde_json::json!({"organic": [{"title":"S","link":"https://s.test","snippet":"s"}]});
        assert_eq!(
            parse_search_results(&serper, "praxis:serper", "q", 5).0[0].url,
            "https://s.test"
        );

        let brave = serde_json::json!({"web":{"results":[{"title":"B","url":"https://b.test","description":"d"}]}});
        assert_eq!(
            parse_search_results(&brave, "praxis:brave", "q", 5).0[0].snippet,
            "d"
        );
        assert!(is_mcp_search_tool("minimax-plugin__web_search"));
        assert!(is_mcp_search_tool("search_web"));
        assert!(is_mcp_search_tool("crw_search"));
        assert!(is_mcp_search_tool("firecrawl__firecrawl_search"));
        assert!(!is_mcp_search_tool("file_read"));
        assert!(!is_mcp_search_tool("call_tool"));

        let firecrawl = serde_json::json!({
            "data": {"web": [{"title": "FC", "url": "https://fc.test", "description": "fc snippet"}]}
        });
        let fc_rows = parse_search_results(&firecrawl, "mcp:crw:crw_search", "q", 5).0;
        assert_eq!(fc_rows.len(), 1);
        assert_eq!(fc_rows[0].url, "https://fc.test");
        assert_eq!(fc_rows[0].snippet, "fc snippet");

        let web_array = serde_json::json!({
            "web": [{"title": "FW", "url": "https://fw.test", "description": "fw"}]
        });
        assert_eq!(
            parse_search_results(&web_array, "mcp:crw:crw_search", "q", 5).0[0].title,
            "FW"
        );

        let github = serde_json::json!({
            "items": [{
                "full_name": "owner/repo",
                "html_url": "https://github.com/owner/repo",
                "description": "A Rust tool",
                "updated_at": "2026-12-20T00:00:00Z"
            }]
        });
        let gh_rows = parse_search_results(&github, "praxis:github", "q", 5).0;
        assert_eq!(gh_rows.len(), 1);
        assert_eq!(gh_rows[0].title, "owner/repo");
        assert_eq!(gh_rows[0].url, "https://github.com/owner/repo");
        assert_eq!(gh_rows[0].snippet, "A Rust tool");
        assert_eq!(
            gh_rows[0].published_at.as_deref(),
            Some("2026-12-20T00:00:00Z")
        );
    }

    #[test]
    fn discover_mcp_search_tool_handles_direct_and_magpie_gateway() {
        let direct = serde_json::json!([
            {"name": "file_read"},
            {"name": "crw_search"}
        ]);
        let inv = discover_mcp_search_tool(&direct).unwrap();
        assert_eq!(
            inv,
            McpToolInvocation::Direct {
                tool: "crw_search".into()
            }
        );
        let (tool, args) = inv.call_args("rust", 7);
        assert_eq!(tool, "crw_search");
        assert_eq!(args, serde_json::json!({"query": "rust", "limit": 7}));

        let gateway_enum = serde_json::json!([
            {
                "name": "call_tool",
                "description": "Dispatch nested MCP tools",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "tool": {"type": "string", "enum": ["other_tool", "minimax-plugin__web_search"]},
                        "args": {"type": "object"}
                    }
                }
            }
        ]);
        let inv = discover_mcp_search_tool(&gateway_enum).unwrap();
        assert_eq!(
            inv,
            McpToolInvocation::Gateway {
                gateway_tool: "call_tool".into(),
                nested_tool: "minimax-plugin__web_search".into(),
                name_param: "tool".into(),
                args_param: "args".into(),
            }
        );
        assert_eq!(
            inv.backend_label("magpie"),
            "mcp:magpie:call_tool/minimax-plugin__web_search"
        );
        let (tool, args) = inv.call_args("rust", 5);
        assert_eq!(tool, "call_tool");
        assert_eq!(
            args,
            serde_json::json!({
                "tool": "minimax-plugin__web_search",
                "args": {"query": "rust"}
            })
        );

        let gateway_desc = serde_json::json!([
            {
                "name": "call_tool",
                "description": "Call tools such as foo_bar, crw_search.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "name": {"type": "string"},
                        "arguments": {"type": "object"}
                    }
                }
            }
        ]);
        let inv = discover_mcp_search_tool(&gateway_desc).unwrap();
        assert_eq!(
            inv.backend_label("magpie"),
            "mcp:magpie:call_tool/crw_search"
        );
        let (tool, args) = inv.call_args("rust", 3);
        assert_eq!(tool, "call_tool");
        assert_eq!(
            args,
            serde_json::json!({
                "name": "crw_search",
                "arguments": {"query": "rust", "limit": 3}
            })
        );

        let gateway_none = serde_json::json!([
            {
                "name": "call_tool",
                "description": "Only calls file_read and list_dir.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "name": {"type": "string"},
                        "arguments": {"type": "object"}
                    }
                }
            }
        ]);
        assert!(discover_mcp_search_tool(&gateway_none).is_none());
    }

    #[test]
    fn discover_mcp_web_tools_direct_gateway_prefer_and_schema_key() {
        assert!(is_mcp_scrape_tool("crw_scrape"));
        assert!(is_mcp_scrape_tool("firecrawl__firecrawl_scrape"));
        assert!(is_mcp_scrape_tool("web_scrape"));
        assert!(is_mcp_scrape_tool("scrape_url"));
        assert!(is_mcp_map_tool("crw_map"));
        assert!(is_mcp_map_tool("firecrawl_map"));
        assert!(is_mcp_crawl_tool("crw_crawl"));
        assert!(is_mcp_crawl_tool("firecrawl_crawl"));
        assert!(is_mcp_crawl_status_tool("crw_check_crawl_status"));
        assert!(is_mcp_crawl_status_tool("crw_crawl_status"));
        assert!(is_mcp_crawl_status_tool("firecrawl_check_crawl_status"));
        assert!(is_mcp_crawl_status_tool("crw_get_crawl_status"));
        assert!(is_mcp_crawl_status_tool("crawl_status"));
        assert!(!is_mcp_crawl_tool("crw_check_crawl_status"));
        assert!(!is_mcp_crawl_tool("crw_crawl_status"));

        let direct = serde_json::json!([
            {"name": "firecrawl_scrape", "inputSchema": {"type": "object", "properties": {"url": {"type": "string"}}}},
            {"name": "crw_scrape", "inputSchema": {"type": "object", "properties": {"url": {"type": "string"}}}},
            {"name": "crw_map"},
            {"name": "crw_crawl"},
            {"name": "firecrawl_check_crawl_status", "inputSchema": {"type": "object", "properties": {"id": {"type": "string"}}}},
            {"name": "crw_check_crawl_status", "inputSchema": {"type": "object", "properties": {"job_id": {"type": "string"}}}}
        ]);
        assert_eq!(
            discover_mcp_tool(&direct, is_mcp_scrape_tool, Some("crw"))
                .unwrap()
                .target_tool(),
            "crw_scrape"
        );
        assert_eq!(
            discover_mcp_tool(&direct, is_mcp_scrape_tool, Some("firecrawl"))
                .unwrap()
                .target_tool(),
            "firecrawl_scrape"
        );
        assert_eq!(
            discover_mcp_tool(&direct, is_mcp_map_tool, None)
                .unwrap()
                .target_tool(),
            "crw_map"
        );
        assert_eq!(
            discover_mcp_tool(&direct, is_mcp_crawl_tool, None)
                .unwrap()
                .target_tool(),
            "crw_crawl"
        );
        let fc_status =
            discover_mcp_tool(&direct, is_mcp_crawl_status_tool, Some("firecrawl")).unwrap();
        assert_eq!(
            pick_mcp_arg_key(&direct, &fc_status, &["job_id", "jobId", "id"], "job_id"),
            "id"
        );
        let crw_status = discover_mcp_tool(&direct, is_mcp_crawl_status_tool, Some("crw")).unwrap();
        assert_eq!(crw_status.target_tool(), "crw_check_crawl_status");
        assert_eq!(
            pick_mcp_arg_key(&direct, &crw_status, &["job_id", "jobId", "id"], "id"),
            "job_id"
        );

        let gateway = serde_json::json!([
            {
                "name": "call_tool",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "name": {
                            "type": "string",
                            "enum": ["crw_scrape", "crw_map", "crw_crawl", "crw_crawl_status"]
                        },
                        "arguments": {
                            "type": "object",
                            "properties": {
                                "jobId": {"type": "string"}
                            }
                        }
                    }
                }
            }
        ]);
        let scrape_gw = discover_mcp_tool(&gateway, is_mcp_scrape_tool, None).unwrap();
        assert_eq!(
            scrape_gw.backend_label("magpie"),
            "mcp:magpie:call_tool/crw_scrape"
        );
        let (rpc_tool, args) =
            scrape_gw.wrap_args(serde_json::json!({"url": "https://example.com"}));
        assert_eq!(rpc_tool, "call_tool");
        assert_eq!(
            args,
            serde_json::json!({
                "name": "crw_scrape",
                "arguments": {"url": "https://example.com"}
            })
        );
        let status_gw = discover_mcp_tool(&gateway, is_mcp_crawl_status_tool, None).unwrap();
        assert_eq!(
            pick_mcp_arg_key(&gateway, &status_gw, &["job_id", "jobId", "id"], "job_id"),
            "jobId"
        );
    }
}
