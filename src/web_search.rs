//! Unified web search capability model, route cache, and normalized result types.

use crate::config::{ModelApi, WebMode};
use serde::{Deserialize, Serialize};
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
            SearchCapability::Unsupported { .. } => cached.clone(),
            _ => SearchCapability::Unsupported {
                reason: "hosted web search is unavailable on this route".into(),
            },
        },
        WebMode::Mcp => match mcp {
            Some((server, tool)) => SearchCapability::Mcp {
                server: server.to_owned(),
                tool: tool.to_owned(),
            },
            None => SearchCapability::Unsupported {
                reason: "no MCP web search tool configured".into(),
            },
        },
        WebMode::Praxis => match praxis_backend {
            Some(backend) if !backend.trim().is_empty() => SearchCapability::PraxisBackend {
                backend: backend.to_owned(),
            },
            _ => SearchCapability::Unsupported {
                reason: "no Praxis web search backend configured".into(),
            },
        },
        WebMode::Auto => {
            if matches!(cached, SearchCapability::Hosted { .. }) {
                return cached.clone();
            }
            if let Some((server, tool)) = mcp {
                return SearchCapability::Mcp {
                    server: server.to_owned(),
                    tool: tool.to_owned(),
                };
            }
            if let Some(backend) = praxis_backend.filter(|b| !b.trim().is_empty()) {
                return SearchCapability::PraxisBackend {
                    backend: backend.to_owned(),
                };
            }
            SearchCapability::Unsupported {
                reason: "no hosted, MCP, or Praxis web search backend available".into(),
            }
        }
    }
}

/// Source citation attached to a search result or model answer.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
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
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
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
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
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
}
