use super::{
    ModelApi, ModelCost, ModelEntry, ModelsFile, ProviderEntry, Result, builtin_catalog,
    resolve_config_value,
};
use crate::auth::{self, AuthStore};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    env, fs, io,
    path::{Path, PathBuf},
    sync::LazyLock,
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const CACHE_FILE: &str = "catalog.cache";
const BASE_URL: &str = "https://pi.dev";
const CLINE_BASE_URL: &str = "https://api.cline.bot";
const CLINEPASS_PROVIDER: &str = "clinepass";
const REFRESH_INTERVAL_MS: u64 = 4 * 60 * 60 * 1000;
const ATTEMPT_TIMEOUT: Duration = Duration::from_secs(4);
const LOCAL_CONNECT_TIMEOUT: Duration = Duration::from_millis(250);
const LOCAL_PROBE_TIMEOUT: Duration = Duration::from_millis(1200);
const PORT_8000_CANDIDATES: &[&str] = &["omlx", "splash", "vllm"];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct LocalProviderPreset {
    pub(super) id: &'static str,
    pub(super) name: &'static str,
    pub(super) base_url: &'static str,
    pub(super) api: ModelApi,
}

const LOCAL_PROVIDER_PRESETS: &[LocalProviderPreset] = &[
    LocalProviderPreset {
        id: "ollama",
        name: "Ollama",
        base_url: "http://127.0.0.1:11434/v1",
        api: ModelApi::OpenaiCompletions,
    },
    LocalProviderPreset {
        id: "lmstudio",
        name: "LM Studio",
        base_url: "http://127.0.0.1:1234/v1",
        api: ModelApi::OpenaiCompletions,
    },
    LocalProviderPreset {
        id: "llama-cpp",
        name: "llama.cpp",
        base_url: "http://127.0.0.1:8080/v1",
        api: ModelApi::OpenaiCompletions,
    },
    LocalProviderPreset {
        id: "omlx",
        name: "oMLX",
        base_url: "http://127.0.0.1:8000/v1",
        api: ModelApi::OpenaiCompletions,
    },
    LocalProviderPreset {
        id: "splash",
        name: "Splash",
        base_url: "http://127.0.0.1:8000/v1",
        api: ModelApi::OpenaiCompletions,
    },
    LocalProviderPreset {
        id: "vllm",
        name: "vLLM",
        base_url: "http://127.0.0.1:8000/v1",
        api: ModelApi::OpenaiCompletions,
    },
    LocalProviderPreset {
        id: "sglang",
        name: "SGLang",
        base_url: "http://127.0.0.1:30000/v1",
        api: ModelApi::OpenaiCompletions,
    },
];

pub(super) fn local_provider_preset(id: &str) -> Option<LocalProviderPreset> {
    LOCAL_PROVIDER_PRESETS
        .iter()
        .copied()
        .find(|preset| preset.id == id)
}

pub(super) fn is_local_provider(id: &str) -> bool {
    id == "local" || local_provider_preset(id).is_some()
}

pub(super) fn is_loopback_base_url(raw: &str) -> bool {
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

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
struct Cache {
    providers: std::collections::BTreeMap<String, CachedProvider>,
    local_providers: std::collections::BTreeMap<String, CachedLocalProvider>,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
struct CachedLocalProvider {
    name: String,
    base_url: String,
    api: ModelApi,
    default_model: Option<String>,
    models: Vec<ModelEntry>,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
struct CachedProvider {
    checked_at: u64,
    etag: Option<String>,
    models: Vec<ModelEntry>,
}

pub(super) fn path(state_dir: &Path) -> PathBuf {
    state_dir.join(CACHE_FILE)
}

fn read_cache(state_dir: &Path) -> Cache {
    fs::read_to_string(path(state_dir))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn write_cache(state_dir: &Path, cache: &Cache) -> Result<()> {
    super::write_atomic(&path(state_dir), &serde_json::to_vec(cache)?)
}

fn sanitize_model(value: &Value) -> Option<ModelEntry> {
    let raw = value.as_object()?;
    let id = raw.get("id")?.as_str()?.trim();
    if id.is_empty() {
        return None;
    }
    let number = |field| raw.get(field).and_then(Value::as_u64);
    let cost = raw.get("cost").and_then(Value::as_object);
    let price = |field| {
        cost.and_then(|cost| cost.get(field))
            .and_then(Value::as_f64)
    };
    Some(ModelEntry {
        id: id.into(),
        name: match raw.get("name") {
            Some(name) => Some(name.as_str()?.to_owned()),
            None => None,
        },
        context_window: number("contextWindow")
            .map(usize::try_from)
            .transpose()
            .ok()?,
        max_tokens: number("maxTokens").map(usize::try_from).transpose().ok()?,
        cost: ModelCost {
            input: price("input"),
            output: price("output"),
            cache_read: price("cacheRead"),
            cache_write: price("cacheWrite"),
        },
        ..ModelEntry::default()
    })
}

fn models(value: &Value) -> impl Iterator<Item = &Value> {
    let array = value
        .as_array()
        .or_else(|| value.get("models").and_then(Value::as_array));
    array
        .map_or_else(Vec::new, |models| models.iter().collect())
        .into_iter()
        .chain(
            value
                .as_object()
                .into_iter()
                .flat_map(|entries| entries.values())
                .filter(|entry| entry.get("id").is_some()),
        )
}

fn parse_models(value: &Value) -> Vec<ModelEntry> {
    let mut seen = HashSet::new();
    models(value)
        .filter_map(sanitize_model)
        .filter(|entry| seen.insert(entry.id.clone()))
        .collect()
}

fn parse_clinepass_models(value: &Value) -> Vec<ModelEntry> {
    value
        .get("clinePass")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|model| {
            model["id"].as_str().is_some_and(|id| {
                id.strip_prefix("cline-pass/")
                    .is_some_and(|id| !id.is_empty())
            })
        })
        .filter_map(|model| {
            let mut entry = sanitize_model(model)?;
            if entry.name.as_deref() == Some(entry.id.as_str()) {
                entry.name = None;
            }
            Some(entry)
        })
        .collect()
}

const ACCOUNTS: &[(&str, &str, &str, &str)] = &[
    (
        "zcode",
        "ZCode · Z.AI Coding Plan",
        "zai",
        "https://api.z.ai/api/coding/paas/v4",
    ),
    (
        "minimax-code",
        "MiniMax Code · China",
        "minimax-cn",
        "https://agent.minimax.cn/mavis/api/v1/llm/v1",
    ),
    (
        "minimax-code-global",
        "MiniMax Code · Global",
        "minimax",
        "https://agent.minimax.io/mavis/api/v1/llm/v1",
    ),
];

pub(super) fn add_accounts(file: &mut ModelsFile) {
    for &(id, label, source, url) in ACCOUNTS {
        if let Some(plan) = file.providers.get(source) {
            let headers = file
                .providers
                .get(id)
                .map(|existing| existing.headers.clone())
                .unwrap_or_default();
            let account = ProviderEntry {
                name: Some(label.into()),
                base_url: Some(url.into()),
                api: plan.api,
                default_model: plan.default_model.clone(),
                headers,
                models: plan.models.clone(),
                ..Default::default()
            };
            file.providers.insert(id.into(), account);
        }
    }
}

fn builtin_templates() -> &'static HashMap<&'static str, (ModelApi, &'static str)> {
    static TEMPLATES: LazyLock<HashMap<&'static str, (ModelApi, &'static str)>> =
        LazyLock::new(|| {
            let mut templates = HashMap::new();
            for model in builtin_catalog().models.values() {
                if let Some(provider) = model.provider.as_deref() {
                    templates
                        .entry(provider)
                        .or_insert((model.api, model.api_key_env.as_str()));
                }
            }
            templates
        });
    &TEMPLATES
}

pub(super) fn cached_models_for(
    state_dir: &Path,
    user_providers: Option<&BTreeMap<String, ProviderEntry>>,
) -> Option<ModelsFile> {
    let cache = read_cache(state_dir);
    let templates = builtin_templates();
    let providers = &builtin_catalog().providers;
    let mut file = ModelsFile::default();
    for (provider_id, cached) in cache.providers {
        if cached.models.is_empty() {
            continue;
        }
        let Some(provider) = providers.get(&provider_id) else {
            continue;
        };
        let template = templates.get(provider_id.as_str()).copied();
        file.providers.insert(
            provider_id,
            ProviderEntry {
                name: provider.name.clone(),
                base_url: provider.base_url.clone(),
                default_model: provider.default_model.clone(),
                api: template.map(|(api, _)| api),
                fast: None,
                magpie_images: None,
                api_key: None,
                api_key_env: template.map(|(_, env)| env.to_owned()),
                headers: provider.headers.clone(),
                models: cached.models,
            },
        );
    }
    let configured_8000 = configured_port_8000_provider(user_providers);
    for (provider_id, local) in cache.local_providers {
        if local.models.is_empty() {
            continue;
        }
        let (target_id, target_name) = if (provider_id == "local"
            || PORT_8000_CANDIDATES.contains(&provider_id.as_str()))
            && let Some(explicit_id) = configured_8000
        {
            let name = local_provider_preset(explicit_id)
                .map(|p| p.name.to_owned())
                .unwrap_or_else(|| explicit_id.to_owned());
            (explicit_id.to_owned(), name)
        } else {
            (provider_id, local.name)
        };
        if let Some(user) = user_providers.and_then(|map| map.get(&target_id))
            && let Some(user_url) = user
                .base_url
                .as_deref()
                .map(str::trim)
                .filter(|u| !u.is_empty())
            && !endpoints_match(user_url, &local.base_url)
        {
            continue;
        }
        file.providers.insert(
            target_id,
            ProviderEntry {
                name: Some(target_name),
                base_url: Some(local.base_url),
                default_model: local.default_model,
                api: Some(local.api),
                fast: None,
                magpie_images: None,
                api_key: None,
                api_key_env: None,
                headers: BTreeMap::new(),
                models: local.models,
            },
        );
    }
    add_accounts(&mut file);
    Some(file)
}

fn configured_port_8000_provider(
    user_providers: Option<&BTreeMap<String, ProviderEntry>>,
) -> Option<&'static str> {
    let map = user_providers?;
    let mut matched = None;
    for &id in PORT_8000_CANDIDATES {
        let Some(entry) = map.get(id) else {
            continue;
        };
        let points_to_local_8000 = match entry.base_url.as_deref().map(str::trim) {
            None | Some("") => true,
            Some(raw) => {
                is_loopback_base_url(raw)
                    && url::Url::parse(raw)
                        .ok()
                        .and_then(|u| u.port_or_known_default())
                        == Some(8000)
            }
        };
        if points_to_local_8000 {
            if matched.is_some() {
                return None;
            }
            matched = Some(id);
        }
    }
    matched
}

fn normalized_loopback_endpoint(raw: &str) -> Option<(String, Option<u16>, String)> {
    if !is_loopback_base_url(raw) {
        return None;
    }
    let url = url::Url::parse(raw.trim()).ok()?;
    Some((
        url.scheme().to_ascii_lowercase(),
        url.port_or_known_default(),
        url.path().trim_end_matches('/').to_owned(),
    ))
}

fn endpoints_match(a: &str, b: &str) -> bool {
    if let (Some(na), Some(nb)) = (
        normalized_loopback_endpoint(a),
        normalized_loopback_endpoint(b),
    ) {
        return na == nb;
    }
    a.trim().trim_end_matches('/') == b.trim().trim_end_matches('/')
}

async fn refresh_provider(
    client: &reqwest::Client,
    pi_base_url: &str,
    cline_base_url: &str,
    provider_id: &str,
    mut next: CachedProvider,
) -> Option<CachedProvider> {
    let clinepass = provider_id == CLINEPASS_PROVIDER;
    let url = if clinepass {
        format!("{cline_base_url}/api/v1/ai/cline/recommended-models")
    } else {
        format!("{pi_base_url}/api/models/providers/{provider_id}?types=chat")
    };
    let mut request = client.get(url).header("accept", "application/json");
    if !next.models.is_empty()
        && let Some(etag) = next.etag.as_deref()
    {
        request = request.header("if-none-match", etag);
    }
    let response = request.send().await.ok()?.error_for_status().ok()?;
    if response.status() == reqwest::StatusCode::NOT_MODIFIED {
        return Some(next);
    }
    let etag = response
        .headers()
        .get(reqwest::header::ETAG)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let value: Value = serde_json::from_slice(&response.bytes().await.ok()?).ok()?;
    next.models = if clinepass {
        parse_clinepass_models(&value)
    } else {
        parse_models(&value)
    };
    next.etag = etag;
    Some(next)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn stale_providers(cache: &Cache, force: bool, now: u64) -> Vec<&'static String> {
    builtin_catalog()
        .providers
        .keys()
        .filter(|id| !ACCOUNTS.iter().any(|a| a.0 == id.as_str()))
        .filter(|id| {
            force
                || now.saturating_sub(cache.providers.get(*id).map_or(0, |p| p.checked_at))
                    >= REFRESH_INTERVAL_MS
        })
        .collect()
}

async fn refresh_remote_providers(
    cache: &mut Cache,
    checked_at: u64,
    stale: Vec<&'static String>,
    pi_base_url: &str,
    cline_base_url: &str,
) -> Result<bool> {
    if stale.is_empty() {
        return Ok(false);
    }
    let client = reqwest::Client::builder()
        .timeout(ATTEMPT_TIMEOUT)
        .build()?;
    let requests = stale.into_iter().map(|provider_id| {
        let cached = cache
            .providers
            .get(provider_id)
            .cloned()
            .unwrap_or_default();
        let client = client.clone();
        async move {
            let mut provider =
                refresh_provider(&client, pi_base_url, cline_base_url, provider_id, cached).await?;
            provider.checked_at = checked_at;
            Some((provider_id.clone(), provider))
        }
    });
    let mut updated = false;
    for (provider_id, provider) in futures_util::future::join_all(requests)
        .await
        .into_iter()
        .flatten()
    {
        updated = true;
        cache.providers.insert(provider_id, provider);
    }
    Ok(updated)
}

#[cfg(test)]
async fn refresh_from(
    state_dir: &Path,
    force: bool,
    pi_base_url: &str,
    cline_base_url: &str,
) -> Result<bool> {
    let mut cache = read_cache(state_dir);
    let checked_at = now_ms();
    let stale = stale_providers(&cache, force, checked_at);
    if stale.is_empty() {
        return Ok(false);
    }
    let updated =
        refresh_remote_providers(&mut cache, checked_at, stale, pi_base_url, cline_base_url)
            .await?;
    if updated {
        write_cache(state_dir, &cache)?;
    }
    Ok(updated)
}

pub(crate) fn refresh_with(
    state_dir: &Path,
    force: bool,
    refresh_remote: bool,
    refresh_local: bool,
) -> Result<bool> {
    if !refresh_remote && !refresh_local {
        return Ok(false);
    }
    let mut cache = read_cache(state_dir);
    let checked_at = now_ms();
    let stale = if refresh_remote {
        stale_providers(&cache, force, checked_at)
    } else {
        Vec::new()
    };
    let local_client = if refresh_local {
        Some(local_probe_http()?)
    } else {
        None
    };
    let (remote_updated, discovered_local) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let remote =
                refresh_remote_providers(&mut cache, checked_at, stale, BASE_URL, CLINE_BASE_URL);
            let local = async {
                match local_client.as_ref() {
                    Some(client) => Some(discover_local_providers(client).await),
                    None => None,
                }
            };
            tokio::join!(remote, local)
        });
    let remote_updated = remote_updated?;
    let local_changed = if let Some(discovered_local) = discovered_local {
        let changed = serde_json::to_vec(&cache.local_providers).ok()
            != serde_json::to_vec(&discovered_local).ok();
        if changed {
            cache.local_providers = discovered_local;
        }
        changed
    } else {
        false
    };
    let updated = remote_updated || local_changed;
    if updated {
        write_cache(state_dir, &cache)?;
    }
    Ok(updated || (force && !cache.local_providers.is_empty()))
}

pub(crate) fn refresh(state_dir: &Path, force: bool) -> Result<bool> {
    refresh_with(state_dir, force, true, true)
}

pub(crate) fn refresh_local_only(state_dir: &Path) -> Result<bool> {
    refresh_with(state_dir, false, false, true)
}

pub fn refresh_background(state_dir: PathBuf) {
    thread::spawn(move || {
        let _ = refresh(&state_dir, false);
    });
}

const CUSTOM_SYNC_TIMEOUT: Duration = Duration::from_secs(10);
const ANTHROPIC_MODELS_VERSION: &str = "2023-06-01";

fn custom_http(no_proxy: bool) -> Result<reqwest::Client> {
    let mut builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(CUSTOM_SYNC_TIMEOUT);
    if no_proxy {
        builder = builder.no_proxy();
    }
    Ok(builder.build()?)
}

fn custom_http_for(base_url: &str) -> Result<reqwest::Client> {
    custom_http(is_loopback_base_url(base_url))
}

fn local_probe_http() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(LOCAL_CONNECT_TIMEOUT)
        .timeout(LOCAL_PROBE_TIMEOUT)
        .build()?)
}

fn strip_v1_suffix(base_url: &str) -> &str {
    let trimmed = base_url.trim().trim_end_matches('/');
    trimmed.strip_suffix("/v1").unwrap_or(trimmed)
}

fn apply_request_auth(
    mut req: reqwest::RequestBuilder,
    api: ModelApi,
    api_key: Option<&str>,
    headers: &BTreeMap<String, String>,
) -> reqwest::RequestBuilder {
    match api {
        ModelApi::AnthropicMessages => {
            if let Some(key) = api_key {
                req = req.header("x-api-key", key);
            }
            req = req.header("anthropic-version", ANTHROPIC_MODELS_VERSION);
        }
        ModelApi::OpenaiResponses | ModelApi::OpenaiCompletions => {
            if let Some(key) = api_key {
                req = req.header("authorization", format!("Bearer {key}"));
            }
        }
        ModelApi::GoogleGenerativeAi | ModelApi::GoogleInteractions => {
            if let Some(key) = api_key {
                req = req.header("x-goog-api-key", key);
            }
        }
        ModelApi::OpenaiCodexResponses => {}
    }
    for (name, value) in headers {
        req = req.header(name, value);
    }
    req
}

async fn get_json_with_server_header(
    client: &reqwest::Client,
    url: &str,
    api: ModelApi,
    api_key: Option<&str>,
    headers: &BTreeMap<String, String>,
) -> Result<(Option<String>, Value)> {
    let req = apply_request_auth(
        client.get(url).header("accept", "application/json"),
        api,
        api_key,
        headers,
    );
    let response = req.send().await?;
    let status = response.status();
    let server = response
        .headers()
        .get(reqwest::header::SERVER)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let body = response.bytes().await?;
    if !status.is_success() {
        let detail = String::from_utf8_lossy(&body);
        let detail = detail.trim();
        return Err(if detail.is_empty() {
            format!("GET {url} returned {status}").into()
        } else {
            format!("GET {url} returned {status}: {detail}").into()
        });
    }
    let value: Value = serde_json::from_slice(&body)?;
    Ok((server, value))
}

fn parse_ollama_tags(value: &Value, seen: &mut HashSet<String>) -> Vec<ModelEntry> {
    let mut out = Vec::new();
    for item in value["models"].as_array().into_iter().flatten() {
        let Some(id) = item["model"]
            .as_str()
            .or_else(|| item["name"].as_str())
            .map(str::trim)
            .filter(|id| !id.is_empty())
        else {
            continue;
        };
        if !seen.insert(id.to_owned()) {
            continue;
        }
        let context_window = item["context_length"]
            .as_u64()
            .or_else(|| item["details"]["context_length"].as_u64())
            .and_then(|n| usize::try_from(n).ok())
            .filter(|n| *n > 0);
        out.push(ModelEntry {
            id: id.to_owned(),
            name: item["name"]
                .as_str()
                .map(str::trim)
                .filter(|n| !n.is_empty() && *n != id)
                .map(str::to_owned),
            context_window,
            ..ModelEntry::default()
        });
    }
    out
}

fn parse_ollama_show_context(value: &Value) -> Option<usize> {
    if let Some(params) = value["parameters"].as_str() {
        for line in params.lines() {
            let mut parts = line.split_whitespace();
            if parts.next() == Some("num_ctx")
                && let Some(raw) = parts.next()
                && let Ok(n) = raw.parse::<usize>()
                && n > 0
            {
                return Some(n);
            }
        }
    }
    value["model_info"].as_object().and_then(|info| {
        info.iter().find_map(|(key, val)| {
            (key == "context_length" || key.ends_with(".context_length"))
                .then(|| val.as_u64())
                .flatten()
                .and_then(|n| usize::try_from(n).ok())
                .filter(|n| *n > 0)
        })
    })
}

async fn fetch_ollama_models(
    client: &reqwest::Client,
    base_url: &str,
    api_key: Option<&str>,
    headers: &BTreeMap<String, String>,
) -> Result<Vec<ModelEntry>> {
    let root = strip_v1_suffix(base_url);
    let tags_url = format!("{root}/api/tags");
    let v1_url = format!("{root}/v1/models");
    let show_url = format!("{root}/api/show");

    let (tags_res, v1_res) = tokio::join!(
        get_json_with_server_header(
            client,
            &tags_url,
            ModelApi::OpenaiCompletions,
            api_key,
            headers
        ),
        get_json_with_server_header(
            client,
            &v1_url,
            ModelApi::OpenaiCompletions,
            api_key,
            headers
        )
    );

    if let (Err(err), Err(_)) = (&tags_res, &v1_res) {
        return Err(err.to_string().into());
    }

    let mut seen = HashSet::new();
    let mut models = Vec::new();
    if let Ok((_, ref v1_val)) = v1_res {
        models.extend(parse_custom_page(v1_val, &mut seen));
    }
    if let Ok((_, ref tags_val)) = tags_res {
        models.extend(parse_ollama_tags(tags_val, &mut seen));
    }

    if !models.is_empty() {
        let missing: Vec<(usize, String)> = models
            .iter()
            .enumerate()
            .filter(|(_, m)| m.context_window.is_none())
            .map(|(idx, m)| (idx, m.id.clone()))
            .collect();
        let show_futs = missing.into_iter().map(|(idx, model_id)| {
            let show_url = show_url.as_str();
            async move {
                let req = apply_request_auth(
                    client
                        .post(show_url)
                        .header("accept", "application/json")
                        .json(&serde_json::json!({ "model": model_id })),
                    ModelApi::OpenaiCompletions,
                    api_key,
                    headers,
                );
                let resp = req.send().await.ok()?;
                if !resp.status().is_success() {
                    return None;
                }
                let val: Value = serde_json::from_slice(&resp.bytes().await.ok()?).ok()?;
                parse_ollama_show_context(&val).map(|ctx| (idx, ctx))
            }
        });
        for (idx, ctx) in futures_util::future::join_all(show_futs)
            .await
            .into_iter()
            .flatten()
        {
            models[idx].context_window = Some(ctx);
        }
    }

    Ok(models)
}

fn parse_lmstudio_v0_models(value: &Value) -> Option<(Vec<ModelEntry>, Option<String>)> {
    let data = value["data"].as_array()?;
    let mut seen = HashSet::new();
    let mut loaded = Vec::new();
    let mut unloaded = Vec::new();
    let mut default_model = None;

    for item in data {
        if item["type"].as_str() == Some("embeddings") {
            continue;
        }
        let Some(id) = item["id"]
            .as_str()
            .map(str::trim)
            .filter(|id| !id.is_empty())
        else {
            continue;
        };
        if !seen.insert(id.to_owned()) {
            continue;
        }
        let is_loaded = item["state"].as_str() == Some("loaded");
        if is_loaded && default_model.is_none() {
            default_model = Some(id.to_owned());
        }
        let context_window = [
            "loaded_context_length",
            "max_context_length",
            "context_length",
            "context_window",
        ]
        .into_iter()
        .find_map(|field| item[field].as_u64())
        .and_then(|n| usize::try_from(n).ok())
        .filter(|n| *n > 0);
        let entry = ModelEntry {
            id: id.to_owned(),
            name: item["display_name"].as_str().map(str::to_owned),
            context_window,
            ..ModelEntry::default()
        };
        if is_loaded {
            loaded.push(entry);
        } else {
            unloaded.push(entry);
        }
    }
    loaded.extend(unloaded);
    Some((loaded, default_model))
}

async fn fetch_lmstudio_models(
    client: &reqwest::Client,
    base_url: &str,
    api_key: Option<&str>,
    headers: &BTreeMap<String, String>,
) -> Result<(Vec<ModelEntry>, Option<String>)> {
    let root = strip_v1_suffix(base_url);
    let v0_url = format!("{root}/api/v0/models");
    if let Ok((_, v0_val)) = get_json_with_server_header(
        client,
        &v0_url,
        ModelApi::OpenaiCompletions,
        api_key,
        headers,
    )
    .await
        && let Some(parsed) = parse_lmstudio_v0_models(&v0_val)
    {
        return Ok(parsed);
    }
    let models = fetch_custom_models(
        client,
        base_url,
        ModelApi::OpenaiCompletions,
        api_key,
        headers,
    )
    .await?;
    Ok((models, None))
}

fn parse_llamacpp_props_n_ctx(value: &Value) -> Option<usize> {
    value["default_generation_settings"]["n_ctx"]
        .as_u64()
        .and_then(|n| usize::try_from(n).ok())
        .filter(|n| *n > 0)
}

fn parse_llamacpp_props_alias(value: &Value) -> Option<String> {
    value["model_alias"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            value["model_path"]
                .as_str()
                .and_then(|p| Path::new(p).file_name())
                .and_then(|n| n.to_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
}

async fn fetch_llamacpp_models(
    client: &reqwest::Client,
    base_url: &str,
    api_key: Option<&str>,
    headers: &BTreeMap<String, String>,
) -> Result<Vec<ModelEntry>> {
    let root = strip_v1_suffix(base_url);
    let v1_url = format!("{root}/v1/models");
    let props_url = format!("{root}/props");
    let (v1_res, props_res) = tokio::join!(
        get_json_with_server_header(
            client,
            &v1_url,
            ModelApi::OpenaiCompletions,
            api_key,
            headers
        ),
        get_json_with_server_header(
            client,
            &props_url,
            ModelApi::OpenaiCompletions,
            api_key,
            headers
        )
    );
    let n_ctx = props_res
        .as_ref()
        .ok()
        .and_then(|(_, props)| parse_llamacpp_props_n_ctx(props));
    let mut models = match v1_res {
        Ok((_, ref v1_val)) => parse_custom_page(v1_val, &mut HashSet::new()),
        Err(err) => {
            if let Ok((_, ref props)) = props_res
                && let Some(alias) = parse_llamacpp_props_alias(props)
            {
                vec![ModelEntry {
                    id: alias,
                    context_window: n_ctx,
                    ..ModelEntry::default()
                }]
            } else {
                return Err(err);
            }
        }
    };
    if let Some(ctx) = n_ctx {
        for model in &mut models {
            model.context_window = Some(ctx);
        }
    }
    Ok(models)
}

fn classify_port_8000_provider(server_header: Option<&str>, value: &Value) -> &'static str {
    let server_low = server_header
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let items = value["data"].as_array();
    let any_owned_by_contains = |needle: &str| {
        items.is_some_and(|arr| {
            arr.iter().any(|item| {
                item["owned_by"]
                    .as_str()
                    .is_some_and(|owner| owner.to_ascii_lowercase().contains(needle))
            })
        })
    };
    if server_low.contains("splash") || any_owned_by_contains("splash") {
        return "splash";
    }
    if server_low.contains("omlx")
        || server_low.contains("mlx")
        || any_owned_by_contains("omlx")
        || any_owned_by_contains("mlx")
    {
        return "omlx";
    }
    let has_max_model_len = items.is_some_and(|arr| {
        arr.iter()
            .any(|item| item.get("max_model_len").is_some_and(|v| !v.is_null()))
    });
    if server_low.contains("vllm") || any_owned_by_contains("vllm") || has_max_model_len {
        return "vllm";
    }
    "local"
}

async fn probe_port_8000(
    client: &reqwest::Client,
    base_url: &str,
) -> Option<(String, CachedLocalProvider)> {
    let models_url = format!("{}/models", base_url.trim_end_matches('/'));
    let empty_headers = BTreeMap::new();
    let (server_header, value) = get_json_with_server_header(
        client,
        &models_url,
        ModelApi::OpenaiCompletions,
        None,
        &empty_headers,
    )
    .await
    .ok()?;
    let models = parse_custom_page(&value, &mut HashSet::new());
    if models.is_empty() {
        return None;
    }
    let id = classify_port_8000_provider(server_header.as_deref(), &value);
    let (name, api) = match local_provider_preset(id) {
        Some(preset) => (preset.name, preset.api),
        None if id == "local" => ("Local OpenAI", ModelApi::OpenaiCompletions),
        None => return None,
    };
    Some((
        id.to_owned(),
        CachedLocalProvider {
            name: name.to_owned(),
            base_url: base_url.trim_end_matches('/').to_owned(),
            api,
            default_model: models.first().map(|m| m.id.clone()),
            models,
        },
    ))
}

async fn discover_local_providers(
    client: &reqwest::Client,
) -> BTreeMap<String, CachedLocalProvider> {
    let empty_headers = BTreeMap::new();
    let ollama_fut = async {
        let preset = local_provider_preset("ollama").unwrap();
        let models = fetch_ollama_models(client, preset.base_url, None, &empty_headers)
            .await
            .ok()
            .filter(|m| !m.is_empty())?;
        Some((
            preset.id.to_owned(),
            CachedLocalProvider {
                name: preset.name.to_owned(),
                base_url: preset.base_url.to_owned(),
                api: preset.api,
                default_model: models.first().map(|m| m.id.clone()),
                models,
            },
        ))
    };
    let lmstudio_fut = async {
        let preset = local_provider_preset("lmstudio").unwrap();
        let (models, default_model) =
            fetch_lmstudio_models(client, preset.base_url, None, &empty_headers)
                .await
                .ok()
                .filter(|(m, _)| !m.is_empty())?;
        Some((
            preset.id.to_owned(),
            CachedLocalProvider {
                name: preset.name.to_owned(),
                base_url: preset.base_url.to_owned(),
                api: preset.api,
                default_model: default_model.or_else(|| models.first().map(|m| m.id.clone())),
                models,
            },
        ))
    };
    let llamacpp_fut = async {
        let preset = local_provider_preset("llama-cpp").unwrap();
        let models = fetch_llamacpp_models(client, preset.base_url, None, &empty_headers)
            .await
            .ok()
            .filter(|m| !m.is_empty())?;
        Some((
            preset.id.to_owned(),
            CachedLocalProvider {
                name: preset.name.to_owned(),
                base_url: preset.base_url.to_owned(),
                api: preset.api,
                default_model: models.first().map(|m| m.id.clone()),
                models,
            },
        ))
    };
    let port_8000_fut = probe_port_8000(client, "http://127.0.0.1:8000/v1");
    let sglang_fut = async {
        let preset = local_provider_preset("sglang").unwrap();
        let models = fetch_custom_models(client, preset.base_url, preset.api, None, &empty_headers)
            .await
            .ok()
            .filter(|m| !m.is_empty())?;
        Some((
            preset.id.to_owned(),
            CachedLocalProvider {
                name: preset.name.to_owned(),
                base_url: preset.base_url.to_owned(),
                api: preset.api,
                default_model: models.first().map(|m| m.id.clone()),
                models,
            },
        ))
    };

    let (ollama, lmstudio, llamacpp, port_8000, sglang) = tokio::join!(
        ollama_fut,
        lmstudio_fut,
        llamacpp_fut,
        port_8000_fut,
        sglang_fut
    );
    let mut out = BTreeMap::new();
    for entry in [ollama, lmstudio, llamacpp, port_8000, sglang]
        .into_iter()
        .flatten()
    {
        out.insert(entry.0, entry.1);
    }
    out
}

pub(super) fn read_models_file_optional(path: &Path) -> ModelsFile {
    match read_models_file(path) {
        Ok(file) => file,
        Err(error) => {
            tracing::warn!(path = %path.display(), %error, "failed to read models.json; ignoring");
            ModelsFile::default()
        }
    }
}

pub(super) fn read_models_file(path: &Path) -> Result<ModelsFile> {
    match fs::read_to_string(path) {
        Ok(text) => super::parse_models_file(path, &text, true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(ModelsFile::default()),
        Err(error) => Err(format!("{}: {error}", path.display()).into()),
    }
}

fn write_models_file(path: &Path, file: &ModelsFile) -> Result<()> {
    let mut bytes = serde_json::to_vec_pretty(file)?;
    bytes.push(b'\n');
    super::write_atomic(path, &bytes)
}

/// The `data[].id` list both OpenAI and Anthropic return from `GET /models`.
fn parse_custom_page(value: &Value, seen: &mut HashSet<String>) -> Vec<ModelEntry> {
    let mut out = Vec::new();
    for item in value["data"].as_array().into_iter().flatten() {
        if item["kind"] == "image" {
            continue;
        }
        let Some(id) = item["id"].as_str().filter(|id| !id.is_empty()) else {
            continue;
        };
        if !seen.insert(id.to_owned()) {
            continue;
        }
        // Field names for the context window used by OpenRouter and Together,
        // Groq, vLLM, Anthropic and Mistral; plain OpenAI reports none.
        let context_window = [
            "context_length",
            "context_window",
            "max_model_len",
            "max_input_tokens",
            "max_context_length",
        ]
        .into_iter()
        .find_map(|field| item[field].as_u64())
        .and_then(|n| usize::try_from(n).ok())
        .filter(|n| *n > 0);
        out.push(ModelEntry {
            id: id.to_owned(),
            name: item["display_name"].as_str().map(str::to_owned),
            context_window,
            ..ModelEntry::default()
        });
    }
    // Google lists `models[]` named `models/<id>`, including embedding models.
    for item in value["models"].as_array().into_iter().flatten() {
        let Some(id) = item["name"]
            .as_str()
            .and_then(|name| name.strip_prefix("models/"))
        else {
            continue;
        };
        let chats = item["supportedGenerationMethods"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|method| method == "generateContent");
        if !chats || !seen.insert(id.to_owned()) {
            continue;
        }
        let limit = |field: &str| {
            item[field]
                .as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .filter(|n| *n > 0)
        };
        out.push(ModelEntry {
            id: id.to_owned(),
            name: item["displayName"].as_str().map(str::to_owned),
            context_window: limit("inputTokenLimit"),
            max_tokens: limit("outputTokenLimit"),
            ..ModelEntry::default()
        });
    }
    out
}

async fn fetch_custom_models(
    client: &reqwest::Client,
    base_url: &str,
    api: ModelApi,
    api_key: Option<&str>,
    headers: &BTreeMap<String, String>,
) -> Result<Vec<ModelEntry>> {
    if api == ModelApi::OpenaiCodexResponses {
        return Err("custom provider does not support openai-codex-responses".into());
    }
    let validated = super::validate_http_url(base_url, "base URL")?;
    let endpoint = format!("{}/models", validated.as_str().trim_end_matches('/'));
    let mut models = Vec::new();
    let mut seen = HashSet::new();
    let mut after_id: Option<String> = None;
    loop {
        let mut url = url::Url::parse(&endpoint)?;
        if let Some(cursor) = after_id.as_deref() {
            url.query_pairs_mut().append_pair("after_id", cursor);
        }
        if matches!(
            api,
            ModelApi::GoogleGenerativeAi | ModelApi::GoogleInteractions
        ) {
            // The default page holds 50 models; a missing model would be dropped from models.json.
            url.query_pairs_mut().append_pair("pageSize", "1000");
        }
        let req = apply_request_auth(
            client.get(url).header("accept", "application/json"),
            api,
            api_key,
            headers,
        );
        let response = req.send().await?;
        let status = response.status();
        let body = response.bytes().await?;
        if !status.is_success() {
            let detail = String::from_utf8_lossy(&body);
            let detail = detail.trim();
            return Err(if detail.is_empty() {
                format!("GET {endpoint} returned {status}").into()
            } else {
                format!("GET {endpoint} returned {status}: {detail}").into()
            });
        }
        let value: Value = serde_json::from_slice(&body)?;
        let before = models.len();
        models.extend(parse_custom_page(&value, &mut seen));
        let has_more = api == ModelApi::AnthropicMessages
            && value["has_more"].as_bool() == Some(true)
            && models.len() > before;
        if let Some(last_id) = value["last_id"].as_str().filter(|id| !id.is_empty())
            && has_more
        {
            after_id = Some(last_id.to_owned());
        } else {
            break;
        }
    }
    Ok(models)
}

fn merge_synced_models(existing: Vec<ModelEntry>, synced: Vec<ModelEntry>) -> Vec<ModelEntry> {
    let mut by_id: HashMap<String, ModelEntry> = existing
        .into_iter()
        .map(|entry| (entry.id.clone(), entry))
        .collect();
    synced
        .into_iter()
        .map(|mut entry| {
            if let Some(old) = by_id.remove(&entry.id) {
                entry.name = old.name.or(entry.name);
                entry.base_url = old.base_url;
                entry.api = old.api;
                entry.fast = old.fast;
                entry.context_window = old.context_window.or(entry.context_window);
                entry.max_tokens = old.max_tokens.or(entry.max_tokens);
                entry.cost = old.cost;
            }
            entry
        })
        .collect()
}

pub(super) async fn connect_custom(
    config_path: &Path,
    store: &AuthStore,
    id: &str,
    account: Option<&str>,
    base_url: &str,
    api: ModelApi,
    api_key: &str,
) -> Result<usize> {
    let id = id.trim();
    if auth::validate_provider_id(id).is_err() || id.contains('/') || id == auth::CUSTOM_PROVIDER_ID
    {
        return Err("provider id must be non-empty and contain no '/', '@' or whitespace".into());
    }
    let account = account.map(auth::validate_account_name).transpose()?;
    if auth::oauth_provider(id).is_some() {
        return Err(format!("provider id {id:?} is reserved for a built-in OAuth provider").into());
    }
    if api == ModelApi::OpenaiCodexResponses {
        return Err("custom provider does not support openai-codex-responses".into());
    }
    let base_url = super::validate_http_url(base_url, "base URL")?
        .as_str()
        .trim_end_matches('/')
        .to_owned();
    let api_key = api_key.trim();
    if api_key.is_empty() {
        return Err("API key must not be empty".into());
    }

    let models_path = config_path.with_file_name("models.json");
    let file = read_models_file(&models_path)?;
    let headers = file
        .providers
        .get(id)
        .map(|entry| resolve_headers(&entry.headers))
        .transpose()?
        .unwrap_or_default();

    let client = custom_http_for(&base_url)?;
    let synced = fetch_custom_models(&client, &base_url, api, Some(api_key), &headers).await?;
    let count = synced.len();
    store.save_api_key(id, account, api_key)?;
    let mut file = read_models_file(&models_path)?;
    let entry = file.providers.entry(id.to_owned()).or_default();
    entry.base_url = Some(base_url);
    entry.api = Some(api);
    entry.models = merge_synced_models(std::mem::take(&mut entry.models), synced);
    write_models_file(&models_path, &file)?;
    Ok(count)
}

fn resolve_headers(headers: &BTreeMap<String, String>) -> Result<BTreeMap<String, String>> {
    headers
        .iter()
        .map(|(name, value)| Ok((name.clone(), resolve_config_value(value)?)))
        .collect()
}

fn resolve_provider_key(
    store: &AuthStore,
    provider_id: &str,
    entry: &ProviderEntry,
) -> Result<Option<String>> {
    if let Some(key) = store.api_key(provider_id)? {
        return Ok(Some(key));
    }
    if let Some(env_name) = entry.api_key_env.as_deref().filter(|v| !v.is_empty())
        && let Ok(key) = env::var(env_name)
        && !key.is_empty()
    {
        return Ok(Some(key));
    }
    entry
        .api_key
        .as_deref()
        .map(resolve_config_value)
        .transpose()
        .map(|opt| opt.filter(|v| !v.is_empty()))
}

struct RefreshTarget {
    id: String,
    base_url: String,
    api: ModelApi,
    key: Option<String>,
    headers: BTreeMap<String, String>,
}

pub(super) fn refresh_custom(config_path: &Path) -> Result<(bool, Option<String>)> {
    let models_path = config_path.with_file_name("models.json");
    let mut file = read_models_file(&models_path)?;
    let mut targets = Vec::new();
    let mut first_error = None;
    {
        let store = AuthStore::new(config_path);
        for (id, entry) in &file.providers {
            if auth::builtin_provider(id).is_some() {
                continue;
            }
            let local_preset = local_provider_preset(id);
            let Some(base_url) = entry
                .base_url
                .as_deref()
                .map(str::trim)
                .filter(|url| !url.is_empty())
                .or_else(|| local_preset.map(|p| p.base_url))
            else {
                continue;
            };
            let Some(api) = entry
                .api
                .or_else(|| local_preset.map(|p| p.api))
                .filter(|api| *api != ModelApi::OpenaiCodexResponses)
            else {
                continue;
            };
            let key = match resolve_provider_key(&store, id, entry) {
                Ok(key) => key,
                Err(error) => {
                    first_error.get_or_insert_with(|| error.to_string());
                    continue;
                }
            };
            let headers = match resolve_headers(&entry.headers) {
                Ok(headers) => headers,
                Err(error) => {
                    first_error.get_or_insert_with(|| error.to_string());
                    continue;
                }
            };
            targets.push(RefreshTarget {
                id: id.clone(),
                base_url: base_url.to_owned(),
                api,
                key,
                headers,
            });
        }
    }
    if targets.is_empty() {
        return Ok((false, first_error));
    }
    let loopback_client = targets
        .iter()
        .any(|target| is_loopback_base_url(&target.base_url))
        .then(|| custom_http(true))
        .transpose()?;
    let remote_client = targets
        .iter()
        .any(|target| !is_loopback_base_url(&target.base_url))
        .then(|| custom_http(false))
        .transpose()?;
    let results = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            futures_util::future::join_all(targets.into_iter().map(|target| {
                let client = if is_loopback_base_url(&target.base_url) {
                    loopback_client
                        .as_ref()
                        .expect("loopback client built")
                        .clone()
                } else {
                    remote_client.as_ref().expect("remote client built").clone()
                };
                async move {
                    let res = match target.id.as_str() {
                        "ollama" => fetch_ollama_models(
                            &client,
                            &target.base_url,
                            target.key.as_deref(),
                            &target.headers,
                        )
                        .await
                        .map(|models| (models, None)),
                        "lmstudio" => {
                            fetch_lmstudio_models(
                                &client,
                                &target.base_url,
                                target.key.as_deref(),
                                &target.headers,
                            )
                            .await
                        }
                        "llama-cpp" => fetch_llamacpp_models(
                            &client,
                            &target.base_url,
                            target.key.as_deref(),
                            &target.headers,
                        )
                        .await
                        .map(|models| (models, None)),
                        _ => fetch_custom_models(
                            &client,
                            &target.base_url,
                            target.api,
                            target.key.as_deref(),
                            &target.headers,
                        )
                        .await
                        .map(|models| (models, None)),
                    };
                    (target.id, res)
                }
            }))
            .await
        });
    let mut any_ok = false;
    for (id, res) in results {
        match res {
            Ok((models, default_model)) => {
                if let Some(entry) = file.providers.get_mut(&id) {
                    entry.models = merge_synced_models(std::mem::take(&mut entry.models), models);
                    if entry.default_model.is_none() && default_model.is_some() {
                        entry.default_model = default_model;
                    }
                    any_ok = true;
                }
            }
            Err(error) => {
                first_error.get_or_insert_with(|| error.to_string());
            }
        }
    }
    if any_ok {
        write_models_file(&models_path, &file)?;
    }
    Ok((any_ok, first_error))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, Options};
    use httpmock::prelude::*;
    use serde_json::json;

    #[test]
    fn a_custom_listing_keeps_the_context_window_the_provider_reports() {
        let page = json!({"data": [
            {"id":"group/art", "kind":"image"},
            {"id": "openrouter", "context_length": 200000},
            {"id": "groq", "context_window": 131072},
            {"id": "vllm", "max_model_len": 32768},
            {"id": "anthropic", "max_input_tokens": 1000000},
            {"id": "mistral", "max_context_length": 128000},
            {"id": "openai"},
        ]});
        let windows: Vec<_> = parse_custom_page(&page, &mut HashSet::new())
            .into_iter()
            .map(|entry| (entry.id, entry.context_window))
            .collect();
        assert_eq!(
            windows,
            [
                ("openrouter".to_owned(), Some(200_000)),
                ("groq".to_owned(), Some(131_072)),
                ("vllm".to_owned(), Some(32_768)),
                ("anthropic".to_owned(), Some(1_000_000)),
                ("mistral".to_owned(), Some(128_000)),
                ("openai".to_owned(), None),
            ]
        );
    }

    #[test]
    fn a_google_listing_keeps_its_chat_models() {
        let page = json!({"models": [
            {"name": "models/gemini-4-neon", "displayName": "Gemini 4 Neon",
             "inputTokenLimit": 1048576, "outputTokenLimit": 65536,
             "supportedGenerationMethods": ["generateContent", "countTokens"]},
            {"name": "models/text-embedding-005", "supportedGenerationMethods": ["embedContent"]},
        ]});
        let models = parse_custom_page(&page, &mut HashSet::new());
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "gemini-4-neon");
        assert_eq!(models[0].context_window, Some(1_048_576));
        assert_eq!(models[0].max_tokens, Some(65_536));
    }

    #[test]
    fn remote_cache_etag_offline_and_user_override_share_one_catalog() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        let config_path = root.path().join("config.toml");
        fs::write(&config_path, "").unwrap();
        let server = MockServer::start();
        let mut first = server.mock(|when, then| {
            when.method(GET)
                .path("/api/models/providers/zai")
                .query_param("types", "chat");
            then.status(200).header("etag", "\"models-v1\"").body(
                json!([
                    {
                        "id": "remote-only",
                        "name": "Remote Only",
                        "contextWindow": 64000,
                        "maxTokens": 4096,
                        "cost": {
                            "input": 1.0,
                            "output": 2.0,
                            "cacheRead": 0.1,
                            "cacheWrite": 0.2
                        }
                    },
                    {
                        "id": "glm-5.4",
                        "name": "GLM-5.4",
                        "contextWindow": 1000000,
                        "maxTokens": 1000000
                    }
                ])
                .to_string(),
            );
        });
        run_refresh(&state, true, &server.base_url());
        assert_eq!(first.calls(), 1);
        assert_eq!(
            read_cache(&state).providers["zai"].etag.as_deref(),
            Some("\"models-v1\"")
        );

        first.delete();
        let second = server.mock(|when, then| {
            when.method(GET)
                .path("/api/models/providers/zai")
                .query_param("types", "chat")
                .header("if-none-match", "\"models-v1\"");
            then.status(304);
        });
        run_refresh(&state, true, &server.base_url());
        assert_eq!(second.calls(), 1);
        let modified = fs::metadata(path(&state)).unwrap().modified().unwrap();
        assert!(!run_refresh(&state, false, &server.base_url()));
        assert_eq!(second.calls(), 1);
        assert_eq!(
            fs::metadata(path(&state)).unwrap().modified().unwrap(),
            modified
        );

        let cached = Config::load(Options {
            workspace: Some(root.path().to_path_buf()),
            config: Some(config_path.clone()),
            state_dir: Some(state.clone()),
            model: Some("zai/remote-only".into()),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(
            cached
                .model_spec("zai/remote-only")
                .unwrap()
                .base_url
                .as_deref(),
            Some("https://api.z.ai/api/coding/paas/v4")
        );
        assert_eq!(
            cached.model_spec("zai/remote-only").unwrap().api_key_env,
            "ZAI_API_KEY"
        );
        let glm = cached.model_spec("zai/glm-5.4").unwrap();
        assert_eq!(glm.context_window, 1_000_000);
        assert_eq!(glm.reserve_output_tokens, 128_000);
        let shown = cached.show(true);
        assert!(
            shown.contains("model.base_url = https://api.z.ai/api/coding/paas/v4 (")
                && shown.contains("catalog.cache)"),
            "{shown}"
        );

        fs::write(
            root.path().join("models.json"),
            json!({"providers": {"zai": {
                "baseUrl": "http://127.0.0.1:1/v1",
                "models": [{
                    "id": "remote-only",
                    "name": "Local Override",
                    "cost": {"input": 1, "output": 2, "cacheWrite": 0.2}
                }]
            }}})
            .to_string(),
        )
        .unwrap();
        drop(server);
        let offline = Config::load(Options {
            workspace: Some(root.path().to_path_buf()),
            config: Some(config_path),
            state_dir: Some(state.clone()),
            model: Some("zai/remote-only".into()),
            ..Default::default()
        })
        .unwrap();
        let local = offline.model_spec("zai/remote-only").unwrap();
        assert_eq!(local.display_name.as_deref(), Some("Local Override"));
        assert_eq!(local.base_url.as_deref(), Some("http://127.0.0.1:1/v1"));
        assert_eq!(local.pricing.input, Some(1.0));
        assert!(
            offline
                .show(true)
                .contains("model.base_url = http://127.0.0.1:1/v1 (")
                && offline.show(true).contains("models.json)")
        );
    }

    fn run_refresh(state: &Path, force: bool, base_url: &str) -> bool {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(refresh_from(state, force, base_url, base_url))
            .unwrap()
    }

    #[test]
    fn clinepass_refresh_uses_only_the_official_pass_bucket() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        let server = MockServer::start();
        let lineup = server.mock(|when, then| {
            when.method(GET).path("/api/v1/ai/cline/recommended-models");
            then.status(200).json_body(json!({
                "recommended": [{"id": "openai/gpt-6-astra"}],
                "free": [{"id": "cline-free/free-model"}],
                "clinePass": [
                    {
                        "id": "cline-pass/glm-5.3",
                        "name": "GLM-5.3 (ClinePass)"
                    },
                    {
                        "id": "cline-pass/kimi-k3",
                        "name": "Kimi K3 (ClinePass)"
                    },
                    {"id": "openai/gpt-6-astra"},
                ],
                "clineCloud": [{"id": "cline-cloud/paid-model"}]
            }));
        });

        assert!(run_refresh(&state, true, &server.base_url()));
        lineup.assert();
        let cache = read_cache(&state);
        let ids = cache.providers[CLINEPASS_PROVIDER]
            .models
            .iter()
            .map(|model| model.id.as_str())
            .collect::<Vec<_>>();
        assert_eq!(ids, ["cline-pass/glm-5.3", "cline-pass/kimi-k3"]);
    }

    #[test]
    fn connect_custom_writes_nothing_on_failure_and_bad_cache_provider_is_isolated() {
        let root = tempfile::tempdir().unwrap();
        let config_path = root.path().join("config.toml");
        let state_dir = root.path().join("state");
        fs::write(&config_path, "").unwrap();
        let store = AuthStore::new(&config_path);
        let server = MockServer::start();
        let failing = server.mock(|when, then| {
            when.method(GET).path("/v1/models");
            then.status(500).body("boom");
        });
        let err = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(connect_custom(
                &config_path,
                &store,
                "custom-gw",
                None,
                &format!("{}/v1", server.base_url()),
                ModelApi::OpenaiResponses,
                "secret-key",
            ))
            .unwrap_err()
            .to_string();
        failing.assert();
        assert!(err.contains("500"), "{err}");
        assert!(!config_path.with_file_name("auth.json").exists());
        assert!(!config_path.with_file_name("models.json").exists());

        write_cache(
            &state_dir,
            &Cache {
                providers: BTreeMap::from([
                    (
                        "anthropic".to_owned(),
                        CachedProvider {
                            checked_at: 1,
                            etag: None,
                            models: vec![ModelEntry {
                                id: "bad-window".into(),
                                context_window: Some(0),
                                ..ModelEntry::default()
                            }],
                        },
                    ),
                    (
                        "zai".to_owned(),
                        CachedProvider {
                            checked_at: 1,
                            etag: None,
                            models: vec![ModelEntry {
                                id: "cached-good".into(),
                                context_window: Some(64_000),
                                max_tokens: Some(4096),
                                ..ModelEntry::default()
                            }],
                        },
                    ),
                ]),
                ..Cache::default()
            },
        )
        .unwrap();
        let cfg = Config::load(Options {
            workspace: Some(root.path().to_path_buf()),
            config: Some(config_path),
            state_dir: Some(state_dir),
            ..Default::default()
        })
        .unwrap();
        assert!(cfg.model_spec("zai/cached-good").is_ok());
    }

    #[test]
    fn read_models_file_optional_tolerates_unknown_fields_and_falls_back_on_broken_json() {
        let root = tempfile::tempdir().unwrap();
        let models_path = root.path().join("models.json");
        fs::write(
            &models_path,
            r#"{
              "description": "extra top-level field",
              "providers": {
                "custom-gw": {
                  "description": "extra provider field",
                  "baseUrl": "https://gw.invalid/v1",
                  "api": "openai-responses",
                  "models": [{"id": "m1", "description": "extra model field"}]
                }
              }
            }"#,
        )
        .unwrap();
        let parsed = read_models_file_optional(&models_path);
        assert!(parsed.providers.contains_key("custom-gw"));
        assert_eq!(parsed.providers["custom-gw"].models.len(), 1);

        fs::write(&models_path, "{broken json").unwrap();
        let fallback = read_models_file_optional(&models_path);
        assert!(fallback.providers.is_empty());
    }

    #[test]
    fn ollama_tags_v1_models_and_show_extract_real_context_windows() {
        let server = MockServer::start();
        let v1_mock = server.mock(|when, then| {
            when.method(GET).path("/v1/models");
            then.status(200).json_body(json!({
                "object": "list",
                "data": [
                    {"id": "qwen2.5-coder:7b", "owned_by": "library"}
                ]
            }));
        });
        let tags_mock = server.mock(|when, then| {
            when.method(GET).path("/api/tags");
            then.status(200).json_body(json!({
                "models": [
                    {"name": "qwen2.5-coder:7b", "model": "qwen2.5-coder:7b"},
                    {"name": "llama3.3:70b", "model": "llama3.3:70b"}
                ]
            }));
        });
        let show_qwen = server.mock(|when, then| {
            when.method(POST)
                .path("/api/show")
                .json_body(json!({"model": "qwen2.5-coder:7b"}));
            then.status(200).json_body(json!({
                "model_info": {"qwen2.context_length": 32768}
            }));
        });
        let show_llama = server.mock(|when, then| {
            when.method(POST)
                .path("/api/show")
                .json_body(json!({"model": "llama3.3:70b"}));
            then.status(200).json_body(json!({
                "parameters": "temperature 0.7\nnum_ctx 65536",
                "model_info": {"llama.context_length": 131072}
            }));
        });

        let client = local_probe_http().unwrap();
        let models = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(fetch_ollama_models(
                &client,
                &format!("{}/v1", server.base_url()),
                None,
                &BTreeMap::new(),
            ))
            .unwrap();

        v1_mock.assert();
        tags_mock.assert();
        show_qwen.assert();
        show_llama.assert();
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "qwen2.5-coder:7b");
        assert_eq!(models[0].context_window, Some(32_768));
        assert_eq!(models[1].id, "llama3.3:70b");
        assert_eq!(models[1].context_window, Some(65_536));
    }

    #[test]
    fn lmstudio_v0_models_and_llamacpp_props_extract_context_windows() {
        let lms_server = MockServer::start();
        let lms_v0 = lms_server.mock(|when, then| {
            when.method(GET).path("/api/v0/models");
            then.status(200).json_body(json!({
                "data": [
                    {
                        "id": "nomic-embed-text",
                        "type": "embeddings",
                        "state": "not-loaded",
                        "max_context_length": 8192
                    },
                    {
                        "id": "qwen3-14b-not-loaded",
                        "type": "llm",
                        "state": "not-loaded",
                        "max_context_length": 40960
                    },
                    {
                        "id": "qwen3-32b-mlx",
                        "type": "llm",
                        "state": "loaded",
                        "max_context_length": 131072,
                        "loaded_context_length": 32768
                    }
                ]
            }));
        });
        let client = local_probe_http().unwrap();
        let (lms_models, default_model) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(fetch_lmstudio_models(
                &client,
                &format!("{}/v1", lms_server.base_url()),
                None,
                &BTreeMap::new(),
            ))
            .unwrap();
        lms_v0.assert();
        assert_eq!(default_model.as_deref(), Some("qwen3-32b-mlx"));
        assert_eq!(lms_models.len(), 2);
        assert_eq!(lms_models[0].id, "qwen3-32b-mlx");
        assert_eq!(lms_models[0].context_window, Some(32_768));
        assert_eq!(lms_models[1].id, "qwen3-14b-not-loaded");
        assert_eq!(lms_models[1].context_window, Some(40_960));

        let llama_server = MockServer::start();
        let llama_v1 = llama_server.mock(|when, then| {
            when.method(GET).path("/v1/models");
            then.status(200).json_body(json!({
                "data": [{"id": "Qwen3-Coder-30B.gguf", "owned_by": "llamacpp"}]
            }));
        });
        let llama_props = llama_server.mock(|when, then| {
            when.method(GET).path("/props");
            then.status(200).json_body(json!({
                "default_generation_settings": {"n_ctx": 65536},
                "model_alias": "Qwen3-Coder-30B"
            }));
        });
        let llama_models = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(fetch_llamacpp_models(
                &client,
                &format!("{}/v1", llama_server.base_url()),
                None,
                &BTreeMap::new(),
            ))
            .unwrap();
        llama_v1.assert();
        llama_props.assert();
        assert_eq!(llama_models.len(), 1);
        assert_eq!(llama_models[0].id, "Qwen3-Coder-30B.gguf");
        assert_eq!(llama_models[0].context_window, Some(65_536));
    }

    #[test]
    fn port_8000_disambiguates_splash_omlx_vllm_in_single_probe() {
        assert_eq!(
            classify_port_8000_provider(
                Some("splash/0.2.1"),
                &json!({"data": [{"id": "qwen3-32b", "owned_by": "splash"}]}),
            ),
            "splash"
        );
        assert_eq!(
            classify_port_8000_provider(
                Some("uvicorn"),
                &json!({"data": [{"id": "mlx-community/Qwen3-32B-4bit", "owned_by": "omlx"}]}),
            ),
            "omlx"
        );
        assert_eq!(
            classify_port_8000_provider(
                None,
                &json!({"data": [{"id": "meta-llama/Llama-4", "owned_by": "vllm", "max_model_len": 131072}]}),
            ),
            "vllm"
        );
        assert_eq!(
            classify_port_8000_provider(
                None,
                &json!({"data": [{"id": "some-model", "owned_by": "organization-owner"}]}),
            ),
            "local"
        );

        let server = MockServer::start();
        let probe_mock = server.mock(|when, then| {
            when.method(GET).path("/v1/models");
            then.status(200)
                .header("server", "uvicorn")
                .json_body(json!({
                    "data": [{
                        "id": "mlx-community/Qwen3-30B-A3B",
                        "owned_by": "omlx",
                        "context_length": 131072
                    }]
                }));
        });
        let client = local_probe_http().unwrap();
        let (detected_id, cached) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(probe_port_8000(
                &client,
                &format!("{}/v1", server.base_url()),
            ))
            .unwrap();
        assert_eq!(probe_mock.calls(), 1);
        assert_eq!(detected_id, "omlx");
        assert_eq!(cached.models.len(), 1);
        assert_eq!(cached.models[0].context_window, Some(131_072));
    }

    #[test]
    fn local_discovered_and_explicit_local_models_are_usable_without_api_key() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("work");
        let state = root.path().join("state");
        fs::create_dir_all(&workspace).unwrap();
        let config_path = root.path().join("config.toml");
        fs::write(&config_path, "").unwrap();

        write_cache(
            &state,
            &Cache {
                local_providers: BTreeMap::from([
                    (
                        "ollama".to_owned(),
                        CachedLocalProvider {
                            name: "Ollama".into(),
                            base_url: "http://127.0.0.1:11434/v1".into(),
                            api: ModelApi::OpenaiCompletions,
                            default_model: Some("qwen2.5-coder:7b".into()),
                            models: vec![ModelEntry {
                                id: "qwen2.5-coder:7b".into(),
                                context_window: Some(32_768),
                                ..ModelEntry::default()
                            }],
                        },
                    ),
                    (
                        "omlx".to_owned(),
                        CachedLocalProvider {
                            name: "oMLX".into(),
                            base_url: "http://127.0.0.1:8000/v1".into(),
                            api: ModelApi::OpenaiCompletions,
                            default_model: Some("qwen3-30b".into()),
                            models: vec![ModelEntry {
                                id: "qwen3-30b".into(),
                                context_window: Some(131_072),
                                ..ModelEntry::default()
                            }],
                        },
                    ),
                ]),
                ..Cache::default()
            },
        )
        .unwrap();

        // Explicit LAN IP local provider in models.json (no apiKey, no api field) is also usable
        // and keeps its explicit LAN URL without mixing in cached loopback models.
        fs::write(
            root.path().join("models.json"),
            json!({
                "providers": {
                    "splash": {
                        "baseUrl": "http://192.168.1.50:8000/v1",
                        "models": [{"id": "splash-mlx", "contextWindow": 65536}]
                    }
                }
            })
            .to_string(),
        )
        .unwrap();

        let cfg = Config::load(Options {
            workspace: Some(workspace),
            config: Some(config_path),
            state_dir: Some(state),
            ..Default::default()
        })
        .unwrap();

        let listed = cfg.models_json(None);
        let models = listed["models"].as_array().unwrap();
        let usable_of = |key: &str| {
            models
                .iter()
                .find(|m| m["key"] == key)
                .and_then(|m| m["usable"].as_bool())
        };
        assert_eq!(usable_of("ollama/qwen2.5-coder:7b"), Some(true));
        assert_eq!(usable_of("omlx/qwen3-30b"), Some(true));
        assert_eq!(usable_of("splash/splash-mlx"), Some(true));
        assert_eq!(
            cfg.model_spec("splash/splash-mlx")
                .unwrap()
                .base_url
                .as_deref(),
            Some("http://192.168.1.50:8000/v1")
        );
        assert_eq!(
            cfg.model_spec("splash/splash-mlx").unwrap().api,
            ModelApi::OpenaiCompletions
        );
        assert_eq!(
            cfg.model_spec("ollama/qwen2.5-coder:7b")
                .unwrap()
                .context_window,
            32_768
        );
    }

    #[test]
    fn custom_local_provider_keeps_id_label_and_loopback_localhost_matches_cached_127() {
        assert!(local_provider_preset("local").is_none());
        assert!(is_local_provider("local"));
        assert!(local_provider_preset("omlx").is_some());

        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        write_cache(
            &state,
            &Cache {
                local_providers: BTreeMap::from([
                    (
                        "ollama".to_owned(),
                        CachedLocalProvider {
                            name: "Ollama".into(),
                            base_url: "http://127.0.0.1:11434/v1".into(),
                            api: ModelApi::OpenaiCompletions,
                            default_model: Some("qwen3:8b".into()),
                            models: vec![ModelEntry {
                                id: "qwen3:8b".into(),
                                context_window: Some(32_768),
                                ..ModelEntry::default()
                            }],
                        },
                    ),
                    (
                        "vllm".to_owned(),
                        CachedLocalProvider {
                            name: "vLLM".into(),
                            base_url: "http://127.0.0.1:8000/v1".into(),
                            api: ModelApi::OpenaiCompletions,
                            default_model: Some("mlx-qwen".into()),
                            models: vec![ModelEntry {
                                id: "mlx-qwen".into(),
                                context_window: Some(131_072),
                                ..ModelEntry::default()
                            }],
                        },
                    ),
                ]),
                ..Cache::default()
            },
        )
        .unwrap();

        // User points ollama to http://localhost:11434/v1 and disambiguates :8000 as omlx
        // via localhost URL even though the probe saw max_model_len and cached "vllm".
        let user_providers = BTreeMap::from([
            (
                "ollama".to_owned(),
                ProviderEntry {
                    base_url: Some("http://localhost:11434/v1".into()),
                    ..Default::default()
                },
            ),
            (
                "omlx".to_owned(),
                ProviderEntry {
                    base_url: Some("http://localhost:8000/v1".into()),
                    ..Default::default()
                },
            ),
        ]);
        let cached = cached_models_for(&state, Some(&user_providers)).unwrap();
        assert!(cached.providers.contains_key("ollama"));
        assert_eq!(cached.providers["ollama"].models[0].id, "qwen3:8b");
        assert!(cached.providers.contains_key("omlx"));
        assert!(!cached.providers.contains_key("vllm"));
        assert_eq!(cached.providers["omlx"].name.as_deref(), Some("oMLX"));
        assert_eq!(cached.providers["omlx"].models[0].id, "mlx-qwen");

        // Explicit empty "splash": {} in models.json also wins over cached "vllm".
        let splash_override = BTreeMap::from([("splash".to_owned(), ProviderEntry::default())]);
        let cached_splash = cached_models_for(&state, Some(&splash_override)).unwrap();
        assert!(cached_splash.providers.contains_key("splash"));
        assert!(!cached_splash.providers.contains_key("vllm"));
        assert_eq!(
            cached_splash.providers["splash"].name.as_deref(),
            Some("Splash")
        );
        assert_eq!(cached_splash.providers["splash"].models[0].id, "mlx-qwen");
    }
}
