use super::{
    ModelApi, ModelCost, ModelEntry, ModelsFile, ProviderEntry, Result, builtin_catalog,
    resolve_config_value,
};
use crate::{
    auth::{self, AuthStore},
    provider,
};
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

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
struct Cache {
    providers: std::collections::BTreeMap<String, CachedProvider>,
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

pub(super) fn cached_models(state_dir: &Path) -> Option<ModelsFile> {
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
                api_key: None,
                api_key_env: template.map(|(_, env)| env.to_owned()),
                headers: provider.headers.clone(),
                models: cached.models,
            },
        );
    }
    add_accounts(&mut file);
    Some(file)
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

async fn refresh_with_cache(
    state_dir: &Path,
    mut cache: Cache,
    checked_at: u64,
    stale: Vec<&'static String>,
    pi_base_url: &str,
    cline_base_url: &str,
) -> Result<bool> {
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
    if updated {
        write_cache(state_dir, &cache)?;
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
    let cache = read_cache(state_dir);
    let checked_at = now_ms();
    let stale = stale_providers(&cache, force, checked_at);
    if stale.is_empty() {
        return Ok(false);
    }
    refresh_with_cache(
        state_dir,
        cache,
        checked_at,
        stale,
        pi_base_url,
        cline_base_url,
    )
    .await
}

pub(crate) fn refresh(state_dir: &Path, force: bool) -> Result<bool> {
    let cache = read_cache(state_dir);
    let checked_at = now_ms();
    let stale = stale_providers(&cache, force, checked_at);
    if stale.is_empty() {
        return Ok(false);
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(refresh_with_cache(
            state_dir,
            cache,
            checked_at,
            stale,
            BASE_URL,
            CLINE_BASE_URL,
        ))
}

pub(crate) fn refresh_background(state_dir: PathBuf) {
    thread::spawn(move || {
        let _ = refresh(&state_dir, false);
    });
}

const CUSTOM_SYNC_TIMEOUT: Duration = Duration::from_secs(10);
const ANTHROPIC_MODELS_VERSION: &str = "2023-06-01";

fn custom_http() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(CUSTOM_SYNC_TIMEOUT)
        .build()?)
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

fn read_models_file(path: &Path) -> Result<ModelsFile> {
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
    let validated = provider::validate_http_url(base_url, "base URL")?;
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
        let mut req = client.get(url).header("accept", "application/json");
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
            ModelApi::OpenaiCodexResponses => unreachable!(),
        }
        for (name, value) in headers {
            req = req.header(name, value);
        }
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
    let base_url = provider::validate_http_url(base_url, "base URL")?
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

    let client = custom_http()?;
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
            let Some(base_url) = entry
                .base_url
                .as_deref()
                .map(str::trim)
                .filter(|url| !url.is_empty())
            else {
                continue;
            };
            let Some(api) = entry
                .api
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
    let client = custom_http()?;
    let results = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            futures_util::future::join_all(targets.into_iter().map(|target| {
                let client = client.clone();
                async move {
                    let res = fetch_custom_models(
                        &client,
                        &target.base_url,
                        target.api,
                        target.key.as_deref(),
                        &target.headers,
                    )
                    .await;
                    (target.id, res)
                }
            }))
            .await
        });
    let mut any_ok = false;
    for (id, res) in results {
        match res {
            Ok(models) => {
                if let Some(entry) = file.providers.get_mut(&id) {
                    entry.models = merge_synced_models(std::mem::take(&mut entry.models), models);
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
}
