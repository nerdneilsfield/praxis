pub mod responses;
use crate::Result;
use serde_json::Value;

pub trait Provider {
    /// Return only the output items of a completed response.
    fn respond(&mut self, request: Value) -> Result<Vec<Value>>;
}
