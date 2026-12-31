//! `praxis web` host adapter: command line, environment, the daemon path and the
//! process lifecycle. The gateway itself is `praxis-web`.

mod cloudflare;
pub mod upstream;

use crate::{Result, cli_style, rpc::client::RpcTarget};
use auth::{IpRule, parse_ip_rules};
use axum::{Router, serve::ListenerExt};
use clap::Args;
pub use praxis_web::{AppState, PreparedInfo, assets, auth, build_router, ports};
use praxis_web::{GatewayOptions, format_local_url, open};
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
    /// Sign in as an independent Tailscale device and also serve Web on its private IP
    #[arg(long, env = "PRAXIS_WEB_TAILSCALE", value_parser = clap::builder::BoolishValueParser::new())]
    pub tailscale: bool,
    /// Skip Web login only on the built-in Tailscale listener (full owner access)
    #[arg(long, requires = "tailscale")]
    pub tailscale_no_auth: bool,
    /// Publish this authenticated Web gateway on a temporary trycloudflare.com URL
    #[arg(long, conflicts_with = "cloudflare_token_file")]
    pub cloudflare: bool,
    /// Publish this authenticated Web gateway on a named tunnel (token file)
    #[arg(long, env = "PRAXIS_WEB_CLOUDFLARE_TOKEN_FILE")]
    pub cloudflare_token_file: Option<std::path::PathBuf>,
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

/// Apply the command line and environment, choose where the daemon is reached and where
/// pairing state lives, then open the gateway.
pub async fn prepare(
    args: &WebArgs,
    target: RpcTarget,
    default_workspace: Option<String>,
) -> Result<(TcpListener, Arc<AppState>, PreparedInfo)> {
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

    if args.tailscale
        && !args.tailscale_no_auth
        && (no_auth || unsafe_no_auth || !trusted_clients.is_empty())
    {
        return Err("Tailscale Web defaults to login. Remove global login exceptions or explicitly use --tailscale-no-auth for tailnet access.".into());
    }
    if (args.cloudflare || args.cloudflare_token_file.is_some())
        && (no_auth || unsafe_no_auth || !trusted_clients.is_empty())
    {
        return Err(
            "Cloudflare Web requires login. Remove no-auth and trusted-client exceptions.".into(),
        );
    }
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
    let remote_host = target.remote_host().map(str::to_owned);

    open(
        GatewayOptions {
            bind: args.bind,
            fallback_ephemeral: args.fallback_ephemeral,
            token,
            no_auth: no_auth
                || unsafe_no_auth
                || trusted_clients
                    .iter()
                    .any(|rule| matches!(rule, IpRule::Any)),
            trusted_proxies,
            trusted_clients,
            allowed_origins,
            allow_daemon_stop: args.allow_daemon_stop,
            state_dir,
            default_workspace,
            remote_host,
        },
        Arc::new(Upstream::new(target)),
    )
    .await
}

/// Run the `praxis web` server until interrupted by Ctrl+C / SIGTERM.
pub async fn run(
    args: WebArgs,
    target: RpcTarget,
    default_workspace: Option<String>,
) -> Result<()> {
    let (listener, state, info) = prepare(&args, target, default_workspace).await?;
    let router = build_router(state.clone());
    let mut shutdown = Box::pin(shutdown_signal(args.exit_on_stdin_eof));
    let private = if args.tailscale {
        let keys = info
            .state_dir
            .as_ref()
            .ok_or("Tailscale Web needs a local state directory")?
            .join("web")
            .join("tailscale.json");
        let node = praxis_network::Tailnet::from_env();
        let network = tokio::select! {
            result = node.join(&keys, true) => result?,
            () = &mut shutdown => return Ok(()),
        };
        let socket = network.listen(info.local_addr.port()).await?;
        let url = format!("http://{}", socket.local_addr());
        Some((network, praxis_network::Listener::from(socket), url))
    } else {
        None
    };
    let tail_url = private.as_ref().map(|(_, _, url)| url.as_str());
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
    let open_url = print_startup_banner(&args, &info, tail_url);
    if args.ready_json {
        use std::io::Write as _;
        let mut payload = serde_json::json!({
            "version": env!("CARGO_PKG_VERSION"),
            "url": format_local_url(info.local_addr),
            "port": info.local_addr.port(),
            "pair_code": info.pair_code,
            "no_auth": info.no_auth,
            "remote": info.remote_host,
        });
        if let Some(url) = tail_url {
            payload["tailscale_url"] = url.into();
            payload["tailscale_no_auth"] = args.tailscale_no_auth.into();
        }
        let mut out = std::io::stdout().lock();
        writeln!(out, "{payload}")?;
        out.flush()?;
    }

    if args.open {
        let _ = webbrowser::open(&open_url);
    }

    let shutdown_tx = info.shutdown_tx.clone();
    let shutdown = async move {
        shutdown.await;
        let _ = shutdown_tx.send(true);
    };

    let tunnel = cloudflare::run(
        args.cloudflare,
        args.cloudflare_token_file,
        info.local_addr,
        router.clone(),
    );
    let serve = axum::serve(
        listener,
        router.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown);
    let result = tokio::select! {
        result = serve => result,
        result = tunnel => return result,
        result = async {
            let Some((_device, socket, _)) = private else { return std::future::pending().await; };
            let app = tailnet_router(state, info.local_addr.port(), args.tailscale_no_auth);
            // Axum's TapIo forwards the virtual listener's remote address as ConnectInfo.
            axum::serve(socket.tap_io(|_| {}), app.into_make_service_with_connect_info::<SocketAddr>()).await
        } => result,
    };
    if let Err(err) = result {
        tracing::error!(addr = %info.local_addr, error = %err, "web server error");
        return Err(format!("web server error: {err}").into());
    }
    tracing::info!(addr = %info.local_addr, "praxis web stopped");
    Ok(())
}

fn tailnet_router(state: Arc<AppState>, port: u16, no_auth: bool) -> Router {
    if !no_auth {
        return build_router(state);
    }
    let (auth, _, _) = auth::AuthManager::new(auth::AuthConfig {
        port,
        token: None,
        no_auth: true,
        trusted_proxies: vec![],
        trusted_clients: vec![],
        allowed_origins: vec![],
    });
    build_router(Arc::new(AppState {
        auth: Arc::new(auth),
        ..(*state).clone()
    }))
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

fn print_startup_banner(args: &WebArgs, info: &PreparedInfo, tail_url: Option<&str>) -> String {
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

    if let Some(url) = tail_url {
        eprintln!("  {} {}", s.dim("tailscale:"), s.accent(url));
        if args.tailscale_no_auth {
            eprintln!("  {}", s.warn("Every device that can reach this tailnet port has owner access without Web login."));
            share_url = url.to_owned();
        } else {
            share_url = format!("{url}{pair_suffix}");
        }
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
        eprintln!("  {} {}", s.dim("local auth:"), s.warn(auth_note));
    } else {
        if let Some(code) = &info.pair_code {
            let pair_url = if args.tailscale_no_auth
                || (tail_url.is_none() && info.local_addr.ip().is_loopback())
            {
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
        && (tail_url.is_some() || !info.local_addr.ip().is_loopback())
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

    #[tokio::test]
    async fn tailscale_auth_is_scoped_to_the_private_listener() {
        use axum::{
            body::{Body, to_bytes},
            extract::ConnectInfo,
            http::{Request, StatusCode},
        };
        use tower::ServiceExt;

        let (auth, _, _) = auth::AuthManager::new(auth::AuthConfig {
            port: 3847,
            token: Some("owner".into()),
            no_auth: false,
            trusted_clients: vec![],
            trusted_proxies: vec![],
            allowed_origins: vec![],
        });
        let state = Arc::new(AppState {
            auth: Arc::new(auth),
            upstream: Arc::new(Upstream::new(RpcTarget::Remote {
                host: "unused".into(),
            })),
            allow_daemon_stop: false,
            default_workspace: None,
            remote_host: None,
            local_url: "http://127.0.0.1:3847".into(),
            local_ports: Arc::new(ports::LocalPortForwards::new()),
            shutdown: tokio::sync::watch::channel(false).1,
        });
        let peer = ConnectInfo("100.64.0.2:1234".parse::<SocketAddr>().unwrap());
        let private = tailnet_router(state.clone(), 3847, true);
        let protected = tailnet_router(state.clone(), 3847, false);
        for (app, token, expected) in [
            (private.clone(), "", true),
            (build_router(state), "", false),
            (protected.clone(), "", false),
            (protected, "Bearer owner", true),
        ] {
            let req = Request::get("/api/auth/status")
                .extension(peer)
                .header("authorization", token)
                .body(Body::empty())
                .unwrap();
            let res = app.oneshot(req).await.unwrap();
            let bytes = to_bytes(res.into_body(), 4096).await.unwrap();
            let status: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(status["authenticated"], expected);
        }
        let foreign = Request::post("/api/auth/login")
            .extension(peer)
            .header("host", "100.64.0.1:3847")
            .header("origin", "https://foreign.example")
            .header("content-type", "application/json")
            .body(Body::from(r#"{"token":"owner"}"#))
            .unwrap();
        assert_eq!(
            private.oneshot(foreign).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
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
