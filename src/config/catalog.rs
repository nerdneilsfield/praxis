use super::{ModelCost, ModelEntry, ModelsFile, ProviderEntry, Result, builtin_catalog};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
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
    fs::create_dir_all(state_dir)?;
    let mut temporary = tempfile::NamedTempFile::new_in(state_dir)?;
    temporary.write_all(&serde_json::to_vec(cache)?)?;
    temporary
        .persist(path(state_dir))
        .map_err(|error| error.error)?;
    Ok(())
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
    models(value).filter_map(sanitize_model).collect()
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
            let account = ProviderEntry {
                name: Some(label.into()),
                base_url: Some(url.into()),
                api: plan.api,
                default_model: plan.default_model.clone(),
                models: plan.models.clone(),
                ..Default::default()
            };
            file.providers.insert(id.into(), account);
        }
    }
}

pub(super) fn cached_models(state_dir: &Path) -> Option<ModelsFile> {
    let cache = read_cache(state_dir);
    let mut file = ModelsFile::default();
    for (provider_id, cached) in cache.providers {
        let Some(provider) = builtin_catalog().providers.get(&provider_id) else {
            continue;
        };
        let template = builtin_catalog()
            .models
            .values()
            .find(|model| model.provider.as_deref() == Some(provider_id.as_str()));
        let models = cached.models;
        if !models.is_empty() {
            file.providers.insert(
                provider_id,
                ProviderEntry {
                    name: provider.name.clone(),
                    base_url: provider.base_url.clone(),
                    default_model: provider.default_model.clone(),
                    api: template.map(|model| model.api),
                    api_key: None,
                    api_key_env: template.map(|model| model.api_key_env.clone()),
                    headers: provider.headers.clone(),
                    models,
                },
            );
        }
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

async fn refresh_from(
    state_dir: &Path,
    force: bool,
    pi_base_url: &str,
    cline_base_url: &str,
) -> Result<bool> {
    let client = reqwest::Client::builder()
        .timeout(ATTEMPT_TIMEOUT)
        .build()?;
    let mut cache = read_cache(state_dir);
    let checked_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let requests = builtin_catalog()
        .providers
        .keys()
        .filter(|id| !ACCOUNTS.iter().any(|a| a.0 == id.as_str()))
        .map(|provider_id| {
            let cached = cache
                .providers
                .get(provider_id)
                .cloned()
                .unwrap_or_default();
            let client = client.clone();
            async move {
                if !force && checked_at.saturating_sub(cached.checked_at) < REFRESH_INTERVAL_MS {
                    return None;
                }
                let mut provider =
                    refresh_provider(&client, pi_base_url, cline_base_url, provider_id, cached)
                        .await?;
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

pub(crate) fn refresh(state_dir: &Path, force: bool) -> Result<bool> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(refresh_from(state_dir, force, BASE_URL, CLINE_BASE_URL))
}

pub(crate) fn refresh_background(state_dir: PathBuf) {
    thread::spawn(move || {
        let _ = refresh(&state_dir, false);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, Options};
    use httpmock::prelude::*;
    use serde_json::json;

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
        assert_eq!(glm.reserve_output_tokens, 131_072);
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
}
