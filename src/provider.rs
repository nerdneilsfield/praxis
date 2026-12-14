pub mod chat;
use crate::{
    Result,
    config::{ModelApi, RuntimeModel},
};
use serde_json::Value;
use url::Url;

pub(crate) type DeltaSink = Box<dyn FnMut(&str) + Send>;
const CODEX_ENDPOINT: &str = "https://chatgpt.com/backend-api/codex/";

pub(crate) fn runtime_model_url(config: &RuntimeModel) -> Result<(String, Url)> {
    if config.id.trim().is_empty() {
        return Err("model is not configured; set --model, PRAXIS_MODEL or model.name".into());
    }
    if config.api == ModelApi::OpenaiCodexResponses {
        return Ok((config.id.clone(), Url::parse(CODEX_ENDPOINT)?));
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn codex_always_uses_the_official_endpoint() {
        let config = RuntimeModel {
            id: "gpt-test".into(),
            api: ModelApi::OpenaiCodexResponses,
            base_url: Some("https://gateway.invalid/v1".into()),
            api_key: None,
            max_tokens: 1,
            headers: BTreeMap::new(),
            codex_auth: None,
        };
        let (_, url) = runtime_model_url(&config).unwrap();
        assert_eq!(url.as_str(), CODEX_ENDPOINT);
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Usage {
    pub input_tokens: u64,
    pub cached_input_tokens: u64,
    pub output_tokens: u64,
}

#[derive(Debug, Default)]
pub struct ProviderResponse {
    pub output: Vec<Value>,
    pub usage: Option<Usage>,
    pub first_token_ms: Option<u64>,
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
