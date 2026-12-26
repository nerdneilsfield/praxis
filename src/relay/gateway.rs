use super::Device;
use serde_json::{Value, json};

/// This is a remote bridge, not an Owner WebSocket. Only forward methods
/// whose handlers enforce the remote origin, plus connection-local operations.
pub(super) fn request(mut frame: Value, device: &Device, id: &str) -> Result<Value, Value> {
    let denied = || json!({"jsonrpc":"2.0","id":frame["id"],"error":{"code":-32000,"message":"Relay permission denied","data":{"code":"denied"}}});
    if frame["jsonrpc"] != "2.0" || !frame["id"].is_u64() {
        return Err(denied());
    }
    let method = frame["method"].as_str().unwrap_or_default();
    let params = &frame["params"];
    let permission = match method {
        "initialize" => {
            frame["params"] = json!({"client":{"name":"praxis-relay","version":env!("CARGO_PKG_VERSION")},"surface":{"kind":"web"}});
            return Ok(frame);
        }
        "events/unwatch" | "session/unsubscribe"
            if params.as_array().is_some_and(|a| a.len() == 1) =>
        {
            return Ok(frame);
        }
        "daemon/status"
        | "sessions/list"
        | "session/show"
        | "session/historyPage"
        | "session/pending"
        | "events/watch"
        | "session/subscribe"
        | "workspace/list"
        | "session/blob"
        | "workspace/fileReadChunk"
        | "artifacts/read" => "read",
        "turn/start"
            if params["turn"].as_object().is_some_and(|obj| {
                obj.len() == 1 && obj.get("message").is_some_and(Value::is_string)
            }) =>
        {
            "message"
        }
        "inbox/queue" | "turn/cancel" | "session/uploadStatus" | "session/uploadWrite" => "message",
        "decision/answer" => "decide",
        _ => return Err(denied()),
    };
    if !device.permissions.iter().any(|p| p == permission)
        || !params.is_object()
        || !params["model"].is_null()
        || !params["effort"].is_null()
        || !params["replaces"].is_null()
        || params["remember"] == true
        || !params["config"].is_null()
        || !params["base_url"].is_null()
        || !params["caller"].is_null()
    {
        return Err(denied());
    }
    let params = &mut frame["params"];
    params["origin"] = json!({"channel":"relay","user":"browser"});
    if let Some(msg) = params["client_msg_id"].as_str() {
        params["client_msg_id"] = json!(format!("{id}:{msg}"));
    }
    Ok(frame)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn remote_cannot_become_owner_or_supply_control_operations() {
        let mut device = Device {
            key: String::new(),
            permissions: vec!["read".into()],
            revoked: Default::default(),
        };
        let call = |method: &str, params: Value| json!({"jsonrpc":"2.0","id":1,"method":method,"params":params});
        let read = request(call("events/watch", json!({"origin":null})), &device, "dev").unwrap();
        assert_eq!(
            read["params"]["origin"],
            json!({"channel":"relay","user":"browser"})
        );
        let message = call(
            "turn/start",
            json!({"turn":{"message":"ok"},"client_msg_id":"m"}),
        );
        assert!(request(message.clone(), &device, "dev").is_err());
        device.permissions.push("message".into());
        assert_eq!(
            request(message, &device, "dev").unwrap()["params"]["client_msg_id"],
            "dev:m"
        );
        for method in [
            "terminal/create",
            "daemon/stop",
            "decision/answer",
            "ports/tunnel",
            "unknown",
        ] {
            assert!(request(call(method, json!({})), &device, "dev").is_err());
        }
        assert!(
            request(
                call("turn/start", json!({"turn":{"compact":{}}})),
                &device,
                "dev"
            )
            .is_err()
        );
        assert!(request(call("sessions/list", json!([])), &device, "dev").is_err());
    }
}
