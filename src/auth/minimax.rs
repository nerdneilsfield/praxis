use super::{Result, StoredCredential, now_ms};
use oauth2::PkceCodeChallenge;
use reqwest::StatusCode;
use serde::Deserialize;
use serde_json::Value;
use std::time::{Duration, Instant};

const MINIMAX_CODE: &str = "minimax-code";
const MINIMAX_CODE_GLOBAL: &str = "minimax-code-global";
const CLIENT_ID: &str = "mcode-public";
const SCOPE: &str = "agent.default";
const AUDIENCE: &str = "agent-backend";
const DEVICE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";

#[derive(Clone, Copy)]
struct Site {
    account: &'static str,
}

#[derive(Deserialize)]
struct DeviceAuthorization {
    device_code: Option<String>,
    user_code: String,
    #[serde(alias = "verification_url")]
    verification_uri: Option<String>,
    verification_uri_complete: Option<String>,
    expires_in: Option<u64>,
    expired_in: Option<u64>,
    interval: Option<u64>,
}

struct DeviceFlow {
    verifier: String,
    poll_field: &'static str,
    poll_code: String,
    user_code: String,
    verification_uri: String,
    expires_in: u64,
    interval: Duration,
}

#[derive(Deserialize)]
struct TokenGrant {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: u64,
}

pub(super) async fn login(
    http: &reqwest::Client,
    provider: &str,
    show: &(dyn Fn(&str) + Sync),
) -> Result<StoredCredential> {
    let site = site(provider)?;
    let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
    let (status, body) = post_form(
        http,
        &format!("{}/oauth2/device/code", site.account),
        &[
            ("client_id", CLIENT_ID),
            ("scope", SCOPE),
            ("audience", AUDIENCE),
            ("code_challenge", challenge.as_str()),
            ("code_challenge_method", challenge.method().as_str()),
        ],
    )
    .await?;
    if !status.is_success() || text(&body, "error").is_some() {
        let msg = oauth_error(status, &body);
        tracing::warn!(
            provider,
            error = %crate::logging::redact_secrets(&msg),
            "minimax oauth device authorization failed"
        );
        return Err(msg.into());
    }
    let device: DeviceAuthorization = serde_json::from_value(body)?;
    let flow = DeviceFlow::parse(device, verifier.secret().clone())?;

    show(&format!(
        "Open {}\nEnter code: {}",
        flow.verification_uri, flow.user_code
    ));

    let grant = poll_device_token(http, site, &flow)
        .await
        .inspect_err(|error| {
            let err_str = error.to_string();
            tracing::warn!(
                provider,
                error = %crate::logging::redact_secrets(&err_str),
                "minimax oauth device token polling failed"
            );
        })?;
    let cred = credential(grant, None)?;
    tracing::info!(provider, "minimax oauth login succeeded");
    Ok(cred)
}

pub(super) async fn refresh(
    http: &reqwest::Client,
    provider: &str,
    refresh: &str,
) -> Result<StoredCredential> {
    tracing::debug!(provider, "requesting minimax oauth token refresh");
    let site = site(provider)?;
    let (status, body) = post_form(
        http,
        &format!("{}/oauth2/token", site.account),
        &[
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh),
            ("client_id", CLIENT_ID),
            ("scope", SCOPE),
            ("audience", AUDIENCE),
        ],
    )
    .await
    .inspect_err(|error| {
        let err_str = error.to_string();
        tracing::warn!(
            provider,
            error = %crate::logging::redact_secrets(&err_str),
            "minimax oauth token refresh request failed"
        );
    })?;
    if !status.is_success() || text(&body, "error").is_some() {
        let msg = oauth_error(status, &body);
        tracing::warn!(
            provider,
            error = %crate::logging::redact_secrets(&msg),
            "minimax oauth token refresh failed"
        );
        return Err(msg.into());
    }
    let grant = serde_json::from_value(body)?;
    credential(grant, Some(refresh))
}

impl DeviceFlow {
    fn parse(authorization: DeviceAuthorization, verifier: String) -> Result<Self> {
        let user_code = nonempty(Some(&authorization.user_code))
            .ok_or("MiniMax OAuth missing user code")?
            .to_owned();
        let device_code = nonempty(authorization.device_code.as_deref());
        let account_expires_in = authorization.expired_in.and_then(expired_in_seconds);
        let by_user = device_code.is_none() && account_expires_in.is_some();
        let poll_field = if by_user { "user_code" } else { "device_code" };
        let poll_code = match (device_code, by_user) {
            (Some(device_code), _) => device_code.to_owned(),
            (None, true) => user_code.clone(),
            (None, false) => {
                return Err("MiniMax OAuth invalid_device_authorization_response".into());
            }
        };
        let verification_uri = nonempty(authorization.verification_uri_complete.as_deref())
            .or_else(|| nonempty(authorization.verification_uri.as_deref()))
            .ok_or("MiniMax OAuth invalid_device_authorization_response")?
            .to_owned();
        let expires_in = authorization
            .expires_in
            .filter(|expires_in| *expires_in > 0)
            .or(account_expires_in)
            .ok_or("MiniMax OAuth invalid_device_authorization_response")?;
        let interval = authorization
            .interval
            .filter(|interval| *interval > 0)
            .map(|interval| {
                if by_user {
                    Duration::from_millis(interval)
                } else {
                    Duration::from_secs(interval)
                }
            })
            .unwrap_or(Duration::from_secs(5));
        Ok(Self {
            verifier,
            poll_field,
            poll_code,
            user_code,
            verification_uri,
            expires_in,
            interval,
        })
    }
}

async fn poll_device_token(
    http: &reqwest::Client,
    site: Site,
    flow: &DeviceFlow,
) -> Result<TokenGrant> {
    let deadline = Instant::now() + Duration::from_secs(flow.expires_in);
    let mut interval = flow.interval;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("MiniMax OAuth device authorization expired".into());
        }

        let (status, body) = post_form(
            http,
            &format!("{}/oauth2/token", site.account),
            &[
                ("grant_type", DEVICE_GRANT),
                (flow.poll_field, flow.poll_code.as_str()),
                ("client_id", CLIENT_ID),
                ("code_verifier", flow.verifier.as_str()),
            ],
        )
        .await?;
        let state = text(&body, "status");
        let error = text(&body, "error");
        if state == Some("pending") || error == Some("authorization_pending") {
            let remaining = deadline.saturating_duration_since(Instant::now());
            tokio::time::sleep(interval.min(remaining)).await;
            continue;
        }
        if state == Some("slow_down") || error == Some("slow_down") {
            interval += Duration::from_secs(5);
            let remaining = deadline.saturating_duration_since(Instant::now());
            tokio::time::sleep(interval.min(remaining)).await;
            continue;
        }
        if !status.is_success() || error.is_some() {
            return Err(oauth_error(status, &body).into());
        }
        return Ok(serde_json::from_value(body)?);
    }
}

async fn post_form(
    http: &reqwest::Client,
    url: &str,
    form: &[(&str, &str)],
) -> Result<(StatusCode, Value)> {
    let response = http.post(url).form(form).send().await?;
    let status = response.status();
    Ok((status, response.json().await?))
}

fn credential(grant: TokenGrant, previous_refresh: Option<&str>) -> Result<StoredCredential> {
    let refresh = nonempty(grant.refresh_token.as_deref())
        .or(previous_refresh)
        .ok_or("MiniMax OAuth returned no refresh token")?
        .to_owned();
    Ok(StoredCredential {
        kind: "oauth".to_owned(),
        account_id: None,
        access: grant.access_token,
        refresh,
        expires: now_ms().saturating_add(grant.expires_in.saturating_mul(1_000)),
    })
}

fn site(provider: &str) -> Result<Site> {
    match provider {
        MINIMAX_CODE => Ok(Site {
            account: "https://account.minimax.cn",
        }),
        MINIMAX_CODE_GLOBAL => Ok(Site {
            account: "https://account.minimax.io",
        }),
        _ => Err(format!("unknown MiniMax OAuth provider {provider:?}").into()),
    }
}

fn expired_in_seconds(expired_in: u64) -> Option<u64> {
    if expired_in < 1_000_000_000_000 {
        return (expired_in > 0).then_some(expired_in);
    }
    let remaining_ms = expired_in.checked_sub(now_ms())?;
    (remaining_ms > 0).then(|| remaining_ms.div_ceil(1_000))
}

fn oauth_error(status: StatusCode, body: &Value) -> String {
    let code = text(body, "error")
        .or_else(|| text(body, "status"))
        .unwrap_or("oauth_request_failed");
    format!("MiniMax OAuth {code} (HTTP {status})")
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value
        .get(key)?
        .as_str()
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn nonempty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}
