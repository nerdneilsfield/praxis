use super::*;
use serde_json::json;

pub(crate) fn read(
    db: &Connection,
    id: &str,
    view: &str,
    before: Option<i64>,
    limit: i64,
) -> Result<Vec<Value>> {
    if view == "compactions" {
        let events = query_events(
            db,
            "SELECT rowid,seq,turn_id,kind,payload,at FROM events WHERE session_id=?1 AND seq<?2 AND kind IN ('context_compact','compact_failed','compact_skipped') ORDER BY seq DESC LIMIT ?3",
            params![id, before.unwrap_or(i64::MAX), limit.clamp(1, 100)],
        )?;
        return Ok(events.into_iter().rev().map(|e|json!({"seq":e.seq,"at":e.at,"turn_id":e.turn,"kind":e.kind,"payload":e.payload})).collect());
    }
    if view != "recap" {
        return Err("unknown history view".into());
    }
    let mut lines = vec![format!("会话 {id}")];
    if let Some(goal) = read_goal_state(db, id)? {
        lines.push(format!(
            "目标{} · {}",
            if goal.done { "已完成" } else { "" },
            goal.text
        ));
        lines.extend(goal.summary);
    }
    for t in read_todo_items(db, id)? {
        lines.push(format!(
            "{} · {}",
            match t.status.as_str() {
                "done" => "已完成",
                "in_progress" => "正在做",
                _ => "待办",
            },
            t.text_with_notes()
        ));
    }
    let events=query_events(db,"SELECT rowid,seq,turn_id,kind,payload,at FROM events WHERE session_id=?1 AND seq IN
    (SELECT max(seq) FROM events WHERE session_id=?1 AND turn_id NOT LIKE 'compact-%' AND kind IN ('user_message','agent_report','workspace_changed','execution_started','execution_finished','turn_finished','turn_failed','turn_cancelled') GROUP BY kind) ORDER BY seq",[id])?;
    let at = events.last().map(|e| e.at.as_str()).unwrap_or("");
    for e in &events {
        let p = &e.payload;
        let mut add = |label: &str, key: &str| {
            if let Some(text) = p[key].as_str() {
                lines.push(format!("#{} {} · {}", e.seq, label, text));
            }
        };
        match e.kind.as_str() {
            "user_message" => add("当前任务", "content"),
            "agent_report" => {
                add("报告", "summary");
                add("验证", "validation");
                add("报告中的阻塞", "blockers");
            }
            "execution_started" if events.last().is_some_and(|last| last.seq == e.seq) => {
                add("正在做", "tool");
                add("命令", "command");
            }
            "execution_finished" => {
                add("最近调用", "tool");
                add("命令", "command");
                add("错误", "error");
            }
            "workspace_changed" => {
                if let Some(files) = p["files"].as_array() {
                    lines.push(format!(
                        "#{} 变更 · {}",
                        e.seq,
                        files
                            .iter()
                            .filter_map(|f| f["path"].as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ));
                }
            }
            "turn_finished" => add("最近回复", "text"),
            _ => add("最近中断", "reason"),
        }
    }
    lines.push(format!(
        "最近活动 · {}",
        if at.is_empty() { "未知" } else { at }
    ));
    Ok(vec![json!({"text":lines.join("\n")})])
}
