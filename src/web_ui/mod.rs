//! Embedded Web UI HTTP/WebSocket gateway (`praxis web`).
//!
//! Connects to the Praxis Daemon over its local Unix socket (or `--remote` SSH proxy)
//! in owner mode and exposes:
//! - `/ws` — 1:1 JSON-RPC 2.0 WebSocket relay with CSWSH origin guard & heartbeat
//! - `/api/auth/*` — password/token login, one-time pairing codes, port-scoped HttpOnly cookies
//! - `/api/blobs/*`, `/api/artifacts/*`, `/api/files/raw` — raw binary media & download streaming
//! - `/*` — embedded single-binary SPA assets compiled from `web/dist/`

pub mod assets;
pub mod auth;
pub mod media;
pub mod upstream;
pub mod ws;

use crate::{Result, cli_style, rpc::client::RpcTarget};
use auth::{AuthConfig, AuthManager};
use axum::{
    Router,
    extract::DefaultBodyLimit,
    http::StatusCode,
    routing::{get, post},
};
use clap::Args;
use std::{
    net::{IpAddr, SocketAddr},
    sync::Arc,
};
use tokio::net::TcpListener;
use upstream::Upstream;

/// CLI arguments for `praxis web`.
#[derive(Args, Debug, Clone)]
pub struct WebArgs {
    /// Address and port to listen on (e.g. `127.0.0.1:3847` or `0.0.0.0:3847` for LAN/Tailscale)
    #[arg(long, default_value = "127.0.0.1:3847", value_name = "ADDR")]
    pub bind: SocketAddr,
    /// Access token/password (also read from `PRAXIS_WEB_TOKEN`; auto-generated when omitted)
    #[arg(long, value_name = "TOKEN")]
    pub token: Option<String>,
    /// Disable authentication (ONLY permitted on loopback addresses such as 127.0.0.1)
    #[arg(long)]
    pub no_auth: bool,
    /// Open the pairing URL in the default browser after startup
    #[arg(long)]
    pub open: bool,
    /// Trust `X-Forwarded-Proto` and `X-Forwarded-Host` from a reverse proxy (e.g. Tailscale Serve / Caddy)
    #[arg(long)]
    pub trust_proxy: bool,
    /// Extra allowed browser `Origin` headers (repeatable)
    #[arg(long, value_name = "ORIGIN")]
    pub allowed_origin: Vec<String>,
    /// Development frontend dev-server `Origin` (e.g. `http://localhost:5173`)
    #[arg(long, value_name = "ORIGIN")]
    pub dev_origin: Option<String>,
    /// Allow browser clients to invoke `daemon/stop` (disabled by default)
    #[arg(long)]
    pub allow_daemon_stop: bool,
    /// Do not print a QR code for mobile pairing in the terminal
    #[arg(long)]
    pub no_qr: bool,
}

#[derive(Clone)]
pub struct AppState {
    pub auth: Arc<AuthManager>,
    pub upstream: Arc<Upstream>,
    pub allow_daemon_stop: bool,
    pub default_workspace: Option<String>,
    pub remote_host: Option<String>,
    pub local_url: String,
}

/// Build the Axum router for the Web UI gateway (also used directly by integration tests).
pub fn build_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/healthz", get(|| async { StatusCode::OK }))
        .route("/api/auth/status", get(auth::status_handler))
        .route("/api/auth/pair", post(auth::pair_handler))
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
        .fallback(get(assets::static_handler))
        .layer(DefaultBodyLimit::max(16 * 1024 * 1024))
        .with_state(state)
}

/// Validate bind/auth options, prepare state, and construct a bound listener + router.
pub async fn prepare(
    args: &WebArgs,
    target: RpcTarget,
    default_workspace: Option<String>,
) -> Result<(TcpListener, Router, PreparedInfo)> {
    if args.no_auth && !args.bind.ip().is_loopback() {
        return Err(format!(
            "--no-auth is only allowed on loopback addresses (127.0.0.1 / ::1), refusing to bind {}",
            args.bind
        )
        .into());
    }

    let listener = TcpListener::bind(args.bind)
        .await
        .map_err(|err| format!("failed to bind {}: {err}", args.bind))?;
    let local_addr = listener.local_addr()?;

    let mut allowed_origins = args.allowed_origin.clone();
    if let Some(dev) = &args.dev_origin {
        allowed_origins.push(dev.clone());
    }

    let token = args.token.clone().or_else(|| {
        std::env::var("PRAXIS_WEB_TOKEN")
            .ok()
            .filter(|v| !v.is_empty())
    });

    let (auth_manager, generated_token, pair_code) = AuthManager::new(AuthConfig {
        port: local_addr.port(),
        token,
        no_auth: args.no_auth,
        trust_proxy: args.trust_proxy,
        allowed_origins,
    });

    let remote_host = target.remote_host().map(str::to_owned);
    let upstream = Arc::new(Upstream::new(target));
    // Warm up daemon connection on startup (starts local daemon if needed).
    upstream.ensure_ready().await?;

    let local_url = format!("http://127.0.0.1:{}", local_addr.port());
    let state = Arc::new(AppState {
        auth: Arc::new(auth_manager),
        upstream,
        allow_daemon_stop: args.allow_daemon_stop,
        default_workspace,
        remote_host: remote_host.clone(),
        local_url,
    });

    let router = build_router(state);
    let info = PreparedInfo {
        local_addr,
        generated_token,
        pair_code,
        no_auth: args.no_auth,
        remote_host,
    };
    Ok((listener, router, info))
}

pub struct PreparedInfo {
    pub local_addr: SocketAddr,
    pub generated_token: Option<String>,
    pub pair_code: Option<String>,
    pub no_auth: bool,
    pub remote_host: Option<String>,
}

/// Run the `praxis web` server until interrupted by Ctrl+C / SIGTERM.
pub async fn run(
    args: WebArgs,
    target: RpcTarget,
    default_workspace: Option<String>,
) -> Result<()> {
    let (listener, router, info) = prepare(&args, target, default_workspace).await?;
    let open_url = print_startup_banner(&args, &info);

    if args.open {
        let _ = webbrowser::open(&open_url);
    }

    axum::serve(
        listener,
        router.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await
    .map_err(|err| format!("web server error: {err}"))?;
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
    }
}

fn display_host(ip: IpAddr) -> String {
    if ip.is_unspecified() {
        detect_lan_ipv4().unwrap_or_else(|| "127.0.0.1".to_owned())
    } else if ip.is_ipv6() {
        format!("[{ip}]")
    } else {
        ip.to_string()
    }
}

/// Best-effort local non-loopback IPv4 discovery using a non-sending UDP socket connect.
fn detect_lan_ipv4() -> Option<String> {
    let sock = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("192.0.2.1:80").ok()?;
    let ip = sock.local_addr().ok()?.ip();
    if !ip.is_loopback() && !ip.is_unspecified() {
        Some(ip.to_string())
    } else {
        None
    }
}

fn print_startup_banner(args: &WebArgs, info: &PreparedInfo) -> String {
    let s = cli_style::Style::stderr();
    let port = info.local_addr.port();
    let local_base = format!("http://127.0.0.1:{port}");
    let pair_suffix = info
        .pair_code
        .as_deref()
        .map(|code| format!("/?pair={code}"))
        .unwrap_or_default();
    let open_url = format!("{local_base}{pair_suffix}");

    let version_label = format!("v{}", env!("CARGO_PKG_VERSION"));
    #[cfg(feature = "local")]
    let bin_label = "praxis web";
    #[cfg(not(feature = "local"))]
    let bin_label = "praxis-remote web";
    eprintln!("{} {}", s.bold(bin_label), s.dim(&version_label));
    eprintln!("  {} {}", s.dim("local:"), s.accent(&local_base));
    if let Some(host) = &info.remote_host {
        eprintln!("  {} {}", s.dim("remote:"), s.accent(host));
    }

    let mut share_url = open_url.clone();
    if !info.local_addr.ip().is_loopback() {
        let lan_host = display_host(info.local_addr.ip());
        let lan_base = format!("http://{lan_host}:{port}");
        share_url = format!("{lan_base}{pair_suffix}");
        eprintln!("  {} {}", s.dim("network:"), s.accent(&lan_base));
    }

    if info.no_auth {
        eprintln!(
            "  {} {}",
            s.dim("auth:"),
            s.warn("disabled (--no-auth, loopback only)")
        );
    } else {
        if let Some(code) = &info.pair_code {
            let pair_url = if info.local_addr.ip().is_loopback() {
                format!("{local_base}/?pair={code}")
            } else {
                share_url.clone()
            };
            eprintln!(
                "  {} {} {}",
                s.dim("pair (5m, 1-use):"),
                s.ok(&pair_url),
                s.dim("click to sign in")
            );
        }
        if let Some(tok) = &info.generated_token {
            eprintln!("  {} {}", s.dim("token:"), s.bold(tok));
        } else {
            eprintln!(
                "  {} {}",
                s.dim("token:"),
                s.dim("configured via --token / PRAXIS_WEB_TOKEN")
            );
        }
    }

    if !assets::has_embedded_ui() {
        eprintln!(
            "  {} {}",
            s.dim("ui:"),
            s.warn("web/dist not embedded (run `bun --cwd web install && bun --cwd web run build` or use Vite dev server)")
        );
    }

    if !args.no_qr
        && !info.local_addr.ip().is_loopback()
        && !info.no_auth
        && let Some(qr) = auth::render_qr_terminal(&share_url)
    {
        eprintln!("\n{qr}");
    }

    open_url
}
