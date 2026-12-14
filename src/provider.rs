pub mod chat;
pub mod responses;
use crate::{Result, config::RuntimeModel};
use reqwest::Url;
use serde_json::Value;

pub(crate) type DeltaSink = Box<dyn FnMut(&str) + Send>;

pub(crate) fn runtime_model_url(config: &RuntimeModel) -> Result<(String, Url)> {
    if config.id.trim().is_empty() {
        return Err("model is not configured; set --model, PRAXIS_MODEL or model.name".into());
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

pub enum ProviderModel {
    Responses(responses::Responses),
    Chat(chat::Chat),
}

impl ProviderModel {
    pub(crate) fn set_cancellation(&mut self, cancellation: crate::cancel::Cancellation) {
        match self {
            Self::Responses(model) => model.set_cancellation(cancellation),
            Self::Chat(model) => model.set_cancellation(cancellation),
        }
    }

    pub(crate) fn set_delta_sink(&mut self, sink: DeltaSink) {
        match self {
            Self::Responses(model) => model.set_delta_sink(sink),
            Self::Chat(model) => model.set_delta_sink(sink),
        }
    }
}

impl Provider for ProviderModel {
    fn respond(&mut self, request: Value) -> Result<ProviderResponse> {
        match self {
            Self::Responses(model) => model.respond(request),
            Self::Chat(model) => model.respond(request),
        }
    }
}
