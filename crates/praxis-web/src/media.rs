//! Raw binary HTTP endpoints for images, artifact downloads, and workspace file previews.

use super::AppState;
use axum::{
    Json,
    body::Body,
    extract::{ConnectInfo, Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use praxis_client::protocol::{
    ArtifactReadResult, ArtifactsReadParams, SessionBlobParams, SessionBlobResult,
    SessionUploadStatusParams, SessionUploadStatusResult, SessionUploadWriteParams,
    SessionUploadWriteResult, WorkspaceFileReadChunkParams, WorkspaceFileReadChunkResult,
    WorkspaceFileReadParams, WorkspaceFileReadResult,
};
use serde::{Deserialize, Serialize};
use std::{net::SocketAddr, sync::Arc};

const ARTIFACT_CHUNK_LIMIT: u64 = 64 * 1024;
const REMOTE_FILE_CHUNK_BYTES: u64 = 256 * 1024;
const SANDBOX_CSP: &str = "default-src 'none'; img-src 'self' data: blob:; media-src 'self' data: blob:; style-src 'unsafe-inline'; script-src 'unsafe-inline' 'unsafe-eval'; font-src 'self' data:; sandbox allow-scripts allow-downloads";
const MEDIA_CSP: &str = "default-src 'none'; img-src 'self' data: blob:; media-src 'self' data: blob:; style-src 'unsafe-inline'; object-src 'self' blob:";

/// `GET /api/blobs/{session_id}/{sha256}` — immutable image blob proxy.
pub async fn blob_handler(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path((session_id, sha256)): Path<(String, String)>,
) -> Response {
    if !state.auth.is_authenticated(&headers, peer.ip()) {
        tracing::warn!(peer = %peer.ip(), session_id = %session_id, "rejected unauthenticated web media blob request");
        return (StatusCode::UNAUTHORIZED, "authentication required").into_response();
    }
    let target = format!("{session_id}/{sha256}");
    let result: SessionBlobResult = match state
        .upstream
        .media_request(
            "session/blob",
            SessionBlobParams {
                session_id: session_id.clone(),
                sha256: sha256.clone(),
                origin: None,
            },
        )
        .await
    {
        Ok(res) => res,
        Err(err) => return media_rpc_err_response("blob", &target, &err),
    };
    let Ok(bytes) = STANDARD.decode(&result.data) else {
        tracing::warn!(endpoint = "blob", session_id = %session_id, sha256 = %sha256, "invalid base64 blob from daemon");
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
    if let Err(msg) = state.auth.verify_origin(&headers, peer.ip()) {
        tracing::warn!(peer = %peer.ip(), "rejected cross-origin artifact token request");
        return (StatusCode::FORBIDDEN, msg).into_response();
    }
    if !state.auth.is_authenticated(&headers, peer.ip()) {
        tracing::warn!(peer = %peer.ip(), "rejected unauthenticated artifact token request");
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

fn deserialize_bool_flag<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct BoolFlagVisitor;

    impl<'de> serde::de::Visitor<'de> for BoolFlagVisitor {
        type Value = bool;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a boolean or boolean query flag (1/0/true/false/yes/no/on/off)")
        }

        fn visit_bool<E>(self, v: bool) -> Result<Self::Value, E> {
            Ok(v)
        }

        fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            match v {
                0 => Ok(false),
                1 => Ok(true),
                _ => Err(E::invalid_value(serde::de::Unexpected::Unsigned(v), &self)),
            }
        }

        fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            match v {
                0 => Ok(false),
                1 => Ok(true),
                _ => Err(E::invalid_value(serde::de::Unexpected::Signed(v), &self)),
            }
        }

        fn visit_str<E>(self, v: &str) -> Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            match v.trim().to_ascii_lowercase().as_str() {
                "1" | "true" | "yes" | "on" => Ok(true),
                "0" | "false" | "no" | "off" | "" => Ok(false),
                _ => Err(E::invalid_value(serde::de::Unexpected::Str(v), &self)),
            }
        }
    }

    deserializer.deserialize_any(BoolFlagVisitor)
}

#[derive(Deserialize)]
pub struct DownloadQuery {
    #[serde(default, deserialize_with = "deserialize_bool_flag")]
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
    let tok_prefix = token_prefix(&token).to_owned();
    if !state.auth.is_authenticated(&headers, peer.ip()) {
        tracing::warn!(peer = %peer.ip(), token_prefix = %tok_prefix, "rejected unauthenticated artifact download");
        return (StatusCode::UNAUTHORIZED, "authentication required").into_response();
    }
    let Some(entry) = state.auth.consume_download_token(&token) else {
        tracing::warn!(peer = %peer.ip(), token_prefix = %tok_prefix, "invalid or expired artifact download token");
        return (StatusCode::NOT_FOUND, "download token invalid or expired").into_response();
    };

    let target = format!(
        "token:{tok_prefix} ref:{}",
        praxis_config::logging::redact_secrets(&entry.reference)
    );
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
        Err(err) => return media_rpc_err_response("artifact_download", &target, &err),
    };

    let Ok(first_bytes) = STANDARD.decode(&first.data) else {
        tracing::warn!(endpoint = "artifact_download", artifact_id = %first.id, "invalid base64 in initial artifact chunk");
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
        .filter(|s| !s.is_empty())
        .unwrap_or(&first.id);
    let disposition = content_disposition(file_name, query.inline);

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
                    tracing::warn!(
                        endpoint = "artifact_download",
                        artifact_id = %reference,
                        offset = next_offset,
                        timed_out = err.contains("timed out"),
                        error = %praxis_config::logging::redact_secrets(&err),
                        "artifact streaming chunk request failed"
                    );
                    let _ = tx.send(Err(std::io::Error::other(err.to_string()))).await;
                    return;
                }
            };
            match STANDARD.decode(&chunk.data) {
                Ok(bytes) => {
                    if !bytes.is_empty() && tx.send(Ok(bytes)).await.is_err() {
                        tracing::debug!(
                            endpoint = "artifact_download",
                            artifact_id = %reference,
                            offset = next_offset,
                            "artifact download stream closed by client"
                        );
                        return;
                    }
                }
                Err(err) => {
                    tracing::warn!(
                        endpoint = "artifact_download",
                        artifact_id = %reference,
                        offset = next_offset,
                        error = %err,
                        "artifact streaming chunk base64 decode failed"
                    );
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
        .header(header::CONTENT_SECURITY_POLICY, csp_for_mime(&mime))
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
    #[serde(default, deserialize_with = "deserialize_bool_flag")]
    pub download: bool,
}

/// `GET /api/files/raw?workspace=...&path=...` — stream workspace or owner-readable files with ETag caching.
pub async fn file_raw_handler(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(query): Query<RawFileQuery>,
) -> Response {
    let redacted_path = praxis_config::logging::redact_secrets(&query.path).into_owned();
    if !state.auth.is_authenticated(&headers, peer.ip()) {
        tracing::warn!(peer = %peer.ip(), workspace = %query.workspace, path = %redacted_path, "rejected unauthenticated raw file request");
        return (StatusCode::UNAUTHORIZED, "authentication required").into_response();
    }

    #[cfg(feature = "local")]
    if state.remote_host.is_none() {
        return serve_local_raw_file(&headers, &query, &redacted_path).await;
    }

    serve_remote_raw_file(&state, &headers, query, &redacted_path).await
}

async fn serve_remote_raw_file(
    state: &AppState,
    headers: &HeaderMap,
    query: RawFileQuery,
    redacted_path: &str,
) -> Response {
    if query.download {
        return stream_remote_file_chunks(state, &query.workspace, &query.path, true).await;
    }

    let if_revision = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .and_then(|raw| {
            let trimmed = raw.trim();
            if trimmed == "*" || trimmed.contains(',') {
                return None;
            }
            let inner = trimmed
                .strip_prefix("W/")
                .unwrap_or(trimmed)
                .trim()
                .trim_matches('"');
            (!inner.is_empty()).then(|| inner.to_owned())
        });

    let target = format!("{}:{}", query.workspace, redacted_path);
    let res: WorkspaceFileReadResult = match state
        .upstream
        .media_request(
            "workspace/fileRead",
            WorkspaceFileReadParams {
                workspace: query.workspace.clone(),
                path: query.path.clone(),
                origin: None,
                if_revision,
            },
        )
        .await
    {
        Ok(r) => r,
        Err(err) if err.to_ascii_lowercase().contains("limit") => {
            return stream_remote_file_chunks(state, &query.workspace, &query.path, false).await;
        }
        Err(err) => return media_rpc_err_response("file_raw", &target, &err),
    };

    let etag = HeaderValue::from_str(&format!("\"{}\"", res.revision))
        .unwrap_or_else(|_| HeaderValue::from_static("\"0\""));

    if res.unchanged || (!res.revision.is_empty() && if_none_match_hits(headers, &res.revision)) {
        return (StatusCode::NOT_MODIFIED, [(header::ETAG, etag)]).into_response();
    }

    let Some(b64) = res.bytes_base64 else {
        tracing::warn!(endpoint = "file_raw", workspace = %query.workspace, path = %praxis_config::logging::redact_secrets(&res.path), "missing workspace/fileRead payload from daemon");
        return (StatusCode::BAD_GATEWAY, "missing file payload").into_response();
    };
    let Ok(bytes) = STANDARD.decode(&b64) else {
        tracing::warn!(endpoint = "file_raw", workspace = %query.workspace, path = %praxis_config::logging::redact_secrets(&res.path), "invalid workspace/fileRead base64 from daemon");
        return (StatusCode::BAD_GATEWAY, "invalid file base64").into_response();
    };

    let mime = content_type_for_path(&res.path);
    let content_type = HeaderValue::from_str(&mime)
        .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));
    let csp = HeaderValue::from_static(csp_for_mime(&mime));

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
            (header::CONTENT_SECURITY_POLICY, csp),
        ],
        bytes,
    )
        .into_response()
}

async fn stream_remote_file_chunks(
    state: &AppState,
    workspace: &str,
    path: &str,
    download: bool,
) -> Response {
    let redacted_path = praxis_config::logging::redact_secrets(path);
    let target = format!("{workspace}:{redacted_path}");
    let first: WorkspaceFileReadChunkResult = match state
        .upstream
        .media_request(
            "workspace/fileReadChunk",
            WorkspaceFileReadChunkParams {
                workspace: workspace.to_owned(),
                path: path.to_owned(),
                offset: 0,
                limit: Some(REMOTE_FILE_CHUNK_BYTES),
                origin: None,
            },
        )
        .await
    {
        Ok(r) => r,
        Err(err) => return media_rpc_err_response("file_raw", &target, &err),
    };

    let Ok(first_bytes) = STANDARD.decode(&first.data) else {
        tracing::warn!(
            endpoint = "file_raw",
            workspace = %workspace,
            path = %praxis_config::logging::redact_secrets(&first.path),
            "invalid base64 in initial workspace/fileReadChunk"
        );
        return (StatusCode::BAD_GATEWAY, "invalid file base64 chunk").into_response();
    };

    let mime = content_type_for_path(&first.path);
    let upstream = Arc::clone(&state.upstream);
    let ws = workspace.to_owned();
    let req_path = path.to_owned();
    let mut next_offset = first.next_offset;
    let mut eof = first.eof;

    let (tx, rx) = tokio::sync::mpsc::channel::<std::io::Result<Vec<u8>>>(4);
    tokio::spawn(async move {
        if !first_bytes.is_empty() && tx.send(Ok(first_bytes)).await.is_err() {
            return;
        }
        while !eof {
            let chunk: WorkspaceFileReadChunkResult = match upstream
                .media_request(
                    "workspace/fileReadChunk",
                    WorkspaceFileReadChunkParams {
                        workspace: ws.clone(),
                        path: req_path.clone(),
                        offset: next_offset,
                        limit: Some(REMOTE_FILE_CHUNK_BYTES),
                        origin: None,
                    },
                )
                .await
            {
                Ok(c) => c,
                Err(err) => {
                    tracing::warn!(
                        endpoint = "file_raw",
                        workspace = %ws,
                        offset = next_offset,
                        error = %praxis_config::logging::redact_secrets(&err),
                        "workspace/fileReadChunk streaming request failed"
                    );
                    let _ = tx.send(Err(std::io::Error::other(err))).await;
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
        .header(header::CONTENT_LENGTH, first.size.to_string())
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    if download {
        let disposition = content_disposition(&first.path, false);
        builder = builder
            .header(
                header::CONTENT_DISPOSITION,
                HeaderValue::from_str(&disposition)
                    .unwrap_or_else(|_| HeaderValue::from_static("attachment")),
            )
            .header(header::CACHE_CONTROL, "private, no-store");
    } else {
        builder = builder
            .header(header::CACHE_CONTROL, "private, no-cache")
            .header(header::CONTENT_SECURITY_POLICY, csp_for_mime(&mime));
    }
    builder
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

#[cfg(feature = "local")]
async fn serve_local_raw_file(
    headers: &HeaderMap,
    query: &RawFileQuery,
    redacted_path: &str,
) -> Response {
    use std::io::SeekFrom;
    use tokio::io::{AsyncReadExt as _, AsyncSeekExt as _};

    let resolved = match resolve_owner_raw_file(&query.workspace, &query.path).await {
        Ok(p) => p,
        Err((status, msg)) => return (status, msg).into_response(),
    };

    let pre_meta = match tokio::fs::metadata(&resolved).await {
        Ok(m) => m,
        Err(err) => {
            let status = io_error_status(&err);
            return (status, format!("cannot stat {redacted_path}: {err}")).into_response();
        }
    };
    if !pre_meta.is_file() {
        return (
            StatusCode::BAD_REQUEST,
            format!("{redacted_path} is not a regular file"),
        )
            .into_response();
    }

    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.custom_flags(libc::O_NONBLOCK);
    }
    let std_file = match opts.open(&resolved) {
        Ok(f) => f,
        Err(err) => {
            let status = io_error_status(&err);
            return (status, format!("cannot read {redacted_path}: {err}")).into_response();
        }
    };
    let mut file = tokio::fs::File::from_std(std_file);
    let meta = match file.metadata().await {
        Ok(m) => m,
        Err(err) => {
            return (
                io_error_status(&err),
                format!("cannot stat {redacted_path}: {err}"),
            )
                .into_response();
        }
    };
    if !meta.is_file() {
        return (
            StatusCode::BAD_REQUEST,
            format!("{redacted_path} is not a regular file"),
        )
            .into_response();
    }

    let etag_inner = metadata_etag(&meta);
    let etag_quoted = format!("\"{etag_inner}\"");
    let etag_header =
        HeaderValue::from_str(&etag_quoted).unwrap_or_else(|_| HeaderValue::from_static("\"0\""));

    if if_none_match_hits(headers, &etag_inner) {
        return (StatusCode::NOT_MODIFIED, [(header::ETAG, etag_header)]).into_response();
    }

    let total_len = meta.len();
    let mime = content_type_for_path(&resolved.to_string_lossy());
    let content_type = HeaderValue::from_str(&mime)
        .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));
    let csp = csp_for_mime(&mime);

    let allow_range = if_range_matches(headers, &etag_inner);
    let (status, content_len, content_range) = match headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .filter(|_| allow_range)
    {
        Some(range_raw) if range_raw.trim().starts_with("bytes=") && !range_raw.contains(',') => {
            match parse_byte_range(range_raw, total_len) {
                Some((start, end)) => {
                    if let Err(err) = file.seek(SeekFrom::Start(start)).await {
                        return (
                            StatusCode::INTERNAL_SERVER_ERROR,
                            format!("cannot seek {redacted_path}: {err}"),
                        )
                            .into_response();
                    }
                    let len = end - start + 1;
                    (
                        StatusCode::PARTIAL_CONTENT,
                        len,
                        Some(format!("bytes {start}-{end}/{total_len}")),
                    )
                }
                None => {
                    return Response::builder()
                        .status(StatusCode::RANGE_NOT_SATISFIABLE)
                        .header(header::CONTENT_RANGE, format!("bytes */{total_len}"))
                        .header(header::ACCEPT_RANGES, "bytes")
                        .body(Body::empty())
                        .unwrap_or_else(|_| StatusCode::RANGE_NOT_SATISFIABLE.into_response());
                }
            }
        }
        _ => (StatusCode::OK, total_len, None),
    };

    let stream =
        futures_util::stream::try_unfold((file, content_len), |(mut file, remaining)| async move {
            if remaining == 0 {
                return Ok::<_, std::io::Error>(None);
            }
            let chunk_size = remaining.min(64 * 1024) as usize;
            let mut buf = vec![0u8; chunk_size];
            let n = file.read(&mut buf).await?;
            if n == 0 {
                return Ok(None);
            }
            buf.truncate(n);
            Ok(Some((buf, (file, remaining - n as u64))))
        });

    let mut builder = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::ETAG, etag_header)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_LENGTH, content_len.to_string())
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    if query.download {
        let disposition = content_disposition(&resolved.to_string_lossy(), false);
        builder = builder
            .header(
                header::CONTENT_DISPOSITION,
                HeaderValue::from_str(&disposition)
                    .unwrap_or_else(|_| HeaderValue::from_static("attachment")),
            )
            .header(header::CACHE_CONTROL, "private, no-store");
    } else {
        builder = builder
            .header(header::CACHE_CONTROL, "private, no-cache")
            .header(header::CONTENT_SECURITY_POLICY, csp);
    }
    if let Some(range) = content_range {
        builder = builder.header(header::CONTENT_RANGE, range);
    }
    builder
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

#[cfg(feature = "local")]
async fn resolve_owner_raw_file(
    workspace_raw: &str,
    path_raw: &str,
) -> std::result::Result<std::path::PathBuf, (StatusCode, String)> {
    use std::path::{Path, PathBuf};

    if path_raw.is_empty() || path_raw.contains('\0') {
        return Err((
            StatusCode::BAD_REQUEST,
            "file path is empty or invalid".to_owned(),
        ));
    }
    let ws_expanded = PathBuf::from(shellexpand::tilde(workspace_raw).as_ref());
    let root = tokio::fs::canonicalize(&ws_expanded)
        .await
        .map_err(|err| (StatusCode::BAD_REQUEST, format!("invalid workspace: {err}")))?;

    let file_url_decoded = parse_owner_file_url(path_raw);
    let effective_raw = file_url_decoded.as_deref().unwrap_or(path_raw);
    if effective_raw.is_empty() || effective_raw.contains('\0') {
        return Err((
            StatusCode::BAD_REQUEST,
            "file path is empty or invalid".to_owned(),
        ));
    }
    let expanded_cow = if effective_raw == "~"
        || effective_raw.starts_with("~/")
        || (cfg!(windows) && effective_raw.starts_with("~\\"))
    {
        shellexpand::tilde(effective_raw)
    } else {
        std::borrow::Cow::Borrowed(effective_raw)
    };
    let raw_path = Path::new(expanded_cow.as_ref());

    let candidate = if raw_path.is_absolute() {
        if let Ok(rel) = raw_path.strip_prefix(&root) {
            let clean = clean_owner_rel(rel)?;
            root.join(clean)
        } else {
            raw_path.to_path_buf()
        }
    } else {
        let clean = clean_owner_rel(raw_path)?;
        root.join(clean)
    };

    tokio::fs::canonicalize(&candidate).await.map_err(|err| {
        let status = io_error_status(&err);
        (status, format!("cannot open {path_raw}: {err}"))
    })
}

#[cfg(feature = "local")]
fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(feature = "local")]
fn percent_decode_utf8(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).ok()
}

#[cfg(feature = "local")]
fn parse_owner_file_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if !trimmed
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("file://"))
    {
        return None;
    }
    let parsed = url::Url::parse(trimmed).ok()?;
    let host_ok = parsed
        .host_str()
        .is_none_or(|h| h.eq_ignore_ascii_case("localhost"));
    if host_ok {
        let path = parsed.path();
        if path == "/~" {
            return Some("~".to_owned());
        }
        if let Some(rest) = path.strip_prefix("/~/") {
            let decoded = percent_decode_utf8(rest)?;
            return Some(format!("~/{decoded}"));
        }
    }
    let path = parsed.to_file_path().ok()?;
    Some(path.to_string_lossy().into_owned())
}

#[cfg(feature = "local")]
fn clean_owner_rel(
    rel: &std::path::Path,
) -> std::result::Result<std::path::PathBuf, (StatusCode, String)> {
    use std::path::{Component, PathBuf};

    let mut clean = PathBuf::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir => {
                if !clean.pop() {
                    return Err((
                        StatusCode::FORBIDDEN,
                        "file path escapes workspace".to_owned(),
                    ));
                }
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err((
                    StatusCode::FORBIDDEN,
                    "file path escapes workspace".to_owned(),
                ));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err((StatusCode::BAD_REQUEST, "file path is empty".to_owned()));
    }
    Ok(clean)
}

#[cfg(feature = "local")]
fn io_error_status(err: &std::io::Error) -> StatusCode {
    match err.kind() {
        std::io::ErrorKind::NotFound => StatusCode::NOT_FOUND,
        std::io::ErrorKind::PermissionDenied => StatusCode::FORBIDDEN,
        _ => StatusCode::BAD_GATEWAY,
    }
}

#[cfg(feature = "local")]
fn metadata_etag(meta: &std::fs::Metadata) -> String {
    use sha2::{Digest, Sha256};

    let mut h = Sha256::new();
    h.update(meta.len().to_le_bytes());
    if let Ok(mtime) = meta.modified()
        && let Ok(dur) = mtime.duration_since(std::time::UNIX_EPOCH)
    {
        h.update(dur.as_secs().to_le_bytes());
        h.update(dur.subsec_nanos().to_le_bytes());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        h.update(meta.dev().to_le_bytes());
        h.update(meta.ino().to_le_bytes());
        h.update(meta.ctime().to_le_bytes());
        h.update(meta.ctime_nsec().to_le_bytes());
    }
    let digest = h.finalize();
    digest[..12].iter().map(|b| format!("{b:02x}")).collect()
}

fn if_none_match_hits(headers: &HeaderMap, etag_inner: &str) -> bool {
    headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|raw| {
            raw.split(',').any(|item| {
                let t = item.trim();
                if t == "*" {
                    return true;
                }
                let t = t.strip_prefix("W/").unwrap_or(t).trim().trim_matches('"');
                t == etag_inner
            })
        })
}

#[cfg(feature = "local")]
fn if_range_matches(headers: &HeaderMap, etag_inner: &str) -> bool {
    let Some(raw) = headers.get(header::IF_RANGE) else {
        return true;
    };
    let Ok(s) = raw.to_str() else {
        return false;
    };
    let trimmed = s.trim();
    if trimmed.starts_with("W/") || trimmed.starts_with("w/") {
        return false;
    }
    trimmed
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .is_some_and(|v| v == etag_inner)
}

#[cfg(feature = "local")]
fn parse_byte_range(raw: &str, total_len: u64) -> Option<(u64, u64)> {
    if total_len == 0 {
        return None;
    }
    let spec = raw.trim().strip_prefix("bytes=")?.trim();
    let (start_s, end_s) = spec.split_once('-')?;
    let start_s = start_s.trim();
    let end_s = end_s.trim();
    if start_s.is_empty() {
        let suffix: u64 = end_s.parse().ok()?;
        if suffix == 0 {
            return None;
        }
        let start = total_len.saturating_sub(suffix);
        return Some((start, total_len - 1));
    }
    let start: u64 = start_s.parse().ok()?;
    if start >= total_len {
        return None;
    }
    let end = if end_s.is_empty() {
        total_len - 1
    } else {
        let parsed: u64 = end_s.parse().ok()?;
        if parsed < start {
            return None;
        }
        parsed.min(total_len - 1)
    };
    Some((start, end))
}

fn content_type_for_path(path: &str) -> String {
    let ext = std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("html" | "htm") => return "text/html; charset=utf-8".to_owned(),
        Some("css") => return "text/css; charset=utf-8".to_owned(),
        Some("json") => return "application/json; charset=utf-8".to_owned(),
        Some(
            "txt" | "log" | "md" | "markdown" | "ts" | "tsx" | "jsx" | "mts" | "cts" | "rs"
            | "toml" | "yaml" | "yml" | "sh" | "bash" | "zsh" | "py" | "go" | "c" | "h" | "cpp"
            | "hpp" | "java" | "kt" | "swift" | "rb" | "php" | "sql" | "ini" | "conf" | "env"
            | "csv",
        ) => return "text/plain; charset=utf-8".to_owned(),
        Some("pdf") => return "application/pdf".to_owned(),
        Some("webp") => return "image/webp".to_owned(),
        Some("avif") => return "image/avif".to_owned(),
        Some("svg") => return "image/svg+xml".to_owned(),
        Some("mp4") => return "video/mp4".to_owned(),
        Some("webm") => return "video/webm".to_owned(),
        Some("mov") => return "video/quicktime".to_owned(),
        Some("mkv") => return "video/x-matroska".to_owned(),
        Some("mp3") => return "audio/mpeg".to_owned(),
        Some("wav") => return "audio/wav".to_owned(),
        Some("ogg") => return "audio/ogg".to_owned(),
        Some("flac") => return "audio/flac".to_owned(),
        Some("m4a") => return "audio/mp4".to_owned(),
        Some("aac") => return "audio/aac".to_owned(),
        _ => {}
    }
    mime_guess::from_path(path)
        .first_or_octet_stream()
        .to_string()
}

fn content_disposition(path: &str, inline: bool) -> String {
    let raw_name = path
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("download.bin");
    let mut ascii_safe = String::with_capacity(raw_name.len());
    for ch in raw_name.chars() {
        if ch.is_ascii() && !ch.is_ascii_control() && ch != '"' && ch != '\\' && ch != ';' {
            ascii_safe.push(ch);
        } else {
            ascii_safe.push('_');
        }
    }
    if ascii_safe.trim().is_empty() {
        ascii_safe = "download.bin".to_owned();
    }
    let mut pct_encoded = String::with_capacity(raw_name.len() * 3);
    for &b in raw_name.as_bytes() {
        if b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'!' | b'#' | b'$' | b'&' | b'+' | b'-' | b'.' | b'^' | b'_' | b'`' | b'|' | b'~'
            )
        {
            pct_encoded.push(b as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(&mut pct_encoded, "%{b:02X}");
        }
    }
    let kind = if inline { "inline" } else { "attachment" };
    format!("{kind}; filename=\"{ascii_safe}\"; filename*=UTF-8''{pct_encoded}")
}

fn csp_for_mime(mime: &str) -> &'static str {
    let base = mime.split(';').next().unwrap_or(mime).trim();
    if base.eq_ignore_ascii_case("text/html")
        || base.eq_ignore_ascii_case("application/xhtml+xml")
        || base.eq_ignore_ascii_case("image/svg+xml")
        || base.eq_ignore_ascii_case("application/xml")
        || base.eq_ignore_ascii_case("text/xml")
    {
        SANDBOX_CSP
    } else {
        MEDIA_CSP
    }
}

fn token_prefix(token: &str) -> &str {
    match token.char_indices().nth(6) {
        Some((idx, _)) => &token[..idx],
        None => token,
    }
}

fn media_rpc_err_response(endpoint: &str, target: &str, msg: &str) -> Response {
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
    let redacted_target = praxis_config::logging::redact_secrets(target);
    let redacted_err = praxis_config::logging::redact_secrets(msg);
    if lower.contains("timed out") {
        tracing::warn!(
            endpoint,
            target = %redacted_target,
            timeout_secs = 30,
            error = %redacted_err,
            "web media RPC request timed out"
        );
    } else if status == StatusCode::BAD_GATEWAY {
        tracing::warn!(
            endpoint,
            target = %redacted_target,
            error = %redacted_err,
            "web media endpoint returned 502 bad gateway"
        );
    } else {
        tracing::debug!(
            endpoint,
            target = %redacted_target,
            status = status.as_u16(),
            error = %redacted_err,
            "web media request rejected"
        );
    }
    (status, msg.to_owned()).into_response()
}

const UPLOAD_CHUNK_BYTES: usize = 256 * 1024;
const MAX_UPLOAD_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Deserialize)]
pub struct UploadQuery {
    pub session_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub upload_id: Option<String>,
    #[serde(default)]
    pub offset: Option<u64>,
}

#[derive(Deserialize)]
pub struct UploadStatusQuery {
    pub session_id: String,
    pub upload_id: String,
    #[serde(default)]
    pub name: String,
}

#[derive(Serialize)]
pub struct UploadResponse {
    pub path: String,
    pub name: String,
    pub size: u64,
    pub mime: String,
}

fn is_valid_upload_id(segment: &str) -> bool {
    !segment.is_empty()
        && segment.len() <= 64
        && segment
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn random_upload_id() -> String {
    use rand::Rng;
    let mut bytes = [0u8; 8];
    rand::rng().fill_bytes(&mut bytes);
    let mut out = String::with_capacity(16);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// `GET /api/uploads/status?session_id=...&upload_id=...&name=...` — query resumable upload progress.
pub async fn upload_status_handler(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(query): Query<UploadStatusQuery>,
) -> Response {
    if !state.auth.is_authenticated(&headers, peer.ip()) {
        tracing::warn!(peer = %peer.ip(), "rejected unauthenticated upload status request");
        return (StatusCode::UNAUTHORIZED, "authentication required").into_response();
    }
    let session_id = query.session_id.trim();
    if session_id.is_empty() || !is_valid_upload_id(session_id) {
        return (StatusCode::BAD_REQUEST, "invalid session_id").into_response();
    }
    let upload_id = query.upload_id.trim();
    if !is_valid_upload_id(upload_id) {
        return (StatusCode::BAD_REQUEST, "invalid upload_id").into_response();
    }
    let raw_name = if query.name.trim().is_empty() {
        "upload.bin".to_owned()
    } else {
        query.name.trim().to_owned()
    };
    let target = format!("{session_id}/{upload_id}/{raw_name}");
    let res: SessionUploadStatusResult = match state
        .upstream
        .media_request(
            "session/uploadStatus",
            SessionUploadStatusParams {
                session_id: session_id.to_owned(),
                upload_id: upload_id.to_owned(),
                name: raw_name,
                origin: None,
            },
        )
        .await
    {
        Ok(res) => res,
        Err(err) => return media_rpc_err_response("upload_status", &target, &err),
    };
    Json(res).into_response()
}

/// `POST /api/uploads?session_id=...&name=...` — stream raw file bytes into the
/// daemon host's temporary uploads folder via `session/uploadWrite`.
pub async fn upload_handler(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(query): Query<UploadQuery>,
    body: Body,
) -> Response {
    use futures_util::StreamExt;

    if let Err(msg) = state.auth.verify_origin(&headers, peer.ip()) {
        tracing::warn!(peer = %peer.ip(), "rejected cross-origin file upload");
        return (StatusCode::FORBIDDEN, msg).into_response();
    }
    if !state.auth.is_authenticated(&headers, peer.ip()) {
        tracing::warn!(peer = %peer.ip(), "rejected unauthenticated file upload");
        return (StatusCode::UNAUTHORIZED, "authentication required").into_response();
    }
    let session_id = query.session_id.trim();
    if session_id.is_empty() {
        return (StatusCode::BAD_REQUEST, "session_id is required").into_response();
    }
    let upload_id = match query.upload_id.as_deref() {
        Some(raw) => {
            if !is_valid_upload_id(raw) {
                return (StatusCode::BAD_REQUEST, "invalid upload_id").into_response();
            }
            raw.to_owned()
        }
        None => random_upload_id(),
    };
    let start_offset = query.offset.unwrap_or(0);
    if start_offset > MAX_UPLOAD_BYTES {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("file exceeds maximum upload size ({MAX_UPLOAD_BYTES} bytes)"),
        )
            .into_response();
    }
    if let Some(len) = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
        && start_offset
            .checked_add(len)
            .is_none_or(|end| end > MAX_UPLOAD_BYTES)
    {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("file exceeds maximum upload size ({MAX_UPLOAD_BYTES} bytes)"),
        )
            .into_response();
    }

    let raw_name = if query.name.trim().is_empty() {
        "upload.bin".to_owned()
    } else {
        query.name.trim().to_owned()
    };
    let target = format!("{session_id}/{raw_name}");

    let mut stream = body.into_data_stream();
    let mut buf: Vec<u8> = Vec::with_capacity(UPLOAD_CHUNK_BYTES);
    let mut offset: u64 = start_offset;
    let mut total_read: u64 = 0;
    let mut last_result: Option<SessionUploadWriteResult> = None;

    while let Some(next) = stream.next().await {
        let chunk = match next {
            Ok(c) => c,
            Err(err) => {
                tracing::warn!(
                    endpoint = "upload",
                    target = %praxis_config::logging::redact_secrets(&target),
                    error = %err,
                    "failed reading upload body stream"
                );
                return (StatusCode::BAD_REQUEST, format!("upload read error: {err}"))
                    .into_response();
            }
        };
        if chunk.is_empty() {
            continue;
        }
        total_read = total_read.saturating_add(chunk.len() as u64);
        if start_offset
            .checked_add(total_read)
            .is_none_or(|end| end > MAX_UPLOAD_BYTES)
        {
            return (
                StatusCode::PAYLOAD_TOO_LARGE,
                format!("file exceeds maximum upload size ({MAX_UPLOAD_BYTES} bytes)"),
            )
                .into_response();
        }
        let mut slice: &[u8] = &chunk;
        while !slice.is_empty() {
            let take = (UPLOAD_CHUNK_BYTES - buf.len()).min(slice.len());
            buf.extend_from_slice(&slice[..take]);
            slice = &slice[take..];
            if buf.len() == UPLOAD_CHUNK_BYTES {
                let res: SessionUploadWriteResult = match state
                    .upstream
                    .media_request(
                        "session/uploadWrite",
                        SessionUploadWriteParams {
                            session_id: session_id.to_owned(),
                            upload_id: upload_id.clone(),
                            name: raw_name.clone(),
                            offset,
                            data: STANDARD.encode(&buf),
                            origin: None,
                        },
                    )
                    .await
                {
                    Ok(res) => res,
                    Err(err) => return media_rpc_err_response("upload", &target, &err),
                };
                offset += buf.len() as u64;
                buf.clear();
                last_result = Some(res);
            }
        }
    }

    if !buf.is_empty() || last_result.is_none() {
        let res: SessionUploadWriteResult = match state
            .upstream
            .media_request(
                "session/uploadWrite",
                SessionUploadWriteParams {
                    session_id: session_id.to_owned(),
                    upload_id: upload_id.clone(),
                    name: raw_name.clone(),
                    offset,
                    data: STANDARD.encode(&buf),
                    origin: None,
                },
            )
            .await
        {
            Ok(res) => res,
            Err(err) => return media_rpc_err_response("upload", &target, &err),
        };
        last_result = Some(res);
    }

    let final_res = last_result.expect("at least one uploadWrite call runs");
    let header_mime = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.split(';').next().unwrap_or("").trim())
        .filter(|s| !s.is_empty() && *s != "application/octet-stream")
        .map(str::to_owned);
    let mime = header_mime.unwrap_or_else(|| content_type_for_path(&final_res.name).to_owned());

    Json(UploadResponse {
        path: final_res.path,
        name: final_res.name,
        size: final_res.size,
        mime,
    })
    .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_type_and_csp_align_for_html_and_media() {
        assert_eq!(
            content_type_for_path("index.html"),
            "text/html; charset=utf-8"
        );
        assert_eq!(content_type_for_path("app.ts"), "text/plain; charset=utf-8");
        assert_eq!(content_type_for_path("doc.pdf"), "application/pdf");
        assert_eq!(content_type_for_path("clip.mp4"), "video/mp4");

        let html_csp = csp_for_mime("text/html; charset=utf-8");
        assert!(html_csp.contains("allow-scripts"));
        assert!(html_csp.contains("allow-downloads"));
        assert!(!html_csp.contains("allow-popups"));
        assert!(!html_csp.contains("allow-same-origin"));

        let pdf_csp = csp_for_mime("application/pdf");
        assert!(!pdf_csp.contains("sandbox"));
    }

    #[cfg(feature = "local")]
    #[test]
    fn parse_byte_range_handles_full_open_suffix_and_invalid() {
        assert_eq!(parse_byte_range("bytes=0-9", 100), Some((0, 9)));
        assert_eq!(parse_byte_range("bytes=90-", 100), Some((90, 99)));
        assert_eq!(parse_byte_range("bytes=-10", 100), Some((90, 99)));
        assert_eq!(parse_byte_range("bytes=50-999", 100), Some((50, 99)));
        assert_eq!(parse_byte_range("bytes=100-", 100), None);
        assert_eq!(parse_byte_range("bytes=10-5", 100), None);
        assert_eq!(parse_byte_range("bytes=0-0", 0), None);
    }

    #[cfg(all(feature = "local", unix))]
    #[tokio::test]
    async fn resolve_owner_raw_file_allows_symlinks_and_external_abs_but_blocks_escape() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        let ext = dir.path().join("ext");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&ext).unwrap();
        std::fs::write(ext.join("log.txt"), "hi").unwrap();
        std::os::unix::fs::symlink(ext.join("log.txt"), ws.join("link.txt")).unwrap();

        let resolved_link = resolve_owner_raw_file(&ws.display().to_string(), "link.txt")
            .await
            .unwrap();
        assert_eq!(resolved_link, ext.join("log.txt").canonicalize().unwrap());

        let resolved_abs = resolve_owner_raw_file(
            &ws.display().to_string(),
            ext.join("log.txt").to_str().unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(resolved_abs, ext.join("log.txt").canonicalize().unwrap());

        let file_url = format!("file://{}#L3", ext.join("log.txt").display());
        let resolved_url = resolve_owner_raw_file(&ws.display().to_string(), &file_url)
            .await
            .unwrap();
        assert_eq!(resolved_url, ext.join("log.txt").canonicalize().unwrap());

        assert_eq!(
            parse_owner_file_url("FILE:///~/docs/my%20note.md#L10-L20").as_deref(),
            Some("~/docs/my note.md")
        );
        assert_eq!(
            parse_owner_file_url("file://localhost/~/docs/%E4%B8%AD%E6%96%87.md?raw=1#L5")
                .as_deref(),
            Some("~/docs/中文.md")
        );
        assert_eq!(parse_owner_file_url("FILE:///~#L1").as_deref(), Some("~"));
        let spaced = ext.join("my note.md");
        std::fs::write(&spaced, "note").unwrap();
        let spaced_url = format!(
            "FILE://{}#L10-L20",
            spaced.display().to_string().replace(' ', "%20")
        );
        let resolved_spaced = resolve_owner_raw_file(&ws.display().to_string(), &spaced_url)
            .await
            .unwrap();
        assert_eq!(resolved_spaced, spaced.canonicalize().unwrap());

        let err = resolve_owner_raw_file(&ws.display().to_string(), "../ext/log.txt")
            .await
            .unwrap_err();
        assert_eq!(err.0, StatusCode::FORBIDDEN);
    }

    #[test]
    fn if_none_match_hits_supports_weak_and_multi_value_etags() {
        let mut h = HeaderMap::new();
        h.insert(
            header::IF_NONE_MATCH,
            HeaderValue::from_static(r#""other", W/"abc123""#),
        );
        assert!(if_none_match_hits(&h, "abc123"));
        assert!(!if_none_match_hits(&h, "zzz"));

        let mut wildcard = HeaderMap::new();
        wildcard.insert(header::IF_NONE_MATCH, HeaderValue::from_static("*"));
        assert!(if_none_match_hits(&wildcard, "anything"));
    }

    #[cfg(feature = "local")]
    #[tokio::test]
    async fn serve_local_raw_file_honors_if_range_and_falls_back_to_200_on_mismatch() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let file_path = ws.join("sample.txt");
        std::fs::write(&file_path, b"0123456789").unwrap();
        let etag_inner = metadata_etag(&std::fs::metadata(&file_path).unwrap());

        let query = RawFileQuery {
            workspace: ws.display().to_string(),
            path: "sample.txt".to_owned(),
            download: false,
        };

        let mut matching = HeaderMap::new();
        matching.insert(header::RANGE, HeaderValue::from_static("bytes=0-3"));
        matching.insert(
            header::IF_RANGE,
            HeaderValue::from_str(&format!("\"{etag_inner}\"")).unwrap(),
        );
        let resp_match = serve_local_raw_file(&matching, &query, "sample.txt").await;
        assert_eq!(resp_match.status(), StatusCode::PARTIAL_CONTENT);
        let body_match = axum::body::to_bytes(resp_match.into_body(), 64)
            .await
            .unwrap();
        assert_eq!(&body_match[..], b"0123");

        let mut mismatched = HeaderMap::new();
        mismatched.insert(header::RANGE, HeaderValue::from_static("bytes=0-3"));
        mismatched.insert(header::IF_RANGE, HeaderValue::from_static("\"stale\""));
        let resp_mismatch = serve_local_raw_file(&mismatched, &query, "sample.txt").await;
        assert_eq!(resp_mismatch.status(), StatusCode::OK);
        let body_mismatch = axum::body::to_bytes(resp_mismatch.into_body(), 64)
            .await
            .unwrap();
        assert_eq!(&body_mismatch[..], b"0123456789");

        let mut weak = HeaderMap::new();
        weak.insert(header::RANGE, HeaderValue::from_static("bytes=0-3"));
        weak.insert(
            header::IF_RANGE,
            HeaderValue::from_str(&format!("W/\"{etag_inner}\"")).unwrap(),
        );
        let resp_weak = serve_local_raw_file(&weak, &query, "sample.txt").await;
        assert_eq!(resp_weak.status(), StatusCode::OK);
    }

    #[test]
    fn query_bool_flags_accept_numeric_and_text_booleans() {
        let uri = |q: &str| {
            format!("http://localhost/test?{q}")
                .parse::<axum::http::Uri>()
                .unwrap()
        };
        let d1: Query<DownloadQuery> = Query::try_from_uri(&uri("inline=1")).unwrap();
        assert!(d1.inline);
        let d0: Query<DownloadQuery> = Query::try_from_uri(&uri("inline=0")).unwrap();
        assert!(!d0.inline);
        let dt: Query<DownloadQuery> = Query::try_from_uri(&uri("inline=TRUE")).unwrap();
        assert!(dt.inline);
        let d_empty: Query<DownloadQuery> = Query::try_from_uri(&uri("")).unwrap();
        assert!(!d_empty.inline);

        let r1: Query<RawFileQuery> =
            Query::try_from_uri(&uri("workspace=/ws&path=a.txt&download=1")).unwrap();
        assert!(r1.download);
        let rt: Query<RawFileQuery> =
            Query::try_from_uri(&uri("workspace=/ws&path=a.txt&download=true")).unwrap();
        assert!(rt.download);
        let r0: Query<RawFileQuery> =
            Query::try_from_uri(&uri("workspace=/ws&path=a.txt&download=0")).unwrap();
        assert!(!r0.download);
        assert!(
            Query::<RawFileQuery>::try_from_uri(&uri("workspace=/ws&path=a.txt&download=maybe"))
                .is_err()
        );
    }

    #[test]
    fn content_disposition_encodes_non_ascii_with_inline_and_attachment() {
        let inline = content_disposition("目录/测试报告 (final).pdf", true);
        assert_eq!(
            inline,
            "inline; filename=\"____ (final).pdf\"; filename*=UTF-8''%E6%B5%8B%E8%AF%95%E6%8A%A5%E5%91%8A%20%28final%29.pdf"
        );
        assert!(HeaderValue::from_str(&inline).is_ok());

        let attachment = content_disposition("中文.txt", false);
        assert_eq!(
            attachment,
            "attachment; filename=\"__.txt\"; filename*=UTF-8''%E4%B8%AD%E6%96%87.txt"
        );
        assert!(HeaderValue::from_str(&attachment).is_ok());
    }
}
