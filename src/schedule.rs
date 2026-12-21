use crate::Result;
use chrono::{DateTime, Local, NaiveDateTime, TimeZone, Utc};
use croner::Cron;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::str::FromStr;

/// How a scheduled prompt repeats.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleKind {
    At,
    Every,
    Cron,
}

impl ScheduleKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::At => "at",
            Self::Every => "every",
            Self::Cron => "cron",
        }
    }
}

impl FromStr for ScheduleKind {
    type Err = Box<dyn std::error::Error>;

    fn from_str(raw: &str) -> Result<Self> {
        match raw {
            "at" => Ok(Self::At),
            "every" => Ok(Self::Every),
            "cron" => Ok(Self::Cron),
            other => Err(format!("unknown schedule kind {other:?}").into()),
        }
    }
}

pub(crate) fn now_millis() -> i64 {
    Utc::now().timestamp_millis()
}

/// Format Unix epoch milliseconds in the local timezone for CLI and TUI display.
pub fn format_local(ms: i64) -> String {
    DateTime::from_timestamp_millis(ms).map_or_else(
        || ms.to_string(),
        |dt| {
            dt.with_timezone(&Local)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        },
    )
}

fn parse_duration_ms(spec: &str, label: &str) -> Result<i64> {
    let spec = spec.trim();
    if spec.is_empty() {
        return Err(format!("{label} schedule cannot be empty").into());
    }
    let dur = humantime::parse_duration(spec)
        .map_err(|e| format!("invalid {label} duration {spec:?}: {e}"))?;
    if dur.is_zero() {
        return Err(format!("{label} duration must be positive").into());
    }
    Ok(i64::try_from(dur.as_millis())?)
}

fn parse_local_datetime(spec: &str) -> Option<i64> {
    for fmt in ["%Y-%m-%d %H:%M:%S", "%Y-%m-%dT%H:%M:%S"] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(spec, fmt)
            && let Some(local) = Local.from_local_datetime(&naive).earliest()
        {
            return Some(local.timestamp_millis());
        }
    }
    None
}

fn next_cron(cron: &Cron, now_ms: i64) -> Result<i64> {
    let base = DateTime::from_timestamp_millis(now_ms)
        .ok_or("schedule timestamp out of range")?
        .with_timezone(&Local);
    let next = cron
        .find_next_occurrence(&base, false)
        .map_err(|e| format!("cannot find next cron occurrence: {e}"))?;
    Ok(next.timestamp_millis())
}

/// Validate `spec` for `kind` and compute its first trigger timestamp in epoch ms.
pub(crate) fn first_run(kind: ScheduleKind, spec: &str, now_ms: i64) -> Result<(String, i64)> {
    let spec = spec.trim();
    if spec.is_empty() {
        return Err("schedule spec cannot be empty".into());
    }
    let next_at = match kind {
        ScheduleKind::At => {
            if let Ok(dur) = humantime::parse_duration(spec) {
                if dur.is_zero() {
                    return Err("at duration must be positive".into());
                }
                let delta = i64::try_from(dur.as_millis())?;
                now_ms
                    .checked_add(delta)
                    .ok_or("at schedule overflows timestamp")?
            } else if let Ok(dt) = DateTime::parse_from_rfc3339(spec) {
                let ts = dt.timestamp_millis();
                if ts <= now_ms {
                    return Err("at timestamp must be in the future".into());
                }
                ts
            } else if let Some(ts) = parse_local_datetime(spec) {
                if ts <= now_ms {
                    return Err("at timestamp must be in the future".into());
                }
                ts
            } else {
                return Err(format!(
                    "invalid at schedule {spec:?}: expected duration (e.g. 10m) or RFC3339 timestamp"
                )
                .into());
            }
        }
        ScheduleKind::Every => {
            let delta = parse_duration_ms(spec, "every")?;
            now_ms
                .checked_add(delta)
                .ok_or("every schedule overflows timestamp")?
        }
        ScheduleKind::Cron => {
            let cron = Cron::from_str(spec)
                .map_err(|e| format!("invalid cron expression {spec:?}: {e}"))?;
            next_cron(&cron, now_ms)?
        }
    };
    Ok((spec.to_owned(), next_at))
}

/// Compute the next occurrence strictly after `now_ms` for a repeating schedule.
#[cfg(any(feature = "local", test))]
pub(crate) fn next_run(kind: ScheduleKind, spec: &str, now_ms: i64) -> Result<i64> {
    let res = match kind {
        ScheduleKind::At => Err("at schedule does not repeat".into()),
        ScheduleKind::Every => {
            parse_duration_ms(spec, "every").map(|delta| now_ms.saturating_add(delta))
        }
        ScheduleKind::Cron => Cron::from_str(spec)
            .map_err(Into::into)
            .and_then(|cron| next_cron(&cron, now_ms)),
    };
    if let Err(ref err) = res {
        tracing::warn!(
            kind = kind.as_str(),
            spec = %spec,
            error = %err,
            "failed to compute next schedule run"
        );
    }
    res
}

/// Parse `/schedule <spec> <prompt>` arguments into `(kind, spec, prompt)`.
/// Accepted specs: `10m` (one-shot), `every:30m`, or `"cron:0 9 * * 1-5"`.
pub fn parse_tui_add(arg: &str) -> Result<(ScheduleKind, String, String)> {
    let trimmed = arg.trim();
    let (raw_spec, prompt) =
        if let Some(quote) = trimmed.chars().next().filter(|c| matches!(c, '"' | '\'')) {
            let rest = &trimmed[quote.len_utf8()..];
            let Some(end) = rest.find(quote) else {
                return Err("unclosed quote in schedule spec".into());
            };
            let spec = &rest[..end];
            let prompt = rest[end + quote.len_utf8()..].trim();
            (spec.to_owned(), prompt.to_owned())
        } else if let Some(after_prefix) = trimmed.strip_prefix("cron:")
            && let Some(quote) = after_prefix
                .chars()
                .next()
                .filter(|c| matches!(c, '"' | '\''))
        {
            let rest = &after_prefix[quote.len_utf8()..];
            let Some(end) = rest.find(quote) else {
                return Err("unclosed quote in schedule spec".into());
            };
            let expr = &rest[..end];
            let prompt = rest[end + quote.len_utf8()..].trim();
            (format!("cron:{expr}"), prompt.to_owned())
        } else {
            let Some((spec, prompt)) = trimmed.split_once(char::is_whitespace) else {
                return Err("missing prompt".into());
            };
            (spec.to_owned(), prompt.trim().to_owned())
        };
    if prompt.is_empty() {
        return Err("missing prompt".into());
    }
    let (kind, spec) = if let Some(expr) = raw_spec.strip_prefix("cron:") {
        (ScheduleKind::Cron, expr.trim().to_owned())
    } else if let Some(dur) = raw_spec.strip_prefix("every:") {
        (ScheduleKind::Every, dur.trim().to_owned())
    } else if let Some(at) = raw_spec.strip_prefix("at:") {
        (ScheduleKind::At, at.trim().to_owned())
    } else {
        (ScheduleKind::At, raw_spec.trim().to_owned())
    };
    first_run(kind, &spec, now_millis())?;
    Ok((kind, spec, prompt))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tui_specs_and_computes_next_runs() {
        let (kind, spec, prompt) = parse_tui_add("10m check build").unwrap();
        assert_eq!(kind, ScheduleKind::At);
        assert_eq!(spec, "10m");
        assert_eq!(prompt, "check build");

        let (kind, spec, prompt) = parse_tui_add("every:30m heartbeat").unwrap();
        assert_eq!(kind, ScheduleKind::Every);
        assert_eq!(spec, "30m");
        assert_eq!(prompt, "heartbeat");

        let (kind, spec, prompt) = parse_tui_add("\"cron:0 9 * * 1-5\" standup summary").unwrap();
        assert_eq!(kind, ScheduleKind::Cron);
        assert_eq!(spec, "0 9 * * 1-5");
        assert_eq!(prompt, "standup summary");

        let now = 1_700_000_000_000i64;
        let next_every = next_run(ScheduleKind::Every, "30m", now).unwrap();
        assert_eq!(next_every, now + 30 * 60 * 1000);
        let next_cron = next_run(ScheduleKind::Cron, "0 9 * * 1-5", now).unwrap();
        assert!(next_cron > now);
    }

    #[test]
    fn rejects_invalid_specs() {
        assert!(first_run(ScheduleKind::Every, "0s", 1_700_000_000_000).is_err());
        assert!(first_run(ScheduleKind::At, "0s", 1_700_000_000_000).is_err());
        assert!(first_run(ScheduleKind::Cron, "not a cron", 1_700_000_000_000).is_err());
        assert!(parse_tui_add("10m").is_err());
        assert!(parse_tui_add("\"cron:0 9 * * 1-5").is_err());
    }
}
