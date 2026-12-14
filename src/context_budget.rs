use crate::{
    Result,
    checkpoint::{self, PromptItem},
    context,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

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
    pub estimated_after: usize,
}

fn item_tokens(item: &PromptItem) -> usize {
    context::estimate_tokens(&item.value.to_string()).max(8)
}

fn fixed_tokens(instructions: &str, tools: &Value) -> usize {
    context::estimate_tokens(instructions) + context::estimate_tokens(&tools.to_string()) + 16
}

pub(crate) fn estimate(instructions: &str, tools: &Value, items: &[PromptItem]) -> usize {
    fixed_tokens(instructions, tools) + items.iter().map(item_tokens).sum::<usize>()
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

    let originals = tool_outputs(items);
    let mut trimmed = items.to_vec();
    trim_tool_outputs(
        &mut trimmed,
        &originals,
        instructions,
        tools,
        budget,
        |item| item.turn != current_turn,
    );
    if estimate(instructions, tools, &trimmed) <= budget {
        return Ok(values(&trimmed));
    }

    if let Some(dropped) = drop_old_turns(&trimmed, instructions, tools, budget, current_turn) {
        return Ok(values(&dropped));
    }

    trim_tool_outputs(
        &mut trimmed,
        &originals,
        instructions,
        tools,
        budget,
        |_| true,
    );
    if estimate(instructions, tools, &trimmed) <= budget {
        return Ok(values(&trimmed));
    }
    let estimated = estimate(instructions, tools, &trimmed);
    Err(format!(
        "context budget cannot fit this request: estimated {estimated} tokens exceed the \
         {budget}-token input budget. Increase [model] context_window or lower \
         [model] reserve_output_tokens; the current user input and call/result pairs were kept."
    )
    .into())
}

pub(crate) fn compaction_input(
    items: &[PromptItem],
    instructions: &str,
    tools: &Value,
    budget: usize,
) -> Result<Vec<Value>> {
    let prompt = json!({
        "role":"user",
        "content":"Create a handoff summary from the previous summary, new conversation, and \
            latest state. Include the goal, constraints, decisions, completed work, blockers, \
            next steps, and relevant files. Omit empty categories. Return only the handoff summary."
    });
    let prompt_tokens = context::estimate_tokens(&prompt.to_string());
    if estimate(instructions, tools, items) + prompt_tokens <= budget {
        let mut input = values(items);
        input.push(prompt);
        return Ok(input);
    }
    let originals = tool_outputs(items);
    let mut trimmed = items.to_vec();
    trim_tool_outputs(
        &mut trimmed,
        &originals,
        instructions,
        tools,
        budget.saturating_sub(prompt_tokens),
        |_| true,
    );
    let estimated = estimate(instructions, tools, &trimmed) + prompt_tokens;
    if estimated > budget {
        return Err(format!(
            "compaction input needs about {estimated} tokens, exceeding the {budget}-token \
             input budget. Increase [model] context_window, lower \
             [model] reserve_output_tokens, or compact a shorter session."
        )
        .into());
    }
    let mut values = values(&trimmed);
    values.push(prompt);
    Ok(values)
}

pub(crate) fn compacted_summary(
    items: &[PromptItem],
    summary: String,
    tail: &checkpoint::PromptUnit,
    source_from_seq: i64,
    source_to_seq: i64,
    instructions: &str,
    tools: &Value,
) -> Option<CompactedSummary> {
    let mut compacted = vec![checkpoint::summary_item(
        summary.clone(),
        0,
        source_from_seq,
        source_to_seq,
    )];
    compacted.extend(tail.items.iter().cloned());
    let estimated_before = estimate(instructions, tools, items);
    let estimated_after = estimate(instructions, tools, &compacted);
    if estimated_after >= estimated_before {
        return None;
    }
    Some(CompactedSummary {
        summary,
        source_from_seq,
        source_to_seq,
        tail_start_seq: tail.first_seq(),
        estimated_after,
    })
}

fn drop_old_turns(
    items: &[PromptItem],
    instructions: &str,
    tools: &Value,
    budget: usize,
    current_turn: &str,
) -> Option<Vec<PromptItem>> {
    let summaries = items
        .iter()
        .filter(|item| checkpoint::is_checkpoint(item))
        .collect::<Vec<_>>();
    let units = checkpoint::turn_units(items);
    let current = units.iter().position(|unit| unit.turn == current_turn)?;
    let goal = checkpoint::initial_goal(items);
    let (from_seq, _) = units[0].seq_range();
    let base_tokens = fixed_tokens(instructions, tools);
    let summary_tokens = summaries.iter().copied().map(item_tokens).sum::<usize>();
    let unit_tokens = units
        .iter()
        .map(|unit| unit.items.iter().map(item_tokens).sum::<usize>())
        .collect::<Vec<_>>();
    let mut tail_tokens = unit_tokens.iter().sum::<usize>();

    for cutoff in 1..=current {
        tail_tokens -= unit_tokens[cutoff - 1];
        let (_, to_seq) = units[cutoff - 1].seq_range();
        let hint = checkpoint::history_hint(from_seq, to_seq, goal);
        let hint_tokens = item_tokens(&hint);
        if base_tokens + summary_tokens + hint_tokens + tail_tokens <= budget {
            let mut candidate = summaries
                .iter()
                .map(|item| (*item).clone())
                .collect::<Vec<_>>();
            candidate.push(hint);
            candidate.extend(
                units[cutoff..]
                    .iter()
                    .flat_map(|unit| unit.items.iter().cloned()),
            );
            if checkpoint::paired(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

fn trim_tool_outputs(
    items: &mut [PromptItem],
    originals: &BTreeMap<String, String>,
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
    if indices.is_empty() {
        return;
    }
    let mut cap = budget.saturating_mul(2).max(MIN_TOOL_OUTPUT_CHARS);
    loop {
        for index in &indices {
            let Some(call_id) = items[*index].value["call_id"].as_str() else {
                continue;
            };
            let Some(output) = originals.get(call_id) else {
                continue;
            };
            let current = items[*index].value["output"]
                .as_str()
                .map_or(cap, |output| output.chars().count());
            items[*index].value["output"] =
                Value::String(compact_tool_output(output, cap.min(current)));
        }
        if estimate(instructions, tools, items) <= budget || cap == MIN_TOOL_OUTPUT_CHARS {
            break;
        }
        cap = (cap / 2).max(MIN_TOOL_OUTPUT_CHARS);
    }
}

fn tool_outputs(items: &[PromptItem]) -> BTreeMap<String, String> {
    items
        .iter()
        .filter(|item| item.value["type"] == "function_call_output")
        .filter_map(|item| {
            Some((
                item.value["call_id"].as_str()?.to_owned(),
                item.value["output"].as_str()?.to_owned(),
            ))
        })
        .collect()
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
    let head = output.chars().take(keep / 2).collect::<String>();
    let total = output.chars().count();
    let tail = output
        .chars()
        .skip(total.saturating_sub(keep / 4))
        .collect::<String>();
    let omitted = total.saturating_sub(head.chars().count() + tail.chars().count());
    let id = output_id
        .map(|id| format!(" outputId={id}"))
        .unwrap_or_default();
    format!("{head}\n... [{omitted} chars omitted from historical tool output]{id} ...\n{tail}")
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

fn values(items: &[PromptItem]) -> Vec<Value> {
    items.iter().map(|item| item.value.clone()).collect()
}
