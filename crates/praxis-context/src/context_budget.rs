use crate::{
    budget::{estimate_tokens, estimate_value_tokens, remaining_before_compact},
    checkpoint::{self, PromptItem},
};
use praxis_protocol::values::ImageRef;
use serde_json::{Value, json};

/// What the context budget counts for one image, whatever its size.
const IMAGE_TOKENS: usize = 1_500;

/// The text that stands for the images of a message where bytes must not go,
/// such as a compaction request.
pub fn describe(item: &Value) -> Option<String> {
    let images: Vec<ImageRef> = serde_json::from_value(item.get("images")?.clone()).ok()?;
    Some(
        images
            .iter()
            .enumerate()
            .map(|(index, image)| image.label(index + 1))
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

/// Decimal units for display only. Promote a rounded 1000 to the next unit.
pub fn compact(n: u64) -> String {
    let (unit, suffix) = match n {
        0..1000 => return n.to_string(),
        1000..999_950 => (1_000, "K"),
        999_950..999_950_000 => (1_000_000, "M"),
        _ => (1_000_000_000, "B"),
    };
    let value = n as f64 / unit as f64;
    let precision = if value < 10.0 { 2 } else { 1 };
    let number = format!("{value:.precision$}");
    format!(
        "{}{suffix}",
        number.trim_end_matches('0').trim_end_matches('.')
    )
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
    let fmt = |v: &Value| compact(v.as_u64().unwrap_or_default());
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
    pub fn report(&self, no_benefit: bool) -> String {
        let mut report = format!(
            "context ~{} / {} window tokens",
            compact(self.estimated_tokens as u64),
            compact(self.context_window as u64),
        );
        if let Some(measured) = self.measured_input_tokens {
            report.push_str(&format!(" (measured {})", compact(measured as u64)));
        }
        if let Some(at) = self.auto_compact_at {
            report.push_str(&format!(" · compact at {}", compact(at as u64)));
        }
        report.push_str(&format!(
            " · output {}/{}; source compacted through seq {}",
            compact(self.current_output_budget as u64),
            compact(self.reserve_output_tokens as u64),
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

pub struct CompactedSummary {
    pub summary: String,
    pub source_from_seq: i64,
    pub source_to_seq: i64,
    pub tail_start_seq: i64,
    pub estimated_before: usize,
    pub estimated_after: usize,
}

pub fn item_tokens(item: &PromptItem) -> usize {
    let images = item.value["images"].as_array().map_or(0, Vec::len);
    estimate_value_tokens(&item.value).max(8) + images * IMAGE_TOKENS
}

fn fixed_tokens(instructions: &str, tools: &Value) -> usize {
    estimate_tokens(instructions) + estimate_value_tokens(tools) + 16
}

pub fn estimate(instructions: &str, tools: &Value, items: &[PromptItem]) -> usize {
    fixed_tokens(instructions, tools) + items.iter().map(item_tokens).sum::<usize>()
}

/// The conversation followed by the handoff request, with what the model
/// asked the summary to keep when it scheduled the compaction.
pub fn compaction_input(items: &[PromptItem], request: Option<&str>) -> Vec<Value> {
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
        if let Some(label) = describe(item) {
            let text = item["content"].as_str().unwrap_or_default();
            item["content"] = format!("{text}\n{label}").into();
            item.as_object_mut().map(|item| item.remove("images"));
        }
    }
    input.push(prompt);
    input
}

pub fn compacted_summary(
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

pub fn values(items: &[PromptItem]) -> Vec<Value> {
    items.iter().map(|item| item.value.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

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
