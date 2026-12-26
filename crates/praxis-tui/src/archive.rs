use serde_json::Value;

pub(super) fn render(rows: &[Value]) -> String {
    let mut lines = vec!["压缩档案 · 最近 20 次".to_owned()];
    for row in rows {
        let p = &row["payload"];
        let number = |key: &str| {
            p[key]
                .as_u64()
                .map(|n| n.to_string())
                .unwrap_or_else(|| "未知".into())
        };
        let reason = p["reason"].as_str().unwrap_or(if p["emergency"] == true {
            "应急"
        } else if p["auto"] == true {
            "自动"
        } else {
            "未知"
        });
        let at = row["at"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("未知");
        lines.push(format!(
            "#{} {at} · {reason} · {} ms · 估算 {} → {} tokens",
            row["seq"],
            number("duration_ms"),
            number("estimated_before"),
            number("estimated_after")
        ));
        match row["kind"].as_str() {
            Some("compact_failed") => {
                lines.push(format!("失败 · {}", p["error"].as_str().unwrap_or("未知")))
            }
            Some("compact_skipped") => lines.push("未缩短".into()),
            _ => lines.push(format!(
                "原文 #{}–#{} · /source {}\n{}",
                number("from_seq"),
                number("to_seq"),
                number("from_seq"),
                p["summary"].as_str().unwrap_or("未知")
            )),
        }
    }
    lines.join("\n")
}

use super::{
    cell::{Cell, Running},
    popup::PickerRow,
};
pub(super) fn timeline(cells: &[Cell], running: Option<&Running>) -> Vec<PickerRow> {
    let mut rows = cells
        .iter()
        .enumerate()
        .filter_map(|(index, c)| {
            let label = match c {
                Cell::User { text, at, .. } => format!("{at} 提问 · {text}"),
                Cell::Assistant {
                    text,
                    at,
                    head: true,
                } => format!("{at} 回复 · {text}"),
                Cell::Changes(files) => format!(
                    "变更 · {}",
                    files
                        .iter()
                        .map(|f| f.path.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                Cell::WebSearch(event) => format!(
                    "搜索 · {} ({})",
                    if event.query.is_empty() {
                        event.backend.as_str()
                    } else {
                        event.query.as_str()
                    },
                    event.results.len()
                ),
                Cell::Error(e) => format!("错误 · {e}"),
                Cell::Compaction(m) => m.clone(),
                Cell::Exec(e) => {
                    format!("{} · {}", if e.failed { "失败" } else { "执行" }, e.code)
                }
                _ => return None,
            };
            Some(PickerRow {
                id: index.to_string(),
                line: label
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .chars()
                    .take(120)
                    .collect::<String>()
                    .into(),
                search: label,
                group: None,
            })
        })
        .collect::<Vec<_>>();

    if let Some(run) = running {
        let label = format!("正在执行 · {}", run.code.lines().next().unwrap_or_default());
        rows.push(PickerRow {
            id: cells.len().saturating_sub(1).to_string(),
            line: label.clone().into(),
            search: label,
            group: None,
        });
    }
    rows
}
