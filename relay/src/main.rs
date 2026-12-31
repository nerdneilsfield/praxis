mod live;
mod registry;

use std::{
    error::Error,
    fs,
    net::SocketAddr,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Json, Router,
    body::Body,
    extract::{DefaultBodyLimit, Request, State},
    http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use clap::Parser;
use live::{Live, Offer, Side};
use praxis_network as network;
use registry::{Registration, Registry};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::{net::TcpListener, time::interval};
use tower_http::cors::CorsLayer;

const SEQUENCE: HeaderName = HeaderName::from_static("x-sequence");
const MAX_BATCH: usize = 256 * 1024;

#[derive(Parser)]
#[command(version)]
enum Cli {
    /// Manage the server's independent Tailscale identity
    Tailscale {
        #[arg(long, env = "PRAXIS_RELAY_STATE_DIR")]
        state_dir: PathBuf,
        #[command(subcommand)]
        command: network::Tailscale,
    },
    /// Run a standalone WireGuard TCP mapping
    Wireguard(network::Wireguard),
    /// Serve the relay over HTTP behind a TLS terminator.
    Serve {
        /// Optional TOML file. PRAXIS_RELAY_* settings override individual entries.
        #[arg(long, env = "PRAXIS_RELAY_CONFIG")]
        config: Option<PathBuf>,
        /// Serve the browser router on a named Cloudflare Tunnel (connector token file)
        #[arg(long, env = "PRAXIS_RELAY_CLOUDFLARE_TOKEN_FILE")]
        cloudflare_token_file: Option<PathBuf>,
        /// Named Cloudflare Tunnel for the host router (protect it with Access)
        #[arg(long, env = "PRAXIS_RELAY_CLOUDFLARE_HOST_TOKEN_FILE")]
        cloudflare_host_token_file: Option<PathBuf>,
        #[command(flatten)]
        link: network::Link,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    bind: SocketAddr,
    public_bind: Option<SocketAddr>,
    public_path: Option<String>,
    state_dir: PathBuf,
    app_origins: Vec<String>,
    max_routes: Option<usize>,
    max_connections: Option<usize>,
}

impl Config {
    fn load(path: Option<PathBuf>) -> Result<Self, Box<dyn Error>> {
        let mut fields = match path {
            Some(path) => fs::read_to_string(path)?.parse::<toml::Table>()?,
            None => toml::Table::new(),
        };
        // Only deployment fields are accepted here. In particular the registration
        // token stays out of the TOML document and any deserialization errors.
        for key in [
            "bind",
            "public_bind",
            "public_path",
            "state_dir",
            "app_origins",
            "max_routes",
            "max_connections",
        ] {
            let name = format!("PRAXIS_RELAY_{}", key.to_ascii_uppercase());
            let raw = match std::env::var(&name) {
                Ok(value) if !value.trim().is_empty() => value,
                Ok(_) | Err(std::env::VarError::NotPresent) => continue,
                Err(_) => return Err(format!("{name} must be UTF-8").into()),
            };
            let value = match key {
                "app_origins" => toml::Value::Array(
                    raw.split(',')
                        .map(|v| toml::Value::from(v.trim()))
                        .collect(),
                ),
                "max_routes" | "max_connections" => toml::Value::Integer(
                    raw.trim()
                        .parse()
                        .map_err(|_| format!("{name} must be an integer"))?,
                ),
                _ => toml::Value::String(raw),
            };
            fields.insert(key.to_owned(), value);
        }
        Ok(fields.try_into()?)
    }
}

#[derive(Clone)]
struct Relay {
    side: Option<Side>,
    registration_token: Option<String>,
    registry: Arc<Mutex<Registry>>,
    live: Arc<Mutex<Live>>,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    network::init_tls();
    let (config, link, browser_token, host_token) = match Cli::parse() {
        Cli::Tailscale { state_dir, command } => {
            return network::tailscale(command, network::identity(&state_dir, "server")).await;
        }
        Cli::Wireguard(args) => return network::wireguard(args).await,
        Cli::Serve {
            config,
            link,
            cloudflare_token_file,
            cloudflare_host_token_file,
        } => (
            Config::load(config)?,
            link,
            cloudflare_token_file,
            cloudflare_host_token_file,
        ),
    };
    if (browser_token.is_some() || host_token.is_some()) && config.public_bind.is_none() {
        return Err(
            "Cloudflare Tunnel requires a separate public_bind to isolate browser and host traffic"
                .into(),
        );
    }
    let (host, public) = routers(
        &config,
        std::env::var("PRAXIS_RELAY_REGISTRATION_TOKEN").ok(),
    )?;
    let private = link
        .open(&network::identity(&config.state_dir, "server"))
        .await?;
    let listener = TcpListener::bind(config.bind).await?;
    let port = listener.local_addr()?.port();
    eprintln!("praxis-relay listening on {}", listener.local_addr()?);
    let browser = public.clone();
    let internal = host.clone();
    let host_edge = cloudflare(host_token, host.clone());
    tokio::select! {
        result = axum::serve(listener, host) => result?,
        result = async {
            let Some(addr) = config.public_bind else { return std::future::pending().await; };
            let listener = TcpListener::bind(addr).await?;
            eprintln!("praxis-relay browser listener on {}", listener.local_addr()?);
            axum::serve(listener, browser).await
        } => result?,
        result = async {
            let Some(net) = private.as_ref() else { return std::future::pending().await; };
            let listener = net.listen(port).await?;
            axum::serve(network::Listener::from(listener), internal).await?;
            Ok::<_, Box<dyn Error>>(())
        } => result?,
        result = cloudflare(browser_token, public) => result?,
        result = host_edge => result?,
    }
    Ok(())
}

async fn cloudflare(path: Option<PathBuf>, router: Router) -> Result<(), Box<dyn Error>> {
    use libcfd::{AxumOrigin, EdgeConnector, EdgeOptions, NamedTunnel, Origin, Tunnel};
    let Some(path) = path else {
        return std::future::pending().await;
    };
    let tunnel = NamedTunnel::from_token(fs::read_to_string(path)?.trim())?;
    let edge = EdgeConnector::new(EdgeOptions::default());
    edge.run(
        Tunnel::named(tunnel),
        Origin::http(AxumOrigin::new(router)),
        std::future::pending(),
    )
    .await?;
    Ok(())
}

fn app_origin(raw: &str) -> Result<HeaderValue, Box<dyn Error>> {
    let uri: Uri = raw.parse()?;
    let scheme = uri.scheme_str().ok_or("missing app_origin scheme")?;
    let authority = uri.authority().ok_or("missing app_origin host")?;
    if !matches!(scheme, "http" | "https")
        || authority.as_str().contains('@')
        || raw != format!("{scheme}://{authority}")
    {
        return Err("app_origin must be an HTTP(S) origin without path or trailing slash".into());
    }
    Ok(raw.parse()?)
}

fn routers(
    config: &Config,
    registration_token: Option<String>,
) -> Result<(Router, Router), Box<dyn Error>> {
    let origins = config
        .app_origins
        .iter()
        .map(|s| app_origin(s))
        .collect::<Result<Vec<_>, _>>()?;
    if origins.is_empty() {
        return Err("app_origins must list at least one trusted Web origin".into());
    }
    let prefix = config.public_path.as_deref().unwrap_or("");
    if !prefix.is_empty()
        && (!prefix.starts_with('/')
            || prefix[1..].split('/').any(|segment| {
                segment.is_empty()
                    || !segment
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            }))
    {
        return Err("public_path must have the form /name or /group/name".into());
    }
    if config.public_bind.is_none() && !prefix.is_empty() {
        return Err(
            "public_path requires public_bind to keep the connector endpoints separate".into(),
        );
    }
    let cors = CorsLayer::new()
        .allow_origin(origins.clone())
        .max_age(Duration::from_secs(600))
        .allow_methods([Method::GET, Method::POST])
        .allow_headers([header::AUTHORIZATION, header::CONTENT_TYPE, SEQUENCE]);

    fs::create_dir_all(&config.state_dir)?;
    let registration_token = registration_token.filter(|v| !v.trim().is_empty());
    if registration_token.is_none() {
        eprintln!(
            "Registration disabled. Set PRAXIS_RELAY_REGISTRATION_TOKEN to register new hosts."
        );
    }
    let mut relay = Relay {
        side: config.public_bind.map(|_| Side::Connector),
        registration_token,
        registry: Arc::new(Mutex::new(Registry::open(
            &config.state_dir,
            config.max_routes.unwrap_or(10_000),
        )?)),
        live: Arc::new(Mutex::new(Live::new(config.max_connections.unwrap_or(128)))),
    };
    let live = Arc::downgrade(&relay.live);
    tokio::spawn(async move {
        let mut tick = interval(Duration::from_secs(1));
        loop {
            tick.tick().await;
            let Some(live) = live.upgrade() else { break };
            live.lock().unwrap().reap();
        }
    });

    // Both listeners share the same ticket queues. Only the host listener owns
    // registration and control. Keep a single listener when public_bind is absent.
    let data = Router::new()
        .route("/v1/down", get(down))
        .route("/v1/up", post(up).layer(DefaultBodyLimit::max(MAX_BATCH)));
    let browser = data
        .clone()
        .route("/v1/open", post(open).layer(DefaultBodyLimit::max(1024)))
        .route_layer(cors)
        .route_layer(middleware::from_fn(move |req: Request, next: Next| {
            let origin = req.headers().get(header::ORIGIN);
            let allowed = origin.is_none_or(|v| origins.contains(v));
            let preflight = req.method() == Method::OPTIONS;
            let method = if req.uri().path().ends_with("/down") {
                Method::GET
            } else {
                Method::POST
            };
            let valid = allowed
                && if preflight {
                    origin.is_some()
                        && req
                            .headers()
                            .get(header::ACCESS_CONTROL_REQUEST_METHOD)
                            .is_some_and(|m| m == method.as_str())
                } else {
                    req.method() == method
                };
            async move {
                if !valid {
                    return StatusCode::NOT_FOUND.into_response();
                }
                next.run(req).await
            }
        }));
    let host = if config.public_bind.is_some() {
        data
    } else {
        browser.clone()
    }
    .merge(
        Router::new()
            .route("/v1/register", post(register))
            .route("/v1/control", get(control))
            .route_layer(middleware::from_fn(host_only)),
    );
    let public = if prefix.is_empty() {
        browser
    } else {
        Router::new().nest(prefix, browser)
    };
    let host = host
        .with_state(relay.clone())
        .layer(middleware::from_fn(protect));
    relay.side = Some(Side::Browser);
    Ok((
        host,
        public.with_state(relay).layer(middleware::from_fn(protect)),
    ))
}

async fn host_only(req: Request, next: Next) -> Response {
    if req.headers().contains_key(header::ORIGIN) || req.method() == Method::OPTIONS {
        return StatusCode::NOT_FOUND.into_response();
    }
    next.run(req).await
}

async fn protect(mut req: Request, next: Next) -> Response {
    if let Some(auth) = req.headers_mut().get_mut(header::AUTHORIZATION) {
        auth.set_sensitive(true);
    }
    // A HEAD request dispatched as GET would consume a download ticket.
    let mut response = if req.method() == Method::HEAD || req.uri().query().is_some() {
        StatusCode::NOT_FOUND.into_response()
    } else {
        next.run(req).await
    };
    // A rejected request and an unknown path have the same empty response,
    // including Allow, Vary and CORS headers. Preserve operational errors for clients.
    match response.status() {
        StatusCode::CONFLICT | StatusCode::TOO_MANY_REQUESTS | StatusCode::PAYLOAD_TOO_LARGE => {
            *response.body_mut() = Body::empty();
            response.headers_mut().remove(header::CONTENT_LENGTH);
        }
        status if status.is_client_error() => response = StatusCode::NOT_FOUND.into_response(),
        _ => {}
    }
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, no-transform"),
    );
    response
}

fn token() -> String {
    hex::encode(rand::random::<[u8; 32]>())
}

fn bearer(headers: &HeaderMap) -> Result<&str, StatusCode> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .ok_or(StatusCode::UNAUTHORIZED)
}

async fn register(
    State(relay): State<Relay>,
    headers: HeaderMap,
) -> Result<Json<Registration>, StatusCode> {
    let required = relay
        .registration_token
        .as_deref()
        .ok_or(StatusCode::FORBIDDEN)?;
    if bearer(&headers)? != required {
        return Err(StatusCode::UNAUTHORIZED);
    }
    registry::query(relay.registry, Registry::register)
        .await
        .map(Json)
}

fn streaming(body: Body, content_type: &'static str) -> Response {
    (
        [("content-type", content_type), ("x-accel-buffering", "no")],
        body,
    )
        .into_response()
}

async fn control(State(relay): State<Relay>, headers: HeaderMap) -> Result<Response, StatusCode> {
    let hash = Sha256::digest(bearer(&headers)?.as_bytes()).into();
    let route = registry::query(relay.registry, move |db| db.lookup(hash)).await?;
    let instance = headers
        .get("x-praxis-connector")
        .and_then(|v| v.to_str().ok())
        .filter(|v| v.len() == 32 && v.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(str::to_owned);
    let body = relay.live.lock().unwrap().control(route, instance);
    Ok(streaming(body, "application/x-ndjson"))
}

#[derive(Deserialize)]
struct Open {
    route: String,
}

async fn open(State(relay): State<Relay>, request: Request) -> Result<Json<Offer>, StatusCode> {
    use axum::extract::FromRequest;
    let Json(open) = tokio::time::timeout(
        Duration::from_secs(5),
        Json::<Open>::from_request(request, &()),
    )
    .await
    .map_err(|_| StatusCode::NOT_FOUND)?
    .map_err(|_| StatusCode::NOT_FOUND)?;
    relay.live.lock().unwrap().open(&open.route).map(Json)
}

async fn down(State(relay): State<Relay>, headers: HeaderMap) -> Result<Response, StatusCode> {
    let body = relay
        .live
        .lock()
        .unwrap()
        .down(bearer(&headers)?, relay.side)?;
    Ok(streaming(body, "application/octet-stream"))
}

async fn up(State(relay): State<Relay>, request: Request) -> Result<StatusCode, StatusCode> {
    let headers = request.headers();
    let upload = relay
        .live
        .lock()
        .unwrap()
        .upload(bearer(headers)?, relay.side)?;
    let sequence = headers
        .get(SEQUENCE)
        .and_then(|v| v.to_str().ok())
        .filter(|v| v.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|v| v.parse().ok())
        .ok_or(StatusCode::BAD_REQUEST)?;
    // Allow only one in-flight batch per sender, including while buffering the body.
    let mut upload = upload.try_lock().map_err(|_| StatusCode::CONFLICT)?;
    upload.send(sequence, request).await
}

#[cfg(test)]
mod tests;
