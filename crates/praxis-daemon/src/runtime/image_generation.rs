use super::{RUNTIME, store_artifact};
use crate::{
    Result,
    cancel::Cancellation,
    config::{ModelCatalog, SandboxMode, SessionConfig},
    history::History,
    host::{self, Request},
    images,
    provider::images as api,
};
use serde_json::{Value, json};
use std::time::Duration;

fn unavailable(
    catalog: &ModelCatalog,
    config: &SessionConfig,
    trusted: bool,
) -> Option<&'static str> {
    if !trusted {
        return Some("生图仅支持受信任工作区的本地原生会话");
    }
    if config.sandbox.mode == SandboxMode::ReadOnly {
        return Some("只读模式不能生图");
    }
    if config.sandbox.mode != SandboxMode::Off && !config.sandbox.network {
        return Some("沙箱禁止网络");
    }
    if catalog.images.models.is_empty() && catalog.images.magpie.is_empty() {
        return Some(
            "请在 models.json 的 images.models 或 images.magpie 中配置生图模型，并设置 images.default",
        );
    }
    None
}

pub(crate) fn image_capabilities(
    caps: &mut Value,
    catalog: &ModelCatalog,
    config: &SessionConfig,
    trusted: bool,
) {
    let reason = unavailable(catalog, config, trusted);
    let list = caps.as_array_mut().unwrap();
    list.push(json!({"name":"images.generate", "available":reason.is_none(), "reason":reason,
        "help":"await praxis.images.generate(prompt, model=None, reference=None) — billable, only for requested generation or edits. Returns an Artifact.",
        "default": trusted.then_some(&catalog.images.default), "models":trusted.then(|| catalog.images.models.keys().collect::<Vec<_>>()), "magpie":trusted.then_some(&catalog.images.magpie)}));
    list.push(
        json!({"name":"images.models", "available":reason.is_none(), "reason":reason,
        "help":"await praxis.images.models() — include configured Magpie image catalogs"}),
    );
}

pub(super) fn local_turn(history: &History) -> Result<bool> {
    Ok(history.db.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM events WHERE session_id=?1 AND turn_id=?2 AND kind IN ('turn_started','user_message') AND (payload->>'origin' IS NOT NULL OR payload->>'from' IS NOT NULL))",
        [&history.session, history.turn_id()], |row| row.get(0))?)
}

fn reference(history: &History, index: usize) -> Result<api::Reference> {
    use rusqlite::OptionalExtension;
    let offset = index.checked_sub(1).ok_or("reference starts at 1")?;
    let raw: String = history.db.query_row(
        "SELECT i.value FROM events e, json_each(e.payload, '$.images') i WHERE e.session_id=?1 AND e.turn_id=?2 AND e.kind='user_message' ORDER BY e.seq,i.key LIMIT 1 OFFSET ?3",
        rusqlite::params![history.session, history.turn_id(), offset], |row| row.get(0)).optional()?.ok_or("reference must be an image attached by the user in this turn")?;
    let image: images::ImageRef = serde_json::from_str(&raw)?;
    if image.sha256.len() != 64
        || !image.sha256.bytes().all(|b| b.is_ascii_hexdigit())
        || !matches!(
            image.mime.as_str(),
            "image/png" | "image/jpeg" | "image/webp"
        )
    {
        return Err("invalid image reference".into());
    }
    let path = images::blob_path(&history.state, &image);
    if path.metadata()?.len() > 24 * 1024 * 1024 {
        return Err("reference image exceeds 24 MiB".into());
    }
    let bytes = std::fs::read(path)?;
    if crate::sha256_hex(&bytes) != image.sha256 {
        return Err("invalid reference image size or hash".into());
    }
    Ok(api::Reference {
        mime: image.mime,
        bytes,
    })
}

fn save(history: &mut History, bytes: &[u8]) -> Result<Value> {
    let reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?;
    let format = reader.format().ok_or("invalid generated image")?;
    let mime = format.to_mime_type();
    let (width, height) = reader.into_dimensions()?;
    if !matches!(mime, "image/png" | "image/jpeg" | "image/webp")
        || width == 0
        || height == 0
        || u64::from(width) * u64::from(height) > 64_000_000
    {
        return Err("unsupported generated image format or dimensions".into());
    }
    let name = format!(
        "image-{}.{}",
        history.last_seq(),
        super::artifact_extension(mime, None)
    );
    Ok(serde_json::to_value(store_artifact(
        history,
        bytes,
        Some(&name),
        Some(mime),
        true,
    )?)?)
}

pub(super) fn run(
    history: &mut History,
    config: &SessionConfig,
    trusted: bool,
    catalog: &ModelCatalog,
    cancel: &Cancellation,
    req: Request,
) -> Result<Value> {
    if let Some(reason) = unavailable(catalog, config, trusted && local_turn(history)?) {
        return Err(host::failure("denied", reason));
    }
    cancel.check()?;
    RUNTIME.block_on(async {
        let task = async {
            let Request::ImagesGenerate { prompt, model, reference: index } = req else {
                let mut models = catalog.images.models.keys().cloned().collect::<Vec<_>>();
                for provider in &catalog.images.magpie { models.extend(api::magpie_models(catalog, provider).await?); }
                models.sort();
                models.dedup();
                return Ok(json!({"models":models,"default":catalog.images.default}));
            };
            let key = model.as_ref().or(catalog.images.default.as_ref()).ok_or("请指定 model 或配置 models.json 的 images.default")?;
            let image = index.map(|i| reference(history, i)).transpose()?;
            let (api, body) = api::generate(catalog, key, &prompt, image).await?;
            let usage = &body["usage"];
            let tokens = |field: &str, google: &str, interactions: &str| usage[field].as_u64()
                .or_else(|| body["usageMetadata"][google].as_u64()).or_else(|| usage[interactions].as_u64());
            history.event("model_usage", &json!({"at":crate::schedule::now_millis(), "purpose":"image", "model":key,
                "input_tokens":tokens("input_tokens", "promptTokenCount", "total_input_tokens"),
                "output_tokens":tokens("output_tokens", "candidatesTokenCount", "total_output_tokens"), "cost_usd":null}))?;
            let bytes = api::output(api, &body).await?;
            cancel.check()?;
            save(history, &bytes)
        };
        tokio::select! {
            biased;
            () = cancel.cancelled() => Err(cancel.reason().into()),
            result = tokio::time::timeout(Duration::from_secs(180), task) => result.map_err(|_| "image request timed out")?,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn image_generation_archives_once_and_preserves_the_chat() {
        let root = tempfile::tempdir().unwrap();
        let server = httpmock::MockServer::start();
        let input = images::from_rgba(1, 1, vec![255; 4]).unwrap();
        let directory = server.mock(|when, then| {
            when.method("GET")
                .path("/v1/models")
                .query_param("kind", "image");
            then.json_body(
                json!({"data":[{"id":"group/alpha","kind":"image"},{"id":"chat","kind":"chat"}]}),
            );
        });
        let generation = server.mock(|when, then| {
            when.method("POST")
                .path("/v1/images/generations")
                .header("authorization", "Bearer sample")
                .json_body(json!({"model":"group/alpha","prompt":"draw","n":1}));
            then.json_body(json!({"data":[{"b64_json":input.data}],"usage":{"input_tokens":12}}));
        });
        let path = root.path().join("models.json");
        let models = json!({
            "providers":{"gateway":{"apiKey":"sample","baseUrl":server.url("/v1"),"magpieImages":true}},
            "images":{"default":"gateway/group/alpha","magpie":["other"]}
        });
        std::fs::write(&path, models.to_string()).unwrap();
        let (catalog, _) = ModelCatalog::load(&path, root.path()).unwrap();
        assert_eq!(catalog.images.magpie, ["other", "gateway"]);
        assert!(!catalog.contains("gateway/group/alpha"));
        let mut config = SessionConfig::default();
        config.sandbox.mode = SandboxMode::WorkspaceWrite;
        config.sandbox.network = true;
        let mut h = History::create(root.path(), root.path(), &config, &json!({}), None).unwrap();
        h.begin_turn().unwrap();
        let req = || Request::ImagesGenerate {
            prompt: "draw".into(),
            model: None,
            reference: None,
        };
        let cancel = Cancellation::new();
        let attached = images::store(&h.state, &input).unwrap();
        h.event("user_message", &json!({"images":[attached]}))
            .unwrap();
        assert_eq!(reference(&h, 1).unwrap().mime, "image/png");
        assert!(reference(&h, 2).is_err());
        config.sandbox.network = false;
        assert!(run(&mut h, &config, true, &catalog, &cancel, req()).is_err());
        config.sandbox.network = true;
        assert!(run(&mut h, &config, false, &catalog, &cancel, req()).is_err());
        let info = run(&mut h, &config, true, &catalog, &cancel, req()).unwrap();
        assert_eq!(info["mime"], "image/png");
        let usage = h.usage_events().unwrap();
        assert_eq!(usage[0].payload["purpose"], "image");
        assert_eq!(usage[0].payload["input_tokens"], 12);
        assert!(usage[0].payload["cost_usd"].is_null());
        h.event("user_message", &json!({"origin":{"channel":"feishu"}}))
            .unwrap();
        assert!(run(&mut h, &config, true, &catalog, &cancel, req()).is_err());
        h.begin_turn().unwrap();
        cancel.cancel();
        assert!(run(&mut h, &config, true, &catalog, &cancel, req()).is_err());
        directory.assert_calls(1);
        generation.assert_calls(1);
        let session = h.session.clone();
        drop(h);
        let (page, _) =
            crate::history::read_page(root.path(), &session, None, 120, false, true, None).unwrap();
        let images: Vec<_> = page.iter().filter(|e| e.kind == "artifact_added").collect();
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].payload["id"], info["id"]);
        assert!(!images[0].payload.to_string().contains(&input.data));
    }
}
