#[cfg(feature = "local")]
mod codex;
#[cfg(feature = "local")]
mod minimax;
#[cfg(feature = "local")]
mod zcode;
use crate::Result;
#[cfg(feature = "local")]
use jsonwebtoken::dangerous::insecure_decode_claims;
#[cfg(feature = "local")]
use oauth2::{
    AsyncHttpClient, ClientId, DeviceAuthorizationUrl, HttpClientError, HttpRequest, HttpResponse,
    RefreshToken, Scope, StandardDeviceAuthorizationResponse, TokenResponse, TokenUrl,
    basic::{BasicClient, BasicTokenResponse},
    http::{HeaderMap, HeaderValue, header},
};
#[cfg(feature = "local")]
use serde::{Deserialize, Serialize};
#[cfg(feature = "local")]
use serde_json::{Map, Value};
#[cfg(feature = "local")]
use std::{
    collections::BTreeMap,
    fs,
    future::Future,
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
    pin::Pin,
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
#[cfg(feature = "local")]
use tracing::Instrument as _;

pub const CUSTOM_PROVIDER_ID: &str = "__custom__";
pub const ADD_ACCOUNT_ID: &str = "__add_account__";

#[cfg(feature = "local")]
const OPENAI_CODEX: &str = "openai-codex";
#[cfg(feature = "local")]
const GITHUB_COPILOT: &str = "github-copilot";
#[cfg(feature = "local")]
const KIMI_CODING: &str = "kimi-coding";
#[cfg(feature = "local")]
const GITHUB_COPILOT_CLIENT_ID: &str = "Iv1.b507a08c87ecfe98";
#[cfg(feature = "local")]
const KIMI_CODING_CLIENT_ID: &str = "17e5f671-d194-4dfb-9706-5516cb48c098";
#[cfg(feature = "local")]
const GITHUB_DEVICE_CODE_URL: &str = "https://github.com/login/device/code";
#[cfg(feature = "local")]
const GITHUB_ACCESS_TOKEN_URL: &str = "https://github.com/login/oauth/access_token";
#[cfg(feature = "local")]
const GITHUB_COPILOT_TOKEN_URL: &str = "https://api.github.com/copilot_internal/v2/token";
#[cfg(feature = "local")]
const KIMI_DEVICE_CODE_URL: &str = "https://auth.kimi.com/api/oauth/device_authorization";
#[cfg(feature = "local")]
const KIMI_TOKEN_URL: &str = "https://auth.kimi.com/api/oauth/token";
#[cfg(feature = "local")]
const GITHUB_COPILOT_USER_AGENT: &str = "GitHubCopilotChat/0.35.0";
#[cfg(feature = "local")]
const PRAXIS_USER_AGENT: &str = concat!("praxis/", env!("CARGO_PKG_VERSION"));
#[cfg(feature = "local")]
const REFRESH_MARGIN_MS: u64 = 5 * 60 * 1000;
#[cfg(feature = "local")]
const AUTH_HTTP_TIMEOUT: Duration = Duration::from_secs(30);
#[cfg(feature = "local")]
const COPILOT_HEADERS: &[(&str, &str)] = &[
    ("user-agent", GITHUB_COPILOT_USER_AGENT),
    ("editor-version", "vscode/1.107.0"),
    ("editor-plugin-version", "copilot-chat/0.35.0"),
    ("copilot-integration-id", "vscode-chat"),
];
#[cfg(feature = "local")]
const KIMI_HEADERS: &[(&str, &str)] = &[
    ("user-agent", PRAXIS_USER_AGENT),
    ("x-msh-platform", "praxis"),
    ("x-msh-version", env!("CARGO_PKG_VERSION")),
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AuthMethod {
    OAuth,
    ApiKey,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AuthProvider {
    pub id: String,
    pub label: String,
    pub method: AuthMethod,
    pub default_model: Option<String>,
    pub base_url: Option<String>,
}

#[cfg(feature = "local")]
pub fn auth_method(provider: &str) -> AuthMethod {
    match provider {
        OPENAI_CODEX
        | GITHUB_COPILOT
        | KIMI_CODING
        | "minimax-code"
        | "minimax-code-global"
        | "zcode" => AuthMethod::OAuth,
        _ => AuthMethod::ApiKey,
    }
}

#[cfg(feature = "local")]
static BUILTIN_PROVIDERS: LazyLock<Vec<AuthProvider>> =
    LazyLock::new(crate::config::builtin_auth_providers);

#[cfg(feature = "local")]
pub fn builtin_providers() -> impl Iterator<Item = &'static AuthProvider> {
    BUILTIN_PROVIDERS.iter()
}

#[cfg(feature = "local")]
pub fn builtin_provider(provider: &str) -> Option<&'static AuthProvider> {
    builtin_providers().find(|candidate| candidate.id == provider)
}

#[cfg(feature = "local")]
pub fn oauth_provider(provider: &str) -> Option<&'static AuthProvider> {
    builtin_provider(provider).filter(|provider| provider.method == AuthMethod::OAuth)
}

/// OAuth credentials returned to the model runtime.
#[cfg(feature = "local")]
pub struct Credentials {
    pub access_token: String,
    pub account_id: Option<String>,
}

/// Transient failure while refreshing an OAuth credential (network, timeout, 429, 5xx).
#[cfg(feature = "local")]
#[derive(Debug)]
pub(crate) struct TransientRefreshError(pub String);

#[cfg(feature = "local")]
impl std::fmt::Display for TransientRefreshError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(feature = "local")]
impl std::error::Error for TransientRefreshError {}

#[cfg(feature = "local")]
enum RefreshErr {
    Transient(String),
    Permanent(String),
}

#[cfg(feature = "local")]
static REFRESH_LOCKS: LazyLock<Mutex<BTreeMap<String, Arc<tokio::sync::Mutex<()>>>>> =
    LazyLock::new(|| Mutex::new(BTreeMap::new()));

#[cfg(feature = "local")]
static AUTH_FILE_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

#[cfg(feature = "local")]
fn refresh_lock(lock_key: &str) -> Arc<tokio::sync::Mutex<()>> {
    let mut map = REFRESH_LOCKS.lock().unwrap_or_else(|e| e.into_inner());
    map.entry(lock_key.to_owned())
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
        .clone()
}

#[derive(Debug, PartialEq)]
pub enum Status {
    LoggedOut,
    LoggedIn { account_id: Option<String> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountEntry {
    pub name: Option<String>,
    pub active: bool,
    pub account_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderAccounts {
    pub logged_in: bool,
    pub account_id: Option<String>,
    pub accounts: Vec<AccountEntry>,
}

pub(crate) fn validate_provider_id(provider: &str) -> Result<&str> {
    let provider = provider.trim();
    if provider.is_empty() || provider.contains('@') || provider.chars().any(char::is_whitespace) {
        return Err("provider id must be non-empty and contain no '@' or whitespace".into());
    }
    Ok(provider)
}

pub fn validate_account_name(account: &str) -> Result<&str> {
    let account = account.trim();
    if account.is_empty() || account.contains('@') || account.chars().any(char::is_whitespace) {
        return Err("account name must be non-empty and contain no '@' or whitespace".into());
    }
    Ok(account)
}

pub fn account_key(provider: &str, account: Option<&str>) -> Result<String> {
    let provider = validate_provider_id(provider)?;
    match account {
        Some(name) => Ok(format!("{provider}@{}", validate_account_name(name)?)),
        None => Ok(provider.to_owned()),
    }
}

pub fn split_account_key(key: &str) -> (&str, Option<&str>) {
    match key.split_once('@') {
        Some((provider, account)) if !account.is_empty() => (provider, Some(account)),
        _ => (key, None),
    }
}

#[cfg(feature = "local")]
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct StoredCredential {
    #[serde(rename = "type")]
    kind: String,
    access: String,
    refresh: String,
    expires: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    account_id: Option<String>,
}

/// One-shot read of `auth.json` and `active-accounts.json` to avoid repeated
/// disk reads when checking multiple candidate providers.
#[cfg(feature = "local")]
pub(crate) struct AuthSnapshot {
    data: Map<String, Value>,
    active: Map<String, Value>,
}

#[cfg(feature = "local")]
impl AuthSnapshot {
    fn active_account(&self, provider: &str) -> Result<Option<String>> {
        let provider = validate_provider_id(provider)?;
        active_account_from(&self.active, provider)
    }

    pub(crate) fn has_saved_provider(&self, provider: &str) -> Result<bool> {
        let provider = validate_provider_id(provider)?;
        Ok(self
            .data
            .keys()
            .any(|key| split_account_key(key).0 == provider))
    }

    pub(crate) fn api_key(&self, provider: &str) -> Result<Option<String>> {
        let active = self.active_account(provider)?;
        let key_name = account_key(provider, active.as_deref())?;
        let Some(value) = self.data.get(&key_name) else {
            return Ok(None);
        };
        if value["type"] != "api_key" {
            return Err(format!("{provider} has an OAuth credential, not an API key").into());
        }
        let key = value["key"]
            .as_str()
            .filter(|key| !key.is_empty())
            .ok_or_else(|| format!("invalid {provider} API key in auth.json"))?;
        Ok(Some(key.to_owned()))
    }

    pub(crate) fn ordered_accounts(&self, provider: &str) -> Result<Vec<Option<String>>> {
        let provider = validate_provider_id(provider)?;
        let active = self.active_account(provider)?;
        let mut accounts = Vec::new();
        for (key, value) in &self.data {
            let (key_provider, name) = split_account_key(key);
            if key_provider != provider {
                continue;
            }
            if matches!(
                credential_status(provider, Some(value.clone()))?,
                Status::LoggedIn { .. }
            ) {
                accounts.push(name.map(str::to_owned));
            }
        }
        accounts.sort();
        if let Some(pos) = accounts
            .iter()
            .position(|entry| entry.as_deref() == active.as_deref())
            && pos > 0
        {
            let active_entry = accounts.remove(pos);
            accounts.insert(0, active_entry);
        }
        Ok(accounts)
    }
}

/// Owns the private Pi-format `auth.json` and global `active-accounts.json` next to `config.toml`.
#[cfg(feature = "local")]
#[derive(Clone)]
pub struct AuthStore {
    path: PathBuf,
    active_path: PathBuf,
    paste_stdin: bool,
}

#[cfg(feature = "local")]
impl AuthStore {
    pub fn new(config_path: impl AsRef<Path>) -> Self {
        let config_path = config_path.as_ref();
        Self {
            path: config_path.with_file_name("auth.json"),
            active_path: config_path.with_file_name("active-accounts.json"),
            paste_stdin: false,
        }
    }

    /// Lets `login` also accept a redirect URL pasted on stdin; only the plain CLI owns stdin.
    pub fn with_stdin_paste(mut self) -> Self {
        self.paste_stdin = true;
        self
    }

    pub(crate) fn snapshot(&self) -> Result<AuthSnapshot> {
        Ok(AuthSnapshot {
            data: self.read_map()?,
            active: self.read_active_map()?,
        })
    }

    pub(crate) fn path_key(&self) -> String {
        self.path.to_string_lossy().into_owned()
    }

    /// Loads one OAuth credential, refreshing it when less than five minutes remain.
    pub async fn credentials(&self, provider: &str) -> Result<Credentials> {
        let active = self.active_account(provider)?;
        self.credentials_for(provider, active.as_deref(), false)
            .await
    }

    /// Loads one OAuth credential and unconditionally refreshes it (used once after HTTP 401).
    pub async fn refresh_credentials(&self, provider: &str) -> Result<Credentials> {
        let active = self.active_account(provider)?;
        self.credentials_for(provider, active.as_deref(), true)
            .await
    }

    /// Loads one OAuth credential for `account` (`None` = default), optionally forcing a refresh.
    pub async fn credentials_for(
        &self,
        provider: &str,
        account: Option<&str>,
        force_refresh: bool,
    ) -> Result<Credentials> {
        let info = oauth_provider(provider)
            .ok_or_else(|| format!("unknown OAuth provider {provider:?}"))?;
        let key = account_key(provider, account)?;
        let mut current = self.read_oauth(&key)?.ok_or_else(|| {
            format!(
                "{} is not logged in; run `praxis auth login {provider}`",
                info.label
            )
        })?;
        if provider == "zcode" {
            return zcode::credentials(&account_http()?, &current, force_refresh)
                .await
                .map_err(|error| {
                    let classified = classify_refresh_error(&info.label, provider, error.as_ref());
                    log_refresh_failure(provider, &key, &classified);
                    into_refresh_error(classified)
                });
        }
        if force_refresh || current.expires <= now_ms() + REFRESH_MARGIN_MS {
            let store_for_refresh = self.clone();
            let provider_for_refresh = provider.to_owned();
            let label_for_refresh = info.label.clone();
            current = refresh_locked(
                self.clone(),
                key,
                provider.to_owned(),
                info.label.clone(),
                force_refresh,
                current.access,
                current.expires,
                move |latest| async move {
                    store_for_refresh
                        .refresh(&provider_for_refresh, &latest)
                        .await
                        .map_err(|error| {
                            classify_refresh_error(
                                &label_for_refresh,
                                &provider_for_refresh,
                                error.as_ref(),
                            )
                        })
                },
            )
            .await?;
        }
        Ok(Credentials {
            access_token: current.access,
            account_id: current.account_id,
        })
    }

    /// `show` gets what the user has to open or type in the browser.
    pub async fn login(
        &self,
        provider: &AuthProvider,
        account: Option<&str>,
        show: &(dyn Fn(&str) + Sync),
    ) -> Result<String> {
        let account = account.map(validate_account_name).transpose()?;
        let key = account_key(&provider.id, account)?;
        match provider.method {
            AuthMethod::ApiKey => return self.login_api_key(provider, account),
            AuthMethod::OAuth => {}
        }
        let credential = match provider.id.as_str() {
            id @ ("minimax-code" | "minimax-code-global") => {
                let http = account_http()?;
                minimax::login(&http, id, show).await?
            }
            "zcode" => {
                let http = account_http()?;
                zcode::login(&http, show).await?
            }
            OPENAI_CODEX => {
                let http = oauth_http(OPENAI_CODEX)?;
                codex::login(&http, show, self.paste_stdin).await?
            }
            GITHUB_COPILOT => {
                let http = oauth_http(GITHUB_COPILOT)?;
                let token = device_token(
                    &http,
                    GITHUB_COPILOT_CLIENT_ID,
                    GITHUB_DEVICE_CODE_URL,
                    GITHUB_ACCESS_TOKEN_URL,
                    Some("read:user"),
                    show,
                )
                .await?;
                exchange_copilot_token(
                    &http,
                    GITHUB_COPILOT_TOKEN_URL,
                    token.access_token().secret(),
                    &provider.label,
                )
                .await?
            }
            KIMI_CODING => {
                let http = oauth_http(KIMI_CODING)?;
                let token = device_token(
                    &http,
                    KIMI_CODING_CLIENT_ID,
                    KIMI_DEVICE_CODE_URL,
                    KIMI_TOKEN_URL,
                    None,
                    show,
                )
                .await?;
                kimi_credential(&token, None)?
            }
            _ => unreachable!(),
        };
        let report = login_report(provider, account, &credential);
        self.write_oauth(&key, &credential)?;
        self.set_active(&provider.id, account)?;
        Ok(report)
    }

    pub(crate) fn save_api_key(
        &self,
        provider_id: &str,
        account: Option<&str>,
        key: &str,
    ) -> Result<()> {
        let account = account.map(validate_account_name).transpose()?;
        let key = key.trim();
        if key.is_empty() {
            return Err("API key must not be empty".into());
        }
        let key_name = account_key(provider_id, account)?;
        {
            let _guard = AUTH_FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let mut data = self.read_map()?;
            data.insert(key_name, serde_json::json!({"type": "api_key", "key": key}));
            write_private_json(&self.path, &data)?;
        }
        self.set_active(provider_id, account)
    }

    fn login_api_key(&self, provider: &AuthProvider, account: Option<&str>) -> Result<String> {
        let prompt = match account {
            Some(name) => format!("Enter {} ({name}) API key: ", provider.label),
            None => format!("Enter {} API key: ", provider.label),
        };
        let key = prompt_secret(&prompt)?;
        self.save_api_key(&provider.id, account, &key)?;
        Ok(match account {
            Some(name) => format!("Saved API key for {} (account {name})", provider.label),
            None => format!("Saved API key for {}", provider.label),
        })
    }

    pub fn logout(&self, provider: &str, account: Option<&str>) -> Result<()> {
        let account = account.map(validate_account_name).transpose()?;
        let key = account_key(provider, account)?;
        {
            let _guard = AUTH_FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let mut data = self.read_map()?;
            let removed = data.remove(&key).is_some();
            if removed {
                remove_or_write_json(&self.path, &data)?;
            }
        }
        self.clear_active_if(provider, account)?;
        Ok(())
    }

    pub fn set_active(&self, provider: &str, account: Option<&str>) -> Result<()> {
        let account = account.map(validate_account_name).transpose()?;
        let key = account_key(provider, account)?;
        let value = self.read_map()?.remove(&key);
        if !matches!(credential_status(provider, value)?, Status::LoggedIn { .. }) {
            return Err(match account {
                Some(name) => format!("{provider} account {name:?} is not saved in auth.json"),
                None => format!("{provider} default account is not saved in auth.json"),
            }
            .into());
        }
        let mut active = self.read_active_map()?;
        match account {
            Some(name) => {
                active.insert(provider.to_owned(), Value::String(name.to_owned()));
            }
            None => {
                active.remove(provider);
            }
        }
        remove_or_write_json(&self.active_path, &active)
    }

    pub fn active_account(&self, provider: &str) -> Result<Option<String>> {
        let provider = validate_provider_id(provider)?;
        active_account_from(&self.read_active_map()?, provider)
    }

    fn clear_active_if(&self, provider: &str, account: Option<&str>) -> Result<()> {
        let mut active = self.read_active_map()?;
        if active_account_from(&active, provider)?.as_deref() == account
            && active.remove(provider).is_some()
        {
            remove_or_write_json(&self.active_path, &active)?;
        }
        Ok(())
    }

    pub(crate) fn has_saved_provider(&self, provider: &str) -> Result<bool> {
        let provider = validate_provider_id(provider)?;
        Ok(self
            .read_map()?
            .keys()
            .any(|key| split_account_key(key).0 == provider))
    }

    /// Saved logged-in account names for `provider`, with the active account first.
    pub fn ordered_accounts(&self, provider: &str) -> Result<Vec<Option<String>>> {
        let provider = validate_provider_id(provider)?;
        let data = self.read_map()?;
        let active = self.active_account(provider)?;
        let mut accounts = Vec::new();
        for (key, value) in &data {
            let (key_provider, name) = split_account_key(key);
            if key_provider != provider {
                continue;
            }
            if matches!(
                credential_status(provider, Some(value.clone()))?,
                Status::LoggedIn { .. }
            ) {
                accounts.push(name.map(str::to_owned));
            }
        }
        accounts.sort();
        if let Some(pos) = accounts
            .iter()
            .position(|entry| entry.as_deref() == active.as_deref())
            && pos > 0
        {
            let active_entry = accounts.remove(pos);
            accounts.insert(0, active_entry);
        }
        Ok(accounts)
    }

    fn resolve_key(&self, provider: &str) -> Result<String> {
        let active = self.active_account(provider)?;
        account_key(provider, active.as_deref())
    }

    pub fn status(&self, provider: &str) -> Result<Status> {
        let key = self.resolve_key(provider)?;
        credential_status(provider, self.read_map()?.remove(&key))
    }

    pub fn statuses(&self, providers: &[AuthProvider]) -> Result<Vec<ProviderAccounts>> {
        let data = self.read_map()?;
        let active_map = self.read_active_map()?;
        providers
            .iter()
            .map(|info| {
                let active_name = active_account_from(&active_map, &info.id)?;
                let mut accounts = Vec::new();
                for (key, value) in &data {
                    let (key_provider, name) = split_account_key(key);
                    if key_provider != info.id {
                        continue;
                    }
                    let Status::LoggedIn { account_id } =
                        credential_status(&info.id, Some(value.clone()))?
                    else {
                        continue;
                    };
                    let active = active_name.as_deref() == name;
                    accounts.push(AccountEntry {
                        name: name.map(str::to_owned),
                        active,
                        account_id,
                    });
                }
                let active_entry = accounts.iter().find(|entry| entry.active);
                Ok(ProviderAccounts {
                    logged_in: active_entry.is_some(),
                    account_id: active_entry.and_then(|entry| entry.account_id.clone()),
                    accounts,
                })
            })
            .collect()
    }

    pub fn api_key(&self, provider: &str) -> Result<Option<String>> {
        let active = self.active_account(provider)?;
        self.api_key_for(provider, active.as_deref())
    }

    pub fn api_key_for(&self, provider: &str, account: Option<&str>) -> Result<Option<String>> {
        let key_name = account_key(provider, account)?;
        let Some(value) = self.read_map()?.remove(&key_name) else {
            return Ok(None);
        };
        if value["type"] != "api_key" {
            return Err(format!("{provider} has an OAuth credential, not an API key").into());
        }
        let key = value["key"]
            .as_str()
            .filter(|key| !key.is_empty())
            .ok_or_else(|| format!("invalid {provider} API key in auth.json"))?;
        Ok(Some(key.to_owned()))
    }

    pub fn default_model(&self) -> Result<Option<String>> {
        let data = self.read_map()?;
        let active = self.read_active_map()?;
        for info in builtin_providers() {
            let active_name = active_account_from(&active, &info.id)?;
            let key = account_key(&info.id, active_name.as_deref())?;
            if matches!(
                credential_status(&info.id, data.get(&key).cloned())?,
                Status::LoggedIn { .. }
            ) && let Some(model) = &info.default_model
            {
                return Ok(Some(format!("{}/{}", info.id, model)));
            }
        }
        Ok(None)
    }

    fn read_oauth(&self, key: &str) -> Result<Option<StoredCredential>> {
        let Some(value) = self.read_map()?.remove(key) else {
            return Ok(None);
        };
        oauth_credential(split_account_key(key).0, value).map(Some)
    }

    fn read_map(&self) -> Result<Map<String, Value>> {
        read_json_map(&self.path, "invalid auth.json")
    }

    fn read_active_map(&self) -> Result<Map<String, Value>> {
        read_json_map(&self.active_path, "invalid active-accounts.json")
    }

    fn write_oauth(&self, key: &str, credential: &StoredCredential) -> Result<()> {
        let _guard = AUTH_FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut data = self.read_map()?;
        data.insert(key.to_owned(), serde_json::to_value(credential)?);
        write_private_json(&self.path, &data)
    }

    async fn refresh(
        &self,
        provider: &str,
        current: &StoredCredential,
    ) -> Result<StoredCredential> {
        let info = oauth_provider(provider)
            .ok_or_else(|| format!("unknown OAuth provider {provider:?}"))?;
        match provider {
            "minimax-code" | "minimax-code-global" => {
                let http = account_http()?;
                minimax::refresh(&http, provider, &current.refresh).await
            }
            OPENAI_CODEX => {
                let http = oauth_http(OPENAI_CODEX)?;
                codex::refresh(&http, &current.refresh).await
            }
            GITHUB_COPILOT => {
                let http = oauth_http(GITHUB_COPILOT)?;
                exchange_copilot_token(
                    &http,
                    GITHUB_COPILOT_TOKEN_URL,
                    &current.refresh,
                    &info.label,
                )
                .await
            }
            KIMI_CODING => {
                let http = oauth_http(KIMI_CODING)?;
                refresh_kimi(&http, KIMI_TOKEN_URL, &current.refresh, &info.label).await
            }
            _ => unreachable!(),
        }
    }
}

#[cfg(feature = "local")]
fn credential_status(provider: &str, value: Option<Value>) -> Result<Status> {
    let Some(value) = value else {
        return Ok(Status::LoggedOut);
    };
    match value["type"].as_str() {
        Some("oauth") => {
            let credential = oauth_credential(provider, value)?;
            Ok(Status::LoggedIn {
                account_id: credential.account_id,
            })
        }
        Some("api_key") if value["key"].as_str().is_some_and(|key| !key.is_empty()) => {
            Ok(Status::LoggedIn { account_id: None })
        }
        _ => Err(format!("invalid {provider} credential in auth.json").into()),
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AuthCommand {
    Login {
        provider: String,
        account: Option<String>,
    },
    LoginCustom {
        provider: Option<String>,
        account: Option<String>,
        base_url: Option<String>,
        api: Option<String>,
    },
    AddAccount,
    Use {
        provider: String,
        account: Option<String>,
    },
    Logout {
        provider: String,
        account: Option<String>,
    },
    Status,
}

#[cfg(feature = "local")]
fn prompt_line(prompt: &str) -> Result<String> {
    if io::stdin().is_terminal() {
        print!("{prompt}");
        io::stdout().flush()?;
    }
    let mut line = String::new();
    let read = io::stdin().read_line(&mut line)?;
    if read == 0 {
        return Err("unexpected end of input".into());
    }
    Ok(line.trim().to_owned())
}

#[cfg(feature = "local")]
fn prompt_secret(prompt: &str) -> Result<String> {
    if io::stdin().is_terminal() {
        Ok(rpassword::prompt_password(prompt)?.trim().to_owned())
    } else {
        prompt_line(prompt)
    }
}

#[cfg(feature = "local")]
pub(crate) fn parse_custom_api_choice(raw: &str) -> Result<crate::config::ModelApi> {
    match raw.trim() {
        "1" => Ok(crate::config::ModelApi::OpenaiResponses),
        "2" => Ok(crate::config::ModelApi::OpenaiCompletions),
        "3" => Ok(crate::config::ModelApi::AnthropicMessages),
        other => crate::config::parse_custom_api(other),
    }
}

impl AuthCommand {
    fn custom(provider: Option<&str>, account: Option<&str>) -> Self {
        Self::LoginCustom {
            provider: provider.map(str::to_owned),
            account: account.map(str::to_owned),
            base_url: None,
            api: None,
        }
    }

    pub fn parse(args: &[&str]) -> Result<Self> {
        match args {
            ["login", "custom"] => Ok(Self::custom(None, None)),
            ["login", "custom", "--account", account] => Ok(Self::custom(None, Some(*account))),
            ["login", "custom", provider] => Ok(Self::custom(Some(*provider), None)),
            ["login", "custom", provider, "--account", account] => {
                Ok(Self::custom(Some(*provider), Some(*account)))
            }
            ["login", provider] => Ok(Self::Login {
                provider: (*provider).to_owned(),
                account: None,
            }),
            ["login", provider, "--account", account] => Ok(Self::Login {
                provider: (*provider).to_owned(),
                account: Some((*account).to_owned()),
            }),
            ["logout", provider] => Ok(Self::Logout {
                provider: (*provider).to_owned(),
                account: None,
            }),
            ["logout", provider, "--account", account] => Ok(Self::Logout {
                provider: (*provider).to_owned(),
                account: Some((*account).to_owned()),
            }),
            ["auth", "use", provider] => Ok(Self::Use {
                provider: (*provider).to_owned(),
                account: None,
            }),
            ["auth", "use", provider, "--account", account] => Ok(Self::Use {
                provider: (*provider).to_owned(),
                account: Some((*account).to_owned()),
            }),
            ["auth", "status"] => Ok(Self::Status),
            _ => Err(
                "expected login <provider> [--account NAME], login custom [<provider>] [--account NAME], logout <provider> [--account NAME], auth use <provider> [--account NAME] or auth status"
                    .into(),
            ),
        }
    }

    pub fn from_slash(input: &str) -> Option<Result<Self>> {
        let input = input.strip_prefix('/')?.trim();
        let args = input.split_whitespace().collect::<Vec<_>>();
        match args.first().copied() {
            Some("login" | "logout" | "auth") => Some(Self::parse(&args)),
            _ => None,
        }
    }

    #[cfg(feature = "local")]
    pub async fn execute(
        self,
        config_path: &Path,
        store: &AuthStore,
        providers: &[AuthProvider],
        show: &(dyn Fn(&str) + Sync),
    ) -> Result<String> {
        match self {
            Self::Login { provider, account } => {
                let provider = find_provider(providers, &provider)?;
                store.login(provider, account.as_deref(), show).await
            }
            Self::LoginCustom {
                provider,
                account,
                base_url,
                api,
            } => {
                let id = match provider {
                    Some(id) => id.trim().to_owned(),
                    None => prompt_line("Provider id: ")?,
                };
                let base_url = match base_url {
                    Some(url) => url.trim().to_owned(),
                    None => prompt_line("Base URL: ")?,
                };
                let api = match api {
                    Some(raw) => crate::config::parse_custom_api(&raw)?,
                    None => parse_custom_api_choice(&prompt_line(
                        "API format (1: openai-responses, 2: openai-completions, 3: anthropic-messages): ",
                    )?)?,
                };
                let key = prompt_secret(&format!("Enter {id} API key: "))?;
                connect_custom(
                    config_path,
                    store,
                    &id,
                    account.as_deref(),
                    &base_url,
                    api,
                    &key,
                )
                .await
            }
            Self::AddAccount => {
                let provider_id = prompt_line("Provider id: ")?;
                let provider = find_provider(providers, &provider_id)?;
                let account = validate_account_name(&prompt_line("Account name: ")?)?.to_owned();
                store.login(provider, Some(&account), show).await
            }
            Self::Use { provider, account } => {
                let label = provider_label_or_saved(providers, store, &provider)?;
                store.set_active(&provider, account.as_deref())?;
                Ok(match account.as_deref().map(str::trim) {
                    Some(name) => format!("{label}: active account set to {name}"),
                    None => format!("{label}: active account set to default"),
                })
            }
            Self::Logout { provider, account } => {
                let label = provider_label_or_saved(providers, store, &provider)?;
                store.logout(&provider, account.as_deref())?;
                Ok(match account.as_deref().map(str::trim) {
                    Some(name) => format!("{label} ({name}): logged out"),
                    None => format!("{label}: logged out"),
                })
            }
            Self::Status => {
                let statuses = store.statuses(providers)?;
                Ok(providers
                    .iter()
                    .zip(statuses)
                    .map(|(provider, status)| {
                        format_provider_status(
                            &provider.label,
                            status.accounts.iter().map(|entry| {
                                (
                                    entry.name.as_deref(),
                                    entry.active,
                                    entry.account_id.as_deref(),
                                )
                            }),
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n"))
            }
        }
    }
}

/// Connect a custom provider and say how many models it has.
#[cfg(feature = "local")]
pub(crate) async fn connect_custom(
    config_path: &Path,
    store: &AuthStore,
    id: &str,
    account: Option<&str>,
    base_url: &str,
    api: crate::config::ModelApi,
    key: &str,
) -> Result<String> {
    let count = crate::config::Config::connect_custom_provider(
        config_path,
        store,
        id,
        account,
        base_url,
        api,
        key,
    )
    .await?;
    Ok(format!(
        "Connected custom provider {} ({count} model{})",
        id.trim(),
        if count == 1 { "" } else { "s" }
    ))
}

pub fn format_provider_status<'a>(
    label: &str,
    accounts: impl IntoIterator<Item = (Option<&'a str>, bool, Option<&'a str>)>,
) -> String {
    let entries: Vec<String> = accounts
        .into_iter()
        .map(|(name, active, account_id)| {
            let name = name.unwrap_or("default");
            let marker = if active { "*" } else { "" };
            match account_id {
                Some(id) => format!("{marker}{name} (account {id})"),
                None => format!("{marker}{name}"),
            }
        })
        .collect();
    if entries.is_empty() {
        format!("{label}: logged out")
    } else {
        format!("{label}: logged in [{}]", entries.join(", "))
    }
}

#[cfg(feature = "local")]
fn find_provider<'a>(providers: &'a [AuthProvider], id: &str) -> Result<&'a AuthProvider> {
    providers
        .iter()
        .find(|candidate| candidate.id == id)
        .ok_or_else(|| format!("unknown login provider {id:?}").into())
}

#[cfg(feature = "local")]
fn provider_label_or_saved(
    providers: &[AuthProvider],
    store: &AuthStore,
    id: &str,
) -> Result<String> {
    if let Ok(provider) = find_provider(providers, id) {
        return Ok(provider.label.clone());
    }
    if store.has_saved_provider(id)? {
        return Ok(id.to_owned());
    }
    Err(format!("unknown login provider {id:?}").into())
}

#[cfg(feature = "local")]
fn oauth_credential(provider: &str, value: Value) -> Result<StoredCredential> {
    let credential: StoredCredential =
        serde_json::from_value(value).map_err(|error| format!("invalid auth.json: {error}"))?;
    if credential.kind != "oauth"
        || credential.access.is_empty()
        || (provider != "zcode" && credential.refresh.is_empty())
        || (provider == OPENAI_CODEX && credential.account_id.as_deref().is_none_or(str::is_empty))
    {
        return Err(format!("invalid {provider} credential in auth.json").into());
    }
    Ok(credential)
}

#[cfg(feature = "local")]
static ACCOUNT_HTTP: LazyLock<std::result::Result<reqwest::Client, String>> = LazyLock::new(|| {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(AUTH_HTTP_TIMEOUT)
        .build()
        .map_err(|error| error.to_string())
});

#[cfg(feature = "local")]
fn account_http() -> Result<reqwest::Client> {
    ACCOUNT_HTTP.clone().map_err(Into::into)
}

#[cfg(feature = "local")]
struct OAuthHttpClient {
    client: reqwest::Client,
    headers: HeaderMap,
}

#[cfg(feature = "local")]
impl<'c> AsyncHttpClient<'c> for OAuthHttpClient {
    type Error = HttpClientError<reqwest::Error>;
    type Future =
        Pin<Box<dyn Future<Output = std::result::Result<HttpResponse, Self::Error>> + Send + 'c>>;

    fn call(&'c self, mut request: HttpRequest) -> Self::Future {
        Box::pin(async move {
            for (name, value) in &self.headers {
                if !request.headers().contains_key(name) {
                    request.headers_mut().insert(name.clone(), value.clone());
                }
            }
            let response = self
                .client
                .execute(request.try_into().map_err(Box::new)?)
                .await
                .map_err(Box::new)?;
            let response = if response.status().is_server_error()
                || matches!(response.status().as_u16(), 408 | 425 | 429)
            {
                response.error_for_status().map_err(Box::new)?
            } else {
                response
            };
            let mut builder = oauth2::http::Response::builder()
                .status(response.status())
                .version(response.version());
            for (name, value) in response.headers() {
                builder = builder.header(name, value);
            }
            builder
                .body(response.bytes().await.map_err(Box::new)?.to_vec())
                .map_err(HttpClientError::Http)
        })
    }
}

#[cfg(feature = "local")]
fn oauth_http(provider: &str) -> Result<OAuthHttpClient> {
    Ok(OAuthHttpClient {
        client: account_http()?,
        headers: oauth_headers(provider),
    })
}

#[cfg(feature = "local")]
fn oauth_headers(provider: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(header::ACCEPT, HeaderValue::from_static("application/json"));
    let provider_headers = match provider {
        GITHUB_COPILOT => COPILOT_HEADERS,
        KIMI_CODING => KIMI_HEADERS,
        _ => &[],
    };
    for &(name, value) in provider_headers {
        headers.insert(
            oauth2::http::HeaderName::from_static(name),
            HeaderValue::from_static(value),
        );
    }
    headers
}

#[cfg(feature = "local")]
async fn device_token(
    http: &OAuthHttpClient,
    client_id: &str,
    device_url: &str,
    token_url: &str,
    scope: Option<&str>,
    show: &(dyn Fn(&str) + Sync),
) -> Result<BasicTokenResponse> {
    let client = BasicClient::new(ClientId::new(client_id.to_owned()))
        .set_device_authorization_url(DeviceAuthorizationUrl::new(device_url.to_owned())?)
        .set_token_uri(TokenUrl::new(token_url.to_owned())?);
    let mut request = client.exchange_device_code();
    if let Some(scope) = scope {
        request = request.add_scope(Scope::new(scope.to_owned()));
    }
    let details: StandardDeviceAuthorizationResponse = request.request_async(http).await?;
    let verification_uri = details.verification_uri_complete().map_or_else(
        || details.verification_uri().to_string(),
        |url| url.secret().to_owned(),
    );
    show(&format!(
        "Open {verification_uri}\nEnter code: {}",
        details.user_code().secret()
    ));
    Ok(client
        .exchange_device_access_token(&details)
        .request_async(http, tokio::time::sleep, None)
        .await?)
}

#[cfg(feature = "local")]
async fn exchange_copilot_token(
    http: &OAuthHttpClient,
    token_url: &str,
    github_token: &str,
    label: &str,
) -> Result<StoredCredential> {
    tracing::debug!(provider = GITHUB_COPILOT, "exchanging github copilot token");
    let mut request = http
        .client
        .get(token_url)
        .bearer_auth(github_token)
        .header(header::ACCEPT, "application/json");
    for (name, value) in COPILOT_HEADERS {
        request = request.header(*name, *value);
    }
    let response = request
        .send()
        .await
        .and_then(|resp| resp.error_for_status())
        .inspect_err(|error| {
            let err_str = error.to_string();
            tracing::warn!(
                provider = GITHUB_COPILOT,
                error = %crate::logging::redact_secrets(&err_str),
                "github copilot token exchange failed"
            );
        })?;
    let value: Value = serde_json::from_str(&response.text().await?)?;
    let access = value["token"]
        .as_str()
        .filter(|token| !token.is_empty())
        .ok_or_else(|| format!("{label} token response has no token"))?;
    let expires_at = value["expires_at"]
        .as_u64()
        .ok_or_else(|| format!("{label} token response has no expires_at"))?;
    Ok(StoredCredential {
        kind: "oauth".to_owned(),
        access: access.to_owned(),
        refresh: github_token.to_owned(),
        expires: expires_at
            .saturating_mul(1000)
            .saturating_sub(REFRESH_MARGIN_MS),
        account_id: None,
    })
}

#[cfg(feature = "local")]
async fn refresh_kimi(
    http: &OAuthHttpClient,
    token_url: &str,
    refresh_token: &str,
    label: &str,
) -> Result<StoredCredential> {
    tracing::debug!(
        provider = KIMI_CODING,
        "requesting kimi oauth token refresh"
    );
    let client = BasicClient::new(ClientId::new(KIMI_CODING_CLIENT_ID.to_owned()))
        .set_token_uri(TokenUrl::new(token_url.to_owned())?);
    let token = client
        .exchange_refresh_token(&RefreshToken::new(refresh_token.to_owned()))
        .request_async(http)
        .await
        .inspect_err(|error| {
            let err_str = error.to_string();
            tracing::warn!(
                provider = KIMI_CODING,
                error = %crate::logging::redact_secrets(&err_str),
                "kimi oauth token refresh failed"
            );
        })?;
    kimi_credential(&token, Some(refresh_token))
        .map_err(|error| format!("{label} token refresh failed: {error}").into())
}

#[cfg(feature = "local")]
fn kimi_credential(
    token: &BasicTokenResponse,
    previous_refresh: Option<&str>,
) -> Result<StoredCredential> {
    let refresh = token
        .refresh_token()
        .map(|refresh| refresh.secret().as_str())
        .filter(|refresh| !refresh.is_empty())
        .or(previous_refresh)
        .filter(|refresh| !refresh.is_empty())
        .ok_or("Kimi Code token response has no refresh token")?
        .to_owned();
    let expires_in = token
        .expires_in()
        .ok_or("Kimi Code token response has no expiry")?
        .as_secs()
        .saturating_mul(1000);
    Ok(StoredCredential {
        kind: "oauth".to_owned(),
        access: token.access_token().secret().to_owned(),
        refresh,
        expires: now_ms().saturating_add(expires_in),
        account_id: None,
    })
}

#[cfg(feature = "local")]
fn login_report(
    info: &AuthProvider,
    account: Option<&str>,
    credential: &StoredCredential,
) -> String {
    let suffix = account
        .map(|name| format!(" (account {name})"))
        .unwrap_or_default();
    match (info.id.as_str(), credential.account_id.as_deref()) {
        (OPENAI_CODEX, Some(account_id)) => {
            format!(
                "Logged in to {}{suffix} (ChatGPT account {account_id})",
                info.label
            )
        }
        _ => format!("Logged in to {}{suffix}", info.label),
    }
}

#[cfg(feature = "local")]
#[derive(Deserialize)]
struct Claims {
    #[serde(rename = "https://api.openai.com/auth")]
    openai: OpenAiClaims,
}

#[cfg(feature = "local")]
#[derive(Deserialize)]
struct OpenAiClaims {
    chatgpt_account_id: String,
}

#[cfg(feature = "local")]
fn account_id(access_token: &str) -> Result<String> {
    let claims: Claims = insecure_decode_claims(access_token)
        .map_err(|_| "failed to extract chatgpt_account_id from access token")?;
    let account_id = claims.openai.chatgpt_account_id;
    if account_id.is_empty() {
        return Err("access token has no chatgpt_account_id".into());
    }
    Ok(account_id)
}

#[cfg(feature = "local")]
fn log_refresh_failure(provider: &str, account_key: &str, err: &RefreshErr) {
    match err {
        RefreshErr::Transient(msg) => {
            tracing::warn!(
                provider,
                account_key,
                kind = "transient",
                error = %crate::logging::redact_secrets(msg),
                "oauth token refresh failed"
            );
        }
        RefreshErr::Permanent(msg) => {
            tracing::warn!(
                provider,
                account_key,
                kind = "permanent",
                error = %crate::logging::redact_secrets(msg),
                "oauth token refresh failed"
            );
        }
    }
}

#[cfg(feature = "local")]
#[allow(clippy::too_many_arguments)]
async fn refresh_locked<F, Fut>(
    store: AuthStore,
    key: String,
    provider: String,
    label: String,
    force_refresh: bool,
    before_access: String,
    before_expires: u64,
    refresh_fn: F,
) -> Result<StoredCredential>
where
    F: FnOnce(StoredCredential) -> Fut + Send + 'static,
    Fut: Future<Output = std::result::Result<StoredCredential, RefreshErr>> + Send + 'static,
{
    let lock = refresh_lock(&format!("{}:{key}", store.path_key()));
    let task_label = label.clone();
    let task_provider = provider.clone();
    let task_key = key.clone();
    let span = tracing::Span::current();
    // Run refresh and persist in a detached task so cancelling the caller does not
    // drop a rotated refresh token before it is written back to auth.json.
    let handle = tokio::spawn(
        async move {
            let _guard = lock.lock().await;
            let latest = store
                .read_oauth(&task_key)
                .map_err(|error| {
                    let err = RefreshErr::Permanent(error.to_string());
                    log_refresh_failure(&task_provider, &task_key, &err);
                    err
                })?
                .ok_or_else(|| {
                    let err = RefreshErr::Permanent(format!(
                        "{task_label} is not logged in; run `praxis auth login {task_provider}`"
                    ));
                    log_refresh_failure(&task_provider, &task_key, &err);
                    err
                })?;
            let updated_by_other =
                latest.access != before_access || latest.expires > before_expires;
            let fresh = latest.expires > now_ms() + REFRESH_MARGIN_MS;
            if fresh && (!force_refresh || updated_by_other) {
                tracing::debug!(
                    provider = %task_provider,
                    account_key = %task_key,
                    updated_by_other,
                    expires_in_ms = latest.expires.saturating_sub(now_ms()),
                    "coalesced oauth token refresh"
                );
                return Ok(latest);
            }
            tracing::debug!(
                provider = %task_provider,
                account_key = %task_key,
                force_refresh,
                "starting oauth token refresh"
            );
            let refreshed = match refresh_fn(latest).await {
                Ok(refreshed) => refreshed,
                Err(err) => {
                    log_refresh_failure(&task_provider, &task_key, &err);
                    return Err(err);
                }
            };
            store.write_oauth(&task_key, &refreshed).map_err(|error| {
                let err = RefreshErr::Permanent(error.to_string());
                log_refresh_failure(&task_provider, &task_key, &err);
                err
            })?;
            tracing::info!(
                provider = %task_provider,
                account_key = %task_key,
                expires_in_ms = refreshed.expires.saturating_sub(now_ms()),
                "completed oauth token refresh"
            );
            Ok(refreshed)
        }
        .instrument(span),
    );
    handle
        .await
        .map_err(|error| {
            tracing::error!(
                provider = %provider,
                account_key = %key,
                error = %error,
                "oauth credential refresh task failed"
            );
            format!("{label} credential refresh task failed: {error}")
        })?
        .map_err(into_refresh_error)
}

#[cfg(feature = "local")]
fn into_refresh_error(err: RefreshErr) -> Box<dyn std::error::Error> {
    match err {
        RefreshErr::Transient(msg) => Box::new(TransientRefreshError(msg)),
        RefreshErr::Permanent(msg) => msg.into(),
    }
}

#[cfg(feature = "local")]
fn is_transient_auth_error(error: &(dyn std::error::Error + 'static)) -> bool {
    let lower = error.to_string().to_ascii_lowercase();
    if [
        "connection refused",
        "invalid_grant",
        "invalid_token",
        "invalid_client",
        "revoked",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
    {
        return false;
    }
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(current) = source {
        if let Some(req) = current.downcast_ref::<reqwest::Error>()
            && (req.is_connect()
                || req.is_timeout()
                || req.is_request()
                || req.is_body()
                || req
                    .status()
                    .is_some_and(|s| matches!(s.as_u16(), 408 | 425 | 429 | 500..=599)))
        {
            return true;
        }
        if let Some(io) = current.downcast_ref::<io::Error>()
            && matches!(
                io.kind(),
                io::ErrorKind::ConnectionReset
                    | io::ErrorKind::ConnectionAborted
                    | io::ErrorKind::BrokenPipe
                    | io::ErrorKind::TimedOut
                    | io::ErrorKind::UnexpectedEof
                    | io::ErrorKind::Interrupted
            )
        {
            return true;
        }
        source = current.source();
    }
    [
        "temporarily_unavailable",
        "server_error",
        "http 408",
        "http 425",
        "http 429",
        "http 500",
        "http 501",
        "http 502",
        "http 503",
        "http 504",
        "http 505",
        "http 520",
        "http 521",
        "http 522",
        "http 523",
        "http 524",
        "timed out",
        "timeout",
        "connection reset",
        "connection closed",
        "connection aborted",
        "broken pipe",
        "unexpected eof",
        "dns error",
        "temporary failure in name resolution",
        "failed to lookup address information",
        "error sending request",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
}

#[cfg(feature = "local")]
fn classify_refresh_error(
    label: &str,
    provider: &str,
    error: &(dyn std::error::Error + 'static),
) -> RefreshErr {
    if is_transient_auth_error(error) {
        RefreshErr::Transient(format!(
            "{label} credential refresh failed temporarily: {error}"
        ))
    } else {
        RefreshErr::Permanent(format!(
            "{label} credential refresh failed; run `praxis auth login {provider}`: {error}"
        ))
    }
}

#[cfg(feature = "local")]
fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

#[cfg(feature = "local")]
fn read_json_map(path: &Path, invalid_message: &str) -> Result<Map<String, Value>> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Map::new()),
        Err(error) => return Err(error.into()),
    };
    serde_json::from_str(&text).map_err(|error| format!("{invalid_message}: {error}").into())
}

#[cfg(feature = "local")]
fn active_account_from(map: &Map<String, Value>, provider: &str) -> Result<Option<String>> {
    match map.get(provider) {
        None => Ok(None),
        Some(Value::String(name)) => Ok(Some(validate_account_name(name)?.to_owned())),
        Some(_) => {
            Err(format!("invalid active account for {provider} in active-accounts.json").into())
        }
    }
}

#[cfg(feature = "local")]
fn remove_or_write_json(path: &Path, data: &Map<String, Value>) -> Result<()> {
    if data.is_empty() {
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    } else {
        write_private_json(path, data)
    }
}

#[cfg(feature = "local")]
fn write_private_json(path: &Path, data: &Map<String, Value>) -> Result<()> {
    let mut bytes = serde_json::to_vec_pretty(data)?;
    bytes.push(b'\n');
    crate::config::write_atomic(path, &bytes)
}

#[cfg(all(test, feature = "local"))]
mod tests {
    use super::*;
    use httpmock::prelude::*;

    #[test]
    fn login_custom_takes_an_account() {
        let custom = |provider: Option<&str>| AuthCommand::LoginCustom {
            provider: provider.map(str::to_owned),
            account: Some("work".to_owned()),
            base_url: None,
            api: None,
        };
        assert_eq!(
            AuthCommand::from_slash("/login custom --account work")
                .unwrap()
                .unwrap(),
            custom(None)
        );
        assert_eq!(
            AuthCommand::from_slash("/login custom acme --account work")
                .unwrap()
                .unwrap(),
            custom(Some("acme"))
        );
    }

    #[test]
    fn stores_private_pi_credential() {
        let credential = StoredCredential {
            kind: "oauth".to_owned(),
            access: "access-test".to_owned(),
            refresh: "refresh-test".to_owned(),
            expires: now_ms() + 3_600_000,
            account_id: Some("acct-test".to_owned()),
        };
        let root = tempfile::tempdir().unwrap();
        let store = AuthStore::new(root.path().join("config.toml"));
        store.write_oauth(OPENAI_CODEX, &credential).unwrap();
        assert_eq!(
            store.status(OPENAI_CODEX).unwrap(),
            Status::LoggedIn {
                account_id: Some("acct-test".to_owned())
            }
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                fs::metadata(&store.path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn logout_removes_only_the_named_credential_and_keeps_the_file_private() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = tempfile::tempdir().unwrap();
        let store = AuthStore::new(root.path().join("config.toml"));
        fs::write(
            &store.path,
            r#"{"openai":{"type":"api_key","key":"sk-a"},"anthropic":{"type":"api_key","key":"sk-b"}}"#,
        )
        .unwrap();
        store.logout("openai", None).unwrap();
        assert_eq!(store.status("openai").unwrap(), Status::LoggedOut);
        assert_eq!(store.api_key("anthropic").unwrap().as_deref(), Some("sk-b"));
        assert_eq!(
            fs::metadata(&store.path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        store.logout("openai", None).unwrap();
        store.logout("anthropic", None).unwrap();
        assert!(!store.path.exists());
    }

    #[test]
    fn a_broken_credential_is_reported_instead_of_treated_as_logged_out() {
        let root = tempfile::tempdir().unwrap();
        let store = AuthStore::new(root.path().join("config.toml"));
        fs::write(
            &store.path,
            r#"{"openai":{"type":"api_key","key":""},"openai-codex":{"type":"oauth","access":"a","refresh":"r","expires":1}}"#,
        )
        .unwrap();
        assert!(store.status("openai").is_err());
        assert!(store.api_key("openai").is_err());
        assert!(store.status("openai-codex").is_err());
        assert!(store.api_key("openai-codex").is_err());
    }

    #[test]
    fn oauth_flows_use_the_device_grant_and_provider_token_shapes() {
        let server = MockServer::start();
        let device = server.mock(|when, then| {
            when.method(POST)
                .path("/device")
                .header("accept", "application/json")
                .header("user-agent", PRAXIS_USER_AGENT)
                .header("x-msh-platform", "praxis");
            then.status(200)
                .header("content-type", "application/json")
                .body(
                    r#"{"device_code":"device-test","user_code":"CODE-TEST","verification_uri":"https://login.test/device","expires_in":900,"interval":1}"#,
                );
        });
        let token = server.mock(|when, then| {
            when.method(POST).path("/token");
            then.status(200)
                .header("content-type", "application/json")
                .body(
                    r#"{"access_token":"kimi-access","token_type":"Bearer","expires_in":3600,"refresh_token":"kimi-refresh"}"#,
                );
        });
        let copilot = server.mock(|when, then| {
            when.method(GET)
                .path("/copilot")
                .header("accept", "application/json")
                .header("user-agent", GITHUB_COPILOT_USER_AGENT)
                .header("authorization", "Bearer github-token");
            then.status(200)
                .header("content-type", "application/json")
                .body(
                    r#"{"token":"tid=test;proxy-ep=proxy.individual.githubcopilot.com;","expires_at":4000000000}"#,
                );
        });

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let kimi_http = oauth_http(KIMI_CODING).unwrap();
            let device_token = device_token(
                &kimi_http,
                "client-test",
                &format!("{}/device", server.base_url()),
                &format!("{}/token", server.base_url()),
                Some("read:user"),
                &|_| {},
            )
            .await
            .unwrap();
            let kimi = kimi_credential(&device_token, None).unwrap();
            assert_eq!(kimi.access, "kimi-access");
            assert_eq!(kimi.refresh, "kimi-refresh");

            let copilot_http = oauth_http(GITHUB_COPILOT).unwrap();
            let copilot = exchange_copilot_token(
                &copilot_http,
                &format!("{}/copilot", server.base_url()),
                "github-token",
                "GitHub Copilot",
            )
            .await
            .unwrap();
            assert_eq!(
                copilot.access,
                "tid=test;proxy-ep=proxy.individual.githubcopilot.com;"
            );
        });
        device.assert();
        token.assert();
        copilot.assert();
    }

    #[test]
    fn rejects_provider_id_with_at_and_keeps_kimi_refresh_when_missing() {
        let root = tempfile::tempdir().unwrap();
        let store = AuthStore::new(root.path().join("config.toml"));
        assert!(store.save_api_key("bad@provider", None, "k").is_err());

        let server = MockServer::start();
        let refresh = server.mock(|when, then| {
            when.method(POST).path("/kimi-refresh");
            then.status(200)
                .header("content-type", "application/json")
                .body(
                    r#"{"access_token":"kimi-access-2","token_type":"Bearer","expires_in":3600}"#,
                );
        });
        let stored = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(refresh_kimi(
                &oauth_http(KIMI_CODING).unwrap(),
                &format!("{}/kimi-refresh", server.base_url()),
                "kimi-refresh-1",
                "Kimi Code",
            ))
            .unwrap();
        refresh.assert();
        assert_eq!(stored.access, "kimi-access-2");
        assert_eq!(stored.refresh, "kimi-refresh-1");
    }

    #[test]
    fn refresh_locked_coalesces_concurrent_rotations_and_persists_after_cancel() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let root = tempfile::tempdir().unwrap();
        let store = AuthStore::new(root.path().join("config.toml"));
        let expired = StoredCredential {
            kind: "oauth".to_owned(),
            access: "old-access".to_owned(),
            refresh: "old-refresh".to_owned(),
            expires: now_ms().saturating_sub(1_000),
            account_id: Some("acct-1".to_owned()),
        };
        store.write_oauth(OPENAI_CODEX, &expired).unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let calls1 = Arc::clone(&calls);
            let calls2 = Arc::clone(&calls);
            let s1 = store.clone();
            let s2 = store.clone();
            let (r1, r2) = tokio::join!(
                refresh_locked(
                    s1,
                    OPENAI_CODEX.to_owned(),
                    OPENAI_CODEX.to_owned(),
                    "OpenAI Codex".to_owned(),
                    true,
                    expired.access.clone(),
                    expired.expires,
                    move |_| async move {
                        calls1.fetch_add(1, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(60)).await;
                        Ok(StoredCredential {
                            kind: "oauth".to_owned(),
                            access: "new-access".to_owned(),
                            refresh: "new-refresh".to_owned(),
                            expires: now_ms() + 3_600_000,
                            account_id: Some("acct-1".to_owned()),
                        })
                    },
                ),
                refresh_locked(
                    s2,
                    OPENAI_CODEX.to_owned(),
                    OPENAI_CODEX.to_owned(),
                    "OpenAI Codex".to_owned(),
                    true,
                    expired.access.clone(),
                    expired.expires,
                    move |_| async move {
                        calls2.fetch_add(1, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(60)).await;
                        Ok(StoredCredential {
                            kind: "oauth".to_owned(),
                            access: "other-access".to_owned(),
                            refresh: "other-refresh".to_owned(),
                            expires: now_ms() + 3_600_000,
                            account_id: Some("acct-1".to_owned()),
                        })
                    },
                ),
            );
            assert_eq!(calls.load(Ordering::SeqCst), 1);
            let c1 = r1.unwrap();
            let c2 = r2.unwrap();
            assert_eq!(c1.access, c2.access);

            // Cancelling the caller future must still allow the detached refresh to persist.
            let cancelled = tokio::time::timeout(
                Duration::from_millis(10),
                refresh_locked(
                    store.clone(),
                    OPENAI_CODEX.to_owned(),
                    OPENAI_CODEX.to_owned(),
                    "OpenAI Codex".to_owned(),
                    true,
                    c1.access.clone(),
                    c1.expires,
                    move |_| async move {
                        tokio::time::sleep(Duration::from_millis(80)).await;
                        Ok(StoredCredential {
                            kind: "oauth".to_owned(),
                            access: "rotated-after-cancel".to_owned(),
                            refresh: "refresh-after-cancel".to_owned(),
                            expires: now_ms() + 3_600_000,
                            account_id: Some("acct-1".to_owned()),
                        })
                    },
                ),
            )
            .await;
            assert!(cancelled.is_err());
            tokio::time::sleep(Duration::from_millis(160)).await;
            let persisted = store.read_oauth(OPENAI_CODEX).unwrap().unwrap();
            assert_eq!(persisted.access, "rotated-after-cancel");
            assert_eq!(persisted.refresh, "refresh-after-cancel");
        });
    }

    #[test]
    fn classifies_transient_and_permanent_refresh_errors() {
        let transient_http: Box<dyn std::error::Error> =
            "Z.AI customer lookup failed (HTTP 502 Bad Gateway)".into();
        assert!(matches!(
            classify_refresh_error("Z.AI", "zcode", transient_http.as_ref()),
            RefreshErr::Transient(_)
        ));
        let transient_timeout: Box<dyn std::error::Error> =
            "request error: operation timed out".into();
        assert!(matches!(
            classify_refresh_error("OpenAI Codex", OPENAI_CODEX, transient_timeout.as_ref()),
            RefreshErr::Transient(_)
        ));
        let invalid_grant: Box<dyn std::error::Error> = "invalid_grant: token revoked".into();
        assert!(matches!(
            classify_refresh_error("OpenAI Codex", OPENAI_CODEX, invalid_grant.as_ref()),
            RefreshErr::Permanent(_)
        ));
    }
}
