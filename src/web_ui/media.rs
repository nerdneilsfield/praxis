//! Raw binary HTTP endpoints for images, artifact downloads, and workspace file previews.

use super::AppState;
use crate::rpc::types::{
    ArtifactReadResult, ArtifactsReadParams, SessionBlobParams, SessionBlobResult,
    WorkspaceFileReadParams, WorkspaceFileReadResult,
};
use axum::{
    Json,
    body::Body,
    extract::{ConnectInfo, Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use std::{net::SocketAddr, sync::Arc};

const ARTIFACT_CHUNK_LIMIT: u64 = 64 * 1024;
const SANDBOX_CSP: &str =
    "default-src 'none'; img-src 'self' data:; style-src 'unsafe-inline'; sandbox";

/// `GET /api/blobs/{session_id}/{sha256}` — immutable image blob proxy.
pub async fn blob_handler(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path((session_id, sha256)): Path<(String, String)>,
) -> Response {
    if !state.auth.is_authenticated(&headers, peer.ip()) {
        return (StatusCode::UNAUTHORIZED, "authentication required").into_response();
    }
    let result: SessionBlobResult = match state
        .upstream
        .media_request(
            "session/blob",
            SessionBlobParams {
                session_id,
                sha256,
                origin: None,
            },
        )
        .await
    {
        Ok(res) => res,
        Err(err) => return rpc_err_response(&err.to_string()),
    };
    let Ok(bytes) = STANDARD.decode(&result.data) else {
        return (StatusCode::BAD_GATEWAY, "invalid base64 blob").into_response();
    };
    let content_type = HeaderValue::from_str(&result.mime)
        .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, content_type),
            (
                header::CACHE_CONTROL,
                HeaderValue::from_static("private, max-age=31536000, immutable"),
            ),
            (
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            ),
        ],
        bytes,
    )
        .into_response()
}

#[derive(Deserialize)]
pub struct ArtifactTokenRequest {
    #[serde(rename = "ref")]
    pub reference: String,
    #[serde(default)]
    pub session_id: Option<String>,
}

#[derive(Serialize)]
pub struct ArtifactTokenResponse {
    pub token: String,
    pub url: String,
}

/// `POST /api/artifacts/token` — mint a single-use 60s download token (no auth tokens in URLs).
pub async fn artifact_token_handler(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<ArtifactTokenRequest>,
) -> Response {
    if !state.auth.check_origin(&headers, peer.ip()) {
        return (StatusCode::FORBIDDEN, "cross-origin request rejected").into_response();
    }
    if !state.auth.is_authenticated(&headers, peer.ip()) {
        return (StatusCode::UNAUTHORIZED, "authentication required").into_response();
    }
    if body.reference.trim().is_empty() {
        return (StatusCode::BAD_REQUEST, "ref is required").into_response();
    }
    let token = state
        .auth
        .issue_download_token(body.reference, body.session_id);
    let url = format!("/api/artifacts/download/{token}");
    Json(ArtifactTokenResponse { token, url }).into_response()
}

#[derive(Deserialize)]
pub struct DownloadQuery {
    #[serde(default)]
    pub inline: bool,
}

/// `GET /api/artifacts/download/{token}` — stream an artifact from `artifacts/read` chunks.
pub async fn artifact_download_handler(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(token): Path<String>,
    Query(query): Query<DownloadQuery>,
) -> Response {
    if !state.auth.is_authenticated(&headers, peer.ip()) {
        return (StatusCode::UNAUTHORIZED, "authentication required").into_response();
    }
    let Some(entry) = state.auth.consume_download_token(&token) else {
        return (StatusCode::NOT_FOUND, "download token invalid or expired").into_response();
    };

    let first: ArtifactReadResult = match state
        .upstream
        .media_request(
            "artifacts/read",
            ArtifactsReadParams {
                session_id: entry.session_id.clone(),
                reference: entry.reference.clone(),
                offset: 0,
                limit: Some(ARTIFACT_CHUNK_LIMIT),
                caller: None,
                origin: None,
            },
        )
        .await
    {
        Ok(res) => res,
        Err(err) => return rpc_err_response(&err.to_string()),
    };

    let Ok(first_bytes) = STANDARD.decode(&first.data) else {
        return (StatusCode::BAD_GATEWAY, "invalid artifact base64 chunk").into_response();
    };

    let mime = first
        .mime
        .clone()
        .or_else(|| {
            first
                .name
                .as_deref()
                .map(|n| mime_guess::from_path(n).first_or_octet_stream().to_string())
        })
        .unwrap_or_else(|| "application/octet-stream".to_owned());
    let file_name = first
        .name
        .as_deref()
        .unwrap_or(&first.id)
        .replace(['"', '\\', '\r', '\n'], "_");
    let disposition = if query.inline {
        format!("inline; filename=\"{file_name}\"")
    } else {
        format!("attachment; filename=\"{file_name}\"")
    };

    let upstream = Arc::clone(&state.upstream);
    let session_id = Some(first.session_id.clone());
    let reference = first.id.clone();
    let mut next_offset = first.next_offset;
    let mut eof = first.eof;

    let (tx, rx) = tokio::sync::mpsc::channel::<std::io::Result<Vec<u8>>>(4);
    tokio::spawn(async move {
        if tx.send(Ok(first_bytes)).await.is_err() {
            return;
        }
        while !eof {
            let chunk: ArtifactReadResult = match upstream
                .media_request(
                    "artifacts/read",
                    ArtifactsReadParams {
                        session_id: session_id.clone(),
                        reference: reference.clone(),
                        offset: next_offset,
                        limit: Some(ARTIFACT_CHUNK_LIMIT),
                        caller: None,
                        origin: None,
                    },
                )
                .await
            {
                Ok(c) => c,
                Err(err) => {
                    let _ = tx.send(Err(std::io::Error::other(err.to_string()))).await;
                    return;
                }
            };
            match STANDARD.decode(&chunk.data) {
                Ok(bytes) => {
                    if !bytes.is_empty() && tx.send(Ok(bytes)).await.is_err() {
                        return;
                    }
                }
                Err(err) => {
                    let _ = tx.send(Err(std::io::Error::other(err.to_string()))).await;
                    return;
                }
            }
            if chunk.eof || chunk.next_offset <= next_offset {
                eof = true;
            } else {
                next_offset = chunk.next_offset;
            }
        }
    });

    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    });

    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(
            header::CONTENT_TYPE,
            HeaderValue::from_str(&mime)
                .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")),
        )
        .header(
            header::CONTENT_DISPOSITION,
            HeaderValue::from_str(&disposition)
                .unwrap_or_else(|_| HeaderValue::from_static("attachment")),
        )
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::CONTENT_SECURITY_POLICY, SANDBOX_CSP)
        .header(header::CACHE_CONTROL, "private, no-store");
    if first.size > 0 && !first.capped {
        builder = builder.header(header::CONTENT_LENGTH, first.size.to_string());
    }
    builder
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

#[derive(Deserialize)]
pub struct RawFileQuery {
    pub workspace: String,
    pub path: String,
}

/// `GET /api/files/raw?workspace=...&path=...` — serve workspace file bytes with ETag caching.
pub async fn file_raw_handler(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(query): Query<RawFileQuery>,
) -> Response {
    if !state.auth.is_authenticated(&headers, peer.ip()) {
        return (StatusCode::UNAUTHORIZED, "authentication required").into_response();
    }
    let if_revision = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().trim_matches('"').to_owned())
        .filter(|s| !s.is_empty());

    let res: WorkspaceFileReadResult = match state
        .upstream
        .media_request(
            "workspace/fileRead",
            WorkspaceFileReadParams {
                workspace: query.workspace,
                path: query.path,
                origin: None,
                if_revision,
            },
        )
        .await
    {
        Ok(r) => r,
        Err(err) => return rpc_err_response(&err.to_string()),
    };

    let etag = HeaderValue::from_str(&format!("\"{}\"", res.revision))
        .unwrap_or_else(|_| HeaderValue::from_static("\"0\""));

    if res.unchanged {
        return (StatusCode::NOT_MODIFIED, [(header::ETAG, etag)]).into_response();
    }

    let Some(b64) = res.bytes_base64 else {
        return (StatusCode::BAD_GATEWAY, "missing file payload").into_response();
    };
    let Ok(bytes) = STANDARD.decode(&b64) else {
        return (StatusCode::BAD_GATEWAY, "invalid file base64").into_response();
    };

    let mime = mime_guess::from_path(&res.path)
        .first_or_octet_stream()
        .to_string();
    let content_type = HeaderValue::from_str(&mime)
        .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));

    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, content_type),
            (header::ETAG, etag),
            (
                header::CACHE_CONTROL,
                HeaderValue::from_static("private, no-cache"),
            ),
            (
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            ),
            (
                header::CONTENT_SECURITY_POLICY,
                HeaderValue::from_static(SANDBOX_CSP),
            ),
        ],
        bytes,
    )
        .into_response()
}

fn rpc_err_response(msg: &str) -> Response {
    let lower = msg.to_ascii_lowercase();
    let status = if lower.contains("not found") || lower.contains("unknown") {
        StatusCode::NOT_FOUND
    } else if lower.contains("denied") {
        StatusCode::FORBIDDEN
    } else if lower.contains("invalid") {
        StatusCode::BAD_REQUEST
    } else if lower.contains("limit") || lower.contains("too large") {
        StatusCode::PAYLOAD_TOO_LARGE
    } else {
        StatusCode::BAD_GATEWAY
    };
    if status == StatusCode::BAD_GATEWAY {
        tracing::warn!(error = %msg, "web media endpoint returned 502 bad gateway");
    }
    (status, msg.to_owned()).into_response()
}
