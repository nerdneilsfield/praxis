pub mod responses;
use crate::Result;
use serde_json::Value;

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
