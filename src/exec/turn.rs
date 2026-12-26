//! Committed turn events shared by RPC clients, including remote-only builds.
use serde_json::Value;

/// How a turn ended.
pub enum Outcome {
    Completed,
    Failed(String),
    Cancelled(String),
}

impl Outcome {
    pub(crate) fn from_event(kind: &str, payload: &Value) -> Option<Self> {
        let reason = || payload["reason"].as_str().unwrap_or(kind).to_owned();
        match kind {
            "turn_finished" => Some(Self::Completed),
            "turn_cancelled" => Some(Self::Cancelled(reason())),
            "turn_failed" => Some(Self::Failed(reason())),
            _ => None,
        }
    }
}

/// ACP output is opaque text, even when it happens to contain JSON.
pub(crate) struct ToolResult<'a> {
    pub native: Value,
    pub error: Option<&'a Value>,
    pub unknown: Option<bool>,
    pub timed_out: bool,
}

impl<'a> ToolResult<'a> {
    pub(crate) fn read(payload: &'a Value) -> Self {
        let acp = payload["acp"] == true;
        let native: Value = if acp {
            Value::Null
        } else {
            payload["output"]
                .as_str()
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or_default()
        };
        // Native calls return a JSON object. Recovery can instead return a
        // plain diagnostic when the result is unknown or arguments conflict.
        let replay_error = !acp && !payload["replayed_from"].is_null() && !native.is_object();
        Self {
            timed_out: payload["timed_out"] == true || native["timedOut"] == true,
            unknown: payload["unknown"].as_bool(),
            error: payload
                .get("error")
                .filter(|e| !e.is_null())
                .or_else(|| replay_error.then_some(&payload["output"])),
            native,
        }
    }

    pub(crate) fn failed(&self) -> bool {
        self.unknown == Some(true)
            || self.timed_out
            || self.error.is_some()
            || !self.native["error"].is_null()
            || self.native["exitCode"]
                .as_i64()
                .is_some_and(|code| code != 0)
    }
}

#[test]
fn replay_uses_backend_facts() {
    use serde_json::json;
    let mut event = json!({"output":r#"{"timedOut":true}"#, "error":null,"unknown":false});
    assert!(ToolResult::read(&event).failed());
    event["acp"] = json!(true);
    assert!(!ToolResult::read(&event).failed());
    event["unknown"] = json!(true);
    assert!(ToolResult::read(&event).failed());
}
