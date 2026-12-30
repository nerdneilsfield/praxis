//! Native model provider, retry, cooldown, quota and request projection.
pub mod chat;
pub(crate) mod cooldown;
pub mod images;
pub(crate) mod projection;
pub use projection::content_text as prompt_text;
pub mod quota;
use praxis_schedule as schedule;

use praxis_config::config::{ModelPrices, RuntimeModel};
use praxis_config::web_search::{WebCitation, WebSearchEvent};
use serde_json::Value;
use url::Url;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// A piece of the reply the model is streaming.
pub enum Delta<'a> {
    Text(&'a str),
    Reasoning(&'a str),
    /// The model began a function call; its arguments follow.
    ToolCall,
}

impl Delta<'_> {
    /// The `type` of the frame the daemon writes for this piece, and its text.
    pub fn frame(&self) -> (&'static str, &str) {
        match self {
            Self::Text(text) => ("response.output_text.delta", text),
            Self::Reasoning(text) => ("response.reasoning_text.delta", text),
            Self::ToolCall => ("response.tool_call.started", ""),
        }
    }
}

pub type DeltaSink = Box<dyn FnMut(Delta<'_>) + Send>;

/// Told of each retry of a model request: the turn and the `model_retry`
/// payload.
pub type RetrySink = Box<dyn FnMut(&str, &Value) -> Result<()> + Send>;

pub fn validate_http_url(raw: &str, label: &str) -> Result<Url> {
    let base = raw.trim();
    if base.is_empty() {
        return Err(format!("{label} must not be empty").into());
    }
    let url = Url::parse(base).map_err(|_| format!("{label} is not a valid URL"))?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(format!(
            "{label} must be an http or https URL without user info, query or fragment"
        )
        .into());
    }
    Ok(url)
}

pub fn runtime_model_url(config: &RuntimeModel) -> Result<(String, Url)> {
    let base = config
        .base_url
        .as_deref()
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .ok_or(
            "model.base_url is not configured; set --base-url, PRAXIS_BASE_URL or model.base_url",
        )?;
    let url = validate_http_url(base, "model.base_url")?;
    Ok((config.id.clone(), url))
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Usage {
    pub input_tokens: u64,
    pub cached_input_tokens: Option<u64>,
    pub cache_creation_tokens: Option<u64>,
    pub output_tokens: u64,
}

#[derive(Debug, Default)]
pub struct ProviderResponse {
    pub output: Vec<Value>,
    pub usage: Option<Usage>,
    pub first_token_ms: Option<u64>,
    /// The model stopped because it reached its output limit.
    pub output_limit: bool,
    /// Actual model name that answered (may differ from primary on fallback).
    pub model: Option<String>,
    /// Actual pricing of the model that answered.
    pub pricing: Option<ModelPrices>,
    /// Provider-executed hosted web searches captured from this response.
    pub web_searches: Vec<WebSearchEvent>,
    /// Structured URL citations captured from this response.
    pub citations: Vec<WebCitation>,
}

impl From<Vec<Value>> for ProviderResponse {
    fn from(output: Vec<Value>) -> Self {
        Self {
            output,
            ..Self::default()
        }
    }
}

pub trait Provider {
    /// Return the output and provider-reported metrics of a completed response.
    fn respond(&mut self, request: Value) -> Result<ProviderResponse>;

    /// Use a different model or effort for the next request.
    fn reconfigure(&mut self, _config: RuntimeModel, _effort: Option<String>) -> Result<()> {
        Ok(())
    }

    /// Configure ordered failover models tried when the active model hits cooldown or retries exhaust.
    fn set_fallbacks(&mut self, _fallbacks: Vec<RuntimeModel>) {}
}

impl<P: Provider + ?Sized> Provider for &mut P {
    fn respond(&mut self, request: Value) -> Result<ProviderResponse> {
        (**self).respond(request)
    }

    fn reconfigure(&mut self, config: RuntimeModel, effort: Option<String>) -> Result<()> {
        (**self).reconfigure(config, effort)
    }

    fn set_fallbacks(&mut self, fallbacks: Vec<RuntimeModel>) {
        (**self).set_fallbacks(fallbacks)
    }
}
