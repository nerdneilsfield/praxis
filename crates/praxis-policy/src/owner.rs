use serde_json::{Value, json};

/// The authenticated browser speaks as the local owner, never as a message bridge.
pub fn browser_frame(value: &mut Value, surface_url: Option<&str>, device: Option<&str>) {
    let initialize = value["method"] == "initialize";
    // Serde can also decode structs positionally. Never let a positional
    // request skip the gateway's identity rewrite.
    if let Some(args) = value["params"].as_array() {
        // jsonrpsee cancels a subscription with a single positional subscription id.
        if matches!(
            value["method"].as_str(),
            Some(
                "session/unsubscribe"
                    | "session/btwUnsubscribe"
                    | "models/fingerprintCancel"
                    | "events/unwatch"
                    | "agent/wait/unwait"
                    | "session/ask/unwait"
                    | "group/wait/unwait"
                    | "agent/events/unwatch"
                    | "session/events/unwatch"
                    | "terminal/unsubscribe"
                    | "ports/tunnelUnsubscribe"
            )
        ) && matches!(args.as_slice(), [id] if id.is_string() || id.is_u64())
        {
            return;
        }
        value["params"] = Value::Bool(false);
        return;
    }
    if initialize && !value["params"].is_object() {
        value["params"] = Value::Bool(false);
        return;
    }
    if let Some(params) = value.get_mut("params").and_then(Value::as_object_mut) {
        for field in [
            "origin",
            "owner_device",
            "agent_session",
            "bridge_channel",
            "principal",
            "delegation",
            "caller",
        ] {
            params.remove(field);
        }
        if initialize {
            if let Some(device) = device {
                params.insert("owner_device".into(), Value::String(device.into()));
            }
            let version = params
                .get("client")
                .and_then(|c| c.get("version"))
                .and_then(Value::as_str)
                .unwrap_or(env!("CARGO_PKG_VERSION"));
            let client = json!({"name":"praxis-web", "version":version});
            params.insert("client".into(), client);
            let mut surface = serde_json::Map::new();
            surface.insert("kind".to_owned(), Value::String("web".to_owned()));
            if let Some(url) = surface_url {
                surface.insert("url".to_owned(), Value::String(url.to_owned()));
            }
            params.insert("surface".to_owned(), Value::Object(surface));
        }
    }
}

#[test]
fn browser_requests_use_named_fields_except_for_subscription_ids() {
    for mut request in [
        json!({"method":"initialize"}),
        json!({"method":"initialize","params":null}),
        json!({"method":"turn/start","params":["s"]}),
        json!({"method":"artifacts/read","params":[1]}),
    ] {
        browser_frame(&mut request, None, Some("browser"));
        assert_eq!(request["params"], false);
    }
    let mut unsubscribe = json!({"method":"session/unsubscribe","params":["sub"]});
    browser_frame(&mut unsubscribe, None, None);
    assert_eq!(unsubscribe["params"], json!(["sub"]));
}
