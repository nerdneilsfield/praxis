//! Authentication, port-scoped HMAC cookies, one-time pairing codes, download tokens,
//! and strict Origin checks (CSWSH / CSRF defense) for `praxis web`.

use super::AppState;
use axum::{
    Json,
    extract::{ConnectInfo, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use url::Url;

const SESSION_TTL_SECS: u64 = 30 * 24 * 60 * 60;
const PAIRING_TTL: Duration = Duration::from_secs(5 * 60);
const DOWNLOAD_TOKEN_TTL: Duration = Duration::from_secs(60);
const RATE_LIMIT_WINDOW: Duration = Duration::from_secs(60);
const RATE_LIMIT_MAX_FAILURES: u32 = 20;

pub struct AuthConfig {
    pub port: u16,
    pub token: Option<String>,
    pub no_auth: bool,
    pub trust_proxy: bool,
    pub allowed_origins: Vec<String>,
}

#[derive(Clone)]
pub struct DownloadEntry {
    pub reference: String,
    pub session_id: Option<String>,
    pub expires_at: Instant,
}

pub struct AuthManager {
    no_auth: bool,
    trust_proxy: bool,
    cookie_name: String,
    token_hash: Option<[u8; 32]>,
    signing_key: [u8; 32],
    allowed_origins: Vec<String>,
    pairing_codes: Mutex<HashMap<String, Instant>>,
    download_tokens: Mutex<HashMap<String, DownloadEntry>>,
    failures: Mutex<HashMap<IpAddr, (u32, Instant)>>,
}

impl AuthManager {
    pub fn new(cfg: AuthConfig) -> (Self, Option<String>, Option<String>) {
        let mut generated_token = None;
        let effective_token = if cfg.no_auth {
            None
        } else {
            match cfg.token.filter(|t| !t.trim().is_empty()) {
                Some(tok) => Some(tok),
                None => {
                    let tok = random_b64(24);
                    generated_token = Some(tok.clone());
                    Some(tok)
                }
            }
        };

        let token_hash = effective_token.as_deref().map(sha256_bytes);
        let signing_key = match effective_token.as_deref() {
            Some(tok) => {
                let mut h = Sha256::new();
                h.update(b"praxis-web-session-key-v1:");
                h.update(tok.as_bytes());
                h.finalize().into()
            }
            None => random_bytes_32(),
        };

        let mut pairing_codes = HashMap::new();
        let pair_code = if cfg.no_auth {
            None
        } else {
            let code = random_b64(18);
            pairing_codes.insert(code.clone(), Instant::now() + PAIRING_TTL);
            Some(code)
        };

        let allowed_origins = cfg
            .allowed_origins
            .into_iter()
            .map(|o| o.trim().trim_end_matches('/').to_owned())
            .filter(|o| !o.is_empty())
            .collect();

        let manager = Self {
            no_auth: cfg.no_auth,
            trust_proxy: cfg.trust_proxy,
            cookie_name: format!("praxis_web_{}", cfg.port),
            token_hash,
            signing_key,
            allowed_origins,
            pairing_codes: Mutex::new(pairing_codes),
            download_tokens: Mutex::new(HashMap::new()),
            failures: Mutex::new(HashMap::new()),
        };

        (manager, generated_token, pair_code)
    }

    pub fn is_no_auth(&self) -> bool {
        self.no_auth
    }

    pub fn cookie_name(&self) -> &str {
        &self.cookie_name
    }

    /// Verify browser `Origin` header against the request `Host` (or `X-Forwarded-Host`
    /// when `--trust-proxy` is set) and configured allowlist.
    /// Requests without an `Origin` header are allowed (non-browser CLI/test callers),
    /// while any cross-origin browser request is rejected.
    pub fn check_origin(&self, headers: &HeaderMap) -> bool {
        let Some(origin_raw) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else {
            return true;
        };
        let normalized = origin_raw.trim().trim_end_matches('/');
        if self
            .allowed_origins
            .iter()
            .any(|allowed| allowed.eq_ignore_ascii_case(normalized))
        {
            return true;
        }

        let Some(request_host) = self.request_host(headers) else {
            return false;
        };
        let Ok(origin_url) = Url::parse(normalized) else {
            return false;
        };
        let expected_scheme = if self.is_https(headers) {
            "https"
        } else {
            "http"
        };
        if !origin_url.scheme().eq_ignore_ascii_case(expected_scheme) {
            if origin_url.scheme().eq_ignore_ascii_case("https")
                && expected_scheme == "http"
                && !self.trust_proxy
            {
                tracing::warn!(
                    origin = %normalized,
                    host = %request_host,
                    "rejected HTTPS Origin on HTTP listener; if accessing via Tailscale Serve or an HTTPS reverse proxy, restart with `--trust-proxy`"
                );
            }
            return false;
        }
        let Some(origin_host) = origin_url.host_str() else {
            return false;
        };
        let origin_host_port = match origin_url.port() {
            Some(port) => format_host_port(origin_host, port),
            None => origin_host.to_owned(),
        };

        if origin_host_port.eq_ignore_ascii_case(&request_host) {
            return true;
        }
        // Handle default ports explicitly written on either side (e.g. :443 or :80).
        if let Some(default_port) = origin_url.port_or_known_default() {
            let explicit = format_host_port(origin_host, default_port);
            if explicit.eq_ignore_ascii_case(&request_host) {
                return true;
            }
            if let Some((req_h, req_p)) = split_host_port(&request_host)
                && req_h.eq_ignore_ascii_case(origin_host)
                && req_p == default_port
            {
                return true;
            }
        }
        false
    }

    /// Check whether the request holds a valid session cookie or Bearer token.
    pub fn is_authenticated(&self, headers: &HeaderMap) -> bool {
        if self.no_auth {
            return true;
        }
        if let Some(cookie) = self.extract_session_cookie(headers)
            && self.verify_session_cookie(&cookie)
        {
            return true;
        }
        if let Some(bearer) = extract_bearer(headers)
            && self.verify_token(bearer)
        {
            return true;
        }
        false
    }

    pub fn verify_token(&self, candidate: &str) -> bool {
        let Some(expected) = &self.token_hash else {
            return self.no_auth;
        };
        let actual = sha256_bytes(candidate.trim());
        constant_time_eq(&actual, expected)
    }

    pub fn consume_pair_code(&self, code: &str) -> bool {
        if self.no_auth {
            return true;
        }
        let now = Instant::now();
        let mut codes = self.pairing_codes.lock().unwrap();
        codes.retain(|_, exp| *exp > now);
        let Some(exp) = codes.remove(code.trim()) else {
            return false;
        };
        exp > now
    }

    pub fn issue_session_cookie(&self, headers: &HeaderMap) -> HeaderValue {
        let exp = unix_now_secs() + SESSION_TTL_SECS;
        let nonce = random_b64(12);
        let payload = format!("{exp}.{nonce}");
        let sig = hmac_sha256_b64(&self.signing_key, payload.as_bytes());
        let secure = if self.is_https(headers) {
            "; Secure"
        } else {
            ""
        };
        let cookie = format!(
            "{}={}.{}; HttpOnly; SameSite=Lax; Path=/; Max-Age={}{}",
            self.cookie_name, payload, sig, SESSION_TTL_SECS, secure
        );
        HeaderValue::from_str(&cookie).expect("valid set-cookie header")
    }

    pub fn clear_session_cookie(&self, headers: &HeaderMap) -> HeaderValue {
        let secure = if self.is_https(headers) {
            "; Secure"
        } else {
            ""
        };
        let cookie = format!(
            "{}=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0{}",
            self.cookie_name, secure
        );
        HeaderValue::from_str(&cookie).expect("valid clear-cookie header")
    }

    pub fn issue_download_token(&self, reference: String, session_id: Option<String>) -> String {
        let now = Instant::now();
        let mut tokens = self.download_tokens.lock().unwrap();
        tokens.retain(|_, entry| entry.expires_at > now);
        if tokens.len() >= 256 {
            // Drop oldest entry if saturated.
            if let Some(oldest) = tokens
                .iter()
                .min_by_key(|(_, e)| e.expires_at)
                .map(|(k, _)| k.clone())
            {
                tokens.remove(&oldest);
            }
        }
        let token = random_b64(24);
        tokens.insert(
            token.clone(),
            DownloadEntry {
                reference,
                session_id,
                expires_at: now + DOWNLOAD_TOKEN_TTL,
            },
        );
        token
    }

    pub fn consume_download_token(&self, token: &str) -> Option<DownloadEntry> {
        let now = Instant::now();
        let mut tokens = self.download_tokens.lock().unwrap();
        tokens.retain(|_, entry| entry.expires_at > now);
        tokens.remove(token).filter(|e| e.expires_at > now)
    }

    pub fn check_rate_limit(&self, ip: IpAddr) -> bool {
        let now = Instant::now();
        let mut map = self.failures.lock().unwrap();
        map.retain(|_, (_, start)| now.duration_since(*start) < RATE_LIMIT_WINDOW);
        map.get(&ip)
            .is_none_or(|(count, _)| *count < RATE_LIMIT_MAX_FAILURES)
    }

    pub fn record_failure(&self, ip: IpAddr) {
        let now = Instant::now();
        let mut map = self.failures.lock().unwrap();
        let entry = map.entry(ip).or_insert((0, now));
        if now.duration_since(entry.1) >= RATE_LIMIT_WINDOW {
            *entry = (1, now);
        } else {
            entry.0 = entry.0.saturating_add(1);
        }
    }

    pub fn clear_failures(&self, ip: IpAddr) {
        self.failures.lock().unwrap().remove(&ip);
    }

    fn verify_session_cookie(&self, raw: &str) -> bool {
        let mut parts = raw.split('.');
        let (Some(exp_s), Some(nonce), Some(sig), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return false;
        };
        let Ok(exp) = exp_s.parse::<u64>() else {
            return false;
        };
        if exp <= unix_now_secs() {
            return false;
        }
        let payload = format!("{exp_s}.{nonce}");
        let expected = hmac_sha256_b64(&self.signing_key, payload.as_bytes());
        constant_time_eq(sig.as_bytes(), expected.as_bytes())
    }

    fn extract_session_cookie(&self, headers: &HeaderMap) -> Option<String> {
        for value in headers.get_all(header::COOKIE) {
            let Ok(raw) = value.to_str() else {
                continue;
            };
            for part in raw.split(';') {
                let trimmed = part.trim();
                if let Some((k, v)) = trimmed.split_once('=')
                    && k.trim() == self.cookie_name
                {
                    return Some(v.trim().to_owned());
                }
            }
        }
        None
    }

    fn request_host(&self, headers: &HeaderMap) -> Option<String> {
        if self.trust_proxy
            && let Some(fwd) = headers
                .get("x-forwarded-host")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.split(',').next())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            return Some(fwd.to_owned());
        }
        headers
            .get(header::HOST)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    }

    fn is_https(&self, headers: &HeaderMap) -> bool {
        if !self.trust_proxy {
            return false;
        }
        headers
            .get("x-forwarded-proto")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.split(',').next())
            .is_some_and(|p| p.trim().eq_ignore_ascii_case("https"))
    }
}

#[derive(Serialize)]
pub struct AuthStatusResponse {
    pub authenticated: bool,
    pub no_auth: bool,
    pub version: &'static str,
    pub remote: Option<String>,
    pub default_workspace: Option<String>,
    pub allow_daemon_stop: bool,
}

pub async fn status_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Json<AuthStatusResponse> {
    Json(AuthStatusResponse {
        authenticated: state.auth.is_authenticated(&headers),
        no_auth: state.auth.is_no_auth(),
        version: env!("CARGO_PKG_VERSION"),
        remote: state.remote_host.clone(),
        default_workspace: state.default_workspace.clone(),
        allow_daemon_stop: state.allow_daemon_stop,
    })
}

#[derive(Deserialize)]
pub struct PairRequest {
    pub code: String,
}

pub async fn pair_handler(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<PairRequest>,
) -> Response {
    if !state.auth.check_origin(&headers) {
        return (StatusCode::FORBIDDEN, "cross-origin request rejected").into_response();
    }
    if !state.auth.check_rate_limit(peer.ip()) {
        return (StatusCode::TOO_MANY_REQUESTS, "too many attempts").into_response();
    }
    if !state.auth.consume_pair_code(&body.code) {
        state.auth.record_failure(peer.ip());
        return (StatusCode::UNAUTHORIZED, "invalid or expired pairing code").into_response();
    }
    state.auth.clear_failures(peer.ip());
    let mut resp = Json(serde_json::json!({ "authenticated": true })).into_response();
    resp.headers_mut().insert(
        header::SET_COOKIE,
        state.auth.issue_session_cookie(&headers),
    );
    resp
}

#[derive(Deserialize)]
pub struct LoginRequest {
    pub token: String,
}

pub async fn login_handler(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<LoginRequest>,
) -> Response {
    if !state.auth.check_origin(&headers) {
        return (StatusCode::FORBIDDEN, "cross-origin request rejected").into_response();
    }
    if !state.auth.check_rate_limit(peer.ip()) {
        return (StatusCode::TOO_MANY_REQUESTS, "too many attempts").into_response();
    }
    if !state.auth.verify_token(&body.token) {
        state.auth.record_failure(peer.ip());
        return (StatusCode::UNAUTHORIZED, "invalid token").into_response();
    }
    state.auth.clear_failures(peer.ip());
    let mut resp = Json(serde_json::json!({ "authenticated": true })).into_response();
    resp.headers_mut().insert(
        header::SET_COOKIE,
        state.auth.issue_session_cookie(&headers),
    );
    resp
}

pub async fn logout_handler(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !state.auth.check_origin(&headers) {
        return (StatusCode::FORBIDDEN, "cross-origin request rejected").into_response();
    }
    let mut resp = Json(serde_json::json!({ "authenticated": false })).into_response();
    resp.headers_mut().insert(
        header::SET_COOKIE,
        state.auth.clear_session_cookie(&headers),
    );
    resp
}

fn extract_bearer(headers: &HeaderMap) -> Option<&str> {
    let raw = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, tok) = raw.trim().split_once(char::is_whitespace)?;
    if scheme.eq_ignore_ascii_case("bearer") {
        let tok = tok.trim();
        (!tok.is_empty()).then_some(tok)
    } else {
        None
    }
}

fn format_host_port(host: &str, port: u16) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

fn split_host_port(host_port: &str) -> Option<(&str, u16)> {
    if let Some(rest) = host_port.strip_prefix('[') {
        let (h, tail) = rest.split_once("]:")?;
        return Some((h, tail.parse().ok()?));
    }
    let (h, p) = host_port.rsplit_once(':')?;
    if h.contains(':') {
        return None;
    }
    Some((h, p.parse().ok()?))
}

fn sha256_bytes(input: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    hasher.finalize().into()
}

/// Standard RFC 2104 HMAC-SHA256 encoded as URL-safe base64 without padding.
fn hmac_sha256_b64(key: &[u8; 32], message: &[u8]) -> String {
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..32 {
        ipad[i] ^= key[i];
        opad[i] ^= key[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(message);
    let inner_digest = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_digest);
    URL_SAFE_NO_PAD.encode(outer.finalize())
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn random_b64(len: usize) -> String {
    let mut buf = vec![0u8; len];
    fill_random(&mut buf);
    URL_SAFE_NO_PAD.encode(&buf)
}

fn random_bytes_32() -> [u8; 32] {
    let mut buf = [0u8; 32];
    fill_random(&mut buf);
    buf
}

fn fill_random(buf: &mut [u8]) {
    use rand::Rng;
    rand::rng().fill_bytes(buf);
}

/// Render a compact UTF-8 half-block QR code suitable for dark and light terminals.
pub fn render_qr_terminal(content: &str) -> Option<String> {
    let code = qrcode::QrCode::new(content.as_bytes()).ok()?;
    let width = code.width();
    let quiet = 2usize;
    let total = width + quiet * 2;
    let is_dark = |x: usize, y: usize| -> bool {
        if x < quiet || y < quiet || x >= width + quiet || y >= width + quiet {
            false
        } else {
            code[(x - quiet, y - quiet)] == qrcode::Color::Dark
        }
    };

    let mut out = String::new();
    let mut y = 0;
    while y < total {
        out.push_str("  ");
        for x in 0..total {
            let top = is_dark(x, y);
            let bottom = if y + 1 < total {
                is_dark(x, y + 1)
            } else {
                false
            };
            // Light background cells use solid block so QR scans reliably on dark terminals.
            let ch = match (top, bottom) {
                (false, false) => '█',
                (false, true) => '▀',
                (true, false) => '▄',
                (true, true) => ' ',
            };
            out.push(ch);
        }
        out.push('\n');
        y += 2;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_origin_rejects_https_on_http_without_trust_proxy() {
        let (auth, _, _) = AuthManager::new(AuthConfig {
            port: 3847,
            token: Some("tok".to_owned()),
            no_auth: false,
            trust_proxy: false,
            allowed_origins: Vec::new(),
        });
        let mut headers = HeaderMap::new();
        headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://praxis.tailnet.ts.net"),
        );
        headers.insert(
            header::HOST,
            HeaderValue::from_static("praxis.tailnet.ts.net"),
        );
        headers.insert(
            "x-forwarded-proto",
            HeaderValue::from_static("https"),
        );
        assert!(!auth.check_origin(&headers));

        let (trusted_auth, _, _) = AuthManager::new(AuthConfig {
            port: 3847,
            token: Some("tok".to_owned()),
            no_auth: false,
            trust_proxy: true,
            allowed_origins: Vec::new(),
        });
        assert!(trusted_auth.check_origin(&headers));
    }
}
