use crate::images::ImageRef;
use serde_json::Value;

#[derive(Clone, serde::Deserialize)]
pub(crate) struct Event {
    pub seq: i64,
    /// The row of the event in the history of every session, in write order.
    #[serde(default)]
    pub cursor: i64,
    /// When the event was written, as RFC 3339 local time; empty when not
    /// recorded.
    #[serde(default)]
    pub at: String,
    #[serde(rename = "turn_id")]
    pub turn: String,
    pub kind: String,
    pub payload: Value,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
pub struct InboxEntry {
    pub seq: i64,
    #[serde(default)]
    pub order_seq: i64,
    #[serde(default)]
    pub sender_managed: bool,
    pub kind: String,
    pub text: String,
    pub target_turn: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ImageRef>,
}

/// A session as the TUI board lists it.
#[derive(Clone, Default)]
pub(crate) struct BoardSession {
    pub workspace: String,
    pub waiting: bool,
    pub unread: usize,
    pub own_cost_usd: Option<f64>,
    pub id: String,
    pub parent: Option<String>,
    pub title: String,
    pub name: Option<String>,
    pub group: Option<String>,
    pub failed: bool,
    pub pending: usize,
    /// Depth of the latest turn.
    pub depth: u32,
    /// Wakes other sessions have started since the user's last message.
    pub unattended: u32,
    /// The unattended cap was hit and has not been cleared.
    pub limited: bool,
}

/// Tool result recorded for a finished execution, including the error text of
/// an execution that failed.
pub(crate) fn output_text(payload: &Value) -> String {
    match payload.get("output").and_then(Value::as_str) {
        Some(output) => output.to_owned(),
        None => match payload.get("error").and_then(Value::as_str) {
            Some(error) => format!("error: {error}"),
            None => String::new(),
        },
    }
}
