use serde_json::{Value, json};
use std::collections::BTreeSet;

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
        .filter(|item| !item.turn.starts_with("context-"))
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
            "role": "assistant",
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

pub(crate) fn initial_goal(items: &[PromptItem]) -> Option<&str> {
    items.iter().find_map(|item| {
        (item.value["role"] == "user")
            .then(|| item.value["content"].as_str())
            .flatten()
    })
}

pub(crate) fn history_hint(from_seq: i64, to_seq: i64, initial_goal: Option<&str>) -> PromptItem {
    let goal = initial_goal
        .map(|goal| format!("\nInitial user goal:\n{goal}"))
        .unwrap_or_default();
    PromptItem::event(
        json!({
            "type": "message",
            "role": "assistant",
            "content": [{
                "type": "output_text",
                "text": format!(
                    "Earlier complete turns were omitted to fit the context budget \
                     (source seq {from_seq}..={to_seq}).{goal}"
                )
            }]
        }),
        to_seq,
        "context-history-range".into(),
    )
}

pub(crate) fn paired(items: &[PromptItem]) -> bool {
    let calls = items
        .iter()
        .filter(|item| item.value["type"] == "function_call")
        .filter_map(|item| item.value["call_id"].as_str().filter(|id| !id.is_empty()))
        .collect::<BTreeSet<_>>();
    let outputs = items
        .iter()
        .filter(|item| item.value["type"] == "function_call_output")
        .filter_map(|item| item.value["call_id"].as_str().filter(|id| !id.is_empty()))
        .collect::<BTreeSet<_>>();
    calls == outputs
}
