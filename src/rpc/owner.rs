use serde_json::{Value, json};

/// The authenticated browser speaks as the local owner, never as a message bridge.
pub(crate) fn browser_frame(value: &mut Value, surface_url: Option<&str>, device: Option<&str>) {
    let initialize = value["method"] == "initialize";
    // Serde can also decode structs positionally. Never let a positional
    // request skip the gateway's identity rewrite.
    if initialize && value["params"].is_array() {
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
