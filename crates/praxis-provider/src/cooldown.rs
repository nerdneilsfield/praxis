use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

const MIN_COOLDOWN: Duration = Duration::from_secs(1);
const MAX_COOLDOWN: Duration = Duration::from_secs(86_400);
const STREAK_RESET: Duration = Duration::from_secs(3600);
const ESCALATING: &[Duration] = &[
    Duration::from_secs(60),
    Duration::from_secs(180),
    Duration::from_secs(600),
    Duration::from_secs(1800),
];

struct CooldownEntry {
    until: Instant,
    streak: u32,
    parkable: bool,
    reason: String,
}

#[derive(Clone, Debug)]
pub(crate) struct ActiveCooldown {
    pub remaining: Duration,
    pub parkable: bool,
    pub reason: String,
}

static COOLDOWNS: LazyLock<Mutex<HashMap<String, CooldownEntry>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(crate) fn active(key: &str) -> Option<ActiveCooldown> {
    let mut map = COOLDOWNS.lock().ok()?;
    let now = Instant::now();
    let entry = map.get(key)?;
    if entry.until > now {
        return Some(ActiveCooldown {
            remaining: entry.until.duration_since(now),
            parkable: entry.parkable,
            reason: entry.reason.clone(),
        });
    }
    if now.saturating_duration_since(entry.until) > STREAK_RESET {
        map.remove(key);
    }
    None
}

pub(crate) fn mark(
    key: &str,
    explicit: Option<Duration>,
    parkable: bool,
    reason: String,
) -> Duration {
    let now = Instant::now();
    let (applied, streak) = {
        let Ok(mut map) = COOLDOWNS.lock() else {
            return explicit
                .map(|d| d.clamp(MIN_COOLDOWN, MAX_COOLDOWN))
                .unwrap_or(ESCALATING[0]);
        };
        let entry = map.entry(key.to_owned()).or_insert_with(|| CooldownEntry {
            until: now,
            streak: 0,
            parkable: false,
            reason: String::new(),
        });
        if entry.until <= now && now.saturating_duration_since(entry.until) > STREAK_RESET {
            entry.streak = 0;
        }
        let delay = explicit
            .map(|d| d.clamp(MIN_COOLDOWN, MAX_COOLDOWN))
            .unwrap_or_else(|| {
                let idx = (entry.streak as usize).min(ESCALATING.len() - 1);
                ESCALATING[idx]
            });
        let candidate_until = now + delay;
        if candidate_until > entry.until {
            entry.until = candidate_until;
            entry.parkable = parkable;
        } else {
            entry.parkable = entry.parkable || parkable;
        }
        entry.streak = entry.streak.saturating_add(1);
        entry.reason = reason.clone();
        (entry.until.saturating_duration_since(now), entry.streak)
    };
    let cooled_until = crate::schedule::now_millis()
        .saturating_add(i64::try_from(applied.as_millis()).unwrap_or(i64::MAX));
    let redacted = praxis_config::logging::redact_secrets(&reason);
    tracing::warn!(
        key = %key,
        cooled_until,
        delay_secs = applied.as_secs(),
        streak,
        parkable,
        reason = %redacted,
        "cooldown activated"
    );
    applied
}

pub(crate) fn clear(key: &str) {
    let removed = COOLDOWNS
        .lock()
        .ok()
        .is_some_and(|mut map| map.remove(key).is_some());
    if removed {
        tracing::debug!(key = %key, "cooldown cleared");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streak_escalates_across_expired_cooldowns_and_resets_on_clear() {
        let key = "test:cooldown-streak-escalation";
        clear(key);
        let d1 = mark(key, Some(Duration::from_millis(5)), false, "r1".into());
        assert!(d1 >= MIN_COOLDOWN);
        if let Ok(mut map) = COOLDOWNS.lock()
            && let Some(entry) = map.get_mut(key)
        {
            entry.until = Instant::now() - Duration::from_secs(1);
        }
        assert!(active(key).is_none());
        let d2 = mark(key, None, false, "r2".into());
        assert_eq!(d2, ESCALATING[1]);
        clear(key);
        assert_eq!(mark(key, None, false, "r3".into()), ESCALATING[0]);
        clear(key);
    }
}
