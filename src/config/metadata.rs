//! Context windows, output limits and prices from models.dev and LiteLLM, for
//! catalog models that lack them. Only the daemon fetches; loading the
//! configuration reads the cache file.

use super::{ModelCost, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeSet, HashMap},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, SystemTime},
};

const CACHE_FILE: &str = "model-metadata.json";
const MODELS_DEV_URL: &str = "https://models.dev/api.json";
const LITELLM_URL: &str =
    "https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json";
const MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);
/// The first check waits a minute, so a short-lived daemon (a test's, say)
/// downloads nothing.
const FIRST_CHECK: Duration = Duration::from_secs(60);
const CHECK_INTERVAL: Duration = Duration::from_secs(60 * 60);
const FETCH_TIMEOUT: Duration = Duration::from_secs(60);

/// What one source says about a model. Prices are USD per million tokens.
#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Meta {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) context: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) output: Option<usize>,
    #[serde(skip_serializing_if = "ModelCost::is_empty")]
    pub(super) cost: ModelCost,
}

impl Meta {
    fn fill(&mut self, other: &Meta) {
        self.context = self.context.or(other.context);
        self.output = self.output.or(other.output);
        self.cost.input = self.cost.input.or(other.cost.input);
        self.cost.output = self.cost.output.or(other.cost.output);
        self.cost.cache_read = self.cost.cache_read.or(other.cost.cache_read);
        self.cost.cache_write = self.cost.cache_write.or(other.cost.cache_write);
    }
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
struct Record {
    /// The models.dev provider id; empty for LiteLLM.
    #[serde(skip_serializing_if = "String::is_empty")]
    provider: String,
    id: String,
    /// Sold by the model's maker rather than a reseller or cloud route.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    first_party: bool,
    #[serde(flatten)]
    meta: Meta,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
struct Cache {
    models_dev: Vec<Record>,
    litellm: Vec<Record>,
}

fn path(state_dir: &Path) -> PathBuf {
    state_dir.join(CACHE_FILE)
}

fn read_cache(state_dir: &Path) -> Cache {
    fs::read(path(state_dir))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// models.dev: `{provider: {models: {id: {limit, cost}}}}`, cost per million
/// tokens. A provider is the maker when some model names it as the vendor of
/// its `canonical_model_id`.
fn parse_models_dev(value: &Value) -> Vec<Record> {
    let Some(providers) = value.as_object() else {
        return Vec::new();
    };
    let models = || {
        providers.iter().flat_map(|(provider, entry)| {
            entry["models"]
                .as_object()
                .into_iter()
                .flatten()
                .map(move |(id, model)| (provider, id, model))
        })
    };
    let makers = models()
        .filter_map(|(_, _, model)| model["canonical_model_id"].as_str()?.split_once('/'))
        .map(|(maker, _)| maker)
        .collect::<BTreeSet<_>>();
    models()
        .map(|(provider, id, model)| {
            let limit = |field: &str| model["limit"][field].as_u64().map(|n| n as usize);
            let cost = |field: &str| model["cost"][field].as_f64();
            Record {
                provider: provider.clone(),
                id: id.clone(),
                first_party: makers.contains(provider.as_str()),
                meta: Meta {
                    context: limit("context"),
                    output: limit("output"),
                    cost: ModelCost {
                        input: cost("input"),
                        output: cost("output"),
                        cache_read: cost("cache_read"),
                        cache_write: cost("cache_write"),
                    },
                },
            }
        })
        .collect()
}

/// LiteLLM: `{name: {...}}` with prices per token. A name without a route
/// prefix (`claude-sonnet-4-5`, not `bedrock/…` or `us.anthropic.…`) is the
/// maker's own listing.
fn parse_litellm(value: &Value) -> Vec<Record> {
    let per_million = |price: Option<f64>| price.map(|price| (price * 1e12).round() / 1e6);
    value
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, model)| {
            matches!(
                model["mode"].as_str(),
                Some("chat" | "responses" | "completion")
            )
        })
        .map(|(id, model)| {
            let limit = |field: &str| model[field].as_u64().map(|n| n as usize);
            let price = |field: &str| per_million(model[field].as_f64());
            Record {
                provider: String::new(),
                id: id.clone(),
                first_party: normalize(id) == id.to_ascii_lowercase().replace('.', "-"),
                meta: Meta {
                    context: limit("max_input_tokens"),
                    output: limit("max_output_tokens"),
                    cost: ModelCost {
                        input: price("input_cost_per_token"),
                        output: price("output_cost_per_token"),
                        cache_read: price("cache_read_input_token_cost"),
                        cache_write: price("cache_creation_input_token_cost"),
                    },
                },
            }
        })
        .collect()
}

/// Lowercase, drop route prefixes (`openrouter/anthropic/`, `us.anthropic.`)
/// and spell version dots as dashes: `claude-sonnet-4.5` and
/// `claude-sonnet-4-5` are one name.
fn normalize(id: &str) -> String {
    let mut name = id.rsplit('/').next().unwrap_or(id).to_ascii_lowercase();
    while let Some((prefix, rest)) = name.split_once('.')
        && !prefix.is_empty()
        && prefix.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
    {
        name = rest.to_owned();
    }
    name.replace('.', "-")
}

fn digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// One trailing variant suffix of a normalized name: `-latest`, `-thinking`,
/// or a date such as `-20250929` or `-2025-04-14`.
fn variant_suffix(name: &str) -> Option<&str> {
    let (head, tail) = name.rsplit_once('-')?;
    if matches!(tail, "latest" | "thinking") || (tail.len() == 8 && digits(tail)) {
        return Some(head);
    }
    let (head, month) = head.rsplit_once('-')?;
    let (head, year) = head.rsplit_once('-')?;
    let date = [year, month, tail];
    (date.map(str::len) == [4, 2, 2] && date.into_iter().all(digits)).then_some(head)
}

/// A normalized name without its tag (`:free`, `:thinking`, `@20250929`),
/// Bedrock's `-v1` before such a tag, and variant suffixes.
fn strip(name: &str) -> &str {
    let (mut name, tag) = name.split_once([':', '@']).unwrap_or((name, ""));
    if !tag.is_empty()
        && let Some((head, version)) = name.rsplit_once("-v")
        && digits(version)
    {
        name = head;
    }
    while let Some(shorter) = variant_suffix(name) {
        name = shorter;
    }
    name
}

/// Candidates for one name, best first: models.dev from the maker, LiteLLM
/// from the maker, other models.dev, other LiteLLM.
type Ranked = [Option<Meta>; 4];

/// The cache file an index was built from, and when it was last written.
type Loaded = (PathBuf, Option<SystemTime>, Arc<Index>);

#[derive(Default)]
pub(super) struct Index {
    exact: HashMap<String, Meta>,
    names: HashMap<String, Ranked>,
    stripped: HashMap<String, Ranked>,
}

impl Index {
    /// The index of this state directory's cache. The daemon loads the
    /// configuration for most requests, so the index is built again only
    /// when the cache file changed.
    pub(super) fn load(state_dir: &Path) -> Arc<Self> {
        static LOADED: Mutex<Option<Loaded>> = Mutex::new(None);
        let path = path(state_dir);
        let modified = fs::metadata(&path).and_then(|meta| meta.modified()).ok();
        let mut loaded = LOADED.lock().unwrap();
        if let Some((cached, at, index)) = &*loaded
            && *cached == path
            && *at == modified
        {
            return Arc::clone(index);
        }
        let index = Arc::new(Self::build(read_cache(state_dir)));
        *loaded = Some((path, modified, Arc::clone(&index)));
        index
    }

    fn build(cache: Cache) -> Self {
        let mut index = Self::default();
        let mut records = [(0, cache.models_dev), (1, cache.litellm)]
            .into_iter()
            .flat_map(|(source, records)| records.into_iter().map(move |r| (source, r)))
            .collect::<Vec<_>>();
        records.sort_by(|(_, a), (_, b)| (&a.provider, &a.id).cmp(&(&b.provider, &b.id)));
        for (source, record) in records {
            if source == 0 {
                index
                    .exact
                    .insert(format!("{}/{}", record.provider, record.id), record.meta);
            }
            let rank = source + if record.first_party { 0 } else { 2 };
            let name = normalize(&record.id);
            index.stripped.entry(strip(&name).to_owned()).or_default()[rank]
                .get_or_insert(record.meta);
            index.names.entry(name).or_default()[rank].get_or_insert(record.meta);
        }
        index
    }

    /// The same provider's models.dev entry first, then the normalized name,
    /// then the name without suffixes; each field comes from the first
    /// candidate that has it.
    pub(super) fn lookup(&self, provider: &str, id: &str) -> Meta {
        let name = normalize(id);
        let ranked = |map: &HashMap<String, Ranked>, key: &str| {
            map.get(key)
                .into_iter()
                .flatten()
                .flatten()
                .copied()
                .collect::<Vec<_>>()
        };
        let mut meta = Meta::default();
        for found in self
            .exact
            .get(&format!("{provider}/{id}"))
            .copied()
            .into_iter()
            .chain(ranked(&self.names, &name))
            .chain(ranked(&self.stripped, strip(&name)))
        {
            meta.fill(&found);
        }
        meta.context = meta.context.filter(|n| *n > 0);
        meta.output = meta.output.filter(|n| *n > 0);
        meta
    }
}

pub(super) fn stale(state_dir: &Path) -> bool {
    fs::metadata(path(state_dir))
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|modified| SystemTime::now().duration_since(modified).ok())
        .is_none_or(|age| age >= MAX_AGE)
}

async fn fetch(client: &reqwest::Client, url: &str) -> Option<Value> {
    let response = client.get(url).send().await.ok()?.error_for_status().ok()?;
    serde_json::from_slice(&response.bytes().await.ok()?).ok()
}

/// Fetch both sources and rewrite the cache. A source that fails keeps its
/// previous records.
pub(super) fn refresh(state_dir: &Path) -> Result<()> {
    let client = reqwest::Client::builder().timeout(FETCH_TIMEOUT).build()?;
    let (models_dev, litellm) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            futures_util::join!(fetch(&client, MODELS_DEV_URL), fetch(&client, LITELLM_URL))
        });
    if models_dev.is_none() && litellm.is_none() {
        return Ok(());
    }
    let mut cache = read_cache(state_dir);
    if let Some(value) = models_dev {
        cache.models_dev = parse_models_dev(&value);
    }
    if let Some(value) = litellm {
        cache.litellm = parse_litellm(&value);
    }
    super::write_atomic(&path(state_dir), &serde_json::to_vec(&cache)?)
}

/// For as long as the daemon runs, keep this cache and the built-in catalogs
/// at most a day old, and sync the custom providers' model lists once a day.
pub(crate) fn refresh_background(state_dir: PathBuf, config_path: PathBuf) {
    thread::spawn(move || {
        let mut wait = FIRST_CHECK;
        let mut custom_synced: Option<std::time::Instant> = None;
        loop {
            thread::sleep(wait);
            wait = CHECK_INTERVAL;
            if stale(&state_dir)
                && let Err(error) = refresh(&state_dir)
            {
                eprintln!("praxis: could not refresh model metadata: {error}");
            }
            if let Err(error) = super::catalog::refresh(&state_dir, false) {
                eprintln!("praxis: could not refresh the model catalogs: {error}");
            }
            if custom_synced.is_none_or(|at| at.elapsed() >= MAX_AGE) {
                custom_synced = Some(std::time::Instant::now());
                let error = match super::catalog::refresh_custom(&config_path) {
                    Ok((_, error)) => error,
                    Err(error) => Some(error.to_string()),
                };
                if let Some(error) = error {
                    eprintln!("praxis: could not sync a custom provider: {error}");
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ModelCatalog;
    use serde_json::json;

    #[test]
    fn names_from_both_sources_reduce_to_one_model() {
        for (id, normalized, stripped) in [
            (
                "claude-sonnet-4-5",
                "claude-sonnet-4-5",
                "claude-sonnet-4-5",
            ),
            (
                "openrouter/anthropic/claude-sonnet-4.5",
                "claude-sonnet-4-5",
                "claude-sonnet-4-5",
            ),
            (
                "claude-sonnet-4-5-20250929",
                "claude-sonnet-4-5-20250929",
                "claude-sonnet-4-5",
            ),
            (
                "claude-sonnet-4-5-20250929-thinking",
                "claude-sonnet-4-5-20250929-thinking",
                "claude-sonnet-4-5",
            ),
            (
                "anthropic/claude-sonnet-4.5:thinking",
                "claude-sonnet-4-5:thinking",
                "claude-sonnet-4-5",
            ),
            (
                "us.anthropic.claude-sonnet-4-5-20250929-v1:0",
                "claude-sonnet-4-5-20250929-v1:0",
                "claude-sonnet-4-5",
            ),
            (
                "bedrock/us-gov-east-1/anthropic.claude-sonnet-4-5-20250929-v1:0",
                "claude-sonnet-4-5-20250929-v1:0",
                "claude-sonnet-4-5",
            ),
            (
                "vertex_ai/claude-sonnet-4-5@20250929",
                "claude-sonnet-4-5@20250929",
                "claude-sonnet-4-5",
            ),
            (
                "~anthropic/claude-sonnet-latest",
                "claude-sonnet-latest",
                "claude-sonnet",
            ),
            ("gpt-4.1-2025-04-14", "gpt-4-1-2025-04-14", "gpt-4-1"),
            ("azure/gpt-4o", "gpt-4o", "gpt-4o"),
            ("GLM-4.6", "glm-4-6", "glm-4-6"),
            (
                "meta-llama/llama-3.3-70b-instruct:free",
                "llama-3-3-70b-instruct:free",
                "llama-3-3-70b-instruct",
            ),
            (
                "global.amazon.nova-2-lite-v1:0",
                "nova-2-lite-v1:0",
                "nova-2-lite",
            ),
            ("deepseek-v4-pro", "deepseek-v4-pro", "deepseek-v4-pro"),
            (
                "qwen3-235b-a22b-instruct-2507",
                "qwen3-235b-a22b-instruct-2507",
                "qwen3-235b-a22b-instruct-2507",
            ),
        ] {
            assert_eq!(normalize(id), normalized, "{id}");
            assert_eq!(strip(normalized), stripped, "{id}");
        }
    }

    #[test]
    fn cache_fills_only_what_the_catalog_left_unset() {
        let models_dev = json!({
            "anthropic": {"models": {"claude-opus-4-5": {
                "canonical_model_id": "anthropic/claude-opus-4-5",
                "limit": {"context": 200000, "output": 64000},
                "cost": {"input": 5, "output": 25, "cache_read": 0.5, "cache_write": 6.25}
            }}},
            "aihubmix": {"models": {"claude-sonnet-4-5": {
                "canonical_model_id": "anthropic/claude-sonnet-4-5",
                "limit": {"context": 200000, "output": 64000},
                "cost": {"input": 3.3, "output": 16.5, "cache_read": 0.33, "cache_write": 4.125}
            }}},
            "openrouter": {"models": {"anthropic/claude-sonnet-4.5": {
                "canonical_model_id": "anthropic/claude-sonnet-4-5",
                "limit": {"context": 1000000, "output": 64000},
                "cost": {"input": 3, "output": 15, "cache_read": 0.3, "cache_write": 3.75}
            }}}
        });
        let litellm = json!({
            "sample_spec": {"max_input_tokens": "max input tokens", "mode": "one of: chat, embedding"},
            "claude-sonnet-4-5": {
                "max_input_tokens": 200000, "max_output_tokens": 64000,
                "input_cost_per_token": 3e-06, "output_cost_per_token": 1.5e-05,
                "cache_read_input_token_cost": 3e-07, "mode": "chat"
            },
            "us.anthropic.claude-sonnet-4-5-20250929-v1:0": {
                "max_input_tokens": 200000, "max_output_tokens": 64000,
                "input_cost_per_token": 3.3e-06, "output_cost_per_token": 1.65e-05, "mode": "chat"
            },
            "text-embedding-3-small": {
                "max_input_tokens": 8191, "input_cost_per_token": 2e-08, "mode": "embedding"
            }
        });
        let cache = Cache {
            models_dev: parse_models_dev(&models_dev),
            litellm: parse_litellm(&litellm),
        };
        assert_eq!(cache.litellm.len(), 2);
        let root = tempfile::tempdir().unwrap();
        super::super::write_atomic(&path(root.path()), &serde_json::to_vec(&cache).unwrap())
            .unwrap();
        let index = Index::load(root.path());

        // The provider's own models.dev entry wins.
        let own = index.lookup("openrouter", "anthropic/claude-sonnet-4.5");
        assert_eq!((own.context, own.cost.input), (Some(1_000_000), Some(3.0)));
        // Elsewhere the maker's price beats a reseller's; a field the maker's
        // listing lacks comes from the next candidate.
        let dated = index.lookup("my-gw", "claude-sonnet-4-5-20250929");
        assert_eq!(dated.context, Some(200_000));
        assert_eq!(dated.output, Some(64_000));
        assert_eq!(dated.cost.input, Some(3.0));
        assert_eq!(dated.cost.cache_read, Some(0.3));
        assert_eq!(dated.cost.cache_write, Some(4.125));
        assert!(
            index
                .lookup("my-gw", "text-embedding-3-small")
                .context
                .is_none()
        );

        let models_path = root.path().join("models.json");
        fs::write(
            &models_path,
            json!({"providers": {"my-gw": {
                "baseUrl": "https://gw.invalid/v1",
                "api": "anthropic-messages",
                "models": [
                    {"id": "claude-sonnet-4-5-20250929"},
                    {"id": "openrouter/anthropic/claude-sonnet-4.5",
                     "contextWindow": 50000, "cost": {"input": 9}},
                    {"id": "unknown-model"}
                ]
            }}})
            .to_string(),
        )
        .unwrap();
        let (catalog, _) = ModelCatalog::load(&models_path, root.path()).unwrap();
        let filled = &catalog.models["my-gw/claude-sonnet-4-5-20250929"];
        assert_eq!(filled.context_window, 200_000);
        assert_eq!(filled.reserve_output_tokens, 64_000);
        assert_eq!(filled.pricing.input, Some(3.0));
        assert_eq!(filled.pricing.cached_input, Some(0.3));
        let explicit = &catalog.models["my-gw/openrouter/anthropic/claude-sonnet-4.5"];
        assert_eq!(explicit.context_window, 50_000);
        assert_eq!(explicit.reserve_output_tokens, 25_000);
        assert_eq!(explicit.pricing.input, Some(9.0));
        assert_eq!(explicit.pricing.output, Some(15.0));
        let unknown = &catalog.models["my-gw/unknown-model"];
        assert_eq!(
            unknown.context_window,
            crate::config::DEFAULT_CONTEXT_WINDOW
        );
        assert_eq!(unknown.pricing.input, None);
    }
}
