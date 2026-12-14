use crate::Result;
use jsonwebtoken::dangerous::insecure_decode_claims;
use motosan_ai_oauth::{OAuthConfig, Token};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use tempfile::NamedTempFile;

const PROVIDER_ID: &str = "openai-codex";
const REFRESH_MARGIN_MS: u64 = 5 * 60 * 1000;
const EXTRA_AUTH_PARAMS: &[(&str, &str)] = &[
    ("id_token_add_organizations", "true"),
    ("codex_cli_simplified_flow", "true"),
    ("originator", "praxis"),
];

/// The single ChatGPT credential returned to the model runtime.
pub struct Credentials {
    pub access_token: String,
    pub account_id: String,
}

#[derive(Debug, PartialEq)]
pub enum Status {
    LoggedOut,
    LoggedIn { account_id: String },
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct StoredCredential {
    #[serde(rename = "type")]
    kind: String,
    access: String,
    refresh: String,
    expires: u64,
    account_id: String,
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

    /// Loads the ChatGPT credential, refreshing it when less than five minutes remain.
    pub async fn credentials(&self) -> Result<Credentials> {
        let current = self.read()?.ok_or("not logged in; run `praxis login`")?;
        let current = if current.expires <= now_ms() + REFRESH_MARGIN_MS {
            let token = motosan_ai_oauth::refresh(&oauth_config(), &current.refresh).await?;
            let refreshed = stored_credential(token)?;
            self.write(&refreshed)?;
            refreshed
        } else {
            current
        };
        Ok(Credentials {
            access_token: current.access,
            account_id: current.account_id,
        })
    }

    pub async fn login(&self, provider: &str) -> Result<String> {
        if provider != PROVIDER_ID {
            return Err(format!("unknown login provider {provider:?}").into());
        }
        let credential = stored_credential(motosan_ai_oauth::login(&oauth_config()).await?)?;
        let report = format!(
            "Logged in to OpenAI Codex (ChatGPT account {})",
            credential.account_id
        );
        self.write(&credential)?;
        Ok(report)
    }

    pub fn logout(&self) -> Result<()> {
        let mut data = self.read_map()?;
        if data.remove(PROVIDER_ID).is_none() {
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

    pub fn status(&self) -> Result<Status> {
        Ok(match self.read()? {
            Some(credential) => Status::LoggedIn {
                account_id: credential.account_id,
            },
            None => Status::LoggedOut,
        })
    }

    pub fn status_report(&self) -> Result<String> {
        Ok(match self.status()? {
            Status::LoggedOut => "OpenAI Codex: logged out".into(),
            Status::LoggedIn { account_id } => {
                format!("OpenAI Codex: logged in (ChatGPT account {account_id})")
            }
        })
    }

    fn read(&self) -> Result<Option<StoredCredential>> {
        let Some(value) = self.read_map()?.remove(PROVIDER_ID) else {
            return Ok(None);
        };
        let credential: StoredCredential =
            serde_json::from_value(value).map_err(|error| format!("invalid auth.json: {error}"))?;
        if credential.kind != "oauth"
            || credential.access.is_empty()
            || credential.refresh.is_empty()
            || credential.account_id.is_empty()
        {
            return Err("invalid openai-codex credential in auth.json".into());
        }
        Ok(Some(credential))
    }

    fn read_map(&self) -> Result<Map<String, Value>> {
        let text = match fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Map::new()),
            Err(error) => return Err(error.into()),
        };
        serde_json::from_str(&text).map_err(|error| format!("invalid auth.json: {error}").into())
    }

    fn write(&self, credential: &StoredCredential) -> Result<()> {
        let mut data = self.read_map()?;
        data.insert(PROVIDER_ID.to_owned(), serde_json::to_value(credential)?);
        write_private_json(&self.path, &data)
    }
}

fn oauth_config() -> OAuthConfig {
    let mut config = motosan_ai_oauth::providers::codex::codex();
    config.redirect_uri_host = "localhost";
    config.extra_auth_params = EXTRA_AUTH_PARAMS;
    config
}

fn stored_credential(token: Token) -> Result<StoredCredential> {
    let account_id = account_id(&token.access_token)?;
    let expires = (token.issued_at + token.expires_in) * 1000;
    Ok(StoredCredential {
        kind: "oauth".to_owned(),
        access: token.access_token,
        refresh: token.refresh_token,
        expires,
        account_id,
    })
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
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};

    #[test]
    fn stores_private_pi_credential() {
        let payload = URL_SAFE_NO_PAD
            .encode(r#"{"https://api.openai.com/auth":{"chatgpt_account_id":"acct-test"}}"#);
        let token = Token {
            access_token: format!("e30.{payload}.test"),
            refresh_token: "refresh-test".to_owned(),
            id_token: None,
            expires_in: 3600,
            issued_at: now_ms() / 1000,
        };
        let credential = stored_credential(token).unwrap();
        let root = tempfile::tempdir().unwrap();
        let store = AuthStore::new(root.path().join("config.toml"));
        store.write(&credential).unwrap();
        assert_eq!(
            store.status().unwrap(),
            Status::LoggedIn {
                account_id: "acct-test".to_owned()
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
}
