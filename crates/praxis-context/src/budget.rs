use serde_json::Value;

pub struct MeasuredInput {
    pub model_key: String,
    pub epoch: i64,
    pub estimated_at_send: usize,
    pub input_tokens: usize,
}

pub fn input_for_budget(
    measured: Option<&MeasuredInput>,
    model_key: &str,
    epoch: i64,
    estimated: usize,
) -> (Option<usize>, usize, bool) {
    if let Some(m) = measured
        && m.model_key == model_key
        && m.epoch == epoch
    {
        let delta = estimated.saturating_sub(m.estimated_at_send);
        return (
            Some(m.input_tokens),
            m.input_tokens.saturating_add(delta),
            delta > 0,
        );
    }
    (None, estimated, true)
}

pub fn estimate_tokens(text: &str) -> usize {
    let mut wide = 0usize;
    let mut rest = 0usize;
    count_text_chars(text, &mut wide, &mut rest);
    wide + rest.div_ceil(4)
}

pub fn estimate_value_tokens(value: &Value) -> usize {
    let mut wide = 0usize;
    let mut rest = 0usize;
    count_value_chars(value, &mut wide, &mut rest);
    wide + rest.div_ceil(4)
}

fn count_text_chars(text: &str, wide: &mut usize, rest: &mut usize) {
    for ch in text.chars() {
        if ('\u{3000}'..='\u{9fff}').contains(&ch) || ('\u{ac00}'..='\u{d7af}').contains(&ch) {
            *wide += 1;
        } else {
            *rest += 1;
        }
    }
}

fn count_json_str_chars(text: &str, wide: &mut usize, rest: &mut usize) {
    if text.is_ascii() {
        let mut extra = 0usize;
        for &b in text.as_bytes() {
            match b {
                b'"' | b'\\' | b'\n' | b'\r' | b'\t' | 0x08 | 0x0c => extra += 1,
                0x00..=0x1f => extra += 5,
                _ => {}
            }
        }
        *rest += text.len() + extra;
        return;
    }
    for ch in text.chars() {
        if ('\u{3000}'..='\u{9fff}').contains(&ch) || ('\u{ac00}'..='\u{d7af}').contains(&ch) {
            *wide += 1;
        } else {
            *rest += match ch {
                '"' | '\\' | '\n' | '\r' | '\t' | '\x08' | '\x0c' => 2,
                '\0'..='\x1f' => 6,
                _ => 1,
            };
        }
    }
}

fn count_value_chars(value: &Value, wide: &mut usize, rest: &mut usize) {
    struct Len(usize);
    impl std::fmt::Write for Len {
        fn write_str(&mut self, s: &str) -> std::fmt::Result {
            self.0 += s.len();
            Ok(())
        }
    }

    match value {
        Value::Null => *rest += 4,
        Value::Bool(true) => *rest += 4,
        Value::Bool(false) => *rest += 5,
        Value::Number(n) => {
            let mut len = Len(0);
            let _ = std::fmt::Write::write_fmt(&mut len, format_args!("{n}"));
            *rest += len.0;
        }
        Value::String(s) => {
            *rest += 2;
            count_json_str_chars(s, wide, rest);
        }
        Value::Array(items) => {
            *rest += 2 + items.len().saturating_sub(1);
            for item in items {
                count_value_chars(item, wide, rest);
            }
        }
        Value::Object(map) => {
            *rest += 2;
            let mut comma = 0;
            for (k, v) in map {
                // Tool-call signatures are opaque provider metadata, not prompt text.
                if k == "thought_signatures" && value["type"] == "function_call" {
                    continue;
                }
                *rest += comma;
                comma = 1;
                *rest += 3;
                count_json_str_chars(k, wide, rest);
                count_value_chars(v, wide, rest);
            }
        }
    }
}

pub const OUTPUT_MIN: usize = 4_096;
pub const SUMMARY_MAX_OUTPUT_TOKENS: usize = 32_768;
pub const DEFAULT_MIN_HEADROOM: usize = 16_384;
const ESTIMATION_HEADROOM_DIVISOR: usize = 20;

/// Automatic compaction threshold computed from the total context window.
/// Returns `None` when `auto_compact <= 0.0`.
pub fn auto_compact_threshold(context_window: usize, auto_compact: f64) -> Option<usize> {
    if !auto_compact.is_finite() || auto_compact <= 0.0 {
        return None;
    }
    let ratio = auto_compact.clamp(0.0, 1.0);
    let proportional = (context_window as f64 * ratio).round() as usize;
    let min_headroom = DEFAULT_MIN_HEADROOM.min(context_window / 4);
    let headroom = proportional.max(min_headroom);
    Some(context_window.saturating_sub(headroom))
}

pub fn compaction_due(enabled: bool, threshold: Option<usize>, input: usize) -> Option<usize> {
    threshold.filter(|at| enabled && input >= *at)
}

/// Dynamic max-output budget for one request.
/// Uses a safety margin when `input_tokens` is estimated rather than measured.
pub fn dynamic_output_budget(
    context_window: usize,
    configured_max_output: usize,
    input_tokens: usize,
    estimated: bool,
) -> usize {
    if configured_max_output == 0 {
        return 0;
    }
    let provider_headroom = if estimated {
        input_tokens / ESTIMATION_HEADROOM_DIVISOR
    } else {
        0
    };
    let available = context_window
        .saturating_sub(input_tokens)
        .saturating_sub(provider_headroom);
    configured_max_output.min(OUTPUT_MIN.max(available))
}

/// Independent output cap for compaction summary requests (<= 32K or configured max).
pub fn summary_output_budget(
    context_window: usize,
    configured_max_output: usize,
    input_tokens: usize,
    estimated: bool,
) -> usize {
    let cap = if configured_max_output == 0 {
        SUMMARY_MAX_OUTPUT_TOKENS
    } else {
        configured_max_output.min(SUMMARY_MAX_OUTPUT_TOKENS)
    };
    dynamic_output_budget(context_window, cap, input_tokens, estimated)
}

pub fn remaining_before_compact(threshold: Option<usize>, input_tokens: usize) -> Option<usize> {
    threshold.map(|at| at.saturating_sub(input_tokens))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measurements_expire_on_model_or_epoch_change() {
        let m = MeasuredInput {
            model_key: "a".into(),
            epoch: 2,
            estimated_at_send: 50,
            input_tokens: 90,
        };
        assert_eq!(
            input_for_budget(Some(&m), "a", 2, 60),
            (Some(90), 100, true)
        );
        assert_eq!(input_for_budget(Some(&m), "b", 2, 60), (None, 60, true));
        assert_eq!(input_for_budget(Some(&m), "a", 3, 60), (None, 60, true));
    }
    #[test]
    fn threshold_uses_total_window_and_respects_zero_and_small_windows() {
        assert_eq!(auto_compact_threshold(400_000, 0.10), Some(360_000));
        assert_eq!(auto_compact_threshold(100_000, 0.10), Some(83_616));
        assert_eq!(auto_compact_threshold(2_500, 0.10), Some(1_875));
        assert_eq!(auto_compact_threshold(400_000, 0.0), None);
        assert_eq!(auto_compact_threshold(0, 0.10), Some(0));
    }

    #[test]
    fn dynamic_and_summary_output_budgets_shrink_near_window() {
        assert_eq!(
            dynamic_output_budget(400_000, 128_000, 100_000, false),
            128_000
        );
        assert_eq!(
            dynamic_output_budget(400_000, 128_000, 100_000, true),
            128_000
        );
        assert_eq!(
            dynamic_output_budget(400_000, 128_000, 300_000, false),
            100_000
        );
        assert_eq!(
            dynamic_output_budget(400_000, 128_000, 300_000, true),
            85_000
        );
        assert_eq!(
            dynamic_output_budget(400_000, 128_000, 399_000, false),
            OUTPUT_MIN
        );
        assert_eq!(
            summary_output_budget(400_000, 128_000, 100_000, false),
            SUMMARY_MAX_OUTPUT_TOKENS
        );
        assert_eq!(
            summary_output_budget(400_000, 16_000, 100_000, false),
            16_000
        );
    }
}
