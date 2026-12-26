pub use praxis_protocol::protocol::{QuotaSnapshot, QuotaWindow};
use reqwest::header::HeaderMap;
use std::{
    collections::BTreeMap,
    sync::{LazyLock, Mutex},
};

static QUOTA_CACHE: LazyLock<Mutex<BTreeMap<String, QuotaSnapshot>>> =
    LazyLock::new(|| Mutex::new(BTreeMap::new()));

fn normalize_account(account: Option<&str>) -> Option<&str> {
    account.map(str::trim).filter(|acct| !acct.is_empty())
}

fn format_windows(windows: &[QuotaWindow]) -> String {
    if windows.is_empty() {
        return "none".to_owned();
    }
    windows
        .iter()
        .map(|w| match (w.used_percent, w.remaining, w.limit) {
            (Some(pct), Some(rem), Some(lim)) => format!("{}:{pct:.1}%({rem}/{lim})", w.label),
            (Some(pct), _, _) => format!("{}:{pct:.1}%", w.label),
            (None, Some(rem), _) => format!("{}:{rem}rem", w.label),
            (None, None, _) => match w.resets_at {
                Some(ts) => format!("{}:reset@{ts}", w.label),
                None => w.label.clone(),
            },
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn cache_key(provider: &str, account: Option<&str>) -> String {
    let provider = provider.trim();
    match normalize_account(account) {
        Some(acct) => format!("{provider}@{acct}"),
        None => provider.to_owned(),
    }
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get(name)?
        .to_str()
        .ok()
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn header_u64(headers: &HeaderMap, name: &str) -> Option<u64> {
    header_str(headers, name)?.parse::<u64>().ok()
}

fn header_percent(headers: &HeaderMap, name: &str) -> Option<f32> {
    let value = header_str(headers, name)?.parse::<f64>().ok()?;
    value.is_finite().then_some(value.clamp(0.0, 100.0) as f32)
}

fn header_utilization_percent(headers: &HeaderMap, name: &str) -> Option<f32> {
    let value = header_str(headers, name)?.parse::<f64>().ok()?;
    if !value.is_finite() || value < 0.0 {
        return None;
    }
    // Anthropic reports unified utilization as a 0.0..=1.0 fraction; also accept 0..=100 values.
    let percent = if value <= 1.0 { value * 100.0 } else { value };
    Some(percent.clamp(0.0, 100.0) as f32)
}

fn header_reset_ms(headers: &HeaderMap, name: &str, now_ms: i64) -> Option<i64> {
    let raw = header_str(headers, name)?;
    if let Ok(num) = raw.parse::<f64>()
        && num.is_finite()
        && num >= 0.0
    {
        let ms = if num > 1_000_000_000_000.0 {
            num
        } else if num > 1_000_000_000.0 {
            num * 1000.0
        } else {
            return Some(now_ms.saturating_add((num * 1000.0).round() as i64));
        };
        return Some(ms.round() as i64);
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(raw) {
        return Some(dt.timestamp_millis());
    }
    if let Ok(dur) = humantime::parse_duration(raw) {
        let ms = i64::try_from(dur.as_millis()).ok()?;
        return Some(now_ms.saturating_add(ms));
    }
    None
}

fn parse_percent_window(
    headers: &HeaderMap,
    label: &str,
    used_percent: Option<f32>,
    reset_name: &str,
    now_ms: i64,
) -> Option<QuotaWindow> {
    let resets_at = header_reset_ms(headers, reset_name, now_ms);
    if used_percent.is_none() && resets_at.is_none() {
        return None;
    }
    Some(QuotaWindow {
        label: label.to_owned(),
        used_percent,
        remaining: None,
        limit: None,
        resets_at,
    })
}

fn parse_count_window(
    headers: &HeaderMap,
    label: &str,
    remaining_name: &str,
    limit_name: &str,
    reset_name: &str,
    now_ms: i64,
) -> Option<QuotaWindow> {
    let remaining = header_u64(headers, remaining_name);
    let limit = header_u64(headers, limit_name);
    let resets_at = header_reset_ms(headers, reset_name, now_ms);
    if remaining.is_none() && limit.is_none() && resets_at.is_none() {
        return None;
    }
    let used_percent = match (remaining, limit) {
        (Some(rem), Some(lim)) if lim > 0 => {
            let used = lim.saturating_sub(rem) as f64;
            Some(((used / lim as f64) * 100.0).clamp(0.0, 100.0) as f32)
        }
        _ => None,
    };
    Some(QuotaWindow {
        label: label.to_owned(),
        used_percent,
        remaining,
        limit,
        resets_at,
    })
}

fn parse_windows_at(headers: &HeaderMap, now_ms: i64) -> Vec<QuotaWindow> {
    let mut windows = Vec::new();
    // Codex rolling windows.
    for (label, used_name, reset_name) in [
        (
            "5h",
            "x-codex-primary-used-percent",
            "x-codex-primary-reset-at",
        ),
        (
            "7d",
            "x-codex-secondary-used-percent",
            "x-codex-secondary-reset-at",
        ),
    ] {
        if let Some(window) = parse_percent_window(
            headers,
            label,
            header_percent(headers, used_name),
            reset_name,
            now_ms,
        ) {
            windows.push(window);
        }
    }
    // OpenAI / generic rate-limit windows.
    for (label, rem_name, lim_name, reset_name) in [
        (
            "requests",
            "x-ratelimit-remaining-requests",
            "x-ratelimit-limit-requests",
            "x-ratelimit-reset-requests",
        ),
        (
            "tokens",
            "x-ratelimit-remaining-tokens",
            "x-ratelimit-limit-tokens",
            "x-ratelimit-reset-tokens",
        ),
    ] {
        if let Some(window) =
            parse_count_window(headers, label, rem_name, lim_name, reset_name, now_ms)
        {
            windows.push(window);
        }
    }
    // Anthropic unified and per-bucket windows.
    if let Some(window) = parse_percent_window(
        headers,
        "unified",
        header_utilization_percent(headers, "anthropic-ratelimit-unified-utilization"),
        "anthropic-ratelimit-unified-reset",
        now_ms,
    ) {
        windows.push(window);
    }
    for (label, rem_name, lim_name, reset_name) in [
        (
            "requests",
            "anthropic-ratelimit-requests-remaining",
            "anthropic-ratelimit-requests-limit",
            "anthropic-ratelimit-requests-reset",
        ),
        (
            "tokens",
            "anthropic-ratelimit-tokens-remaining",
            "anthropic-ratelimit-tokens-limit",
            "anthropic-ratelimit-tokens-reset",
        ),
    ] {
        if let Some(window) =
            parse_count_window(headers, label, rem_name, lim_name, reset_name, now_ms)
        {
            windows.push(window);
        }
    }
    windows
}

pub fn record_headers(
    provider: &str,
    account: Option<&str>,
    headers: &HeaderMap,
    reason: Option<String>,
    cooled_until: Option<i64>,
) {
    let now_ms = crate::schedule::now_millis();
    let windows = parse_windows_at(headers, now_ms);
    if windows.is_empty() && cooled_until.is_none() {
        return;
    }
    let provider = provider.trim();
    let account = normalize_account(account);
    let key = cache_key(provider, account);
    let (window_summary, stored_reason) = {
        let Ok(mut map) = QUOTA_CACHE.lock() else {
            return;
        };
        let entry = map.entry(key).or_insert_with(|| QuotaSnapshot {
            provider: provider.to_owned(),
            account: account.map(str::to_owned),
            windows: Vec::new(),
            updated_at: now_ms,
            cooled_until: None,
            reason: None,
        });
        if !windows.is_empty() {
            entry.windows = windows;
        }
        if cooled_until.is_some() {
            entry.cooled_until = cooled_until;
            entry.reason = reason;
        } else if reason.is_some() && entry.cooled_until.is_none_or(|until| until <= now_ms) {
            entry.reason = reason;
        }
        entry.updated_at = now_ms;
        (format_windows(&entry.windows), entry.reason.clone())
    };
    let redacted_reason = stored_reason
        .as_deref()
        .map(praxis_config::logging::redact_secrets)
        .unwrap_or_default();
    if let Some(until) = cooled_until {
        tracing::warn!(
            provider,
            account = account.unwrap_or(""),
            cooled_until = until,
            reason = %redacted_reason,
            windows = %window_summary,
            "quota cache updated with cooldown"
        );
    } else {
        tracing::debug!(
            provider,
            account = account.unwrap_or(""),
            reason = %redacted_reason,
            windows = %window_summary,
            "updated quota cache from headers"
        );
    }
}

pub fn record_cooldown(
    provider: &str,
    account: Option<&str>,
    cooled_until: Option<i64>,
    reason: Option<String>,
) {
    let now_ms = crate::schedule::now_millis();
    let provider = provider.trim();
    let account = normalize_account(account);
    let key = cache_key(provider, account);
    let mut cleared_windows = None;
    let updated_windows;
    {
        let Ok(mut map) = QUOTA_CACHE.lock() else {
            return;
        };
        if cooled_until.is_none() && reason.is_none() {
            if let Some(entry) = map.get_mut(&key)
                && (entry.cooled_until.is_some() || entry.reason.is_some())
            {
                entry.cooled_until = None;
                entry.reason = None;
                entry.updated_at = now_ms;
                cleared_windows = Some(format_windows(&entry.windows));
            }
            drop(map);
            if let Some(windows) = cleared_windows {
                tracing::debug!(
                    provider,
                    account = account.unwrap_or(""),
                    windows = %windows,
                    "cleared quota cooldown"
                );
            }
            return;
        }
        let entry = map.entry(key).or_insert_with(|| QuotaSnapshot {
            provider: provider.to_owned(),
            account: account.map(str::to_owned),
            windows: Vec::new(),
            updated_at: now_ms,
            cooled_until: None,
            reason: None,
        });
        entry.cooled_until = cooled_until;
        entry.reason = reason.clone();
        entry.updated_at = now_ms;
        updated_windows = format_windows(&entry.windows);
    }
    let redacted_reason = reason
        .as_deref()
        .map(praxis_config::logging::redact_secrets)
        .unwrap_or_default();
    if let Some(until) = cooled_until {
        tracing::warn!(
            provider,
            account = account.unwrap_or(""),
            cooled_until = until,
            reason = %redacted_reason,
            windows = %updated_windows,
            "quota cooldown activated"
        );
    } else {
        tracing::debug!(
            provider,
            account = account.unwrap_or(""),
            reason = %redacted_reason,
            windows = %updated_windows,
            "updated quota cooldown state"
        );
    }
}

#[cfg(test)]
pub fn get(provider: &str, account: Option<&str>) -> Option<QuotaSnapshot> {
    let key = cache_key(provider, account);
    QUOTA_CACHE.lock().ok()?.get(&key).cloned()
}

pub fn all() -> Vec<QuotaSnapshot> {
    QUOTA_CACHE
        .lock()
        .map(|map| map.values().cloned().collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_codex_primary_and_secondary_windows() {
        let now_ms = 1_700_000_000_000;
        let mut headers = HeaderMap::new();
        headers.insert("x-codex-primary-used-percent", "82.5".parse().unwrap());
        headers.insert("x-codex-primary-reset-at", "1700000900".parse().unwrap());
        headers.insert("x-codex-secondary-used-percent", "105".parse().unwrap());
        headers.insert(
            "x-codex-secondary-reset-at",
            "1700432000000".parse().unwrap(),
        );
        let windows = parse_windows_at(&headers, now_ms);
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].label, "5h");
        assert_eq!(windows[0].used_percent, Some(82.5));
        assert_eq!(windows[0].resets_at, Some(1_700_000_900_000));
        assert_eq!(windows[1].label, "7d");
        assert_eq!(windows[1].used_percent, Some(100.0));
        assert_eq!(windows[1].resets_at, Some(1_700_432_000_000));
    }

    #[test]
    fn parses_openai_requests_and_tokens_windows() {
        let now_ms = 1_700_000_000_000;
        let mut headers = HeaderMap::new();
        headers.insert("x-ratelimit-limit-requests", "100".parse().unwrap());
        headers.insert("x-ratelimit-remaining-requests", "25".parse().unwrap());
        headers.insert("x-ratelimit-reset-requests", "2m30s".parse().unwrap());
        headers.insert("x-ratelimit-limit-tokens", "100000".parse().unwrap());
        headers.insert("x-ratelimit-remaining-tokens", "20000".parse().unwrap());
        headers.insert("x-ratelimit-reset-tokens", "45".parse().unwrap());
        let windows = parse_windows_at(&headers, now_ms);
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].label, "requests");
        assert_eq!(windows[0].remaining, Some(25));
        assert_eq!(windows[0].limit, Some(100));
        assert_eq!(windows[0].used_percent, Some(75.0));
        assert_eq!(windows[0].resets_at, Some(now_ms + 150_000));
        assert_eq!(windows[1].label, "tokens");
        assert_eq!(windows[1].remaining, Some(20_000));
        assert_eq!(windows[1].limit, Some(100_000));
        assert_eq!(windows[1].used_percent, Some(80.0));
        assert_eq!(windows[1].resets_at, Some(now_ms + 45_000));
    }

    #[test]
    fn parses_anthropic_unified_and_bucket_windows() {
        let now_ms = 1_700_000_000_000;
        let mut unified_headers = HeaderMap::new();
        unified_headers.insert(
            "anthropic-ratelimit-unified-utilization",
            "0.42".parse().unwrap(),
        );
        unified_headers.insert(
            "anthropic-ratelimit-unified-reset",
            "2023-11-14T22:18:20Z".parse().unwrap(),
        );
        let unified = parse_windows_at(&unified_headers, now_ms);
        assert_eq!(unified.len(), 1);
        assert_eq!(unified[0].label, "unified");
        assert_eq!(unified[0].used_percent, Some(42.0));
        assert_eq!(unified[0].resets_at, Some(1_700_000_300_000));

        let mut bucket_headers = HeaderMap::new();
        bucket_headers.insert("anthropic-ratelimit-requests-limit", "50".parse().unwrap());
        bucket_headers.insert(
            "anthropic-ratelimit-requests-remaining",
            "10".parse().unwrap(),
        );
        bucket_headers.insert(
            "anthropic-ratelimit-requests-reset",
            "2023-11-14T22:18:20Z".parse().unwrap(),
        );
        bucket_headers.insert(
            "anthropic-ratelimit-tokens-remaining",
            "500".parse().unwrap(),
        );
        let buckets = parse_windows_at(&bucket_headers, now_ms);
        assert_eq!(buckets.len(), 2);
        assert_eq!(buckets[0].label, "requests");
        assert_eq!(buckets[0].remaining, Some(10));
        assert_eq!(buckets[0].limit, Some(50));
        assert_eq!(buckets[0].used_percent, Some(80.0));
        assert_eq!(buckets[0].resets_at, Some(1_700_000_300_000));
        assert_eq!(buckets[1].label, "tokens");
        assert_eq!(buckets[1].remaining, Some(500));
        assert_eq!(buckets[1].limit, None);
        assert_eq!(buckets[1].used_percent, None);
    }

    #[test]
    fn record_cooldown_preserves_windows_and_clears_state() {
        let provider = "test-quota-cooldown-preserve";
        let account = Some("work");
        let mut headers = HeaderMap::new();
        headers.insert("x-codex-primary-used-percent", "95".parse().unwrap());
        headers.insert("x-codex-primary-reset-at", "1700000900".parse().unwrap());
        record_headers(provider, account, &headers, Some("HTTP 429".into()), None);

        let initial = get(provider, account).expect("snapshot recorded");
        assert_eq!(initial.provider, provider);
        assert_eq!(initial.account.as_deref(), Some("work"));
        assert_eq!(initial.windows.len(), 1);
        assert_eq!(initial.reason.as_deref(), Some("HTTP 429"));
        assert_eq!(initial.cooled_until, None);

        let until = 1_900_000_000_000;
        record_cooldown(
            provider,
            account,
            Some(until),
            Some("usage_limit_reached".into()),
        );
        let cooled = get(provider, account).expect("snapshot updated");
        assert_eq!(cooled.windows, initial.windows);
        assert_eq!(cooled.cooled_until, Some(until));
        assert_eq!(cooled.reason.as_deref(), Some("usage_limit_reached"));
        assert!(
            all()
                .iter()
                .any(|snap| snap.provider == provider && snap.account.as_deref() == Some("work"))
        );

        record_cooldown(provider, account, None, None);
        let recovered = get(provider, account).expect("snapshot preserved");
        assert_eq!(recovered.windows, initial.windows);
        assert_eq!(recovered.cooled_until, None);
        assert_eq!(recovered.reason, None);
    }
}
