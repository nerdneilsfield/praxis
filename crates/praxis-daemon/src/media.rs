//! Replace inline provider output with session artifacts before recording model history.
use crate::{Result, history::History, runtime::store_artifact_bytes};
use serde_json::Value;

pub(crate) fn archive(history: &mut History, item: &mut Value) -> Result<()> {
    let Some(parts) = item.get_mut("content").and_then(Value::as_array_mut) else {
        return Ok(());
    };
    for part in parts
        .iter_mut()
        .filter(|part| part["type"] == "output_text")
    {
        for (field, prefix) in [("image_url", "image/"), ("audio_url", "audio/")] {
            let Some(url) = part[field].as_str() else {
                continue;
            };
            let (mime, data) = url
                .strip_prefix("data:")
                .and_then(|url| url.split_once(";base64,"))
                .filter(|(mime, data)| mime.starts_with(prefix) && !data.is_empty())
                .ok_or("invalid model media data URL")?;
            let info = store_artifact_bytes(history, data, None, Some(mime))?;
            part["mime_type"] = info.mime.into();
            let text = part["text"].as_str().unwrap_or_default();
            part["text"] = format!("{text} [artifact {}]", info.id).into();
            part["artifact_id"] = info.id.into();
            part.as_object_mut().unwrap().remove(field);
        }
    }
    Ok(())
}
