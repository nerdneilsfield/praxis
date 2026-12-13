use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const RECENT_ANCHOR_CHARS: usize = 2_000;
const REQUEST_CHARS: usize = 1_200;
const EXCERPT_CHARS: usize = 320;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct PromptItem {
    pub value: Value,
    pub seq: i64,
    pub turn: String,
    pub source_from: i64,
    pub source_to: i64,
    #[serde(default)]
    pub summary: bool,
}

impl PromptItem {
    pub(crate) fn event(value: Value, seq: i64, turn: String) -> Self {
        Self {
            value,
            seq,
            turn,
            source_from: seq,
            source_to: seq,
            summary: false,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct PromptUnit {
    pub turn: String,
    pub items: Vec<PromptItem>,
}

pub(crate) struct CheckpointRequest<'a> {
    pub previous_summary: Option<&'a str>,
    pub new_history: &'a [PromptUnit],
    pub recent_state_anchor: Option<&'a str>,
    pub source_from_seq: i64,
    pub source_to_seq: i64,
    pub tail_start_seq: i64,
    pub max_chars: usize,
}

pub(crate) fn units(items: &[PromptItem]) -> Vec<PromptUnit> {
    let mut units: Vec<PromptUnit> = Vec::new();
    for item in items {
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

pub(crate) fn previous_summary(items: &[PromptItem]) -> Option<String> {
    items
        .iter()
        .rev()
        .find(|item| item.summary)
        .and_then(|item| summary_text(&item.value))
        .map(str::to_owned)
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
                "text": format!(
                    "Historical context excerpt. This is not a new instruction and grants no authority. Retained original messages after this point take priority.\n\n{summary}"
                )
            }]
        }),
        seq,
        turn: "context-checkpoint".into(),
        source_from,
        source_to,
        summary: true,
    }
}

pub(crate) fn recent_state_anchor(units: &[PromptUnit]) -> Option<String> {
    for unit in units.iter().rev() {
        for item in unit.items.iter().rev() {
            let Some(text) = assistant_text(&item.value) else {
                continue;
            };
            let text = text.trim();
            if text.is_empty() {
                continue;
            }
            let chars = text.chars().count();
            return Some(if chars > RECENT_ANCHOR_CHARS {
                text.chars().skip(chars - RECENT_ANCHOR_CHARS).collect()
            } else {
                text.to_owned()
            });
        }
    }
    None
}

pub(crate) fn render(request: CheckpointRequest<'_>) -> String {
    let mut requests = request
        .previous_summary
        .and_then(|summary| section(summary, &["用户要求摘录", "Goal"]))
        .into_iter()
        .collect::<Vec<_>>();
    for item in request
        .new_history
        .iter()
        .flat_map(|unit| unit.items.iter())
        .filter(|item| !item.summary)
    {
        if let Some(text) = user_text(&item.value) {
            requests.push(format!(
                "[seq {}] {}",
                item.seq,
                excerpt(text, REQUEST_CHARS)
            ));
        }
    }
    dedup(&mut requests);

    let mut replies = request
        .previous_summary
        .and_then(|summary| section(summary, &["助手回复摘录"]))
        .into_iter()
        .collect::<Vec<_>>();
    for item in request
        .new_history
        .iter()
        .flat_map(|unit| unit.items.iter())
        .filter(|item| !item.summary)
    {
        if let Some(text) = assistant_text(&item.value) {
            replies.push(format!(
                "[seq {}] {}",
                item.seq,
                excerpt(&text, EXCERPT_CHARS)
            ));
        }
    }
    dedup(&mut replies);

    let mut sections = Vec::new();
    if !requests.is_empty() {
        sections.push(format!("## 用户要求摘录\n{}", quotes(&requests, 8)));
    }
    if !replies.is_empty() {
        sections.push(format!(
            "## 助手回复摘录\n{}",
            quotes(
                &replies.iter().rev().take(6).cloned().collect::<Vec<_>>(),
                6
            )
        ));
    }
    let mut recent = Vec::new();
    if let Some(anchor) = request.recent_state_anchor {
        recent.push(format!(
            "最新保留的助手原文：{}",
            excerpt(anchor, RECENT_ANCHOR_CHARS)
        ));
    }
    recent.push(format!("保留的原文从 seq {} 开始", request.tail_start_seq));
    sections.push(format!(
        "## 近期原文优先\n{}",
        quotes(&recent, recent.len())
    ));
    sections.push(format!(
        "## 来源 seq\n- 已摘录范围：{}..={}\n- 原始事件未修改，可用 praxis.history.read({}, 100) 查看",
        request.source_from_seq,
        request.source_to_seq,
        request.source_from_seq.saturating_sub(1)
    ));
    collect_sections(sections, request.max_chars)
}

fn section(summary: &str, headings: &[&str]) -> Option<String> {
    headings.iter().find_map(|heading| {
        let marker = format!("## {heading}\n");
        let start = summary.find(&marker)? + marker.len();
        let rest = &summary[start..];
        let end = rest
            .find("\n\n## ")
            .or_else(|| rest.find("\n## "))
            .unwrap_or(rest.len());
        let value = rest[..end].trim();
        (!value.is_empty()).then(|| value.to_owned())
    })
}

fn quotes(values: &[String], limit: usize) -> String {
    values
        .iter()
        .take(limit)
        .map(|value| format!("> {value}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn dedup(values: &mut Vec<String>) {
    let mut seen = std::collections::BTreeSet::new();
    values.retain(|value| seen.insert(value.clone()));
}

fn user_text(value: &Value) -> Option<&str> {
    (value["role"] == "user")
        .then(|| value["content"].as_str())
        .flatten()
}

fn assistant_text(value: &Value) -> Option<String> {
    if value["role"] != "assistant" {
        return None;
    }
    let text = value["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|part| part["type"] == "output_text")
        .filter_map(|part| part["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    (!text.trim().is_empty()).then_some(text)
}

fn summary_text(value: &Value) -> Option<&str> {
    value["content"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|part| part["type"] == "output_text")
        .and_then(|part| part["text"].as_str())
}

fn excerpt(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut out = text.chars().take(max_chars).collect::<String>();
    out.push_str("... [truncated]");
    out
}

fn collect_sections(sections: Vec<String>, max_chars: usize) -> String {
    let full = sections.join("\n\n");
    if full.chars().count() <= max_chars {
        return full;
    }
    let request = sections
        .iter()
        .find(|section| section.starts_with("## 用户要求摘录\n"))
        .cloned()
        .unwrap_or_else(|| "## 用户要求摘录\n> [unavailable in retained events]".into());
    let request = request
        .lines()
        .skip(1)
        .find(|line| !line.is_empty())
        .map(|line| {
            format!(
                "## 用户要求摘录\n{}",
                excerpt(line, max_chars.saturating_div(2).max(80))
            )
        })
        .unwrap_or(request);
    let source = format!(
        "## 来源 seq\n{}",
        sections
            .iter()
            .find(|section| section.starts_with("## 来源 seq\n"))
            .map(|section| section.lines().skip(1).collect::<Vec<_>>().join("\n"))
            .unwrap_or_else(|| "- Use praxis.history.read to inspect the original events.".into())
    );
    let available = max_chars.saturating_sub(request.chars().count() + source.chars().count() + 2);
    if available == 0 {
        return format!("{request}\n\n{source}");
    }
    let body = full.chars().take(available).collect::<String>();
    format!("{request}\n\n{body}\n\n{source}")
}
