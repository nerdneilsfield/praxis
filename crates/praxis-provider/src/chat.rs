use crate::{
    Delta, DeltaSink, Provider, ProviderResponse, Result, RetrySink, Usage, cooldown,
    projection::{self, Target},
    quota, runtime_model_url,
};
use backon::{BackoffBuilder, ExponentialBuilder};
use futures_util::StreamExt;
use genai::{
    Client, ModelIden, ServiceTarget,
    adapter::AdapterKind,
    chat::{
        Binary, ChatOptions, ChatRequest, ChatStreamEvent, ContentPart, ReasoningEffort, StreamEnd,
        Usage as GenaiUsage,
    },
    resolver::{AuthData, Endpoint},
};
use praxis_config::{
    auth::{AuthMethod, AuthStore},
    config::{ModelApi, ModelPrices, RuntimeModel},
};
use praxis_execution::cancel::Cancellation;
use reqwest::header::HeaderMap;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    fmt,
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::runtime::Runtime;
use tracing::Instrument as _;

const CANCEL_POLL: Duration = Duration::from_millis(25);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const TCP_KEEPALIVE: Duration = Duration::from_secs(30);
const POOL_IDLE_TIMEOUT: Duration = Duration::from_secs(60);
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(120);
const STREAM_IDLE_TIMEOUT: Duration = Duration::from_secs(120);
/// How often one request is sent again after a transient failure when no fallback exists.
const RETRIES: usize = 5;
/// Per-candidate retries when additional accounts or fallback models are available.
const RETRIES_WITH_FALLBACK: usize = 3;
/// The longest the retries of one request wait in all before failing over or parking.
const RETRY_WAIT: Duration = Duration::from_secs(120);
const PARK_GRACE: Duration = Duration::from_secs(10);
const MAX_PARK_WAIT: Duration = Duration::from_secs(86_400);
const MAX_RESET_WINDOW: Duration = Duration::from_secs(7 * 86_400);

#[derive(Debug)]
pub struct ContextOverflow(pub String);

impl fmt::Display for ContextOverflow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ContextOverflow {}

#[derive(Debug)]
pub struct QuotaParked {
    pub wait: Duration,
    pub reason: String,
}

impl fmt::Display for QuotaParked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "model rate limit / quota exhausted ({}) · resumes in {}s",
            self.reason,
            self.wait.as_secs()
        )
    }
}

impl std::error::Error for QuotaParked {}

#[derive(Clone)]
struct Route {
    key: String,
    provider: Option<String>,
    model_id: String,
    auth_kind: &'static str,
    base_url: Option<String>,
    is_loopback: bool,
    target: ServiceTarget,
    api: ModelApi,
    fast: bool,
    max_tokens: usize,
    headers: BTreeMap<String, String>,
    auth: Option<(AuthStore, String, AuthMethod)>,
    pricing: Option<ModelPrices>,
}

impl Route {
    fn from_runtime(mut config: RuntimeModel) -> Result<Self> {
        let key = config.key.clone();
        let model_id = config.id.clone();
        let provider = config
            .auth
            .as_ref()
            .map(|(_, p, _)| p.clone())
            .or_else(|| key.split_once('/').map(|(p, _)| p.to_owned()));
        let auth_kind = match config.auth.as_ref().map(|(_, _, m)| m) {
            Some(AuthMethod::OAuth) => "oauth",
            Some(AuthMethod::ApiKey) => "api_key",
            None if config.api_key.is_some() => "api_key",
            None => "none",
        };
        let base_url = config.base_url.clone();
        let is_loopback = base_url.as_deref().is_some_and(is_loopback_url);
        let api = config.api;
        let max_tokens = config.max_tokens;
        let auth = config.auth.take();
        let pricing = config.pricing;
        let target = destination(&mut config)?;
        if config.fast && api == ModelApi::AnthropicMessages {
            const FAST_BETA: &str = "fast-mode-2026-02-01";
            if let Some((_, value)) = config
                .headers
                .iter_mut()
                .find(|(name, _)| name.eq_ignore_ascii_case("anthropic-beta"))
            {
                if !value.split(',').any(|v| v.trim() == FAST_BETA) {
                    if !value.is_empty() {
                        value.push(',');
                    }
                    value.push_str(FAST_BETA);
                }
            } else {
                config
                    .headers
                    .insert("anthropic-beta".into(), FAST_BETA.into());
            }
        }
        Ok(Self {
            key,
            provider,
            model_id,
            auth_kind,
            base_url,
            is_loopback,
            target,
            api,
            fast: config.fast,
            max_tokens,
            headers: config.headers,
            auth,
            pricing,
        })
    }

    fn search_key(&self) -> praxis_config::web_search::RouteKey {
        praxis_config::web_search::RouteKey::new(
            self.provider.as_deref(),
            self.base_url.as_deref(),
            self.api,
            &self.model_id,
            self.auth_kind,
        )
    }

    fn cooldown_key(&self) -> String {
        format!(
            "route:{}:{}",
            self.key,
            self.base_url.as_deref().unwrap_or_default()
        )
    }

    fn account_cooldown_key(&self, account: Option<&str>) -> Option<String> {
        let (store, provider, _) = self.auth.as_ref()?;
        let key = praxis_config::auth::account_key(provider, account)
            .unwrap_or_else(|_| provider.clone());
        Some(format!("acct:{}:{key}", store.path_key()))
    }

    fn is_oauth(&self) -> bool {
        matches!(self.auth.as_ref(), Some((_, _, AuthMethod::OAuth)))
    }
}

static RUNTIME: LazyLock<Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("praxis-chat")
        .enable_all()
        .build()
        .expect("failed to build shared chat runtime")
});
static POOLED_CLIENT: LazyLock<Client> = LazyLock::new(|| {
    build_client(true, false, false).expect("failed to build shared pooled HTTP client")
});
static POOLED_HTTP1_CLIENT: LazyLock<Client> = LazyLock::new(|| {
    build_client(true, true, false).expect("failed to build shared HTTP/1.1 pooled HTTP client")
});
static POOLED_LOOPBACK_CLIENT: LazyLock<Client> = LazyLock::new(|| {
    build_client(true, false, true).expect("failed to build shared loopback pooled HTTP client")
});
static POOLED_LOOPBACK_HTTP1_CLIENT: LazyLock<Client> = LazyLock::new(|| {
    build_client(true, true, true)
        .expect("failed to build shared loopback HTTP/1.1 pooled HTTP client")
});

pub struct Chat {
    primary: Route,
    fallbacks: Vec<Route>,
    effort: Option<String>,
    force_http1: bool,
    cancellation: Cancellation,
    delta: Option<DeltaSink>,
    retry: Option<RetrySink>,
    /// Routes whose model rejected image input at runtime.
    unsupported_images: HashSet<String>,
}

impl Chat {
    pub fn new(config: RuntimeModel, effort: Option<String>) -> Result<Self> {
        let primary = Route::from_runtime(config)?;
        Ok(Self {
            primary,
            fallbacks: Vec::new(),
            effort,
            force_http1: false,
            cancellation: Cancellation::new(),
            delta: None,
            retry: None,
            unsupported_images: HashSet::new(),
        })
    }

    pub fn set_cancellation(&mut self, cancellation: Cancellation) {
        self.cancellation = cancellation;
    }

    pub fn set_delta_sink(&mut self, sink: DeltaSink) {
        self.delta = Some(sink);
    }

    pub fn set_retry_sink(&mut self, sink: RetrySink) {
        self.retry = Some(sink);
    }

    fn apply_model(&mut self, config: RuntimeModel, effort: Option<String>) -> Result<()> {
        self.primary = Route::from_runtime(config)?;
        self.effort = effort;
        self.force_http1 = false;
        self.unsupported_images.clear();
        Ok(())
    }
}

fn is_loopback_url(raw: &str) -> bool {
    let Ok(url) = url::Url::parse(raw.trim()) else {
        return false;
    };
    if !matches!(url.scheme(), "http" | "https") {
        return false;
    }
    match url.host() {
        Some(url::Host::Domain(host)) => {
            let lower = host.to_ascii_lowercase();
            lower == "localhost" || lower.ends_with(".localhost")
        }
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

fn build_client(pooled: bool, http1_only: bool, no_proxy: bool) -> Result<Client> {
    let mut builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(CONNECT_TIMEOUT)
        .tcp_keepalive(Some(TCP_KEEPALIVE));
    if no_proxy {
        builder = builder.no_proxy();
    }
    if http1_only {
        builder = builder.http1_only();
    }
    builder = if pooled {
        builder.pool_idle_timeout(POOL_IDLE_TIMEOUT)
    } else {
        // Retries bypass the shared pool so a dead keepalive or poisoned TLS
        // socket opens a fresh TCP+TLS connection.
        builder.pool_max_idle_per_host(0)
    };
    let http = builder.build()?;
    Ok(Client::builder().with_reqwest(http).build()?)
}

fn destination(config: &mut RuntimeModel) -> Result<ServiceTarget> {
    let kind = match config.api {
        ModelApi::OpenaiResponses => AdapterKind::OpenAIResp,
        ModelApi::OpenaiCompletions => AdapterKind::OpenAI,
        ModelApi::AnthropicMessages => AdapterKind::Anthropic,
        ModelApi::OpenaiCodexResponses => AdapterKind::OpenAIResp,
        ModelApi::GoogleGenerativeAi => AdapterKind::Gemini,
        ModelApi::GoogleInteractions => AdapterKind::GeminiIx,
    };
    let (model, mut url) = runtime_model_url(config)?;
    let api_key = take_auth_headers(&mut config.headers)
        .or_else(|| config.api_key.clone())
        .unwrap_or_default();
    let auth = AuthData::from_single(api_key);
    url.set_path(&format!("{}/", url.path().trim_end_matches('/')));
    Ok(ServiceTarget {
        endpoint: Endpoint::from_owned(url.to_string()),
        auth,
        model: ModelIden::new(kind, model),
    })
}

#[derive(Clone)]
struct Candidate {
    route_idx: usize,
    account: Option<String>,
    route_cd_key: String,
    acct_cd_key: Option<String>,
}

impl Candidate {
    fn is_cooled(&self) -> bool {
        cooldown::active(&self.route_cd_key).is_some()
            || self
                .acct_cd_key
                .as_deref()
                .and_then(cooldown::active)
                .is_some()
    }

    fn cooldown_info(&self) -> Option<cooldown::ActiveCooldown> {
        let route = cooldown::active(&self.route_cd_key);
        let acct = self.acct_cd_key.as_deref().and_then(cooldown::active);
        match (route, acct) {
            (Some(r), Some(a)) => Some(if a.remaining > r.remaining { a } else { r }),
            (Some(c), None) | (None, Some(c)) => Some(c),
            (None, None) => None,
        }
    }
}

fn expand_candidates(routes: &[Route]) -> Vec<Candidate> {
    let mut out = Vec::new();
    for (route_idx, route) in routes.iter().enumerate() {
        let route_cd_key = route.cooldown_key();
        let accounts = match &route.auth {
            Some((store, provider, _)) => match store.ordered_accounts(provider) {
                Ok(items) if !items.is_empty() => items,
                Ok(_) => {
                    tracing::debug!(
                        provider = %provider,
                        model = %route.key,
                        "ordered_accounts returned empty; using default account slot"
                    );
                    vec![None]
                }
                Err(error) => {
                    let err_str = error.to_string();
                    tracing::warn!(
                        provider = %provider,
                        model = %route.key,
                        error = %praxis_config::logging::redact_secrets(&err_str),
                        "failed to load ordered_accounts; falling back to default account slot"
                    );
                    vec![None]
                }
            },
            None => vec![None],
        };
        for account in accounts {
            let acct_cd_key = route.account_cooldown_key(account.as_deref());
            out.push(Candidate {
                route_idx,
                account,
                route_cd_key: route_cd_key.clone(),
                acct_cd_key,
            });
        }
    }
    out
}

fn failover_label(current: &Candidate, next: &Candidate, routes: &[Route]) -> String {
    if next.route_idx == current.route_idx {
        let provider = routes[next.route_idx]
            .auth
            .as_ref()
            .map_or("account", |(_, provider, _)| provider.as_str());
        match next.account.as_deref() {
            Some(name) => format!("切换账号 {provider}@{name}"),
            None => format!("切换账号 {provider}"),
        }
    } else {
        format!("切换备用模型 {}", routes[next.route_idx].key)
    }
}

fn next_healthy_candidate(candidates: &[Candidate], from: usize) -> Option<&Candidate> {
    candidates
        .get(from..)?
        .iter()
        .find(|cand| !cand.is_cooled())
}

fn has_uncooled_excluding(candidates: &[Candidate], from: usize, cd_key: &str) -> bool {
    candidates.get(from..).is_some_and(|rest| {
        rest.iter().any(|c| {
            !c.is_cooled() && c.route_cd_key != cd_key && c.acct_cd_key.as_deref() != Some(cd_key)
        })
    })
}

fn next_retry_delay(
    backoff: &mut impl Iterator<Item = Duration>,
    waited: Duration,
    delay: Option<Duration>,
) -> Option<Duration> {
    let backoff_delay = backoff.next()?;
    let d = delay.filter(|d| !d.is_zero()).unwrap_or(backoff_delay);
    (waited + d <= RETRY_WAIT).then_some(d)
}

fn fallback_effort(route_idx: usize, api: ModelApi, effort: Option<&str>) -> Option<&str> {
    if route_idx > 0 && effort == Some("persistent") && api != ModelApi::OpenaiCodexResponses {
        None
    } else {
        effort
    }
}

fn is_hosted_tool_unsupported(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("web_search")
        || (lower.contains("tool")
            && (lower.contains("unsupported")
                || lower.contains("not supported")
                || lower.contains("unknown")
                || lower.contains("invalid")))
}

fn emit_retry_event(
    retry: &mut Option<RetrySink>,
    turn_id: Option<&str>,
    mut payload: Value,
) -> Result<()> {
    let delay_ms = payload["delay_ms"].as_u64().unwrap_or(0);
    if delay_ms > 0 && payload.get("retry_at").is_none() {
        payload["retry_at"] = json!(crate::schedule::now_millis().saturating_add(delay_ms as i64));
    }
    let raw_error = payload["error"].as_str().unwrap_or("");
    let redacted_error = praxis_config::logging::redact_secrets(raw_error);
    tracing::warn!(
        turn_id = turn_id.unwrap_or(""),
        attempt = payload["attempt"].as_u64().unwrap_or(0),
        delay_ms,
        failover = payload["failover"].as_str().unwrap_or(""),
        error = %redacted_error,
        "model request retry"
    );
    if let Some(sink) = retry.as_mut() {
        sink(turn_id.unwrap_or_default(), &payload)?;
    }
    Ok(())
}

fn log_terminal_failure(
    classification: &str,
    route: &Route,
    account: Option<&str>,
    attempt: usize,
    elapsed_ms: u64,
    reason: &str,
) {
    let redacted = praxis_config::logging::redact_secrets(reason);
    tracing::warn!(
        provider = route.provider.as_deref().unwrap_or(""),
        model = %route.key,
        account = account.unwrap_or(""),
        attempt,
        elapsed_ms,
        classification,
        reason = %redacted,
        "model request failed"
    );
}

fn record_earliest_park(
    slot: &mut Option<(Instant, Duration, String)>,
    wait: Duration,
    reason: &str,
) {
    let resume_at = Instant::now() + wait.min(MAX_PARK_WAIT);
    let take = slot.as_ref().is_none_or(|(existing_at, existing_wait, _)| {
        match (wait > MAX_PARK_WAIT, *existing_wait > MAX_PARK_WAIT) {
            (false, true) => true,
            (true, false) => false,
            (false, false) => resume_at < *existing_at,
            (true, true) => wait < *existing_wait,
        }
    });
    if take {
        *slot = Some((resume_at, wait, reason.to_owned()));
    }
}

fn park_or_error(
    earliest_park: Option<(Instant, Duration, String)>,
    fallback: Option<Box<dyn std::error::Error>>,
) -> Box<dyn std::error::Error> {
    if let Some((resume_at, orig_wait, reason)) = earliest_park {
        if orig_wait <= MAX_PARK_WAIT {
            let remaining = resume_at.saturating_duration_since(Instant::now());
            let wait = if remaining.is_zero() {
                Duration::ZERO
            } else {
                remaining.saturating_add(PARK_GRACE).min(MAX_PARK_WAIT)
            };
            return Box::new(QuotaParked { wait, reason });
        }
        let hours = orig_wait.as_secs() / 3600;
        return format!(
            "model rate limit / quota exhausted ({reason}) · reset in {hours}h (> 24h max auto-park)"
        )
        .into();
    }
    fallback.unwrap_or_else(|| "model request failed".into())
}

impl Provider for Chat {
    fn reconfigure(&mut self, config: RuntimeModel, effort: Option<String>) -> Result<()> {
        self.apply_model(config, effort)
    }

    fn set_fallbacks(&mut self, fallbacks: Vec<RuntimeModel>) {
        let requested = fallbacks.len();
        self.fallbacks = fallbacks
            .into_iter()
            .filter_map(|model| {
                let key = model.key.clone();
                match Route::from_runtime(model) {
                    Ok(route) => Some(route),
                    Err(error) => {
                        let err_str = error.to_string();
                        tracing::warn!(
                            model = %key,
                            error = %praxis_config::logging::redact_secrets(&err_str),
                            "skipping invalid fallback model route"
                        );
                        None
                    }
                }
            })
            .collect();
        if requested > 0 || !self.fallbacks.is_empty() {
            tracing::debug!(
                primary = %self.primary.key,
                fallback_count = self.fallbacks.len(),
                fallbacks = ?self.fallbacks.iter().map(|r| r.key.as_str()).collect::<Vec<_>>(),
                "configured fallback models"
            );
        }
    }

    fn respond(&mut self, request: Value) -> Result<ProviderResponse> {
        self.respond_inner(request, false)
    }
}

impl Chat {
    /// A measurement must not retry or switch to another candidate on failure.
    pub fn probe_once(&mut self, request: Value) -> Result<ProviderResponse> {
        self.respond_inner(request, true)
    }

    fn respond_inner(&mut self, request: Value, single_attempt: bool) -> Result<ProviderResponse> {
        let turn_id = request["turn_id"].as_str().map(str::to_owned);
        // A request with `"stream": false` (compaction) is not the assistant's answer: nothing streams.
        let quiet = request["stream"] == false;
        let requested_max_output = request["max_output_tokens"]
            .as_u64()
            .map(usize::try_from)
            .transpose()?;
        let raw_tools = request["tools"].as_array().cloned().unwrap_or_default();
        let requested_hosted = request["hosted_web_search"]
            .get("tool_name")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let tool_choice = projection::parse_tool_choice(&request)?;
        let Self {
            primary,
            fallbacks,
            effort,
            force_http1,
            cancellation,
            delta,
            retry,
            unsupported_images,
        } = self;
        let mut routes = Vec::with_capacity(1 + fallbacks.len());
        routes.push(primary.clone());
        routes.extend(fallbacks.iter().cloned());
        let mut candidates = expand_candidates(&routes);
        let mut healthy: Vec<Candidate> = candidates
            .iter()
            .filter(|cand| !cand.is_cooled())
            .cloned()
            .collect();
        let mut cooled_wait: Option<(Candidate, cooldown::ActiveCooldown)> = None;
        if healthy.is_empty() {
            let mut best_parkable: Option<(Candidate, cooldown::ActiveCooldown)> = None;
            let mut best_any: Option<(Candidate, cooldown::ActiveCooldown)> = None;
            for cand in &candidates {
                if let Some(cd) = cand.cooldown_info() {
                    if cd.parkable
                        && best_parkable
                            .as_ref()
                            .is_none_or(|(_, prev)| cd.remaining < prev.remaining)
                    {
                        best_parkable = Some((cand.clone(), cd.clone()));
                    }
                    if best_any
                        .as_ref()
                        .is_none_or(|(_, prev)| cd.remaining < prev.remaining)
                    {
                        best_any = Some((cand.clone(), cd));
                    }
                }
            }
            if let Some((cand, cd)) = best_any {
                if cd.remaining <= RETRY_WAIT {
                    cooled_wait = Some((cand.clone(), cd));
                    healthy.push(cand);
                } else if let Some((park_cand, park_cd)) = best_parkable {
                    let park_route = &routes[park_cand.route_idx];
                    log_terminal_failure(
                        "QuotaParked",
                        park_route,
                        park_cand.account.as_deref(),
                        0,
                        0,
                        &park_cd.reason,
                    );
                    return Err(park_or_error(
                        Some((
                            Instant::now() + park_cd.remaining.min(MAX_PARK_WAIT),
                            park_cd.remaining,
                            park_cd.reason,
                        )),
                        None,
                    ));
                } else {
                    let cand_route = &routes[cand.route_idx];
                    tracing::debug!(
                        provider = cand_route.provider.as_deref().unwrap_or(""),
                        model = %cand_route.key,
                        account = cand.account.as_deref().unwrap_or(""),
                        remaining_secs = cd.remaining.as_secs(),
                        "all candidates cooled without parkable quota; trying shortest cooldown"
                    );
                    healthy.push(cand);
                }
            } else if let Some(first) = candidates.drain(..).next() {
                healthy.push(first);
            }
        } else if healthy.len() < candidates.len() {
            tracing::debug!(
                primary = %routes[0].key,
                skipped = candidates.len() - healthy.len(),
                remaining = healthy.len(),
                "skipped cooled model candidates"
            );
        }
        let total_candidates = healthy.len();
        let call_started = Instant::now();
        let mut exchange_fut = Box::pin(async {
            let mut waited_cand_id = None;
            if let Some((cand, cd)) = cooled_wait {
                waited_cand_id = Some((cand.route_idx, cand.account));
                emit_retry_event(
                    retry,
                    turn_id.as_deref(),
                    json!({
                        "attempt": 1,
                        "max_attempts": 1,
                        "delay_ms": cd.remaining.as_millis() as u64,
                        "error": format!("{} · 等待冷却结束", cd.reason),
                    }),
                )?;
                tokio::time::sleep(cd.remaining).await;
            }
            let per_route_retries = if total_candidates > 1 {
                RETRIES_WITH_FALLBACK
            } else {
                RETRIES
            };
            let mut earliest_park: Option<(Instant, Duration, String)> = None;
            for cand in &candidates {
                if waited_cand_id.as_ref().is_some_and(|(r, a)| {
                    *r == cand.route_idx && a.as_deref() == cand.account.as_deref()
                }) {
                    continue;
                }
                if let Some(cd) = cand.cooldown_info()
                    && cd.parkable
                {
                    record_earliest_park(&mut earliest_park, cd.remaining, &cd.reason);
                }
            }
            let mut last_error: Option<Box<dyn std::error::Error>> = None;
            for idx in 0..healthy.len() {
                let cand = &healthy[idx];
                if idx > 0 && cand.is_cooled() {
                    let cooled_route = &routes[cand.route_idx];
                    tracing::debug!(
                        provider = cooled_route.provider.as_deref().unwrap_or(""),
                        model = %cooled_route.key,
                        account = cand.account.as_deref().unwrap_or(""),
                        "skipping newly cooled fallback candidate"
                    );
                    if let Some(cd) = cand.cooldown_info()
                        && cd.parkable
                    {
                        record_earliest_park(&mut earliest_park, cd.remaining, &cd.reason);
                    }
                    continue;
                }
                let route = &routes[cand.route_idx];
                if idx > 0 {
                    tracing::info!(
                        from_model = %routes[0].key,
                        provider = route.provider.as_deref().unwrap_or(""),
                        model = %route.key,
                        account = cand.account.as_deref().unwrap_or(""),
                        candidate_index = idx + 1,
                        total_candidates,
                        "switched to fallback candidate"
                    );
                }
                let search_key = route.search_key();
                let hosted_tool = requested_hosted
                    .as_deref()
                    .filter(|_| {
                        praxis_config::web_search::route_supports_hosted_probe(
                            route.api,
                            route.provider.as_deref(),
                            route.base_url.as_deref(),
                        )
                    })
                    .filter(|_| {
                        !matches!(
                            praxis_config::web_search::global_cache().get(&search_key),
                            praxis_config::web_search::SearchCapability::Unsupported { .. }
                        )
                    });
                let merged_tools = hosted_tool.map(|tool_name| {
                    let mut tools = raw_tools.clone();
                    tools.push(json!({"type": tool_name}));
                    tools
                });
                let max_tokens =
                    requested_max_output.map_or(route.max_tokens, |cap| cap.min(route.max_tokens));
                let effective_effort =
                    fallback_effort(cand.route_idx, route.api, effort.as_deref());
                let mut options = request_options(
                    route.api,
                    max_tokens,
                    effective_effort,
                    route.fast,
                    merged_tools,
                )?;
                if let Some(choice) = tool_choice.clone() {
                    options = options.with_tool_choice(choice);
                }
                let headers = expand_turn_headers(&route.headers, turn_id.as_deref());
                let mut backoff = ExponentialBuilder::default()
                    .with_min_delay(Duration::from_secs(1))
                    .with_max_delay(Duration::from_secs(16))
                    .with_jitter()
                    .with_max_times(per_route_retries)
                    .build();
                let mut waited = Duration::ZERO;
                let mut attempt = 0usize;
                let mut auth_refreshed = false;
                let mut force_refresh = false;
                loop {
                    cancellation.check()?;
                    let attempt_num = attempt + 1;
                    let retry_client = if attempt > 0 || force_refresh {
                        build_client(false, *force_http1, route.is_loopback).ok()
                    } else {
                        None
                    };
                    let pooled_client = match (route.is_loopback, *force_http1) {
                        (true, true) => &*POOLED_LOOPBACK_HTTP1_CLIENT,
                        (true, false) => &*POOLED_LOOPBACK_CLIENT,
                        (false, true) => &*POOLED_HTTP1_CLIENT,
                        (false, false) => &*POOLED_CLIENT,
                    };
                    let active_client = retry_client.as_ref().unwrap_or(pooled_client);
                    let refresh_now = std::mem::take(&mut force_refresh);
                    let image_key = route.cooldown_key();
                    let target = Target {
                        provider: route.provider.as_deref(),
                        api: route.api,
                        model: &route.model_id,
                        images_supported: !unsupported_images.contains(&image_key),
                    };
                    let projected = projection::project(&request, &target)?;
                    let projected_images = projected.media.images;
                    tracing::debug!(
                        model = %route.key,
                        api = route.api.as_str(),
                        attempt = attempt_num,
                        images_projected = projected_images,
                        "sending model request"
                    );
                    let result = exchange(
                        active_client,
                        route.target.clone(),
                        projected.request,
                        options.clone(),
                        headers.clone(),
                        route.provider.as_deref(),
                        &route.key,
                        route.auth.as_ref(),
                        cand.account.as_deref(),
                        refresh_now,
                        hosted_tool,
                        delta.as_mut().filter(|_| !quiet),
                    )
                    .await;
                    let elapsed_ms = call_started.elapsed().as_millis() as u64;
                    let error = match result {
                        Ok(mut response) => {
                            if let Some(tool_name) = hosted_tool {
                                praxis_config::web_search::global_cache().set(
                                    search_key.clone(),
                                    praxis_config::web_search::SearchCapability::Hosted {
                                        tool_name: tool_name.to_owned(),
                                    },
                                );
                            }
                            cooldown::clear(&cand.route_cd_key);
                            if let Some(acct_key) = cand.acct_cd_key.as_deref() {
                                cooldown::clear(acct_key);
                            }
                            if let Some(provider) = route.provider.as_deref() {
                                quota::record_cooldown(
                                    provider,
                                    cand.account.as_deref(),
                                    None,
                                    None,
                                );
                            }
                            if cand.route_idx > 0 {
                                response.model = Some(route.key.clone());
                                response.pricing = route.pricing;
                            }
                            projection::annotate_provenance(
                                &mut response.output,
                                route.provider.as_deref(),
                                route.api,
                                &route.model_id,
                            );
                            let input_tokens = response.usage.map(|u| u.input_tokens);
                            let output_tokens = response.usage.map(|u| u.output_tokens);
                            tracing::debug!(
                                model = %route.key,
                                attempt = attempt_num,
                                elapsed_ms,
                                first_token_ms = ?response.first_token_ms,
                                input_tokens = ?input_tokens,
                                output_tokens = ?output_tokens,
                                "model request succeeded"
                            );
                            return Ok(response);
                        }
                        Err(error) if single_attempt => return Err(error),
                        Err(error) => error,
                    };
                    let Some(failure) = error.downcast_ref::<Failure>() else {
                        log_terminal_failure(
                            "Error",
                            route,
                            cand.account.as_deref(),
                            attempt_num,
                            elapsed_ms,
                            &error.to_string(),
                        );
                        let cd_key = cand.acct_cd_key.as_deref().unwrap_or(&cand.route_cd_key);
                        if has_uncooled_excluding(&healthy, idx + 1, cd_key) {
                            mark_cooldown(
                                route,
                                cand.account.as_deref(),
                                cd_key,
                                Some(Duration::from_secs(600)),
                                false,
                                error.to_string(),
                            );
                        }
                        if let Some(next) = next_healthy_candidate(&healthy, idx + 1) {
                            emit_retry_event(
                                retry,
                                turn_id.as_deref(),
                                json!({
                                    "attempt": 1,
                                    "max_attempts": 0,
                                    "delay_ms": 0,
                                    "error": error.to_string(),
                                    "failover": failover_label(cand, next, &routes),
                                }),
                            )?;
                        }
                        last_error = Some(error);
                        break;
                    };
                    match failure {
                        Failure::ModelStopped(_) => return Err(error),
                        Failure::ContextOverflow(msg) => {
                            return Err(Box::new(ContextOverflow(msg.clone()))
                                as Box<dyn std::error::Error>);
                        }
                        Failure::Permanent(msg) => {
                            if projected_images && projection::looks_like_unsupported_image(msg) {
                                let key = route.cooldown_key();
                                if unsupported_images.insert(key) {
                                    tracing::warn!(
                                        provider = route.provider.as_deref().unwrap_or(""),
                                        model = %route.key,
                                        "model rejected image input; retrying with images omitted"
                                    );
                                    continue;
                                }
                            }
                            if hosted_tool.is_some()
                                && !matches!(
                                    praxis_config::web_search::global_cache().get(&search_key),
                                    praxis_config::web_search::SearchCapability::Hosted { .. }
                                )
                                && is_hosted_tool_unsupported(msg)
                            {
                                tracing::warn!(
                                    provider = route.provider.as_deref().unwrap_or(""),
                                    model = %route.key,
                                    tool = hosted_tool.unwrap_or("web_search"),
                                    reason = %praxis_config::logging::redact_secrets(msg),
                                    "hosted web_search unsupported; caching unsupported state"
                                );
                                praxis_config::web_search::global_cache().set(
                                    search_key.clone(),
                                    praxis_config::web_search::SearchCapability::Unsupported {
                                        reason: msg.clone(),
                                    },
                                );
                            }
                            log_terminal_failure(
                                "Permanent",
                                route,
                                cand.account.as_deref(),
                                attempt_num,
                                elapsed_ms,
                                msg,
                            );
                            if let Some(next) = next_healthy_candidate(&healthy, idx + 1) {
                                emit_retry_event(
                                    retry,
                                    turn_id.as_deref(),
                                    json!({
                                        "attempt": 1,
                                        "max_attempts": 0,
                                        "delay_ms": 0,
                                        "error": msg,
                                        "failover": failover_label(cand, next, &routes),
                                    }),
                                )?;
                            }
                            last_error = Some(error);
                            break;
                        }
                        Failure::AuthRefresh { reason, message } => {
                            if route.is_oauth() && !auth_refreshed {
                                auth_refreshed = true;
                                force_refresh = true;
                                emit_retry_event(
                                    retry,
                                    turn_id.as_deref(),
                                    json!({
                                        "attempt": 1,
                                        "max_attempts": 1,
                                        "delay_ms": 0,
                                        "error": reason,
                                    }),
                                )?;
                                continue;
                            }
                            log_terminal_failure(
                                "AccountAuth",
                                route,
                                cand.account.as_deref(),
                                attempt_num,
                                elapsed_ms,
                                message,
                            );
                            let cd_key = cand.acct_cd_key.as_deref().unwrap_or(&cand.route_cd_key);
                            if has_uncooled_excluding(&healthy, idx + 1, cd_key) {
                                mark_cooldown(
                                    route,
                                    cand.account.as_deref(),
                                    cd_key,
                                    Some(Duration::from_secs(600)),
                                    false,
                                    reason.clone(),
                                );
                                if let Some(next) = next_healthy_candidate(&healthy, idx + 1) {
                                    emit_retry_event(
                                        retry,
                                        turn_id.as_deref(),
                                        json!({
                                            "attempt": 1,
                                            "max_attempts": 0,
                                            "delay_ms": 0,
                                            "error": reason,
                                            "failover": failover_label(cand, next, &routes),
                                        }),
                                    )?;
                                }
                            }
                            last_error = Some(error);
                            break;
                        }
                        Failure::AccountAuth { reason, message } => {
                            log_terminal_failure(
                                "AccountAuth",
                                route,
                                cand.account.as_deref(),
                                attempt_num,
                                elapsed_ms,
                                message,
                            );
                            let cd_key = cand.acct_cd_key.as_deref().unwrap_or(&cand.route_cd_key);
                            if has_uncooled_excluding(&healthy, idx + 1, cd_key) {
                                mark_cooldown(
                                    route,
                                    cand.account.as_deref(),
                                    cd_key,
                                    Some(Duration::from_secs(600)),
                                    false,
                                    reason.clone(),
                                );
                                if let Some(next) = next_healthy_candidate(&healthy, idx + 1) {
                                    emit_retry_event(
                                        retry,
                                        turn_id.as_deref(),
                                        json!({
                                            "attempt": 1,
                                            "max_attempts": 0,
                                            "delay_ms": 0,
                                            "error": reason,
                                            "failover": failover_label(cand, next, &routes),
                                        }),
                                    )?;
                                }
                            }
                            last_error = Some(error);
                            break;
                        }
                        Failure::QuotaLimit {
                            reason,
                            delay,
                            parkable,
                            message,
                        } => {
                            let cd_key = cand.acct_cd_key.as_deref().unwrap_or(&cand.route_cd_key);
                            let effective_delay = delay.filter(|d| !d.is_zero());
                            if *parkable && let Some(wait) = effective_delay {
                                mark_cooldown(
                                    route,
                                    cand.account.as_deref(),
                                    cd_key,
                                    Some(wait),
                                    wait <= MAX_PARK_WAIT,
                                    reason.clone(),
                                );
                                record_earliest_park(&mut earliest_park, wait, reason);
                            } else if has_uncooled_excluding(&healthy, idx + 1, cd_key) {
                                mark_cooldown(
                                    route,
                                    cand.account.as_deref(),
                                    cd_key,
                                    Some(Duration::from_secs(900)),
                                    false,
                                    reason.clone(),
                                );
                            }
                            if let Some(next) = next_healthy_candidate(&healthy, idx + 1) {
                                emit_retry_event(
                                    retry,
                                    turn_id.as_deref(),
                                    json!({
                                        "attempt": 1,
                                        "max_attempts": 0,
                                        "delay_ms": 0,
                                        "error": reason,
                                        "failover": failover_label(cand, next, &routes),
                                    }),
                                )?;
                                last_error = Some(error);
                                break;
                            }
                            let classification = if earliest_park.is_some() {
                                "QuotaParked"
                            } else {
                                "QuotaLimit"
                            };
                            log_terminal_failure(
                                classification,
                                route,
                                cand.account.as_deref(),
                                attempt_num,
                                elapsed_ms,
                                message,
                            );
                            return Err(park_or_error(earliest_park.take(), Some(error)));
                        }
                        Failure::RateLimit {
                            reason,
                            delay,
                            no_quick_retry,
                            message,
                        } => {
                            let effective_delay = delay.filter(|d| !d.is_zero());
                            let has_same_route_other_account =
                                healthy.get(idx + 1..).is_some_and(|rest| {
                                    rest.iter().any(|c| {
                                        !c.is_cooled()
                                            && c.route_idx == cand.route_idx
                                            && c.acct_cd_key != cand.acct_cd_key
                                    })
                                });
                            let short_cd_key = if has_same_route_other_account {
                                cand.acct_cd_key.as_deref().unwrap_or(&cand.route_cd_key)
                            } else {
                                &cand.route_cd_key
                            };
                            let long_cd_key =
                                cand.acct_cd_key.as_deref().unwrap_or(&cand.route_cd_key);
                            if let Some(wait) = effective_delay
                                && wait > RETRY_WAIT
                            {
                                mark_cooldown(
                                    route,
                                    cand.account.as_deref(),
                                    long_cd_key,
                                    Some(wait),
                                    wait <= MAX_PARK_WAIT,
                                    reason.clone(),
                                );
                                record_earliest_park(&mut earliest_park, wait, reason);
                                if let Some(next) = next_healthy_candidate(&healthy, idx + 1) {
                                    emit_retry_event(
                                        retry,
                                        turn_id.as_deref(),
                                        json!({
                                            "attempt": 1,
                                            "max_attempts": 0,
                                            "delay_ms": 0,
                                            "error": reason,
                                            "failover": failover_label(cand, next, &routes),
                                        }),
                                    )?;
                                    last_error = Some(error);
                                    break;
                                }
                                let classification = if earliest_park.is_some() {
                                    "QuotaParked"
                                } else {
                                    "RateLimit"
                                };
                                log_terminal_failure(
                                    classification,
                                    route,
                                    cand.account.as_deref(),
                                    attempt_num,
                                    elapsed_ms,
                                    message,
                                );
                                return Err(park_or_error(earliest_park.take(), Some(error)));
                            }
                            if has_uncooled_excluding(&healthy, idx + 1, short_cd_key) {
                                mark_cooldown(
                                    route,
                                    cand.account.as_deref(),
                                    short_cd_key,
                                    effective_delay.or(Some(Duration::from_secs(60))),
                                    effective_delay.is_some(),
                                    reason.clone(),
                                );
                                if let Some(wait) = effective_delay {
                                    record_earliest_park(&mut earliest_park, wait, reason);
                                }
                                if let Some(next) = next_healthy_candidate(&healthy, idx + 1) {
                                    emit_retry_event(
                                        retry,
                                        turn_id.as_deref(),
                                        json!({
                                            "attempt": 1,
                                            "max_attempts": 0,
                                            "delay_ms": 0,
                                            "error": reason,
                                            "failover": failover_label(cand, next, &routes),
                                        }),
                                    )?;
                                    last_error = Some(error);
                                    break;
                                }
                            }
                            if *no_quick_retry {
                                if let Some(wait) = effective_delay {
                                    mark_cooldown(
                                        route,
                                        cand.account.as_deref(),
                                        long_cd_key,
                                        Some(wait),
                                        wait <= MAX_PARK_WAIT,
                                        reason.clone(),
                                    );
                                    record_earliest_park(&mut earliest_park, wait, reason);
                                }
                                log_terminal_failure(
                                    "RateLimit",
                                    route,
                                    cand.account.as_deref(),
                                    attempt_num,
                                    elapsed_ms,
                                    message,
                                );
                                last_error = Some(error);
                                break;
                            }
                            let Some(sleep_for) = next_retry_delay(&mut backoff, waited, *delay)
                            else {
                                mark_cooldown(
                                    route,
                                    cand.account.as_deref(),
                                    long_cd_key,
                                    effective_delay,
                                    effective_delay.is_some(),
                                    reason.clone(),
                                );
                                if let Some(wait) = effective_delay {
                                    record_earliest_park(&mut earliest_park, wait, reason);
                                }
                                log_terminal_failure(
                                    "RateLimit",
                                    route,
                                    cand.account.as_deref(),
                                    attempt_num,
                                    elapsed_ms,
                                    message,
                                );
                                last_error = Some(error);
                                break;
                            };
                            waited += sleep_for;
                            attempt += 1;
                            emit_retry_event(
                                retry,
                                turn_id.as_deref(),
                                json!({
                                    "attempt": attempt,
                                    "max_attempts": per_route_retries,
                                    "delay_ms": sleep_for.as_millis() as u64,
                                    "error": reason,
                                }),
                            )?;
                            tokio::time::sleep(sleep_for).await;
                        }
                        Failure::Transient {
                            reason,
                            delay,
                            http2,
                            message,
                        } => {
                            let downgraded = *http2 && !*force_http1;
                            if *http2 {
                                *force_http1 = true;
                            }
                            let Some(sleep_for) = next_retry_delay(&mut backoff, waited, *delay)
                            else {
                                let applied =
                                    cooldown::mark(&cand.route_cd_key, None, false, reason.clone());
                                if let Some(next) = next_healthy_candidate(&healthy, idx + 1) {
                                    if let Some(provider) = route.provider.as_deref() {
                                        quota::record_cooldown(
                                            provider,
                                            cand.account.as_deref(),
                                            Some(cooldown_until_ms(applied)),
                                            Some(reason.clone()),
                                        );
                                    }
                                    log_terminal_failure(
                                        "RetryExhausted",
                                        route,
                                        cand.account.as_deref(),
                                        attempt_num,
                                        elapsed_ms,
                                        message,
                                    );
                                    emit_retry_event(
                                        retry,
                                        turn_id.as_deref(),
                                        json!({
                                            "attempt": 1,
                                            "max_attempts": 0,
                                            "delay_ms": 0,
                                            "error": reason,
                                            "failover": failover_label(cand, next, &routes),
                                        }),
                                    )?;
                                    last_error = Some(error);
                                    break;
                                }
                                let classification = if earliest_park.is_some() {
                                    "QuotaParked"
                                } else {
                                    "RetryExhausted"
                                };
                                log_terminal_failure(
                                    classification,
                                    route,
                                    cand.account.as_deref(),
                                    attempt_num,
                                    elapsed_ms,
                                    message,
                                );
                                cooldown::clear(&cand.route_cd_key);
                                return Err(park_or_error(earliest_park.take(), Some(error)));
                            };
                            waited += sleep_for;
                            attempt += 1;
                            let mut payload = json!({
                                "attempt": attempt,
                                "max_attempts": per_route_retries,
                                "delay_ms": sleep_for.as_millis() as u64,
                                "error": reason,
                            });
                            if downgraded {
                                payload["http1"] = json!(true);
                            }
                            emit_retry_event(retry, turn_id.as_deref(), payload)?;
                            tokio::time::sleep(sleep_for).await;
                        }
                    }
                }
            }
            if let Some((_, _, ref reason)) = earliest_park {
                log_terminal_failure(
                    "QuotaParked",
                    &routes[0],
                    None,
                    0,
                    call_started.elapsed().as_millis() as u64,
                    reason,
                );
            }
            Err(park_or_error(earliest_park, last_error))
        });
        let span = tracing::Span::current();
        RUNTIME.block_on(
            async {
                loop {
                    match tokio::time::timeout(CANCEL_POLL, &mut exchange_fut).await {
                        Ok(result) => return result,
                        Err(_) if cancellation.is_cancelled() => {
                            return Err("turn cancelled".into());
                        }
                        Err(_) => {}
                    }
                }
            }
            .instrument(span),
        )
    }
}

fn expand_turn_headers(
    headers: &BTreeMap<String, String>,
    turn_id: Option<&str>,
) -> BTreeMap<String, String> {
    headers
        .iter()
        .map(|(name, value)| {
            let value = match turn_id {
                Some(id) if value.contains("{turn_id}") => value.replace("{turn_id}", id),
                _ => value.clone(),
            };
            (name.clone(), value)
        })
        .collect()
}

fn cooldown_until_ms(delay: Duration) -> i64 {
    crate::schedule::now_millis()
        .saturating_add(i64::try_from(delay.as_millis()).unwrap_or(i64::MAX))
}

fn mark_cooldown(
    route: &Route,
    account: Option<&str>,
    cd_key: &str,
    explicit: Option<Duration>,
    parkable: bool,
    reason: String,
) -> Duration {
    let applied = cooldown::mark(cd_key, explicit, parkable, reason.clone());
    if let Some(provider) = route.provider.as_deref() {
        quota::record_cooldown(
            provider,
            account,
            Some(cooldown_until_ms(applied)),
            Some(reason),
        );
    }
    applied
}

fn error_headers(error: &genai::Error) -> Option<&HeaderMap> {
    match error {
        genai::Error::WebStream { error: inner, .. } => inner
            .downcast_ref::<genai::Error>()
            .and_then(genai::Error::headers),
        other => other.headers(),
    }
}

fn capture_error_headers(
    provider: Option<&str>,
    account: Option<&str>,
    error: &genai::Error,
    failure: &Failure,
) {
    let Some(provider) = provider else {
        return;
    };
    let Some(headers) = error_headers(error) else {
        return;
    };
    let reason = match failure {
        Failure::QuotaLimit { reason, .. } | Failure::RateLimit { reason, .. } => {
            Some(reason.clone())
        }
        _ => None,
    };
    quota::record_headers(provider, account, headers, reason, None);
}

#[allow(clippy::too_many_arguments)]
async fn exchange(
    client: &Client,
    mut target: ServiceTarget,
    request: ChatRequest,
    mut options: ChatOptions,
    mut headers: BTreeMap<String, String>,
    provider: Option<&str>,
    model: &str,
    auth: Option<&(AuthStore, String, AuthMethod)>,
    account: Option<&str>,
    force_refresh: bool,
    hosted_tool: Option<&str>,
    mut delta: Option<&mut DeltaSink>,
) -> Result<ProviderResponse> {
    let mut is_oauth = false;
    if let Some((store, provider, method)) = auth {
        match method {
            AuthMethod::OAuth => {
                is_oauth = true;
                let credentials = store
                    .credentials_for(provider, account, force_refresh)
                    .await
                    .map_err(|error| {
                        let transient = error
                            .to_string()
                            .contains("credential refresh failed temporarily");
                        if transient {
                            Box::new(Failure::Transient {
                                reason: "oauth refresh failed".into(),
                                delay: None,
                                message: error.to_string(),
                                http2: false,
                            }) as Box<dyn std::error::Error>
                        } else {
                            error
                        }
                    })?;
                if matches!(provider.as_str(), "minimax-code" | "minimax-code-global") {
                    headers.insert(
                        "authorization".into(),
                        format!("Bearer {}", credentials.access_token),
                    );
                    headers.insert("x-mavis-agent-id".into(), "main".into());
                    target.auth = AuthData::from_single("praxis");
                } else {
                    target.auth = AuthData::from_single(credentials.access_token);
                }
                if let Some(account_id) = credentials.account_id {
                    codex_headers(&mut headers, account_id);
                }
            }
            AuthMethod::ApiKey => {
                if let Some(key) = store.api_key_for(provider, account)? {
                    target.auth = AuthData::from_single(key);
                }
            }
        }
    }
    if !headers.is_empty() {
        options = options.with_extra_headers(headers.into_iter().collect::<Vec<_>>());
    }
    // genai reads a cache count of 0 as absent. The raw frames tell a reported 0
    // from a missing field.
    let frame_state = Arc::new(Mutex::new(FrameState::default()));
    let frames = Arc::clone(&frame_state);
    let scan_hosted = hosted_tool.is_some();
    options = options.with_raw_frame_fn(move |_, frame| {
        let raw = frame.data;
        let maybe_usage = raw.contains("usage");
        let maybe_hosted =
            scan_hosted && (raw.contains("web_search_call") || raw.contains("url_citation"));
        let maybe_message = raw.contains("response.output_item.done")
            || raw.contains("response.completed")
            || raw.contains("response.incomplete")
            || raw.contains("inlineData");
        if !maybe_usage && !maybe_hosted && !maybe_message {
            return;
        }
        if let Some(frame) = frame.json() {
            let mut state = frames.lock().unwrap();
            if maybe_message {
                state.scan_messages(&frame);
            }
            if maybe_usage {
                state.reported.scan(&frame);
            }
            if maybe_hosted {
                state.hosted.scan(&frame);
            }
        }
    });
    let started = Instant::now();
    let mut response = tokio::time::timeout(
        RESPONSE_TIMEOUT,
        client.exec_chat_stream(target, request, Some(&options)),
    )
    .await
    .map_err(|_| {
        tracing::warn!(
            provider = provider.unwrap_or(""),
            model = %model,
            account = account.unwrap_or(""),
            timeout_secs = RESPONSE_TIMEOUT.as_secs(),
            elapsed_ms = started.elapsed().as_millis() as u64,
            streamed_bytes = 0usize,
            streamed_chunks = 0usize,
            rollback = false,
            "model response timeout before stream started"
        );
        Failure::Transient {
            reason: "response timeout".into(),
            delay: None,
            message: "model endpoint timed out before responding".into(),
            http2: false,
        }
    })?
    .map_err(|error| {
        let failure = classify(&error, is_oauth);
        capture_error_headers(provider, account, &error, &failure);
        Box::new(failure) as Box<dyn std::error::Error>
    })?;
    let mut first_token_ms = None;
    let mut calling = false;
    let mut streamed_bytes = 0usize;
    let mut streamed_chunks = 0usize;
    let mut last_activity = Instant::now();
    loop {
        let Some(remaining) = remaining_stream_idle(last_activity, Instant::now()) else {
            tracing::warn!(
                provider = provider.unwrap_or(""),
                model = %model,
                account = account.unwrap_or(""),
                timeout_secs = STREAM_IDLE_TIMEOUT.as_secs(),
                elapsed_ms = started.elapsed().as_millis() as u64,
                idle_ms = last_activity.elapsed().as_millis() as u64,
                streamed_bytes,
                streamed_chunks,
                first_token_ms = ?first_token_ms,
                rollback = delta.is_some() && streamed_chunks > 0,
                "model stream idle timeout"
            );
            return Err(Box::new(Failure::Transient {
                reason: "stream idle timeout".into(),
                delay: None,
                message: "model stream timed out waiting for data".into(),
                http2: false,
            }));
        };
        let next = tokio::time::timeout(remaining, response.stream.next())
            .await
            .map_err(|_| {
                tracing::warn!(
                    provider = provider.unwrap_or(""),
                    model = %model,
                    account = account.unwrap_or(""),
                    timeout_secs = STREAM_IDLE_TIMEOUT.as_secs(),
                    elapsed_ms = started.elapsed().as_millis() as u64,
                    idle_ms = last_activity.elapsed().as_millis() as u64,
                    streamed_bytes,
                    streamed_chunks,
                    first_token_ms = ?first_token_ms,
                    rollback = delta.is_some() && streamed_chunks > 0,
                    "model stream idle timeout"
                );
                Failure::Transient {
                    reason: "stream idle timeout".into(),
                    delay: None,
                    message: "model stream timed out waiting for data".into(),
                    http2: false,
                }
            })?;
        let Some(event) = next else {
            break;
        };
        match event.map_err(|error| {
            let failure = classify(&error, is_oauth);
            capture_error_headers(provider, account, &error, &failure);
            Box::new(failure) as Box<dyn std::error::Error>
        })? {
            ChatStreamEvent::Chunk(chunk) => {
                last_activity = Instant::now();
                streamed_bytes += chunk.content.len();
                streamed_chunks += 1;
                if let Some(sink) = delta.as_deref_mut() {
                    sink(Delta::Text(&chunk.content));
                }
                first_token_ms.get_or_insert_with(|| started.elapsed().as_millis() as u64);
            }
            ChatStreamEvent::ReasoningChunk(chunk) => {
                last_activity = Instant::now();
                streamed_bytes += chunk.content.len();
                streamed_chunks += 1;
                if let Some(sink) = delta.as_deref_mut() {
                    sink(Delta::Reasoning(&chunk.content));
                }
                first_token_ms.get_or_insert_with(|| started.elapsed().as_millis() as u64);
            }
            ChatStreamEvent::End(end) => {
                let state = std::mem::take(&mut *frame_state.lock().unwrap());
                if state.refused {
                    return Err(Box::new(Failure::ModelStopped(
                        "model output filtered: refusal".into(),
                    )));
                }
                let mut res = output(end, first_token_ms, state.reported, state.messages)?;
                res.output.extend(state.media.into_values());
                if scan_hosted {
                    let (searches, citations) = state.hosted.finish(hosted_tool);
                    res.web_searches = searches;
                    res.citations = citations;
                }
                return Ok(res);
            }
            ChatStreamEvent::ToolCallChunk(_) => {
                last_activity = Instant::now();
                streamed_chunks += 1;
                if !calling && let Some(sink) = delta.as_deref_mut() {
                    sink(Delta::ToolCall);
                }
                calling = true;
                first_token_ms.get_or_insert_with(|| started.elapsed().as_millis() as u64);
            }
            ChatStreamEvent::ThoughtSignatureChunk(_) => {
                last_activity = Instant::now();
                streamed_chunks += 1;
                first_token_ms.get_or_insert_with(|| started.elapsed().as_millis() as u64);
            }
            // Start/Heartbeat frames are keepalives and must not reset the idle timeout.
            ChatStreamEvent::Start | ChatStreamEvent::Heartbeat => {}
        }
    }
    Err(Box::new(Failure::Transient {
        reason: "stream ended before completion".into(),
        delay: None,
        message: "model stream ended before completion".into(),
        http2: false,
    }))
}

fn remaining_stream_idle(last_activity: Instant, now: Instant) -> Option<Duration> {
    STREAM_IDLE_TIMEOUT
        .checked_sub(now.saturating_duration_since(last_activity))
        .filter(|remaining| !remaining.is_zero())
}

fn request_options(
    api: ModelApi,
    max_tokens: usize,
    effort: Option<&str>,
    fast: bool,
    hosted_tools: Option<Vec<Value>>,
) -> Result<ChatOptions> {
    let mut options = ChatOptions::default()
        .with_capture_content(true)
        .with_capture_tool_calls(true)
        .with_capture_reasoning_content(true)
        .with_capture_usage(true);
    if api != ModelApi::OpenaiCodexResponses {
        options = options.with_max_tokens(u32::try_from(max_tokens)?);
    }
    let mut extra = serde_json::Map::new();
    if fast {
        let (field, value) = match api {
            ModelApi::OpenaiResponses
            | ModelApi::OpenaiCompletions
            | ModelApi::OpenaiCodexResponses
            | ModelApi::GoogleInteractions => ("service_tier", "priority"),
            ModelApi::GoogleGenerativeAi => ("serviceTier", "priority"),
            ModelApi::AnthropicMessages => ("speed", "fast"),
        };
        extra.insert(field.into(), value.into());
    }
    if let Some(tools) = hosted_tools {
        extra.insert("tools".into(), Value::Array(tools));
    }
    match effort {
        // The Codex backend takes `disabled`, which genai's ReasoningEffort lacks.
        Some("persistent") if api == ModelApi::OpenaiCodexResponses => {
            extra.insert("reasoning".into(), json!({"effort": "disabled"}));
        }
        Some("persistent") => {
            return Err("effort persistent is only available for the openai-codex provider".into());
        }
        Some(effort) => options = options.with_reasoning_effort(reasoning_effort(effort)?),
        None => {}
    }
    if !extra.is_empty() {
        options = options.with_extra_body(Value::Object(extra));
    }
    Ok(options)
}

fn codex_headers(headers: &mut BTreeMap<String, String>, account_id: String) {
    headers.insert("chatgpt-account-id".to_owned(), account_id);
    headers.insert("originator".to_owned(), "praxis".to_owned());
    headers.insert(
        "OpenAI-Beta".to_owned(),
        "responses=experimental".to_owned(),
    );
}

fn take_auth_headers(headers: &mut BTreeMap<String, String>) -> Option<String> {
    let authorization = headers.iter().find_map(|(name, value)| {
        name.eq_ignore_ascii_case("authorization")
            .then(|| bearer_token(value))
            .flatten()
    });
    let x_api_key = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("x-api-key"))
        .map(|(_, value)| value.clone());
    if authorization.is_some() || x_api_key.is_some() {
        headers.retain(|name, _| {
            !name.eq_ignore_ascii_case("authorization") && !name.eq_ignore_ascii_case("x-api-key")
        });
    }
    authorization.or(x_api_key)
}

fn bearer_token(value: &str) -> Option<String> {
    let (scheme, token) = value.split_once(' ')?;
    scheme
        .eq_ignore_ascii_case("bearer")
        .then(|| token.trim().to_owned())
}

fn reasoning_effort(effort: &str) -> Result<ReasoningEffort> {
    ReasoningEffort::from_keyword(effort)
        .ok_or_else(|| format!("unknown reasoning effort {effort:?}").into())
}

#[derive(Default)]
struct FrameState {
    refused: bool,
    messages: BTreeMap<u64, Value>,
    media: BTreeMap<u64, Value>,
    reported: ReportedCache,
    hosted: HostedSearchState,
}

// genai merges Responses text deltas. Recover message boundaries and phases from
// completed items, including streams with no deltas or no terminal output array.
impl FrameState {
    fn scan_messages(&mut self, frame: &Value) {
        if frame["type"] == "response.output_item.done" {
            if let Some(index) = frame["output_index"].as_u64() {
                self.record_message(index, &frame["item"]);
            }
        } else if let Some(items) = frame.pointer("/response/output").and_then(Value::as_array) {
            for (index, item) in items.iter().enumerate() {
                self.record_message(index as u64, item);
            }
        } else if let Some(parts) = frame
            .pointer("/candidates/0/content/parts")
            .and_then(Value::as_array)
        {
            // genai 0.7 discards GeminiPartData::Binary in its streaming adapter.
            for part in parts {
                if part["thought"] == true {
                    continue;
                }
                let inline = &part["inlineData"];
                if let (Some(mime), Some(data)) =
                    (inline["mimeType"].as_str(), inline["data"].as_str())
                {
                    self.media.insert(
                        self.media.len() as u64,
                        binary_message(Binary::from_base64(mime, data, None)),
                    );
                }
            }
        }
    }

    fn record_message(&mut self, index: u64, item: &Value) {
        if let Some(data) = crate::images::response_image(item) {
            let format = item["output_format"].as_str().unwrap_or("png");
            let binary = Binary::from_base64(format!("image/{format}"), data, None);
            // output_item.done and response.completed can carry the same image.
            self.media.insert(index, binary_message(binary));
            return;
        }
        if item["type"] != "message" || item["role"] != "assistant" {
            return;
        }
        let Some(content) = item["content"].as_array() else {
            return;
        };
        self.refused |= content.iter().any(|part| part["type"] == "refusal");
        let mut parts = Vec::new();
        for part in content.iter().filter(|part| part["type"] == "output_text") {
            let text = part["text"].as_str().unwrap_or_default();
            if !text.is_empty() {
                parts.push(json!({"type":"output_text", "text":text}));
            }
            for field in ["image_url", "audio_url"] {
                if let Some(url) = part[field].as_str().filter(|url| url.starts_with("data:")) {
                    parts.push(json!({"type":"output_text", "text":"", (field):url}));
                }
            }
        }
        if parts.is_empty() {
            return;
        }
        let message = self
            .messages
            .entry(index)
            .or_insert_with(|| json!({"type":"message", "role":"assistant"}));
        message["content"] = Value::Array(parts);
        if let Some(phase) = item["phase"].as_str() {
            message["phase"] = phase.into();
        }
    }
}

fn restore_messages(output: &mut Vec<Value>, messages: BTreeMap<u64, Value>) {
    if messages.is_empty() {
        return;
    }
    let mut messages: Vec<_> = messages.into_values().collect();
    if output.first().is_some_and(|i| i["type"] == "message") {
        let mut merged = output.remove(0);
        if let Some(reasoning) = merged.get_mut("reasoning_content") {
            messages[0]["reasoning_content"] = reasoning.take();
        }
    }
    output.splice(..0, messages);
}

/// Cache counts the provider put on the wire, 0 included.
#[derive(Clone, Copy, Default)]
struct ReportedCache {
    read: Option<u64>,
    creation: Option<u64>,
}

impl ReportedCache {
    fn scan(&mut self, frame: &Value) {
        let Some(usage) = [
            "/usage",
            "/message/usage",
            "/response/usage",
            "/usageMetadata",
        ]
        .into_iter()
        .find_map(|path| frame.pointer(path)) else {
            return;
        };
        let count = |paths: &[&str]| {
            paths
                .iter()
                .find_map(|path| usage.pointer(path))
                .and_then(Value::as_u64)
        };
        self.read = count(&[
            "/cache_read_input_tokens",
            "/prompt_tokens_details/cached_tokens",
            "/input_tokens_details/cached_tokens",
            "/prompt_cache_hit_tokens",
            "/cached_tokens",
            "/cachedContentTokenCount",
        ])
        .or(self.read);
        self.creation = count(&[
            "/cache_creation_input_tokens",
            "/prompt_tokens_details/cache_write_tokens",
            "/input_tokens_details/cache_write_tokens",
        ])
        .or(self.creation);
    }
}

#[derive(Default)]
struct HostedSearchState {
    calls: Vec<praxis_config::web_search::WebSearchEvent>,
    citations: Vec<praxis_config::web_search::WebCitation>,
}

impl HostedSearchState {
    fn scan(&mut self, frame: &Value) {
        if let Some(item) = frame.get("item") {
            self.scan_item(item);
        }
        if let Some(ann) = frame.get("annotation") {
            self.scan_annotation(ann);
        }
        if let Some(items) = frame.pointer("/response/output").and_then(Value::as_array) {
            for item in items {
                self.scan_item(item);
            }
        }
    }

    fn scan_item(&mut self, item: &Value) {
        if item["type"] == "web_search_call" {
            let call_id = item["id"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or("web_search")
                .to_owned();
            let query = item
                .pointer("/action/query")
                .or_else(|| item.get("query"))
                .or_else(|| item.pointer("/action/url"))
                .or_else(|| item.pointer("/action/pattern"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let mut results = Vec::new();
            let mut item_citations = Vec::new();
            if let Some(sources) = item.pointer("/action/sources").and_then(Value::as_array) {
                for src in sources {
                    if let Some(url) = src["url"].as_str().filter(|u| !u.is_empty()) {
                        let title = src["title"].as_str().unwrap_or(url).to_owned();
                        let snippet = src["snippet"].as_str().unwrap_or_default().to_owned();
                        let citation = praxis_config::web_search::WebCitation {
                            url: url.to_owned(),
                            title: src["title"].as_str().map(str::to_owned),
                            start_index: None,
                            end_index: None,
                        };
                        self.push_citation(citation.clone());
                        item_citations.push(citation.clone());
                        results.push(praxis_config::web_search::WebSearchResult {
                            backend: "hosted:web_search".into(),
                            query: query.clone(),
                            title,
                            url: url.to_owned(),
                            snippet,
                            published_at: src["published_at"].as_str().map(str::to_owned),
                            citations: vec![citation],
                        });
                    }
                }
            }
            let event = praxis_config::web_search::WebSearchEvent {
                session_id: None,
                turn_id: None,
                call_id: call_id.clone(),
                backend: "hosted:web_search".into(),
                query,
                provider_executed: true,
                results,
                citations: item_citations,
                error: (item["status"] == "failed").then(|| "hosted web_search failed".into()),
            };
            if let Some(existing) = self.calls.iter_mut().find(|c| c.call_id == call_id) {
                if !event.query.is_empty() {
                    existing.query = event.query;
                }
                if !event.results.is_empty() {
                    existing.results = event.results;
                }
                if !event.citations.is_empty() {
                    existing.citations = event.citations;
                }
                if event.error.is_some() {
                    existing.error = event.error;
                }
            } else {
                self.calls.push(event);
            }
        }
        if let Some(contents) = item.get("content").and_then(Value::as_array) {
            for part in contents {
                if let Some(annotations) = part.get("annotations").and_then(Value::as_array) {
                    for ann in annotations {
                        self.scan_annotation(ann);
                    }
                }
            }
        }
    }

    fn scan_annotation(&mut self, ann: &Value) {
        if ann["type"] != "url_citation" {
            return;
        }
        let Some(url) = ann["url"].as_str().filter(|u| !u.is_empty()) else {
            return;
        };
        let citation = praxis_config::web_search::WebCitation {
            url: url.to_owned(),
            title: ann["title"].as_str().map(str::to_owned),
            start_index: ann["start_index"]
                .as_u64()
                .and_then(|v| usize::try_from(v).ok()),
            end_index: ann["end_index"]
                .as_u64()
                .and_then(|v| usize::try_from(v).ok()),
        };
        self.push_citation(citation);
    }

    fn push_citation(&mut self, citation: praxis_config::web_search::WebCitation) {
        if !self.citations.iter().any(|c| {
            c.url == citation.url
                && c.start_index == citation.start_index
                && c.end_index == citation.end_index
        }) {
            self.citations.push(citation);
        }
    }

    fn finish(
        self,
        hosted_tool: Option<&str>,
    ) -> (
        Vec<praxis_config::web_search::WebSearchEvent>,
        Vec<praxis_config::web_search::WebCitation>,
    ) {
        let backend = format!("hosted:{}", hosted_tool.unwrap_or("web_search"));
        let mut calls = self.calls;
        for call in &mut calls {
            call.backend = backend.clone();
            for res in &mut call.results {
                res.backend = backend.clone();
            }
            if call.citations.is_empty() && !self.citations.is_empty() {
                call.citations = self.citations.clone();
            }
        }
        (calls, self.citations)
    }
}

fn binary_message(binary: Binary) -> Value {
    let mime = &binary.content_type;
    let mut part = json!({"type":"output_text"});
    let media = if binary.is_image() {
        Some(("Image", "image_url"))
    } else if binary.is_audio() {
        Some(("Audio", "audio_url"))
    } else {
        None
    };
    part["text"] = format!("[Unsupported binary output: {mime}]").into();
    if let Some((kind, field)) = media {
        let label = format!("[{kind} output: {mime}]");
        let url = binary.into_url();
        if url.starts_with("data:") {
            part["text"] = label.into();
            part[field] = url.into();
        }
    }
    json!({"type":"message", "role":"assistant", "content":[part]})
}

fn output(
    end: StreamEnd,
    first_token_ms: Option<u64>,
    reported: ReportedCache,
    messages: BTreeMap<u64, Value>,
) -> Result<ProviderResponse> {
    let stop = end.captured_stop_reason.as_ref().ok_or_else(|| {
        Box::new(Failure::Transient {
            reason: "stream ended before completion".into(),
            delay: None,
            message: "model stream ended before completion".into(),
            http2: false,
        }) as Box<dyn std::error::Error>
    })?;
    use genai::chat::StopReason;
    let problem = match stop {
        StopReason::ContentFilter(_) => Some("model output filtered"),
        StopReason::Other(reason)
            if matches!(
                reason.to_ascii_lowercase().as_str(),
                "error"
                    | "failed"
                    | "interrupted"
                    | "cancelled"
                    | "canceled"
                    | "malformed_function_call"
                    | "unexpected_tool_call"
                    | "too_many_tool_calls"
                    | "no_image"
            ) =>
        {
            Some("model stopped unexpectedly")
        }
        _ => None,
    };
    if let Some(problem) = problem {
        return Err(Box::new(Failure::ModelStopped(format!(
            "{problem}: {}",
            stop.raw()
        ))));
    }
    let output_limit = stop.is_max_tokens();
    let usage = end
        .captured_usage
        .as_ref()
        .and_then(|usage| map_usage(usage, reported));
    let content = end.captured_content.unwrap_or_default();
    let mut text = String::new();
    let mut reasoning = Vec::new();
    let mut signatures = Vec::new();
    let mut custom = Vec::new();
    let mut calls = Vec::new();
    let mut attachments = Vec::new();
    for part in content {
        match part {
            ContentPart::Text(chunk) => text.push_str(&chunk),
            ContentPart::ReasoningContent(chunk) => reasoning.push(chunk),
            ContentPart::ThoughtSignature(signature) => signatures.push(signature),
            ContentPart::ToolCall(call) => calls.push(call),
            ContentPart::Custom(part) if part.typ() == Some("redacted_thinking") => {
                custom.push(part.data().clone());
            }
            ContentPart::Binary(binary) => attachments.push(binary_message(binary)),
            ContentPart::ToolResponse(_) | ContentPart::Custom(_) => {}
        }
    }
    if reasoning.is_empty()
        && let Some(content) = end.captured_reasoning_content
    {
        reasoning.push(content);
    }
    let mut output = Vec::new();
    if !text.is_empty() {
        let mut item = serde_json::json!({
            "type": "message",
            "role": "assistant",
            "content": [{"type": "output_text", "text": text}]
        });
        if calls.is_empty() && !reasoning.is_empty() {
            item["reasoning_content"] = std::mem::take(&mut reasoning).into();
        }
        output.push(item);
    }
    restore_messages(&mut output, messages);
    output.extend(attachments);
    for (index, call) in calls.into_iter().enumerate() {
        let mut item = serde_json::json!({
            "type": "function_call",
            "name": call.fn_name,
            "call_id": call.call_id,
            "arguments": call
                .fn_arguments
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| call.fn_arguments.to_string())
        });
        if index == 0 {
            if !reasoning.is_empty() {
                item["reasoning_content"] = std::mem::take(&mut reasoning).into();
            }
            if !signatures.is_empty() {
                item["thought_signatures"] = std::mem::take(&mut signatures).into();
            }
            if !custom.is_empty() {
                item["custom_content"] = std::mem::take(&mut custom).into();
            }
        }
        output.push(item);
    }
    Ok(ProviderResponse {
        output,
        usage,
        first_token_ms,
        output_limit,
        ..Default::default()
    })
}

fn map_usage(usage: &GenaiUsage, reported: ReportedCache) -> Option<Usage> {
    let input_tokens = u64::try_from(usage.prompt_tokens?).ok()?;
    let output_tokens = u64::try_from(usage.completion_tokens?).ok()?;
    let cached_input_tokens = usage
        .prompt_tokens_details
        .as_ref()
        .and_then(|details| details.cached_tokens)
        .and_then(|tokens| u64::try_from(tokens).ok())
        .filter(|&n| n > 0)
        .or(reported.read);
    let cache_creation_tokens = usage
        .prompt_tokens_details
        .as_ref()
        .and_then(|details| details.cache_creation_tokens)
        .and_then(|tokens| u64::try_from(tokens).ok())
        .filter(|&n| n > 0)
        .or(reported.creation);
    Some(Usage {
        input_tokens,
        cached_input_tokens,
        cache_creation_tokens,
        output_tokens,
    })
}

#[derive(Debug)]
enum Failure {
    ContextOverflow(String),
    AuthRefresh {
        reason: String,
        message: String,
    },
    AccountAuth {
        reason: String,
        message: String,
    },
    QuotaLimit {
        reason: String,
        delay: Option<Duration>,
        message: String,
        parkable: bool,
    },
    RateLimit {
        reason: String,
        delay: Option<Duration>,
        message: String,
        no_quick_retry: bool,
    },
    Transient {
        reason: String,
        delay: Option<Duration>,
        message: String,
        http2: bool,
    },
    ModelStopped(String),
    Permanent(String),
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ContextOverflow(msg) | Self::ModelStopped(msg) | Self::Permanent(msg) => {
                f.write_str(msg)
            }
            Self::AuthRefresh { message, .. }
            | Self::AccountAuth { message, .. }
            | Self::QuotaLimit { message, .. }
            | Self::RateLimit { message, .. }
            | Self::Transient { message, .. } => f.write_str(message),
        }
    }
}

impl std::error::Error for Failure {}

const CONTEXT_OVERFLOW_MARKERS: &[&str] = &[
    "context_length_exceeded",
    "context_window_exceeded",
    "prompt is too long",
    "maximum context length",
    "exceeds the context window",
    "exceeds context window",
    "input is too long",
    "input token count",
    "token limit exceeded",
    "too many tokens",
    "reduce the length of the messages",
    "request too large",
    "request_too_large",
];

const QUOTA_EXHAUSTED_MARKERS: &[&str] = &[
    "insufficient_quota",
    "insufficient_balance",
    "credit balance",
    "payment_required",
    "billing",
];

const PERMANENT_MARKERS: &[&str] = &["invalid_request_error"];

const RATE_LIMIT_BODY_TYPES: &[&str] = &[
    "rate_limit_error",
    "rate_limit_exceeded",
    "resource_exhausted",
];

const TRANSIENT_BODY_TYPES: &[&str] = &[
    "overloaded_error",
    "overloaded",
    "api_error",
    "server_error",
    "internal_error",
    "internal",
    "unavailable",
    "deadline_exceeded",
    "aborted",
    "engine_overloaded_error",
];

const HTTP2_MARKERS: &[&str] = &[
    "http2",
    "goaway",
    "go away",
    "refused_stream",
    "refused stream",
    "enhance_your_calm",
    "stream error",
    "protocol error",
    "stream closed",
    "session closed",
];

const TRANSIENT_TRANSPORT_MARKERS: &[&str] = &[
    "connection reset",
    "connection lost mid-reply",
    "connection went silent (no pong",
    "connection closed",
    "connection aborted",
    "broken pipe",
    "timed out",
    "timeout",
    "unexpected eof",
    "close_notify",
    "peer closed connection",
    "tls handshake eof",
    "incomplete message",
    "badrecordmac",
    "bad_record_mac",
    "http2",
    "goaway",
    "go away",
    "refused_stream",
    "refused stream",
    "enhance_your_calm",
    "protocol error",
    "stream_read_error",
    "stream closed",
    "session closed",
    "stream error",
    "sendrequest",
    "client error (connect)",
    "connection error",
    "error decoding",
    "error reading",
    "dns error",
    "temporary failure in name resolution",
    "failed to lookup address information",
];

fn is_context_overflow_text(lower: &str) -> bool {
    CONTEXT_OVERFLOW_MARKERS
        .iter()
        .any(|marker| lower.contains(marker))
}

fn is_http2_error(lower: &str) -> bool {
    HTTP2_MARKERS.iter().any(|marker| lower.contains(marker))
}

fn context_overflow_message() -> String {
    "model endpoint: the model context window is full (context_length_exceeded); use /fold first, then /compact".into()
}

/// Why the request may pass when sent again, and the wait the server asked
/// for: 408/425/429/5xx, OAuth 401 refresh, SSE overload/rate-limit errors,
/// or a transient transport/socket fault anywhere in the source chain.
fn refused(error: &(dyn std::error::Error + 'static)) -> bool {
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(current) = source {
        if let Some(io) = current.downcast_ref::<std::io::Error>()
            && io.kind() == std::io::ErrorKind::ConnectionRefused
        {
            return true;
        }
        source = current.source();
    }
    false
}

fn transient_transport_chain(root: &(dyn std::error::Error + 'static)) -> Option<String> {
    if refused(root) {
        return None;
    }
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(root);
    while let Some(current) = source {
        if let Some(req) = current.downcast_ref::<reqwest::Error>()
            && (req.is_connect() || req.is_timeout() || req.is_request() || req.is_body())
        {
            return Some(req.to_string());
        }
        if let Some(io) = current.downcast_ref::<std::io::Error>()
            && matches!(
                io.kind(),
                std::io::ErrorKind::ConnectionReset
                    | std::io::ErrorKind::ConnectionAborted
                    | std::io::ErrorKind::BrokenPipe
                    | std::io::ErrorKind::TimedOut
                    | std::io::ErrorKind::UnexpectedEof
                    | std::io::ErrorKind::Interrupted
            )
        {
            return Some(io.to_string());
        }
        source = current.source();
    }
    None
}

fn transient_text(lower: &str) -> bool {
    !lower.contains("connection refused")
        && TRANSIENT_TRANSPORT_MARKERS
            .iter()
            .any(|marker| lower.contains(marker))
}

fn reset_timestamp_delay(value: &Value, now: SystemTime) -> Option<Duration> {
    let target = if let Some(num) = value.as_f64()
        && num.is_finite()
        && num >= 0.0
    {
        let secs = if num > 1_000_000_000_000.0 {
            num / 1000.0
        } else {
            num
        };
        UNIX_EPOCH.checked_add(Duration::try_from_secs_f64(secs).ok()?)?
    } else {
        let trimmed = value.as_str()?.trim();
        if let Ok(num) = trimmed.parse::<f64>()
            && num.is_finite()
            && num >= 0.0
        {
            let secs = if num > 1_000_000_000_000.0 {
                num / 1000.0
            } else {
                num
            };
            UNIX_EPOCH.checked_add(Duration::try_from_secs_f64(secs).ok()?)?
        } else if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(trimmed) {
            SystemTime::from(dt)
        } else {
            return None;
        }
    };
    let delta = target.duration_since(now).unwrap_or_default();
    (delta <= MAX_RESET_WINDOW).then_some(delta)
}

fn body_retry_delay_at(value: &Value, now: SystemTime) -> Option<Duration> {
    match value {
        Value::Object(map) => {
            for key in ["retry_after_ms", "retryAfterMs"] {
                if let Some(ms) = map.get(key).and_then(Value::as_f64)
                    && ms.is_finite()
                    && ms >= 0.0
                {
                    return Duration::try_from_secs_f64(ms / 1000.0).ok();
                }
            }
            for key in [
                "retry_after_seconds",
                "retry_after",
                "resets_in_seconds",
                "reset_after_seconds",
            ] {
                if let Some(seconds) = map.get(key).and_then(Value::as_f64)
                    && seconds.is_finite()
                    && seconds >= 0.0
                {
                    return Duration::try_from_secs_f64(seconds).ok();
                }
            }
            for key in ["resets_at", "reset_at"] {
                if let Some(val) = map.get(key)
                    && let Some(delay) = reset_timestamp_delay(val, now)
                {
                    return Some(delay);
                }
            }
            map.values().find_map(|v| body_retry_delay_at(v, now))
        }
        Value::Array(items) => items.iter().find_map(|v| body_retry_delay_at(v, now)),
        _ => None,
    }
}

fn body_retry_delay(value: &Value) -> Option<Duration> {
    body_retry_delay_at(value, SystemTime::now())
}

fn extract_json_retry_delay(raw: &str) -> Option<Duration> {
    for (idx, _) in raw.match_indices('{') {
        if let Some(Ok(value)) = serde_json::Deserializer::from_str(&raw[idx..])
            .into_iter::<Value>()
            .next()
            && let Some(delay) = body_retry_delay(&value)
        {
            return Some(delay);
        }
    }
    None
}

fn classify_chat_response(body: &Value, raw_message: &str) -> Failure {
    let body_lower = body.to_string().to_ascii_lowercase();
    if is_context_overflow_text(&body_lower) {
        return Failure::ContextOverflow(context_overflow_message());
    }
    let delay = body_retry_delay(body);
    if body_lower.contains("usage_limit_reached") {
        return Failure::QuotaLimit {
            reason: "usage_limit_reached".into(),
            delay,
            message: raw_message.to_owned(),
            parkable: delay.is_some(),
        };
    }
    if QUOTA_EXHAUSTED_MARKERS
        .iter()
        .any(|marker| body_lower.contains(marker))
    {
        return Failure::QuotaLimit {
            reason: "quota_exhausted".into(),
            delay,
            message: raw_message.to_owned(),
            parkable: delay.is_some(),
        };
    }
    if PERMANENT_MARKERS
        .iter()
        .any(|marker| body_lower.contains(marker))
    {
        return Failure::Permanent(format!("model stream failed: {raw_message}"));
    }
    let kind = ["/error/type", "/error/code", "/error/status"]
        .into_iter()
        .filter_map(|ptr| body.pointer(ptr)?.as_str())
        .map(str::to_ascii_lowercase);
    for k in kind {
        if RATE_LIMIT_BODY_TYPES.contains(&k.as_str()) {
            return Failure::RateLimit {
                reason: k,
                delay,
                message: raw_message.to_owned(),
                no_quick_retry: false,
            };
        }
        if TRANSIENT_BODY_TYPES.contains(&k.as_str()) {
            return Failure::Transient {
                reason: k,
                delay,
                message: raw_message.to_owned(),
                http2: false,
            };
        }
    }
    Failure::Permanent(format!("model stream failed: {raw_message}"))
}

fn classify(error: &genai::Error, is_oauth: bool) -> Failure {
    let raw_message = error.to_string();
    let raw_lower = raw_message.to_ascii_lowercase();
    if is_context_overflow_text(&raw_lower) {
        return Failure::ContextOverflow(context_overflow_message());
    }
    // The streaming path reports a failed status or connection inside
    // `WebStream`.
    let unwrapped = match error {
        genai::Error::WebStream { error: inner, .. } => {
            match inner.downcast_ref::<genai::Error>() {
                Some(inner_genai) => inner_genai,
                None => {
                    let inner_lower = inner.to_string().to_ascii_lowercase();
                    if is_context_overflow_text(&inner_lower) {
                        return Failure::ContextOverflow(context_overflow_message());
                    }
                    if let Some(reason) = transient_transport_chain(inner.as_ref())
                        .or_else(|| transient_text(&inner_lower).then(|| inner.to_string()))
                    {
                        return Failure::Transient {
                            reason,
                            delay: None,
                            message: raw_message,
                            http2: is_http2_error(&inner_lower) || is_http2_error(&raw_lower),
                        };
                    }
                    return Failure::Permanent(format!("model stream failed: {raw_message}"));
                }
            }
        }
        other => other,
    };
    if let genai::Error::ChatResponse { body, .. } = unwrapped {
        return classify_chat_response(body, &raw_message);
    }
    if let Some(status) = unwrapped.status() {
        let code = status.as_u16();
        if code == 413 {
            return Failure::ContextOverflow(context_overflow_message());
        }
        if code == 401 {
            if is_oauth {
                return Failure::AuthRefresh {
                    reason: "HTTP 401 · refreshing credential".into(),
                    message: raw_message,
                };
            }
            return Failure::AccountAuth {
                reason: "HTTP 401".into(),
                message: raw_message,
            };
        }
        if code == 403 {
            return Failure::AccountAuth {
                reason: "HTTP 403".into(),
                message: raw_message,
            };
        }
        let headers = unwrapped.headers();
        let header = |name| headers?.get(name)?.to_str().ok();
        let body_delay = extract_json_retry_delay(&raw_message);
        let delay = match (headers.and_then(|h| server_delay_info(h, code)), body_delay) {
            (Some((d, true)), _) => Some(d),
            (Some(_), Some(b)) => Some(b),
            (Some((d, false)), None) => Some(d),
            (None, b) => b,
        };
        if code == 402
            || raw_lower.contains("usage_limit_reached")
            || QUOTA_EXHAUSTED_MARKERS
                .iter()
                .any(|marker| raw_lower.contains(marker))
        {
            return Failure::QuotaLimit {
                reason: format!("HTTP {status}"),
                delay,
                message: raw_message,
                parkable: delay.is_some(),
            };
        }
        if code == 429 {
            return Failure::RateLimit {
                reason: format!("HTTP {status}"),
                delay,
                message: raw_message,
                no_quick_retry: header("x-should-retry") == Some("false"),
            };
        }
        if matches!(code, 408 | 425 | 500..=599) {
            if header("x-should-retry") == Some("false")
                || PERMANENT_MARKERS
                    .iter()
                    .any(|marker| raw_lower.contains(marker))
            {
                return Failure::Permanent(format!("model stream failed: {raw_message}"));
            }
            return Failure::Transient {
                reason: format!("HTTP {status}"),
                delay,
                message: raw_message,
                http2: is_http2_error(&raw_lower),
            };
        }
        return Failure::Permanent(format!("model stream failed: {raw_message}"));
    }
    if let Some(reason) = transient_transport_chain(unwrapped)
        .or_else(|| transient_text(&raw_lower).then(|| raw_message.clone()))
    {
        return Failure::Transient {
            reason,
            delay: None,
            message: raw_message,
            http2: is_http2_error(&raw_lower),
        };
    }
    Failure::Permanent(format!("model stream failed: {raw_message}"))
}

fn parse_reset_header_at(raw: &str, now: SystemTime) -> Option<Duration> {
    let trimmed = raw.trim();
    if let Ok(num) = trimmed.parse::<f64>()
        && num.is_finite()
        && num >= 0.0
    {
        let secs = if num > 1_000_000_000_000.0 {
            num / 1000.0
        } else {
            num
        };
        if num > 1_000_000_000.0 {
            let target = UNIX_EPOCH.checked_add(Duration::try_from_secs_f64(secs).ok()?)?;
            let delta = target.duration_since(now).unwrap_or_default();
            return (delta <= MAX_RESET_WINDOW).then_some(delta);
        }
        return Duration::try_from_secs_f64(secs).ok();
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(trimmed) {
        let delta = SystemTime::from(dt).duration_since(now).unwrap_or_default();
        return (delta <= MAX_RESET_WINDOW).then_some(delta);
    }
    None
}

/// The wait asked by `retry-after-ms`, `retry-after`, or rate-limit reset headers,
/// plus whether the header explicitly identifies the exhausted window/bucket.
fn server_delay_info(headers: &HeaderMap, status: u16) -> Option<(Duration, bool)> {
    server_delay_info_at(headers, status, SystemTime::now())
}

#[cfg(test)]
fn server_delay_at(headers: &HeaderMap, status: u16, now: SystemTime) -> Option<Duration> {
    server_delay_info_at(headers, status, now).map(|(dur, _)| dur)
}

fn server_delay_info_at(
    headers: &HeaderMap,
    status: u16,
    now: SystemTime,
) -> Option<(Duration, bool)> {
    let header = |name| headers.get(name)?.to_str().ok();
    if let Some(ms) = header("retry-after-ms").and_then(|ms| ms.trim().parse::<f64>().ok())
        && ms.is_finite()
        && ms >= 0.0
    {
        return Duration::try_from_secs_f64(ms / 1000.0)
            .ok()
            .map(|dur| (dur, true));
    }
    if let Some(after) = header("retry-after").map(str::trim) {
        if let Ok(seconds) = after.parse::<f64>()
            && seconds.is_finite()
            && seconds >= 0.0
        {
            return Duration::try_from_secs_f64(seconds)
                .ok()
                .map(|dur| (dur, true));
        }
        if let Ok(at) = httpdate::parse_http_date(after) {
            return Some((at.duration_since(now).unwrap_or_default(), true));
        }
    }
    if status == 429 {
        let mut exhausted_max: Option<Duration> = None;
        let mut any_max: Option<Duration> = None;
        for (remaining_name, reset_name) in [
            (
                "x-ratelimit-remaining-requests",
                "x-ratelimit-reset-requests",
            ),
            ("x-ratelimit-remaining-tokens", "x-ratelimit-reset-tokens"),
        ] {
            if let Some(raw) = header(reset_name)
                && let Ok(dur) = humantime::parse_duration(raw.trim())
            {
                any_max = Some(any_max.map_or(dur, |prev| prev.max(dur)));
                let exhausted = header(remaining_name)
                    .and_then(|v| v.trim().parse::<u64>().ok())
                    .is_none_or(|rem| rem == 0);
                if exhausted {
                    exhausted_max = Some(exhausted_max.map_or(dur, |prev| prev.max(dur)));
                }
            }
        }
        if let Some(dur) = exhausted_max {
            return Some((dur, true));
        }
        if let Some(dur) = any_max {
            return Some((dur, false));
        }
        let mut codex_exhausted: Option<Duration> = None;
        let mut codex_any: Option<Duration> = None;
        for (used_name, reset_name) in [
            ("x-codex-primary-used-percent", "x-codex-primary-reset-at"),
            (
                "x-codex-secondary-used-percent",
                "x-codex-secondary-reset-at",
            ),
        ] {
            if let Some(raw) = header(reset_name)
                && let Some(dur) = parse_reset_header_at(raw, now)
            {
                codex_any = Some(codex_any.map_or(dur, |prev| prev.max(dur)));
                let exhausted = header(used_name)
                    .and_then(|v| v.trim().parse::<f64>().ok())
                    .is_some_and(|pct| pct.is_finite() && pct >= 100.0);
                if exhausted {
                    codex_exhausted = Some(codex_exhausted.map_or(dur, |prev| prev.max(dur)));
                }
            }
        }
        if let Some(dur) = codex_exhausted {
            return Some((dur, true));
        }
        let reset_at_max = ["anthropic-ratelimit-unified-reset", "x-ratelimit-reset"]
            .into_iter()
            .filter_map(|name| header(name).and_then(|raw| parse_reset_header_at(raw, now)))
            .chain(codex_any)
            .max();
        if let Some(dur) = reset_at_max {
            return Some((dur, false));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projection::content_text;

    #[test]
    fn filtered_and_failed_stops_are_terminal() {
        for reason in ["refusal", "SAFETY", "failed", "MALFORMED_FUNCTION_CALL"] {
            let end = StreamEnd {
                captured_stop_reason: Some(reason.to_owned().into()),
                ..Default::default()
            };
            let err = output(end, None, ReportedCache::default(), BTreeMap::new()).unwrap_err();
            assert!(
                matches!(err.downcast_ref(), Some(Failure::ModelStopped(msg)) if msg.contains(reason))
            );
        }
    }

    #[test]
    fn binary_data_survives_message_restoration_and_unknown_stop() {
        let binary = ContentPart::from_binary_base64("image/png", "AA==", None);
        let end = StreamEnd {
            captured_stop_reason: Some("vendor_stop".to_owned().into()),
            captured_content: Some(binary.into()),
            ..Default::default()
        };
        let messages = BTreeMap::from([(0, json!({"type": "message"}))]);
        let res = output(end, None, ReportedCache::default(), messages).unwrap();
        assert_eq!(
            res.output[1]["content"][0]["image_url"],
            "data:image/png;base64,AA=="
        );
    }

    #[test]
    fn raw_frames_keep_gemini_audio_and_deduplicate_responses_images() {
        let mut state = FrameState::default();
        state.scan_messages(&json!({"candidates":[{"content":{"parts":[{
            "inlineData":{"mimeType":"audio/L16;rate=24000","data":"AQI="}
        }]}}]}));
        state.scan_messages(&json!({"candidates":[{"content":{"parts":[{"thought":true,"inlineData":{"mimeType":"image/png","data":"AA=="}}]}}]}));
        assert_eq!(state.media.len(), 1);
        assert_eq!(
            state.media[&0]["content"][0]["audio_url"],
            "data:audio/L16;rate=24000;base64,AQI="
        );
        let mut state = FrameState::default();
        let item = json!({"type":"image_generation_call","result":"AA==","output_format":"webp"});
        state.scan_messages(
            &json!({"type":"response.output_item.done","output_index":0,"item":item}),
        );
        state.scan_messages(&json!({"type":"response.completed","response":{"output":[item]}}));
        assert_eq!(state.media.len(), 1);
        assert_eq!(
            state.media[&0]["content"][0]["image_url"],
            "data:image/webp;base64,AA=="
        );
    }

    #[test]
    fn gemini_truncation_requests_continuation() {
        for (reason, truncated) in [("MAX_TOKENS", true), ("STOP", false)] {
            let end = StreamEnd {
                captured_stop_reason: Some(reason.to_owned().into()),
                ..Default::default()
            };
            assert_eq!(
                output(end, None, ReportedCache::default(), BTreeMap::new())
                    .unwrap()
                    .output_limit,
                truncated
            );
        }
    }

    #[test]
    fn auth_headers_are_promoted_and_removed_case_insensitively() {
        let mut headers = BTreeMap::from([
            ("Authorization".into(), "bearer header-token".into()),
            ("X-Api-Key".into(), "api-token".into()),
            ("x-provider".into(), "header-value".into()),
        ]);
        assert_eq!(
            take_auth_headers(&mut headers).as_deref(),
            Some("header-token")
        );
        assert_eq!(
            headers,
            BTreeMap::from([("x-provider".into(), "header-value".into())])
        );
    }

    /// The body of the one request a model endpoint gets for a message that
    /// carries an image.
    fn body_for_image(api: ModelApi) -> Value {
        body_for_request(api, None, false)
    }

    fn body_for_request(api: ModelApi, effort: Option<&str>, fast: bool) -> Value {
        let server = httpmock::MockServer::start();
        let url = server.url("/v1");
        let (tx, rx) = std::sync::mpsc::channel();
        server.mock(|when, then| {
            when.method("POST");
            then.respond_with(move |req| {
                tx.send((req.body_vec(), req.headers())).unwrap();
                httpmock::HttpMockResponse::builder().status(400).build()
            });
        });
        let mut chat = Chat::new(
            RuntimeModel {
                key: "m".into(),
                id: "m".into(),
                api,
                fast,
                base_url: Some(url),
                api_key: Some("key".into()),
                max_tokens: 1024,
                headers: if api == ModelApi::AnthropicMessages {
                    BTreeMap::from([("Anthropic-Beta".into(), "other-beta".into())])
                } else {
                    BTreeMap::new()
                },
                auth: None,
                pricing: None,
            },
            effort.map(str::to_owned),
        )
        .unwrap();
        let request = serde_json::json!({
            "instructions": "be brief",
            "input": [{
                "role": "user",
                "content": "look [image #1]",
                "images": [{"mime": "image/png", "data": "iVBORw0KGgo=", "name": "a.png"}],
            }],
            "tools": [],
        });
        let err = chat.respond(request).unwrap_err();
        let (body, headers) = rx
            .try_recv()
            .unwrap_or_else(|_| panic!("no model request received: {err}"));
        if api == ModelApi::AnthropicMessages {
            assert_eq!(
                headers["anthropic-beta"],
                if fast {
                    "other-beta,fast-mode-2026-02-01"
                } else {
                    "other-beta"
                }
            );
        }
        serde_json::from_slice(&body).unwrap()
    }

    #[test]
    fn an_image_goes_out_in_the_format_of_each_api() {
        let data_url = "data:image/png;base64,iVBORw0KGgo=";
        let body = body_for_image(ModelApi::OpenaiResponses);
        let parts = &body["input"][0]["content"];
        assert!(
            parts
                .as_array()
                .unwrap()
                .iter()
                .any(|part| { part["type"] == "input_image" && part["image_url"] == data_url }),
            "{body}"
        );
        let body = body_for_image(ModelApi::OpenaiCompletions);
        let messages = body["messages"].as_array().unwrap();
        let user = messages.iter().find(|message| message["role"] == "user");
        let parts = &user.unwrap()["content"];
        assert!(
            parts.as_array().unwrap().iter().any(|part| {
                part["type"] == "image_url" && part["image_url"]["url"] == data_url
            }),
            "{body}"
        );
        let body = body_for_image(ModelApi::AnthropicMessages);
        let parts = &body["messages"][0]["content"];
        assert!(
            parts.as_array().unwrap().iter().any(|part| {
                part["type"] == "image"
                    && part["source"]["type"] == "base64"
                    && part["source"]["media_type"] == "image/png"
                    && part["source"]["data"] == "iVBORw0KGgo="
            }),
            "{body}"
        );
    }

    #[test]
    fn fast_uses_the_wire_protocol() {
        for (api, field, value) in [
            (ModelApi::OpenaiCompletions, "service_tier", "priority"),
            (ModelApi::GoogleInteractions, "service_tier", "priority"),
            (ModelApi::GoogleGenerativeAi, "serviceTier", "priority"),
            (ModelApi::AnthropicMessages, "speed", "fast"),
        ] {
            let body = body_for_request(api, None, true);
            assert_eq!(body[field], value, "{api:?}: {body}");
        }
        assert!(
            body_for_image(ModelApi::OpenaiResponses)
                .get("service_tier")
                .is_none()
        );
    }

    #[test]
    fn persistent_effort_is_sent_to_codex_as_disabled() {
        let body = body_for_request(ModelApi::OpenaiCodexResponses, Some("persistent"), true);
        assert_eq!(body["reasoning"]["effort"], "disabled", "{body}");
        assert_eq!(body["service_tier"], "priority");
        assert!(
            request_options(
                ModelApi::OpenaiResponses,
                1024,
                Some("persistent"),
                false,
                None
            )
            .is_err()
        );
    }

    #[test]
    fn codex_omits_output_limit_and_sets_protocol_headers() {
        assert!(
            request_options(ModelApi::OpenaiCodexResponses, 16_384, None, false, None)
                .unwrap()
                .max_tokens
                .is_none()
        );
        assert_eq!(
            request_options(ModelApi::OpenaiResponses, 16_384, None, false, None)
                .unwrap()
                .max_tokens,
            Some(16_384)
        );
        let mut headers = BTreeMap::new();
        codex_headers(&mut headers, "acct-test".into());
        assert_eq!(headers["chatgpt-account-id"], "acct-test");
        assert_eq!(headers["originator"], "praxis");
    }

    #[test]
    fn responses_keep_progress_separate_from_the_final_answer() {
        let mut state = FrameState::default();
        for (index, phase, text) in [(1, "final_answer", "done"), (0, "commentary", "checking")] {
            state.scan_messages(&json!({"type":"response.output_item.done", "output_index":index,
                "item":{"type":"message","role":"assistant","phase":phase,"content":[{"type":"output_text","text":text}]}}));
        }
        state.scan_messages(&json!({"type":"response.completed","response":{"output":[]}}));
        let mut output =
            vec![json!({"type":"message","reasoning_content":"thought","content":"checkingdone"})];
        restore_messages(&mut output, state.messages);
        assert_eq!(output.len(), 2);
        assert_eq!(output[0]["phase"], "commentary");
        assert_eq!(output[0]["reasoning_content"], "thought");
        assert_eq!(output[1]["phase"], "final_answer");
        assert_eq!(content_text(&output[1]), "done");
    }

    #[test]
    fn codex_websocket_disconnect_retries_the_failed_stream() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let server = httpmock::MockServer::start();
        let attempts = AtomicUsize::new(0);
        let endpoint = server.mock(|when, then| {
            when.method("POST");
            then.respond_with(move |_| {
                let response = if attempts.fetch_add(1, Ordering::Relaxed) == 0 {
                    json!({"type":"response.failed","response":{"id":"r1","status":"failed","model":"m","error":{
                        "message":"ChatGPT: connection lost mid-reply (codex websocket: codex websocket: the connection went silent (no pong in 20s))"
                    }}})
                } else {
                    json!({"type":"response.completed","response":{"id":"r2","status":"completed","model":"m",
                        "output":[{"type":"message","role":"assistant","phase":"commentary","content":[{"type":"output_text","text":"ok"}]}],
                        "usage":{"input_tokens":1,"output_tokens":1}}})
                };
                httpmock::HttpMockResponse::builder().status(200)
                    .header("content-type", "text/event-stream")
                    .body(format!("event: {}\r\ndata: {response}\r\n\r\n", response["type"].as_str().unwrap()))
                    .build()
            });
        });
        let mut chat = Chat::new(
            RuntimeModel {
                key: "websocket-retry-test".into(),
                id: "m".into(),
                api: ModelApi::OpenaiResponses,
                fast: false,
                base_url: Some(server.url("/v1")),
                api_key: Some("test".into()),
                max_tokens: 1024,
                headers: BTreeMap::new(),
                auth: None,
                pricing: None,
            },
            None,
        )
        .unwrap();
        chat.set_retry_sink(Box::new(|_, payload| {
            assert!(
                payload["error"].as_str().unwrap().contains("no pong"),
                "{payload}"
            );
            Ok(())
        }));
        let reply = chat
            .respond(
                json!({"instructions":"brief","input":[{"role":"user","content":"hi"}],"tools":[]}),
            )
            .unwrap();
        assert_eq!(reply.output[0]["phase"], "commentary");
        endpoint.assert_calls(2);
    }

    #[test]
    fn retry_classification_covers_body_errors_transport_and_delay() {
        assert_eq!(
            body_retry_delay(&json!({"error": {"retry_after_seconds": 3.2}})),
            Some(Duration::from_secs_f64(3.2))
        );
        assert_eq!(
            body_retry_delay(&json!({"error": {"retry_after_seconds": 999}})),
            Some(Duration::from_secs(999))
        );
        assert!(transient_text(
            "peer closed connection without sending tls close_notify"
        ));
        assert!(!transient_text("tcp connect error: connection refused"));

        let overload = classify_chat_response(
            &json!({"error": {"type": "rate_limit_error", "retry_after_seconds": 2}}),
            "raw",
        );
        assert!(matches!(
            overload,
            Failure::RateLimit {
                ref reason,
                delay: Some(d),
                ..
            } if reason == "rate_limit_error" && d == Duration::from_secs(2)
        ));

        let quota = classify_chat_response(
            &json!({"error": {"type": "rate_limit_error", "message": "insufficient_quota"}}),
            "raw",
        );
        assert!(matches!(
            quota,
            Failure::QuotaLimit {
                parkable: false,
                delay: None,
                ..
            }
        ));
    }

    #[test]
    fn parses_reset_headers_timestamps_http2_and_overflow() {
        let now = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        assert_eq!(
            body_retry_delay_at(&json!({"error": {"resets_in_seconds": 42}}), now),
            Some(Duration::from_secs(42))
        );
        assert_eq!(
            body_retry_delay_at(&json!({"error": {"resets_at": 1_700_000_120}}), now),
            Some(Duration::from_secs(120))
        );
        assert_eq!(
            body_retry_delay_at(&json!({"error": {"resets_at": 1_700_000_090_000.0}}), now),
            Some(Duration::from_secs(90))
        );
        assert_eq!(
            body_retry_delay_at(
                &json!({"error": {"resets_at": "2023-11-14T22:18:20Z"}}),
                now
            ),
            Some(Duration::from_secs(300))
        );

        let mut headers = HeaderMap::new();
        headers.insert("x-ratelimit-reset-requests", "2m30s".parse().unwrap());
        assert_eq!(
            server_delay_at(&headers, 429, now),
            Some(Duration::from_secs(150))
        );

        let mut headers2 = HeaderMap::new();
        headers2.insert(
            "anthropic-ratelimit-unified-reset",
            "1700000240".parse().unwrap(),
        );
        assert_eq!(
            server_delay_at(&headers2, 429, now),
            Some(Duration::from_secs(240))
        );

        let mut split_headers = HeaderMap::new();
        split_headers.insert("x-ratelimit-remaining-requests", "100".parse().unwrap());
        split_headers.insert("x-ratelimit-reset-requests", "1s".parse().unwrap());
        split_headers.insert("x-ratelimit-remaining-tokens", "0".parse().unwrap());
        split_headers.insert("x-ratelimit-reset-tokens", "10m".parse().unwrap());
        assert_eq!(
            server_delay_at(&split_headers, 429, now),
            Some(Duration::from_secs(600))
        );

        let mut codex_headers = HeaderMap::new();
        codex_headers.insert("x-codex-primary-reset-at", "1700000030".parse().unwrap());
        codex_headers.insert("x-codex-secondary-reset-at", "1700000300".parse().unwrap());
        assert_eq!(
            server_delay_at(&codex_headers, 429, now),
            Some(Duration::from_secs(300))
        );

        assert!(
            park_or_error(
                Some((
                    Instant::now() + Duration::from_secs(300),
                    Duration::from_secs(300),
                    "429".into(),
                )),
                None,
            )
            .downcast_ref::<QuotaParked>()
            .is_some()
        );
        let elapsed = park_or_error(
            Some((
                Instant::now() - Duration::from_secs(1),
                Duration::from_secs(60),
                "429".into(),
            )),
            None,
        );
        let parked = elapsed.downcast_ref::<QuotaParked>().unwrap();
        assert_eq!(parked.wait, Duration::ZERO);
        let over_24h = park_or_error(
            Some((
                Instant::now() + MAX_PARK_WAIT,
                Duration::from_secs(10 * 86_400),
                "monthly cap".into(),
            )),
            None,
        );
        assert!(over_24h.downcast_ref::<QuotaParked>().is_none());
        assert!(over_24h.to_string().contains("> 24h max auto-park"));

        let mut huge_slot = None;
        record_earliest_park(
            &mut huge_slot,
            Duration::from_secs(10_000_000_000_000_000_000),
            "huge",
        );
        let huge_err = park_or_error(huge_slot, None);
        assert!(huge_err.downcast_ref::<QuotaParked>().is_none());
        assert!(huge_err.to_string().contains("> 24h max auto-park"));

        let mut parkable_wins_slot = None;
        record_earliest_park(
            &mut parkable_wins_slot,
            Duration::from_secs(48 * 3600),
            "48h",
        );
        record_earliest_park(
            &mut parkable_wins_slot,
            Duration::from_secs(24 * 3600),
            "24h",
        );
        let parkable_err = park_or_error(parkable_wins_slot, None);
        assert!(parkable_err.downcast_ref::<QuotaParked>().is_some());

        let mut shorter_unparkable_slot = None;
        record_earliest_park(
            &mut shorter_unparkable_slot,
            Duration::from_secs(48 * 3600),
            "48h",
        );
        record_earliest_park(
            &mut shorter_unparkable_slot,
            Duration::from_secs(36 * 3600),
            "36h",
        );
        let shorter_err = park_or_error(shorter_unparkable_slot, None);
        assert!(shorter_err.downcast_ref::<QuotaParked>().is_none());
        assert!(shorter_err.to_string().contains("reset in 36h"));

        assert_eq!(
            extract_json_retry_delay(
                r#"HTTP 429 Too Many Requests: {"error":{"code":"usage_limit_reached","resets_in_seconds":180}}"#
            ),
            Some(Duration::from_secs(180))
        );
        assert!(is_http2_error(
            "client error (sendrequest): http2 error: stream error received"
        ));
        assert!(is_context_overflow_text(
            "prompt is too long: 210000 tokens"
        ));

        let usage_limit = classify_chat_response(
            &json!({"error": {"code": "usage_limit_reached", "resets_at": 1_900_000_000}}),
            "raw",
        );
        assert!(matches!(usage_limit, Failure::QuotaLimit { .. }));
        let billing =
            classify_chat_response(&json!({"error": {"code": "insufficient_balance"}}), "raw");
        assert!(matches!(
            billing,
            Failure::QuotaLimit {
                parkable: false,
                delay: None,
                ..
            }
        ));
    }

    #[test]
    fn waited_cooled_candidate_does_not_park_on_subsequent_401() {
        let server = httpmock::MockServer::start();
        let url = server.url("/v1");
        let unauthorized = server.mock(|when, then| {
            when.method("POST");
            then.status(401);
        });
        let mut chat = Chat::new(
            RuntimeModel {
                key: "cooled-wait-test".into(),
                id: "m".into(),
                api: ModelApi::OpenaiCompletions,
                fast: false,
                base_url: Some(url),
                api_key: Some("k".into()),
                max_tokens: 1024,
                headers: BTreeMap::new(),
                auth: None,
                pricing: None,
            },
            None,
        )
        .unwrap();
        let cd_key = chat.primary.cooldown_key();
        cooldown::mark(&cd_key, Some(Duration::from_secs(1)), true, "429".into());
        let err = chat
            .respond(json!({
                "instructions": "hi",
                "input": [{"role": "user", "content": "hi"}],
                "tools": []
            }))
            .unwrap_err();
        cooldown::clear(&cd_key);
        unauthorized.assert();
        assert!(err.downcast_ref::<QuotaParked>().is_none(), "{err}");
    }

    #[test]
    fn reported_cache_extracts_deepseek_gemini_and_zero_counts() {
        let mut deepseek = ReportedCache::default();
        deepseek.scan(&json!({"usage": {"prompt_cache_hit_tokens": 420}}));
        let genai_zero = GenaiUsage {
            prompt_tokens: Some(1000),
            completion_tokens: Some(20),
            prompt_tokens_details: Some(genai::chat::PromptTokensDetails {
                cached_tokens: Some(0),
                ..Default::default()
            }),
            ..Default::default()
        };
        let mapped_ds = map_usage(&genai_zero, deepseek).unwrap();
        assert_eq!(mapped_ds.cached_input_tokens, Some(420));

        let mut gemini = ReportedCache::default();
        gemini.scan(&json!({"usageMetadata": {"cachedContentTokenCount": 300}}));
        let genai_empty = GenaiUsage {
            prompt_tokens: Some(500),
            completion_tokens: Some(10),
            ..Default::default()
        };
        let mapped_gem = map_usage(&genai_empty, gemini).unwrap();
        assert_eq!(mapped_gem.cached_input_tokens, Some(300));

        let mut zero_wire = ReportedCache::default();
        zero_wire.scan(&json!({"usage": {"prompt_tokens_details": {"cached_tokens": 0}}}));
        assert_eq!(
            map_usage(&genai_empty, zero_wire)
                .unwrap()
                .cached_input_tokens,
            Some(0)
        );

        let absent = ReportedCache::default();
        assert_eq!(
            map_usage(&genai_empty, absent).unwrap().cached_input_tokens,
            None
        );
    }

    #[test]
    fn remaining_stream_idle_ignores_elapsed_beyond_limit() {
        let start = Instant::now();
        let active = remaining_stream_idle(start, start + Duration::from_secs(30));
        assert_eq!(active, Some(STREAM_IDLE_TIMEOUT - Duration::from_secs(30)));
        assert_eq!(
            remaining_stream_idle(start, start + STREAM_IDLE_TIMEOUT),
            None
        );
        assert_eq!(
            remaining_stream_idle(start, start + STREAM_IDLE_TIMEOUT + Duration::from_secs(5)),
            None
        );
    }

    #[test]
    fn hosted_web_search_declares_tool_parses_events_and_caches_unsupported() {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::net::TcpListener;
        use std::thread;

        // 1. Supported Responses route merges hosted web_search with function tools,
        //    parses web_search_call + url_citation, and never produces a local function_call.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let sse_ok = concat!(
            "event: response.output_item.done\r\n",
            "data: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"web_search_call\",\"id\":\"ws_1\",\"status\":\"completed\",\"action\":{\"type\":\"search\",\"query\":\"rust ratatui\",\"sources\":[{\"url\":\"https://ratatui.rs\",\"title\":\"Ratatui\"}]}}}\r\n\r\n",
            "event: response.output_text.delta\r\n",
            "data: {\"type\":\"response.output_text.delta\",\"output_index\":0,\"content_index\":0,\"delta\":\"See Ratatui.\"}\r\n\r\n",
            "event: response.output_text.annotation.added\r\n",
            "data: {\"type\":\"response.output_text.annotation.added\",\"annotation\":{\"type\":\"url_citation\",\"url\":\"https://ratatui.rs\",\"title\":\"Ratatui\",\"start_index\":4,\"end_index\":11}}\r\n\r\n",
            "event: response.completed\r\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"r1\",\"model\":\"grok-test\",\"status\":\"completed\",\"output\":[{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"See Ratatui.\"}]}],\"usage\":{\"input_tokens\":10,\"output_tokens\":4}}}\r\n\r\n",
        );
        let server_ok = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut len = 0usize;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length: ") {
                    len = n.trim().parse().unwrap();
                }
            }
            let mut buf = vec![0; len];
            reader.read_exact(&mut buf).unwrap();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse_ok}",
                sse_ok.len()
            )
            .unwrap();
            serde_json::from_slice::<Value>(&buf).unwrap()
        });
        let mut chat = Chat::new(
            RuntimeModel {
                key: "xai/grok-test".into(),
                id: "grok-test".into(),
                api: ModelApi::OpenaiResponses,
                fast: true,
                base_url: Some(url.clone()),
                api_key: Some("k".into()),
                max_tokens: 1024,
                headers: BTreeMap::new(),
                auth: None,
                pricing: None,
            },
            None,
        )
        .unwrap();
        let req = json!({
            "instructions": "brief",
            "input": [{"role": "user", "content": "search"}],
            "tools": [{"type":"function","name":"shell","description":"sh","parameters":{"type":"object"}}],
            "hosted_web_search": {"tool_name": "web_search"},
        });
        let res = chat.respond(req.clone()).unwrap();
        let sent_body = server_ok.join().unwrap();
        assert_eq!(sent_body["service_tier"], "priority");
        let tools = sent_body["tools"].as_array().unwrap();
        assert!(tools.iter().any(|t| t["name"] == "shell"), "{sent_body}");
        assert!(
            tools.iter().any(|t| t["type"] == "web_search"),
            "{sent_body}"
        );
        assert!(
            !res.output.iter().any(|i| i["type"] == "function_call"),
            "{:?}",
            res.output
        );
        assert_eq!(res.web_searches.len(), 1);
        assert!(res.web_searches[0].provider_executed);
        assert_eq!(res.web_searches[0].query, "rust ratatui");
        assert_eq!(res.web_searches[0].results[0].url, "https://ratatui.rs");
        assert!(
            res.citations
                .iter()
                .any(|c| c.url == "https://ratatui.rs" && c.start_index == Some(4))
        );
        let key = praxis_config::web_search::RouteKey::new(
            Some("xai"),
            Some(&url),
            ModelApi::OpenaiResponses,
            "grok-test",
            "api_key",
        );
        assert!(matches!(
            praxis_config::web_search::global_cache().get(&key),
            praxis_config::web_search::SearchCapability::Hosted { .. }
        ));

        // 2. Rejected hosted tool caches Unsupported, returns error without silent replay,
        //    and next request on same route omits hosted tool and succeeds.
        let listener2 = TcpListener::bind("127.0.0.1:0").unwrap();
        let url2 = format!("http://{}/v1", listener2.local_addr().unwrap());
        let err_body = r#"{"error":{"message":"unsupported tool: web_search"}}"#;
        let ok_plain = concat!(
            "event: response.completed\r\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"r2\",\"model\":\"no-search\",\"status\":\"completed\",\"output\":[{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"ok\"}]}],\"usage\":{\"input_tokens\":2,\"output_tokens\":1}}}\r\n\r\n",
        );
        let server_rej = thread::spawn(move || {
            let mut bodies = Vec::new();
            for (status, ctype, body) in [
                ("400 Bad Request", "application/json", err_body),
                ("200 OK", "text/event-stream", ok_plain),
            ] {
                let (mut stream, _) = listener2.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut len = 0usize;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" {
                        break;
                    }
                    if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length: ") {
                        len = n.trim().parse().unwrap();
                    }
                }
                let mut buf = vec![0; len];
                reader.read_exact(&mut buf).unwrap();
                bodies.push(serde_json::from_slice::<Value>(&buf).unwrap());
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
            bodies
        });
        let mut chat2 = Chat::new(
            RuntimeModel {
                key: "openai/no-search".into(),
                id: "no-search".into(),
                api: ModelApi::OpenaiResponses,
                fast: false,
                base_url: Some(url2.clone()),
                api_key: Some("k".into()),
                max_tokens: 1024,
                headers: BTreeMap::new(),
                auth: None,
                pricing: None,
            },
            None,
        )
        .unwrap();
        assert!(chat2.respond(req.clone()).is_err());
        let key2 = praxis_config::web_search::RouteKey::new(
            Some("openai"),
            Some(&url2),
            ModelApi::OpenaiResponses,
            "no-search",
            "api_key",
        );
        assert!(matches!(
            praxis_config::web_search::global_cache().get(&key2),
            praxis_config::web_search::SearchCapability::Unsupported { .. }
        ));
        assert!(chat2.respond(req).is_ok());
        let bodies = server_rej.join().unwrap();
        assert_eq!(bodies.len(), 2);
        assert!(
            bodies[0]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["type"] == "web_search")
        );
        assert!(
            !bodies[1]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["type"] == "web_search"),
            "unsupported route must not re-send web_search: {}",
            bodies[1]
        );
    }

    #[test]
    fn codex_responses_keeps_max_tokens_unset_even_with_dynamic_budget() {
        let opts =
            request_options(ModelApi::OpenaiCodexResponses, 32_768, None, false, None).unwrap();
        assert!(opts.max_tokens.is_none());
        let openai =
            request_options(ModelApi::OpenaiCompletions, 85_000, None, false, None).unwrap();
        assert_eq!(openai.max_tokens, Some(85_000));
    }

    #[test]
    fn next_retry_delay_respects_retries_and_skips_zero_server_delay() {
        let mut backoff = ExponentialBuilder::default()
            .with_min_delay(Duration::from_secs(1))
            .with_max_delay(Duration::from_secs(16))
            .with_max_times(RETRIES)
            .build();
        let mut waited = Duration::ZERO;
        let mut delays = Vec::new();
        while let Some(d) = next_retry_delay(&mut backoff, waited, Some(Duration::ZERO)) {
            assert!(!d.is_zero(), "zero Retry-After must fall back to backoff");
            waited += d;
            delays.push(d);
        }
        assert_eq!(delays.len(), RETRIES);
        assert!(waited <= RETRY_WAIT);
        assert_eq!(next_retry_delay(&mut backoff, waited, None), None);
    }

    #[test]
    fn codex_429_prefers_exhausted_window_over_unfilled_secondary() {
        let now = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let mut headers = HeaderMap::new();
        headers.insert("x-codex-primary-used-percent", "100".parse().unwrap());
        headers.insert("x-codex-primary-reset-at", "1700000900".parse().unwrap());
        headers.insert("x-codex-secondary-used-percent", "35".parse().unwrap());
        headers.insert("x-codex-secondary-reset-at", "1700432000".parse().unwrap());
        assert_eq!(
            server_delay_info_at(&headers, 429, now),
            Some((Duration::from_secs(900), true))
        );

        let mut unfilled = HeaderMap::new();
        unfilled.insert("x-codex-primary-used-percent", "60".parse().unwrap());
        unfilled.insert("x-codex-primary-reset-at", "1700000900".parse().unwrap());
        unfilled.insert("x-codex-secondary-used-percent", "40".parse().unwrap());
        unfilled.insert("x-codex-secondary-reset-at", "1700432000".parse().unwrap());
        assert_eq!(
            server_delay_info_at(&unfilled, 429, now),
            Some((Duration::from_secs(432_000), false))
        );
    }

    #[test]
    fn same_provider_fallback_model_runs_when_primary_hits_429() {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::net::TcpListener;
        use std::sync::{Arc, Mutex};
        use std::thread;

        let root = tempfile::tempdir().unwrap();
        let store = AuthStore::new(root.path().join("config.toml"));
        store
            .save_api_key("same-prov-429-test", None, "sk-test")
            .unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let seen_models = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen_srv = Arc::clone(&seen_models);
        let server = thread::spawn(move || {
            for (status, ctype, body) in [
                (
                    "429 Too Many Requests",
                    "application/json",
                    r#"{"error":{"type":"rate_limit_error","message":"busy"}}"#,
                ),
                (
                    "200 OK",
                    "text/event-stream",
                    concat!(
                        "event: response.completed\r\n",
                        "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"r1\",\"model\":\"sonnet\",\"status\":\"completed\",\"output\":[{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"ok\"}]}],\"usage\":{\"input_tokens\":1,\"output_tokens\":1}}}\r\n\r\n",
                    ),
                ),
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut len = 0usize;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" {
                        break;
                    }
                    if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length: ") {
                        len = n.trim().parse().unwrap();
                    }
                }
                let mut buf = vec![0; len];
                reader.read_exact(&mut buf).unwrap();
                let req: Value = serde_json::from_slice(&buf).unwrap();
                seen_srv
                    .lock()
                    .unwrap()
                    .push(req["model"].as_str().unwrap_or_default().to_owned());
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });

        let make_model = |key: &str, id: &str| RuntimeModel {
            key: key.into(),
            id: id.into(),
            api: ModelApi::OpenaiResponses,
            fast: false,
            base_url: Some(url.clone()),
            api_key: Some("sk-test".into()),
            max_tokens: 1024,
            headers: BTreeMap::new(),
            auth: Some((
                store.clone(),
                "same-prov-429-test".into(),
                AuthMethod::ApiKey,
            )),
            pricing: None,
        };
        let mut chat = Chat::new(make_model("same-prov-429-test/opus", "opus"), None).unwrap();
        chat.set_fallbacks(vec![make_model("same-prov-429-test/sonnet", "sonnet")]);
        let events = Arc::new(Mutex::new(Vec::<Value>::new()));
        let events_sink = Arc::clone(&events);
        chat.set_retry_sink(Box::new(move |_, payload| {
            events_sink.lock().unwrap().push(payload.clone());
            Ok(())
        }));

        let res = chat
            .respond(json!({
                "instructions": "brief",
                "input": [{"role": "user", "content": "hi"}],
                "tools": []
            }))
            .unwrap();
        server.join().unwrap();

        let models = seen_models.lock().unwrap().clone();
        assert_eq!(models, vec!["opus", "sonnet"]);
        assert_eq!(res.model.as_deref(), Some("same-prov-429-test/sonnet"));
        assert!(
            events
                .lock()
                .unwrap()
                .iter()
                .any(|e| e["failover"].as_str().is_some_and(|s| s.contains("sonnet")))
        );
        cooldown::clear(&chat.primary.cooldown_key());
        cooldown::clear(&chat.fallbacks[0].cooldown_key());
    }

    #[test]
    fn hosted_search_cache_ignores_401_and_unrelated_400() {
        assert!(is_hosted_tool_unsupported("unsupported tool: web_search"));
        assert!(is_hosted_tool_unsupported("invalid tool definition"));
        assert!(!is_hosted_tool_unsupported("content policy violation"));
        assert!(!is_hosted_tool_unsupported("invalid image data"));
        assert!(!is_hosted_tool_unsupported(
            "HTTP 401 · refreshing credential"
        ));

        let key = praxis_config::web_search::RouteKey::new(
            Some("hosted-guard-test"),
            Some("http://127.0.0.1/v1"),
            ModelApi::OpenaiResponses,
            "m-guard",
            "oauth",
        );
        praxis_config::web_search::global_cache().set(
            key.clone(),
            praxis_config::web_search::SearchCapability::Hosted {
                tool_name: "web_search".into(),
            },
        );
        // Simulate the exact guard in Failure::Permanent.
        if !matches!(
            praxis_config::web_search::global_cache().get(&key),
            praxis_config::web_search::SearchCapability::Hosted { .. }
        ) && is_hosted_tool_unsupported("unsupported tool: web_search")
        {
            praxis_config::web_search::global_cache().set(
                key.clone(),
                praxis_config::web_search::SearchCapability::Unsupported {
                    reason: "unsupported".into(),
                },
            );
        }
        assert!(matches!(
            praxis_config::web_search::global_cache().get(&key),
            praxis_config::web_search::SearchCapability::Hosted { .. }
        ));
    }

    #[test]
    fn a_model_without_image_input_gets_a_projected_retry() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let server = httpmock::MockServer::start();
        let calls = Arc::new(Mutex::new(Vec::<Value>::new()));
        let calls_srv = Arc::clone(&calls);
        let attempts = Arc::new(AtomicUsize::new(0));
        let attempts_srv = Arc::clone(&attempts);
        server.mock(|when, then| {
            when.method("POST");
            then.respond_with(move |req| {
                let body: Value = serde_json::from_slice(&req.body_vec()).unwrap();
                calls_srv.lock().unwrap().push(body);
                if attempts_srv.fetch_add(1, Ordering::Relaxed) == 0 {
                    httpmock::HttpMockResponse::builder()
                        .status(400)
                        .header("content-type", "application/json")
                        .body(r#"{"error":{"message":"model does not support image input"}}"#)
                        .build()
                } else {
                    let event = r#"{"type":"response.completed","response":{"id":"r1","model":"m","status":"completed","output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"ok"}]}],"usage":{"input_tokens":1,"output_tokens":1}}}"#;
                    httpmock::HttpMockResponse::builder()
                        .status(200)
                        .header("content-type", "text/event-stream")
                        .body(format!("event: response.completed\r\ndata: {event}\r\n\r\n"))
                        .build()
                }
            });
        });
        let mut chat = Chat::new(
            RuntimeModel {
                key: "no-vision/m".into(),
                id: "m".into(),
                api: ModelApi::OpenaiResponses,
                fast: false,
                base_url: Some(server.url("/v1")),
                api_key: Some("test".into()),
                max_tokens: 1024,
                headers: BTreeMap::new(),
                auth: None,
                pricing: None,
            },
            None,
        )
        .unwrap();
        let req = json!({
            "instructions": "be brief",
            "input": [{
                "role": "user",
                "content": "look [image #1]",
                "images": [{"mime": "image/png", "data": "iVBORw0KGgo=", "name": "a.png"}],
            }],
            "tools": [],
        });
        let snapshot = req.clone();
        let res = chat.respond(req).unwrap();
        assert_eq!(res.output[0]["content"][0]["text"], "ok");
        assert_eq!(res.output[0]["provenance"]["api"], "openai-responses");
        let bodies = calls.lock().unwrap().clone();
        assert_eq!(bodies.len(), 2);
        assert!(bodies[0].to_string().contains("input_image"));
        let second = bodies[1].to_string();
        assert!(!second.contains("input_image"), "{second}");
        assert!(second.contains("image omitted"), "{second}");
        assert_eq!(snapshot["input"][0]["images"][0]["mime"], "image/png");
    }

    #[test]
    fn an_image_format_error_does_not_mark_the_route_without_vision() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let server = httpmock::MockServer::start();
        let calls = Arc::new(Mutex::new(Vec::<Value>::new()));
        let calls_srv = Arc::clone(&calls);
        let attempts = Arc::new(AtomicUsize::new(0));
        let attempts_srv = Arc::clone(&attempts);
        server.mock(|when, then| {
            when.method("POST");
            then.respond_with(move |req| {
                let body: Value = serde_json::from_slice(&req.body_vec()).unwrap();
                calls_srv.lock().unwrap().push(body);
                if attempts_srv.fetch_add(1, Ordering::Relaxed) == 0 {
                    httpmock::HttpMockResponse::builder()
                        .status(400)
                        .header("content-type", "application/json")
                        .body(r#"{"error":{"message":"unsupported image format: image/webp"}}"#)
                        .build()
                } else {
                    let event = r#"{"type":"response.completed","response":{"id":"r1","model":"m","status":"completed","output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"ok"}]}],"usage":{"input_tokens":1,"output_tokens":1}}}"#;
                    httpmock::HttpMockResponse::builder()
                        .status(200)
                        .header("content-type", "text/event-stream")
                        .body(format!("event: response.completed\r\ndata: {event}\r\n\r\n"))
                        .build()
                }
            });
        });
        let mut chat = Chat::new(
            RuntimeModel {
                key: "vision/m".into(),
                id: "m".into(),
                api: ModelApi::OpenaiResponses,
                fast: false,
                base_url: Some(server.url("/v1")),
                api_key: Some("test".into()),
                max_tokens: 1024,
                headers: BTreeMap::new(),
                auth: None,
                pricing: None,
            },
            None,
        )
        .unwrap();
        let req = json!({
            "instructions": "be brief",
            "input": [{
                "role": "user",
                "content": "look [image #1]",
                "images": [{"mime": "image/png", "data": "iVBORw0KGgo=", "name": "a.png"}],
            }],
            "tools": [],
        });
        assert!(chat.respond(req.clone()).is_err());
        let res = chat.respond(req).unwrap();
        assert_eq!(res.output[0]["content"][0]["text"], "ok");
        let bodies = calls.lock().unwrap().clone();
        assert_eq!(bodies.len(), 2);
        assert!(bodies[0].to_string().contains("input_image"));
        assert!(bodies[1].to_string().contains("input_image"));
        assert!(!bodies[1].to_string().contains("image omitted"));
    }

    #[test]
    fn fallback_effort_drops_persistent_only_for_non_codex_fallbacks() {
        assert_eq!(
            fallback_effort(0, ModelApi::OpenaiResponses, Some("persistent")),
            Some("persistent")
        );
        assert_eq!(
            fallback_effort(1, ModelApi::OpenaiResponses, Some("persistent")),
            None
        );
        assert_eq!(
            fallback_effort(1, ModelApi::OpenaiCodexResponses, Some("persistent")),
            Some("persistent")
        );
    }
}
