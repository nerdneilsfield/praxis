mod codex;
mod minimax;
mod zcode;
use crate::Result;
use jsonwebtoken::dangerous::insecure_decode_claims;
use oauth2::{
    ClientId, DeviceAuthorizationUrl, RefreshToken, Scope, StandardDeviceAuthorizationResponse,
    TokenResponse, TokenUrl,
    basic::{BasicClient, BasicTokenResponse},
    http::{HeaderMap, HeaderValue, header},
    reqwest::Client as OAuthHttpClient,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{
    fs,
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
    sync::LazyLock,
    time::{SystemTime, UNIX_EPOCH},
};
use tempfile::NamedTempFile;

pub const CUSTOM_PROVIDER_ID: &str = "__custom__";

const OPENAI_CODEX: &str = "openai-codex";
const GITHUB_COPILOT: &str = "github-copilot";
const KIMI_CODING: &str = "kimi-coding";
const GITHUB_COPILOT_CLIENT_ID: &str = "Iv1.b507a08c87ecfe98";
const KIMI_CODING_CLIENT_ID: &str = "17e5f671-d194-4dfb-9706-5516cb48c098";
const GITHUB_DEVICE_CODE_URL: &str = "https://github.com/login/device/code";
const GITHUB_ACCESS_TOKEN_URL: &str = "https://github.com/login/oauth/access_token";
const GITHUB_COPILOT_TOKEN_URL: &str = "https://api.github.com/copilot_internal/v2/token";
const KIMI_DEVICE_CODE_URL: &str = "https://auth.kimi.com/api/oauth/device_authorization";
const KIMI_TOKEN_URL: &str = "https://auth.kimi.com/api/oauth/token";
const GITHUB_COPILOT_USER_AGENT: &str = "GitHubCopilotChat/0.35.0";
const PRAXIS_USER_AGENT: &str = concat!("praxis/", env!("CARGO_PKG_VERSION"));
const REFRESH_MARGIN_MS: u64 = 5 * 60 * 1000;
const COPILOT_HEADERS: &[(&str, &str)] = &[
    ("user-agent", GITHUB_COPILOT_USER_AGENT),
    ("editor-version", "vscode/1.107.0"),
    ("editor-plugin-version", "copilot-chat/0.35.0"),
    ("copilot-integration-id", "vscode-chat"),
];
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

impl AuthMethod {
    pub fn label(self) -> &'static str {
        match self {
            Self::OAuth => "OAuth",
            Self::ApiKey => "Key",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AuthProvider {
    pub id: String,
    pub label: String,
    pub method: AuthMethod,
    pub default_model: Option<String>,
    pub base_url: Option<String>,
}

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

static BUILTIN_PROVIDERS: LazyLock<Vec<AuthProvider>> =
    LazyLock::new(crate::config::builtin_auth_providers);

pub fn builtin_providers() -> impl Iterator<Item = &'static AuthProvider> {
    BUILTIN_PROVIDERS.iter()
}

pub fn builtin_provider(provider: &str) -> Option<&'static AuthProvider> {
    builtin_providers().find(|candidate| candidate.id == provider)
}

pub fn oauth_provider(provider: &str) -> Option<&'static AuthProvider> {
    builtin_provider(provider).filter(|provider| provider.method == AuthMethod::OAuth)
}

/// OAuth credentials returned to the model runtime.
pub struct Credentials {
    pub access_token: String,
    pub account_id: Option<String>,
}

#[derive(Debug, PartialEq)]
pub enum Status {
    LoggedOut,
    LoggedIn { account_id: Option<String> },
}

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

/// Owns the private Pi-format `auth.json` next to `config.toml`.
#[derive(Clone)]
pub struct AuthStore {
    path: PathBuf,
}

impl AuthStore {
    pub fn new(config_path: impl AsRef<Path>) -> Self {
        Self {
            path: config_path.as_ref().with_file_name("auth.json"),
        }
    }

    /// Loads one OAuth credential, refreshing it when less than five minutes remain.
    pub async fn credentials(&self, provider: &str) -> Result<Credentials> {
        let info = oauth_provider(provider)
            .ok_or_else(|| format!("unknown OAuth provider {provider:?}"))?;
        let mut current = self.read_oauth(provider)?.ok_or_else(|| {
            format!(
                "{} is not logged in; run `praxis login {provider}`",
                info.label
            )
        })?;
        if provider == "zcode" {
            return zcode::credentials(&account_http()?, &current).await;
        }
        if current.expires <= now_ms() + REFRESH_MARGIN_MS {
            current = self.refresh(provider, &current).await.map_err(|error| {
                format!(
                    "{} credential refresh failed; run `praxis login {provider}`: {error}",
                    info.label
                )
            })?;
            self.write_oauth(provider, &current)?;
        }
        Ok(Credentials {
            access_token: current.access,
            account_id: current.account_id,
        })
    }

    pub async fn login(&self, provider: &AuthProvider) -> Result<String> {
        match provider.method {
            AuthMethod::ApiKey => return self.login_api_key(provider),
            AuthMethod::OAuth => {}
        }
        let credential = match provider.id.as_str() {
            id @ ("minimax-code" | "minimax-code-global") => {
                minimax::login(&account_http()?, id).await?
            }
            "zcode" => zcode::login(&account_http()?).await?,
            OPENAI_CODEX => codex::login(&oauth_http(OPENAI_CODEX)?).await?,
            GITHUB_COPILOT => {
                let http = oauth_http(GITHUB_COPILOT)?;
                let token = device_token(
                    &http,
                    GITHUB_COPILOT_CLIENT_ID,
                    GITHUB_DEVICE_CODE_URL,
                    GITHUB_ACCESS_TOKEN_URL,
                    Some("read:user"),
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
                )
                .await?;
                kimi_credential(&token)?
            }
            _ => unreachable!(),
        };
        let report = login_report(provider, &credential);
        self.write_oauth(&provider.id, &credential)?;
        Ok(report)
    }

    pub(crate) fn save_api_key(&self, provider_id: &str, key: &str) -> Result<()> {
        let key = key.trim();
        if key.is_empty() {
            return Err("API key must not be empty".into());
        }
        let mut data = self.read_map()?;
        data.insert(
            provider_id.to_owned(),
            serde_json::json!({"type": "api_key", "key": key}),
        );
        write_private_json(&self.path, &data)
    }

    fn login_api_key(&self, provider: &AuthProvider) -> Result<String> {
        let prompt = format!("Enter {} API key: ", provider.label);
        let key = prompt_secret(&prompt)?;
        self.save_api_key(&provider.id, &key)?;
        Ok(format!("Saved API key for {}", provider.label))
    }

    pub fn logout(&self, provider: &str) -> Result<()> {
        let mut data = self.read_map()?;
        if data.remove(provider).is_none() {
            return Ok(());
        }
        if data.is_empty() {
            match fs::remove_file(&self.path) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        } else {
            write_private_json(&self.path, &data)?;
        }
        Ok(())
    }

    pub fn status(&self, provider: &str) -> Result<Status> {
        credential_status(provider, self.read_map()?.remove(provider))
    }

    pub fn statuses(&self, providers: &[AuthProvider]) -> Result<Vec<Status>> {
        let mut data = self.read_map()?;
        providers
            .iter()
            .map(|info| credential_status(&info.id, data.remove(&info.id)))
            .collect()
    }

    pub fn api_key(&self, provider: &str) -> Result<Option<String>> {
        let Some(value) = self.read_map()?.remove(provider) else {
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
        let mut data = self.read_map()?;
        for info in builtin_providers() {
            if matches!(
                credential_status(&info.id, data.remove(&info.id))?,
                Status::LoggedIn { .. }
            ) && let Some(model) = &info.default_model
            {
                return Ok(Some(format!("{}/{}", info.id, model)));
            }
        }
        Ok(None)
    }

    fn read_oauth(&self, provider: &str) -> Result<Option<StoredCredential>> {
        let Some(value) = self.read_map()?.remove(provider) else {
            return Ok(None);
        };
        oauth_credential(provider, value).map(Some)
    }

    fn read_map(&self) -> Result<Map<String, Value>> {
        let text = match fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Map::new()),
            Err(error) => return Err(error.into()),
        };
        serde_json::from_str(&text).map_err(|error| format!("invalid auth.json: {error}").into())
    }

    fn write_oauth(&self, provider: &str, credential: &StoredCredential) -> Result<()> {
        let mut data = self.read_map()?;
        data.insert(provider.to_owned(), serde_json::to_value(credential)?);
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
                minimax::refresh(&account_http()?, provider, &current.refresh).await
            }
            OPENAI_CODEX => codex::refresh(&oauth_http(OPENAI_CODEX)?, &current.refresh).await,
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
    Login(String),
    LoginCustom {
        provider: Option<String>,
        base_url: Option<String>,
        api: Option<String>,
    },
    Logout(String),
    Status,
}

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

fn prompt_secret(prompt: &str) -> Result<String> {
    if io::stdin().is_terminal() {
        Ok(rpassword::prompt_password(prompt)?.trim().to_owned())
    } else {
        prompt_line(prompt)
    }
}

fn parse_custom_api_choice(raw: &str) -> Result<crate::config::ModelApi> {
    match raw.trim() {
        "1" => Ok(crate::config::ModelApi::OpenaiResponses),
        "2" => Ok(crate::config::ModelApi::OpenaiCompletions),
        "3" => Ok(crate::config::ModelApi::AnthropicMessages),
        other => crate::config::parse_custom_api(other),
    }
}

impl AuthCommand {
    pub fn parse(args: &[&str]) -> Result<Self> {
        match args {
            ["login", "custom"] => Ok(Self::LoginCustom {
                provider: None,
                base_url: None,
                api: None,
            }),
            ["login", "custom", provider] => Ok(Self::LoginCustom {
                provider: Some((*provider).to_owned()),
                base_url: None,
                api: None,
            }),
            ["login", provider] => Ok(Self::Login((*provider).to_owned())),
            ["logout", provider] => Ok(Self::Logout((*provider).to_owned())),
            ["auth", "status"] => Ok(Self::Status),
            _ => Err(
                "expected login <provider>, login custom, logout <provider> or auth status".into(),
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

    pub async fn execute(
        self,
        config_path: &Path,
        store: &AuthStore,
        providers: &[AuthProvider],
    ) -> Result<String> {
        match self {
            Self::Login(provider) => {
                let provider = providers
                    .iter()
                    .find(|candidate| candidate.id == provider.as_str())
                    .ok_or_else(|| format!("unknown login provider {provider:?}"))?;
                store.login(provider).await
            }
            Self::LoginCustom {
                provider,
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
                let count = crate::config::Config::connect_custom_provider(
                    config_path,
                    store,
                    &id,
                    &base_url,
                    api,
                    &key,
                )
                .await?;
                Ok(format!(
                    "Connected custom provider {id} ({count} model{})",
                    if count == 1 { "" } else { "s" }
                ))
            }
            Self::Logout(provider) => {
                let label = providers
                    .iter()
                    .find(|candidate| candidate.id == provider.as_str())
                    .ok_or_else(|| format!("unknown login provider {provider:?}"))?
                    .label
                    .clone();
                store.logout(&provider)?;
                Ok(format!("{label}: logged out"))
            }
            Self::Status => {
                let statuses = store.statuses(providers)?;
                Ok(providers
                    .iter()
                    .zip(statuses)
                    .map(|(provider, status)| {
                        let label = &provider.label;
                        match status {
                            Status::LoggedOut => format!("{label}: logged out"),
                            Status::LoggedIn { account_id: None } => format!("{label}: logged in"),
                            Status::LoggedIn {
                                account_id: Some(id),
                            } => format!("{label}: logged in (account {id})"),
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("\n"))
            }
        }
    }
}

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

fn account_http() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()?)
}

fn oauth_http(provider: &str) -> Result<OAuthHttpClient> {
    OAuthHttpClient::builder()
        .default_headers(oauth_headers(provider))
        .build()
        .map_err(|error| format!("could not build OAuth HTTP client: {error}").into())
}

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

async fn device_token(
    http: &OAuthHttpClient,
    client_id: &str,
    device_url: &str,
    token_url: &str,
    scope: Option<&str>,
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
    println!("Open {verification_uri}");
    println!("Enter code: {}", details.user_code().secret());
    Ok(client
        .exchange_device_access_token(&details)
        .request_async(http, tokio::time::sleep, None)
        .await?)
}

async fn exchange_copilot_token(
    http: &OAuthHttpClient,
    token_url: &str,
    github_token: &str,
    label: &str,
) -> Result<StoredCredential> {
    let mut request = http
        .get(token_url)
        .bearer_auth(github_token)
        .header(header::ACCEPT, "application/json");
    for (name, value) in COPILOT_HEADERS {
        request = request.header(*name, *value);
    }
    let response = request.send().await?.error_for_status()?;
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

async fn refresh_kimi(
    http: &OAuthHttpClient,
    token_url: &str,
    refresh_token: &str,
    label: &str,
) -> Result<StoredCredential> {
    let client = BasicClient::new(ClientId::new(KIMI_CODING_CLIENT_ID.to_owned()))
        .set_token_uri(TokenUrl::new(token_url.to_owned())?);
    let token = client
        .exchange_refresh_token(&RefreshToken::new(refresh_token.to_owned()))
        .request_async(http)
        .await?;
    kimi_credential(&token).map_err(|error| format!("{label} token refresh failed: {error}").into())
}

fn kimi_credential(token: &BasicTokenResponse) -> Result<StoredCredential> {
    let refresh = token
        .refresh_token()
        .ok_or("Kimi Code token response has no refresh token")?
        .secret()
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

fn login_report(info: &AuthProvider, credential: &StoredCredential) -> String {
    match (info.id.as_str(), credential.account_id.as_deref()) {
        (OPENAI_CODEX, Some(account_id)) => {
            format!("Logged in to {} (ChatGPT account {account_id})", info.label)
        }
        _ => format!("Logged in to {}", info.label),
    }
}

#[derive(Deserialize)]
struct Claims {
    #[serde(rename = "https://api.openai.com/auth")]
    openai: OpenAiClaims,
}

#[derive(Deserialize)]
struct OpenAiClaims {
    chatgpt_account_id: String,
}

fn account_id(access_token: &str) -> Result<String> {
    let claims: Claims = insecure_decode_claims(access_token)
        .map_err(|_| "failed to extract chatgpt_account_id from access token")?;
    let account_id = claims.openai.chatgpt_account_id;
    if account_id.is_empty() {
        return Err("access token has no chatgpt_account_id".into());
    }
    Ok(account_id)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

fn write_private_json(path: &Path, data: &Map<String, Value>) -> Result<()> {
    let parent = path.parent().ok_or("auth.json has no parent directory")?;
    fs::create_dir_all(parent)?;
    let mut temporary = NamedTempFile::new_in(parent)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        temporary
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    serde_json::to_writer_pretty(temporary.as_file_mut(), data)?;
    temporary.as_file_mut().write_all(b"\n")?;
    temporary.as_file().sync_all()?;
    temporary.persist(path).map_err(|error| error.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use httpmock::prelude::*;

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
        store.logout("openai").unwrap();
        assert_eq!(store.status("openai").unwrap(), Status::LoggedOut);
        assert_eq!(store.api_key("anthropic").unwrap().as_deref(), Some("sk-b"));
        assert_eq!(
            fs::metadata(&store.path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        store.logout("openai").unwrap();
        store.logout("anthropic").unwrap();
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
            )
            .await
            .unwrap();
            let kimi = kimi_credential(&device_token).unwrap();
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
}
