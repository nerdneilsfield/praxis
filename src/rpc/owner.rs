use serde_json::{Value, json};

/// The authenticated browser speaks as the local owner, never as a message bridge.
pub(crate) fn browser_frame(value: &mut Value, surface_url: Option<&str>) {
    let initialize = value["method"] == "initialize";
    if let Some(params) = value.get_mut("params").and_then(Value::as_object_mut) {
        params.remove("origin");
        if initialize {
            let client = params.entry("client").or_insert_with(
                || json!({ "name": "praxis-web", "version": env!("CARGO_PKG_VERSION") }),
            );
            if let Some(c) = client.as_object_mut() {
                c.insert("name".to_owned(), Value::String("praxis-web".to_owned()));
                c.entry("version".to_owned())
                    .or_insert_with(|| Value::String(env!("CARGO_PKG_VERSION").to_owned()));
            }
            let mut surface = serde_json::Map::new();
            surface.insert("kind".to_owned(), Value::String("web".to_owned()));
            if let Some(url) = surface_url {
                surface.insert("url".to_owned(), Value::String(url.to_owned()));
            }
            params.insert("surface".to_owned(), Value::Object(surface));
        }
    }
}
