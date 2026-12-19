//! Session-scoped artifact browsing shared by the CLI and terminal.
use crate::{
    Result,
    refine::visible,
    rpc::{
        client::{RpcClient, rpc_error},
        types::{ArtifactInfo, ArtifactReadResult, ArtifactsListResult},
    },
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{io::Write, path::Path};

fn row(item: &ArtifactInfo) -> String {
    format!(
        "{}  {}  {}  {} B  session={} turn={}",
        item.id,
        visible(item.name.as_deref().unwrap_or("-")),
        visible(item.mime.as_deref().unwrap_or("-")),
        item.size,
        item.session_id,
        item.turn_id.as_deref().unwrap_or("-")
    )
}

pub(crate) fn published(payload: &Value) -> String {
    let mut lines = vec![format!(
        "已发布 · {}",
        visible(payload["title"].as_str().unwrap_or_default())
    )];
    lines.extend(
        payload["text"]
            .as_str()
            .unwrap_or_default()
            .lines()
            .map(visible),
    );
    if let Ok(files) = serde_json::from_value::<Vec<ArtifactInfo>>(payload["artifacts"].clone()) {
        lines.extend(files.iter().map(row));
    }
    lines.join("\n")
}

pub async fn list(client: &RpcClient, session: &str) -> Result<ArtifactsListResult> {
    client
        .request("artifacts/list", json!({"session_id": session}))
        .await
        .map_err(|e| rpc_error(e).into())
}

pub async fn browse(
    client: &RpcClient,
    session: &str,
    reference: Option<&str>,
    output: Option<&Path>,
    as_json: bool,
) -> Result<String> {
    let Some(reference) = reference else {
        let list = list(client, session).await?;
        return Ok(if as_json {
            serde_json::to_string(&list)?
        } else if list.artifacts.is_empty() {
            "暂无产物".into()
        } else {
            list.artifacts
                .iter()
                .map(row)
                .collect::<Vec<_>>()
                .join("\n")
        });
    };

    let read = |offset: u64, limit: u64| {
        client.request::<_, ArtifactReadResult>(
            "artifacts/read",
            json!({"session_id":session,"ref":reference,"offset":offset,"limit":limit}),
        )
    };
    let Some(path) = output else {
        let chunk = read(0, 8192).await.map_err(rpc_error)?;
        let bytes = STANDARD.decode(chunk.data)?;
        let text = match std::str::from_utf8(&bytes) {
            Ok(text) => text,
            Err(e) if !chunk.eof && e.error_len().is_none() => {
                std::str::from_utf8(&bytes[..e.valid_up_to()])?
            }
            Err(_) => {
                return Ok(format!(
                    "二进制或非 UTF-8 内容 · {} B，请下载查看",
                    chunk.size
                ));
            }
        };
        let mut preview = text.lines().map(visible).collect::<Vec<_>>().join("\n");
        if !chunk.eof {
            preview.push_str("\n… 预览已截断");
        }
        return Ok(preview);
    };

    let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
    let mut offset = 0;
    loop {
        let chunk = read(offset, 256 * 1024).await.map_err(rpc_error)?;
        file.write_all(&STANDARD.decode(chunk.data)?)?;
        offset = chunk.next_offset;
        if chunk.eof {
            break;
        }
    }
    file.persist_noclobber(path)?;
    Ok(format!("已保存 {} B · {}", offset, path.display()))
}
