//! HTTP, SSE, and WebSocket reverse proxy for daemon-forwarded local ports (`/api/ports/{id}/*`).
//!
//! Compiles under `#[cfg(feature = "web")]` with or without `feature = "local"`:
//! - Local mode connects directly to `127.0.0.1:<port>` after resolving the forward via `ports/get`.
//! - Remote SSH mode (or `--no-default-features --features web`) bridges `ports/tunnel`,
//!   `ports/tunnelWrite`, and `ports/tunnelClose` through a `tokio::io::duplex` stream.

use super::AppState;
use axum::{
    Json,
    body::{Body, Bytes, to_bytes},
    extract::{
        ConnectInfo, FromRequestParts, Path as AxumPath, Request, State,
        ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use futures_util::{SinkExt, StreamExt, stream};
use praxis_client::client::RpcClientError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    net::{Ipv4Addr, SocketAddr, SocketAddrV4},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpListener,
    sync::mpsc,
    task::JoinHandle,
};

const MAX_REQUEST_BODY_BYTES: usize = 16 * 1024 * 1024;
const MAX_RESPONSE_HEAD_BYTES: usize = 64 * 1024;
const MAX_WS_MESSAGE_BYTES: usize = 16 * 1024 * 1024;
const MAX_LOCAL_FORWARDS: usize = 32;
const UPSTREAM_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const UPSTREAM_HEAD_TIMEOUT: Duration = Duration::from_secs(30);
const REMOTE_DUPLEX_CAPACITY: usize = 128 * 1024;
const REMOTE_WRITE_CHUNK: usize = 64 * 1024;
const STREAM_CHUNK_SIZE: usize = 32 * 1024;
const WS_GUID: &[u8] = b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

trait AsyncReadWrite: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> AsyncReadWrite for T {}

#[derive(Clone, Serialize)]
struct PortsGetParams<'a> {
    id: &'a str,
}

#[derive(Deserialize)]
struct ForwardedPortInfo {
    id: String,
    port: u16,
    #[serde(default)]
    label: Option<String>,
}

/// Snapshot of a client-side loopback TCP listener (`127.0.0.1:<local_port>`)
/// forwarding raw TCP connections to a daemon-registered port.
#[derive(Debug, Clone, Serialize)]
pub struct LocalPortBindingInfo {
    pub port_id: String,
    pub remote_port: u16,
    pub local_port: u16,
    pub local_addr: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub active_connections: usize,
    pub total_connections: u64,
}

#[derive(Deserialize)]
pub struct BindLocalPortRequest {
    pub port_id: String,
    #[serde(default)]
    pub local_port: Option<u16>,
    #[serde(default)]
    pub fallback_ephemeral: bool,
}

struct LocalPortEntry {
    port_id: String,
    remote_port: u16,
    local_port: u16,
    label: Option<String>,
    active_connections: Arc<AtomicUsize>,
    total_connections: Arc<AtomicU64>,
    task: JoinHandle<()>,
}

impl LocalPortEntry {
    fn info(&self) -> LocalPortBindingInfo {
        LocalPortBindingInfo {
            port_id: self.port_id.clone(),
            remote_port: self.remote_port,
            local_port: self.local_port,
            local_addr: format!("127.0.0.1:{}", self.local_port),
            label: self.label.clone(),
            active_connections: self.active_connections.load(Ordering::Relaxed),
            total_connections: self.total_connections.load(Ordering::Relaxed),
        }
    }
}

impl Drop for LocalPortEntry {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Registry of active client-side TCP port forwards owned by `praxis web`.
#[derive(Default)]
pub struct LocalPortForwards {
    entries: Mutex<HashMap<String, LocalPortEntry>>,
}

impl LocalPortForwards {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn list(&self) -> Vec<LocalPortBindingInfo> {
        let guard = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut items: Vec<LocalPortBindingInfo> =
            guard.values().map(LocalPortEntry::info).collect();
        items.sort_by_key(|item| (item.local_port, item.port_id.clone()));
        items
    }

    pub fn unbind(&self, port_id: &str) -> bool {
        let removed = {
            let mut guard = self
                .entries
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.remove(port_id)
        };
        removed.is_some()
    }
}

struct ActiveConnGuard(Arc<AtomicUsize>);

impl ActiveConnGuard {
    fn enter(counter: &Arc<AtomicUsize>) -> Self {
        counter.fetch_add(1, Ordering::Relaxed);
        Self(Arc::clone(counter))
    }
}

impl Drop for ActiveConnGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

fn valid_port_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// `GET /api/local-ports` — list active client-side loopback TCP forwards.
pub async fn list_local_handler(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    if !state.auth.is_authenticated(&headers, peer.ip()) {
        return (StatusCode::UNAUTHORIZED, "authentication required").into_response();
    }
    Json(json!({ "bindings": state.local_ports.list() })).into_response()
}

/// `POST /api/local-ports` — bind `127.0.0.1:<local_port>` forwarding raw TCP to `port_id`.
pub async fn bind_local_handler(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<BindLocalPortRequest>,
) -> Response {
    if let Err(msg) = state.auth.verify_origin(&headers, peer.ip()) {
        return (StatusCode::FORBIDDEN, msg).into_response();
    }
    if !state.auth.is_authenticated(&headers, peer.ip()) {
        return (StatusCode::UNAUTHORIZED, "authentication required").into_response();
    }
    let port_id = req.port_id.trim();
    if !valid_port_id(port_id) {
        return (StatusCode::BAD_REQUEST, "invalid port_id").into_response();
    }

    let info: ForwardedPortInfo = match state
        .upstream
        .media_request("ports/get", PortsGetParams { id: port_id })
        .await
    {
        Ok(info) => info,
        Err(err) => return rpc_lookup_err_response(port_id, &err),
    };
    if info.port == 0 {
        return (StatusCode::BAD_GATEWAY, "forwarded port has invalid port 0").into_response();
    }

    let requested_port = req.local_port.unwrap_or(info.port);

    {
        let guard = state
            .local_ports
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(existing) = guard.get(port_id)
            && (req.local_port.is_none() || existing.local_port == requested_port)
        {
            return Json(existing.info()).into_response();
        }
        if !guard.contains_key(port_id) && guard.len() >= MAX_LOCAL_FORWARDS {
            return (
                StatusCode::TOO_MANY_REQUESTS,
                format!("maximum of {MAX_LOCAL_FORWARDS} local TCP port forwards reached"),
            )
                .into_response();
        }
        if requested_port != 0
            && !req.fallback_ephemeral
            && guard
                .values()
                .any(|entry| entry.port_id != port_id && entry.local_port == requested_port)
        {
            return (
                StatusCode::CONFLICT,
                format!("local port {requested_port} is already bound to another forward"),
            )
                .into_response();
        }
    }

    let bind_addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, requested_port);
    let listener = match TcpListener::bind(bind_addr).await {
        Ok(listener) => listener,
        Err(err)
            if err.kind() == std::io::ErrorKind::AddrInUse
                && requested_port != 0
                && req.fallback_ephemeral =>
        {
            match TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)).await {
                Ok(listener) => listener,
                Err(fallback_err) => {
                    return (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        format!("failed to bind fallback local port: {fallback_err}"),
                    )
                        .into_response();
                }
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::AddrInUse => {
            return (
                StatusCode::CONFLICT,
                format!("local port {requested_port} is already in use"),
            )
                .into_response();
        }
        Err(err) => {
            return (
                StatusCode::BAD_REQUEST,
                format!("failed to bind 127.0.0.1:{requested_port}: {err}"),
            )
                .into_response();
        }
    };

    let bound_port = match listener.local_addr() {
        Ok(addr) => addr.port(),
        Err(err) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("failed to read bound local port: {err}"),
            )
                .into_response();
        }
    };

    let active_connections = Arc::new(AtomicUsize::new(0));
    let total_connections = Arc::new(AtomicU64::new(0));
    let task_state = Arc::clone(&state);
    let task_port_id = info.id.clone();
    let task_remote_port = info.port;
    let task_active = Arc::clone(&active_connections);
    let task_total = Arc::clone(&total_connections);
    let mut shutdown_rx = state.shutdown.clone();

    tracing::info!(
        port_id = %info.id,
        local_port = bound_port,
        remote_port = info.port,
        "local TCP port forward listening on 127.0.0.1"
    );

    let task = tokio::spawn(async move {
        loop {
            let accepted = tokio::select! {
                _ = shutdown_rx.changed() => break,
                res = listener.accept() => res,
            };
            let (mut tcp, _peer) = match accepted {
                Ok(pair) => pair,
                Err(err) => {
                    tracing::warn!(
                        port_id = %task_port_id,
                        local_port = bound_port,
                        error = %err,
                        "local TCP port forward accept failed"
                    );
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                }
            };
            let _ = tcp.set_nodelay(true);
            task_total.fetch_add(1, Ordering::Relaxed);
            let conn_state = Arc::clone(&task_state);
            let conn_port_id = task_port_id.clone();
            let conn_active = Arc::clone(&task_active);
            tokio::spawn(async move {
                let _guard = ActiveConnGuard::enter(&conn_active);
                let mut upstream =
                    match open_port_stream(&conn_state, &conn_port_id, task_remote_port).await {
                        Ok(stream) => stream,
                        Err((_status, msg)) => {
                            tracing::debug!(
                                port_id = %conn_port_id,
                                local_port = bound_port,
                                error = %msg,
                                "local TCP port forward upstream open failed"
                            );
                            return;
                        }
                    };
                let mut shutdown = conn_state.shutdown.clone();
                tokio::select! {
                    _ = shutdown.changed() => {}
                    _ = tokio::io::copy_bidirectional(&mut tcp, &mut upstream) => {}
                }
            });
        }
    });

    let entry = LocalPortEntry {
        port_id: info.id.clone(),
        remote_port: info.port,
        local_port: bound_port,
        label: info.label,
        active_connections,
        total_connections,
        task,
    };
    let response_info = entry.info();
    let old = {
        let mut guard = state
            .local_ports
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.insert(info.id, entry)
    };
    drop(old);

    Json(response_info).into_response()
}

/// `DELETE /api/local-ports/{id}` — stop a client-side loopback TCP forward.
pub async fn unbind_local_handler(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    AxumPath(port_id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    if let Err(msg) = state.auth.verify_origin(&headers, peer.ip()) {
        return (StatusCode::FORBIDDEN, msg).into_response();
    }
    if !state.auth.is_authenticated(&headers, peer.ip()) {
        return (StatusCode::UNAUTHORIZED, "authentication required").into_response();
    }
    if !valid_port_id(&port_id) {
        return (StatusCode::BAD_REQUEST, "invalid port_id").into_response();
    }
    if state.local_ports.unbind(&port_id) {
        tracing::info!(port_id = %port_id, "local TCP port forward stopped");
        Json(json!({ "closed": true, "port_id": port_id })).into_response()
    } else {
        (StatusCode::NOT_FOUND, "local port forward not found").into_response()
    }
}

#[derive(Serialize)]
struct PortsTunnelParams<'a> {
    id: &'a str,
}

#[derive(Deserialize)]
struct PortsTunnelNotification {
    conn_id: String,
    #[serde(default)]
    data_base64: String,
    #[serde(default)]
    closed: bool,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Serialize)]
struct PortsTunnelWriteParams {
    conn_id: String,
    data_base64: String,
}

#[derive(Serialize)]
struct PortsTunnelCloseParams {
    conn_id: String,
}

/// Reverse proxy handler for `/api/ports/{id}` and `/api/ports/{id}/{*path}`.
pub async fn proxy_handler(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    let Some(parsed) = parse_proxy_path(req.uri().path()) else {
        return (StatusCode::BAD_REQUEST, "invalid forwarded port path").into_response();
    };

    let is_ws = is_websocket_upgrade(req.method(), req.headers());
    let session = if is_ws {
        state.auth.browser_session(req.headers())
    } else {
        None
    };
    if !state.auth.is_authenticated(req.headers(), peer.ip()) {
        tracing::warn!(
            peer = %peer.ip(),
            port_id = %parsed.id,
            "rejected unauthenticated port proxy request"
        );
        return (StatusCode::UNAUTHORIZED, "authentication required").into_response();
    }

    if (is_ws || !is_safe_method(req.method()))
        && let Err(msg) = state.auth.verify_origin(req.headers(), peer.ip())
    {
        tracing::warn!(
            peer = %peer.ip(),
            port_id = %parsed.id,
            is_ws,
            method = %req.method(),
            "rejected cross-origin port proxy request"
        );
        return (StatusCode::FORBIDDEN, msg).into_response();
    }

    if !parsed.has_trailing_slash && *req.method() == Method::GET && !is_ws {
        let location = match req.uri().query() {
            Some(q) => format!("/api/ports/{}/?{q}", parsed.id),
            None => format!("/api/ports/{}/", parsed.id),
        };
        return Response::builder()
            .status(StatusCode::TEMPORARY_REDIRECT)
            .header(header::LOCATION, location)
            .body(Body::empty())
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    }

    let info: ForwardedPortInfo = match state
        .upstream
        .media_request("ports/get", PortsGetParams { id: parsed.id })
        .await
    {
        Ok(info) => info,
        Err(err) => return rpc_lookup_err_response(parsed.id, &err),
    };

    if info.port == 0 {
        return (StatusCode::BAD_GATEWAY, "forwarded port has invalid port 0").into_response();
    }

    let upstream_target = match req.uri().query() {
        Some(q) => format!("{}?{q}", parsed.upstream_path),
        None => parsed.upstream_path.clone(),
    };

    if is_ws {
        handle_websocket_proxy(state, info, upstream_target, req, session).await
    } else {
        handle_http_proxy(state, info, upstream_target, req).await
    }
}

struct ParsedProxyPath<'a> {
    id: &'a str,
    has_trailing_slash: bool,
    upstream_path: String,
}

fn parse_proxy_path(raw_path: &str) -> Option<ParsedProxyPath<'_>> {
    let after = raw_path.strip_prefix("/api/ports/")?;
    let (id, has_trailing_slash, rest) = match after.split_once('/') {
        Some((id, rest)) => (id, true, rest),
        None => (after, false, ""),
    };
    if id.is_empty()
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return None;
    }
    let upstream_path = if rest.is_empty() {
        "/".to_owned()
    } else {
        format!("/{rest}")
    };
    Some(ParsedProxyPath {
        id,
        has_trailing_slash,
        upstream_path,
    })
}

fn is_safe_method(method: &Method) -> bool {
    matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS)
}

fn is_websocket_upgrade(method: &Method, headers: &HeaderMap) -> bool {
    if *method != Method::GET {
        return false;
    }
    let upgrade_ws = headers
        .get(header::UPGRADE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("websocket"));
    if !upgrade_ws {
        return false;
    }
    headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|tok| tok.trim().eq_ignore_ascii_case("upgrade"))
}

fn rpc_lookup_err_response(id: &str, err: &str) -> Response {
    let lower = err.to_ascii_lowercase();
    let status = if lower.contains("unknown forwarded port") || lower.contains("not found") {
        StatusCode::NOT_FOUND
    } else if lower.contains("ambiguous") || lower.contains("invalid") {
        StatusCode::BAD_REQUEST
    } else {
        tracing::warn!(port_id = %id, error = %err, "ports/get RPC failed");
        StatusCode::BAD_GATEWAY
    };
    (status, err.to_owned()).into_response()
}

async fn open_port_stream(
    state: &AppState,
    id: &str,
    port: u16,
) -> std::result::Result<Box<dyn AsyncReadWrite>, (StatusCode, String)> {
    #[cfg(feature = "local")]
    if state.remote_host.is_none() {
        let stream = tokio::time::timeout(
            UPSTREAM_CONNECT_TIMEOUT,
            tokio::net::TcpStream::connect(("127.0.0.1", port)),
        )
        .await
        .map_err(|_| {
            (
                StatusCode::BAD_GATEWAY,
                format!("timed out connecting to 127.0.0.1:{port}"),
            )
        })?
        .map_err(|err| {
            (
                StatusCode::BAD_GATEWAY,
                format!("failed to connect to 127.0.0.1:{port}: {err}"),
            )
        })?;
        let _ = stream.set_nodelay(true);
        return Ok(Box::new(stream));
    }

    let _ = port;
    open_remote_tunnel_stream(state, id).await
}

async fn open_remote_tunnel_stream(
    state: &AppState,
    id: &str,
) -> std::result::Result<Box<dyn AsyncReadWrite>, (StatusCode, String)> {
    let mut opened = None;
    for attempt in 0..2 {
        let client = state
            .upstream
            .tunnel_client()
            .await
            .map_err(|err| (StatusCode::BAD_GATEWAY, err))?;

        let mut sub = match client
            .subscribe::<_, PortsTunnelNotification>(
                "ports/tunnel",
                PortsTunnelParams { id },
                "ports/tunnelUnsubscribe",
            )
            .await
        {
            Ok(sub) => sub,
            Err(err) => {
                let transport_lost = matches!(
                    err,
                    RpcClientError::Transport(_) | RpcClientError::RestartNeeded(_)
                );
                if transport_lost && attempt == 0 {
                    state.upstream.invalidate_tunnel_client(&client).await;
                    continue;
                }
                return Err((StatusCode::BAD_GATEWAY, err.to_string()));
            }
        };

        let first = match tokio::time::timeout(UPSTREAM_CONNECT_TIMEOUT, sub.next()).await {
            Ok(Some(Ok(notif))) => notif,
            Ok(Some(Err(err))) => {
                if attempt == 0 {
                    state.upstream.invalidate_tunnel_client(&client).await;
                    continue;
                }
                return Err((StatusCode::BAD_GATEWAY, err.to_string()));
            }
            Ok(None) => {
                if attempt == 0 {
                    state.upstream.invalidate_tunnel_client(&client).await;
                    continue;
                }
                return Err((
                    StatusCode::BAD_GATEWAY,
                    format!("remote port tunnel closed before handshake for {id}"),
                ));
            }
            Err(_) => {
                return Err((
                    StatusCode::BAD_GATEWAY,
                    format!("timed out opening remote port tunnel for {id}"),
                ));
            }
        };

        opened = Some((client, sub, first));
        break;
    }

    let (client, mut sub, first) = opened.ok_or_else(|| {
        (
            StatusCode::BAD_GATEWAY,
            format!("remote port tunnel unavailable for {id}"),
        )
    })?;

    if first.closed {
        let msg = first
            .error
            .unwrap_or_else(|| "remote port tunnel closed immediately".to_owned());
        return Err((StatusCode::BAD_GATEWAY, msg));
    }

    let initial_bytes = if first.data_base64.is_empty() {
        Vec::new()
    } else {
        STANDARD
            .decode(first.data_base64.as_bytes())
            .map_err(|err| {
                (
                    StatusCode::BAD_GATEWAY,
                    format!("invalid base64 in port tunnel handshake: {err}"),
                )
            })?
    };

    let conn_id = first.conn_id;
    let (client_side, bridge_side) = tokio::io::duplex(REMOTE_DUPLEX_CAPACITY);
    let (mut bridge_read, mut bridge_write) = tokio::io::split(bridge_side);
    let upstream = Arc::clone(&state.upstream);

    tokio::spawn(async move {
        let up_to_local = async {
            if !initial_bytes.is_empty() && bridge_write.write_all(&initial_bytes).await.is_err() {
                return;
            }
            while let Some(item) = sub.next().await {
                let Ok(notif) = item else {
                    break;
                };
                if !notif.data_base64.is_empty() {
                    let Ok(bytes) = STANDARD.decode(notif.data_base64.as_bytes()) else {
                        break;
                    };
                    if !bytes.is_empty() && bridge_write.write_all(&bytes).await.is_err() {
                        break;
                    }
                }
                if notif.closed {
                    break;
                }
            }
            let _ = bridge_write.shutdown().await;
        };

        let write_client = Arc::clone(&client);
        let write_conn_id = conn_id.clone();
        let local_to_up = async move {
            let mut buf = vec![0u8; REMOTE_WRITE_CHUNK];
            loop {
                match bridge_read.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let data_base64 = STANDARD.encode(&buf[..n]);
                        if let Err(err) = write_client
                            .request::<_, Value>(
                                "ports/tunnelWrite",
                                PortsTunnelWriteParams {
                                    conn_id: write_conn_id.clone(),
                                    data_base64,
                                },
                            )
                            .await
                        {
                            if matches!(
                                err,
                                RpcClientError::Transport(_) | RpcClientError::RestartNeeded(_)
                            ) {
                                upstream.invalidate_tunnel_client(&write_client).await;
                            }
                            break;
                        }
                    }
                }
            }
        };

        tokio::join!(up_to_local, local_to_up);
        let _ = client
            .request::<_, Value>("ports/tunnelClose", PortsTunnelCloseParams { conn_id })
            .await;
        drop(client);
    });

    Ok(Box::new(client_side))
}

async fn handle_http_proxy(
    state: Arc<AppState>,
    info: ForwardedPortInfo,
    upstream_target: String,
    req: Request,
) -> Response {
    let (parts, body) = req.into_parts();
    let method = parts.method;
    let is_head = method == Method::HEAD;

    let body_bytes = match to_bytes(body, MAX_REQUEST_BODY_BYTES).await {
        Ok(b) => b,
        Err(err) => {
            return (
                StatusCode::PAYLOAD_TOO_LARGE,
                format!("request body error: {err}"),
            )
                .into_response();
        }
    };

    let mut upstream = match open_port_stream(&state, &info.id, info.port).await {
        Ok(stream) => stream,
        Err((status, msg)) => return (status, msg).into_response(),
    };

    let wire = build_http_request_bytes(
        &method,
        &upstream_target,
        info.port,
        &parts.headers,
        &body_bytes,
        &state.auth,
    );
    if let Err(err) = upstream.write_all(&wire).await {
        return (
            StatusCode::BAD_GATEWAY,
            format!("failed writing upstream request: {err}"),
        )
            .into_response();
    }
    if let Err(err) = upstream.flush().await {
        return (
            StatusCode::BAD_GATEWAY,
            format!("failed flushing upstream request: {err}"),
        )
            .into_response();
    }

    let (head, remainder) =
        match tokio::time::timeout(UPSTREAM_HEAD_TIMEOUT, read_http_head(&mut upstream, false))
            .await
        {
            Ok(Ok(res)) => res,
            Ok(Err(msg)) => return (StatusCode::BAD_GATEWAY, msg).into_response(),
            Err(_) => {
                return (
                    StatusCode::GATEWAY_TIMEOUT,
                    format!(
                        "timed out waiting for response from 127.0.0.1:{}",
                        info.port
                    ),
                )
                    .into_response();
            }
        };

    build_http_response(&info, is_head, head, remainder, upstream)
}

fn build_http_request_bytes(
    method: &Method,
    target: &str,
    port: u16,
    headers: &HeaderMap,
    body: &[u8],
    auth: &super::auth::AuthManager,
) -> Vec<u8> {
    let conn_tokens = connection_header_tokens(headers);
    let mut wire = Vec::with_capacity(512 + body.len());
    wire.extend_from_slice(format!("{method} {target} HTTP/1.1\r\n").as_bytes());
    wire.extend_from_slice(format!("Host: 127.0.0.1:{port}\r\n").as_bytes());
    wire.extend_from_slice(b"Connection: close\r\n");

    let mut cookie_parts = Vec::new();
    for (name, value) in headers {
        let name_str = name.as_str();
        if is_static_hop_header(name_str)
            || conn_tokens.iter().any(|t| t.eq_ignore_ascii_case(name_str))
            || name_str.eq_ignore_ascii_case("host")
            || name_str.eq_ignore_ascii_case("content-length")
        {
            continue;
        }
        let Ok(val_str) = value.to_str() else {
            continue;
        };
        if val_str.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0) {
            continue;
        }
        if name_str.eq_ignore_ascii_case("authorization") && auth.is_praxis_authorization(val_str) {
            continue;
        }
        if name_str.eq_ignore_ascii_case("cookie") {
            if let Some(filtered) = strip_praxis_cookies(val_str) {
                cookie_parts.push(filtered);
            }
            continue;
        }
        wire.extend_from_slice(name_str.as_bytes());
        wire.extend_from_slice(b": ");
        wire.extend_from_slice(val_str.as_bytes());
        wire.extend_from_slice(b"\r\n");
    }

    if !cookie_parts.is_empty() {
        wire.extend_from_slice(b"Cookie: ");
        wire.extend_from_slice(cookie_parts.join("; ").as_bytes());
        wire.extend_from_slice(b"\r\n");
    }

    if !body.is_empty() || matches!(*method, Method::POST | Method::PUT | Method::PATCH) {
        wire.extend_from_slice(format!("Content-Length: {}\r\n", body.len()).as_bytes());
    }
    wire.extend_from_slice(b"\r\n");
    wire.extend_from_slice(body);
    wire
}

struct ParsedHttpHead {
    status: StatusCode,
    headers: Vec<(String, String)>,
}

async fn read_http_head<R: AsyncRead + Unpin>(
    stream: &mut R,
    allow_101: bool,
) -> std::result::Result<(ParsedHttpHead, Vec<u8>), String> {
    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 4096];

    loop {
        if let Some((end_idx, sep_len)) = find_header_end(&buf) {
            let head = parse_http_head(&buf[..end_idx])?;
            let code = head.status.as_u16();
            if (100..200).contains(&code) && (!allow_101 || code != 101) {
                buf.drain(..end_idx + sep_len);
                continue;
            }
            let remainder = buf[end_idx + sep_len..].to_vec();
            return Ok((head, remainder));
        }
        if buf.len() >= MAX_RESPONSE_HEAD_BYTES {
            return Err("upstream HTTP response headers exceed 64 KiB limit".to_owned());
        }
        let n = stream
            .read(&mut tmp)
            .await
            .map_err(|err| format!("upstream HTTP read failed: {err}"))?;
        if n == 0 {
            return Err("upstream closed connection before sending HTTP headers".to_owned());
        }
        buf.extend_from_slice(&tmp[..n]);
    }
}

fn find_header_end(buf: &[u8]) -> Option<(usize, usize)> {
    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
        return Some((pos, 4));
    }
    if let Some(pos) = buf.windows(2).position(|w| w == b"\n\n") {
        return Some((pos, 2));
    }
    None
}

fn parse_http_head(raw: &[u8]) -> std::result::Result<ParsedHttpHead, String> {
    let text = std::str::from_utf8(raw)
        .map_err(|_| "upstream HTTP response headers are not valid UTF-8".to_owned())?;
    let mut lines = text.split('\n').map(|l| l.trim_end_matches('\r'));
    let status_line = lines
        .next()
        .ok_or_else(|| "missing upstream HTTP status line".to_owned())?;
    let mut parts = status_line.splitn(3, ' ');
    let version = parts.next().unwrap_or_default();
    if !version.starts_with("HTTP/1.") {
        return Err(format!("unsupported upstream HTTP version: {version}"));
    }
    let code_str = parts
        .next()
        .ok_or_else(|| "missing upstream HTTP status code".to_owned())?;
    let code = code_str
        .parse::<u16>()
        .map_err(|_| format!("invalid upstream HTTP status code: {code_str}"))?;
    let status = StatusCode::from_u16(code)
        .map_err(|_| format!("out-of-range upstream HTTP status code: {code}"))?;

    let mut headers = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let Some((name, val)) = line.split_once(':') else {
            continue;
        };
        headers.push((name.trim().to_owned(), val.trim().to_owned()));
    }
    Ok(ParsedHttpHead { status, headers })
}

fn build_http_response(
    info: &ForwardedPortInfo,
    is_head: bool,
    head: ParsedHttpHead,
    remainder: Vec<u8>,
    upstream: Box<dyn AsyncReadWrite>,
) -> Response {
    let conn_tokens: Vec<String> = head
        .headers
        .iter()
        .filter(|(n, _)| n.eq_ignore_ascii_case("connection"))
        .flat_map(|(_, v)| v.split(',').map(|s| s.trim().to_owned()))
        .filter(|s| !s.is_empty())
        .collect();

    let mut is_chunked = false;
    let mut content_length: Option<u64> = None;
    for (name, value) in &head.headers {
        if name.eq_ignore_ascii_case("transfer-encoding")
            && value.to_ascii_lowercase().contains("chunked")
        {
            is_chunked = true;
        } else if name.eq_ignore_ascii_case("content-length")
            && let Ok(len) = value.trim().parse::<u64>()
        {
            content_length = Some(len);
        }
    }

    let mut builder = Response::builder().status(head.status);
    for (name, value) in &head.headers {
        if is_static_hop_header(name) || conn_tokens.iter().any(|t| t.eq_ignore_ascii_case(name)) {
            continue;
        }
        if is_chunked && name.eq_ignore_ascii_case("content-length") {
            continue;
        }
        if name.eq_ignore_ascii_case("set-cookie") && is_praxis_set_cookie(value) {
            continue;
        }
        let rewritten = if head.status.is_redirection() && name.eq_ignore_ascii_case("location") {
            rewrite_location(&info.id, info.port, value)
        } else {
            value.clone()
        };
        let Ok(hdr_name) = HeaderName::from_bytes(name.as_bytes()) else {
            continue;
        };
        let Ok(hdr_val) = HeaderValue::from_str(&rewritten) else {
            continue;
        };
        builder = builder.header(hdr_name, hdr_val);
    }

    if is_head || matches!(head.status.as_u16(), 101 | 204 | 304) {
        return builder
            .body(Body::empty())
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    }

    let (tx, rx) = mpsc::channel::<std::io::Result<Bytes>>(16);
    tokio::spawn(async move {
        let mut reader = UpstreamStreamReader::new(upstream, remainder);
        let res = tokio::select! {
            _ = tx.closed() => Ok(()),
            res = async {
                if is_chunked {
                    stream_chunked_body(&mut reader, &tx).await
                } else if let Some(len) = content_length {
                    stream_exact_body(&mut reader, len, &tx).await
                } else {
                    stream_eof_body(&mut reader, &tx).await
                }
            } => res,
        };
        if let Err(err) = res {
            let _ = tx.send(Err(err)).await;
        }
    });

    let body_stream = stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    });

    builder
        .body(Body::from_stream(body_stream))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

async fn stream_chunked_body<R: AsyncRead + Unpin>(
    reader: &mut UpstreamStreamReader<R>,
    tx: &mpsc::Sender<std::io::Result<Bytes>>,
) -> std::io::Result<()> {
    loop {
        let line = reader.read_line_crlf(4096).await?;
        let line_str = std::str::from_utf8(&line)
            .map_err(|_| {
                std::io::Error::new(std::io::ErrorKind::InvalidData, "non-UTF8 chunk size")
            })?
            .trim_end_matches(['\r', '\n']);
        let size_hex = line_str.split(';').next().unwrap_or_default().trim();
        let mut remaining = usize::from_str_radix(size_hex, 16).map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("invalid chunk size {size_hex:?}"),
            )
        })?;
        if remaining == 0 {
            // Drain optional trailing headers up to empty line.
            loop {
                let trailer = reader.read_line_crlf(4096).await?;
                if trailer == b"\r\n" || trailer == b"\n" {
                    break;
                }
            }
            return Ok(());
        }
        while remaining > 0 {
            let want = remaining.min(STREAM_CHUNK_SIZE);
            let chunk = reader.read_up_to(want).await?;
            if chunk.is_empty() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "upstream closed mid-chunk",
                ));
            }
            remaining -= chunk.len();
            if tx.send(Ok(Bytes::from(chunk))).await.is_err() {
                return Ok(());
            }
        }
        reader.consume_crlf().await?;
    }
}

async fn stream_exact_body<R: AsyncRead + Unpin>(
    reader: &mut UpstreamStreamReader<R>,
    mut remaining: u64,
    tx: &mpsc::Sender<std::io::Result<Bytes>>,
) -> std::io::Result<()> {
    while remaining > 0 {
        let want =
            usize::try_from(remaining.min(STREAM_CHUNK_SIZE as u64)).unwrap_or(STREAM_CHUNK_SIZE);
        let chunk = reader.read_up_to(want).await?;
        if chunk.is_empty() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "upstream closed HTTP body prematurely",
            ));
        }
        remaining -= chunk.len() as u64;
        if tx.send(Ok(Bytes::from(chunk))).await.is_err() {
            return Ok(());
        }
    }
    Ok(())
}

async fn stream_eof_body<R: AsyncRead + Unpin>(
    reader: &mut UpstreamStreamReader<R>,
    tx: &mpsc::Sender<std::io::Result<Bytes>>,
) -> std::io::Result<()> {
    loop {
        let chunk = reader.read_up_to(STREAM_CHUNK_SIZE).await?;
        if chunk.is_empty() {
            return Ok(());
        }
        if tx.send(Ok(Bytes::from(chunk))).await.is_err() {
            return Ok(());
        }
    }
}

struct UpstreamStreamReader<R> {
    inner: R,
    buf: Vec<u8>,
}

impl<R: AsyncRead + Unpin> UpstreamStreamReader<R> {
    fn new(inner: R, initial: Vec<u8>) -> Self {
        Self {
            inner,
            buf: initial,
        }
    }

    async fn read_up_to(&mut self, max_bytes: usize) -> std::io::Result<Vec<u8>> {
        if !self.buf.is_empty() {
            let take = max_bytes.min(self.buf.len());
            let out = self.buf[..take].to_vec();
            self.buf.drain(..take);
            return Ok(out);
        }
        let mut tmp = vec![0u8; max_bytes];
        let n = self.inner.read(&mut tmp).await?;
        tmp.truncate(n);
        Ok(tmp)
    }

    async fn read_exact(&mut self, len: usize) -> std::io::Result<Vec<u8>> {
        while self.buf.len() < len {
            let mut tmp = vec![0u8; (len - self.buf.len()).max(4096)];
            let n = self.inner.read(&mut tmp).await?;
            if n == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "unexpected EOF",
                ));
            }
            self.buf.extend_from_slice(&tmp[..n]);
        }
        let out = self.buf[..len].to_vec();
        self.buf.drain(..len);
        Ok(out)
    }

    async fn read_line_crlf(&mut self, max_len: usize) -> std::io::Result<Vec<u8>> {
        loop {
            if let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
                let line = self.buf[..=pos].to_vec();
                self.buf.drain(..=pos);
                return Ok(line);
            }
            if self.buf.len() >= max_len {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "HTTP chunk line too long",
                ));
            }
            let mut tmp = [0u8; 1024];
            let n = self.inner.read(&mut tmp).await?;
            if n == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "unexpected EOF reading chunk line",
                ));
            }
            self.buf.extend_from_slice(&tmp[..n]);
        }
    }

    async fn consume_crlf(&mut self) -> std::io::Result<()> {
        let first = self.read_exact(1).await?;
        if first[0] == b'\r' {
            let second = self.read_exact(1).await?;
            if second[0] != b'\n' {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "missing LF after CR in chunked stream",
                ));
            }
            return Ok(());
        }
        if first[0] == b'\n' {
            return Ok(());
        }
        Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "missing CRLF after chunk payload",
        ))
    }
}

async fn handle_websocket_proxy(
    state: Arc<AppState>,
    info: ForwardedPortInfo,
    upstream_target: String,
    req: Request,
    session: Option<super::auth::BrowserSession>,
) -> Response {
    let (mut parts, _body) = req.into_parts();
    let ws = match WebSocketUpgrade::from_request_parts(&mut parts, &state).await {
        Ok(ws) => ws,
        Err(rejection) => return rejection.into_response(),
    };

    let mut upstream = match open_port_stream(&state, &info.id, info.port).await {
        Ok(stream) => stream,
        Err((status, msg)) => return (status, msg).into_response(),
    };

    let ws_nonce: [u8; 16] = rand::random();
    let ws_key = STANDARD.encode(ws_nonce);
    let wire = build_ws_upgrade_request(
        &upstream_target,
        info.port,
        &parts.headers,
        &ws_key,
        &state.auth,
    );
    if let Err(err) = upstream.write_all(&wire).await {
        return (
            StatusCode::BAD_GATEWAY,
            format!("failed writing upstream WebSocket handshake: {err}"),
        )
            .into_response();
    }
    if let Err(err) = upstream.flush().await {
        return (
            StatusCode::BAD_GATEWAY,
            format!("failed flushing upstream WebSocket handshake: {err}"),
        )
            .into_response();
    }

    let (head, remainder) = match tokio::time::timeout(
        UPSTREAM_HEAD_TIMEOUT,
        read_http_head(&mut upstream, true),
    )
    .await
    {
        Ok(Ok(res)) => res,
        Ok(Err(msg)) => return (StatusCode::BAD_GATEWAY, msg).into_response(),
        Err(_) => {
            return (
                StatusCode::GATEWAY_TIMEOUT,
                format!(
                    "timed out waiting for WebSocket handshake from 127.0.0.1:{}",
                    info.port
                ),
            )
                .into_response();
        }
    };

    if head.status != StatusCode::SWITCHING_PROTOCOLS {
        return build_http_response(&info, false, head, remainder, upstream);
    }

    let expected_accept = ws_accept_key(&ws_key);
    let actual_accept = head
        .headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case("sec-websocket-accept"))
        .map(|(_, v)| v.trim());
    if actual_accept != Some(expected_accept.as_str()) {
        return (
            StatusCode::BAD_GATEWAY,
            "upstream returned invalid Sec-WebSocket-Accept",
        )
            .into_response();
    }

    let selected_protocol = head
        .headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case("sec-websocket-protocol"))
        .map(|(_, v)| v.trim().to_owned())
        .filter(|s| !s.is_empty());

    let ws = if let Some(proto) = selected_protocol {
        ws.protocols([proto])
    } else {
        ws
    };

    ws.max_message_size(MAX_WS_MESSAGE_BYTES)
        .max_frame_size(MAX_WS_MESSAGE_BYTES)
        .on_upgrade(move |socket| bridge_websocket(socket, upstream, remainder, session))
}

fn build_ws_upgrade_request(
    target: &str,
    port: u16,
    headers: &HeaderMap,
    ws_key: &str,
    auth: &super::auth::AuthManager,
) -> Vec<u8> {
    let conn_tokens = connection_header_tokens(headers);
    let mut wire = Vec::with_capacity(512);
    wire.extend_from_slice(format!("GET {target} HTTP/1.1\r\n").as_bytes());
    wire.extend_from_slice(format!("Host: 127.0.0.1:{port}\r\n").as_bytes());
    wire.extend_from_slice(b"Upgrade: websocket\r\n");
    wire.extend_from_slice(b"Connection: Upgrade\r\n");
    wire.extend_from_slice(format!("Sec-WebSocket-Key: {ws_key}\r\n").as_bytes());
    wire.extend_from_slice(b"Sec-WebSocket-Version: 13\r\n");

    let mut cookie_parts = Vec::new();
    let mut protocols = Vec::new();
    for (name, value) in headers {
        let name_str = name.as_str();
        let Ok(val_str) = value.to_str() else {
            continue;
        };
        if val_str.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0) {
            continue;
        }
        if name_str.eq_ignore_ascii_case("sec-websocket-protocol") {
            let trimmed = val_str.trim();
            if !trimmed.is_empty() {
                protocols.push(trimmed.to_owned());
            }
            continue;
        }
        if is_static_hop_header(name_str)
            || conn_tokens.iter().any(|t| t.eq_ignore_ascii_case(name_str))
            || name_str.eq_ignore_ascii_case("host")
            || name_str.eq_ignore_ascii_case("content-length")
            || name_str.eq_ignore_ascii_case("sec-websocket-key")
            || name_str.eq_ignore_ascii_case("sec-websocket-version")
            || name_str.eq_ignore_ascii_case("sec-websocket-extensions")
        {
            continue;
        }
        if name_str.eq_ignore_ascii_case("authorization") && auth.is_praxis_authorization(val_str) {
            continue;
        }
        if name_str.eq_ignore_ascii_case("cookie") {
            if let Some(filtered) = strip_praxis_cookies(val_str) {
                cookie_parts.push(filtered);
            }
            continue;
        }
        wire.extend_from_slice(name_str.as_bytes());
        wire.extend_from_slice(b": ");
        wire.extend_from_slice(val_str.as_bytes());
        wire.extend_from_slice(b"\r\n");
    }

    if !protocols.is_empty() {
        wire.extend_from_slice(b"Sec-WebSocket-Protocol: ");
        wire.extend_from_slice(protocols.join(", ").as_bytes());
        wire.extend_from_slice(b"\r\n");
    }
    if !cookie_parts.is_empty() {
        wire.extend_from_slice(b"Cookie: ");
        wire.extend_from_slice(cookie_parts.join("; ").as_bytes());
        wire.extend_from_slice(b"\r\n");
    }
    wire.extend_from_slice(b"\r\n");
    wire
}

async fn bridge_websocket(
    browser_ws: WebSocket,
    upstream: Box<dyn AsyncReadWrite>,
    remainder: Vec<u8>,
    session: Option<super::auth::BrowserSession>,
) {
    let (mut ws_tx, mut ws_rx) = browser_ws.split();
    let (up_read, mut up_write) = tokio::io::split(upstream);
    let mut reader = UpstreamStreamReader::new(up_read, remainder);

    let up_to_browser = async move {
        let mut frag_opcode: Option<u8> = None;
        let mut frag_buf: Vec<u8> = Vec::new();

        loop {
            let Ok((fin, opcode, payload)) = read_ws_frame(&mut reader, MAX_WS_MESSAGE_BYTES).await
            else {
                break;
            };
            match opcode {
                0x8 => {
                    let close = decode_close_frame(&payload);
                    let _ = ws_tx.send(Message::Close(close)).await;
                    break;
                }
                0x9 => {
                    if ws_tx.send(Message::Ping(payload.into())).await.is_err() {
                        break;
                    }
                }
                0xA => {
                    if ws_tx.send(Message::Pong(payload.into())).await.is_err() {
                        break;
                    }
                }
                0x1 | 0x2 => {
                    if fin {
                        if frag_opcode.is_some() {
                            break;
                        }
                        let msg = match opcode {
                            0x1 => match String::from_utf8(payload) {
                                Ok(text) => Message::Text(text.into()),
                                Err(_) => break,
                            },
                            _ => Message::Binary(payload.into()),
                        };
                        if ws_tx.send(msg).await.is_err() {
                            break;
                        }
                    } else {
                        if frag_opcode.is_some() {
                            break;
                        }
                        frag_opcode = Some(opcode);
                        frag_buf = payload;
                    }
                }
                0x0 => {
                    let Some(base_op) = frag_opcode else {
                        break;
                    };
                    if frag_buf.len() + payload.len() > MAX_WS_MESSAGE_BYTES {
                        break;
                    }
                    frag_buf.extend_from_slice(&payload);
                    if fin {
                        let complete = std::mem::take(&mut frag_buf);
                        frag_opcode = None;
                        let msg = match base_op {
                            0x1 => match String::from_utf8(complete) {
                                Ok(text) => Message::Text(text.into()),
                                Err(_) => break,
                            },
                            _ => Message::Binary(complete.into()),
                        };
                        if ws_tx.send(msg).await.is_err() {
                            break;
                        }
                    }
                }
                _ => break,
            }
        }
        let _ = ws_tx.close().await;
    };

    let browser_to_up = async move {
        while let Some(Ok(msg)) = ws_rx.next().await {
            let (opcode, data, is_close) = match msg {
                Message::Text(text) => (0x1u8, text.as_bytes().to_vec(), false),
                Message::Binary(bytes) => (0x2u8, bytes.to_vec(), false),
                Message::Ping(bytes) => (0x9u8, bytes.to_vec(), false),
                Message::Pong(bytes) => (0xAu8, bytes.to_vec(), false),
                Message::Close(frame) => (0x8u8, encode_close_frame(frame.as_ref()), true),
            };
            if write_ws_frame(&mut up_write, true, opcode, &data)
                .await
                .is_err()
            {
                break;
            }
            if is_close {
                break;
            }
        }
        let _ = up_write.shutdown().await;
    };

    // Both forwarding futures own their socket halves. Dropping the losing
    // futures closes both directions, including writes blocked on backpressure.
    tokio::select! {
        biased;
        _ = super::auth::BrowserSession::ended(session) => {}
        _ = up_to_browser => {}
        _ = browser_to_up => {}
    }
}

async fn read_ws_frame<R: AsyncRead + Unpin>(
    reader: &mut UpstreamStreamReader<R>,
    max_len: usize,
) -> std::io::Result<(bool, u8, Vec<u8>)> {
    let hdr = reader.read_exact(2).await?;
    let fin = (hdr[0] & 0x80) != 0;
    let opcode = hdr[0] & 0x0F;
    let masked = (hdr[1] & 0x80) != 0;
    let len7 = hdr[1] & 0x7F;

    let payload_len: usize = match len7 {
        126 => {
            let ext = reader.read_exact(2).await?;
            u16::from_be_bytes([ext[0], ext[1]]) as usize
        }
        127 => {
            let ext = reader.read_exact(8).await?;
            let len64 = u64::from_be_bytes([
                ext[0], ext[1], ext[2], ext[3], ext[4], ext[5], ext[6], ext[7],
            ]);
            usize::try_from(len64).map_err(|_| {
                std::io::Error::new(std::io::ErrorKind::InvalidData, "WebSocket frame too large")
            })?
        }
        n => n as usize,
    };

    if payload_len > max_len {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "WebSocket frame exceeds maximum message size",
        ));
    }

    let mask_key = if masked {
        let m = reader.read_exact(4).await?;
        Some([m[0], m[1], m[2], m[3]])
    } else {
        None
    };

    let mut payload = if payload_len == 0 {
        Vec::new()
    } else {
        reader.read_exact(payload_len).await?
    };

    if let Some(key) = mask_key {
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= key[i % 4];
        }
    }

    Ok((fin, opcode, payload))
}

async fn write_ws_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    fin: bool,
    opcode: u8,
    payload: &[u8],
) -> std::io::Result<()> {
    let mut header = Vec::with_capacity(14);
    header.push((if fin { 0x80 } else { 0 }) | (opcode & 0x0F));

    let len = payload.len();
    if len <= 125 {
        header.push(0x80 | (len as u8));
    } else if len <= u16::MAX as usize {
        header.push(0x80 | 126);
        header.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        header.push(0x80 | 127);
        header.extend_from_slice(&(len as u64).to_be_bytes());
    }

    let mask: [u8; 4] = rand::random();
    header.extend_from_slice(&mask);

    let mut masked_payload = payload.to_vec();
    for (i, b) in masked_payload.iter_mut().enumerate() {
        *b ^= mask[i % 4];
    }

    writer.write_all(&header).await?;
    if !masked_payload.is_empty() {
        writer.write_all(&masked_payload).await?;
    }
    writer.flush().await
}

fn decode_close_frame(payload: &[u8]) -> Option<CloseFrame> {
    if payload.len() < 2 {
        return None;
    }
    let code = u16::from_be_bytes([payload[0], payload[1]]);
    let reason = String::from_utf8_lossy(&payload[2..]).into_owned();
    Some(CloseFrame {
        code,
        reason: reason.into(),
    })
}

fn encode_close_frame(frame: Option<&CloseFrame>) -> Vec<u8> {
    let Some(frame) = frame else {
        return Vec::new();
    };
    let reason_bytes = frame.reason.as_bytes();
    let mut out = Vec::with_capacity(2 + reason_bytes.len().min(123));
    out.extend_from_slice(&frame.code.to_be_bytes());
    out.extend_from_slice(&reason_bytes[..reason_bytes.len().min(123)]);
    out
}

fn connection_header_tokens(headers: &HeaderMap) -> Vec<String> {
    headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect()
}

fn is_static_hop_header(name: &str) -> bool {
    name.eq_ignore_ascii_case("connection")
        || name.eq_ignore_ascii_case("keep-alive")
        || name.eq_ignore_ascii_case("proxy-connection")
        || name.eq_ignore_ascii_case("transfer-encoding")
        || name.eq_ignore_ascii_case("te")
        || name.eq_ignore_ascii_case("trailer")
        || name.eq_ignore_ascii_case("upgrade")
}

fn is_praxis_set_cookie(raw: &str) -> bool {
    let cookie_name = raw.split_once('=').map_or(raw, |(name, _)| name).trim();
    cookie_name
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("praxis_"))
}

fn strip_praxis_cookies(raw: &str) -> Option<String> {
    let kept: Vec<&str> = raw
        .split(';')
        .map(str::trim)
        .filter(|part| {
            if part.is_empty() {
                return false;
            }
            let name = part.split_once('=').map_or(*part, |(n, _)| n).trim();
            !name.to_ascii_lowercase().starts_with("praxis_")
        })
        .collect();
    (!kept.is_empty()).then(|| kept.join("; "))
}

fn rewrite_location(id: &str, port: u16, raw: &str) -> String {
    let loc = raw.trim();
    let prefix = format!("/api/ports/{id}");
    if loc.starts_with('/') && !loc.starts_with("//") {
        if loc == prefix || loc.starts_with(&format!("{prefix}/")) {
            return loc.to_owned();
        }
        return format!("{prefix}{loc}");
    }
    for host in ["127.0.0.1", "localhost"] {
        let origin = format!("http://{host}:{port}");
        if loc.len() >= origin.len() && loc[..origin.len()].eq_ignore_ascii_case(&origin) {
            let rest = &loc[origin.len()..];
            if rest.is_empty() {
                return format!("{prefix}/");
            }
            if rest.starts_with('/') {
                return format!("{prefix}{rest}");
            }
            if rest.starts_with('?') || rest.starts_with('#') {
                return format!("{prefix}/{rest}");
            }
        }
    }
    loc.to_owned()
}

fn ws_accept_key(client_key: &str) -> String {
    let mut input = Vec::with_capacity(client_key.len() + WS_GUID.len());
    input.extend_from_slice(client_key.as_bytes());
    input.extend_from_slice(WS_GUID);
    STANDARD.encode(sha1_digest(&input))
}

/// FIPS 180-4 SHA-1 used exclusively for RFC 6455 `Sec-WebSocket-Accept` verification.
fn sha1_digest(data: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x6745_2301;
    let mut h1: u32 = 0xEFCD_AB89;
    let mut h2: u32 = 0x98BA_DCFE;
    let mut h3: u32 = 0x1032_5476;
    let mut h4: u32 = 0xC3D2_E1F0;

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for block in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 80];
        for (i, word) in block.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }

        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDCu32),
                _ => (b ^ c ^ d, 0xCA62_C1D6u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    let mut out = [0u8; 20];
    out[0..4].copy_from_slice(&h0.to_be_bytes());
    out[4..8].copy_from_slice(&h1.to_be_bytes());
    out[8..12].copy_from_slice(&h2.to_be_bytes());
    out[12..16].copy_from_slice(&h3.to_be_bytes());
    out[16..20].copy_from_slice(&h4.to_be_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_proxy_path_splits_id_slash_and_rest() {
        let bare = parse_proxy_path("/api/ports/p-0123456789ab").unwrap();
        assert_eq!(bare.id, "p-0123456789ab");
        assert!(!bare.has_trailing_slash);
        assert_eq!(bare.upstream_path, "/");

        let root = parse_proxy_path("/api/ports/p-0123456789ab/").unwrap();
        assert_eq!(root.id, "p-0123456789ab");
        assert!(root.has_trailing_slash);
        assert_eq!(root.upstream_path, "/");

        let asset = parse_proxy_path("/api/ports/p-0123456789ab/assets/app.js").unwrap();
        assert_eq!(asset.id, "p-0123456789ab");
        assert!(asset.has_trailing_slash);
        assert_eq!(asset.upstream_path, "/assets/app.js");

        assert!(parse_proxy_path("/api/ports/").is_none());
        assert!(parse_proxy_path("/api/ports/bad..id/").is_none());
    }

    #[test]
    fn strip_praxis_cookies_removes_only_praxis_prefixed() {
        assert_eq!(
            strip_praxis_cookies("praxis_web_3847=abc; session=xyz; praxis_foo=1").as_deref(),
            Some("session=xyz")
        );
        assert_eq!(strip_praxis_cookies("praxis_web_3847=abc"), None);
    }

    #[test]
    fn rewrite_location_handles_root_relative_and_loopback_urls() {
        assert_eq!(
            rewrite_location("p-123", 3000, "/login?next=/app"),
            "/api/ports/p-123/login?next=/app"
        );
        assert_eq!(
            rewrite_location("p-123", 3000, "http://127.0.0.1:3000/dashboard"),
            "/api/ports/p-123/dashboard"
        );
        assert_eq!(
            rewrite_location("p-123", 3000, "http://localhost:3000"),
            "/api/ports/p-123/"
        );
        assert_eq!(
            rewrite_location("p-123", 3000, "https://example.com/auth"),
            "https://example.com/auth"
        );
        assert_eq!(
            rewrite_location("p-123", 3000, "//cdn.example.com/a.js"),
            "//cdn.example.com/a.js"
        );
    }

    #[test]
    fn ws_accept_key_matches_rfc6455_vector() {
        assert_eq!(
            ws_accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[tokio::test]
    async fn build_http_response_drops_praxis_prefixed_set_cookie_headers() {
        let info = ForwardedPortInfo {
            id: "p-1".to_owned(),
            port: 3000,
            label: None,
        };
        let head = ParsedHttpHead {
            status: StatusCode::OK,
            headers: vec![
                (
                    "Set-Cookie".to_owned(),
                    "praxis_web_3847=evil; Path=/".to_owned(),
                ),
                (
                    "set-cookie".to_owned(),
                    "  PRAXIS_admin=1; HttpOnly".to_owned(),
                ),
                ("Set-Cookie".to_owned(), "session=ok; Path=/".to_owned()),
            ],
        };
        let (_client, server) = tokio::io::duplex(64);
        let resp = build_http_response(&info, true, head, Vec::new(), Box::new(server));
        let cookies: Vec<&str> = resp
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .collect();
        assert_eq!(cookies, vec!["session=ok; Path=/"]);
    }

    #[test]
    fn proxy_strips_only_praxis_authorization_token() {
        let (auth, _, _) = super::super::auth::AuthManager::new(super::super::auth::AuthConfig {
            port: 3847,
            token: Some("praxis-secret".to_owned()),
            no_auth: false,
            trusted_proxies: Vec::new(),
            trusted_clients: Vec::new(),
            allowed_origins: Vec::new(),
        });
        let (no_auth, _, _) =
            super::super::auth::AuthManager::new(super::super::auth::AuthConfig {
                port: 3847,
                token: None,
                no_auth: true,
                trusted_proxies: Vec::new(),
                trusted_clients: Vec::new(),
                allowed_origins: Vec::new(),
            });

        let mut praxis_headers = HeaderMap::new();
        praxis_headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer praxis-secret"),
        );
        let http_praxis = String::from_utf8(build_http_request_bytes(
            &Method::GET,
            "/",
            3000,
            &praxis_headers,
            b"",
            &auth,
        ))
        .unwrap();
        assert!(!http_praxis.to_ascii_lowercase().contains("authorization:"));
        let ws_praxis = String::from_utf8(build_ws_upgrade_request(
            "/",
            3000,
            &praxis_headers,
            "k",
            &auth,
        ))
        .unwrap();
        assert!(!ws_praxis.to_ascii_lowercase().contains("authorization:"));

        let mut upstream_headers = HeaderMap::new();
        upstream_headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Basic dXNlcjpwYXNz"),
        );
        let http_basic = String::from_utf8(build_http_request_bytes(
            &Method::GET,
            "/",
            3000,
            &upstream_headers,
            b"",
            &auth,
        ))
        .unwrap();
        assert!(http_basic.contains("authorization: Basic dXNlcjpwYXNz\r\n"));

        let mut upstream_bearer = HeaderMap::new();
        upstream_bearer.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer other-app-token"),
        );
        let ws_bearer = String::from_utf8(build_ws_upgrade_request(
            "/",
            3000,
            &upstream_bearer,
            "k",
            &auth,
        ))
        .unwrap();
        assert!(ws_bearer.contains("authorization: Bearer other-app-token\r\n"));

        let http_no_auth = String::from_utf8(build_http_request_bytes(
            &Method::GET,
            "/",
            3000,
            &upstream_bearer,
            b"",
            &no_auth,
        ))
        .unwrap();
        assert!(http_no_auth.contains("authorization: Bearer other-app-token\r\n"));
    }
}
