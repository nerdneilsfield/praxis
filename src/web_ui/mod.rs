//! Embedded Web UI HTTP/WebSocket gateway (`praxis web`).
//!
//! Connects to the Praxis Daemon over its local Unix socket (or `--remote` SSH proxy)
//! in owner mode and exposes:
//! - `/ws` — 1:1 JSON-RPC 2.0 WebSocket relay with CSWSH origin guard & heartbeat
//! - `/api/auth/*` — password/token login, reusable pairing codes, port-scoped HttpOnly cookies
//! - `/api/blobs/*`, `/api/artifacts/*`, `/api/files/raw` — raw binary media & download streaming
//! - `/*` — embedded single-binary SPA assets compiled from `web/dist/`

pub mod assets;
pub mod auth;
pub mod media;
pub mod ports;
pub mod upstream;
pub mod ws;

use crate::{Result, cli_style, rpc::client::RpcTarget};
use auth::{AuthConfig, AuthManager, IpRule, parse_ip_rules};
use axum::{
    Router,
    extract::DefaultBodyLimit,
    http::StatusCode,
    routing::{any, delete, get, post},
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
    /// Disable authentication (ONLY permitted on loopback addresses; also `PRAXIS_WEB_NO_AUTH=1`)
    #[arg(long)]
    pub no_auth: bool,
    /// Explicitly disable authentication even on non-loopback addresses (INSECURE; also `PRAXIS_WEB_UNSAFE_NO_AUTH=1`)
    #[arg(long)]
    pub unsafe_no_auth: bool,
    /// Open the pairing URL in the default browser after startup
    #[arg(long)]
    pub open: bool,
    /// Trust `X-Forwarded-Proto`/`X-Forwarded-Host`/`X-Forwarded-For` from any reverse proxy
    /// (also `PRAXIS_WEB_TRUST_PROXY=1`; prefer `--trust-proxies` to restrict to specific IPs/CIDRs/hosts)
    #[arg(long)]
    pub trust_proxy: bool,
    /// Comma-separated or repeatable list of trusted proxy IPs, CIDRs, or hostnames
    /// (e.g. `127.0.0.1,192.168.14.0/24,proxy.example.com`; also `PRAXIS_WEB_TRUST_PROXIES`)
    #[arg(long, value_name = "IP_CIDR_OR_HOST_LIST")]
    pub trust_proxies: Vec<String>,
    /// Comma-separated or repeatable list of client IPs, CIDRs, or hostnames allowed without login
    /// (e.g. `192.168.14.0/24,192.168.14.5` or `any`; also `PRAXIS_WEB_TRUST_CLIENTS`)
    #[arg(
        long,
        visible_alias = "trust-client",
        value_name = "IP_CIDR_OR_HOST_LIST"
    )]
    pub trust_clients: Vec<String>,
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
    /// Print a single-line JSON readiness payload to stdout once listening
    #[arg(long)]
    pub ready_json: bool,
    /// Exit cleanly when stdin reaches EOF (for desktop host lifecycle management)
    #[arg(long)]
    pub exit_on_stdin_eof: bool,
    /// Fall back to an OS-assigned ephemeral port on loopback if the requested port is in use
    #[arg(long)]
    pub fallback_ephemeral: bool,
}

#[derive(Clone)]
pub struct AppState {
    pub auth: Arc<AuthManager>,
    pub upstream: Arc<Upstream>,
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

/// Validate bind/auth options, prepare state, and construct a bound listener + router.
pub async fn prepare(
    args: &WebArgs,
    target: RpcTarget,
    default_workspace: Option<String>,
) -> Result<(TcpListener, Router, PreparedInfo)> {
    let no_auth = args.no_auth || env_flag("PRAXIS_WEB_NO_AUTH");
    let unsafe_no_auth = args.unsafe_no_auth || env_flag("PRAXIS_WEB_UNSAFE_NO_AUTH");

    if no_auth && !unsafe_no_auth && !args.bind.ip().is_loopback() {
        tracing::warn!(bind = %args.bind, "refused --no-auth on non-loopback address");
        return Err(format!(
            "--no-auth is only allowed on loopback addresses (127.0.0.1 / ::1), refusing to bind {} (use --trust-client 192.168.x.0/24 for a LAN subnet, or --unsafe-no-auth to disable auth on all interfaces)",
            args.bind
        )
        .into());
    }

    let trust_proxy_all = args.trust_proxy || env_flag("PRAXIS_WEB_TRUST_PROXY");
    let mut proxy_specs = args.trust_proxies.clone();
    if let Ok(val) = std::env::var("PRAXIS_WEB_TRUST_PROXIES")
        && !val.trim().is_empty()
    {
        proxy_specs.push(val);
    }
    let mut trusted_proxies = parse_ip_rules(&proxy_specs)?;
    if trust_proxy_all && !trusted_proxies.contains(&IpRule::Any) {
        trusted_proxies.insert(0, IpRule::Any);
    }

    let mut client_specs = args.trust_clients.clone();
    for env_key in ["PRAXIS_WEB_TRUST_CLIENT", "PRAXIS_WEB_TRUST_CLIENTS"] {
        if let Ok(val) = std::env::var(env_key)
            && !val.trim().is_empty()
        {
            client_specs.push(val);
        }
    }
    let trusted_clients = parse_ip_rules(&client_specs)?;

    let effective_no_auth =
        no_auth || unsafe_no_auth || trusted_clients.iter().any(|r| matches!(r, IpRule::Any));

    let listener = match TcpListener::bind(args.bind).await {
        Ok(l) => l,
        Err(err)
            if args.fallback_ephemeral
                && args.bind.ip().is_loopback()
                && err.kind() == std::io::ErrorKind::AddrInUse =>
        {
            let fallback_addr = SocketAddr::new(args.bind.ip(), 0);
            tracing::warn!(
                requested = %args.bind,
                fallback = %fallback_addr,
                "requested port is in use; falling back to ephemeral port"
            );
            TcpListener::bind(fallback_addr).await.map_err(|fb_err| {
                tracing::error!(bind = %fallback_addr, error = %fb_err, "failed to bind fallback ephemeral port");
                format!(
                    "failed to bind {fallback_addr} (fallback from {}): {fb_err}",
                    args.bind
                )
            })?
        }
        Err(err) => {
            tracing::error!(bind = %args.bind, error = %err, "failed to bind web server");
            return Err(format!("failed to bind {}: {err}", args.bind).into());
        }
    };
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

    let state_dir: Option<std::path::PathBuf> = match &target {
        #[cfg(feature = "local")]
        RpcTarget::Local { state_dir, .. } => Some(state_dir.clone()),
        RpcTarget::Remote { .. } => crate::config::resolve_state_dir(None).ok(),
    };

    let (auth_manager, generated_token, pair_code) = AuthManager::new_with_state_dir(
        AuthConfig {
            port: local_addr.port(),
            token,
            no_auth: effective_no_auth,
            trusted_proxies: trusted_proxies.clone(),
            trusted_clients: trusted_clients.clone(),
            allowed_origins,
        },
        state_dir.as_deref(),
    );

    let remote_host = target.remote_host().map(str::to_owned);
    let upstream = Arc::new(Upstream::new(target));
    // Warm up daemon connection on startup (starts local daemon if needed).
    upstream.ensure_ready().await?;

    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let local_url = format_local_url(local_addr);
    let state = Arc::new(AppState {
        auth: Arc::new(auth_manager),
        upstream,
        allow_daemon_stop: args.allow_daemon_stop,
        default_workspace,
        remote_host: remote_host.clone(),
        local_url,
        local_ports: Arc::new(ports::LocalPortForwards::new()),
        shutdown: shutdown_rx,
    });

    let router = build_router(state);
    let info = PreparedInfo {
        local_addr,
        generated_token,
        pair_code,
        no_auth: effective_no_auth,
        trusted_proxies,
        trusted_clients,
        remote_host,
        shutdown_tx,
    };
    Ok((listener, router, info))
}

pub struct PreparedInfo {
    pub local_addr: SocketAddr,
    pub generated_token: Option<String>,
    pub pair_code: Option<String>,
    pub no_auth: bool,
    pub trusted_proxies: Vec<IpRule>,
    pub trusted_clients: Vec<IpRule>,
    pub remote_host: Option<String>,
    pub shutdown_tx: tokio::sync::watch::Sender<bool>,
}

/// Run the `praxis web` server until interrupted by Ctrl+C / SIGTERM.
pub async fn run(
    args: WebArgs,
    target: RpcTarget,
    default_workspace: Option<String>,
) -> Result<()> {
    let (listener, router, info) = prepare(&args, target, default_workspace).await?;
    let auth_mode = if info.no_auth {
        "none"
    } else if info.generated_token.is_some() {
        "generated_token"
    } else {
        "configured_token"
    };
    tracing::info!(
        addr = %info.local_addr,
        auth_mode,
        has_pair_code = info.pair_code.is_some(),
        trusted_proxies = ?info.trusted_proxies.iter().map(ToString::to_string).collect::<Vec<_>>(),
        trusted_clients = ?info.trusted_clients.iter().map(ToString::to_string).collect::<Vec<_>>(),
        no_auth = info.no_auth,
        allow_daemon_stop = args.allow_daemon_stop,
        remote = ?info.remote_host,
        "praxis web listening"
    );
    let open_url = print_startup_banner(&args, &info);
    if args.ready_json {
        use std::io::Write as _;
        let payload = serde_json::json!({
            "version": env!("CARGO_PKG_VERSION"),
            "url": format_local_url(info.local_addr),
            "port": info.local_addr.port(),
            "pair_code": info.pair_code,
            "no_auth": info.no_auth,
            "remote": info.remote_host,
        });
        let mut out = std::io::stdout().lock();
        writeln!(out, "{payload}")?;
        out.flush()?;
    }

    if args.open {
        let _ = webbrowser::open(&open_url);
    }

    let shutdown_tx = info.shutdown_tx.clone();
    let exit_on_stdin_eof = args.exit_on_stdin_eof;
    let shutdown = async move {
        shutdown_signal(exit_on_stdin_eof).await;
        let _ = shutdown_tx.send(true);
    };

    if let Err(err) = axum::serve(
        listener,
        router.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown)
    .await
    {
        tracing::error!(addr = %info.local_addr, error = %err, "web server error");
        return Err(format!("web server error: {err}").into());
    }
    tracing::info!(addr = %info.local_addr, "praxis web stopped");
    Ok(())
}

async fn shutdown_signal(exit_on_stdin_eof: bool) {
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

    let stdin_eof = async move {
        if !exit_on_stdin_eof {
            std::future::pending::<()>().await;
            return;
        }
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let _ = std::thread::Builder::new()
            .name("praxis-web-stdin-eof".to_owned())
            .spawn(move || {
                use std::io::Read as _;
                let mut stdin = std::io::stdin().lock();
                let mut buf = [0u8; 256];
                loop {
                    match stdin.read(&mut buf) {
                        Ok(0) => break,
                        Ok(_) => {}
                        Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
                        Err(_) => break,
                    }
                }
                let _ = tx.send(());
            });
        let _ = rx.await;
    };

    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
        () = stdin_eof => {}
    }
}

fn format_local_url(addr: SocketAddr) -> String {
    if addr.ip().is_ipv6() && addr.ip().is_loopback() {
        format!("http://[::1]:{}", addr.port())
    } else {
        format!("http://127.0.0.1:{}", addr.port())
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
    let local_base = format_local_url(info.local_addr);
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

    if !info.trusted_proxies.is_empty() {
        let joined = info
            .trusted_proxies
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        eprintln!("  {} {}", s.dim("trust proxy:"), s.accent(&joined));
    }
    if !info.trusted_clients.is_empty() && !info.no_auth {
        let joined = info
            .trusted_clients
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        eprintln!(
            "  {} {} {}",
            s.dim("trust client:"),
            s.warn(&joined),
            s.dim("(no login required)")
        );
    }

    if info.no_auth {
        let auth_note = if info.local_addr.ip().is_loopback() {
            "disabled (--no-auth, loopback only)"
        } else {
            "DISABLED on non-loopback (--unsafe-no-auth / --trust-client any) — ANY reachable client has full owner access"
        };
        eprintln!("  {} {}", s.dim("auth:"), s.warn(auth_note));
    } else {
        if let Some(code) = &info.pair_code {
            let pair_url = if info.local_addr.ip().is_loopback() {
                format!("{local_base}/?pair={code}")
            } else {
                share_url.clone()
            };
            eprintln!(
                "  {} {} {}",
                s.dim("pair (30m):"),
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
            s.warn("web/dist not embedded (run `(cd web && bun install && bun run build)` or use Vite dev server)")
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

fn env_flag(name: &str) -> bool {
    std::env::var(name).ok().is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct Wrapper {
        #[command(flatten)]
        web: WebArgs,
    }

    #[test]
    fn web_args_distinguishes_trust_proxy_bool_and_trust_proxies_list() {
        let bare = Wrapper::try_parse_from(["web", "--trust-proxy"]).unwrap();
        assert!(bare.web.trust_proxy);
        assert!(bare.web.trust_proxies.is_empty());

        let multi = Wrapper::try_parse_from([
            "web",
            "--trust-proxies",
            "127.0.0.1,192.168.14.0/24",
            "--trust-proxies",
            "10.0.0.0/8,localhost",
            "--trust-clients",
            "192.168.14.0/24,192.168.14.5",
            "--trust-client",
            "fd00::/8",
            "--unsafe-no-auth",
        ])
        .unwrap();
        assert!(!multi.web.trust_proxy);
        let parsed_proxies = parse_ip_rules(&multi.web.trust_proxies).unwrap();
        assert!(
            parsed_proxies
                .iter()
                .any(|r| r.matches("192.168.14.99".parse().unwrap()))
        );
        assert!(
            parsed_proxies
                .iter()
                .any(|r| r.matches("10.1.2.3".parse().unwrap()))
        );
        let parsed_clients = parse_ip_rules(&multi.web.trust_clients).unwrap();
        assert_eq!(parsed_clients.len(), 3);
        assert!(multi.web.unsafe_no_auth);
    }

    #[test]
    fn format_local_url_handles_ipv4_and_ipv6_loopback() {
        assert_eq!(
            format_local_url("127.0.0.1:3847".parse().unwrap()),
            "http://127.0.0.1:3847"
        );
        assert_eq!(
            format_local_url("0.0.0.0:3847".parse().unwrap()),
            "http://127.0.0.1:3847"
        );
        assert_eq!(
            format_local_url("[::1]:3847".parse().unwrap()),
            "http://[::1]:3847"
        );
        assert_eq!(
            format_local_url("[::]:3847".parse().unwrap()),
            "http://127.0.0.1:3847"
        );
    }
}
