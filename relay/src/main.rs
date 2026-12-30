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
use live::{Live, Offer};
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
    /// Serve the relay over HTTP behind a TLS terminator.
    Serve {
        #[arg(long)]
        config: PathBuf,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    bind: SocketAddr,
    public_bind: Option<SocketAddr>,
    state_dir: PathBuf,
    app_origins: Vec<String>,
    max_routes: Option<usize>,
    max_connections: Option<usize>,
}

#[derive(Clone)]
struct Relay {
    registration_token: Option<String>,
    registry: Arc<Mutex<Registry>>,
    live: Arc<Mutex<Live>>,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let Cli::Serve { config } = Cli::parse();
    let config: Config = toml::from_str(&fs::read_to_string(config)?)?;
    let registration_token = std::env::var("PRAXIS_RELAY_REGISTRATION_TOKEN").ok();
    let (host, public) = routers(&config, registration_token)?;
    let listener = TcpListener::bind(config.bind).await?;
    eprintln!("praxis-relay listening on {}", listener.local_addr()?);
    if let Some(addr) = config.public_bind {
        let browser = TcpListener::bind(addr).await?;
        eprintln!("praxis-relay browser listener on {}", browser.local_addr()?);
        tokio::try_join!(axum::serve(listener, host), axum::serve(browser, public))?;
    } else {
        axum::serve(listener, host).await?;
    }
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
    let relay = Relay {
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
        .route("/v1/open", post(open).layer(DefaultBodyLimit::max(1024)));
    let host = if config.public_bind.is_some() {
        data
    } else {
        browser.clone()
    }
    .route("/v1/register", post(register))
    .route("/v1/control", get(control));
    let serve = |router: Router<Relay>| {
        let origins = origins.clone();
        router
            .layer(middleware::from_fn(move |req: Request, next: Next| {
                let allowed = req
                    .headers()
                    .get(header::ORIGIN)
                    .is_none_or(|v| origins.contains(v));
                async move {
                    if !allowed {
                        return StatusCode::FORBIDDEN.into_response();
                    }
                    // Axum otherwise dispatches HEAD to GET, consuming the ticket.
                    if req.method() == Method::HEAD {
                        return StatusCode::METHOD_NOT_ALLOWED.into_response();
                    }
                    next.run(req).await
                }
            }))
            .layer(cors.clone())
            .layer(middleware::map_response(
                |mut response: Response| async move {
                    // Do not expose JSON extractor diagnostics or cache ticket responses.
                    if response.status().is_client_error() {
                        *response.body_mut() = Body::empty();
                        response.headers_mut().remove(header::CONTENT_TYPE);
                        response.headers_mut().remove(header::CONTENT_LENGTH);
                    }
                    response.headers_mut().insert(
                        header::CACHE_CONTROL,
                        HeaderValue::from_static("no-store, no-transform"),
                    );
                    response
                },
            ))
            .with_state(relay.clone())
    };
    Ok((serve(host), serve(browser)))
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
    let body = relay.live.lock().unwrap().control(route);
    Ok(streaming(body, "application/x-ndjson"))
}

#[derive(Deserialize)]
struct Open {
    route: String,
}

async fn open(
    State(relay): State<Relay>,
    Json(request): Json<Open>,
) -> Result<Json<Offer>, StatusCode> {
    relay.live.lock().unwrap().open(&request.route).map(Json)
}

async fn down(State(relay): State<Relay>, headers: HeaderMap) -> Result<Response, StatusCode> {
    let body = relay.live.lock().unwrap().down(bearer(&headers)?)?;
    Ok(streaming(body, "application/octet-stream"))
}

async fn up(State(relay): State<Relay>, request: Request) -> Result<StatusCode, StatusCode> {
    let headers = request.headers();
    let upload = relay.live.lock().unwrap().upload(bearer(headers)?)?;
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
