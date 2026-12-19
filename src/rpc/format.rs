//! Text report formatters for JSON-RPC query results.

use super::types::{AuthStatusResult, BridgeState, DaemonStatusResult, TrustStatusKind};
use serde_json::Value;

pub fn auth_report(status: &AuthStatusResult) -> String {
    status
        .providers
        .iter()
        .map(|provider| {
            crate::auth::format_provider_status(
                &provider.label,
                provider.accounts.iter().map(|entry| {
                    (
                        entry.name.as_deref(),
                        entry.active,
                        entry.account_id.as_deref(),
                    )
                }),
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn trust_word(kind: TrustStatusKind) -> &'static str {
    match kind {
        TrustStatusKind::Trusted => "trusted",
        TrustStatusKind::Untrusted => "untrusted",
        TrustStatusKind::Unset => "unset",
        TrustStatusKind::Changed => "changed",
    }
}

pub fn doctor_report(value: &Value) -> String {
    let mut lines = vec![format!(
        "praxis doctor {}",
        value["version"].as_str().unwrap_or_default()
    )];
    for check in value["checks"].as_array().into_iter().flatten() {
        let status = match check["status"].as_str() {
            Some("ok") => "ok  ",
            Some("warn") => "warn",
            _ => "FAIL",
        };
        lines.push(format!(
            "{status} {}: {}",
            check["name"].as_str().unwrap_or_default(),
            check["detail"].as_str().unwrap_or_default(),
        ));
    }
    lines.join("\n")
}

pub fn config_field<'a>(value: &'a Value, key: &str) -> &'a str {
    value["fields"][key]["value"].as_str().unwrap_or_default()
}

pub fn config_summary(value: &Value) -> String {
    let tokens = |key| {
        let raw = config_field(value, key);
        raw.parse().map(compact).unwrap_or_else(|_| raw.to_owned())
    };
    let model = [
        config_field(value, "model.name"),
        config_field(value, "model.id"),
    ]
    .into_iter()
    .find(|s| !s.is_empty())
    .unwrap_or("not configured");
    let provider = config_field(value, "model.provider");
    let provider = if provider.is_empty() {
        "none"
    } else {
        provider
    };
    let effort = config_field(value, "model.effort");
    let effort = if effort.is_empty() { "default" } else { effort };
    format!(
        "workspace {}\nmodel {model}\nprovider {provider}\napi {}\neffort {effort}\ncontext {} · reserve {}\ntrust {}",
        config_field(value, "workspace"),
        config_field(value, "model.api"),
        tokens("model.context_window"),
        tokens("model.reserve_output_tokens"),
        config_field(value, "project.enabled"),
    )
}

pub fn skills_report(value: &Value) -> String {
    let skills = value["skills"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    if skills.is_empty() {
        return "no skills configured".into();
    }
    skills
        .iter()
        .map(|skill| {
            let invocation = if skill["model_invocation"].as_bool().unwrap_or(true) {
                ""
            } else {
                " (manual only)"
            };
            format!(
                "{}{} [{}] {}",
                skill["name"].as_str().unwrap_or_default(),
                invocation,
                skill["scope"].as_str().unwrap_or_default(),
                skill["path"].as_str().unwrap_or_default(),
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn mcp_report(value: &Value) -> String {
    let servers = value["servers"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    if servers.is_empty() {
        return "no MCP servers configured".into();
    }
    servers
        .iter()
        .map(|server| {
            let status = if server["enabled"].as_bool().unwrap_or(false) {
                "enabled"
            } else {
                "disabled"
            };
            format!(
                "{} [{}, {status}]",
                server["name"].as_str().unwrap_or_default(),
                server["transport"].as_str().unwrap_or_default(),
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn session_show_report(shown: &Value) -> String {
    format!(
        "session {}\nworkspace {}\nmodel {} · effort {} · mode {} · sandbox {}\nseq {} · pending {}\nlast turn {}",
        shown["session_id"].as_str().unwrap_or_default(),
        shown["workspace"].as_str().unwrap_or_default(),
        shown["model"].as_str().unwrap_or("not configured"),
        shown["effort"].as_str().unwrap_or("default"),
        shown["mode"].as_str().unwrap_or("build"),
        shown["sandbox"].as_str().unwrap_or("workspace-write"),
        shown["last_seq"],
        shown["pending"],
        match shown["last_turn"].as_object() {
            Some(turn) => format!(
                "{} ({})",
                turn["turn_id"].as_str().unwrap_or_default(),
                turn["state"].as_str().unwrap_or_default()
            ),
            None => "none".into(),
        },
    )
}

pub fn goal_report(goal: &Value) -> String {
    if goal.is_null() {
        return "no goal".into();
    }
    let mut report = format!("goal {}", goal["text"].as_str().unwrap_or_default());
    if let Some(check) = goal["check"].as_str() {
        report.push_str(&format!("\ncheck {check}"));
    }
    if goal["done"].as_bool().unwrap_or(false) {
        report.push_str(&format!(
            "\ndone {}",
            goal["summary"].as_str().unwrap_or_default()
        ));
    }
    report
}

fn context_stats_line(stats: &Value) -> String {
    let mut line = format!(
        "context ~{} / {} window tokens",
        compact(stats["estimated_tokens"].as_u64().unwrap_or_default()),
        compact(stats["context_window"].as_u64().unwrap_or_default()),
    );
    if let Some(measured) = stats["measured_input_tokens"].as_u64() {
        line.push_str(&format!(" (measured {})", compact(measured)));
    }
    if let Some(at) = stats["auto_compact_at"].as_u64() {
        line.push_str(&format!(" · compact at {}", compact(at)));
    }
    let max_out = stats["max_output_tokens"]
        .as_u64()
        .or_else(|| stats["reserve_output_tokens"].as_u64())
        .unwrap_or_default();
    if let Some(cur_out) = stats["current_output_budget"].as_u64() {
        line.push_str(&format!(
            " · output {}/{}",
            compact(cur_out),
            compact(max_out)
        ));
    } else {
        line.push_str(&format!(" · output reserve {}", compact(max_out)));
    }
    line.push_str(&format!(
        "; source compacted through seq {}",
        stats["compacted_through_seq"]
            .as_i64()
            .map(|seq| seq.to_string())
            .unwrap_or_else(|| "none".into()),
    ));
    if let Some(reason) = stats["last_compaction_reason"].as_str() {
        line.push_str(&format!(" · last {reason}"));
    }
    line
}

pub fn context_report(value: &Value) -> String {
    let mut report = context_stats_line(value);
    for doc in value["documents"].as_array().into_iter().flatten() {
        report.push_str(&format!(
            "\n{} {}: {} · {} lines · ~{} tokens (estimated)",
            doc["scope"].as_str().unwrap_or_default(),
            doc["kind"].as_str().unwrap_or_default(),
            doc["path"].as_str().unwrap_or_default(),
            doc["lines"],
            compact(doc["tokens"].as_u64().unwrap_or_default()),
        ));
    }
    let folded = value["folded_through_seq"].as_i64().unwrap_or_default();
    if folded > 0 {
        report.push_str(&format!(" · folded through seq {folded}"));
    }
    for entry in value["pinned"].as_array().into_iter().flatten() {
        let seq = entry["seq"].as_i64().unwrap_or_default();
        let text = entry["text"].as_str().unwrap_or_default();
        let first_line = text.lines().next().unwrap_or_default();
        report.push_str(&format!(
            "\npinned seq {seq}: {}",
            first_line.chars().take(60).collect::<String>()
        ));
    }
    report
}

pub(crate) fn hit_rate(cached: u64, input: u64) -> String {
    cached
        .saturating_mul(100)
        .checked_div(input)
        .map_or_else(|| "-".into(), |percent| format!("{percent}%"))
}

pub(crate) fn format_cost(cost: f64) -> String {
    if cost < 0.01 {
        format!("${cost:.6}")
    } else {
        format!("${cost:.4}")
    }
}

pub(crate) fn format_latency(ms: u64) -> String {
    if ms < 1_000 {
        format!("{ms}ms")
    } else {
        format!("{:.2}s", ms as f64 / 1_000.0)
    }
}

pub fn usage_report(usage: &Value) -> String {
    let count = |n: Option<u64>| n.map_or_else(|| "unknown".into(), compact);
    let cache = |input: Option<u64>, cached: Option<u64>| match (input, cached) {
        (Some(input), Some(cached)) => format!(
            "cached {} ({}) · uncached {}",
            compact(cached),
            hit_rate(cached, input),
            compact(input.saturating_sub(cached))
        ),
        _ => "cached unknown · uncached unknown".into(),
    };
    let unpriced = usage["unpriced_requests"].as_u64().unwrap_or_default();
    let cost = match usage["cost_usd"].as_f64() {
        None => "unknown".into(),
        Some(cost) if unpriced == 0 => format_cost(cost),
        Some(cost) => format!("{} + {unpriced} unpriced", format_cost(cost)),
    };
    let requests = usage["requests"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut report = context_stats_line(&usage["context"]);
    report.push_str(&format!(
        "\nusage · {} requests · {} compact · input {} · {} · output {} · cost {cost} · first token {} · tools {} calls / {}",
        requests.len(),
        usage["compactions"].as_u64().unwrap_or_default(),
        count(usage["input_tokens"].as_u64()),
        cache(
            usage["input_tokens"].as_u64(),
            usage["cached_input_tokens"].as_u64()
        ),
        count(usage["output_tokens"].as_u64()),
        usage["first_token_ms"]
            .as_u64()
            .map_or_else(|| "unknown".into(), format_latency),
        usage["tool_calls"].as_u64().unwrap_or_default(),
        format_latency(usage["tool_ms"].as_u64().unwrap_or_default()),
    ));
    for request in requests {
        let write = request["cache_creation_tokens"]
            .as_u64()
            .map(|n| format!(" · cache write {}", compact(n)))
            .unwrap_or_default();
        report.push_str(&format!(
            "\nrequest {}#{} · purpose {} · model {} · input {} · {}{write} · output {} · cost {} · first token {}",
            request["turn"].as_str().unwrap_or_default(),
            request["seq"].as_i64().unwrap_or_default(),
            request["purpose"].as_str().unwrap_or_default(),
            request["model"].as_str().unwrap_or("unknown"),
            count(request["input_tokens"].as_u64()),
            cache(
                request["input_tokens"].as_u64(),
                request["cached_input_tokens"].as_u64()
            ),
            count(request["output_tokens"].as_u64()),
            request["cost_usd"]
                .as_f64()
                .map_or_else(|| "unknown".into(), format_cost),
            request["first_token_ms"]
                .as_u64()
                .map_or_else(|| "unknown".into(), format_latency),
        ));
    }
    report
}

pub(crate) fn format_bytes(bytes: u64) -> String {
    let mib = bytes as f64 / (1024.0 * 1024.0);
    if mib >= 1024.0 {
        format!("{:.2} GiB", mib / 1024.0)
    } else {
        format!("{mib:.1} MiB")
    }
}

pub(crate) fn format_ms(ms: u64) -> String {
    if ms < 1000 {
        return format!("{ms}ms");
    }
    humantime::format_duration(std::time::Duration::from_secs(ms / 1000)).to_string()
}

/// The daemon status as `praxis daemon status` and `/status` show it.
pub fn daemon_status_report(status: &DaemonStatusResult) -> String {
    let process = &status.process;
    let counts = &status.counts;
    let mut report = format!(
        "daemon running · pid {} · version {} · build_match {}\n\
         started {} · uptime {} · busy {} · last activity {}\n\
         process\n  \
         memory {} resident · {} virtual · cpu {:.1}% avg ({})\n  \
         children {} · {} resident · {} virtual · cpu {}\n\
         sessions\n  \
         workspaces {} · trusted projects {} · loaded {} · running {} · auto {} · waiting {} · schedules {} · subscribers {}",
        status.pid,
        status.version,
        status.build_match,
        crate::schedule::format_local(status.started_at),
        format_ms(status.uptime_ms),
        format_ms(status.busy_ms),
        status
            .last_activity_at
            .map_or_else(|| "none".into(), crate::schedule::format_local),
        format_bytes(process.resident_bytes),
        format_bytes(process.virtual_bytes),
        process.cpu_percent,
        format_ms(process.cpu_time_ms),
        process.children.count,
        format_bytes(process.children.resident_bytes),
        format_bytes(process.children.virtual_bytes),
        format_ms(process.children.cpu_time_ms),
        counts.workspaces,
        counts.trusted_projects,
        counts.sessions_loaded,
        counts.sessions_running,
        counts.sessions_auto,
        counts.sessions_waiting,
        counts.schedules_pending,
        counts.subscribers,
    );
    for session in &status.sessions {
        report.push_str(&format!(
            "\n  {}{} · {} · {} subscribers",
            session.session_id,
            session
                .name
                .as_ref()
                .map_or_else(String::new, |name| format!(" ({name})")),
            if session.busy { "running" } else { "idle" },
            session.subscribers,
        ));
    }
    report.push_str("\nbridges");
    if status.bridges.is_empty() {
        report.push_str("\n  none");
    } else {
        let running = status
            .bridges
            .iter()
            .filter(|b| b.state == BridgeState::Running)
            .count();
        report.push_str(&format!(
            "\n  total {} · running {}",
            status.bridges.len(),
            running
        ));
        for b in &status.bridges {
            let state_word = match b.state {
                BridgeState::Running => b
                    .pid
                    .map_or_else(|| "running".into(), |pid| format!("running · pid {pid}")),
                BridgeState::Exited => match &b.detail {
                    Some(detail) => format!("exited ({detail})"),
                    None => "exited".into(),
                },
                BridgeState::Failed => match &b.detail {
                    Some(detail) => format!("failed ({detail})"),
                    None => "failed".into(),
                },
            };
            report.push_str(&format!(
                "\n  {} · {state_word} · log {} · cmd {}",
                b.name,
                format_bytes(b.log_bytes),
                b.command,
            ));
        }
    }
    let logs = &status.logs;
    let latest_part = logs.latest_file.as_deref().map_or_else(
        || "none".into(),
        |path| format!("{path} ({})", format_bytes(logs.latest_bytes)),
    );
    report.push_str(&format!(
        "\nlogs\n  \
         file {} · rotation {} (keep {}) · levels file={} stderr={} stdout={}\n  \
         files {} · total {} · latest {} · daemon.stderr {}\n  \
         events error={} warn={} info={} debug={} trace={}",
        logs.file,
        logs.rotation,
        logs.max_files,
        logs.file_level,
        logs.stderr_level,
        logs.stdout_level,
        logs.files,
        format_bytes(logs.total_bytes),
        latest_part,
        format_bytes(logs.daemon_stderr_bytes),
        logs.counts.error,
        logs.counts.warn,
        logs.counts.info,
        logs.counts.debug,
        logs.counts.trace,
    ));
    report.push_str("\nusage\n");
    report.push_str(&usage_table(&status.usage));
    report
}

/// Decimal units for display only. Promote a rounded 1000 to the next unit.
pub(crate) fn compact(n: u64) -> String {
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

pub(crate) fn usage_table(windows: &[super::types::UsageWindow]) -> String {
    use comfy_table::{CellAlignment, Table, presets::UTF8_FULL_CONDENSED};
    let mut table = Table::new();
    table
        .load_style(UTF8_FULL_CONDENSED.with_rounded_corners())
        .set_header([
            "Window",
            "Requests",
            "Input",
            "Cached",
            "Cache write",
            "Output",
            "Cost",
        ]);
    for w in windows {
        table.add_row([
            w.window.clone(),
            compact(w.requests),
            compact(w.input_tokens),
            compact(w.cached_input_tokens),
            compact(w.cache_creation_tokens),
            compact(w.output_tokens),
            w.cost_usd.map_or_else(|| "unknown".into(), format_cost),
        ]);
    }
    for column in table.column_iter_mut().skip(1) {
        column.set_cell_alignment(CellAlignment::Right);
    }
    table.to_string()
}

#[cfg(test)]
mod tests {
    use super::compact;
    #[test]
    fn compact_token_units() {
        for (value, expected) in [
            (999, "999"),
            (1000, "1K"),
            (11400, "11.4K"),
            (999_999, "1M"),
            (1_048_576, "1.05M"),
            (999_999_999, "1B"),
            (2_340_000_000, "2.34B"),
        ] {
            assert_eq!(compact(value), expected);
        }
    }
}
