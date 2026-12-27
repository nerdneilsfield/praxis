//! Authentication, port-scoped HMAC cookies, reusable pairing codes, download tokens,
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
    fmt,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs},
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use url::Url;

const SESSION_TTL_SECS: u64 = 30 * 24 * 60 * 60;
const PAIRING_TTL: Duration = Duration::from_secs(30 * 60);
const DOWNLOAD_TOKEN_TTL: Duration = Duration::from_secs(60);
const RATE_LIMIT_WINDOW: Duration = Duration::from_secs(60);
const RATE_LIMIT_MAX_FAILURES: u32 = 20;

/// IP address or CIDR rule (`192.168.14.5`, `192.168.14.0/24`, `::1`, `fd00::/8`, or `any`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IpRule {
    Any,
    V4 { network: u32, prefix: u8 },
    V6 { network: u128, prefix: u8 },
}

impl IpRule {
    pub fn parse(raw: &str) -> std::result::Result<Self, String> {
        let s = raw.trim();
        if s.eq_ignore_ascii_case("any") || s == "*" {
            return Ok(Self::Any);
        }
        if let Some((addr_s, prefix_s)) = s.split_once('/') {
            let ip: IpAddr = addr_s
                .trim()
                .parse()
                .map_err(|_| format!("invalid IP/CIDR {raw:?}: bad IP address"))?;
            let prefix: u8 = prefix_s
                .trim()
                .parse()
                .map_err(|_| format!("invalid IP/CIDR {raw:?}: bad prefix length"))?;
            match ip {
                IpAddr::V4(v4) => {
                    if prefix > 32 {
                        return Err(format!("invalid IPv4 CIDR {raw:?}: prefix {prefix} > 32"));
                    }
                    let mask = v4_mask(prefix);
                    Ok(Self::V4 {
                        network: u32::from(v4) & mask,
                        prefix,
                    })
                }
                IpAddr::V6(v6) => {
                    if prefix > 128 {
                        return Err(format!("invalid IPv6 CIDR {raw:?}: prefix {prefix} > 128"));
                    }
                    let mask = v6_mask(prefix);
                    Ok(Self::V6 {
                        network: u128::from(v6) & mask,
                        prefix,
                    })
                }
            }
        } else {
            let ip: IpAddr = s
                .parse()
                .map_err(|_| format!("invalid IP/CIDR {raw:?}: expected IP, CIDR, or 'any'"))?;
            match ip.to_canonical() {
                IpAddr::V4(v4) => Ok(Self::V4 {
                    network: u32::from(v4),
                    prefix: 32,
                }),
                IpAddr::V6(v6) => Ok(Self::V6 {
                    network: u128::from(v6),
                    prefix: 128,
                }),
            }
        }
    }

    pub fn matches(&self, ip: IpAddr) -> bool {
        let canonical = ip.to_canonical();
        match (self, canonical) {
            (Self::Any, _) => true,
            (Self::V4 { network, prefix }, IpAddr::V4(v4)) => {
                (u32::from(v4) & v4_mask(*prefix)) == *network
            }
            (Self::V6 { network, prefix }, IpAddr::V6(v6)) => {
                (u128::from(v6) & v6_mask(*prefix)) == *network
            }
            _ => false,
        }
    }
}

impl fmt::Display for IpRule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Any => f.write_str("any"),
            Self::V4 { network, prefix } => {
                let ip = Ipv4Addr::from(network);
                if prefix == 32 {
                    write!(f, "{ip}")
                } else {
                    write!(f, "{ip}/{prefix}")
                }
            }
            Self::V6 { network, prefix } => {
                let ip = Ipv6Addr::from(network);
                if prefix == 128 {
                    write!(f, "{ip}")
                } else {
                    write!(f, "{ip}/{prefix}")
                }
            }
        }
    }
}

fn v4_mask(prefix: u8) -> u32 {
    if prefix == 0 {
        0
    } else {
        u32::MAX << (32 - prefix)
    }
}

fn v6_mask(prefix: u8) -> u128 {
    if prefix == 0 {
        0
    } else {
        u128::MAX << (128 - prefix)
    }
}

fn looks_like_hostname(s: &str) -> bool {
    !s.is_empty()
        && !s.contains('/')
        && !s.contains(':')
        && !s.starts_with('.')
        && !s.ends_with('.')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
        && s.bytes().any(|b| b.is_ascii_alphabetic())
}

pub fn parse_ip_rules(raws: &[String]) -> std::result::Result<Vec<IpRule>, String> {
    let mut out = Vec::with_capacity(raws.len());
    for raw in raws {
        for part in raw.split(',') {
            let trimmed = part.trim();
            if trimmed.is_empty() {
                continue;
            }
            match IpRule::parse(trimmed) {
                Ok(rule) => {
                    if !out.contains(&rule) {
                        out.push(rule);
                    }
                }
                Err(parse_err) => {
                    if looks_like_hostname(trimmed) {
                        let addrs = (trimmed, 0u16)
                            .to_socket_addrs()
                            .map_err(|err| format!("failed to resolve host {trimmed:?}: {err}"))?;
                        let mut resolved = 0usize;
                        for addr in addrs {
                            let rule = match addr.ip().to_canonical() {
                                IpAddr::V4(v4) => IpRule::V4 {
                                    network: u32::from(v4),
                                    prefix: 32,
                                },
                                IpAddr::V6(v6) => IpRule::V6 {
                                    network: u128::from(v6),
                                    prefix: 128,
                                },
                            };
                            if !out.contains(&rule) {
                                out.push(rule);
                            }
                            resolved += 1;
                        }
                        if resolved == 0 {
                            return Err(format!("host {trimmed:?} resolved to no IP addresses"));
                        }
                    } else {
                        return Err(parse_err);
                    }
                }
            }
        }
    }
    Ok(out)
}

pub struct AuthConfig {
    pub port: u16,
    pub token: Option<String>,
    pub no_auth: bool,
    pub trusted_proxies: Vec<IpRule>,
    pub trusted_clients: Vec<IpRule>,
    pub allowed_origins: Vec<String>,
}

#[derive(Clone)]
pub struct DownloadEntry {
    pub reference: String,
    pub session_id: Option<String>,
    pub expires_at: Instant,
}

pub(super) struct BrowserSession {
    pub device: String,
    expires: u64,
    revoked: tokio::sync::watch::Receiver<bool>,
}

impl BrowserSession {
    pub async fn ended(session: Option<Self>) {
        let Some(mut session) = session else {
            return std::future::pending::<()>().await;
        };
        let ttl = Duration::from_secs(session.expires.saturating_sub(unix_now_secs()));
        tokio::select! {
            _ = session.revoked.wait_for(|v| *v) => {}
            _ = tokio::time::sleep(ttl) => {}
        }
    }
}

type BrowserSessions = HashMap<String, (u64, tokio::sync::watch::Sender<bool>)>;

// One marker per revoked signed payload. Concurrent logouts never overwrite
// another session's revocation, and expiry needs no separate database.
fn load_revocations(dir: &Path) -> std::io::Result<BrowserSessions> {
    let mut sessions = BrowserSessions::new();
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(sessions),
        Err(e) => return Err(e),
    };
    let now = unix_now_secs();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some((expires, nonce)) = name.to_str().and_then(|s| s.split_once('.')) else {
            continue;
        };
        let Ok(expires) = expires.parse::<u64>() else {
            continue;
        };
        if expires <= now {
            let _ = std::fs::remove_file(entry.path());
        } else {
            sessions.insert(
                nonce.to_owned(),
                (expires, tokio::sync::watch::channel(true).0),
            );
        }
    }
    Ok(sessions)
}

pub struct AuthManager {
    revocations: Option<std::path::PathBuf>,
    sessions: Mutex<BrowserSessions>,
    no_auth: bool,
    trusted_proxies: Vec<IpRule>,
    trusted_clients: Vec<IpRule>,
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
        Self::new_with_state_dir(cfg, None)
    }

    pub fn new_with_state_dir(
        cfg: AuthConfig,
        state_dir: Option<&Path>,
    ) -> (Self, Option<String>, Option<String>) {
        let effective_no_auth =
            cfg.no_auth || cfg.trusted_clients.iter().any(|r| matches!(r, IpRule::Any));
        let configured_token = cfg.token.filter(|t| !t.trim().is_empty());
        let mut generated_token = None;
        let effective_token = if effective_no_auth {
            None
        } else {
            match configured_token.as_ref() {
                Some(tok) => Some(tok.clone()),
                None => {
                    let tok = random_b64(24);
                    generated_token = Some(tok.clone());
                    Some(tok)
                }
            }
        };

        let token_hash = effective_token.as_deref().map(sha256_bytes);
        let mut signing_key = if effective_no_auth {
            random_bytes_32()
        } else if let Some(tok) = configured_token.as_deref() {
            let mut h = Sha256::new();
            h.update(b"praxis-web-session-key-v1:");
            h.update(tok.as_bytes());
            h.finalize().into()
        } else {
            state_dir
                .and_then(load_or_create_signing_key)
                .unwrap_or_else(random_bytes_32)
        };

        let revocations = state_dir
            .filter(|_| !effective_no_auth)
            .map(|path| path.join("web-revoked"));
        let sessions = match revocations.as_deref().map(load_revocations).transpose() {
            Ok(sessions) => sessions.unwrap_or_default(),
            Err(error) => {
                tracing::error!(%error, "cannot read revoked sessions, rejecting persisted cookies");
                signing_key = random_bytes_32();
                BrowserSessions::new()
            }
        };
        let mut pairing_codes = HashMap::new();
        let pair_code = if effective_no_auth {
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
            revocations,
            sessions: Mutex::new(sessions),
            no_auth: effective_no_auth,
            trusted_proxies: cfg.trusted_proxies,
            trusted_clients: cfg.trusted_clients,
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

    pub fn is_trusted_proxy(&self, peer_ip: IpAddr) -> bool {
        self.trusted_proxies
            .iter()
            .any(|rule| rule.matches(peer_ip))
    }

    /// Loopback peers (local Tailscale Serve / Caddy / Nginx) are implicitly trusted for
    /// `Host` / `Proto` Origin checks and `Secure` cookie attributes, without trusting
    /// `X-Forwarded-For` for `--trust-clients` or rate-limit keys.
    pub fn is_trusted_origin_proxy(&self, peer_ip: IpAddr) -> bool {
        peer_ip.to_canonical().is_loopback() || self.is_trusted_proxy(peer_ip)
    }

    /// Resolve effective client IP. Only honors `X-Forwarded-For` when the direct TCP
    /// peer matches `--trust-proxy`; otherwise always uses the raw TCP peer IP.
    pub fn effective_client_ip(&self, headers: &HeaderMap, peer_ip: IpAddr) -> IpAddr {
        let canonical_peer = peer_ip.to_canonical();
        if !self.is_trusted_proxy(canonical_peer) {
            return canonical_peer;
        }
        if let Some(xff) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()) {
            let parsed: Vec<IpAddr> = xff
                .split(',')
                .filter_map(|part| part.trim().parse::<IpAddr>().ok())
                .map(|ip| ip.to_canonical())
                .collect();
            if let Some(&client) = parsed.iter().rev().find(|&&ip| !self.is_trusted_proxy(ip)) {
                return client;
            }
            if let Some(&first) = parsed.first() {
                return first;
            }
        }
        canonical_peer
    }

    /// Verify browser `Origin` header against the request `Host` (or `X-Forwarded-Host`/
    /// `X-Forwarded-Proto` when `peer_ip` is loopback or matches `--trust-proxy`) and
    /// configured allowlist. Requests without an `Origin` header are allowed (non-browser
    /// CLI/test callers), while any cross-origin browser request is rejected.
    pub fn check_origin(&self, headers: &HeaderMap, peer_ip: IpAddr) -> bool {
        self.verify_origin(headers, peer_ip).is_ok()
    }

    pub fn verify_origin(
        &self,
        headers: &HeaderMap,
        peer_ip: IpAddr,
    ) -> std::result::Result<(), String> {
        let Some(origin_raw) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else {
            return Ok(());
        };
        let normalized = origin_raw.trim().trim_end_matches('/');
        if self
            .allowed_origins
            .iter()
            .any(|allowed| allowed.eq_ignore_ascii_case(normalized))
        {
            return Ok(());
        }

        let trust_proxy = self.is_trusted_origin_proxy(peer_ip);
        let Some(request_host) = self.request_host(headers, trust_proxy) else {
            tracing::warn!(origin = %normalized, peer = %peer_ip, reason = "missing_host", "rejected web request origin");
            return Err("cross-origin request rejected: missing Host header".to_owned());
        };
        let Ok(origin_url) = Url::parse(normalized) else {
            tracing::warn!(origin = %normalized, peer = %peer_ip, reason = "invalid_origin_url", "rejected web request origin");
            return Err("cross-origin request rejected: invalid Origin URL".to_owned());
        };
        let expected_scheme = if self.is_https(headers, trust_proxy) {
            "https"
        } else {
            "http"
        };
        if !origin_url.scheme().eq_ignore_ascii_case(expected_scheme) {
            if origin_url.scheme().eq_ignore_ascii_case("https") && expected_scheme == "http" {
                tracing::warn!(
                    origin = %normalized,
                    host = %request_host,
                    peer = %peer_ip,
                    trust_proxy,
                    "rejected HTTPS Origin on HTTP listener; configure X-Forwarded-Proto: https and `--trust-proxy` or `--trust-proxies <CIDR>`"
                );
                return Err(format!(
                    "cross-origin request rejected: HTTPS Origin ({normalized}) on HTTP listener from {peer_ip}; if accessing via Tailscale Serve or an HTTPS reverse proxy, ensure X-Forwarded-Proto: https is forwarded and configure `--trust-proxy` or `--trust-proxies <CIDR>`"
                ));
            }
            tracing::warn!(
                origin = %normalized,
                host = %request_host,
                peer = %peer_ip,
                expected_scheme,
                trust_proxy,
                "rejected web request with mismatched Origin scheme"
            );
            return Err("cross-origin request rejected".to_owned());
        }
        let Some(origin_host) = origin_url.host_str() else {
            tracing::warn!(origin = %normalized, peer = %peer_ip, reason = "missing_origin_host", "rejected web request origin");
            return Err("cross-origin request rejected".to_owned());
        };
        let origin_host_port = match origin_url.port() {
            Some(port) => format_host_port(origin_host, port),
            None => origin_host.to_owned(),
        };

        if origin_host_port.eq_ignore_ascii_case(&request_host) {
            return Ok(());
        }
        // Handle default ports explicitly written on either side (e.g. :443 or :80).
        if let Some(default_port) = origin_url.port_or_known_default() {
            let explicit = format_host_port(origin_host, default_port);
            if explicit.eq_ignore_ascii_case(&request_host) {
                return Ok(());
            }
            if let Some((req_h, req_p)) = split_host_port(&request_host)
                && req_h.eq_ignore_ascii_case(origin_host)
                && req_p == default_port
            {
                return Ok(());
            }
        }
        tracing::warn!(
            origin = %normalized,
            host = %request_host,
            peer = %peer_ip,
            forwarded_host = ?headers.get("x-forwarded-host").and_then(|v| v.to_str().ok()),
            forwarded_proto = ?headers.get("x-forwarded-proto").and_then(|v| v.to_str().ok()),
            trust_proxy,
            "rejected cross-origin web request"
        );
        Err("cross-origin request rejected".to_owned())
    }

    /// Check whether the request is from a trusted client IP/CIDR or holds a valid session cookie / Bearer token.
    pub fn is_authenticated(&self, headers: &HeaderMap, peer_ip: IpAddr) -> bool {
        if self.no_auth {
            return true;
        }
        if !self.trusted_clients.is_empty() {
            let client_ip = self.effective_client_ip(headers, peer_ip);
            if self
                .trusted_clients
                .iter()
                .any(|rule| rule.matches(client_ip))
            {
                return true;
            }
        }
        if let Some(cookie) = self.extract_session_cookie(headers) {
            if self.verify_session_cookie(&cookie) {
                return true;
            }
            tracing::debug!(peer = %peer_ip, reason = "invalid_or_expired_cookie", "web session cookie rejected");
        }
        if let Some(bearer) = extract_bearer(headers) {
            if self.verify_token(bearer) {
                return true;
            }
            tracing::debug!(peer = %peer_ip, reason = "invalid_bearer_token", "web bearer token rejected");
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

    pub fn is_praxis_authorization(&self, raw_header: &str) -> bool {
        let Some(expected) = &self.token_hash else {
            return false;
        };
        let Some(tok) = parse_bearer_header(raw_header) else {
            return false;
        };
        let actual = sha256_bytes(tok);
        constant_time_eq(&actual, expected)
    }

    pub fn consume_pair_code(&self, code: &str) -> bool {
        if self.no_auth {
            return true;
        }
        let now = Instant::now();
        let mut codes = self.pairing_codes.lock().unwrap();
        codes.retain(|_, exp| *exp > now);
        codes.get(code.trim()).is_some_and(|exp| *exp > now)
    }

    pub fn generate_pair_code(&self) -> Option<(String, u64)> {
        if self.no_auth {
            return None;
        }
        let now = Instant::now();
        let mut codes = self.pairing_codes.lock().unwrap();
        codes.retain(|_, exp| *exp > now);
        if codes.len() >= 16
            && let Some(oldest) = codes
                .iter()
                .min_by_key(|(_, exp)| *exp)
                .map(|(k, _)| k.clone())
        {
            codes.remove(&oldest);
        }
        let code = random_b64(18);
        codes.insert(code.clone(), now + PAIRING_TTL);
        Some((code, PAIRING_TTL.as_secs()))
    }

    pub fn issue_session_cookie(&self, headers: &HeaderMap, peer_ip: IpAddr) -> HeaderValue {
        let exp = unix_now_secs() + SESSION_TTL_SECS;
        let nonce = random_b64(12);
        let payload = format!("{exp}.{nonce}");
        let sig = hmac_sha256_b64(&self.signing_key, payload.as_bytes());
        let secure = if self.is_https(headers, self.is_trusted_origin_proxy(peer_ip)) {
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

    pub fn clear_session_cookie(&self, headers: &HeaderMap, peer_ip: IpAddr) -> HeaderValue {
        let secure = if self.is_https(headers, self.is_trusted_origin_proxy(peer_ip)) {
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
        self.cookie_identity(raw).is_some_and(|(_, nonce)| {
            !self
                .sessions
                .lock()
                .unwrap()
                .get(nonce)
                .is_some_and(|(_, tx)| *tx.borrow())
        })
    }

    pub(super) fn browser_session(&self, headers: &HeaderMap) -> Option<BrowserSession> {
        let raw = self.extract_session_cookie(headers)?;
        let (expires, nonce) = self.cookie_identity(&raw)?;
        let mut sessions = self.sessions.lock().unwrap();
        let now = unix_now_secs();
        sessions.retain(|_, (exp, _)| *exp > now);
        let (_, tx) = sessions
            .entry(nonce.to_owned())
            .or_insert_with(|| (expires, tokio::sync::watch::channel(false).0));
        Some(BrowserSession {
            device: format!("web:{nonce}"),
            expires,
            revoked: tx.subscribe(),
        })
    }

    fn revoke_cookie(&self, headers: &HeaderMap) -> std::io::Result<()> {
        let Some(raw) = self.extract_session_cookie(headers) else {
            return Ok(());
        };
        let Some((expires, nonce)) = self.cookie_identity(&raw) else {
            return Ok(());
        };
        let mut sessions = self.sessions.lock().unwrap();
        let (_, tx) = sessions
            .entry(nonce.to_owned())
            .or_insert_with(|| (expires, tokio::sync::watch::channel(false).0));
        tx.send_replace(true);
        drop(sessions);
        if let Some(dir) = &self.revocations {
            std::fs::create_dir_all(dir)?;
            std::fs::File::create(dir.join(format!("{expires}.{nonce}")))?.sync_all()?;
        }
        Ok(())
    }

    fn cookie_identity<'a>(&self, raw: &'a str) -> Option<(u64, &'a str)> {
        let mut parts = raw.split('.');
        let (Some(exp_s), Some(nonce), Some(sig), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return None;
        };
        let Ok(exp) = exp_s.parse::<u64>() else {
            return None;
        };
        if exp <= unix_now_secs() {
            return None;
        }
        let payload = format!("{exp_s}.{nonce}");
        let expected = hmac_sha256_b64(&self.signing_key, payload.as_bytes());
        constant_time_eq(sig.as_bytes(), expected.as_bytes()).then_some((exp, nonce))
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

    fn request_host(&self, headers: &HeaderMap, trust_proxy: bool) -> Option<String> {
        if trust_proxy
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

    fn is_https(&self, headers: &HeaderMap, trust_proxy: bool) -> bool {
        if !trust_proxy {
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
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Json<AuthStatusResponse> {
    Json(AuthStatusResponse {
        authenticated: state.auth.is_authenticated(&headers, peer.ip()),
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
    if let Err(msg) = state.auth.verify_origin(&headers, peer.ip()) {
        return (StatusCode::FORBIDDEN, msg).into_response();
    }
    let client_ip = state.auth.effective_client_ip(&headers, peer.ip());
    if !state.auth.check_rate_limit(client_ip) {
        tracing::warn!(%client_ip, reason = "rate_limit_exceeded", endpoint = "pair", "web auth rate-limited (429)");
        return (StatusCode::TOO_MANY_REQUESTS, "too many attempts").into_response();
    }
    if !state.auth.consume_pair_code(&body.code) {
        state.auth.record_failure(client_ip);
        tracing::warn!(%client_ip, reason = "invalid_or_expired_pair_code", endpoint = "pair", "web pair authentication failed");
        return (StatusCode::UNAUTHORIZED, "invalid or expired pairing code").into_response();
    }
    state.auth.clear_failures(client_ip);
    tracing::info!(%client_ip, method = "pair", "web client authenticated");
    let mut resp = Json(serde_json::json!({ "authenticated": true })).into_response();
    resp.headers_mut().insert(
        header::SET_COOKIE,
        state.auth.issue_session_cookie(&headers, peer.ip()),
    );
    resp
}

pub fn pair_qr(url: &str) -> Option<String> {
    let code = qrcode::QrCode::new(url.as_bytes()).ok()?;
    Some(
        code.render::<qrcode::render::svg::Color>()
            .min_dimensions(256, 256)
            .build(),
    )
}

pub async fn pair_code_handler(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    if let Err(msg) = state.auth.verify_origin(&headers, peer.ip()) {
        return (StatusCode::FORBIDDEN, msg).into_response();
    }
    if !state.auth.is_authenticated(&headers, peer.ip()) {
        return (StatusCode::UNAUTHORIZED, "authentication required").into_response();
    }
    let Some((code, ttl_secs)) = state.auth.generate_pair_code() else {
        return Json(serde_json::json!({
            "no_auth": true,
            "code": serde_json::Value::Null,
            "ttl_secs": 0,
        }))
        .into_response();
    };
    let qr = headers
        .get(header::ORIGIN)
        .and_then(|origin| origin.to_str().ok())
        .and_then(|origin| pair_qr(&format!("{origin}/?pair={code}")));
    Json(serde_json::json!({
        "qr": qr,
        "code": code,
        "ttl_secs": ttl_secs,
    }))
    .into_response()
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
    if let Err(msg) = state.auth.verify_origin(&headers, peer.ip()) {
        return (StatusCode::FORBIDDEN, msg).into_response();
    }
    let client_ip = state.auth.effective_client_ip(&headers, peer.ip());
    if !state.auth.check_rate_limit(client_ip) {
        tracing::warn!(%client_ip, reason = "rate_limit_exceeded", endpoint = "login", "web auth rate-limited (429)");
        return (StatusCode::TOO_MANY_REQUESTS, "too many attempts").into_response();
    }
    if !state.auth.verify_token(&body.token) {
        state.auth.record_failure(client_ip);
        tracing::warn!(%client_ip, reason = "invalid_token", endpoint = "login", "web login authentication failed");
        return (StatusCode::UNAUTHORIZED, "invalid token").into_response();
    }
    state.auth.clear_failures(client_ip);
    tracing::info!(%client_ip, method = "token", "web client authenticated");
    let mut resp = Json(serde_json::json!({ "authenticated": true })).into_response();
    resp.headers_mut().insert(
        header::SET_COOKIE,
        state.auth.issue_session_cookie(&headers, peer.ip()),
    );
    resp
}

pub async fn logout_handler(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    if let Err(msg) = state.auth.verify_origin(&headers, peer.ip()) {
        return (StatusCode::FORBIDDEN, msg).into_response();
    }
    if let Err(error) = state.auth.revoke_cookie(&headers) {
        tracing::error!(%error, "cannot persist browser logout");
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            "could not persist logout",
        )
            .into_response();
    }
    let mut resp = Json(serde_json::json!({ "authenticated": false })).into_response();
    resp.headers_mut().insert(
        header::SET_COOKIE,
        state.auth.clear_session_cookie(&headers, peer.ip()),
    );
    resp
}

fn parse_bearer_header(raw: &str) -> Option<&str> {
    let (scheme, tok) = raw.trim().split_once(char::is_whitespace)?;
    if scheme.eq_ignore_ascii_case("bearer") {
        let tok = tok.trim();
        (!tok.is_empty()).then_some(tok)
    } else {
        None
    }
}

fn extract_bearer(headers: &HeaderMap) -> Option<&str> {
    let raw = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    parse_bearer_header(raw)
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

fn read_signing_key(path: &Path) -> Option<[u8; 32]> {
    let raw = std::fs::read_to_string(path).ok()?;
    let decoded = URL_SAFE_NO_PAD.decode(raw.trim()).ok()?;
    decoded.try_into().ok()
}

fn load_or_create_signing_key(state_dir: &Path) -> Option<[u8; 32]> {
    let path = state_dir.join("web-signing.key");
    if let Some(key) = read_signing_key(&path) {
        return Some(key);
    }
    if let Err(err) = std::fs::create_dir_all(state_dir) {
        tracing::warn!(
            path = %state_dir.display(),
            error = %err,
            "failed to create state_dir for web signing key; using ephemeral in-memory key"
        );
        return None;
    }
    let key = random_bytes_32();
    let encoded = URL_SAFE_NO_PAD.encode(key);
    let mut tmp = match tempfile::NamedTempFile::new_in(state_dir) {
        Ok(tmp) => tmp,
        Err(err) => {
            tracing::warn!(
                path = %state_dir.display(),
                error = %err,
                "state_dir is not writable for web signing key; using ephemeral in-memory key"
            );
            return None;
        }
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if let Err(err) =
            std::fs::set_permissions(tmp.path(), std::fs::Permissions::from_mode(0o600))
        {
            tracing::warn!(
                path = %path.display(),
                error = %err,
                "failed to set 0600 permissions on web signing key"
            );
        }
    }
    if let Err(err) = std::io::Write::write_all(&mut tmp, encoded.as_bytes())
        .and_then(|()| tmp.as_file().sync_all())
    {
        tracing::warn!(
            path = %path.display(),
            error = %err,
            "failed to write web signing key; using ephemeral in-memory key"
        );
        return None;
    }
    match tmp.persist_noclobber(&path) {
        Ok(_) => Some(key),
        Err(err) if err.error.kind() == std::io::ErrorKind::AlreadyExists => {
            if let Some(existing) = read_signing_key(&path) {
                return Some(existing);
            }
            match err.file.persist(&path) {
                Ok(_) => Some(key),
                Err(replace_err) => {
                    tracing::warn!(
                        path = %path.display(),
                        error = %replace_err.error,
                        "failed to persist web signing key; using ephemeral in-memory key"
                    );
                    None
                }
            }
        }
        Err(err) => {
            tracing::warn!(
                path = %path.display(),
                error = %err.error,
                "failed to persist web signing key; using ephemeral in-memory key"
            );
            None
        }
    }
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
    fn ip_rule_parses_and_matches_v4_v6_cidr_and_mapped() {
        let lan = IpRule::parse("192.168.14.0/24").unwrap();
        assert!(lan.matches("192.168.14.1".parse().unwrap()));
        assert!(lan.matches("192.168.14.254".parse().unwrap()));
        assert!(lan.matches("::ffff:192.168.14.42".parse().unwrap()));
        assert!(!lan.matches("192.168.15.1".parse().unwrap()));

        let single = IpRule::parse("192.168.14.9").unwrap();
        assert!(single.matches("192.168.14.9".parse().unwrap()));
        assert!(!single.matches("192.168.14.10".parse().unwrap()));

        let v6 = IpRule::parse("fd00::/8").unwrap();
        assert!(v6.matches("fd12:3456::1".parse().unwrap()));
        assert!(!v6.matches("fe80::1".parse().unwrap()));

        assert!(
            IpRule::parse("any")
                .unwrap()
                .matches("1.2.3.4".parse().unwrap())
        );
        assert!(IpRule::parse("192.168.14.0/33").is_err());
        assert!(IpRule::parse("not-an-ip").is_err());

        let rules = parse_ip_rules(&["192.168.14.0/24,localhost".to_owned()]).unwrap();
        assert!(
            rules
                .iter()
                .any(|r| r.matches("192.168.14.5".parse().unwrap()))
        );
        assert!(
            rules
                .iter()
                .any(|r| r.matches("127.0.0.1".parse().unwrap())
                    || r.matches("::1".parse().unwrap()))
        );
    }

    #[test]
    fn check_origin_rejects_https_on_http_without_trust_proxy() {
        let peer: IpAddr = "192.168.14.2".parse().unwrap();
        let (auth, _, _) = AuthManager::new(AuthConfig {
            port: 3847,
            token: Some("tok".to_owned()),
            no_auth: false,
            trusted_proxies: Vec::new(),
            trusted_clients: Vec::new(),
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
        headers.insert("x-forwarded-proto", HeaderValue::from_static("https"));
        assert!(!auth.check_origin(&headers, peer));

        let (trusted_auth, _, _) = AuthManager::new(AuthConfig {
            port: 3847,
            token: Some("tok".to_owned()),
            no_auth: false,
            trusted_proxies: vec![IpRule::parse("192.168.14.0/24").unwrap()],
            trusted_clients: Vec::new(),
            allowed_origins: Vec::new(),
        });
        assert!(trusted_auth.check_origin(&headers, peer));
        assert!(!trusted_auth.check_origin(&headers, "10.0.0.5".parse().unwrap()));
    }

    #[test]
    fn trusted_client_cidr_bypasses_auth_without_xff_spoofing() {
        let (auth, _, _) = AuthManager::new(AuthConfig {
            port: 3847,
            token: Some("tok".to_owned()),
            no_auth: false,
            trusted_proxies: vec![IpRule::parse("127.0.0.1").unwrap()],
            trusted_clients: vec![IpRule::parse("192.168.14.0/24").unwrap()],
            allowed_origins: Vec::new(),
        });
        let empty = HeaderMap::new();
        assert!(auth.is_authenticated(&empty, "192.168.14.88".parse().unwrap()));
        assert!(!auth.is_authenticated(&empty, "10.0.0.5".parse().unwrap()));

        // Untrusted peer cannot spoof X-Forwarded-For to bypass auth.
        let mut spoof = HeaderMap::new();
        spoof.insert("x-forwarded-for", HeaderValue::from_static("192.168.14.88"));
        assert!(!auth.is_authenticated(&spoof, "10.0.0.5".parse().unwrap()));
        // Trusted proxy forwarding a trusted LAN client is allowed.
        assert!(auth.is_authenticated(&spoof, "127.0.0.1".parse().unwrap()));
    }

    #[test]
    fn pair_code_is_reusable_and_regeneratable() {
        let (auth, _, initial_code) = AuthManager::new(AuthConfig {
            port: 3847,
            token: Some("tok".to_owned()),
            no_auth: false,
            trusted_proxies: Vec::new(),
            trusted_clients: Vec::new(),
            allowed_origins: Vec::new(),
        });
        let code = initial_code.expect("pair code");
        assert!(auth.consume_pair_code(&code));
        assert!(
            auth.consume_pair_code(&code),
            "pair code should be reusable within TTL"
        );

        let (fresh, ttl) = auth.generate_pair_code().expect("regenerated pair code");
        assert_eq!(ttl, 30 * 60);
        assert!(auth.consume_pair_code(&fresh));
        assert!(auth.consume_pair_code(&code));
    }

    #[test]
    fn auto_token_persists_signing_key_across_restarts() {
        let state = tempfile::tempdir().unwrap();
        let cfg = || AuthConfig {
            port: 3847,
            token: None,
            no_auth: false,
            trusted_proxies: Vec::new(),
            trusted_clients: Vec::new(),
            allowed_origins: Vec::new(),
        };
        let (auth1, tok1, _) = AuthManager::new_with_state_dir(cfg(), Some(state.path()));
        assert!(tok1.is_some());
        let key_path = state.path().join("web-signing.key");
        assert!(key_path.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&key_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        let peer: IpAddr = "127.0.0.1".parse().unwrap();
        let set_cookie = auth1.issue_session_cookie(&HeaderMap::new(), peer);
        let kv = set_cookie
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned();
        let mut req_headers = HeaderMap::new();
        req_headers.insert(header::COOKIE, HeaderValue::from_str(&kv).unwrap());
        assert!(auth1.is_authenticated(&req_headers, peer));

        // Restarting with a new auto-generated token reuses the persisted signing key.
        let (auth2, tok2, _) = AuthManager::new_with_state_dir(cfg(), Some(state.path()));
        assert_ne!(tok1, tok2);
        assert!(auth2.is_authenticated(&req_headers, peer));
        let session = auth2.browser_session(&req_headers).unwrap();
        auth2.revoke_cookie(&req_headers).unwrap();
        assert!(*session.revoked.borrow());
        assert!(!auth2.is_authenticated(&req_headers, peer));
        let old = state.path().join("web-revoked/1.expired");
        std::fs::write(&old, b"").unwrap();
        let (auth3, _, _) = AuthManager::new_with_state_dir(cfg(), Some(state.path()));
        assert!(!auth3.is_authenticated(&req_headers, peer));
        assert!(!old.exists());
    }

    #[test]
    fn verify_origin_explains_reverse_proxy_flags_on_https_mismatch() {
        let (auth, _, _) = AuthManager::new(AuthConfig {
            port: 3847,
            token: Some("tok".to_owned()),
            no_auth: false,
            trusted_proxies: Vec::new(),
            trusted_clients: Vec::new(),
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
        let err = auth
            .verify_origin(&headers, "10.0.0.5".parse().unwrap())
            .unwrap_err();
        assert!(err.contains("--trust-proxy"));
        assert!(err.contains("--trust-proxies"));
    }

    #[test]
    fn loopback_without_trust_proxy_blocks_xff_spoofing_but_honors_origin_proto() {
        let (auth, _, _) = AuthManager::new(AuthConfig {
            port: 3847,
            token: Some("tok".to_owned()),
            no_auth: false,
            trusted_proxies: Vec::new(),
            trusted_clients: vec![IpRule::parse("192.168.14.0/24").unwrap()],
            allowed_origins: Vec::new(),
        });

        for loopback in ["127.0.0.1", "::1"] {
            let peer: IpAddr = loopback.parse().unwrap();

            // Spoofed X-Forwarded-For from loopback cannot bypass --trust-clients without --trust-proxy.
            let mut spoof = HeaderMap::new();
            spoof.insert("x-forwarded-for", HeaderValue::from_static("192.168.14.88"));
            assert!(!auth.is_authenticated(&spoof, peer));
            assert_eq!(auth.effective_client_ip(&spoof, peer), peer);

            // Local reverse proxy Origin / X-Forwarded-Proto: https is still honored on loopback.
            let mut https_headers = HeaderMap::new();
            https_headers.insert(
                header::ORIGIN,
                HeaderValue::from_static("https://praxis.tailnet.ts.net"),
            );
            https_headers.insert(header::HOST, HeaderValue::from_static("127.0.0.1:3847"));
            https_headers.insert(
                "x-forwarded-host",
                HeaderValue::from_static("praxis.tailnet.ts.net"),
            );
            https_headers.insert("x-forwarded-proto", HeaderValue::from_static("https"));
            assert_eq!(auth.verify_origin(&https_headers, peer), Ok(()));
            assert!(
                auth.issue_session_cookie(&https_headers, peer)
                    .to_str()
                    .unwrap()
                    .contains("; Secure")
            );
        }

        // Rotating X-Forwarded-For from 127.0.0.1 cannot bypass the 20/min rate limit.
        let v4_loopback: IpAddr = "127.0.0.1".parse().unwrap();
        for i in 0..RATE_LIMIT_MAX_FAILURES {
            let mut h = HeaderMap::new();
            let ip_str = format!("203.0.113.{}", i + 1);
            h.insert("x-forwarded-for", HeaderValue::from_str(&ip_str).unwrap());
            let client_ip = auth.effective_client_ip(&h, v4_loopback);
            assert_eq!(client_ip, v4_loopback);
            auth.record_failure(client_ip);
        }
        let mut next = HeaderMap::new();
        next.insert("x-forwarded-for", HeaderValue::from_static("203.0.113.200"));
        assert!(!auth.check_rate_limit(auth.effective_client_ip(&next, v4_loopback)));
    }
}
