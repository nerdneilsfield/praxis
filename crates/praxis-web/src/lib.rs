//! Embedded Web UI HTTP/WebSocket gateway.
//!
//! The gateway owns browser authentication, the 1:1 JSON-RPC WebSocket relay, raw media
//! and upload endpoints, the reverse proxy for daemon-forwarded ports and the embedded
//! single-binary SPA assets (`web/dist`). It reaches a daemon only through [`DaemonLink`];
//! choosing the daemon path, starting it and the command line stay with the host.

pub mod assets;
pub mod auth;
pub mod link;
pub mod media;
pub mod ports;
pub mod ws;

use auth::{AuthConfig, AuthManager, IpRule};
use axum::{
    Router,
    extract::DefaultBodyLimit,
    http::StatusCode,
    routing::{any, delete, get, post},
};
use link::DaemonLink;
use std::{net::SocketAddr, path::PathBuf, sync::Arc};
use tokio::net::TcpListener;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Clone)]
pub struct AppState {
    pub auth: Arc<AuthManager>,
    pub upstream: Arc<dyn DaemonLink>,
    pub allow_daemon_stop: bool,
    pub default_workspace: Option<String>,
    pub remote_host: Option<String>,
    pub local_url: String,
    pub local_ports: Arc<ports::LocalPortForwards>,
    pub shutdown: tokio::sync::watch::Receiver<bool>,
}

/// Build the Axum router for the Web UI gateway (also used directly by integration tests).
pub fn build_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/healthz", get(|| async { StatusCode::OK }))
        .route("/api/auth/status", get(auth::status_handler))
        .route("/api/auth/pair", post(auth::pair_handler))
        .route("/api/auth/pair-code", post(auth::pair_code_handler))
        .route("/api/auth/login", post(auth::login_handler))
        .route("/api/auth/logout", post(auth::logout_handler))
        .route("/ws", get(ws::ws_handler))
        .route("/api/blobs/{session_id}/{sha256}", get(media::blob_handler))
        .route("/api/artifacts/token", post(media::artifact_token_handler))
        .route(
            "/api/artifacts/download/{token}",
            get(media::artifact_download_handler),
        )
        .route("/api/files/raw", get(media::file_raw_handler))
        .route(
            "/api/uploads",
            post(media::upload_handler).layer(DefaultBodyLimit::disable()),
        )
        .route("/api/uploads/status", get(media::upload_status_handler))
        .route(
            "/api/local-ports",
            get(ports::list_local_handler).post(ports::bind_local_handler),
        )
        .route("/api/local-ports/{id}", delete(ports::unbind_local_handler))
        .route(
            "/api/ports/{id}",
            any(ports::proxy_handler).layer(DefaultBodyLimit::disable()),
        )
        .route(
            "/api/ports/{id}/",
            any(ports::proxy_handler).layer(DefaultBodyLimit::disable()),
        )
        .route(
            "/api/ports/{id}/{*path}",
            any(ports::proxy_handler).layer(DefaultBodyLimit::disable()),
        )
        .fallback(get(assets::static_handler))
        .layer(DefaultBodyLimit::max(16 * 1024 * 1024))
        .with_state(state)
}

/// What the host decided before opening the gateway.
pub struct GatewayOptions {
    pub bind: SocketAddr,
    /// Fall back to an OS-assigned ephemeral port on loopback if the requested port is in use.
    pub fallback_ephemeral: bool,
    pub token: Option<String>,
    /// Authentication is off; the host has already refused this on a non-loopback bind.
    pub no_auth: bool,
    pub trusted_proxies: Vec<IpRule>,
    pub trusted_clients: Vec<IpRule>,
    pub allowed_origins: Vec<String>,
    pub allow_daemon_stop: bool,
    /// Where the auth manager keeps pairing state; `None` keeps it in memory.
    pub state_dir: Option<PathBuf>,
    pub default_workspace: Option<String>,
    pub remote_host: Option<String>,
}

/// Bind, build authentication and connect to the daemon. The caller serves the router.
pub async fn open(
    options: GatewayOptions,
    upstream: Arc<dyn DaemonLink>,
) -> Result<(TcpListener, Arc<AppState>, PreparedInfo)> {
    let listener = match TcpListener::bind(options.bind).await {
        Ok(listener) => listener,
        Err(err)
            if options.fallback_ephemeral
                && options.bind.ip().is_loopback()
                && err.kind() == std::io::ErrorKind::AddrInUse =>
        {
            let fallback_addr = SocketAddr::new(options.bind.ip(), 0);
            tracing::warn!(
                requested = %options.bind,
                fallback = %fallback_addr,
                "requested port is in use; falling back to ephemeral port"
            );
            TcpListener::bind(fallback_addr).await.map_err(|fb_err| {
                tracing::error!(bind = %fallback_addr, error = %fb_err, "failed to bind fallback ephemeral port");
                format!("failed to bind {fallback_addr} (fallback from {}): {fb_err}", options.bind)
            })?
        }
        Err(err) => {
            tracing::error!(bind = %options.bind, error = %err, "failed to bind web server");
            return Err(format!("failed to bind {}: {err}", options.bind).into());
        }
    };
    let local_addr = listener.local_addr()?;

    let (auth_manager, generated_token, pair_code) = AuthManager::new_with_state_dir(
        AuthConfig {
            port: local_addr.port(),
            token: options.token,
            no_auth: options.no_auth,
            trusted_proxies: options.trusted_proxies.clone(),
            trusted_clients: options.trusted_clients.clone(),
            allowed_origins: options.allowed_origins,
        },
        options.state_dir.as_deref(),
    );

    // Warm up the daemon connection on startup (a local daemon is started if needed).
    upstream.ensure_ready().await?;

    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let state = Arc::new(AppState {
        auth: Arc::new(auth_manager),
        upstream,
        allow_daemon_stop: options.allow_daemon_stop,
        default_workspace: options.default_workspace,
        remote_host: options.remote_host.clone(),
        local_url: format_local_url(local_addr),
        local_ports: Arc::new(ports::LocalPortForwards::new()),
        shutdown: shutdown_rx,
    });
    let info = PreparedInfo {
        state_dir: options.state_dir,
        local_addr,
        generated_token,
        pair_code,
        no_auth: options.no_auth,
        trusted_proxies: options.trusted_proxies,
        trusted_clients: options.trusted_clients,
        remote_host: options.remote_host,
        shutdown_tx,
    };
    Ok((listener, state, info))
}

pub struct PreparedInfo {
    pub state_dir: Option<PathBuf>,
    pub local_addr: SocketAddr,
    pub generated_token: Option<String>,
    pub pair_code: Option<String>,
    pub no_auth: bool,
    pub trusted_proxies: Vec<IpRule>,
    pub trusted_clients: Vec<IpRule>,
    pub remote_host: Option<String>,
    pub shutdown_tx: tokio::sync::watch::Sender<bool>,
}

pub fn format_local_url(addr: SocketAddr) -> String {
    if addr.ip().is_ipv6() && addr.ip().is_loopback() {
        format!("http://[::1]:{}", addr.port())
    } else {
        format!("http://127.0.0.1:{}", addr.port())
    }
}
