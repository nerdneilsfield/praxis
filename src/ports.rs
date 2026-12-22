//! Daemon-owned local port forwarding registry and TCP tunnel/HTTP proxy helpers.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fmt,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::mpsc,
    task::JoinHandle,
};

pub const MAX_PORTS: usize = 32;
pub const MAX_TUNNELS: usize = 128;
pub const MAX_TUNNEL_WRITE_BYTES: usize = 1024 * 1024;
pub const MAX_HTTP_PROXY_BODY_BYTES: usize = 16 * 1024 * 1024;

const TUNNEL_READ_CHUNK: usize = 32 * 1024;
const TUNNEL_CHANNEL_CAP: usize = 64;
const TUNNEL_WRITE_CAP: usize = 64;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const HTTP_PROXY_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_HTTP_HEAD_BYTES: usize = 64 * 1024;

/// Metadata for a daemon-forwarded local loopback port.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ForwardedPort {
    pub id: String,
    pub port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    pub created_at: i64,
}

impl ForwardedPort {
    /// Gateway path prefix served by `praxis web` for this forwarded port.
    pub fn proxy_path(&self) -> String {
        format!("/api/ports/{}/", self.id)
    }
}

/// Live events emitted by an open TCP tunnel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TunnelEvent {
    Data(Vec<u8>),
    Closed,
}

/// Buffered HTTP request passed to [`PortManager::proxy_http_request`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HttpProxyRequest {
    pub method: String,
    pub path: String,
    #[serde(default)]
    pub headers: Vec<(String, String)>,
    #[serde(default)]
    pub body: Vec<u8>,
}

/// Buffered HTTP response returned by [`PortManager::proxy_http_request`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HttpProxyResponse {
    pub status: u16,
    #[serde(default)]
    pub headers: Vec<(String, String)>,
    #[serde(default)]
    pub body: Vec<u8>,
}

/// Structured port-forwarding errors mapped cleanly to RPC error codes.
#[derive(Debug)]
pub enum PortError {
    NotFound(String),
    Limit(String),
    Invalid(String),
    Failed(String),
}

impl fmt::Display for PortError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(m) | Self::Limit(m) | Self::Invalid(m) | Self::Failed(m) => {
                f.write_str(m)
            }
        }
    }
}

impl std::error::Error for PortError {}

pub type PortResult<T> = std::result::Result<T, PortError>;

struct PortRecord {
    info: ForwardedPort,
    seq: u64,
}

struct TunnelEntry {
    port_id: String,
    write_tx: mpsc::Sender<Vec<u8>>,
    reader_task: JoinHandle<()>,
    writer_task: JoinHandle<()>,
}

impl TunnelEntry {
    fn terminate(self) {
        self.reader_task.abort();
        self.writer_task.abort();
        drop(self.write_tx);
    }
}

/// Thread-safe registry of forwarded loopback ports and active TCP tunnels.
pub struct PortManager {
    ports: Mutex<HashMap<String, PortRecord>>,
    tunnels: Arc<Mutex<HashMap<String, TunnelEntry>>>,
    next_seq: AtomicU64,
}

impl Default for PortManager {
    fn default() -> Self {
        Self::new()
    }
}

impl PortManager {
    pub fn new() -> Self {
        Self {
            ports: Mutex::new(HashMap::new()),
            tunnels: Arc::new(Mutex::new(HashMap::new())),
            next_seq: AtomicU64::new(1),
        }
    }

    /// Register (or idempotently update) a forwarded local port on `127.0.0.1:<port>`.
    pub fn forward(
        &self,
        port: u16,
        label: Option<String>,
        session_id: Option<String>,
        workspace: Option<String>,
    ) -> PortResult<ForwardedPort> {
        if port == 0 {
            return Err(PortError::Invalid(
                "invalid port: must be 1..=65535".to_owned(),
            ));
        }

        let label = normalize_opt(label);
        let session_id = normalize_opt(session_id);
        let workspace = normalize_opt(workspace);

        let mut map = self.ports.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = map
            .values_mut()
            .find(|rec| rec.info.port == port && rec.info.session_id == session_id)
        {
            if let Some(new_label) = label {
                existing.info.label = Some(new_label);
            }
            return Ok(existing.info.clone());
        }

        if map.len() >= MAX_PORTS {
            return Err(PortError::Limit(format!(
                "maximum forwarded ports reached ({MAX_PORTS})"
            )));
        }

        let id = loop {
            let candidate = format!("p-{:012x}", rand::random::<u64>() & 0xffff_ffff_ffff);
            if !map.contains_key(&candidate) {
                break candidate;
            }
        };
        let seq = self.next_seq.fetch_add(1, Ordering::Relaxed);
        let info = ForwardedPort {
            id: id.clone(),
            port,
            label,
            session_id,
            workspace,
            created_at: crate::schedule::now_millis(),
        };
        map.insert(
            id,
            PortRecord {
                info: info.clone(),
                seq,
            },
        );
        tracing::info!(
            port_id = %info.id,
            port = info.port,
            session_id = ?info.session_id,
            "forwarded local port"
        );
        Ok(info)
    }

    /// List active forwarded ports sorted by `created_at` descending.
    pub fn list(&self, session_id: Option<&str>) -> Vec<ForwardedPort> {
        let session_filter = session_id.map(str::trim).filter(|s| !s.is_empty());
        let map = self.ports.lock().unwrap_or_else(|e| e.into_inner());
        let mut records: Vec<(i64, u64, ForwardedPort)> = map
            .values()
            .filter(|rec| {
                session_filter.is_none_or(|sid| rec.info.session_id.as_deref() == Some(sid))
            })
            .map(|rec| (rec.info.created_at, rec.seq, rec.info.clone()))
            .collect();
        records.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
        records.into_iter().map(|(_, _, info)| info).collect()
    }

    /// Look up an active forwarded port by exact ID or unique prefix.
    pub fn get(&self, id: &str) -> PortResult<ForwardedPort> {
        let map = self.ports.lock().unwrap_or_else(|e| e.into_inner());
        resolve_port_in_map(&map, id).map(|rec| rec.info.clone())
    }

    /// Remove a forwarded port (exact or unique prefix) and close all of its active tunnels.
    pub fn close(&self, id: &str) -> PortResult<ForwardedPort> {
        let removed = {
            let mut map = self.ports.lock().unwrap_or_else(|e| e.into_inner());
            let canonical_id = resolve_port_in_map(&map, id)?.info.id.clone();
            map.remove(&canonical_id)
                .map(|rec| rec.info)
                .ok_or_else(|| PortError::NotFound(format!("unknown forwarded port {id}")))?
        };

        let to_close: Vec<TunnelEntry> = {
            let mut tunnels = self.tunnels.lock().unwrap_or_else(|e| e.into_inner());
            let matching_ids: Vec<String> = tunnels
                .iter()
                .filter(|(_, entry)| entry.port_id == removed.id)
                .map(|(conn_id, _)| conn_id.clone())
                .collect();
            matching_ids
                .into_iter()
                .filter_map(|conn_id| tunnels.remove(&conn_id))
                .collect()
        };
        for entry in to_close {
            entry.terminate();
        }
        tracing::info!(
            port_id = %removed.id,
            port = removed.port,
            "closed forwarded local port"
        );
        Ok(removed)
    }

    /// Close all active tunnels and clear all forwarded port registrations.
    pub fn shutdown_all(&self) {
        let port_count = {
            let mut map = self.ports.lock().unwrap_or_else(|e| e.into_inner());
            let len = map.len();
            map.clear();
            len
        };
        let entries: Vec<TunnelEntry> = {
            let mut tunnels = self.tunnels.lock().unwrap_or_else(|e| e.into_inner());
            tunnels.drain().map(|(_, entry)| entry).collect()
        };
        if port_count > 0 || !entries.is_empty() {
            tracing::info!(
                ports = port_count,
                tunnels = entries.len(),
                "shutting down forwarded ports"
            );
        }
        for entry in entries {
            entry.terminate();
        }
    }

    /// Open a full-duplex TCP tunnel strictly to `127.0.0.1:<port>` for the given forward.
    pub async fn open_tunnel(
        &self,
        port_id: &str,
    ) -> PortResult<(String, mpsc::Receiver<TunnelEvent>)> {
        let target = self.get(port_id)?;
        {
            let tunnels = self.tunnels.lock().unwrap_or_else(|e| e.into_inner());
            if tunnels.len() >= MAX_TUNNELS {
                return Err(PortError::Limit(format!(
                    "maximum active port tunnels reached ({MAX_TUNNELS})"
                )));
            }
        }

        // Always connect strictly to loopback 127.0.0.1:<port>, never arbitrary hosts.
        let stream = tokio::time::timeout(
            CONNECT_TIMEOUT,
            TcpStream::connect(("127.0.0.1", target.port)),
        )
        .await
        .map_err(|_| {
            PortError::Failed(format!("timed out connecting to 127.0.0.1:{}", target.port))
        })?
        .map_err(|err| {
            PortError::Failed(format!(
                "failed to connect to 127.0.0.1:{}: {err}",
                target.port
            ))
        })?;
        let _ = stream.set_nodelay(true);

        let (mut tcp_read, mut tcp_write) = stream.into_split();
        let (event_tx, event_rx) = mpsc::channel::<TunnelEvent>(TUNNEL_CHANNEL_CAP);
        let (write_tx, mut write_rx) = mpsc::channel::<Vec<u8>>(TUNNEL_WRITE_CAP);

        let ports_guard = self.ports.lock().unwrap_or_else(|e| e.into_inner());
        if !ports_guard.contains_key(&target.id) {
            return Err(PortError::NotFound(format!(
                "unknown forwarded port {port_id}"
            )));
        }
        let mut tunnels = self.tunnels.lock().unwrap_or_else(|e| e.into_inner());
        if tunnels.len() >= MAX_TUNNELS {
            return Err(PortError::Limit(format!(
                "maximum active port tunnels reached ({MAX_TUNNELS})"
            )));
        }
        let conn_id = loop {
            let candidate = format!("ptun-{:012x}", rand::random::<u64>() & 0xffff_ffff_ffff);
            if !tunnels.contains_key(&candidate) {
                break candidate;
            }
        };

        let writer_conn_id = conn_id.clone();
        let writer_task = tokio::spawn(async move {
            while let Some(chunk) = write_rx.recv().await {
                if chunk.is_empty() {
                    continue;
                }
                if let Err(err) = tcp_write.write_all(&chunk).await {
                    tracing::debug!(conn_id = %writer_conn_id, error = %err, "port tunnel write failed");
                    break;
                }
                if write_rx.is_empty()
                    && let Err(err) = tcp_write.flush().await
                {
                    tracing::debug!(conn_id = %writer_conn_id, error = %err, "port tunnel flush failed");
                    break;
                }
            }
            let _ = tcp_write.shutdown().await;
        });

        let reader_conn_id = conn_id.clone();
        let tunnels_ref = Arc::clone(&self.tunnels);
        let reader_task = tokio::spawn(async move {
            let mut buf = vec![0u8; TUNNEL_READ_CHUNK];
            loop {
                match tcp_read.read(&mut buf).await {
                    Ok(0) => break,
                    Ok(n) => {
                        if event_tx
                            .send(TunnelEvent::Data(buf[..n].to_vec()))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    Err(err) => {
                        tracing::debug!(conn_id = %reader_conn_id, error = %err, "port tunnel read failed");
                        break;
                    }
                }
            }
            let _ = event_tx.send(TunnelEvent::Closed).await;
            let mut map = tunnels_ref.lock().unwrap_or_else(|e| e.into_inner());
            map.remove(&reader_conn_id);
        });

        tunnels.insert(
            conn_id.clone(),
            TunnelEntry {
                port_id: target.id,
                write_tx,
                reader_task,
                writer_task,
            },
        );
        drop(tunnels);
        drop(ports_guard);

        Ok((conn_id, event_rx))
    }

    /// Enqueue bytes to be written to an active tunnel.
    pub async fn write_tunnel(&self, conn_id: &str, bytes: Vec<u8>) -> PortResult<()> {
        if bytes.len() > MAX_TUNNEL_WRITE_BYTES {
            return Err(PortError::Limit(format!(
                "tunnel write exceeds maximum size ({MAX_TUNNEL_WRITE_BYTES} bytes)"
            )));
        }
        let write_tx = {
            let tunnels = self.tunnels.lock().unwrap_or_else(|e| e.into_inner());
            tunnels
                .get(conn_id)
                .map(|entry| entry.write_tx.clone())
                .ok_or_else(|| PortError::NotFound(format!("unknown port tunnel {conn_id}")))?
        };
        if bytes.is_empty() {
            return Ok(());
        }
        write_tx
            .send(bytes)
            .await
            .map_err(|_| PortError::Failed(format!("port tunnel {conn_id} is closed")))
    }

    /// Close an active tunnel, aborting its reader task and draining or aborting its writer task.
    pub fn close_tunnel(&self, conn_id: &str) -> PortResult<()> {
        let entry = {
            let mut tunnels = self.tunnels.lock().unwrap_or_else(|e| e.into_inner());
            tunnels
                .remove(conn_id)
                .ok_or_else(|| PortError::NotFound(format!("unknown port tunnel {conn_id}")))?
        };
        entry.reader_task.abort();
        drop(entry.write_tx);
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let mut writer_task = entry.writer_task;
            handle.spawn(async move {
                if tokio::time::timeout(Duration::from_secs(2), &mut writer_task)
                    .await
                    .is_err()
                {
                    writer_task.abort();
                }
            });
        } else {
            entry.writer_task.abort();
        }
        Ok(())
    }

    /// Perform one buffered HTTP/1.1 request against `127.0.0.1:<port>` for RPC proxy callers.
    pub async fn proxy_http_request(
        &self,
        id: &str,
        req: HttpProxyRequest,
    ) -> PortResult<HttpProxyResponse> {
        let target = self.get(id)?;
        let method = req.method.trim().to_ascii_uppercase();
        if method.is_empty() || !is_http_token(&method) {
            return Err(PortError::Invalid(format!(
                "invalid HTTP method: {:?}",
                req.method
            )));
        }
        let path = if req.path.is_empty() {
            "/".to_owned()
        } else {
            req.path
        };
        if !path.starts_with('/') || path.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0) {
            return Err(PortError::Invalid(format!("invalid HTTP path: {path:?}")));
        }
        if req.body.len() > MAX_HTTP_PROXY_BODY_BYTES {
            return Err(PortError::Limit(format!(
                "HTTP proxy request body exceeds {MAX_HTTP_PROXY_BODY_BYTES} bytes"
            )));
        }

        let mut wire = Vec::with_capacity(512 + req.body.len());
        wire.extend_from_slice(format!("{method} {path} HTTP/1.1\r\n").as_bytes());
        wire.extend_from_slice(format!("Host: 127.0.0.1:{}\r\n", target.port).as_bytes());
        wire.extend_from_slice(b"Connection: close\r\n");

        for (name, value) in &req.headers {
            let trimmed_name = name.trim();
            if trimmed_name.is_empty() || !is_http_token(trimmed_name) {
                continue;
            }
            if value.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0) {
                continue;
            }
            if is_stripped_hop_header(trimmed_name)
                || trimmed_name.eq_ignore_ascii_case("host")
                || trimmed_name.eq_ignore_ascii_case("content-length")
            {
                continue;
            }
            if trimmed_name.eq_ignore_ascii_case("cookie") {
                if let Some(filtered) = strip_praxis_cookies(value) {
                    wire.extend_from_slice(format!("Cookie: {filtered}\r\n").as_bytes());
                }
                continue;
            }
            wire.extend_from_slice(trimmed_name.as_bytes());
            wire.extend_from_slice(b": ");
            wire.extend_from_slice(value.as_bytes());
            wire.extend_from_slice(b"\r\n");
        }

        if !req.body.is_empty() || matches!(method.as_str(), "POST" | "PUT" | "PATCH") {
            wire.extend_from_slice(format!("Content-Length: {}\r\n", req.body.len()).as_bytes());
        }
        wire.extend_from_slice(b"\r\n");
        wire.extend_from_slice(&req.body);

        tokio::time::timeout(HTTP_PROXY_TIMEOUT, async move {
            let mut stream = TcpStream::connect(("127.0.0.1", target.port))
                .await
                .map_err(|err| {
                    PortError::Failed(format!(
                        "failed to connect to 127.0.0.1:{}: {err}",
                        target.port
                    ))
                })?;
            let _ = stream.set_nodelay(true);
            stream
                .write_all(&wire)
                .await
                .map_err(|err| PortError::Failed(format!("upstream HTTP write failed: {err}")))?;
            stream
                .flush()
                .await
                .map_err(|err| PortError::Failed(format!("upstream HTTP flush failed: {err}")))?;

            read_http_response(&mut stream, method == "HEAD").await
        })
        .await
        .map_err(|_| {
            PortError::Failed(format!(
                "timed out waiting for HTTP response from 127.0.0.1:{}",
                target.port
            ))
        })?
    }
}

impl Drop for PortManager {
    fn drop(&mut self) {
        self.shutdown_all();
    }
}

fn resolve_port_in_map<'a>(
    map: &'a HashMap<String, PortRecord>,
    raw_id: &str,
) -> PortResult<&'a PortRecord> {
    let id = raw_id.trim();
    if id.is_empty() {
        return Err(PortError::NotFound(format!(
            "unknown forwarded port {raw_id}"
        )));
    }
    if let Some(exact) = map.get(id) {
        return Ok(exact);
    }
    let mut matches = map.values().filter(|rec| rec.info.id.starts_with(id));
    let Some(first) = matches.next() else {
        return Err(PortError::NotFound(format!(
            "unknown forwarded port {raw_id}"
        )));
    };
    if matches.next().is_some() {
        return Err(PortError::Invalid(format!(
            "ambiguous forwarded port {raw_id}"
        )));
    }
    Ok(first)
}

fn normalize_opt(value: Option<String>) -> Option<String> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn is_http_token(s: &str) -> bool {
    !s.is_empty()
        && s.bytes().all(|b| {
            matches!(
                b,
                b'!' | b'#' | b'$' | b'%' | b'&' | b'\'' | b'*' | b'+' | b'-' | b'.' | b'^'
                    | b'_' | b'`' | b'|' | b'~' | b'0'..=b'9' | b'A'..=b'Z' | b'a'..=b'z'
            )
        })
}

fn is_stripped_hop_header(name: &str) -> bool {
    name.eq_ignore_ascii_case("connection")
        || name.eq_ignore_ascii_case("keep-alive")
        || name.eq_ignore_ascii_case("proxy-connection")
        || name.eq_ignore_ascii_case("transfer-encoding")
        || name.eq_ignore_ascii_case("te")
        || name.eq_ignore_ascii_case("trailer")
        || name.eq_ignore_ascii_case("upgrade")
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

async fn read_http_response<R: AsyncRead + Unpin>(
    stream: &mut R,
    is_head: bool,
) -> PortResult<HttpProxyResponse> {
    let mut buf = Vec::with_capacity(4096);
    let mut temp = [0u8; 4096];

    let (status, headers, mut remainder) = loop {
        let header_end = find_header_end(&buf);
        if let Some((end_idx, sep_len)) = header_end {
            let head_bytes = &buf[..end_idx];
            let (status, headers) = parse_http_head(head_bytes)?;
            if (100..200).contains(&status) && status != 101 {
                let consumed = end_idx + sep_len;
                buf.drain(..consumed);
                continue;
            }
            let rem = buf[end_idx + sep_len..].to_vec();
            break (status, headers, rem);
        }
        if buf.len() >= MAX_HTTP_HEAD_BYTES {
            return Err(PortError::Failed(
                "upstream HTTP response headers exceed limit".to_owned(),
            ));
        }
        let n = stream
            .read(&mut temp)
            .await
            .map_err(|err| PortError::Failed(format!("upstream HTTP read failed: {err}")))?;
        if n == 0 {
            return Err(PortError::Failed(
                "upstream closed connection before sending HTTP headers".to_owned(),
            ));
        }
        buf.extend_from_slice(&temp[..n]);
    };

    let mut is_chunked = false;
    let mut content_length: Option<usize> = None;
    let mut out_headers = Vec::with_capacity(headers.len());
    for (name, value) in headers {
        if name.eq_ignore_ascii_case("transfer-encoding")
            && value.to_ascii_lowercase().contains("chunked")
        {
            is_chunked = true;
            continue;
        }
        if name.eq_ignore_ascii_case("content-length") {
            if let Ok(len) = value.trim().parse::<usize>() {
                content_length = Some(len);
            }
            continue;
        }
        if is_stripped_hop_header(&name) {
            continue;
        }
        out_headers.push((name, value));
    }

    if is_head || matches!(status, 101 | 204 | 304) {
        return Ok(HttpProxyResponse {
            status,
            headers: out_headers,
            body: Vec::new(),
        });
    }

    let body = if is_chunked {
        read_chunked_body(&mut remainder, stream).await?
    } else if let Some(len) = content_length {
        if len > MAX_HTTP_PROXY_BODY_BYTES {
            return Err(PortError::Limit(format!(
                "HTTP proxy response body exceeds {MAX_HTTP_PROXY_BODY_BYTES} bytes"
            )));
        }
        read_exact_len_body(remainder, stream, len).await?
    } else {
        read_eof_body(remainder, stream).await?
    };

    Ok(HttpProxyResponse {
        status,
        headers: out_headers,
        body,
    })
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

fn parse_http_head(head: &[u8]) -> PortResult<(u16, Vec<(String, String)>)> {
    let text = std::str::from_utf8(head)
        .map_err(|_| PortError::Failed("upstream HTTP headers are not valid UTF-8".to_owned()))?;
    let mut lines = text.split('\n').map(|l| l.trim_end_matches('\r'));
    let status_line = lines
        .next()
        .ok_or_else(|| PortError::Failed("missing HTTP status line".to_owned()))?;
    let mut parts = status_line.splitn(3, ' ');
    let version = parts.next().unwrap_or_default();
    if !version.starts_with("HTTP/1.") {
        return Err(PortError::Failed(format!(
            "unsupported upstream HTTP version: {version}"
        )));
    }
    let status_str = parts
        .next()
        .ok_or_else(|| PortError::Failed("missing HTTP status code".to_owned()))?;
    let status = status_str
        .parse::<u16>()
        .map_err(|_| PortError::Failed(format!("invalid HTTP status code: {status_str}")))?;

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
    Ok((status, headers))
}

async fn read_exact_len_body<R: AsyncRead + Unpin>(
    mut remainder: Vec<u8>,
    stream: &mut R,
    len: usize,
) -> PortResult<Vec<u8>> {
    if remainder.len() >= len {
        remainder.truncate(len);
        return Ok(remainder);
    }
    let mut body = Vec::with_capacity(len);
    body.extend_from_slice(&remainder);
    let mut buf = [0u8; 8192];
    while body.len() < len {
        let want = (len - body.len()).min(buf.len());
        let n = stream
            .read(&mut buf[..want])
            .await
            .map_err(|err| PortError::Failed(format!("upstream HTTP body read failed: {err}")))?;
        if n == 0 {
            return Err(PortError::Failed(
                "upstream closed HTTP body prematurely".to_owned(),
            ));
        }
        body.extend_from_slice(&buf[..n]);
    }
    Ok(body)
}

async fn read_eof_body<R: AsyncRead + Unpin>(
    mut body: Vec<u8>,
    stream: &mut R,
) -> PortResult<Vec<u8>> {
    if body.len() > MAX_HTTP_PROXY_BODY_BYTES {
        return Err(PortError::Limit(format!(
            "HTTP proxy response body exceeds {MAX_HTTP_PROXY_BODY_BYTES} bytes"
        )));
    }
    let mut buf = [0u8; 8192];
    loop {
        let n = stream
            .read(&mut buf)
            .await
            .map_err(|err| PortError::Failed(format!("upstream HTTP body read failed: {err}")))?;
        if n == 0 {
            return Ok(body);
        }
        if body.len() + n > MAX_HTTP_PROXY_BODY_BYTES {
            return Err(PortError::Limit(format!(
                "HTTP proxy response body exceeds {MAX_HTTP_PROXY_BODY_BYTES} bytes"
            )));
        }
        body.extend_from_slice(&buf[..n]);
    }
}

async fn read_chunked_body<R: AsyncRead + Unpin>(
    buf: &mut Vec<u8>,
    stream: &mut R,
) -> PortResult<Vec<u8>> {
    let mut out = Vec::new();
    let mut tmp = [0u8; 8192];
    loop {
        let line = loop {
            if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                let raw = buf[..=pos].to_vec();
                buf.drain(..=pos);
                break raw;
            }
            if buf.len() >= 4096 {
                return Err(PortError::Failed(
                    "invalid chunked encoding: chunk header too long".to_owned(),
                ));
            }
            let n = stream
                .read(&mut tmp)
                .await
                .map_err(|err| PortError::Failed(format!("upstream chunked read failed: {err}")))?;
            if n == 0 {
                return Err(PortError::Failed(
                    "upstream closed chunked stream unexpectedly".to_owned(),
                ));
            }
            buf.extend_from_slice(&tmp[..n]);
        };
        let line_str = std::str::from_utf8(&line)
            .map_err(|_| PortError::Failed("invalid UTF-8 in chunk size line".to_owned()))?
            .trim_end_matches(['\r', '\n']);
        let size_hex = line_str.split(';').next().unwrap_or_default().trim();
        let size = usize::from_str_radix(size_hex, 16)
            .map_err(|_| PortError::Failed(format!("invalid HTTP chunk size: {size_hex:?}")))?;
        if size == 0 {
            return Ok(out);
        }
        if out.len() + size > MAX_HTTP_PROXY_BODY_BYTES {
            return Err(PortError::Limit(format!(
                "HTTP proxy response body exceeds {MAX_HTTP_PROXY_BODY_BYTES} bytes"
            )));
        }
        let needed = size + 2; // chunk bytes + trailing CRLF
        while buf.len() < needed {
            let n = stream
                .read(&mut tmp)
                .await
                .map_err(|err| PortError::Failed(format!("upstream chunked read failed: {err}")))?;
            if n == 0 {
                return Err(PortError::Failed(
                    "upstream closed chunked stream mid-chunk".to_owned(),
                ));
            }
            buf.extend_from_slice(&tmp[..n]);
        }
        out.extend_from_slice(&buf[..size]);
        if &buf[size..size + 2] == b"\r\n" {
            buf.drain(..size + 2);
        } else if buf[size] == b'\n' {
            buf.drain(..size + 1);
        } else {
            return Err(PortError::Failed(
                "invalid chunked encoding: missing CRLF after chunk".to_owned(),
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn forward_validation_idempotency_and_prefix_lookup() {
        let mgr = PortManager::new();
        assert!(matches!(
            mgr.forward(0, None, None, None),
            Err(PortError::Invalid(_))
        ));

        let p1 = mgr
            .forward(
                3000,
                Some("vite".to_owned()),
                Some("sess-1".to_owned()),
                Some("/tmp/ws".to_owned()),
            )
            .unwrap();
        assert!(p1.id.starts_with("p-"));
        assert_eq!(p1.id.len(), 14);
        assert_eq!(p1.proxy_path(), format!("/api/ports/{}/", p1.id));

        // Idempotent for same (port, session_id), updating label if provided.
        let p1_again = mgr
            .forward(
                3000,
                Some("frontend".to_owned()),
                Some("sess-1".to_owned()),
                None,
            )
            .unwrap();
        assert_eq!(p1_again.id, p1.id);
        assert_eq!(p1_again.label.as_deref(), Some("frontend"));

        // Different session_id creates a distinct entry even for same port.
        let p2 = mgr
            .forward(3000, None, Some("sess-2".to_owned()), None)
            .unwrap();
        assert_ne!(p2.id, p1.id);

        assert_eq!(mgr.list(Some("sess-1")).len(), 1);
        assert_eq!(mgr.list(None).len(), 2);

        // Exact and unique prefix lookup.
        assert_eq!(mgr.get(&p1.id).unwrap().id, p1.id);
        assert!(matches!(mgr.get("p-"), Err(PortError::Invalid(_))));
        assert!(matches!(
            mgr.get("p-doesnotexist"),
            Err(PortError::NotFound(_))
        ));

        let closed = mgr.close(&p1.id).unwrap();
        assert_eq!(closed.id, p1.id);
        assert!(matches!(mgr.get(&p1.id), Err(PortError::NotFound(_))));
    }

    #[test]
    fn forward_enforces_max_ports() {
        let mgr = PortManager::new();
        for i in 1..=MAX_PORTS {
            mgr.forward(4000 + i as u16, None, None, None).unwrap();
        }
        assert!(matches!(
            mgr.forward(5000, None, None, None),
            Err(PortError::Limit(_))
        ));
    }

    #[tokio::test]
    async fn tunnel_round_trip_and_close() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 64];
            let n = sock.read(&mut buf).await.unwrap();
            sock.write_all(&buf[..n]).await.unwrap();
            sock.shutdown().await.unwrap();
        });

        let mgr = PortManager::new();
        let fwd = mgr.forward(addr.port(), None, None, None).unwrap();
        let (conn_id, mut rx) = mgr.open_tunnel(&fwd.id).await.unwrap();
        mgr.write_tunnel(&conn_id, b"hello tunnel".to_vec())
            .await
            .unwrap();

        let mut received = Vec::new();
        while let Some(ev) = rx.recv().await {
            match ev {
                TunnelEvent::Data(bytes) => received.extend_from_slice(&bytes),
                TunnelEvent::Closed => break,
            }
        }
        assert_eq!(received, b"hello tunnel");
        server.await.unwrap();
        mgr.close(&fwd.id).unwrap();
    }

    #[tokio::test]
    async fn proxy_http_request_handles_chunked_and_strips_praxis_cookies() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut req_buf = Vec::new();
            let mut tmp = [0u8; 1024];
            loop {
                let n = sock.read(&mut tmp).await.unwrap();
                if n == 0 {
                    break;
                }
                req_buf.extend_from_slice(&tmp[..n]);
                if req_buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            let req_text = String::from_utf8_lossy(&req_buf);
            assert!(req_text.contains(&format!("Host: 127.0.0.1:{}\r\n", addr.port())));
            assert!(!req_text.contains("praxis_web_"));
            assert!(req_text.contains("Cookie: app_theme=dark"));

            let resp = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Type: text/plain\r\n\r\n5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";
            sock.write_all(resp).await.unwrap();
        });

        let mgr = PortManager::new();
        let fwd = mgr.forward(addr.port(), None, None, None).unwrap();
        let res = mgr
            .proxy_http_request(
                &fwd.id,
                HttpProxyRequest {
                    method: "GET".to_owned(),
                    path: "/test?a=1".to_owned(),
                    headers: vec![
                        ("Host".to_owned(), "evil.example".to_owned()),
                        (
                            "Cookie".to_owned(),
                            "praxis_web_3847=secret; app_theme=dark".to_owned(),
                        ),
                    ],
                    body: Vec::new(),
                },
            )
            .await
            .unwrap();

        assert_eq!(res.status, 200);
        assert_eq!(res.body, b"hello world");
        server.await.unwrap();
    }
}
