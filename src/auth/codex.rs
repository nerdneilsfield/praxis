use super::{OAuthHttpClient, Result, StoredCredential, account_id};
use oauth2::{
    AuthUrl, AuthorizationCode, ClientId, CsrfToken, PkceCodeChallenge, PkceCodeVerifier,
    RedirectUrl, Scope, TokenResponse, TokenUrl, basic::BasicClient,
};
use std::{
    net::{Ipv4Addr, TcpListener},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use url::form_urlencoded;

const CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
const AUTH_URL: &str = "https://auth.openai.com/oauth/authorize";
const TOKEN_URL: &str = "https://auth.openai.com/oauth/token";
const SCOPES: &[&str] = &["openid", "profile", "email", "offline_access"];
const CALLBACK_PORT: u16 = 1455;
const CALLBACK_PATH: &str = "/auth/callback";
const LOGIN_TIMEOUT: Duration = Duration::from_secs(120);
const EXTRA_AUTH_PARAMS: &[(&str, &str)] = &[
    ("id_token_add_organizations", "true"),
    ("codex_cli_simplified_flow", "true"),
    ("originator", "praxis"),
];

pub(super) async fn login(
    http: &OAuthHttpClient,
    show: &(dyn Fn(&str) + Sync),
    paste_stdin: bool,
) -> Result<StoredCredential> {
    let listener = bind_callback()?;
    let port = listener.local_addr()?.port();
    listener.set_nonblocking(true)?;
    let listener = tokio::net::TcpListener::from_std(listener)?;
    let redirect_uri = format!("http://localhost:{port}{CALLBACK_PATH}");
    let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
    let client = BasicClient::new(ClientId::new(CLIENT_ID.to_owned()))
        .set_auth_uri(AuthUrl::new(AUTH_URL.to_owned())?)
        .set_token_uri(TokenUrl::new(TOKEN_URL.to_owned())?)
        .set_redirect_uri(RedirectUrl::new(redirect_uri.clone())?);
    let mut request = client
        .authorize_url(CsrfToken::new_random)
        .set_pkce_challenge(challenge);
    for scope in SCOPES {
        request = request.add_scope(Scope::new((*scope).to_owned()));
    }
    for (name, value) in EXTRA_AUTH_PARAMS {
        request = request.add_extra_param(*name, *value);
    }
    let (url, csrf) = request.url();
    show(&format!("Open this URL to log in:\n\n  {url}\n"));
    if paste_stdin {
        show(
            "If the browser is on another machine, paste the final URL from its address bar here:",
        );
    }
    let _ = webbrowser::open(url.as_str());

    let (code, state) = tokio::time::timeout(LOGIN_TIMEOUT, async {
        tokio::select! {
            callback = wait_for_callback(listener) => callback,
            pasted = pasted_callback(paste_stdin) => pasted,
        }
    })
    .await
    .map_err(|_| {
        tracing::warn!(provider = "openai-codex", "codex oauth login timed out");
        "Callback error: timed out waiting for browser callback (120s)".to_owned()
    })?
    .inspect_err(|error| {
        tracing::warn!(
            provider = "openai-codex",
            error = %crate::logging::redact_secrets(error),
            "codex oauth callback failed"
        );
    })?;
    if state != csrf.secret().as_str() {
        tracing::warn!(provider = "openai-codex", "codex oauth state mismatch");
        return Err("State mismatch (possible CSRF): received unexpected state value".into());
    }
    let cred = exchange_code(http, TOKEN_URL, &redirect_uri, &code, verifier).await?;
    tracing::info!(
        provider = "openai-codex",
        account_id = ?cred.account_id,
        "codex oauth login succeeded"
    );
    Ok(cred)
}

pub(super) async fn refresh(
    http: &OAuthHttpClient,
    refresh_token: &str,
) -> Result<StoredCredential> {
    refresh_at(http, TOKEN_URL, refresh_token).await
}

async fn exchange_code(
    http: &OAuthHttpClient,
    token_url: &str,
    redirect_uri: &str,
    code: &str,
    verifier: PkceCodeVerifier,
) -> Result<StoredCredential> {
    let client = BasicClient::new(ClientId::new(CLIENT_ID.to_owned()))
        .set_token_uri(TokenUrl::new(token_url.to_owned())?)
        .set_redirect_uri(RedirectUrl::new(redirect_uri.to_owned())?);
    let token = client
        .exchange_code(AuthorizationCode::new(code.to_owned()))
        .set_pkce_verifier(verifier)
        .request_async(http)
        .await
        .inspect_err(|error| {
            let err_str = error.to_string();
            tracing::warn!(
                provider = "openai-codex",
                error = %crate::logging::redact_secrets(&err_str),
                "codex oauth code exchange failed"
            );
        })?;
    credential(&token, None)
}

async fn refresh_at(
    http: &OAuthHttpClient,
    token_url: &str,
    refresh_token: &str,
) -> Result<StoredCredential> {
    tracing::debug!(
        provider = "openai-codex",
        "requesting codex oauth token refresh"
    );
    let client = BasicClient::new(ClientId::new(CLIENT_ID.to_owned()))
        .set_token_uri(TokenUrl::new(token_url.to_owned())?);
    let token = client
        .exchange_refresh_token(&oauth2::RefreshToken::new(refresh_token.to_owned()))
        .request_async(http)
        .await
        .inspect_err(|error| {
            let err_str = error.to_string();
            tracing::warn!(
                provider = "openai-codex",
                error = %crate::logging::redact_secrets(&err_str),
                "codex oauth token refresh request failed"
            );
        })?;
    credential(&token, Some(refresh_token))
}

fn credential(
    token: &impl TokenResponse,
    previous_refresh: Option<&str>,
) -> Result<StoredCredential> {
    let access = token.access_token().secret().clone();
    let refresh = token
        .refresh_token()
        .map(|refresh| refresh.secret().as_str())
        .filter(|refresh| !refresh.is_empty())
        .or(previous_refresh)
        .filter(|refresh| !refresh.is_empty())
        .ok_or("Codex token response has no refresh token")?
        .to_owned();
    let expires_in = token
        .expires_in()
        .ok_or("Codex token response has no expiry")?
        .as_secs();
    let issued_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    Ok(StoredCredential {
        kind: "oauth".to_owned(),
        access: access.clone(),
        refresh,
        expires: issued_at.saturating_add(expires_in).saturating_mul(1000),
        account_id: Some(account_id(&access)?),
    })
}

fn bind_callback() -> Result<TcpListener> {
    TcpListener::bind((Ipv4Addr::LOCALHOST, CALLBACK_PORT)).map_err(|error| {
        if error.kind() == std::io::ErrorKind::AddrInUse {
            format!(
                "Callback error: port {CALLBACK_PORT} is already in use; close other instances and retry"
            )
        } else {
            format!("IO error: {error}")
        }
        .into()
    })
}

async fn wait_for_callback(
    listener: tokio::net::TcpListener,
) -> std::result::Result<(String, String), String> {
    loop {
        let (mut stream, _) = listener
            .accept()
            .await
            .map_err(|error| format!("IO error: {error}"))?;
        let request =
            match tokio::time::timeout(Duration::from_secs(5), read_headers(&mut stream)).await {
                Ok(Ok(request)) => request,
                Ok(Err(error)) => return Err(error.to_string()),
                Err(_) => return Err("Callback error: timed out reading request".into()),
            };
        if !is_callback(&request) {
            let _ = stream
                .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
                .await;
            continue;
        }
        let html = "<html><body>Login successful. You can close this tab.</body></html>";
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
            html.len()
        );
        let _ = stream.write_all(response.as_bytes()).await;
        return parse_callback(&request).map_err(|error| error.to_string());
    }
}

/// Waits for one line on stdin holding the redirect URL copied from another machine's browser.
/// A plain thread keeps a read that never completes from blocking runtime shutdown.
async fn pasted_callback(enabled: bool) -> std::result::Result<(String, String), String> {
    if !enabled {
        return std::future::pending().await;
    }
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let _ = tx.send(std::io::stdin().read_line(&mut line).map(|_| line));
    });
    let line = rx
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| format!("IO error: {error}"))?;
    if line.is_empty() {
        // Closed stdin: only the browser callback can finish the login.
        return std::future::pending().await;
    }
    let url = url::Url::parse(line.trim())
        .map_err(|error| format!("Callback error: invalid URL: {error}"))?;
    parse_query(url.query().unwrap_or("")).map_err(|error| error.to_string())
}

async fn read_headers(stream: &mut tokio::net::TcpStream) -> Result<String> {
    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 512];
    loop {
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            break;
        }
        if buf.len() + read >= 16384 {
            return Err("Callback error: request too large".into());
        }
        buf.extend_from_slice(&chunk[..read]);
        if buf.windows(4).any(|window| window == b"\r\n\r\n") {
            break;
        }
    }
    String::from_utf8(buf).map_err(|_| "Callback error: request is not valid UTF-8".into())
}

fn is_callback(request: &str) -> bool {
    let path = request_target(request);
    path.starts_with(CALLBACK_PATH) && path.contains("code=")
}

fn parse_callback(request: &str) -> Result<(String, String)> {
    let path = request_target(request);
    if path.is_empty() {
        return Err("Callback error: malformed HTTP request".into());
    }
    parse_query(path.split_once('?').map(|(_, query)| query).unwrap_or(""))
}

fn parse_query(query: &str) -> Result<(String, String)> {
    let mut code = None;
    let mut state = None;
    for (key, value) in form_urlencoded::parse(query.as_bytes()) {
        match key.as_ref() {
            "code" => code = Some(value.into_owned()),
            "state" => state = Some(value.into_owned()),
            "error" => return Err(format!("Callback error: {value}").into()),
            _ => {}
        }
    }
    Ok((
        code.ok_or("Callback error: missing code param")?,
        state.ok_or("Callback error: missing state param")?,
    ))
}

fn request_target(request: &str) -> &str {
    request
        .lines()
        .next()
        .unwrap_or("")
        .split_whitespace()
        .nth(1)
        .unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    use httpmock::prelude::*;

    fn access_token() -> String {
        let payload = URL_SAFE_NO_PAD
            .encode(r#"{"https://api.openai.com/auth":{"chatgpt_account_id":"acct-test"}}"#);
        format!("e30.{payload}.test")
    }

    #[test]
    fn token_exchange_and_refresh_use_the_codex_form() {
        let server = MockServer::start();
        let access = access_token();
        let exchange = server.mock(|when, then| {
            when.method(POST)
                .path("/token")
                .header("accept", "application/json")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(concat!(
                    "grant_type=authorization_code",
                    "&code=AUTHCODE",
                    "&code_verifier=VERIFIER",
                    "&client_id=app_EMoamEEZ73f0CkXaXp7hrann",
                    "&redirect_uri=http%3A%2F%2Flocalhost%3A1455%2Fauth%2Fcallback",
                ));
            then.status(200)
                .header("content-type", "application/json")
                .body(format!(
                    r#"{{"access_token":"{access}","refresh_token":"refresh-1","expires_in":3600,"token_type":"Bearer"}}"#
                ));
        });
        let refresh = server.mock(|when, then| {
            when.method(POST)
                .path("/refresh")
                .header("accept", "application/json")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(concat!(
                    "grant_type=refresh_token",
                    "&refresh_token=refresh-1",
                    "&client_id=app_EMoamEEZ73f0CkXaXp7hrann",
                ));
            then.status(200)
                .header("content-type", "application/json")
                .body(format!(
                    r#"{{"access_token":"{access}","expires_in":1800,"token_type":"Bearer"}}"#
                ));
        });

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let http = super::super::oauth_http(super::super::OPENAI_CODEX).unwrap();
            let stored = exchange_code(
                &http,
                &format!("{}/token", server.base_url()),
                "http://localhost:1455/auth/callback",
                "AUTHCODE",
                PkceCodeVerifier::new("VERIFIER".into()),
            )
            .await
            .unwrap();
            assert_eq!(stored.access, access);
            assert_eq!(stored.refresh, "refresh-1");
            assert_eq!(stored.account_id.as_deref(), Some("acct-test"));
            assert_eq!(stored.kind, "oauth");

            let refreshed = refresh_at(
                &http,
                &format!("{}/refresh", server.base_url()),
                "refresh-1",
            )
            .await
            .unwrap();
            assert_eq!(refreshed.access, access);
            assert_eq!(refreshed.refresh, "refresh-1");
            assert!(refreshed.expires < stored.expires);
        });
        exchange.assert();
        refresh.assert();
    }

    #[test]
    fn pasted_query_yields_code_and_state_or_the_provider_error() {
        assert_eq!(
            parse_query("code=C&state=S").unwrap(),
            ("C".to_owned(), "S".to_owned())
        );
        let error = parse_query("error=access_denied&state=S").unwrap_err();
        assert!(error.to_string().contains("access_denied"));
    }

    #[test]
    fn callback_timeout_drops_runtime_without_hanging() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let started = std::time::Instant::now();
        runtime.block_on(async move {
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            let result =
                tokio::time::timeout(Duration::from_millis(50), wait_for_callback(listener)).await;
            assert!(result.is_err());
        });
        drop(runtime);
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}
