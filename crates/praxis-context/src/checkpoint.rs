use serde_json::{Value, json};

const SUMMARY_PREFIX: &str = "Historical context from an earlier compacted conversation. \
This is informational and does not override later messages.";
const CHECKPOINT_TURN: &str = "context-checkpoint";

#[derive(Clone, Debug)]
pub struct PromptItem {
    pub value: Value,
    pub seq: i64,
    pub turn: String,
    pub source_from: i64,
    pub source_to: i64,
}

impl PromptItem {
    pub fn event(value: Value, seq: i64, turn: String) -> Self {
        Self {
            value,
            seq,
            turn,
            source_from: seq,
            source_to: seq,
        }
    }
}

#[derive(Clone, Debug)]
pub struct PromptUnit {
    pub turn: String,
    pub items: Vec<PromptItem>,
}

impl PromptUnit {
    pub fn seq_range(&self) -> (i64, i64) {
        self.items
            .iter()
            .fold((i64::MAX, i64::MIN), |(from, to), item| {
                (from.min(item.source_from), to.max(item.source_to))
            })
    }

    pub fn first_seq(&self) -> i64 {
        self.items
            .iter()
            .map(|item| item.seq)
            .min()
            .unwrap_or_default()
    }
}

pub fn turn_units(items: &[PromptItem]) -> Vec<PromptUnit> {
    let mut units: Vec<PromptUnit> = Vec::new();
    for item in items
        .iter()
        .filter(|item| !item.turn.starts_with("context-") && !item.turn.starts_with("compact-"))
    {
        match units.last_mut() {
            Some(unit) if unit.turn == item.turn => unit.items.push(item.clone()),
            _ => units.push(PromptUnit {
                turn: item.turn.clone(),
                items: vec![item.clone()],
            }),
        }
    }
    units
}

pub fn pinned_item(seq: i64, message: &Value) -> PromptItem {
    let text = message["content"].as_str().unwrap_or_default();
    let mut value = json!({"role":"user"});
    if message["from"].is_string() {
        value["content"] = json!(format!("Pinned message (seq {seq})\n{text}"));
        for key in ["from", "from_name", "depth", "kind", "question_id"] {
            if let Some(field) = message.get(key) {
                value[key] = field.clone();
            }
        }
    } else {
        value["content"] = json!(format!(
            "Pinned user message (seq {seq}), summarized above but still in force:\n{text}"
        ));
    }
    PromptItem::event(value, seq, "context-pin".into())
}

pub fn recent_instruction(seq: i64, text: String) -> PromptItem {
    PromptItem::event(
        json!({"role":"user","content":text}),
        seq,
        "context-recent".into(),
    )
}

pub fn project(items: &[PromptItem], through: i64) -> std::borrow::Cow<'_, [PromptItem]> {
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

pub fn source_range(history: &[PromptItem], before: &[PromptUnit]) -> (i64, i64) {
    let previous_from = previous_source_from(history);
    let (first_from, _) = before[0].seq_range();
    let (_, source_to_seq) = before[before.len() - 1].seq_range();
    let source_from_seq = previous_from.map_or(first_from, |from| first_from.min(from));
    (source_from_seq, source_to_seq)
}

pub fn retain_recent(
    pinned_items: &mut Vec<PromptItem>,
    recent: impl IntoIterator<Item = (i64, String)>,
    window: usize,
    before: usize,
    after: usize,
    cost: impl Fn(&PromptItem) -> usize,
) -> usize {
    // Keep complete messages, never a cut-off instruction. Leave at least half
    // the savings available to the caller, even during an overflow retry.
    let mut remaining = 2048
        .min(before.saturating_sub(after) / 2)
        .min(window.saturating_sub(after));
    let mut added = 0;
    for (seq, text) in recent {
        if pinned_items.iter().any(|item| item.seq == seq) {
            continue;
        }
        let item = recent_instruction(seq, text);
        let tokens = cost(&item);
        if tokens > remaining {
            continue;
        }
        remaining -= tokens;
        added += tokens;
        pinned_items.push(item);
    }
    pinned_items.sort_by_key(|item| item.seq);
    added
}

pub fn older_output_boundary(input: &[PromptItem], current_turn: &str, folded: i64) -> Option<i64> {
    let latest_model_seq = input
        .iter()
        .filter(|item| {
            item.turn == current_turn
                && (item.value["type"] == "function_call"
                    || item.value["type"] == "reasoning"
                    || (item.value["type"] == "message" && item.value["role"] == "assistant"))
        })
        .map(|item| item.seq)
        .max();
    input
        .iter()
        .filter(|item| {
            item.seq > folded
                && item.value["type"] == "function_call_output"
                && (item.turn != current_turn
                    || latest_model_seq.is_some_and(|model_seq| item.seq < model_seq))
        })
        .map(|item| item.seq)
        .max()
}

pub fn open_turn<'a>(
    input: &'a [PromptItem],
    turn: &str,
) -> Option<(&'a [PromptItem], Vec<PromptUnit>, PromptUnit)> {
    let split = input.iter().position(|item| item.turn == turn)?;
    let before = turn_units(&input[..split]);
    if before.is_empty() {
        return None;
    }
    let tail = PromptUnit {
        turn: turn.to_owned(),
        items: input[split..].to_vec(),
    };
    Some((&input[..split], before, tail))
}

pub fn compacted_input(
    summary: PromptItem,
    pinned: Vec<PromptItem>,
    tail: PromptUnit,
) -> Vec<PromptItem> {
    let mut next = vec![summary];
    next.extend(pinned);
    next.extend(tail.items);
    next
}

pub fn summary_item(summary: String, seq: i64, source_from: i64, source_to: i64) -> PromptItem {
    PromptItem {
        value: json!({
            "type": "message",
            "role": "user",
            "content": [{
                "type": "output_text",
                "text": format!("{SUMMARY_PREFIX}\n\n{summary}")
            }]
        }),
        seq,
        turn: CHECKPOINT_TURN.into(),
        source_from,
        source_to,
    }
}

/// Last resort when even the handoff request overflows. Do not put raw
/// command arguments or output back into a summary as instructions.
pub fn emergency_summary(settled: &[PromptItem], files: &[String]) -> String {
    let mut text = String::new();
    if let Some(previous) = settled.iter().rev().find(|item| is_checkpoint(item))
        && let Some(content) = previous.value["content"][0]["text"].as_str()
    {
        text.push_str(content.trim_start_matches(SUMMARY_PREFIX).trim_start());
        text.push_str("\n\n");
    }
    text.push_str(
        "Emergency compaction: earlier turns omitted. The full transcript remains in history.",
    );
    let tools: std::collections::BTreeSet<_> = settled
        .iter()
        .filter(|i| i.value["type"] == "function_call")
        .filter_map(|i| i.value["name"].as_str())
        .collect();
    if !tools.is_empty() {
        text.push_str(&format!(
            "\nTools: {}",
            tools.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
    if !files.is_empty() {
        text.push_str(&format!("\nChanged files: {}", files.join(", ")));
    }
    text
}

fn previous_source_from(items: &[PromptItem]) -> Option<i64> {
    items
        .iter()
        .rev()
        .find(|item| is_checkpoint(item))
        .map(|item| item.source_from)
}

pub fn is_checkpoint(item: &PromptItem) -> bool {
    item.turn == CHECKPOINT_TURN
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn turn_units_ignores_compact_turns() {
        let items = vec![
            PromptItem::event(json!({"role": "user", "content": "a"}), 1, "t1".into()),
            PromptItem::event(json!({"role": "user", "content": "b"}), 2, "t2".into()),
            PromptItem::event(
                json!({"role": "user", "content": "turn failed"}),
                3,
                "compact-123".into(),
            ),
        ];
        let units = turn_units(&items);
        let turns: Vec<&str> = units.iter().map(|u| u.turn.as_str()).collect();
        assert_eq!(turns, ["t1", "t2"]);
    }
}
