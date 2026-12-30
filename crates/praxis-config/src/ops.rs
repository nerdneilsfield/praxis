use crate::Result;

pub use praxis_protocol::values::{ControlOp, ReuseCompact, TurnOp};

/// Parse and validate `/auto` budget options shared by CLI and TUI.
/// `Some(0)` for turns, `"0"`/`"none"`/`"unlimited"` for time, or `Some(0.0)`
/// for cost clears that limit; `None` preserves an existing budget on update.
pub fn parse_auto_budget(
    turns: Option<u32>,
    time: Option<&str>,
    cost: Option<f64>,
) -> Result<(Option<u32>, Option<u64>, Option<f64>)> {
    let time_ms = parse_auto_duration(time, "time budget")?;
    if let Some(limit) = cost
        && (!limit.is_finite() || limit < 0.0)
    {
        return Err("auto cost budget must be non-negative".into());
    }
    Ok((turns, time_ms, cost))
}

pub fn parse_auto_duration(value: Option<&str>, label: &str) -> Result<Option<u64>> {
    Ok(match value.map(str::trim) {
        Some("0" | "none" | "unlimited" | "inf") => Some(0),
        Some(raw) => {
            let dur = humantime::parse_duration(raw)
                .map_err(|e| format!("invalid auto {label} {raw:?}: {e}"))?;
            Some(u64::try_from(dur.as_millis())?)
        }
        None => None,
    })
}
