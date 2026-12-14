pub mod chat;
use crate::{Result, config::RuntimeModel};
use serde_json::Value;
use url::Url;

pub(crate) type DeltaSink = Box<dyn FnMut(&str) + Send>;

pub(crate) fn runtime_model_url(config: &RuntimeModel) -> Result<(String, Url)> {
    let base = config
        .base_url
        .as_deref()
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .ok_or(
            "model.base_url is not configured; set --base-url, PRAXIS_BASE_URL or model.base_url",
        )?;
    let url = Url::parse(base).map_err(|_| "model.base_url is not a valid URL")?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(
            "model.base_url must be an http or https URL without user info, query or fragment"
                .into(),
        );
    }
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
}
