//! 1:1 WebSocket <-> Daemon NDJSON JSON-RPC 2.0 relay.

use super::AppState;
use axum::{
    extract::{
        ConnectInfo, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::{
    net::SocketAddr,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader},
    sync::mpsc,
};

const MAX_WS_MESSAGE_BYTES: usize = 16 * 1024 * 1024;
const OUTBOUND_QUEUE_CAP: usize = 4096;
const MAX_STDERR_BYTES: usize = 4096;
const STDERR_FLUSH_TIMEOUT: Duration = Duration::from_millis(200);
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(20);
const HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(60);

pub async fn ws_handler(
    ws: WebSocketUpgrade,
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    if let Err(msg) = state.auth.verify_origin(&headers, peer.ip()) {
        tracing::warn!(peer = %peer.ip(), reason = "cross_origin", "rejected web WebSocket handshake");
        return (StatusCode::FORBIDDEN, msg).into_response();
    }
    if !state.auth.is_authenticated(&headers, peer.ip()) {
        tracing::warn!(peer = %peer.ip(), reason = "unauthenticated", "rejected unauthenticated web WebSocket upgrade");
        return (StatusCode::UNAUTHORIZED, "authentication required").into_response();
    }
    ws.max_message_size(MAX_WS_MESSAGE_BYTES)
        .max_frame_size(MAX_WS_MESSAGE_BYTES)
        .on_upgrade(move |socket| handle_socket(socket, state, peer))
}

async fn handle_socket(socket: WebSocket, state: Arc<AppState>, peer: SocketAddr) {
    let mut shutdown = state.shutdown.clone();
    if *shutdown.borrow_and_update() {
        let mut socket = socket;
        let _ = socket.close().await;
        return;
    }
    let upstream = tokio::select! {
        res = state.upstream.open_raw_stream() => match res {
            Ok(u) => u,
            Err(err) => {
                tracing::warn!(peer = %peer.ip(), error = %err, "web ws failed to open upstream daemon stream");
                let mut socket = socket;
                let _ = socket.send(failed_rpc_frame(&err)).await;
                let _ = socket.close().await;
                return;
            }
        },
        () = wait_shutdown(&mut shutdown) => {
            tracing::debug!(peer = %peer.ip(), "web ws cancelled before upstream connected");
            let mut socket = socket;
            let _ = socket.close().await;
            return;
        }
    };
    tracing::debug!(peer = %peer.ip(), "web ws connected");

    let (mut ws_tx, mut ws_rx) = socket.split();
    let (out_tx, mut out_rx) = mpsc::channel::<Message>(OUTBOUND_QUEUE_CAP);

    let writer_peer = peer.ip();
    let writer_task = tokio::spawn(async move {
        while let Some(msg) = out_rx.recv().await {
            if let Err(err) = ws_tx.send(msg).await {
                tracing::debug!(peer = %writer_peer, error = %err, "web ws outbound send failed");
                break;
            }
        }
        let _ = ws_tx.close().await;
    });

    let mut upstream_writer = upstream.writer;
    let upstream_reader = upstream.reader;
    let stderr_task = upstream
        .stderr
        .map(|stderr| tokio::spawn(read_stderr_capped(stderr)));
    let _child_guard = upstream._child;

    // Task 1: Upstream NDJSON -> Browser WS.
    let out_tx_up = out_tx.clone();
    let mut from_upstream = tokio::spawn(forward_upstream(upstream_reader, out_tx_up));

    // Task 2: Browser WS -> Upstream NDJSON + Ping/Pong liveness.
    let allow_stop = state.allow_daemon_stop;
    let surface_url = state.remote_host.is_none().then(|| state.local_url.clone());
    let out_tx_in = out_tx.clone();
    let browser_peer = peer.ip();
    let mut from_browser = tokio::spawn(async move {
        let mut heartbeat = tokio::time::interval(HEARTBEAT_INTERVAL);
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut last_activity = Instant::now();
        let mut write_buf = Vec::with_capacity(1024);

        loop {
            tokio::select! {
                _ = heartbeat.tick() => {
                    if last_activity.elapsed() > HEARTBEAT_TIMEOUT {
                        tracing::debug!(peer = %browser_peer, "closing idle web ws after heartbeat timeout");
                        break;
                    }
                    match out_tx_in.try_send(Message::Ping(Vec::new().into())) {
                        Ok(()) | Err(mpsc::error::TrySendError::Full(_)) => {}
                        Err(mpsc::error::TrySendError::Closed(_)) => {
                            tracing::debug!(peer = %browser_peer, "web ws outbound channel closed during heartbeat");
                            break;
                        }
                    }
                }
                maybe_msg = ws_rx.next() => {
                    let msg = match maybe_msg {
                        Some(Ok(msg)) => msg,
                        Some(Err(err)) => {
                            tracing::warn!(peer = %browser_peer, error = %err, "web ws receive error");
                            break;
                        }
                        None => {
                            tracing::debug!(peer = %browser_peer, "web ws client stream ended");
                            break;
                        }
                    };
                    last_activity = Instant::now();
                    match msg {
                        Message::Text(text) => {
                            let line = match sanitize_client_frame(
                                &text,
                                allow_stop,
                                surface_url.as_deref(),
                            ) {
                                SanitizedFrame::Forward(serialized) => serialized,
                                SanitizedFrame::Reject(err_frame) => {
                                    if out_tx_in.send(Message::Text(err_frame.into())).await.is_err() {
                                        break;
                                    }
                                    continue;
                                }
                                SanitizedFrame::Ignore => continue,
                            };
                            write_buf.clear();
                            write_buf.extend_from_slice(line.as_bytes());
                            write_buf.push(b'\n');
                            if let Err(err) = upstream_writer.write_all(&write_buf).await {
                                tracing::warn!(peer = %browser_peer, error = %err, "web ws upstream write failed");
                                break;
                            }
                            if let Err(err) = upstream_writer.flush().await {
                                tracing::warn!(peer = %browser_peer, error = %err, "web ws upstream flush failed");
                                break;
                            }
                        }
                        Message::Pong(_) => {}
                        Message::Ping(payload) => {
                            let _ = out_tx_in.try_send(Message::Pong(payload));
                        }
                        Message::Close(frame) => {
                            tracing::debug!(peer = %browser_peer, close_code = ?frame.as_ref().map(|f| f.code), "web ws client closed connection");
                            break;
                        }
                        Message::Binary(_) => {
                            tracing::debug!(peer = %browser_peer, "rejected binary web ws frame");
                            // JSON-RPC 2.0 frames must be UTF-8 text; binary uploads use HTTP.
                            let err = json!({
                                "jsonrpc": "2.0",
                                "id": null,
                                "error": {
                                    "code": -32600,
                                    "message": "binary WebSocket frames are not supported; send JSON-RPC text"
                                }
                            });
                            let _ = out_tx_in.send(Message::Text(err.to_string().into())).await;
                        }
                    }
                }
            }
        }
        let _ = upstream_writer.shutdown().await;
    });

    let mut premature_exit: Option<Option<String>> = None;
    tokio::select! {
        res = &mut from_upstream => {
            from_browser.abort();
            let _ = from_browser.await;
            match res {
                Ok((true, read_err)) => premature_exit = Some(read_err),
                Ok((false, Some(err))) => {
                    tracing::warn!(peer = %peer.ip(), error = %err, "web ws upstream stream failed");
                }
                Ok((false, None)) => {
                    tracing::debug!(peer = %peer.ip(), "web ws upstream stream closed");
                }
                Err(err) => {
                    tracing::warn!(peer = %peer.ip(), error = %err, "web ws upstream forward task failed");
                }
            }
        }
        _ = &mut from_browser => {
            tracing::debug!(peer = %peer.ip(), "web ws browser task ended; closing upstream");
            from_upstream.abort();
            let _ = from_upstream.await;
        }
        () = wait_shutdown(&mut shutdown) => {
            tracing::debug!(peer = %peer.ip(), "web ws closing on server shutdown");
            from_browser.abort();
            from_upstream.abort();
            let _ = from_browser.await;
            let _ = from_upstream.await;
        }
    }

    if let Some(read_err) = premature_exit {
        let stderr_summary = collect_stderr_summary(stderr_task).await;
        let msg = format_early_eof_message(&stderr_summary, read_err.as_deref());
        tracing::warn!(
            stderr = %stderr_summary,
            read_error = ?read_err,
            "web ws upstream stream ended before receiving any JSON-RPC frame"
        );
        let _ = out_tx.send(failed_rpc_frame(&msg)).await;
    } else if let Some(task) = stderr_task {
        task.abort();
    }

    drop(out_tx);
    let _ = writer_task.await;
}

async fn wait_shutdown(shutdown: &mut tokio::sync::watch::Receiver<bool>) {
    if *shutdown.borrow_and_update() {
        return;
    }
    while shutdown.changed().await.is_ok() {
        if *shutdown.borrow_and_update() {
            return;
        }
    }
    std::future::pending::<()>().await;
}

fn failed_rpc_frame(message: &str) -> Message {
    Message::Text(
        json!({
            "jsonrpc": "2.0",
            "id": null,
            "error": {
                "code": -32000,
                "message": message,
                "data": { "code": "failed" }
            }
        })
        .to_string()
        .into(),
    )
}

async fn forward_upstream<R: AsyncRead + Unpin>(
    upstream_reader: R,
    out_tx_up: mpsc::Sender<Message>,
) -> (bool, Option<String>) {
    let mut lines = BufReader::new(upstream_reader);
    let mut buf = String::new();
    let mut started = false;
    let mut read_err = None;
    loop {
        buf.clear();
        match lines.read_line(&mut buf).await {
            Ok(0) => break,
            Err(err) => {
                read_err = Some(err.to_string());
                break;
            }
            Ok(_) => {}
        }
        let trimmed = buf.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            continue;
        }
        let frame = if !started {
            let Some(pos) = trimmed.find("{\"jsonrpc\"") else {
                continue;
            };
            started = true;
            &trimmed[pos..]
        } else {
            trimmed
        };
        if out_tx_up
            .send(Message::Text(frame.to_owned().into()))
            .await
            .is_err()
        {
            tracing::debug!("web ws outbound queue closed while forwarding upstream frame");
            break;
        }
    }
    (!started, read_err)
}

async fn read_stderr_capped<R: AsyncRead + Unpin>(mut stderr: R) -> String {
    let mut captured = Vec::with_capacity(512);
    let mut chunk = [0u8; 1024];
    loop {
        match stderr.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let remaining = MAX_STDERR_BYTES.saturating_sub(captured.len());
                if remaining > 0 {
                    captured.extend_from_slice(&chunk[..n.min(remaining)]);
                }
            }
        }
    }
    String::from_utf8_lossy(&captured).trim().to_owned()
}

async fn collect_stderr_summary(stderr_task: Option<tokio::task::JoinHandle<String>>) -> String {
    let Some(mut task) = stderr_task else {
        return String::new();
    };
    match tokio::time::timeout(STDERR_FLUSH_TIMEOUT, &mut task).await {
        Ok(Ok(summary)) => summary,
        Ok(Err(_)) => String::new(),
        Err(_) => {
            task.abort();
            String::new()
        }
    }
}

fn format_early_eof_message(stderr_summary: &str, read_err: Option<&str>) -> String {
    if !stderr_summary.is_empty() {
        format!("upstream stream closed before handshake: {stderr_summary}")
    } else if let Some(err) = read_err {
        format!("upstream stream failed before handshake: {err}")
    } else {
        "upstream stream closed before handshake (EOF)".to_owned()
    }
}

enum SanitizedFrame {
    Forward(String),
    Reject(String),
    Ignore,
}

/// Sanitize an incoming browser JSON-RPC frame before sending it to the Daemon:
/// 1. Require a single valid JSON object (never forward raw text or arrays that could smuggle NDJSON newlines).
/// 2. Strip any client-supplied `params.origin` (owner gateway enforces owner identity).
/// 3. Block `daemon/stop` unless `--allow-daemon-stop` was explicitly enabled.
/// 4. Normalize `initialize` client metadata to `praxis-web` and inject `params.surface`.
fn sanitize_client_frame(
    raw: &str,
    allow_daemon_stop: bool,
    surface_url: Option<&str>,
) -> SanitizedFrame {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return SanitizedFrame::Ignore;
    }
    let mut value = match serde_json::from_str::<Value>(trimmed) {
        Ok(val) => val,
        Err(err) => {
            tracing::debug!(error = %err, "rejected non-JSON web ws frame");
            let err = json!({
                "jsonrpc": "2.0",
                "id": null,
                "error": {
                    "code": -32700,
                    "message": "parse error: expected a single JSON-RPC object per WebSocket frame"
                }
            });
            return SanitizedFrame::Reject(err.to_string());
        }
    };
    let Some(obj) = value.as_object_mut() else {
        tracing::debug!("rejected non-object web ws JSON-RPC frame");
        let err = json!({
            "jsonrpc": "2.0",
            "id": null,
            "error": {
                "code": -32600,
                "message": "invalid request: batch arrays and non-object frames are not allowed"
            }
        });
        return SanitizedFrame::Reject(err.to_string());
    };

    let method = obj
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();

    if method == "daemon/stop" && !allow_daemon_stop {
        tracing::warn!(
            method = "daemon/stop",
            "rejected disallowed RPC method on web ws"
        );
        let id = obj.get("id").cloned().unwrap_or(Value::Null);
        let err = json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {
                "code": -32000,
                "message": "daemon/stop is disabled on praxis web (restart with --allow-daemon-stop to enable)",
                "data": { "code": "denied" }
            }
        });
        return SanitizedFrame::Reject(err.to_string());
    }

    if let Some(params) = obj.get_mut("params").and_then(Value::as_object_mut) {
        // Owner gateway never lets the browser forge or inject `origin`.
        params.remove("origin");
        if method == "initialize" {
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

    match serde_json::to_string(&value) {
        Ok(s) => SanitizedFrame::Forward(s),
        Err(_) => {
            let err = json!({
                "jsonrpc": "2.0",
                "id": null,
                "error": { "code": -32603, "message": "failed to serialize sanitized request" }
            });
            SanitizedFrame::Reject(err.to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn read_stderr_capped_truncates_at_4kib_and_drains() {
        let (mut writer, reader) = tokio::io::duplex(8192);
        let task = tokio::spawn(read_stderr_capped(reader));
        let payload = vec![b'x'; MAX_STDERR_BYTES + 2048];
        writer.write_all(&payload).await.unwrap();
        drop(writer);
        let captured = task.await.unwrap();
        assert_eq!(captured.len(), MAX_STDERR_BYTES);
    }

    #[tokio::test]
    async fn forward_upstream_reports_premature_eof_with_stderr_diagnostic() {
        let (stdout_tx, stdout_rx) = tokio::io::duplex(256);
        let (mut stderr_tx, stderr_rx) = tokio::io::duplex(256);
        let (out_tx, mut out_rx) = mpsc::channel(4);

        let stderr_task = tokio::spawn(read_stderr_capped(stderr_rx));
        stderr_tx
            .write_all(b"Permission denied (publickey).\n")
            .await
            .unwrap();
        drop(stderr_tx);
        drop(stdout_tx);

        let (premature, read_err) = forward_upstream(stdout_rx, out_tx.clone()).await;
        assert!(premature);
        let summary = collect_stderr_summary(Some(stderr_task)).await;
        let msg = format_early_eof_message(&summary, read_err.as_deref());
        let _ = out_tx.send(failed_rpc_frame(&msg)).await;
        drop(out_tx);

        let Some(Message::Text(text)) = out_rx.recv().await else {
            panic!("expected diagnostic JSON-RPC text frame");
        };
        let frame: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(frame["error"]["code"], -32000);
        assert_eq!(frame["error"]["data"]["code"], "failed");
        assert!(
            frame["error"]["message"]
                .as_str()
                .unwrap()
                .contains("Permission denied (publickey)")
        );
    }
}
