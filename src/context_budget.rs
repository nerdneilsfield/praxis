use crate::{
    checkpoint::{self, PromptItem},
    context,
    images::{self, IMAGE_TOKENS},
};
use serde_json::{Value, json};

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

/// Build the short-lived, structured context status object sent with one model request.
/// Unavailable optional values are omitted rather than fabricated.
pub fn status_json(
    context_window: usize,
    estimated_input: usize,
    measured_input: Option<usize>,
    auto_compact_at: Option<usize>,
    max_output: usize,
    current_output_budget: usize,
) -> Value {
    let mut obj = serde_json::Map::new();
    obj.insert("window".into(), json!(context_window));
    obj.insert("estimated_input".into(), json!(estimated_input));
    if let Some(measured) = measured_input {
        obj.insert("measured_input".into(), json!(measured));
    }
    if let Some(at) = auto_compact_at {
        obj.insert("auto_compact_at".into(), json!(at));
        obj.insert(
            "remaining_before_compact".into(),
            json!(
                remaining_before_compact(Some(at), measured_input.unwrap_or(estimated_input))
                    .unwrap_or(0)
            ),
        );
    }
    obj.insert("max_output".into(), json!(max_output));
    obj.insert("current_output_budget".into(), json!(current_output_budget));
    Value::Object(obj)
}

/// Render a compact single-line fallback text block from `status_json`.
pub fn format_status_line(status: &Value) -> Option<String> {
    let obj = status.as_object()?;
    let fmt = |v: &Value| crate::rpc::format::compact(v.as_u64().unwrap_or_default());
    let mut parts = Vec::with_capacity(7);
    if let Some(v) = obj.get("window") {
        parts.push(format!("window={}", fmt(v)));
    }
    if let Some(v) = obj.get("estimated_input") {
        parts.push(format!("estimated_input={}", fmt(v)));
    }
    if let Some(v) = obj.get("measured_input") {
        parts.push(format!("measured_input={}", fmt(v)));
    }
    if let Some(v) = obj.get("auto_compact_at") {
        parts.push(format!("auto_compact_at={}", fmt(v)));
    }
    if let Some(v) = obj.get("remaining_before_compact") {
        parts.push(format!("remaining_before_compact={}", fmt(v)));
    }
    if let Some(v) = obj.get("max_output") {
        parts.push(format!("max_output={}", fmt(v)));
    }
    if let Some(v) = obj.get("current_output_budget") {
        parts.push(format!("current_output_budget={}", fmt(v)));
    }
    if parts.is_empty() {
        None
    } else {
        Some(format!("[context_status {}]", parts.join(" ")))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ContextStats {
    pub context_window: usize,
    pub reserve_output_tokens: usize,
    pub input_budget: usize,
    pub estimated_tokens: usize,
    pub measured_input_tokens: Option<usize>,
    pub auto_compact_at: Option<usize>,
    pub current_output_budget: usize,
    pub last_compaction_reason: Option<String>,
    pub compacted_through_seq: Option<i64>,
}

impl ContextStats {
    pub(crate) fn report(&self, no_benefit: bool) -> String {
        let mut report = format!(
            "context ~{} / {} window tokens",
            crate::rpc::format::compact(self.estimated_tokens as u64),
            crate::rpc::format::compact(self.context_window as u64),
        );
        if let Some(measured) = self.measured_input_tokens {
            report.push_str(&format!(
                " (measured {})",
                crate::rpc::format::compact(measured as u64)
            ));
        }
        if let Some(at) = self.auto_compact_at {
            report.push_str(&format!(
                " · compact at {}",
                crate::rpc::format::compact(at as u64)
            ));
        }
        report.push_str(&format!(
            " · output {}/{}; source compacted through seq {}",
            crate::rpc::format::compact(self.current_output_budget as u64),
            crate::rpc::format::compact(self.reserve_output_tokens as u64),
            self.compacted_through_seq
                .map(|seq| seq.to_string())
                .unwrap_or_else(|| "none".to_owned()),
        ));
        if let Some(reason) = &self.last_compaction_reason {
            report.push_str(&format!(" · last {reason}"));
        }
        if no_benefit {
            report.push_str("\nno compaction benefit; the context was not rewritten");
        }
        report
    }
}

pub(crate) struct CompactedSummary {
    pub summary: String,
    pub source_from_seq: i64,
    pub source_to_seq: i64,
    pub tail_start_seq: i64,
    pub estimated_before: usize,
    pub estimated_after: usize,
}

pub(crate) fn item_tokens(item: &PromptItem) -> usize {
    let images = item.value["images"].as_array().map_or(0, Vec::len);
    context::estimate_value_tokens(&item.value).max(8) + images * IMAGE_TOKENS
}

fn fixed_tokens(instructions: &str, tools: &Value) -> usize {
    context::estimate_tokens(instructions) + context::estimate_value_tokens(tools) + 16
}

pub(crate) fn estimate(instructions: &str, tools: &Value, items: &[PromptItem]) -> usize {
    fixed_tokens(instructions, tools) + items.iter().map(item_tokens).sum::<usize>()
}

pub(crate) fn project(items: &[PromptItem], through: i64) -> std::borrow::Cow<'_, [PromptItem]> {
    if through == 0 {
        return std::borrow::Cow::Borrowed(items);
    }
    let mut view = items.to_vec();
    for item in &mut view {
        if item.seq <= through && item.value["type"] == "function_call_output" {
            let id = item.value["output"]
                .as_str()
                .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                .as_ref()
                .and_then(find_output_id);
            let mut reference = json!({"folded":true,"seq":item.seq});
            if let Some(id) = id {
                reference["outputId"] = id.into();
            }
            item.value["output"] = reference.to_string().into();
        }
    }
    std::borrow::Cow::Owned(view)
}

/// The conversation followed by the handoff request, with what the model
/// asked the summary to keep when it scheduled the compaction.
pub(crate) fn compaction_input(items: &[PromptItem], request: Option<&str>) -> Vec<Value> {
    let mut content = "Create a handoff summary from the previous summary, new conversation, and \
        latest state. Include the goal, constraints, decisions, completed work, blockers, \
        next steps, and relevant files. Carry forward the active goal and user constraints \
        from earlier summaries unless later messages change or resolve them. Preserve exact \
        limits and prohibitions. Omit empty categories. Return only the handoff summary."
        .to_owned();
    if let Some(request) = request {
        content.push_str("\n\nThe summary must also follow these instructions:\n");
        content.push_str(request);
    }
    let prompt = json!({"role":"user","content":content});
    let mut input = values(items);
    for item in &mut input {
        // A summary keeps a reference to an image, not its bytes.
        if let Some(label) = images::describe(item) {
            let text = item["content"].as_str().unwrap_or_default();
            item["content"] = format!("{text}\n{label}").into();
            item.as_object_mut().map(|item| item.remove("images"));
        }
    }
    input.push(prompt);
    input
}

pub(crate) fn compacted_summary(
    items: &[PromptItem],
    summary: String,
    pinned: &[PromptItem],
    tail: &checkpoint::PromptUnit,
    (source_from_seq, source_to_seq): (i64, i64),
    instructions: &str,
    tools: &Value,
) -> CompactedSummary {
    let mut compacted = vec![checkpoint::summary_item(
        summary.clone(),
        0,
        source_from_seq,
        source_to_seq,
    )];
    compacted.extend(pinned.iter().cloned());
    compacted.extend(tail.items.iter().cloned());
    let estimated_before = estimate(instructions, tools, items);
    let estimated_after = estimate(instructions, tools, &compacted);
    CompactedSummary {
        summary,
        source_from_seq,
        source_to_seq,
        tail_start_seq: tail.first_seq(),
        estimated_before,
        estimated_after,
    }
}

fn find_output_id(value: &Value) -> Option<String> {
    match value {
        Value::Object(map) => map
            .get("outputId")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| map.values().find_map(find_output_id)),
        Value::Array(values) => values.iter().find_map(find_output_id),
        _ => None,
    }
}

pub(crate) fn values(items: &[PromptItem]) -> Vec<Value> {
    items.iter().map(|item| item.value.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn status_json_omits_missing_measured_and_formats_compactly() {
        let without = status_json(400_000, 140_000, None, Some(360_000), 128_000, 128_000);
        assert!(without.get("measured_input").is_none());
        assert_eq!(without["remaining_before_compact"], 220_000);
        let line = format_status_line(&without).unwrap();
        assert!(line.contains("window=400K"), "{line}");
        assert!(line.contains("auto_compact_at=360K"), "{line}");
        assert!(!line.contains("measured_input"), "{line}");

        let with = status_json(
            400_000,
            140_000,
            Some(300_000),
            Some(360_000),
            128_000,
            100_000,
        );
        assert_eq!(with["measured_input"], 300_000);
        assert_eq!(with["remaining_before_compact"], 60_000);
        assert!(
            format_status_line(&with)
                .unwrap()
                .contains("measured_input=300K")
        );
    }
}
