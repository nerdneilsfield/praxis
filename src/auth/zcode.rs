use super::{Credentials, Result, StoredCredential};
use reqwest::{Client, RequestBuilder, StatusCode};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

const ZCODE_BASE_URL: &str = "https://zcode.z.ai/api/v1";
const ZAI_BASE_URL: &str = "https://api.z.ai";
const OAUTH_TIMEOUT_CODE: i64 = 3004;
const PROJECT_TOKEN_TTL: Duration = Duration::from_secs(10 * 60);

struct CachedProjectToken {
    token: String,
    expires_at: Instant,
}

static PROJECT_TOKENS: LazyLock<Mutex<HashMap<(&'static str, String), CachedProjectToken>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

#[derive(Deserialize)]
struct Envelope<T> {
    #[serde(default)]
    code: Value,
    data: Option<T>,
    #[serde(default)]
    success: Option<bool>,
}

#[derive(Deserialize)]
struct InitData {
    flow_id: String,
    authorize_url: String,
    expires_at: u64,
    poll_interval_sec: u64,
    #[serde(default)]
    server_time: Option<u64>,
}

#[derive(Deserialize)]
struct PollData {
    status: String,
    #[serde(default)]
    zai: Option<ProviderToken>,
}

#[derive(Deserialize)]
struct ProviderToken {
    #[serde(alias = "accessToken")]
    access_token: String,
}

#[derive(Deserialize)]
struct BusinessToken {
    #[serde(alias = "accessToken")]
    access_token: String,
}

#[derive(Deserialize)]
struct CustomerInfo {
    #[serde(default)]
    organizations: Vec<Organization>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Organization {
    organization_id: String,
    #[serde(default)]
    organization_name: Option<String>,
    #[serde(default)]
    projects: Vec<Project>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Project {
    project_id: String,
    #[serde(default)]
    project_name: Option<String>,
}

#[derive(Deserialize)]
struct ProjectToken {
    token: String,
    #[serde(default)]
    enabled: bool,
}

pub(super) async fn login(http: &Client, show: &(dyn Fn(&str) + Sync)) -> Result<StoredCredential> {
    let poll_token = format!(
        "{:032x}{:032x}",
        rand::random::<u128>(),
        rand::random::<u128>()
    );
    let init = oauth_init(http, &poll_token).await?;
    show(&format!("Open {}", init.authorize_url));
    let _ = webbrowser::open(&init.authorize_url);
    let oauth_token = oauth_poll(http, &poll_token, init).await?;
    Ok(StoredCredential {
        kind: "oauth".to_owned(),
        access: business_token(http, &oauth_token).await?,
        refresh: String::new(),
        expires: u64::MAX,
        account_id: None,
    })
}

pub(super) async fn credentials(
    http: &Client,
    current: &StoredCredential,
    force_refresh: bool,
) -> Result<Credentials> {
    let key = (ZAI_BASE_URL, current.access.clone());
    if let Ok(mut cache) = PROJECT_TOKENS.lock() {
        if force_refresh {
            cache.remove(&key);
        } else if let Some(entry) = cache.get(&key)
            && entry.expires_at > Instant::now()
        {
            return Ok(Credentials {
                access_token: entry.token.clone(),
                account_id: None,
            });
        }
    }
    tracing::debug!(
        provider = "zcode",
        force_refresh,
        "refreshing zcode project token"
    );
    let token = project_token(http, &current.access)
        .await
        .inspect_err(|error| {
            let err_str = error.to_string();
            tracing::warn!(
                provider = "zcode",
                error = %crate::logging::redact_secrets(&err_str),
                "zcode project token exchange failed"
            );
        })?;
    if let Ok(mut cache) = PROJECT_TOKENS.lock() {
        let now = Instant::now();
        cache.retain(|_, entry| entry.expires_at > now);
        cache.insert(
            key,
            CachedProjectToken {
                token: token.clone(),
                expires_at: now + PROJECT_TOKEN_TTL,
            },
        );
    }
    tracing::info!(
        provider = "zcode",
        ttl_secs = PROJECT_TOKEN_TTL.as_secs(),
        "refreshed zcode project token"
    );
    Ok(Credentials {
        access_token: token,
        account_id: None,
    })
}

async fn oauth_init(client: &Client, poll_token: &str) -> Result<InitData> {
    let request = client
        .post(format!("{ZCODE_BASE_URL}/oauth/cli/init"))
        .bearer_auth(poll_token)
        .json(&serde_json::json!({"provider": "zai"}));
    decode_envelope(
        send_json(request, "Z.AI login init").await?,
        "Z.AI login init",
    )
}

async fn oauth_poll(client: &Client, poll_token: &str, init: InitData) -> Result<String> {
    let lifetime = init
        .expires_at
        .saturating_sub(init.server_time.unwrap_or_else(|| super::now_ms() / 1000));
    let deadline = Instant::now() + Duration::from_secs(lifetime);
    let interval = Duration::from_secs(init.poll_interval_sec.max(1));
    let flow_id = url::form_urlencoded::byte_serialize(init.flow_id.as_bytes()).collect::<String>();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        tokio::time::sleep(interval.min(remaining)).await;
        if Instant::now() >= deadline {
            return Err("Z.AI login expired; start again".into());
        }
        let request = client
            .get(format!("{ZCODE_BASE_URL}/oauth/cli/poll/{flow_id}"))
            .bearer_auth(poll_token);
        let (status, value) = send_json(request, "Z.AI login poll").await?;
        if value
            .get("code")
            .and_then(business_code_value)
            .is_some_and(|code| code == OAUTH_TIMEOUT_CODE)
        {
            return Err("Z.AI login expired; start again".into());
        }
        let poll: PollData = decode_envelope((status, value), "Z.AI login poll")?;
        match poll.status.as_str() {
            "pending" => {}
            "ready" => {
                let access_token = poll
                    .zai
                    .ok_or("Z.AI login response has no access token")?
                    .access_token
                    .trim()
                    .to_owned();
                if access_token.is_empty() {
                    return Err("Z.AI login response has no access token".into());
                }
                return Ok(access_token);
            }
            "failed" => return Err("Z.AI login was not authorized; start again".into()),
            _ => return Err("Z.AI login response has an invalid status".into()),
        }
    }
}

async fn business_token(client: &Client, access_token: &str) -> Result<String> {
    let request = client
        .post(format!("{ZAI_BASE_URL}/api/auth/z/login"))
        .json(&serde_json::json!({"token": access_token}));
    let login: BusinessToken = decode_envelope(
        send_json(request, "Z.AI account exchange").await?,
        "Z.AI account exchange",
    )?;
    let token = login.access_token.trim().to_owned();
    if token.is_empty() {
        return Err("Z.AI account exchange returned no business token".into());
    }
    Ok(token)
}

async fn project_token(client: &Client, business_token: &str) -> Result<String> {
    let request = client
        .get(format!("{ZAI_BASE_URL}/api/biz/customer/getCustomerInfo"))
        .header(reqwest::header::AUTHORIZATION, business_token);
    let customer: CustomerInfo = decode_envelope(
        send_json(request, "Z.AI customer lookup").await?,
        "Z.AI customer lookup",
    )?;
    let (organization, project) = default_project(&customer)?;
    let organization_id = &organization.organization_id;
    let project_id = &project.project_id;

    let list_url = format!(
        "{ZAI_BASE_URL}/api/biz/v1/organization/{}/projects/{}/api_keys",
        url::form_urlencoded::byte_serialize(organization_id.as_bytes()).collect::<String>(),
        url::form_urlencoded::byte_serialize(project_id.as_bytes()).collect::<String>()
    );
    let request = client
        .get(&list_url)
        .bearer_auth(business_token)
        .header(reqwest::header::CONTENT_TYPE, "application/json");
    let keys: Vec<Value> = decode_envelope(
        send_json(request, "Z.AI API key lookup").await?,
        "Z.AI API key lookup",
    )?;
    let api_key_id = match keys
        .into_iter()
        .find(|key| key["name"].as_str() == Some("zcode-api-key"))
    {
        Some(key) => key["apiKey"]
            .as_str()
            .filter(|id| !id.trim().is_empty())
            .ok_or("Z.AI zcode-api-key has no API key ID")?
            .to_owned(),
        None => {
            let request = client
                .post(&list_url)
                .bearer_auth(business_token)
                .json(&serde_json::json!({"name": "zcode-api-key", "usageScene": 1}));
            let key: Value = decode_envelope(
                send_json(request, "Z.AI API key creation").await?,
                "Z.AI API key creation",
            )?;
            key["apiKey"]
                .as_str()
                .filter(|id| !id.trim().is_empty())
                .ok_or("Z.AI API key creation returned no API key ID")?
                .to_owned()
        }
    };
    let url = format!(
        "{list_url}/{}/access_tokens",
        url::form_urlencoded::byte_serialize(api_key_id.as_bytes()).collect::<String>()
    );
    let request = client
        .post(url)
        .bearer_auth(business_token)
        .json(&serde_json::json!({
            "clientType": "zcode",
            "clientVersion": env!("CARGO_PKG_VERSION"),
        }));
    let token: ProjectToken = decode_envelope(
        send_json(request, "Z.AI project token request").await?,
        "Z.AI project token request",
    )?;
    if !token.enabled {
        return Err("Z.AI project token is disabled".into());
    }
    let token = token.token.trim().to_owned();
    if token.is_empty() {
        return Err("Z.AI project token response has no token".into());
    }
    Ok(token)
}

fn default_project(customer: &CustomerInfo) -> Result<(&Organization, &Project)> {
    let organization = customer
        .organizations
        .iter()
        .find(|organization| {
            organization
                .organization_name
                .as_deref()
                .is_some_and(|name| name.contains("默认机构"))
        })
        .or_else(|| customer.organizations.first())
        .ok_or("Z.AI account has no organization")?;
    let project = organization
        .projects
        .iter()
        .find(|project| {
            project
                .project_name
                .as_deref()
                .is_some_and(|name| name.contains("默认项目"))
        })
        .or_else(|| organization.projects.first())
        .ok_or("Z.AI account has no project")?;
    Ok((organization, project))
}

async fn send_json(request: RequestBuilder, label: &str) -> Result<(StatusCode, Value)> {
    let response = request.send().await.map_err(|error| {
        let msg = format!("{label} request failed: {error}");
        tracing::warn!(
            provider = "zcode",
            step = label,
            error = %crate::logging::redact_secrets(&msg),
            "zcode token exchange step failed"
        );
        msg
    })?;
    let status = response.status();
    let value = response.json().await.map_err(|error| {
        let msg = format!("{label} returned invalid JSON: {error}");
        tracing::warn!(
            provider = "zcode",
            step = label,
            status = %status,
            error = %crate::logging::redact_secrets(&msg),
            "zcode token exchange step failed"
        );
        msg
    })?;
    Ok((status, value))
}

fn decode_envelope<T: DeserializeOwned>(
    (status, value): (StatusCode, Value),
    label: &str,
) -> Result<T> {
    let envelope: Envelope<T> = serde_json::from_value(value).map_err(|_| {
        let msg = format!("{label} returned invalid JSON");
        tracing::warn!(provider = "zcode", step = label, status = %status, error = %msg, "zcode token exchange step failed");
        msg
    })?;
    if !status.is_success() || envelope.success == Some(false) || !success_code(&envelope.code) {
        let code = business_code_value(&envelope.code)
            .map(|code| format!(", code {code}"))
            .unwrap_or_default();
        let msg = format!("{label} failed (HTTP {status}{code})");
        tracing::warn!(provider = "zcode", step = label, status = %status, error = %msg, "zcode token exchange step failed");
        return Err(msg.into());
    }
    envelope.data.ok_or_else(|| {
        let msg = format!("{label} returned no data");
        tracing::warn!(provider = "zcode", step = label, status = %status, error = %msg, "zcode token exchange step failed");
        msg.into()
    })
}

fn success_code(code: &Value) -> bool {
    match code {
        Value::Null => true,
        Value::Number(code) => matches!(code.as_i64(), Some(0 | 200)),
        Value::String(code) => matches!(code.as_str(), "0" | "200"),
        _ => false,
    }
}

fn business_code_value(value: &Value) -> Option<i64> {
    match value {
        Value::Number(code) => code.as_i64(),
        Value::String(code) => code.parse().ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn envelope<T: DeserializeOwned>(status: u16, value: Value) -> Result<T> {
        decode_envelope((StatusCode::from_u16(status).unwrap(), value), "test")
    }

    #[test]
    fn envelope_accepts_success_codes_and_reports_failures_without_the_body() {
        let ok: BusinessToken =
            envelope(200, json!({"code": "200", "data": {"accessToken": "t"}})).unwrap();
        assert_eq!(ok.access_token, "t");
        let ok: BusinessToken = envelope(200, json!({"data": {"access_token": "t"}})).unwrap();
        assert_eq!(ok.access_token, "t");
        let error = envelope::<BusinessToken>(
            200,
            json!({"code": 1001, "data": {"accessToken": "SECRET"}}),
        )
        .err()
        .unwrap()
        .to_string();
        assert!(
            error.contains("code 1001") && !error.contains("SECRET"),
            "{error}"
        );
        assert!(envelope::<BusinessToken>(500, json!({"data": {"accessToken": "t"}})).is_err());
        assert!(
            envelope::<BusinessToken>(200, json!({"success": false, "data": {"accessToken": "t"}}))
                .is_err()
        );
        assert!(envelope::<BusinessToken>(200, json!({"code": 0})).is_err());
    }

    #[test]
    fn default_project_prefers_the_default_names_then_the_first_entry() {
        let customer: CustomerInfo = serde_json::from_value(json!({"organizations": [
            {"organizationId": "o1", "projects": [{"projectId": "p1"}]},
            {"organizationId": "o2", "organizationName": "默认机构", "projects": [
                {"projectId": "p2"}, {"projectId": "p3", "projectName": "默认项目"}]}
        ]}))
        .unwrap();
        let (organization, project) = default_project(&customer).unwrap();
        assert_eq!(
            (
                organization.organization_id.as_str(),
                project.project_id.as_str()
            ),
            ("o2", "p3")
        );
        let customer: CustomerInfo = serde_json::from_value(json!({"organizations": [
            {"organizationId": "o1", "projects": [{"projectId": "p1"}, {"projectId": "p2"}]}
        ]}))
        .unwrap();
        assert_eq!(default_project(&customer).unwrap().1.project_id, "p1");
        let empty: CustomerInfo =
            serde_json::from_value(json!({"organizations": [{"organizationId": "o1"}]})).unwrap();
        assert!(default_project(&empty).is_err());
    }
}
