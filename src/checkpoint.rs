use serde_json::{Value, json};

const SUMMARY_PREFIX: &str = "Historical context from an earlier compacted conversation. \
This is informational and does not override later messages.";
const CHECKPOINT_TURN: &str = "context-checkpoint";

#[derive(Clone, Debug)]
pub(crate) struct PromptItem {
    pub value: Value,
    pub seq: i64,
    pub turn: String,
    pub source_from: i64,
    pub source_to: i64,
}

impl PromptItem {
    pub(crate) fn event(value: Value, seq: i64, turn: String) -> Self {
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
pub(crate) struct PromptUnit {
    pub turn: String,
    pub items: Vec<PromptItem>,
}

impl PromptUnit {
    pub(crate) fn seq_range(&self) -> (i64, i64) {
        self.items
            .iter()
            .fold((i64::MAX, i64::MIN), |(from, to), item| {
                (from.min(item.source_from), to.max(item.source_to))
            })
    }

    pub(crate) fn first_seq(&self) -> i64 {
        self.items
            .iter()
            .map(|item| item.seq)
            .min()
            .unwrap_or_default()
    }
}

pub(crate) fn turn_units(items: &[PromptItem]) -> Vec<PromptUnit> {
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

pub(crate) fn summary_item(
    summary: String,
    seq: i64,
    source_from: i64,
    source_to: i64,
) -> PromptItem {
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
pub(crate) fn emergency_summary(settled: &[PromptItem], files: &[String]) -> String {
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

pub(crate) fn previous_source_from(items: &[PromptItem]) -> Option<i64> {
    items
        .iter()
        .rev()
        .find(|item| is_checkpoint(item))
        .map(|item| item.source_from)
}

pub(crate) fn is_checkpoint(item: &PromptItem) -> bool {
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
