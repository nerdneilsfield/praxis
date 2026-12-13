use crate::{
    Result,
    checkpoint::{self, CheckpointRequest, PromptItem},
    context,
};
use serde_json::Value;
use std::collections::BTreeSet;

const MIN_TOOL_OUTPUT_CHARS: usize = 96;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ContextStats {
    pub context_window: usize,
    pub reserve_output_tokens: usize,
    pub input_budget: usize,
    pub estimated_tokens: usize,
    pub compacted_through_seq: Option<i64>,
}

impl ContextStats {
    pub(crate) fn report(&self, no_benefit: bool) -> String {
        let mut report = format!(
            "context ~{} / {} input tokens (window {} minus output reserve {}); source compacted through seq {}",
            self.estimated_tokens,
            self.input_budget,
            self.context_window,
            self.reserve_output_tokens,
            self.compacted_through_seq
                .map(|seq| seq.to_string())
                .unwrap_or_else(|| "none".to_owned()),
        );
        if no_benefit {
            report.push_str(
                "\nno compaction benefit; the newest complete turn and summary would not shrink the context",
            );
        }
        report
    }
}

pub(crate) struct Compacted {
    pub items: Vec<PromptItem>,
    pub summary: String,
    pub source_from_seq: i64,
    pub source_to_seq: i64,
    pub tail_start_seq: i64,
    pub estimated_before: usize,
    pub estimated_after: usize,
}

pub(crate) fn estimate(instructions: &str, tools: &Value, items: &[PromptItem]) -> usize {
    context::estimate_tokens(instructions)
        + context::estimate_tokens(&tools.to_string())
        + items
            .iter()
            .map(|item| context::estimate_tokens(&item.value.to_string()).max(8))
            .sum::<usize>()
        + 16
}

pub(crate) fn fit(
    items: &[PromptItem],
    instructions: &str,
    tools: &Value,
    budget: usize,
    current_turn: &str,
) -> Result<Vec<Value>> {
    if estimate(instructions, tools, items) <= budget {
        return Ok(values(items));
    }

    let mut trimmed = items.to_vec();
    trim_tool_outputs(&mut trimmed, instructions, tools, budget, |item| {
        item.turn != current_turn
    });
    if estimate(instructions, tools, &trimmed) <= budget {
        return Ok(values(&trimmed));
    }

    for keep in [2, 1] {
        let units = checkpoint::units(&trimmed);
        let historical = units
            .iter()
            .position(|unit| unit.turn == current_turn)
            .unwrap_or(units.len());
        if historical <= keep {
            continue;
        }
        let Some(compacted) = compact_prefix(
            &trimmed,
            &units,
            historical.saturating_sub(keep),
            instructions,
            tools,
            budget,
        )?
        else {
            continue;
        };
        if compacted.estimated_after <= budget {
            return Ok(values(&compacted.items));
        }
        trimmed = compacted.items;
    }

    trim_tool_outputs(&mut trimmed, instructions, tools, budget, |_| true);
    if estimate(instructions, tools, &trimmed) <= budget {
        return Ok(values(&trimmed));
    }

    let estimated = estimate(instructions, tools, &trimmed);
    Err(format!(
        "context budget cannot fit this request: estimated {estimated} tokens exceed the {budget}-token input budget. Increase [model] context_window or lower [model] reserve_output_tokens; current user input and call/result pairs were kept."
    )
    .into())
}

pub(crate) fn compact_explicit(
    items: &[PromptItem],
    instructions: &str,
    tools: &Value,
    budget: usize,
) -> Result<Option<Compacted>> {
    let mut trimmed = items.to_vec();
    trim_tool_outputs(&mut trimmed, instructions, tools, budget, |_| true);
    let units = checkpoint::units(&trimmed);
    if units.len() <= 1 {
        return Ok(None);
    }
    let cutoff = units.len() - 1;
    if !units[..cutoff]
        .iter()
        .flat_map(|unit| unit.items.iter())
        .any(|item| !item.summary)
    {
        return Ok(None);
    }
    let Some(compacted) = compact_prefix(&trimmed, &units, cutoff, instructions, tools, budget)?
    else {
        return Ok(None);
    };
    if compacted.estimated_after > budget {
        return Err(format!(
            "context cannot compact enough: the newest complete turn and current user input still need about {} tokens of a {budget}-token input budget. Increase [model] context_window or lower [model] reserve_output_tokens.",
            compacted.estimated_after
        )
        .into());
    }
    Ok(Some(compacted))
}

fn compact_prefix(
    items: &[PromptItem],
    units: &[checkpoint::PromptUnit],
    cutoff: usize,
    instructions: &str,
    tools: &Value,
    budget: usize,
) -> Result<Option<Compacted>> {
    let prefix = &units[..cutoff];
    let suffix = &units[cutoff..];
    if !paired(items) || prefix.is_empty() || suffix.is_empty() {
        return Ok(None);
    }
    let previous = checkpoint::previous_summary(items);
    let source_from_seq = prefix
        .iter()
        .flat_map(|unit| unit.items.iter())
        .map(|item| item.source_from)
        .min()
        .unwrap_or(1);
    let source_to_seq = prefix
        .iter()
        .flat_map(|unit| unit.items.iter())
        .map(|item| item.source_to)
        .max()
        .unwrap_or(source_from_seq);
    let tail_start_seq = suffix
        .iter()
        .flat_map(|unit| unit.items.iter())
        .map(|item| item.seq)
        .min()
        .unwrap_or(source_to_seq + 1);
    let history = prefix
        .iter()
        .filter(|unit| !unit.items.iter().all(|item| item.summary))
        .cloned()
        .collect::<Vec<_>>();
    let anchor = checkpoint::recent_state_anchor(suffix);
    let summary_chars = budget.saturating_mul(2).saturating_div(3).clamp(240, 4_000);
    let summary = checkpoint::render(CheckpointRequest {
        previous_summary: previous.as_deref(),
        new_history: &history,
        recent_state_anchor: anchor.as_deref(),
        source_from_seq,
        source_to_seq,
        tail_start_seq,
        max_chars: summary_chars,
    });
    let summary_item = checkpoint::summary_item(summary.clone(), 0, source_from_seq, source_to_seq);
    let mut compacted = vec![summary_item];
    compacted.extend(suffix.iter().flat_map(|unit| unit.items.iter()).cloned());
    let estimated_before = estimate(instructions, tools, items);
    let estimated_after = estimate(instructions, tools, &compacted);
    if estimated_after >= estimated_before || !paired(&compacted) {
        return Ok(None);
    }
    Ok(Some(Compacted {
        items: compacted,
        summary,
        source_from_seq,
        source_to_seq,
        tail_start_seq,
        estimated_before,
        estimated_after,
    }))
}

fn trim_tool_outputs(
    items: &mut [PromptItem],
    instructions: &str,
    tools: &Value,
    budget: usize,
    eligible: impl Fn(&PromptItem) -> bool,
) {
    let indices = items
        .iter()
        .enumerate()
        .filter(|(_, item)| {
            item.value["type"] == "function_call_output"
                && item.value["output"].as_str().is_some()
                && eligible(item)
        })
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    let mut cap = budget.saturating_mul(2).max(MIN_TOOL_OUTPUT_CHARS);
    loop {
        for index in &indices {
            let Value::String(output) = &items[*index].value["output"] else {
                continue;
            };
            let trimmed = compact_tool_output(output, cap);
            items[*index].value["output"] = Value::String(trimmed);
        }
        if estimate(instructions, tools, items) <= budget || cap <= MIN_TOOL_OUTPUT_CHARS {
            break;
        }
        cap = (cap / 2).max(MIN_TOOL_OUTPUT_CHARS);
    }
}

fn compact_tool_output(output: &str, max_chars: usize) -> String {
    if output.chars().count() <= max_chars {
        return output.to_owned();
    }
    let output_id = serde_json::from_str::<Value>(output)
        .ok()
        .as_ref()
        .and_then(find_output_id);
    let keep = max_chars.saturating_sub(output_id.as_ref().map_or(0, String::len));
    let head_len = keep / 2;
    let tail_len = keep / 4;
    let head = output.chars().take(head_len).collect::<String>();
    let total = output.chars().count();
    let tail = output
        .chars()
        .skip(total.saturating_sub(tail_len))
        .collect::<String>();
    let omitted = total.saturating_sub(head.chars().count() + tail.chars().count());
    let id = output_id
        .map(|id| format!(" outputId={id}"))
        .unwrap_or_default();
    format!("{head}\n... [{omitted} chars omitted from historical tool output]{id} ...\n{tail}")
}

fn find_output_id(value: &Value) -> Option<String> {
    match value {
        Value::Object(map) => {
            if let Some(id) = map.get("outputId").and_then(Value::as_str) {
                return Some(id.to_owned());
            }
            map.values().find_map(find_output_id)
        }
        Value::Array(values) => values.iter().find_map(find_output_id),
        _ => None,
    }
}

fn values(items: &[PromptItem]) -> Vec<Value> {
    items.iter().map(|item| item.value.clone()).collect()
}

fn paired(items: &[PromptItem]) -> bool {
    let mut calls = BTreeSet::new();
    let mut outputs = BTreeSet::new();
    for item in items {
        if item.value["type"] == "function_call" {
            let Some(call_id) = item.value["call_id"].as_str().filter(|id| !id.is_empty()) else {
                return false;
            };
            calls.insert(call_id);
        }
        if item.value["type"] == "function_call_output" {
            let Some(call_id) = item.value["call_id"].as_str().filter(|id| !id.is_empty()) else {
                return false;
            };
            outputs.insert(call_id);
        }
    }
    calls == outputs
}
