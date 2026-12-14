use super::{Credentials, Result, StoredCredential};
use reqwest::{Client, RequestBuilder, StatusCode};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const ZCODE_BASE_URL: &str = "https://zcode.z.ai/api/v1";
const ZAI_BASE_URL: &str = "https://api.z.ai";
const OAUTH_TIMEOUT_CODE: i64 = 3004;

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
    #[serde(default, rename = "zai")]
    zai: Option<ProviderToken>,
}

#[derive(Deserialize)]
struct ProviderToken {
    #[serde(alias = "accessToken")]
    access_token: String,
}

#[derive(Deserialize)]
struct BusinessLogin {
    #[serde(default)]
    code: Value,
    #[serde(default)]
    data: Option<BusinessToken>,
    #[serde(default)]
    success: Option<bool>,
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
struct Organization {
    #[serde(alias = "organizationId")]
    organization_id: String,
    #[serde(default, alias = "organizationName")]
    organization_name: Option<String>,
    #[serde(default)]
    projects: Vec<Project>,
}

#[derive(Clone, Deserialize)]
struct Project {
    #[serde(alias = "projectId")]
    project_id: String,
    #[serde(default, alias = "projectName")]
    project_name: Option<String>,
}

#[derive(Clone)]
struct Location {
    organization_id: String,
    project_id: String,
    api_key_id: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ProjectToken {
    String(String),
    Object {
        #[serde(alias = "accessToken", alias = "access_token")]
        token: String,
        #[serde(default)]
        enabled: Option<bool>,
    },
}

pub(super) async fn login(http: &Client) -> Result<StoredCredential> {
    let poll_token = format!(
        "{:032x}{:032x}",
        rand::random::<u128>(),
        rand::random::<u128>()
    );
    let init = oauth_init(http, &poll_token).await?;
    println!("Open {}", init.authorize_url);
    let _ = open_browser(&init.authorize_url);
    let oauth = oauth_poll(http, &poll_token, init).await?;
    Ok(StoredCredential {
        kind: "oauth".to_owned(),
        access: business_token(http, &oauth.access_token).await?,
        refresh: String::new(),
        expires: u64::MAX,
        account_id: None,
    })
}

pub(super) async fn credentials(http: &Client, current: &StoredCredential) -> Result<Credentials> {
    let location = discover_location(http, &current.access).await?;
    let access_token = issue_project_token(http, &current.access, &location).await?;
    Ok(Credentials {
        access_token,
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

async fn oauth_poll(client: &Client, poll_token: &str, init: InitData) -> Result<ReadyOAuth> {
    let lifetime = init
        .expires_at
        .saturating_sub(init.server_time.unwrap_or_else(unix_seconds));
    let deadline = Instant::now() + Duration::from_secs(lifetime);
    let interval = Duration::from_secs(init.poll_interval_sec.max(1));
    loop {
        if Instant::now() >= deadline {
            return Err("Z.AI login expired; start again".into());
        }
        tokio::time::sleep(interval.min(deadline.saturating_duration_since(Instant::now()))).await;
        let flow_id =
            url::form_urlencoded::byte_serialize(init.flow_id.as_bytes()).collect::<String>();
        let request = client
            .get(format!("{ZCODE_BASE_URL}/oauth/cli/poll/{flow_id}"))
            .bearer_auth(poll_token);
        let (status, value) = send_json(request, "Z.AI login poll").await?;
        if !status.is_success() && business_code(&value) == Some(OAUTH_TIMEOUT_CODE) {
            return Err("Z.AI login expired; start again".into());
        }
        let poll: PollData = decode_envelope((status, value), "Z.AI login poll")?;
        match poll.status.as_str() {
            "pending" => {}
            "ready" => {
                let access_token = poll
                    .zai
                    .ok_or("Z.AI login response has no access token")?
                    .access_token;
                return Ok(ReadyOAuth { access_token });
            }
            "failed" => return Err("Z.AI login was not authorized; start again".into()),
            _ => return Err("Z.AI login response has an invalid status".into()),
        }
    }
}

struct ReadyOAuth {
    access_token: String,
}

async fn business_token(client: &Client, access_token: &str) -> Result<String> {
    let request = client
        .post(format!("{ZAI_BASE_URL}/api/auth/z/login"))
        .json(&serde_json::json!({"token": access_token}));
    let value = decode_business_login(send_json(request, "Z.AI account exchange").await?)?;
    Ok(value)
}

fn decode_business_login((status, value): (StatusCode, Value)) -> Result<String> {
    let login: BusinessLogin =
        serde_json::from_value(value).map_err(|_| "Z.AI account exchange returned invalid JSON")?;
    if !status.is_success() || login.success == Some(false) || !success_code(&login.code) {
        return Err(format!("Z.AI account exchange failed ({status})").into());
    }
    login
        .data
        .map(|data| data.access_token.trim().to_owned())
        .filter(|token| !token.is_empty())
        .ok_or_else(|| "Z.AI account exchange returned no business token".into())
}

async fn discover_location(client: &Client, business_token: &str) -> Result<Location> {
    let request = client
        .get(format!("{ZAI_BASE_URL}/api/biz/customer/getCustomerInfo"))
        .header(reqwest::header::AUTHORIZATION, business_token);
    let customer: CustomerInfo = decode_envelope(
        send_json(request, "Z.AI customer lookup").await?,
        "Z.AI customer lookup",
    )?;
    let (organization, project) = default_project(customer)?;
    let organization_id = organization.organization_id;
    let project_id = project.project_id;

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
    Ok(Location {
        organization_id,
        project_id,
        api_key_id,
    })
}

fn default_project(customer: CustomerInfo) -> Result<(Organization, Project)> {
    let organization_index = customer
        .organizations
        .iter()
        .position(|organization| {
            organization
                .organization_name
                .as_deref()
                .is_some_and(|name| name.contains("默认机构"))
        })
        .unwrap_or(0);
    let organization = customer
        .organizations
        .into_iter()
        .nth(organization_index)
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
        .cloned()
        .ok_or("Z.AI account has no project")?;
    Ok((organization, project))
}

async fn issue_project_token(
    client: &Client,
    business_token: &str,
    location: &Location,
) -> Result<String> {
    let url = format!(
        "{ZAI_BASE_URL}/api/biz/v1/organization/{}/projects/{}/api_keys/{}/access_tokens",
        url::form_urlencoded::byte_serialize(location.organization_id.as_bytes())
            .collect::<String>(),
        url::form_urlencoded::byte_serialize(location.project_id.as_bytes()).collect::<String>(),
        url::form_urlencoded::byte_serialize(location.api_key_id.as_bytes()).collect::<String>()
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
    match token {
        ProjectToken::String(token) if !token.trim().is_empty() => Ok(token),
        ProjectToken::Object {
            enabled: Some(false),
            ..
        } => Err("Z.AI project token is disabled".into()),
        ProjectToken::Object { token, .. } if !token.trim().is_empty() => Ok(token),
        _ => Err("Z.AI project token response has no token".into()),
    }
}

async fn send_json(request: RequestBuilder, label: &str) -> Result<(StatusCode, Value)> {
    let response = request
        .send()
        .await
        .map_err(|error| format!("{label} request failed: {error}"))?;
    let status = response.status();
    let value = response
        .json()
        .await
        .map_err(|error| format!("{label} returned invalid JSON: {error}"))?;
    Ok((status, value))
}

fn decode_envelope<T: DeserializeOwned>(
    (status, value): (StatusCode, Value),
    label: &str,
) -> Result<T> {
    let envelope: Envelope<T> =
        serde_json::from_value(value).map_err(|_| format!("{label} returned invalid JSON"))?;
    if !status.is_success() || envelope.success == Some(false) || !success_code(&envelope.code) {
        let code = business_code_value(&envelope.code)
            .map(|code| format!(", code {code}"))
            .unwrap_or_default();
        return Err(format!("{label} failed (HTTP {status}{code})").into());
    }
    envelope
        .data
        .ok_or_else(|| format!("{label} returned no data").into())
}

fn success_code(code: &Value) -> bool {
    match code {
        Value::Null => true,
        Value::Number(code) => matches!(code.as_i64(), Some(0 | 200)),
        Value::String(code) => matches!(code.as_str(), "0" | "200"),
        _ => false,
    }
}

fn business_code(value: &Value) -> Option<i64> {
    value.get("code").and_then(business_code_value)
}

fn business_code_value(value: &Value) -> Option<i64> {
    match value {
        Value::Number(code) => code.as_i64(),
        Value::String(code) => code.parse().ok(),
        _ => None,
    }
}

fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn open_browser(url: &str) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        Command::new("open").arg(url).spawn().map(|_| ())
    }
    #[cfg(target_os = "linux")]
    {
        Command::new("xdg-open").arg(url).spawn().map(|_| ())
    }
    #[cfg(target_os = "windows")]
    {
        Command::new("cmd")
            .args(["/c", "start", "", url])
            .spawn()
            .map(|_| ())
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = url;
        Ok(())
    }
}
